//! Test support for the usage endpoints: a fake loopback endpoint and an in-memory log capture. Each test points its
//! own kind at its own port, so no test reaches a real vendor host.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use tracing_subscriber::fmt::MakeWriter;

/// A loopback port that answers every request with one reply and keeps each request's head.
pub(super) struct Fake {
    pub(super) origin: String,
    heads: Arc<Mutex<Vec<String>>>,
}

impl Fake {
    /// Serves `reply`, the raw bytes of an HTTP answer, to every request.
    pub(super) fn serve(reply: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
        let origin = format!("http://{}", listener.local_addr().expect("its address"));
        let heads = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&heads);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut head = Vec::new();
                let mut byte = [0_u8; 1];
                while !head.ends_with(b"\r\n\r\n") && head.len() < 65_536 {
                    match stream.read(&mut byte) {
                        Ok(1) => head.push(byte[0]),
                        _ => break,
                    }
                }
                seen.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(String::from_utf8_lossy(&head).into_owned());
                let _ = stream.write_all(&reply);
            }
        });
        Self { origin, heads }
    }

    /// The head of each request received so far.
    pub(super) fn heads(&self) -> Vec<String> {
        self.heads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// An HTTP/1.1 answer with `status`, the extra header lines `extra` and `body`.
pub(super) fn reply(status: &str, extra: &str, body: &[u8]) -> Vec<u8> {
    let mut reply = format!(
        "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    reply.extend_from_slice(body);
    reply
}

/// Every formatted log line, in memory.
#[derive(Clone, Default)]
pub(super) struct Captured(Arc<Mutex<Vec<u8>>>);

/// Held by every test that sets a vendor origin override, or relies on there being none: the overrides are one map for the
/// whole test binary, so two such tests at once would read each other's origin (or none). A test that also captures log
/// lines takes [`log_capture_lock`] first.
pub(super) fn origin_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Held by every test that captures log lines: tracing caches whether a call site is enabled for all threads, and two
/// capture subscribers coming and going at once can leave a call site cached as disabled for one of them.
///
/// It also installs, once, a global subscriber at trace that writes nowhere: with it every call site is cached as enabled,
/// so a thread that logs before any capture subscriber exists can no longer cache one as disabled for the others.
pub(super) fn log_capture_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    static GLOBAL: std::sync::Once = std::sync::Once::new();
    GLOBAL.call_once(|| {
        let sink = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(std::io::sink)
            .finish();
        // Another test may have set one already; any global subscriber at trace serves.
        let _ = tracing::subscriber::set_global_default(sink);
    });
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Captured {
    /// What was logged so far.
    pub(super) fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
    }
}

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Captured {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}
