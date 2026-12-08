//! Long-path filesystem helpers (TERM-18): avoids `PATH_MAX` (`ENAMETOOLONG`) failures and
//! silent truncation on Linux/Unix when workspace paths, shells, or interpreters live in deep
//! directories.

use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub(crate) enum DirCheckError {
    NotFound,
    NotDirectory,
    Io(io::Error),
}

/// Verifies that `path` exists and is a directory, handling Unix paths beyond `PATH_MAX`.
pub(crate) fn check_dir(path: &Path) -> Result<(), DirCheckError> {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(DirCheckError::NotDirectory),
        Err(error) if is_name_too_long(&error) => unix_check_dir(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(DirCheckError::NotFound),
        Err(error) => Err(DirCheckError::Io(error)),
    }
}

/// Returns `true` if `path` resolves to a regular file, including Unix paths beyond `PATH_MAX`.
pub(crate) fn is_file(path: &Path) -> bool {
    match std::fs::metadata(path) {
        Ok(metadata) => metadata.is_file(),
        Err(error) if is_name_too_long(&error) => unix_is_file(path),
        Err(_) => false,
    }
}

#[cfg(unix)]
pub(crate) fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(path) {
        Ok(metadata) => metadata.is_file() && metadata.permissions().mode() & 0o111 != 0,
        Err(error) if is_name_too_long(&error) => unix_is_executable_mode(path),
        Err(_) => false,
    }
}

#[cfg(unix)]
pub(crate) fn open_read(path: &Path) -> io::Result<std::fs::File> {
    match std::fs::File::open(path) {
        Ok(file) => Ok(file),
        Err(error) if is_name_too_long(&error) => unix_impl::open_read(path),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
pub(crate) fn check_executable_file(path: &Path) -> io::Result<()> {
    match std::fs::metadata(path) {
        Ok(metadata) => {
            if !metadata.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "not a regular file",
                ));
            }
            rustix::fs::access(path, rustix::fs::Access::EXEC_OK)
                .map_err(|error| io::Error::new(io::ErrorKind::PermissionDenied, error.to_string()))
        }
        Err(error) if is_name_too_long(&error) => unix_impl::check_executable_file(path),
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn prepare_spawn_cwd(cwd: &Path) -> io::Result<(PathBuf, Option<std::os::fd::OwnedFd>)> {
    match std::fs::metadata(cwd) {
        Ok(metadata) if metadata.is_dir() => Ok((cwd.to_path_buf(), None)),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "not a directory",
        )),
        Err(error) if is_name_too_long(&error) => unix_impl::prepare_linux_spawn_cwd(cwd),
        Err(error) => Err(error),
    }
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code, reason = "only Linux uses /proc/self/fd spawn fallback")]
pub(crate) fn prepare_spawn_cwd(cwd: &Path) -> io::Result<(PathBuf, Option<()>)> {
    Ok((cwd.to_path_buf(), None))
}

fn is_name_too_long(error: &io::Error) -> bool {
    #[cfg(unix)]
    {
        error.raw_os_error() == Some(libc::ENAMETOOLONG)
    }
    #[cfg(not(unix))]
    {
        let _ = error;
        false
    }
}

#[cfg(unix)]
fn unix_check_dir(path: &Path) -> Result<(), DirCheckError> {
    unix_impl::check_dir(path)
}

#[cfg(not(unix))]
fn unix_check_dir(_path: &Path) -> Result<(), DirCheckError> {
    Err(DirCheckError::NotFound)
}

#[cfg(unix)]
fn unix_is_file(path: &Path) -> bool {
    unix_impl::is_file(path)
}

#[cfg(not(unix))]
fn unix_is_file(_path: &Path) -> bool {
    false
}

#[cfg(unix)]
fn unix_is_executable_mode(path: &Path) -> bool {
    unix_impl::is_executable_mode(path)
}

#[cfg(unix)]
mod unix_impl {
    use std::ffi::OsString;
    use std::io;
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::path::{Component, Path, PathBuf};

    use rustix::fs::{Access, AtFlags, CWD, FileType, Mode, OFlags, accessat, openat, statat};
    use rustix::io::Errno;

    use super::DirCheckError;

    fn dir_flags() -> OFlags {
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC
    }

    /// Walks `path` component-by-component with `openat`, avoiding `PATH_MAX` limits.
    pub(super) fn open_dir(path: &Path) -> io::Result<OwnedFd> {
        let mut current: Option<OwnedFd> = None;
        for component in path.components() {
            let next = match component {
                Component::RootDir => openat(CWD, "/", dir_flags(), Mode::empty())?,
                Component::CurDir => match current.take() {
                    Some(fd) => fd,
                    None => openat(CWD, ".", dir_flags(), Mode::empty())?,
                },
                Component::ParentDir => match current.as_ref() {
                    Some(fd) => openat(fd, "..", dir_flags(), Mode::empty())?,
                    None => openat(CWD, "..", dir_flags(), Mode::empty())?,
                },
                Component::Normal(name) => match current.as_ref() {
                    Some(fd) => openat(fd, name, dir_flags(), Mode::empty())?,
                    None => openat(CWD, name, dir_flags(), Mode::empty())?,
                },
                Component::Prefix(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "unsupported path prefix",
                    ));
                }
            };
            current = Some(next);
        }
        match current {
            Some(fd) => Ok(fd),
            None => Err(io::Error::new(io::ErrorKind::NotFound, "empty path")),
        }
    }

    fn split_parent_and_name(path: &Path) -> io::Result<(OwnedFd, OsString)> {
        let mut components: Vec<Component<'_>> = path.components().collect();
        let Some(Component::Normal(name)) = components.pop() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        };
        let parent_path: PathBuf = if components.is_empty() {
            PathBuf::from(".")
        } else {
            components.iter().collect()
        };
        let parent_fd = open_dir(&parent_path)?;
        Ok((parent_fd, name.to_os_string()))
    }

    pub(super) fn check_dir(path: &Path) -> Result<(), DirCheckError> {
        match open_dir(path) {
            Ok(_) => Ok(()),
            Err(error) => match Errno::from_io_error(&error) {
                Some(Errno::NOENT) => Err(DirCheckError::NotFound),
                Some(Errno::NOTDIR) => Err(DirCheckError::NotDirectory),
                _ => Err(DirCheckError::Io(error)),
            },
        }
    }

    pub(super) fn is_file(path: &Path) -> bool {
        let Ok((parent, name)) = split_parent_and_name(path) else {
            return false;
        };
        statat(&parent, &name, AtFlags::empty())
            .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile)
    }

    pub(super) fn is_executable_mode(path: &Path) -> bool {
        let Ok((parent, name)) = split_parent_and_name(path) else {
            return false;
        };
        statat(&parent, &name, AtFlags::empty()).is_ok_and(|stat| {
            FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
                && (stat.st_mode & 0o111) != 0
        })
    }

    pub(super) fn open_read(path: &Path) -> io::Result<std::fs::File> {
        let (parent, name) = split_parent_and_name(path)?;
        let fd = openat(
            &parent,
            &name,
            OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(std::fs::File::from(fd))
    }

    pub(super) fn check_executable_file(path: &Path) -> io::Result<()> {
        let (parent, name) = split_parent_and_name(path)?;
        let stat = statat(&parent, &name, AtFlags::empty())?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        }
        accessat(&parent, &name, Access::EXEC_OK, AtFlags::empty())
            .map_err(|error| io::Error::new(io::ErrorKind::PermissionDenied, error.to_string()))
    }

    #[cfg(target_os = "linux")]
    pub(super) fn prepare_linux_spawn_cwd(cwd: &Path) -> io::Result<(PathBuf, Option<OwnedFd>)> {
        let fd = open_dir(cwd)?;
        let proc_path = PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()));
        Ok((proc_path, Some(fd)))
    }
}

#[cfg(test)]
mod tests {
    use super::{DirCheckError, check_dir, is_file};

    #[test]
    fn check_dir_and_is_file_classify_temp_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(check_dir(dir.path()).is_ok());
        assert!(!is_file(dir.path()));

        let file = dir.path().join("sample.txt");
        std::fs::write(&file, b"hi").expect("write");
        assert!(matches!(check_dir(&file), Err(DirCheckError::NotDirectory)));
        assert!(is_file(&file));

        let missing = dir.path().join("missing");
        assert!(matches!(check_dir(&missing), Err(DirCheckError::NotFound)));
        assert!(!is_file(&missing));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_long_directory_beyond_path_max_is_opened_and_prepared() {
        let root = tempfile::tempdir().expect("tempdir");
        let mut deep = root.path().to_path_buf();
        let seg = "d".repeat(200);
        // 25 segments * 201 bytes > 5000 bytes (> Linux PATH_MAX of 4096).
        for _ in 0..25 {
            deep.push(&seg);
            std::fs::create_dir(&deep).expect("mkdir");
        }
        assert!(deep.as_os_str().len() > 4096);
        assert!(check_dir(&deep).is_ok());

        let script = deep.join("run.sh");
        std::fs::write(&script, "#!/bin/sh\nexit 0\n").expect("write script");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        assert!(is_file(&script));
        assert!(super::is_executable(&script));
        assert!(super::check_executable_file(&script).is_ok());

        let (spawn_cwd, guard) = super::prepare_spawn_cwd(&deep).expect("prepare spawn cwd");
        assert!(spawn_cwd.starts_with("/proc/self/fd/"));
        assert!(guard.is_some());
    }
}
