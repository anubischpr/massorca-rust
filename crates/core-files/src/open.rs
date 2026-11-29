//! Opening a file or listing a directory inside a root (decisions 0103, 0136): the location a path resolves to is
//! checked before the open, and the opened handle again after it. Windows checks the handle's own final path; Unix checks
//! the identity of the file the path names after the open, which leaves a window that decision 0103 records.

use std::fs::{self, DirEntry, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::location::{Refusal, check_location};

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
        })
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
        let named = fs::metadata(&located.location)?;
        refuse_unless_regular(&named)?;
        let file = match open_nonblocking(&located.location) {
            Ok(file) => file,
            Err(source) if is_absent(&source) => return Ok(None),
            Err(source) => return Err(source.into()),
        };
        let metadata = file.metadata()?;
        refuse_unless_regular(&metadata)?;
        confirm_opened(
            &file,
            &metadata,
            &self.canonical,
            forbidden,
            &located.joined,
        )?;
        Ok(Some(OpenedFile { file, metadata }))
    }

    /// The entries of the directory at `located`, read only after its location passes [`check_location`]; after the
    /// read the path must still resolve to the same location, so a directory swapped for a link while it was read is
    /// refused. A swap and a swap back inside that window remains; decision 0136 records it.
    pub fn list_dir(
        &self,
        forbidden: &[PathBuf],
        located: &Located,
    ) -> Result<Vec<DirEntry>, Containment> {
        check_location(&self.canonical, forbidden, &located.location)?;
        if !fs::metadata(&located.location)?.is_dir() {
            return Err(Refusal::NotDirectory.into());
        }
        let entries = fs::read_dir(&located.location)?.collect::<io::Result<Vec<DirEntry>>>()?;
        match resolve(&located.joined)? {
            Some(now) if now == located.location => Ok(entries),
            _ => Err(Refusal::Outside.into()),
        }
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

/// Checks that the handle that was opened is a file inside the root: on Windows by the handle's final path, which the
/// handle itself names, so no later swap of a path can change it.
#[cfg(windows)]
fn confirm_opened(
    file: &File,
    _opened: &Metadata,
    root: &Path,
    forbidden: &[PathBuf],
    _joined: &Path,
) -> Result<(), Containment> {
    let location = crate::handle_path::final_path(file)?;
    Ok(check_location(root, forbidden, &location)?)
}

/// Checks that the handle that was opened is a file inside the root: on Unix by the identity of the file the path names
/// now. A window between this check and the read remains; decision 0103 records it.
#[cfg(unix)]
fn confirm_opened(
    _file: &File,
    opened: &Metadata,
    root: &Path,
    forbidden: &[PathBuf],
    joined: &Path,
) -> Result<(), Containment> {
    use std::os::unix::fs::MetadataExt;
    let location = resolve(joined)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    check_location(root, forbidden, &location)?;
    let named = fs::metadata(&location)?;
    if named.dev() == opened.dev() && named.ino() == opened.ino() {
        Ok(())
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
