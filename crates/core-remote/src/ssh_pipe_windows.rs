//! The owner-only endpoint of one ssh run's prompts, on Windows: a named pipe whose DACL admits only its owner, and
//! whose client checks that the server process runs as this user (decision 0139). Decision 0007 allows `unsafe` in
//! this named Windows module only; each block states the invariant it relies on. `ssh_endpoint` is the Unix twin.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::io::{self, Read, Write};
use std::ptr::{null, null_mut};
use std::thread;
use std::time::{Duration, Instant};

use uuid::Uuid;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
    GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    EqualSid, GetTokenInformation, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::ssh_askpass::AskpassError;

/// The pipe's name starts with this, so a pipe of another program is never mistaken for ours.
const NAME_PREFIX: &str = r"\\.\pipe\massorca-askpass-";
/// Owner rights only, full access, no inherited ACEs: no other user, nor a group, may open the pipe.
const OWNER_ONLY_SDDL: &str = "D:P(A;;GA;;;OW)";
const PIPE_BUFFER: u32 = 4096;
/// A busy pipe is retried this long: the broker may not yet be waiting for its first connection.
const BUSY_WAIT: Duration = Duration::from_secs(5);
const BUSY_RETRY: Duration = Duration::from_millis(20);

/// A pipe handle kept as an integer, so the listener can move to the thread that serves it. One owner closes it.
#[derive(Clone, Copy)]
struct Pipe(isize);

impl Pipe {
    fn of(handle: HANDLE) -> Self {
        Self(handle as isize)
    }

    fn get(self) -> HANDLE {
        self.0 as HANDLE
    }
}

/// The endpoint one ssh run listens on for its prompts: one named pipe instance, reused connection by connection.
pub struct Listener {
    pipe: Pipe,
    endpoint: String,
}

/// One connection. A server side disconnects when dropped, so the pipe listens again; a client side closes.
pub struct Connection {
    pipe: Pipe,
    server: bool,
}

impl Listener {
    /// A new pipe that only this user can open. It is created first, so a client that starts later finds it.
    pub fn bind() -> Result<Self, AskpassError> {
        let endpoint = format!("{NAME_PREFIX}{}", short_id());
        let name = wide(&endpoint);
        let descriptor = Descriptor::owner_only()?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: 0,
        };
        // SAFETY: `name` is NUL-terminated and `attributes` points at `descriptor`, which lives until this function
        // returns; the call copies the descriptor into the pipe, and no overlapped I/O is requested.
        let handle = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                PIPE_BUFFER,
                PIPE_BUFFER,
                0,
                &attributes,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(AskpassError::Start(format!(
                "the prompt pipe could not be made (error {})",
                last_error()
            )));
        }
        Ok(Self {
            pipe: Pipe::of(handle),
            endpoint,
        })
    }

    /// The name to hand to the helper in `ENDPOINT_ENV`.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Waits for a client. Blocks until one connects, or until `poke` connects to wake it.
    pub fn accept(&self) -> io::Result<Connection> {
        // SAFETY: the pipe handle stays open until this listener drops; no overlapped I/O is used.
        let connected = unsafe { ConnectNamedPipe(self.pipe.get(), null_mut()) };
        if connected == 0 {
            let error = last_error();
            // A client that connected before this call is already connected, which is what it waits for.
            if error != ERROR_PIPE_CONNECTED {
                return Err(io::Error::from_raw_os_error(error as i32));
            }
        }
        Ok(Connection {
            pipe: self.pipe,
            server: true,
        })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // SAFETY: the listener is the only owner of this handle, and it is closed once.
        unsafe { CloseHandle(self.pipe.get()) };
    }
}

impl Connection {
    /// Named pipes here are synchronous, so these bounds cannot be applied. A read ends when the other end closes, and
    /// the broker bounds its own wait for the user (decision 0139).
    pub fn set_timeouts(&self, _read: Duration, _write: Duration) -> io::Result<()> {
        Ok(())
    }
}

impl Read for Connection {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut read = 0_u32;
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: `buf` is valid for `len` writes for the duration of the call, and the handle is open.
        let ok = unsafe {
            ReadFile(
                self.pipe.get(),
                buf.as_mut_ptr(),
                len,
                &mut read,
                null_mut(),
            )
        };
        if ok == 0 {
            let error = last_error();
            // The other end closed: the end of the stream, as for a socket.
            if error == ERROR_BROKEN_PIPE {
                return Ok(0);
            }
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        Ok(read as usize)
    }
}

impl Write for Connection {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut written = 0_u32;
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: `buf` is valid for `len` reads for the duration of the call, and the handle is open.
        let ok = unsafe { WriteFile(self.pipe.get(), buf.as_ptr(), len, &mut written, null_mut()) };
        if ok == 0 {
            return Err(io::Error::from_raw_os_error(last_error() as i32));
        }
        Ok(written as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        // SAFETY: the handle is open; this only waits until the other end has read what was written.
        let ok = unsafe { FlushFileBuffers(self.pipe.get()) };
        if ok == 0 {
            return Err(io::Error::from_raw_os_error(last_error() as i32));
        }
        Ok(())
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let handle = self.pipe.get();
        // SAFETY: a server side borrows the listener's handle, which stays open; a client side owns its handle.
        unsafe {
            if self.server {
                FlushFileBuffers(handle);
                DisconnectNamedPipe(handle);
            } else {
                CloseHandle(handle);
            }
        }
    }
}

/// Connects to the pipe at `endpoint`, after checking that its server runs as this user. A missing pipe is refused at
/// once; a busy one is retried for a short time, since the broker may still be starting to wait.
pub fn connect(endpoint: &str) -> Result<Connection, AskpassError> {
    let name = wide(endpoint);
    let deadline = Instant::now() + BUSY_WAIT;
    let handle = loop {
        match open_once(&name) {
            Ok(handle) => break handle,
            Err(ERROR_PIPE_BUSY) if Instant::now() < deadline => thread::sleep(BUSY_RETRY),
            Err(ERROR_FILE_NOT_FOUND) => return Err(AskpassError::NoBroker),
            Err(error) => {
                return Err(AskpassError::Unusable(format!(
                    "the prompt endpoint cannot be opened (error {error})"
                )));
            }
        }
    };
    let connection = Connection {
        pipe: Pipe::of(handle),
        server: false,
    };
    check_server_owner(handle)?;
    Ok(connection)
}

/// Wakes a listener blocked in `accept`. One attempt only: a broker that is busy answering needs no wake-up.
pub fn poke(endpoint: &str) {
    if let Ok(handle) = open_once(&wide(endpoint)) {
        // SAFETY: the handle was just returned by a successful open and is closed once.
        unsafe { CloseHandle(handle) };
    }
}

/// Named pipes have no file to remove: the pipe goes when its last handle closes.
pub fn remove(_endpoint: &str) {}

/// One attempt to open the pipe for reading and writing, with no security attributes and no template.
fn open_once(name: &[u16]) -> Result<HANDLE, u32> {
    // SAFETY: `name` is NUL-terminated and lives across the call; null is allowed for the optional pointers.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        Err(last_error())
    } else {
        Ok(handle)
    }
}

/// Refuses a pipe whose server process does not run as this user.
fn check_server_owner(pipe: HANDLE) -> Result<(), AskpassError> {
    let mut server: u32 = 0;
    // SAFETY: `pipe` is an open pipe handle, and `server` is a valid out pointer.
    if unsafe { GetNamedPipeServerProcessId(pipe, &mut server) } == 0 {
        return Err(AskpassError::Unusable(format!(
            "the prompt endpoint's owner is unknown (error {})",
            last_error()
        )));
    }
    let theirs = UserSid::of_process(server)?;
    // SAFETY: `GetCurrentProcessId` takes no arguments and cannot fail.
    let ours = UserSid::of_process(unsafe { GetCurrentProcessId() })?;
    // SAFETY: both SIDs point into buffers that `theirs` and `ours` own and keep alive across the call.
    if unsafe { EqualSid(theirs.sid(), ours.sid()) } == 0 {
        return Err(AskpassError::NotOwned);
    }
    Ok(())
}

/// The user SID of a process's token. The token information lives in `u64`s, so the `TOKEN_USER` it starts with is
/// aligned, and the SID stays valid while this value lives.
struct UserSid {
    buffer: Vec<u64>,
}

impl UserSid {
    fn of_process(pid: u32) -> Result<Self, AskpassError> {
        // SAFETY: `OpenProcess` takes no pointers; a null result is checked by `Handle::new`.
        let process =
            Handle::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })
                .ok_or_else(|| {
                    AskpassError::Unusable(format!(
                        "the prompt endpoint's process cannot be read (error {})",
                        last_error()
                    ))
                })?;
        let mut token: HANDLE = null_mut();
        // SAFETY: `token` is a valid out pointer, and the process handle is open.
        if unsafe { OpenProcessToken(process.get(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(AskpassError::Unusable(format!(
                "the prompt endpoint's token cannot be read (error {})",
                last_error()
            )));
        }
        let token = Handle::new(token).ok_or_else(|| {
            AskpassError::Unusable("the prompt endpoint's token is missing".to_owned())
        })?;
        Self::of_token(token.get())
    }

    fn of_token(token: HANDLE) -> Result<Self, AskpassError> {
        let mut needed: u32 = 0;
        // SAFETY: with no buffer, the call only reports the size it needs, which is read back below.
        unsafe { GetTokenInformation(token, TokenUser, null_mut(), 0, &mut needed) };
        if needed == 0 {
            return Err(AskpassError::Unusable(
                "the token reports no user".to_owned(),
            ));
        }
        let mut buffer = vec![0_u64; (needed as usize).div_ceil(size_of::<u64>())];
        // SAFETY: `buffer` holds `needed` bytes and is 8-byte aligned, as `TOKEN_USER` requires.
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast::<c_void>(),
                needed,
                &mut needed,
            )
        };
        if ok == 0 {
            return Err(AskpassError::Unusable(format!(
                "the token user cannot be read (error {})",
                last_error()
            )));
        }
        Ok(Self { buffer })
    }

    fn sid(&self) -> PSID {
        // SAFETY: the buffer starts with the `TOKEN_USER` that `of_token` filled, and `self` keeps it alive.
        unsafe { (*self.buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }
}

/// A security descriptor made from `OWNER_ONLY_SDDL`, freed when dropped.
struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    fn owner_only() -> Result<Self, AskpassError> {
        let sddl = wide(OWNER_ONLY_SDDL);
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: `sddl` is NUL-terminated; on success the call allocates `descriptor`, which `Drop` frees.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(AskpassError::Start(format!(
                "the owner-only descriptor could not be made (error {})",
                last_error()
            )));
        }
        Ok(Self(descriptor))
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by the conversion in `owner_only`, and freed exactly once here.
        unsafe { LocalFree(self.0) };
    }
}

/// A handle that is closed when dropped, for one call's worth of use.
struct Handle(HANDLE);

impl Handle {
    fn new(handle: HANDLE) -> Option<Self> {
        (!handle.is_null()).then_some(Self(handle))
    }

    fn get(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful open call and is closed exactly once.
        unsafe { CloseHandle(self.0) };
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_error() -> u32 {
    // SAFETY: reads the calling thread's last error code; takes no pointers.
    unsafe { GetLastError() }
}

/// Twelve hex digits of a new UUID: enough that two runs never share a pipe name.
fn short_id() -> String {
    let id = Uuid::new_v4().simple().to_string();
    id[..12].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pipe_is_created_with_the_owner_only_descriptor() {
        assert_eq!(OWNER_ONLY_SDDL, "D:P(A;;GA;;;OW)");
        let listener = Listener::bind().expect("a pipe");
        assert!(listener.endpoint().starts_with(NAME_PREFIX));
    }

    #[test]
    fn a_connection_from_this_user_carries_bytes_both_ways() {
        let listener = Listener::bind().expect("a pipe");
        let endpoint = listener.endpoint().to_owned();
        let server = thread::spawn(move || {
            let mut connection = listener.accept().expect("a client");
            let mut buf = [0_u8; 5];
            connection.read_exact(&mut buf).expect("five bytes");
            connection.write_all(&buf).expect("the echo");
            connection.flush().expect("flushed");
            buf
        });
        let mut client = connect(&endpoint).expect("this user's pipe");
        client.write_all(b"hello").expect("written");
        let mut reply = [0_u8; 5];
        client.read_exact(&mut reply).expect("echoed");
        assert_eq!(&reply, b"hello");
        assert_eq!(&server.join().expect("the server ends"), b"hello");
    }

    #[test]
    fn a_missing_pipe_is_refused_at_once() {
        let missing = format!("{NAME_PREFIX}{}", short_id());
        assert!(matches!(connect(&missing), Err(AskpassError::NoBroker)));
    }
}
