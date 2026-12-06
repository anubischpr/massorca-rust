//! The owner-only endpoint of one ssh run's prompts, on Unix: a socket in a folder that only this user can enter
//! (decision 0139). `ssh_pipe_windows` has the same functions for Windows.

use std::fs::{self, DirBuilder, Metadata};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

use rustix::process::geteuid;
use uuid::Uuid;

use crate::ssh_askpass::AskpassError;

/// Prefixes the folder's name, so cleanup removes only folders this module made.
const FOLDER_PREFIX: &str = "massorca-askpass-";
const SOCKET_NAME: &str = "prompt.sock";
/// The folder is made owner-only, and checked to stay that way.
const OWNER_ONLY_FOLDER: u32 = 0o700;
/// Group and other permission bits: a folder with any of them set could be entered by someone else.
const OTHERS_ACCESS: u32 = 0o077;

/// The endpoint one ssh run listens on for its prompts.
pub struct Listener {
    socket: UnixListener,
    endpoint: String,
}

/// One connection. The listener's side answers a request; the helper's side sends one.
pub struct Connection(UnixStream);

impl Listener {
    /// A new folder that only this user can enter, with the socket in it. The folder is checked after it is made,
    /// and removed again if anything about it is wrong.
    pub fn bind() -> Result<Self, AskpassError> {
        let folder = std::env::temp_dir().join(format!("{FOLDER_PREFIX}{}", short_id()));
        DirBuilder::new()
            .mode(OWNER_ONLY_FOLDER)
            .create(&folder)
            .map_err(|error| {
                AskpassError::Start(format!("the prompt folder could not be made: {error}"))
            })?;
        let path = folder.join(SOCKET_NAME);
        let bound = check_folder(&folder).and_then(|()| {
            let endpoint = path
                .to_str()
                .ok_or_else(|| AskpassError::Start("the temporary folder is not UTF-8".to_owned()))?
                .to_owned();
            let socket = UnixListener::bind(&path).map_err(|error| {
                AskpassError::Start(format!("the prompt socket could not be made: {error}"))
            })?;
            Ok(Self { socket, endpoint })
        });
        bound.inspect_err(|_| remove(&path.to_string_lossy()))
    }

    /// The path to hand to the helper in `ENDPOINT_ENV`.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Waits for the next connection. Blocks until one arrives, or until `poke` connects to wake it.
    pub fn accept(&self) -> io::Result<Connection> {
        self.socket.accept().map(|(stream, _)| Connection(stream))
    }
}

impl Connection {
    /// Bounds how long a read or a write may wait, so a silent peer ends the exchange instead of holding it.
    pub fn set_timeouts(&self, read: Duration, write: Duration) -> io::Result<()> {
        self.0.set_read_timeout(Some(read))?;
        self.0.set_write_timeout(Some(write))
    }
}

impl Read for Connection {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for Connection {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// Connects to the listener at `endpoint`, after checking that the socket and its folder are this user's and that the
/// folder is closed to others. A missing endpoint is refused at once, never waited for.
pub fn connect(endpoint: &str) -> Result<Connection, AskpassError> {
    let path = Path::new(endpoint);
    let meta = fs::symlink_metadata(path).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => AskpassError::NoBroker,
        _ => AskpassError::Unusable(error.to_string()),
    })?;
    if !meta.file_type().is_socket() {
        return Err(AskpassError::Unusable(
            "the endpoint is not a socket".to_owned(),
        ));
    }
    if !is_this_users(&meta) {
        return Err(AskpassError::NotOwned);
    }
    let folder = path
        .parent()
        .ok_or_else(|| AskpassError::Unusable("the endpoint has no folder".to_owned()))?;
    check_folder(folder)?;
    let stream = UnixStream::connect(path).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => AskpassError::NoBroker,
        _ => AskpassError::Unusable(error.to_string()),
    })?;
    Ok(Connection(stream))
}

/// Wakes a listener blocked in `accept`, so it can see that its run is over. A failure means nothing is listening.
pub fn poke(endpoint: &str) {
    let _ = UnixStream::connect(endpoint);
}

/// Removes the endpoint's socket and its folder. Only a folder this module made is removed; a folder that still holds
/// something else is left alone.
pub fn remove(endpoint: &str) {
    let path = Path::new(endpoint);
    let _ = fs::remove_file(path);
    if let Some(folder) = path.parent() {
        let ours = folder
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(FOLDER_PREFIX));
        if ours {
            let _ = fs::remove_dir(folder);
        }
    }
}

/// Whether `folder` is a real folder of this user with no permission bits for anyone else.
fn check_folder(folder: &Path) -> Result<(), AskpassError> {
    let meta =
        fs::symlink_metadata(folder).map_err(|error| AskpassError::Unusable(error.to_string()))?;
    if !meta.is_dir() {
        return Err(AskpassError::Unusable(
            "the prompt folder is not a folder".to_owned(),
        ));
    }
    if !is_this_users(&meta) {
        return Err(AskpassError::NotOwned);
    }
    if meta.mode() & OTHERS_ACCESS != 0 {
        return Err(AskpassError::Unusable(
            "the prompt folder is open to other users".to_owned(),
        ));
    }
    Ok(())
}

/// Whether the file belongs to this user's effective uid.
fn is_this_users(meta: &Metadata) -> bool {
    meta.uid() == geteuid().as_raw()
}

/// Twelve hex digits of a new UUID: enough that two runs never share a folder name.
fn short_id() -> String {
    let id = Uuid::new_v4().simple().to_string();
    id[..12].to_owned()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::thread;

    use super::*;

    /// Reads `bytes` from a connection and writes them back, once; the answer for the round-trip test.
    fn echo_once(listener: Listener) -> thread::JoinHandle<Vec<u8>> {
        thread::spawn(move || {
            let mut connection = listener.accept().expect("a connection");
            let mut buf = [0_u8; 5];
            connection.read_exact(&mut buf).expect("five bytes");
            connection.write_all(&buf).expect("the echo");
            buf.to_vec()
        })
    }

    #[test]
    fn bytes_round_trip_and_removal_takes_the_socket_and_its_folder() {
        let listener = Listener::bind().expect("an endpoint");
        let endpoint = listener.endpoint().to_owned();
        let folder = Path::new(&endpoint)
            .parent()
            .expect("a folder")
            .to_path_buf();
        assert_eq!(
            fs::metadata(&folder)
                .expect("the folder")
                .permissions()
                .mode()
                & 0o777,
            OWNER_ONLY_FOLDER,
            "the folder is owner-only"
        );
        let server = echo_once(listener);
        let mut client = connect(&endpoint).expect("connects");
        client.write_all(b"hello").expect("written");
        let mut reply = [0_u8; 5];
        client.read_exact(&mut reply).expect("echoed");
        assert_eq!(&reply, b"hello");
        assert_eq!(server.join().expect("the server ends"), b"hello".to_vec());
        remove(&endpoint);
        assert!(!Path::new(&endpoint).exists(), "the socket is gone");
        assert!(!folder.exists(), "the folder is gone");
    }

    #[test]
    fn a_missing_endpoint_is_refused_at_once() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let missing = dir.path().join("massorca-askpass-none").join(SOCKET_NAME);
        let started = std::time::Instant::now();
        match connect(&missing.to_string_lossy()) {
            Err(AskpassError::NoBroker) => {}
            Err(other) => panic!("expected no broker, got {other}"),
            Ok(_) => panic!("nothing listens there"),
        }
        assert!(started.elapsed() < Duration::from_secs(5), "no waiting");
    }

    #[test]
    fn a_socket_in_a_folder_other_users_can_enter_is_refused() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let folder: PathBuf = dir.path().join("open");
        fs::create_dir(&folder).expect("a folder");
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).expect("open it up");
        let path = folder.join(SOCKET_NAME);
        let _socket = UnixListener::bind(&path).expect("a socket");
        match connect(&path.to_string_lossy()) {
            Err(AskpassError::Unusable(message)) => {
                assert!(message.contains("open to other"), "{message}")
            }
            Err(other) => panic!("expected the folder refusal, got {other}"),
            Ok(_) => panic!("a folder others can enter is not used"),
        }
    }

    #[test]
    fn removal_leaves_a_folder_it_did_not_make_alone() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let folder = dir.path().join("someone-elses");
        fs::create_dir(&folder).expect("a folder");
        let path = folder.join(SOCKET_NAME);
        fs::write(&path, b"keep").expect("a file");
        remove(&path.to_string_lossy());
        assert!(folder.exists(), "a folder without our prefix is kept");
    }
}
