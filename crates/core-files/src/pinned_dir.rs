//! A directory listed through the handle that was checked (decision 0136): once the handle passes the location check,
//! its entries are read from it, so a folder swapped for a link after the check cannot change what is listed.
#![allow(unsafe_code)]

use std::ffi::OsString;
use std::fs::{File, Metadata};
use std::io;
use std::path::Path;

/// What an entry is, without following a link. A junction is a `Symlink`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    Symlink,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryDetails {
    pub kind: EntryKind,
    pub size: u64,
    pub modified_ms: Option<i64>,
    /// A Windows reparse point of any kind, a link or a placeholder such as a cloud file's; never set on Unix.
    pub reparse_point: bool,
}

/// Names read from a directory up to a cap, and whether more were left unread.
#[derive(Debug, Clone)]
pub struct CappedItems {
    pub items: Vec<DirItem>,
    pub more: bool,
}

/// One name in a pinned directory. Windows reads its details with the name; Unix reads them on [`PinnedDir::describe`].
#[derive(Debug, Clone)]
pub struct DirItem {
    pub name: OsString,
    details: Option<EntryDetails>,
}

/// An open directory that passed the location check.
#[derive(Debug)]
pub struct PinnedDir {
    handle: File,
}

impl PinnedDir {
    /// Opens `location` as a directory, and the metadata of the opened handle.
    pub(crate) fn open(location: &Path) -> io::Result<(Self, Metadata)> {
        let handle = platform::open(location)?;
        let metadata = handle.metadata()?;
        Ok((Self { handle }, metadata))
    }

    pub(crate) fn handle(&self) -> &File {
        &self.handle
    }

    /// Every name in the directory but `.` and `..`, in the order the file system gives them.
    pub fn items(&self) -> io::Result<Vec<DirItem>> {
        platform::items(&self.handle, usize::MAX).map(|capped| capped.items)
    }

    /// At most `max` names, as [`Self::items`] gives them, and whether the directory holds more: reading stops there,
    /// so a huge directory costs no more than the cap (decision 0185).
    pub fn items_up_to(&self, max: usize) -> io::Result<CappedItems> {
        platform::items(&self.handle, max)
    }

    /// The details of `item`, read relative to this handle without following a link; `None` when they cannot be read.
    pub fn describe(&self, item: &DirItem) -> Option<EntryDetails> {
        item.details
            .or_else(|| platform::describe(&self.handle, &item.name))
    }
}

#[cfg(unix)]
mod platform {
    use std::ffi::{CStr, CString, OsStr, OsString};
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;

    use super::{CappedItems, DirItem, EntryDetails, EntryKind};

    pub(super) fn open(location: &Path) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NONBLOCK)
            .open(location)
    }

    pub(super) fn items(handle: &File, max: usize) -> io::Result<CappedItems> {
        // SAFETY: the descriptor belongs to `handle`, which outlives the call; the duplicate is owned by `dir` below.
        let duplicate = unsafe { libc::fcntl(handle.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
        if duplicate < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `duplicate` is an open directory descriptor that `fdopendir` takes over.
        let dir = unsafe { libc::fdopendir(duplicate) };
        if dir.is_null() {
            let error = io::Error::last_os_error();
            // SAFETY: `fdopendir` failed, so `duplicate` is still ours to close.
            unsafe { libc::close(duplicate) };
            return Err(error);
        }
        let mut items = Vec::new();
        let mut more = false;
        // SAFETY: `dir` is a valid stream until `closedir`; each entry is read before the next `readdir`.
        unsafe {
            libc::rewinddir(dir);
            loop {
                let entry = libc::readdir(dir);
                if entry.is_null() {
                    break;
                }
                let name = CStr::from_ptr((*entry).d_name.as_ptr()).to_bytes();
                if name != b"." && name != b".." {
                    if items.len() >= max {
                        more = true;
                        break;
                    }
                    items.push(DirItem {
                        name: OsString::from_vec(name.to_vec()),
                        details: None,
                    });
                }
            }
            libc::closedir(dir);
        }
        Ok(CappedItems { items, more })
    }

    pub(super) fn describe(handle: &File, name: &OsStr) -> Option<EntryDetails> {
        let name = CString::new(name.as_bytes()).ok()?;
        // SAFETY: an all-zero `stat` is a valid value for `fstatat` to overwrite.
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: the descriptor belongs to `handle`, `name` is NUL-terminated, and `stat` is writable.
        let result = unsafe {
            libc::fstatat(
                handle.as_raw_fd(),
                name.as_ptr(),
                &mut stat,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if result != 0 {
            return None;
        }
        let kind = match stat.st_mode & libc::S_IFMT {
            libc::S_IFREG => EntryKind::File,
            libc::S_IFDIR => EntryKind::Dir,
            libc::S_IFLNK => EntryKind::Symlink,
            _ => EntryKind::Other,
        };
        // `time_t` and `c_long` are narrower than `i64` on 32-bit targets.
        #[allow(clippy::useless_conversion)]
        let (seconds, nanos) = (
            i64::try_from(stat.st_mtime).ok()?,
            i64::try_from(stat.st_mtime_nsec).ok()?,
        );
        Some(EntryDetails {
            kind,
            size: u64::try_from(stat.st_size).unwrap_or(0),
            modified_ms: seconds
                .checked_mul(1_000)
                .and_then(|ms| ms.checked_add(nanos / 1_000_000)),
            reparse_point: false,
        })
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::{OsStr, OsString};
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::mem::{offset_of, size_of};
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    use windows_sys::Win32::Foundation::ERROR_NO_MORE_FILES;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FULL_DIR_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FileFullDirectoryInfo, FileFullDirectoryRestartInfo, GetFileInformationByHandleEx,
    };

    use super::{CappedItems, DirItem, EntryDetails, EntryKind};

    /// A reparse tag with this bit names another place: a symlink or a junction.
    const NAME_SURROGATE: u32 = 0x2000_0000;
    /// 100-nanosecond intervals from 1601 to 1970.
    const UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;

    pub(super) fn open(location: &Path) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(location)
    }

    pub(super) fn items(handle: &File, max: usize) -> io::Result<CappedItems> {
        let mut buffer = vec![0_u64; 8 * 1024];
        let bytes = buffer.len() * size_of::<u64>();
        let capacity = u32::try_from(bytes).unwrap_or(u32::MAX);
        let mut items = Vec::new();
        // The handle keeps its place between listings, so each listing starts again from the top.
        let mut class = FileFullDirectoryRestartInfo;
        loop {
            // SAFETY: the handle belongs to `handle`, and `buffer` holds `capacity` writable, 8-aligned bytes.
            let read = unsafe {
                GetFileInformationByHandleEx(
                    handle.as_raw_handle(),
                    class,
                    buffer.as_mut_ptr().cast(),
                    capacity,
                )
            };
            if read == 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == i32::try_from(ERROR_NO_MORE_FILES).ok() {
                    return Ok(CappedItems { items, more: false });
                }
                return Err(error);
            }
            class = FileFullDirectoryInfo;
            parse(&buffer, bytes, &mut items);
            if items.len() > max {
                items.truncate(max);
                return Ok(CappedItems { items, more: true });
            }
        }
    }

    /// The records the system wrote into `buffer`, each `NextEntryOffset` bytes after the one before.
    fn parse(buffer: &[u64], bytes: usize, items: &mut Vec<DirItem>) {
        let base = buffer.as_ptr().cast::<u8>();
        let header = offset_of!(FILE_FULL_DIR_INFO, FileName);
        let mut offset = 0_usize;
        while offset + size_of::<FILE_FULL_DIR_INFO>() <= bytes {
            // SAFETY: a whole record header lies inside the buffer at `offset`, where the system wrote one.
            let info: FILE_FULL_DIR_INFO =
                unsafe { std::ptr::read_unaligned(base.add(offset).cast()) };
            let units = info.FileNameLength as usize / 2;
            if offset + header + units * 2 > bytes {
                return;
            }
            let name: Vec<u16> = (0..units)
                .map(|index| {
                    // SAFETY: the name's `units` code units lie inside the buffer, as checked above.
                    unsafe {
                        std::ptr::read_unaligned(base.add(offset + header).cast::<u16>().add(index))
                    }
                })
                .collect();
            let name = OsString::from_wide(&name);
            if name != OsStr::new(".") && name != OsStr::new("..") {
                items.push(DirItem {
                    details: Some(details(&info)),
                    name,
                });
            }
            if info.NextEntryOffset == 0 {
                return;
            }
            offset += info.NextEntryOffset as usize;
        }
    }

    fn details(info: &FILE_FULL_DIR_INFO) -> EntryDetails {
        // For a reparse point, `EaSize` holds the reparse tag.
        let reparse_point = info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
        let kind = if reparse_point && info.EaSize & NAME_SURROGATE != 0 {
            EntryKind::Symlink
        } else if info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            EntryKind::Dir
        } else {
            EntryKind::File
        };
        EntryDetails {
            kind,
            size: u64::try_from(info.EndOfFile).unwrap_or(0),
            modified_ms: info
                .LastWriteTime
                .checked_sub(UNIX_EPOCH_TICKS)
                .map(|ticks| ticks / 10_000),
            reparse_point,
        }
    }

    pub(super) fn describe(_handle: &File, _name: &OsStr) -> Option<EntryDetails> {
        None
    }
}
