//! The request to a fake loopback vendor endpoint: each test points its own fake kind at its own port, so tests never
//! share an override and never reach a real vendor host.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use massorca_core_agents::vendor_endpoint::{check_url, test_hooks};
use tracing_subscriber::fmt::MakeWriter;
use zeroize::Zeroizing;

use super::{Header, UNAUTHORIZED, epoch_ms, get};

const TOKEN: &str = "fake-token-official-7c1e";

/// A loopback port that answers every request with `reply` and keeps each request's head.
struct Fake {
    origin: String,
    heads: Arc<Mutex<Vec<String>>>,
}

impl Fake {
    fn serve(reply: Vec<u8>) -> Self {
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

    fn heads(&self) -> Vec<String> {
        self.heads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

fn reply(status: &str, extra: &str, body: &[u8]) -> Vec<u8> {
    let mut reply = format!(
        "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    reply.extend_from_slice(body);
    reply
}

fn headers() -> Vec<Header> {
    vec![
        ("Authorization", Zeroizing::new(format!("Bearer {TOKEN}"))),
        (
            "anthropic-beta",
            Zeroizing::new("oauth-2025-04-20".to_owned()),
        ),
    ]
}

/// GETs `/usage` on `fake` as the fake kind `kind`.
fn get_from(kind: &str, fake: &Fake) -> Result<Vec<u8>, String> {
    let _override = test_hooks::override_origin(kind, &fake.origin);
    let url = check_url(kind, &format!("{}/usage", fake.origin)).expect("the fake origin passes");
    get(&url, &headers())
}

#[test]
fn a_2xx_answer_gives_its_body_and_the_request_carries_the_headers() {
    let fake = Fake::serve(reply("200 OK", "", br#"{"five_hour":{}}"#));
    let body = get_from("fake-usage-ok", &fake).expect("an answer");
    assert_eq!(body, br#"{"five_hour":{}}"#);
    let heads = fake.heads();
    assert_eq!(heads.len(), 1);
    let head = heads[0].to_ascii_lowercase();
    assert!(head.starts_with("get /usage http/1.1\r\n"), "{head}");
    assert!(
        head.contains(&format!("authorization: bearer {TOKEN}")),
        "{head}"
    );
    assert!(head.contains("anthropic-beta: oauth-2025-04-20"), "{head}");
}

#[test]
fn a_redirect_is_a_failure_and_is_never_followed() {
    let elsewhere = Fake::serve(reply("200 OK", "", b"{}"));
    let fake = Fake::serve(reply(
        "302 Found",
        &format!("Location: {}/stolen\r\n", elsewhere.origin),
        b"",
    ));
    let error = get_from("fake-usage-redirect", &fake).unwrap_err();
    assert!(error.contains("redirect (HTTP 302)"), "{error}");
    assert!(
        elsewhere.heads().is_empty(),
        "the redirect was not followed"
    );
}

#[test]
fn a_429_and_other_statuses_are_failures_that_never_repeat_the_body() {
    let limited = Fake::serve(reply(
        "429 Too Many Requests",
        "Retry-After: 60\r\n",
        b"slow down",
    ));
    let error = get_from("fake-usage-429", &limited).unwrap_err();
    assert!(error.contains("HTTP 429"), "{error}");
    let broken = Fake::serve(reply("500 Internal Server Error", "", TOKEN.as_bytes()));
    let error = get_from("fake-usage-500", &broken).unwrap_err();
    assert!(error.contains("HTTP 500"), "{error}");
    assert!(!error.contains(TOKEN), "{error}");
}

#[test]
fn a_401_is_the_refused_sign_in_and_never_repeats_the_body() {
    let refused = Fake::serve(reply("401 Unauthorized", "", TOKEN.as_bytes()));
    let error = get_from("fake-usage-401", &refused).unwrap_err();
    assert_eq!(error, UNAUTHORIZED);
    let forbidden = Fake::serve(reply("403 Forbidden", "", b"user:profile"));
    let error = get_from("fake-usage-403", &forbidden).unwrap_err();
    assert!(
        error.contains("HTTP 403"),
        "a 403 is another failure: {error}"
    );
}

#[test]
fn an_answer_over_one_mebibyte_is_a_failure() {
    let fake = Fake::serve(reply("200 OK", "", &vec![b' '; 1024 * 1024 + 1]));
    let error = get_from("fake-usage-big", &fake).unwrap_err();
    assert!(error.contains("over 1 MiB"), "{error}");
}

#[test]
fn an_endpoint_that_does_not_answer_is_a_failure_without_the_client_error() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let kind = "fake-usage-closed";
    let _override = test_hooks::override_origin(kind, &origin);
    let url = check_url(kind, &format!("{origin}/usage")).unwrap();
    let error = get(&url, &headers()).unwrap_err();
    assert_eq!(error, "the vendor's usage endpoint could not be reached");
}

/// A test build has nowhere to send a kind's credential without a fake origin: the official URL passes the check, but
/// the request refuses before any network.
#[test]
fn a_kind_without_a_fake_origin_refuses_before_any_network() {
    for (kind, url) in [
        ("claude", "https://api.anthropic.com/api/oauth/usage"),
        ("codex", "https://chatgpt.com/backend-api/wham/usage"),
    ] {
        let checked = check_url(kind, url).expect("the official URL passes the check");
        let error = get(&checked, &headers()).unwrap_err();
        assert_eq!(
            error, "the vendor's usage endpoint is not reachable from this build",
            "{kind}"
        );
    }
}

/// Every formatted log line, in memory.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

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

#[test]
fn the_token_is_in_no_error_and_no_log_line() {
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(captured.clone())
        .with_ansi(false)
        .finish();
    let errors = tracing::subscriber::with_default(subscriber, || {
        tracing::info!("log-capture-is-wired");
        let mut errors = Vec::new();
        for (index, status) in ["302 Found", "429 Too Many Requests", "401 Unauthorized"]
            .into_iter()
            .enumerate()
        {
            let fake = Fake::serve(reply(status, "", TOKEN.as_bytes()));
            errors.push(get_from(&format!("fake-usage-log-{index}"), &fake).unwrap_err());
        }
        errors
    });
    let logs = String::from_utf8_lossy(&captured.0.lock().unwrap()).into_owned();
    assert!(
        logs.contains("log-capture-is-wired"),
        "the capture is wired"
    );
    assert!(!logs.contains(TOKEN), "{logs}");
    for error in errors {
        assert!(!error.contains(TOKEN), "{error}");
    }
}

#[test]
fn an_epoch_number_above_1e10_is_milliseconds_and_below_is_seconds() {
    assert_eq!(epoch_ms(1_795_964_400.0), Some(1_795_964_400_000));
    assert_eq!(epoch_ms(1_795_964_400_500.0), Some(1_795_964_400_500));
    assert_eq!(epoch_ms(f64::NAN), None);
    assert_eq!(epoch_ms(-1.0), None);
}
