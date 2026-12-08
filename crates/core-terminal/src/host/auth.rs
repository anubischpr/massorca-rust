//! Owner-only token auth and atomic owner-only file writes.

use std::fmt::{self, Write as _};
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use massorca_profile::Profile;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

pub const TOKEN_FILE: &str = "terminal-host.token";

#[derive(Clone)]
pub struct HostToken(Zeroizing<String>);

impl HostToken {
    pub fn generate() -> io::Result<Self> {
        let mut raw = [0_u8; 32];
        getrandom::fill(&mut raw).map_err(|_| io::Error::other("rng failed"))?;
        let mut hex = Zeroizing::new(String::with_capacity(64));
        for b in raw {
            let _ = write!(&mut *hex, "{b:02x}");
        }
        Ok(Self(hex))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn verify(&self, cand: &str) -> bool {
        self.0.as_bytes().ct_eq(cand.as_bytes()).into()
    }
}

impl fmt::Debug for HostToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HostToken(<redacted>)")
    }
}

#[must_use]
pub fn token_path(p: &Profile) -> PathBuf {
    p.dir().join(TOKEN_FILE)
}

pub fn write_token(p: &Profile, tok: &HostToken) -> io::Result<()> {
    write_owner_only_atomic(&token_path(p), tok.as_str().as_bytes())
}

pub fn read_token(p: &Profile) -> io::Result<HostToken> {
    let e = io::Error::new;
    let path = token_path(p);
    let meta = fs::symlink_metadata(&path)?;
    if !meta.is_file() {
        return Err(e(ErrorKind::InvalidData, "not a file"));
    }
    #[cfg(windows)]
    let ok = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x0400 == 0 && massorca_profile::has_owner_only_dacl(&path)?
    };
    #[cfg(unix)]
    let ok = {
        use std::os::unix::fs::MetadataExt;
        meta.uid() == massorca_profile::current_uid() && meta.mode() & 0o077 == 0
    };
    if !ok {
        return Err(e(ErrorKind::PermissionDenied, "not owner-only"));
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let mut buf = Zeroizing::new(Vec::with_capacity(1025));
    opts.open(&path)?.take(1025).read_to_end(&mut buf)?;
    if buf.len() > 1024 {
        return Err(e(ErrorKind::InvalidData, "too large"));
    }
    let text = std::str::from_utf8(&buf)
        .map_err(|_| e(ErrorKind::InvalidData, "utf8"))?
        .trim();
    if text.is_empty() {
        return Err(e(ErrorKind::InvalidData, "empty token"));
    }
    Ok(HostToken(Zeroizing::new(text.to_owned())))
}

pub(crate) fn write_owner_only_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let dir = path.parent().ok_or(ErrorKind::InvalidInput)?;
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or(ErrorKind::InvalidInput)?;
    let tmp = dir.join(format!(".{name}.tmp-{}", uuid::Uuid::now_v7().simple()));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let res = opts.open(&tmp).and_then(|mut f| {
        #[cfg(windows)]
        massorca_profile::restrict_to_owner(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    });
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}
