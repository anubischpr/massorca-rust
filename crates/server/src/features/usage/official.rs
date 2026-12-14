//! The vendor's official usage endpoint (decision 0154, amendment of 2026-11-29): one GET with the account's own
//! credential, lent by `Agents::with_account_credential` (decision 0176) to the request to its checked URL only.
//!
//! The request is ureq over rustls with no proxy (proxy variables are never read), no redirect followed (a 3xx is a
//! failure), a 10 s limit and an answer of at most 1 MiB. A failure is a short fixed reason: never the token, the
//! account id, the answer's body or the error text of the HTTP client. Nothing here logs.

use std::collections::BTreeSet;
use std::io::Read;
use std::time::Duration;

use massorca_core_agents::Agents;
use massorca_core_agents::account_credential::{Credential, CredentialAccessError, Fingerprint};
use massorca_core_agents::vendor_endpoint::{self, CheckedUrl};
use serde_json::{Map, Value};
use ureq::Agent;
use zeroize::Zeroizing;

use super::{Reading, claude_api, codex_api};

/// How long one request may take, from connecting to the last byte of the answer.
const TIMEOUT: Duration = Duration::from_secs(10);
/// The largest answer read; a longer one is a failure.
const BODY_LIMIT: u64 = 1024 * 1024;

/// A request header: its name, and a value zeroed when it is dropped, since it may hold the token. ureq copies the
/// value into its own request headers, which are not zeroed; that copy lives only for the one request.
pub(super) type Header = (&'static str, Zeroizing<String>);

/// A kind's usage endpoint: the path on its official origin, its request headers and the reading of its answer.
struct Endpoint {
    path: &'static str,
    headers: fn(&Credential) -> Vec<Header>,
    parse: fn(&[u8]) -> Result<Reading, String>,
}

fn endpoint(kind: &str) -> Option<Endpoint> {
    match kind {
        "claude" => Some(Endpoint {
            path: "/api/oauth/usage",
            headers: claude_api::headers,
            parse: claude_api::parse,
        }),
        "codex" => Some(Endpoint {
            path: "/backend-api/wham/usage",
            headers: codex_api::headers,
            parse: codex_api::parse,
        }),
        _ => None,
    }
}

/// `Authorization: Bearer <token>`, in a zeroed buffer (ureq's own copy of it is not zeroed, see [`Header`]).
pub(super) fn bearer(credential: &Credential) -> Header {
    let mut value = Zeroizing::new(String::from("Bearer "));
    value.push_str(credential.token().expose());
    ("Authorization", value)
}

/// Why the official endpoint gave no reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Failure {
    /// The account's sign-in is no longer good (decision 0056, amendment of 2026-11-30): its token expired, so it was not
    /// sent, or the endpoint refused it with HTTP 401, or it is a token the endpoint already refused, which is not sent
    /// again. `fingerprint` says which token, without it.
    SignIn { fingerprint: Fingerprint },
    /// The credential file holds no usable access token (for example, the vendor CLI cleared it after an OAuth
    /// refresh failed): there is no sign-in to send or refresh headlessly, so the account reads as signed out.
    SignedOut,
    /// Any other failure, with a short reason that names no value.
    Other(String),
}

/// The reason [`get`] gives for an HTTP 401, which [`read`] reads as [`Failure::SignIn`].
const UNAUTHORIZED: &str = "the vendor's usage endpoint refused the sign-in (HTTP 401)";

/// Reads `account`'s usage from its vendor's official endpoint. `None` when its kind has no endpoint this build may
/// reach (in a build with test hooks, a kind with no fake origin), so the logs are read as before.
///
/// The token is not sent when it expired at `now` (decision 0056, amendment of 2026-11-30), or when it is the token
/// `refused`, which the endpoint already refused or which had expired: both are [`Failure::SignIn`], with no network.
pub(super) fn read(
    agents: &Agents,
    kind: &str,
    account: &str,
    refused: Option<Fingerprint>,
    now: i64,
) -> Option<Result<Reading, Failure>> {
    let endpoint = endpoint(kind)?;
    let origin = vendor_endpoint::reachable_origin(kind)?;
    let url = format!("{origin}{}", endpoint.path);
    let answer = agents.with_account_credential(kind, account, &url, |checked, credential| {
        let fingerprint = credential.fingerprint();
        if refused == Some(fingerprint) || credential.expired(now) {
            return Err(Failure::SignIn { fingerprint });
        }
        let body = get(checked, &(endpoint.headers)(credential)).map_err(|reason| {
            if reason == UNAUTHORIZED {
                Failure::SignIn { fingerprint }
            } else {
                Failure::Other(reason)
            }
        })?;
        Ok((body, credential.plan().map(str::to_owned)))
    });
    Some(match answer {
        Ok(Ok((body, plan))) => (endpoint.parse)(&body)
            .map(|mut reading| {
                // A plan the account's file names is shown; otherwise the answer's own plan stands.
                if plan.is_some() {
                    reading.plan = plan;
                }
                reading
            })
            .map_err(Failure::Other),
        Ok(Err(failure)) => Err(failure),
        Err(CredentialAccessError::TokenMissing { .. }) => Err(Failure::SignedOut),
        Err(error) => Err(Failure::Other(credential_reason(&error).to_owned())),
    })
}

/// Why the credential was not lent, in words that name no value, path or account.
fn credential_reason(error: &CredentialAccessError) -> &'static str {
    match error {
        CredentialAccessError::Endpoint(_) => "the vendor's usage endpoint was refused",
        CredentialAccessError::TokenUnsupported { .. } => {
            "this kind's credential holds no known access token"
        }
        CredentialAccessError::TokenMissing { .. } => {
            "the account's credential holds no usable access token"
        }
        CredentialAccessError::AccountIdInvalid { .. } => {
            "the account's credential holds an unusable account id"
        }
        CredentialAccessError::Refused(_) => "the account's credential could not be read",
    }
}

/// One GET of `url` with `headers`: the answer's body on a 2xx, a short reason otherwise. Refuses before any network
/// when `url` is not reachable from this build.
pub(super) fn get(url: &CheckedUrl, headers: &[Header]) -> Result<Vec<u8>, String> {
    match fetch(url, headers, TIMEOUT) {
        Ok(Fetched::Body(body)) => Ok(body),
        Ok(Fetched::Status(status @ 300..=399)) => Err(format!(
            "the vendor's usage endpoint answered with a redirect (HTTP {status}), which is not followed"
        )),
        Ok(Fetched::Status(401)) => Err(UNAUTHORIZED.to_owned()),
        Ok(Fetched::Status(429)) => {
            Err("the vendor's usage endpoint is rate limiting (HTTP 429)".to_owned())
        }
        Ok(Fetched::Status(status)) => Err(format!(
            "the vendor's usage endpoint answered HTTP {status}"
        )),
        Err(failure) => Err(failure.reason().to_owned()),
    }
}

/// What a GET answered: the body of a 2xx, or the status of any other answer, whose body is not read.
pub(super) enum Fetched {
    Body(Vec<u8>),
    Status(u16),
}

/// Why a GET gave no answer. Its reason is fixed: never the client's error text or anything of the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FetchFailure {
    /// A build with test hooks, and no fake origin for the kind: nothing was sent.
    NotReachable,
    Unreachable,
    Unreadable,
    TooLarge,
}

impl FetchFailure {
    pub(super) fn reason(self) -> &'static str {
        match self {
            Self::NotReachable => "the vendor's usage endpoint is not reachable from this build",
            Self::Unreachable => "the vendor's usage endpoint could not be reached",
            Self::Unreadable => "the vendor's usage answer could not be read",
            Self::TooLarge => "the vendor's usage answer is over 1 MiB",
        }
    }
}

/// One GET of `url` with `headers` within `timeout`, with no proxy and no redirect followed: the body of a 2xx, at
/// most 1 MiB, or the status of any other answer. Refuses before any network when `url` is not reachable from this
/// build.
pub(super) fn fetch(
    url: &CheckedUrl,
    headers: &[Header],
    timeout: Duration,
) -> Result<Fetched, FetchFailure> {
    if !url.reachable() {
        return Err(FetchFailure::NotReachable);
    }
    let config = Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .build();
    let agent = Agent::new_with_config(config);
    let mut request = agent.get(url.as_str());
    for (name, value) in headers {
        request = request.header(*name, value.as_str());
    }
    // The client's error text is not kept: only that the endpoint could not be reached.
    let mut response = request.call().map_err(|_| FetchFailure::Unreachable)?;
    let status = response.status().as_u16();
    if !(200..=299).contains(&status) {
        return Ok(Fetched::Status(status));
    }
    let mut body = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(BODY_LIMIT + 1)
        .read_to_end(&mut body)
        .map_err(|_| FetchFailure::Unreadable)?;
    if body.len() as u64 > BODY_LIMIT {
        return Err(FetchFailure::TooLarge);
    }
    Ok(Fetched::Body(body))
}

/// The answer's JSON object, or the reason it is not one; the reason never repeats the body.
pub(super) fn object(body: &[u8]) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    match serde_json::from_slice(body) {
        Ok(serde_json::Value::Object(object)) => Ok(object),
        _ => Err(NOT_EXPECTED.to_owned()),
    }
}

/// The reason given for an answer that is not the shape the vendor documents.
pub(super) const NOT_EXPECTED: &str = "the vendor's usage answer is not in the expected shape";

/// How many unused key names a debug line names; the others are counted.
pub(super) const NAMED_KEYS: usize = 20;

/// The key names a log line may hold: those matching `[A-Za-z0-9_]{1,40}`, at most [`NAMED_KEYS`], then how many
/// others there were.
pub(super) fn key_names(keys: &BTreeSet<String>) -> String {
    let plain = |key: &&String| {
        (1..=40).contains(&key.len())
            && key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    };
    let named: Vec<&str> = keys
        .iter()
        .filter(plain)
        .take(NAMED_KEYS)
        .map(String::as_str)
        .collect();
    let others = keys.len() - named.len();
    let mut text = if named.is_empty() {
        "none".to_owned()
    } else {
        named.join(", ")
    };
    if others > 0 {
        text.push_str(&format!(" and {others} other keys"));
    }
    text
}

/// The keys of `object` that are not in `used`.
pub(super) fn unused(object: &Map<String, Value>, used: &[&str]) -> BTreeSet<String> {
    object
        .keys()
        .filter(|key| !used.contains(&key.as_str()))
        .cloned()
        .collect()
}

/// What kind of value a key holds, for a debug line: absent, null, an object or other. Never the value.
pub(super) fn shape_of(value: Option<&Value>) -> &'static str {
    match value {
        None => "absent",
        Some(Value::Null) => "null",
        Some(Value::Object(_)) => "object",
        Some(_) => "other",
    }
}

/// A time in epoch milliseconds from a vendor number: above 1e10 it is milliseconds, otherwise seconds.
pub(super) fn epoch_ms(value: f64) -> Option<i64> {
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let ms = if value > 1e10 { value } else { value * 1000.0 };
    // Within what an i64 holds exactly enough for a date; anything larger is not a time.
    (ms < 9e15).then(|| ms.round() as i64)
}

#[cfg(test)]
mod tests;
