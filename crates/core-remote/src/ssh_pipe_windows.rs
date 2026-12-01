//! The owner-only endpoint of one ssh run's prompts, on Windows: a named pipe owned by this user, whose DACL admits that
//! user's SID only, and whose client checks that the server process runs as this user (decision 0139). Every read,
//! write and wait for the peer is overlapped and bounded, so a silent peer cannot hold the pipe. Decision 0007 allows
//! `unsafe` in this named Windows module only; each block states the invariant it relies on. `ssh_endpoint` is the
//! Unix twin.
#![allow(unsafe_code)]

use std::cell::Cell;
use std::ffi::c_void;
use std::io::{self, Read, Write};
use std::ptr::{null, null_mut};
use std::thread;
use std::time::{Duration, Instant};

use uuid::Uuid;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_PIPE_BUSY,
    ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
    LocalFree, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    EqualSid, GetTokenInformation, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows_sys::Win32::System::IO::{
    CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcessId, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::ssh_askpass::AskpassError;

/// The pipe's name starts with this, so a pipe of another program is never mistaken for ours.
const NAME_PREFIX: &str = r"\\.\pipe\massorca-askpass-";
const PIPE_BUFFER: u32 = 4096;
/// A busy pipe is retried this long: the broker may not yet be waiting for its first connection.
const BUSY_WAIT: Duration = Duration::from_secs(5);
const BUSY_RETRY: Duration = Duration::from_millis(20);
/// The bound on a read or a write until `set_timeouts` sets its own.
const DEFAULT_WAIT: Duration = Duration::from_secs(10);

/// A handle kept as an integer, so the listener can move to the thread that serves it. One owner closes it.
#[derive(Clone, Copy)]
struct Raw(isize);

impl Raw {
    fn of(handle: HANDLE) -> Self {
        Self(handle as isize)
    }

    fn get(self) -> HANDLE {
        self.0 as HANDLE
    }
}

/// A manual-reset event that one overlapped operation at a time signals, closed when dropped.
struct Event(Raw);

impl Event {
    fn new() -> io::Result<Self> {
        // SAFETY: no security attributes and no name; a null result is checked below.
        let handle = unsafe { CreateEventW(null(), 1, 0, null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(Raw::of(handle)))
    }

    fn get(&self) -> HANDLE {
        self.0.get()
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the event came from `CreateEventW`, is owned here alone, and is closed once.
        unsafe { CloseHandle(self.get()) };
    }
}

/// The endpoint one ssh run listens on for its prompts: one named pipe instance, reused connection by connection.
pub struct Listener {
    pipe: Raw,
    endpoint: String,
    connected: Event,
}

/// One connection. A server side waits, bounded, for its client to close, then disconnects so the pipe listens again;
/// a client side closes.
pub struct Connection {
    pipe: Raw,
    server: bool,
    done: Event,
    read_wait: Cell<Duration>,
    write_wait: Cell<Duration>,
}

impl Listener {
    /// A new pipe that only this user can open. It is created first, so a client that starts later finds it.
    pub fn bind() -> Result<Self, AskpassError> {
        let endpoint = format!("{NAME_PREFIX}{}", short_id());
        let name = wide(&endpoint);
        let descriptor = Descriptor::this_user_only()?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: 0,
        };
        let connected = Event::new().map_err(|error| {
            AskpassError::Start(format!("the prompt pipe could not be made: {error}"))
        })?;
        // SAFETY: `name` is NUL-terminated and `attributes` points at `descriptor`, which lives until this function
        // returns; the call copies the descriptor into the pipe.
        let handle = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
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
            pipe: Raw::of(handle),
            endpoint,
            connected,
        })
    }

    /// The name to hand to the helper in `ENDPOINT_ENV`.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Waits for a client. Blocks until one connects, or until `poke` connects to wake it.
    pub fn accept(&self) -> io::Result<Connection> {
        let pipe = self.pipe.get();
        let mut overlapped = OVERLAPPED {
            hEvent: self.connected.get(),
            ..Default::default()
        };
        // SAFETY: the pipe stays open while this listener lives, and `overlapped` outlives the operation: a pending
        // connect is waited for below before this function returns.
        let connected = unsafe { ConnectNamedPipe(pipe, &mut overlapped) };
        if connected == 0 {
            match last_error() {
                // A client that connected before this call is already connected, which is what it waits for.
                ERROR_PIPE_CONNECTED => {}
                ERROR_IO_PENDING => {
                    let mut ignored = 0_u32;
                    // SAFETY: waits until the connect started above finishes, so `overlapped` is no longer in use.
                    if unsafe { GetOverlappedResult(pipe, &overlapped, &mut ignored, 1) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                error => return Err(os_error(error)),
            }
        }
        Ok(Connection {
            pipe: self.pipe,
            server: true,
            done: Event::new()?,
            read_wait: Cell::new(DEFAULT_WAIT),
            write_wait: Cell::new(DEFAULT_WAIT),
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
    /// Bounds how long a read or a write may wait, so a silent peer ends the exchange instead of holding the pipe.
    pub fn set_timeouts(&self, read: Duration, write: Duration) -> io::Result<()> {
        self.read_wait.set(read);
        self.write_wait.set(write);
        Ok(())
    }

    fn read_within(&self, buf: &mut [u8], wait: Duration) -> io::Result<usize> {
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        let pointer = buf.as_mut_ptr();
        let read = self.transfer(wait, |overlapped| {
            // SAFETY: `buf` is valid for `len` writes and outlives the operation, since `transfer` returns only once
            // it has finished; the byte count is read from the OVERLAPPED, as overlapped I/O requires.
            unsafe { ReadFile(self.pipe.get(), pointer, len, null_mut(), overlapped) }
        });
        match read {
            // The other end closed: the end of the stream, as for a socket.
            Err(error) if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => Ok(0),
            other => other.map(|read| read as usize),
        }
    }

    /// Runs one overlapped operation that `start` begins, and waits for it at most `wait`. A late operation is
    /// cancelled and waited for, so neither the OVERLAPPED nor the caller's buffer is used after this returns.
    fn transfer(
        &self,
        wait: Duration,
        start: impl FnOnce(*mut OVERLAPPED) -> windows_sys::core::BOOL,
    ) -> io::Result<u32> {
        let pipe = self.pipe.get();
        let mut overlapped = OVERLAPPED {
            hEvent: self.done.get(),
            ..Default::default()
        };
        if start(&mut overlapped) == 0 {
            let error = last_error();
            if error != ERROR_IO_PENDING {
                return Err(os_error(error));
            }
        }
        let mut moved = 0_u32;
        // SAFETY: `overlapped` names the operation started above and lives across the call.
        if unsafe { GetOverlappedResultEx(pipe, &overlapped, &mut moved, millis(wait), 0) } != 0 {
            return Ok(moved);
        }
        let error = last_error();
        if error != WAIT_TIMEOUT {
            return Err(os_error(error));
        }
        // SAFETY: cancels only the operation that `overlapped` names; it is still alive.
        unsafe { CancelIoEx(pipe, &overlapped) };
        // SAFETY: waits until the cancelled operation has finished, so nothing writes to the buffer after this.
        if unsafe { GetOverlappedResult(pipe, &overlapped, &mut moved, 1) } != 0 {
            // It completed just before the cancel.
            return Ok(moved);
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "the prompt pipe did not answer in time",
        ))
    }
}

impl Read for Connection {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_within(buf, self.read_wait.get())
    }
}

impl Write for Connection {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        let pointer = buf.as_ptr();
        let written = self.transfer(self.write_wait.get(), |overlapped| {
            // SAFETY: `buf` is valid for `len` reads and outlives the operation, since `transfer` returns only once
            // it has finished.
            unsafe { WriteFile(self.pipe.get(), pointer, len, null_mut(), overlapped) }
        })?;
        Ok(written as usize)
    }

    /// A completed write is in the pipe. A server side's drop waits, bounded, for the client to read it and close.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if !self.server {
            // SAFETY: a client side owns its handle and closes it once.
            unsafe { CloseHandle(self.pipe.get()) };
            return;
        }
        // A disconnect throws away what the client has not read, so wait for it to close first, at most the write
        // bound: the helper closes as soon as it has read the reply.
        let deadline = Instant::now() + self.write_wait.get();
        let mut scratch = [0_u8; 256];
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.read_within(&mut scratch, left) {
                Ok(1..) => {}
                Ok(0) | Err(_) => break,
            }
        }
        // SAFETY: a server side borrows the listener's handle, which stays open; no operation is pending on it.
        unsafe { DisconnectNamedPipe(self.pipe.get()) };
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
    let done = Event::new().map_err(|error| {
        // SAFETY: the handle was just opened here and is closed once, as no `Connection` owns it yet.
        unsafe { CloseHandle(handle) };
        AskpassError::Unusable(error.to_string())
    })?;
    let connection = Connection {
        pipe: Raw::of(handle),
        server: false,
        done,
        read_wait: Cell::new(DEFAULT_WAIT),
        write_wait: Cell::new(DEFAULT_WAIT),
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

/// One attempt to open the pipe for overlapped reading and writing. The security quality of service lets the server
/// identify this client but never impersonate it.
fn open_once(name: &[u16]) -> Result<HANDLE, u32> {
    // SAFETY: `name` is NUL-terminated and lives across the call; null is allowed for the optional pointers.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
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
    let ours = UserSid::of_this_process()?;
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
    fn of_this_process() -> Result<Self, AskpassError> {
        // SAFETY: `GetCurrentProcessId` takes no arguments and cannot fail.
        Self::of_process(unsafe { GetCurrentProcessId() })
    }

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

    /// The SID in its `S-1-...` text form.
    fn to_text(&self) -> Result<String, AskpassError> {
        let mut text: *mut u16 = null_mut();
        // SAFETY: the SID is valid while `self` lives; on success the call allocates `text`, freed below.
        if unsafe { ConvertSidToStringSidW(self.sid(), &mut text) } == 0 {
            return Err(AskpassError::Start(format!(
                "this user's SID cannot be read (error {})",
                last_error()
            )));
        }
        let mut len = 0_usize;
        // SAFETY: the conversion returns a NUL-terminated string, so every index up to the NUL is in bounds.
        while unsafe { *text.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: `text` holds `len` initialised UTF-16 units before its NUL, and is freed only after this copy.
        let units = unsafe { std::slice::from_raw_parts(text, len) };
        let sid = String::from_utf16_lossy(units);
        // SAFETY: allocated by `ConvertSidToStringSidW` and freed exactly once, after its last use.
        unsafe { LocalFree(text.cast::<c_void>()) };
        Ok(sid)
    }
}

/// The pipe's descriptor: owned by `sid`, protected from inherited ACEs, and one ACE granting `sid` full access. An
/// owner-rights (`OW`) ACE is not used: an elevated process's objects are owned by the Administrators group, so `OW`
/// would admit every elevated administrator process.
fn this_user_only_sddl(sid: &str) -> String {
    format!("O:{sid}D:P(A;;GA;;;{sid})")
}

/// A security descriptor made from `this_user_only_sddl`, freed when dropped.
struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    fn this_user_only() -> Result<Self, AskpassError> {
        let sid = UserSid::of_this_process()?.to_text()?;
        let sddl = wide(&this_user_only_sddl(&sid));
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
        // SAFETY: allocated by the conversion in `this_user_only`, and freed exactly once here.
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

/// A wait in milliseconds, kept below `INFINITE` so every bound ends.
fn millis(wait: Duration) -> u32 {
    u32::try_from(wait.as_millis()).map_or(u32::MAX - 1, |ms| ms.min(u32::MAX - 1))
}

fn os_error(code: u32) -> io::Error {
    io::Error::from_raw_os_error(i32::try_from(code).unwrap_or(i32::MAX))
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
    fn the_descriptor_names_this_user_as_owner_and_its_only_ace_and_no_owner_rights() {
        let sid = UserSid::of_this_process()
            .and_then(|user| user.to_text())
            .expect("this user's SID");
        assert!(sid.starts_with("S-1-"), "{sid}");
        let sddl = this_user_only_sddl(&sid);
        assert_eq!(sddl, format!("O:{sid}D:P(A;;GA;;;{sid})"));
        assert!(!sddl.contains("OW"), "{sddl}");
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
        drop(client);
        assert_eq!(&server.join().expect("the server ends"), b"hello");
    }

    #[test]
    fn a_read_from_a_silent_peer_ends_at_its_bound_and_the_server_lets_go() {
        let listener = Listener::bind().expect("a pipe");
        let endpoint = listener.endpoint().to_owned();
        let server = thread::spawn(move || {
            let mut connection = listener.accept().expect("a client");
            let bound = Duration::from_millis(200);
            connection.set_timeouts(bound, bound).expect("bounds");
            let started = Instant::now();
            let mut buf = [0_u8; 1];
            let read = connection.read(&mut buf);
            let read_took = started.elapsed();
            let started = Instant::now();
            drop(connection);
            (
                read.map_err(|error| error.kind()),
                read_took,
                started.elapsed(),
            )
        });
        let client = connect(&endpoint).expect("this user's pipe");
        let (read, read_took, drop_took) = server.join().expect("the server ends");
        assert_eq!(read, Err(io::ErrorKind::TimedOut));
        assert!(read_took < Duration::from_secs(5), "{read_took:?}");
        assert!(
            drop_took < Duration::from_secs(5),
            "a client that stays open does not hold the pipe: {drop_took:?}"
        );
        drop(client);
    }

    #[test]
    fn a_missing_pipe_is_refused_at_once() {
        let missing = format!("{NAME_PREFIX}{}", short_id());
        assert!(matches!(connect(&missing), Err(AskpassError::NoBroker)));
    }
}
