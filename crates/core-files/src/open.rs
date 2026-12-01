//! Opening a file or a directory inside a root (decisions 0103, 0136): the location a path resolves to is checked before
//! the open, and the opened handle again after it. Windows checks the handle's own final path; Unix checks
//! the identity of the file the path names after the open, which leaves a window that decision 0103 records.

use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::location::{Refusal, check_location, strip_verbatim};
use crate::pinned_dir::PinnedDir;

/// Why an open did not happen: a refusal, or a failure to read the disk.
#[derive(Debug)]
pub enum Containment {
    Refused(Refusal),
    Unreadable(io::Error),
}

impl From<Refusal> for Containment {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<io::Error> for Containment {
    fn from(error: io::Error) -> Self {
        Self::Unreadable(error)
    }
}

/// A workspace root as the request named it and as the operating system resolves it.
#[derive(Debug, Clone)]
pub struct ContainedRoot {
    dir: PathBuf,
    canonical: PathBuf,
    git_dirs: bool,
}

/// A spelled path joined to the root, and the canonical location it resolved to when it was looked up.
#[derive(Debug, Clone)]
pub struct Located {
    joined: PathBuf,
    location: PathBuf,
}

impl Located {
    /// The canonical location, links and junctions followed.
    pub fn location(&self) -> &Path {
        &self.location
    }
}

/// A regular file opened inside the root, with the metadata of the opened handle.
#[derive(Debug)]
pub struct OpenedFile {
    pub file: File,
    pub metadata: Metadata,
}

impl ContainedRoot {
    pub fn new(dir: &Path) -> io::Result<Self> {
        Ok(Self {
            dir: dir.to_path_buf(),
            canonical: dunce::canonicalize(dir)?,
            git_dirs: false,
        })
    }

    /// Also refuses, before and after the open, a location inside a git directory of any name (decision 0136).
    pub fn refusing_git_dirs(mut self) -> Self {
        self.git_dirs = true;
        self
    }

    fn check_git_dir(&self, location: &Path) -> Result<(), Refusal> {
        if self.git_dirs && self.inside_git_dir(location) {
            return Err(Refusal::GitFolder);
        }
        Ok(())
    }

    pub fn canonical(&self) -> &Path {
        &self.canonical
    }

    /// Resolves a path that [`crate::spell`] has spelled; `None` when nothing exists there.
    pub fn locate(&self, spelled: &str) -> io::Result<Option<Located>> {
        let joined = self.dir.join(spelled);
        Ok(resolve(&joined)?.map(|location| Located { joined, location }))
    }

    /// Opens the regular file at `located`: its location must pass [`check_location`] before the open, and the handle
    /// that was opened must pass it after. `None` when the file went away before the open.
    pub fn open_file(
        &self,
        forbidden: &[PathBuf],
        located: &Located,
    ) -> Result<Option<OpenedFile>, Containment> {
        check_location(&self.canonical, forbidden, &located.location)?;
        self.check_git_dir(&located.location)?;
        let named = fs::metadata(&located.location)?;
        refuse_unless_regular(&named)?;
        let file = match open_nonblocking(&located.location) {
            Ok(file) => file,
            Err(source) if is_absent(&source) => return Ok(None),
            Err(source) => return Err(source.into()),
        };
        let metadata = file.metadata()?;
        refuse_unless_regular(&metadata)?;
        let confirmed = confirm_opened(
            &file,
            &metadata,
            &self.canonical,
            forbidden,
            &located.joined,
        )?;
        self.check_git_dir(&confirmed)?;
        Ok(Some(OpenedFile { file, metadata }))
    }

    /// Opens the directory at `located` for listing: its location must pass [`check_location`] before the open, and the
    /// handle that was opened must pass it after. Its entries are read from that handle, so a folder swapped for a link
    /// after the check cannot change what is listed (decision 0136).
    pub fn open_dir(
        &self,
        forbidden: &[PathBuf],
        located: &Located,
    ) -> Result<PinnedDir, Containment> {
        self.open_dir_confirmed(forbidden, located)
            .map(|(pinned, _)| pinned)
    }

    /// Opens the directory `spelled` names only where that path is: the resolved location and the opened handle's must
    /// both be the root joined with `spelled`, so a folder swapped for a link or junction, even to another folder
    /// inside the root, is refused as `Outside` (decision 0185). `None` when nothing exists there.
    pub fn open_dir_in_place(&self, spelled: &str) -> Result<Option<PinnedDir>, Containment> {
        let expected = spelled
            .split('/')
            .filter(|part| !part.is_empty())
            .fold(self.canonical.clone(), |path, part| path.join(part));
        let Some(located) = self.locate(spelled)? else {
            return Ok(None);
        };
        let in_place = |location: &Path| strip_verbatim(location) == strip_verbatim(&expected);
        if !in_place(&located.location) {
            return Err(Refusal::Outside.into());
        }
        let (pinned, confirmed) = self.open_dir_confirmed(&[], &located)?;
        if !in_place(&confirmed) {
            return Err(Refusal::Outside.into());
        }
        Ok(Some(pinned))
    }

    fn open_dir_confirmed(
        &self,
        forbidden: &[PathBuf],
        located: &Located,
    ) -> Result<(PinnedDir, PathBuf), Containment> {
        check_location(&self.canonical, forbidden, &located.location)?;
        self.check_git_dir(&located.location)?;
        if !fs::metadata(&located.location)?.is_dir() {
            return Err(Refusal::NotDirectory.into());
        }
        let (pinned, opened) = PinnedDir::open(&located.location)?;
        if !opened.is_dir() {
            return Err(Refusal::NotDirectory.into());
        }
        let confirmed = confirm_opened(
            pinned.handle(),
            &opened,
            &self.canonical,
            forbidden,
            &located.joined,
        )?;
        self.check_git_dir(&confirmed)?;
        Ok((pinned, confirmed))
    }

    /// Whether `location`, or a folder between it and the root, the root included, is a git directory by git's own test
    /// (a `HEAD` file beside `objects` and `refs` folders), whatever its name: a bare repository or a separate git folder
    /// such as `.bare` (decision 0136).
    pub fn inside_git_dir(&self, location: &Path) -> bool {
        location
            .ancestors()
            .take_while(|folder| crate::is_within(&self.canonical, folder))
            .any(|folder| {
                folder.join("HEAD").is_file()
                    && folder.join("objects").is_dir()
                    && folder.join("refs").is_dir()
            })
    }
}

/// The canonical location of `joined`, or `None` when nothing exists there.
fn resolve(joined: &Path) -> io::Result<Option<PathBuf>> {
    match dunce::canonicalize(joined) {
        Ok(location) => Ok(Some(location)),
        Err(source) if is_absent(&source) => Ok(None),
        Err(source) => Err(source),
    }
}

fn refuse_unless_regular(metadata: &Metadata) -> Result<(), Refusal> {
    if metadata.is_dir() {
        return Err(Refusal::Directory);
    }
    if !metadata.is_file() {
        return Err(Refusal::NotRegular);
    }
    Ok(())
}

/// Opens for reading without waiting: a FIFO swapped in after the check opens at once, and the type of the handle
/// then refuses it.
#[cfg(unix)]
fn open_nonblocking(location: &Path) -> io::Result<File> {
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(location)
}

#[cfg(not(unix))]
fn open_nonblocking(location: &Path) -> io::Result<File> {
    File::open(location)
}

/// Checks that the handle that was opened is inside the root, and returns where it is: on Windows by the handle's final path, which the
/// handle itself names, so no later swap of a path can change it.
#[cfg(windows)]
fn confirm_opened(
    file: &File,
    _opened: &Metadata,
    root: &Path,
    forbidden: &[PathBuf],
    _joined: &Path,
) -> Result<PathBuf, Containment> {
    let location = crate::handle_path::final_path(file)?;
    check_location(root, forbidden, &location)?;
    Ok(location)
}

/// Checks that the handle that was opened is inside the root, and returns where it is: on Unix by the identity of the file the path names
/// now. A window between this check and the read remains; decision 0103 records it.
#[cfg(unix)]
fn confirm_opened(
    _file: &File,
    opened: &Metadata,
    root: &Path,
    forbidden: &[PathBuf],
    joined: &Path,
) -> Result<PathBuf, Containment> {
    use std::os::unix::fs::MetadataExt;
    let location = resolve(joined)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    check_location(root, forbidden, &location)?;
    let named = fs::metadata(&location)?;
    if named.dev() == opened.dev() && named.ino() == opened.ino() {
        Ok(location)
    } else {
        Err(Refusal::Outside.into())
    }
}

/// What a bounded read found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bounded {
    /// The file holds more than the cap: its size now, and no bytes.
    TooLarge {
        size: u64,
    },
    Bytes(Vec<u8>),
}

/// Reads at most `cap` bytes. Past the cap it reports the size the file has now, which is never less than what was
/// read, and no partial bytes.
pub fn read_bounded(
    reader: impl Read,
    cap: u64,
    size_now: impl FnOnce() -> io::Result<u64>,
) -> io::Result<Bounded> {
    let mut bytes = Vec::new();
    reader.take(cap.saturating_add(1)).read_to_end(&mut bytes)?;
    let read = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if read > cap {
        return Ok(Bounded::TooLarge {
            size: size_now()?.max(read),
        });
    }
    Ok(Bounded::Bytes(bytes))
}

/// Whether a failed lookup means the path does not exist, rather than that it could not be read.
pub fn is_absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::{Bounded, ContainedRoot, Containment, read_bounded};
    use crate::location::Refusal;
    use crate::pinned_dir::EntryKind;

    #[test]
    fn a_read_past_the_cap_reports_the_size_the_file_has_now() {
        let fits = read_bounded(Cursor::new(vec![7_u8; 10]), 10, || panic!("not asked"));
        assert_eq!(fits.expect("read"), Bounded::Bytes(vec![7; 10]));

        let grown = read_bounded(Cursor::new(vec![7_u8; 100]), 10, || Ok(100));
        assert_eq!(grown.expect("read"), Bounded::TooLarge { size: 100 });
    }

    #[test]
    fn a_file_and_a_directory_open_only_as_what_they_are() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir(dir.path().join("docs")).expect("create dir");
        std::fs::write(dir.path().join("a.txt"), "a").expect("write");
        let root = ContainedRoot::new(dir.path()).expect("root");

        let file = root.locate("a.txt").expect("locate").expect("exists");
        assert!(root.open_file(&[], &file).expect("open").is_some());
        assert!(matches!(
            root.open_dir(&[], &file),
            Err(Containment::Refused(Refusal::NotDirectory))
        ));
        let docs = root.locate("docs").expect("locate").expect("exists");
        assert!(matches!(
            root.open_file(&[], &docs),
            Err(Containment::Refused(Refusal::Directory))
        ));
        std::fs::write(dir.path().join("docs").join("b.md"), "b").expect("write");
        let listed = root.open_dir(&[], &docs).expect("open dir");
        let items = listed.items().expect("items");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "b.md");
        let details = listed.describe(&items[0]).expect("details");
        assert_eq!(details.kind, EntryKind::File);
        assert_eq!(details.size, 1);
        assert!(details.modified_ms.is_some());
        assert!(root.locate("missing").expect("locate").is_none());
    }

    #[test]
    fn a_git_directory_by_shape_is_found_whatever_its_name_and_the_root_counts() {
        let dir = tempfile::tempdir().expect("temp dir");
        let bare = dir.path().join(".bare");
        std::fs::create_dir_all(bare.join("objects")).expect("create dir");
        std::fs::create_dir_all(bare.join("refs")).expect("create dir");
        std::fs::write(
            bare.join("HEAD"),
            "ref: refs/heads/main
",
        )
        .expect("write");
        std::fs::write(
            bare.join("config"),
            "[core]
",
        )
        .expect("write");
        std::fs::create_dir(dir.path().join("src")).expect("create dir");
        std::fs::write(dir.path().join("src").join("HEAD"), "not git").expect("write");
        let root = ContainedRoot::new(dir.path()).expect("root");

        let config = root
            .locate(".bare/config")
            .expect("locate")
            .expect("exists");
        assert!(root.inside_git_dir(config.location()));
        let src = root.locate("src/HEAD").expect("locate").expect("exists");
        assert!(!root.inside_git_dir(src.location()));
        let bare_root = ContainedRoot::new(&bare).expect("root");
        let head = bare_root.locate("HEAD").expect("locate").expect("exists");
        assert!(bare_root.inside_git_dir(head.location()));
    }

    #[test]
    fn a_capped_listing_stops_at_its_cap_and_says_more_remain() {
        let dir = tempfile::tempdir().expect("temp dir");
        for index in 0..5 {
            std::fs::write(dir.path().join(format!("f{index}")), "x").expect("write");
        }
        let root = ContainedRoot::new(dir.path()).expect("root");
        let top = root.locate("").expect("locate").expect("exists");
        let pinned = root.open_dir(&[], &top).expect("open dir");

        let capped = pinned.items_up_to(2).expect("items");
        assert_eq!(capped.items.len(), 2);
        assert!(capped.more);
        let whole = pinned.items_up_to(5).expect("items");
        assert_eq!(whole.items.len(), 5);
        assert!(!whole.more);
        let none = pinned.items_up_to(0).expect("items");
        assert!(none.items.is_empty());
        assert!(none.more);
        assert_eq!(pinned.items().expect("items").len(), 5);
    }

    /// Makes `link` a link to the directory `target`: a symlink on Unix, a junction on Windows.
    fn link_dir(target: &std::path::Path, link: &std::path::Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).expect("link");
        #[cfg(windows)]
        junction(target, link);
    }

    #[test]
    fn a_folder_opens_in_place_only_where_its_path_is_not_through_a_link_inside() {
        let dir = tempfile::tempdir().expect("temp dir");
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("create dir");
        let alias = dir.path().join("alias");
        link_dir(&real, &alias);
        let root = ContainedRoot::new(dir.path())
            .expect("root")
            .refusing_git_dirs();

        let through_link = root.open_dir_in_place("alias");
        let followed = root
            .locate("alias")
            .expect("locate")
            .map(|located| root.open_dir(&[], &located).is_ok());
        let top = root.locate("").expect("locate").expect("exists");
        let listed = root.open_dir(&[], &top).expect("open dir");
        let items = listed.items().expect("items");
        let details = |name: &str| {
            let item = items.iter().find(|item| item.name == name).expect("listed");
            listed.describe(item).expect("details")
        };
        let (real_details, alias_details) = (details("real"), details("alias"));
        #[cfg(windows)]
        std::fs::remove_dir(&alias).expect("remove the junction, not its target");

        assert!(matches!(
            through_link,
            Err(Containment::Refused(Refusal::Outside))
        ));
        // `open_dir` alone follows a link that stays inside; only the in-place open refuses it.
        assert_eq!(followed, Some(true));
        assert!(root.open_dir_in_place("real").expect("open").is_some());
        assert!(root.open_dir_in_place("missing").expect("open").is_none());
        assert_eq!(real_details.kind, EntryKind::Dir);
        assert!(!real_details.reparse_point);
        assert_eq!(alias_details.kind, EntryKind::Symlink);
        assert_eq!(alias_details.reparse_point, cfg!(windows));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_inside_is_followed_and_a_link_out_is_refused_at_the_resolved_location() {
        let dir = tempfile::tempdir().expect("temp dir");
        let outside = tempfile::tempdir().expect("outside dir");
        std::fs::write(outside.path().join("secret.txt"), "s").expect("write");
        std::fs::write(dir.path().join("a.txt"), "a").expect("write");
        std::os::unix::fs::symlink(dir.path().join("a.txt"), dir.path().join("in")).expect("link");
        std::os::unix::fs::symlink(outside.path(), dir.path().join("out")).expect("link");
        let root = ContainedRoot::new(dir.path()).expect("root");

        let inside = root.locate("in").expect("locate").expect("exists");
        assert!(root.open_file(&[], &inside).expect("open").is_some());
        let out = root
            .locate("out/secret.txt")
            .expect("locate")
            .expect("exists");
        assert!(matches!(
            root.open_file(&[], &out),
            Err(Containment::Refused(Refusal::Outside))
        ));
        let out_dir = root.locate("out").expect("locate").expect("exists");
        assert!(matches!(
            root.open_dir(&[], &out_dir),
            Err(Containment::Refused(Refusal::Outside))
        ));
    }

    /// A path checked while it named a file inside, then swapped for a link out before the open: the opened handle is
    /// checked again, so the read is refused.
    #[cfg(unix)]
    #[test]
    fn a_file_swapped_for_a_link_out_after_the_lookup_is_refused_at_open_time() {
        let dir = tempfile::tempdir().expect("temp dir");
        let outside = tempfile::tempdir().expect("outside dir");
        std::fs::write(outside.path().join("secret.txt"), "s").expect("write");
        let target = dir.path().join("note.txt");
        std::fs::write(&target, "n").expect("write");
        let root = ContainedRoot::new(dir.path()).expect("root");
        let located = root.locate("note.txt").expect("locate").expect("exists");

        std::fs::remove_file(&target).expect("remove");
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), &target).expect("link");
        // The lookup's location is still the old file's path, which now is the link: it opens the outside file.
        assert!(matches!(
            root.open_file(&[], &located),
            Err(Containment::Refused(Refusal::Outside))
        ));
    }

    /// Makes `link` a junction to the directory `target`, which needs no privilege.
    #[cfg(windows)]
    fn junction(target: &std::path::Path, link: &std::path::Path) {
        let output = massorca_process::command("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .expect("run mklink");
        assert!(output.status.success(), "mklink /J failed");
    }

    /// The Windows form of the swap: a folder replaced by a junction out after the lookup. The handle's final path names
    /// the outside file, so the read is refused.
    #[cfg(windows)]
    #[test]
    fn a_folder_swapped_for_a_junction_out_after_the_lookup_is_refused_at_open_time() {
        let dir = tempfile::tempdir().expect("temp dir");
        let outside = tempfile::tempdir().expect("outside dir");
        std::fs::write(outside.path().join("note.txt"), "s").expect("write");
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).expect("create dir");
        std::fs::write(sub.join("note.txt"), "n").expect("write");
        let root = ContainedRoot::new(dir.path()).expect("root");
        let located = root
            .locate("sub/note.txt")
            .expect("locate")
            .expect("exists");
        let listed = root.locate("sub").expect("locate").expect("exists");

        std::fs::remove_dir_all(&sub).expect("remove");
        junction(outside.path(), &sub);
        let opened = root.open_file(&[], &located);
        let listing = root.open_dir(&[], &listed);
        std::fs::remove_dir(&sub).expect("remove the junction, not its target");
        assert!(matches!(
            opened,
            Err(Containment::Refused(Refusal::Outside))
        ));
        assert!(matches!(
            listing,
            Err(Containment::Refused(Refusal::Outside))
        ));
    }

    /// A plain folder checked, then swapped for a junction to a git directory of another name before the open: the
    /// git-directory test runs again on the opened handle's location.
    #[cfg(windows)]
    #[test]
    fn a_folder_swapped_for_a_junction_to_a_git_directory_is_refused_after_the_open() {
        let dir = tempfile::tempdir().expect("temp dir");
        let bare = dir.path().join(".bare");
        std::fs::create_dir_all(bare.join("objects")).expect("create dir");
        std::fs::create_dir_all(bare.join("refs")).expect("create dir");
        std::fs::write(
            bare.join("HEAD"),
            "ref: refs/heads/main
",
        )
        .expect("write");
        std::fs::write(
            bare.join("config"),
            "[core]
",
        )
        .expect("write");
        let x = dir.path().join("x");
        std::fs::create_dir(&x).expect("create dir");
        std::fs::write(x.join("config"), "plain").expect("write");
        let root = ContainedRoot::new(dir.path())
            .expect("root")
            .refusing_git_dirs();
        let file = root.locate("x/config").expect("locate").expect("exists");
        let folder = root.locate("x").expect("locate").expect("exists");

        std::fs::remove_dir_all(&x).expect("remove");
        junction(&bare, &x);
        let opened = root.open_file(&[], &file);
        let listing = root.open_dir(&[], &folder);
        std::fs::remove_dir(&x).expect("remove the junction, not its target");
        assert!(matches!(
            opened,
            Err(Containment::Refused(Refusal::GitFolder))
        ));
        assert!(matches!(
            listing,
            Err(Containment::Refused(Refusal::GitFolder))
        ));
    }
}
