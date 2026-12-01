//! Gentle Shell's usage (decision 0158, amendment for Gentle Shell): the Nan gateway's quota,
//! `GET https://cloud-api.nan.builders/api/usage/quota`, asked with the key the agent itself uses on this host, lent by
//! `Agents::with_usual_key` (decision 0176, amendment for Gentle Shell) to the checked URL only.
//!
//! The answer comes from a dashboard backend outside Nan's published API, so nothing in it is trusted:
//!
//! - `models[]` holds one entry per model. An entry without a non-empty string `model` is skipped.
//! - Its allowance is `fullCap` when it is a positive finite number, else `cap` (prorated on a first period) when it is
//!   one; an entry with neither is not metered and is skipped.
//! - `tokensUsed` must be a finite non-negative number on every metered entry, or the whole read fails: a partial list
//!   would understate the usage.
//! - A window's percent is `tokensUsed / allowance * 100`, never clamped, and reaches the limit at 100. Nan bills
//!   monthly and the answer has no period length, so each window is monthly (43200 minutes), named by its model.
//!   `periodEnd` (on the entry, else on the answer) is an ISO time or an epoch number.
//! - A percent that is not finite (a tiny allowance) fails the whole read too. A model name loses its control
//!   characters and is cut to 64 characters.
//! - Windows are sorted most used first, and at most 24 are kept. An answer with no metered entry is not an error: the
//!   row reads as not reported.
//!
//! A key the gateway refuses (HTTP 401 or 403) is [`HostRead::Refused`] with its fingerprint, and it is not sent again
//! until it changes. The key is never in an error, a log line or the wire. After each read one debug line gives its
//! shape only: the status class, the counts, and the names of the keys the mapping did not use, never a value.

use std::collections::BTreeSet;
use std::time::Duration;

use massorca_core_agents::account_credential::Fingerprint;
use massorca_core_agents::usual_key::{UsualKey, UsualKeyError};
use massorca_core_agents::vendor_endpoint;
use massorca_protocol::methods::usage::{UsageSource, UsageWindow, WindowKind};
use serde_json::{Map, Value};
use zeroize::Zeroizing;

use super::Reading;
use super::claude_api::reset_time;
use super::host::{Ctx, HostRead};
use super::official::{self, Fetched, Header, NOT_EXPECTED};

/// The kind this reader reads.
pub(super) const KIND: &str = "gentle-shell";
/// The quota's path on the gateway's origin.
const PATH: &str = "/api/usage/quota";
/// How long the request may take.
const TIMEOUT: Duration = Duration::from_secs(15);
/// Nan's billing period, as a window length: 30 days.
const MONTH_MINUTES: u32 = 43_200;
/// The most windows a read keeps: the most used.
const MAX_WINDOWS: usize = 24;
/// The longest model name a window shows.
const MAX_NAME_CHARS: usize = 64;
/// The reason of a metered entry whose token count is not a finite non-negative number.
const BAD_COUNT: &str = "the gateway's usage answer has an unusable token count";
/// The answer's keys the mapping reads.
const TOP_KEYS: &[&str] = &["models", "periodEnd"];
/// An entry's keys the mapping reads.
const ENTRY_KEYS: &[&str] = &["model", "fullCap", "cap", "tokensUsed", "periodEnd"];
/// How many unused key names the debug line names; the others are counted.
const NAMED_KEYS: usize = 20;

/// What the request inside the lend gave.
enum Answer {
    Body(Vec<u8>),
    /// The key is refused, and the HTTP status when it was sent; `None` for a key already refused, not sent again.
    Refused(Fingerprint, Option<u16>),
    /// A failure, and the HTTP status when there was one.
    Failed(&'static str, Option<u16>),
}

/// Reads the gateway's quota with the key in `ctx`'s source. With no key, or in a build that may not reach the
/// gateway (a test build with no fake origin), nothing is read and nothing is sent: the row is not configured.
pub(super) fn read(ctx: &Ctx) -> HostRead {
    let Some(origin) = vendor_endpoint::reachable_origin(KIND) else {
        return HostRead::NotConfigured;
    };
    let url = format!("{origin}{PATH}");
    let lent = ctx
        .agents
        .with_usual_key(KIND, &url, &ctx.keys, |checked, key| {
            let fingerprint = key.fingerprint();
            if ctx.refused == Some(fingerprint) {
                return Answer::Refused(fingerprint, None);
            }
            match official::fetch(checked, &headers(key), TIMEOUT) {
                Ok(Fetched::Body(body)) => Answer::Body(body),
                Ok(Fetched::Status(status @ (401 | 403))) => {
                    Answer::Refused(fingerprint, Some(status))
                }
                Ok(Fetched::Status(status)) => Answer::Failed(status_reason(status), Some(status)),
                Err(failure) => Answer::Failed(failure.reason(), None),
            }
        });
    let (read, status, shape) = match lent {
        Err(UsualKeyError::Missing { .. } | UsualKeyError::Refused(_)) => {
            return HostRead::NotConfigured;
        }
        Err(UsualKeyError::Endpoint(_) | UsualKeyError::Unsupported { .. }) => {
            return HostRead::Failed("the gateway's usage endpoint was refused");
        }
        Ok(Answer::Refused(fingerprint, status)) => (HostRead::Refused(fingerprint), status, None),
        Ok(Answer::Failed(reason, status)) => (HostRead::Failed(reason), status, None),
        Ok(Answer::Body(body)) => {
            let (mapped, shape) = parse(&body);
            let read = match mapped {
                Ok(Some(reading)) => HostRead::Reading(reading),
                Ok(None) => HostRead::NotConfigured,
                Err(reason) => HostRead::Failed(reason),
            };
            (read, Some(200), Some(shape))
        }
    };
    log_shape(status, shape.as_ref());
    read
}

/// `Authorization: Bearer <key>` in a zeroed buffer, and `Accept: application/json`.
fn headers(key: &UsualKey) -> Vec<Header> {
    let mut bearer = Zeroizing::new(String::from("Bearer "));
    bearer.push_str(key.key().expose());
    vec![
        ("Authorization", bearer),
        ("Accept", Zeroizing::new("application/json".to_owned())),
    ]
}

/// The fixed reason of a status that is neither a 2xx nor a refused key.
fn status_reason(status: u16) -> &'static str {
    match status {
        300..=399 => "the gateway's usage endpoint answered with a redirect, which is not followed",
        429 => "the gateway's usage endpoint is rate limiting (HTTP 429)",
        500..=599 => "the gateway's usage endpoint failed (HTTP 5xx)",
        _ => "the gateway's usage endpoint answered an unexpected HTTP status",
    }
}

/// What the debug line says of an answer: its counts and the names of the keys the mapping did not use.
#[derive(Debug, Default, PartialEq, Eq)]
struct Shape {
    models: usize,
    metered: usize,
    top_unused: BTreeSet<String>,
    entry_unused: BTreeSet<String>,
}

/// One debug line with the shape of a read: never a value, a model name or a key name outside `[A-Za-z0-9_]{1,40}`.
fn log_shape(status: Option<u16>, shape: Option<&Shape>) {
    let class = status.map_or("none", |status| match status / 100 {
        2 => "2xx",
        3 => "3xx",
        4 => "4xx",
        5 => "5xx",
        _ => "other",
    });
    let empty = Shape::default();
    let shape = shape.unwrap_or(&empty);
    tracing::debug!(
        kind = KIND,
        status = class,
        models = shape.models,
        metered = shape.metered,
        unused_top_keys = %key_names(&shape.top_unused),
        unused_entry_keys = %key_names(&shape.entry_unused),
        "read the gateway's usage"
    );
}

/// The key names a log line may hold: those matching `[A-Za-z0-9_]{1,40}`, at most [`NAMED_KEYS`], then how many
/// others there were.
fn key_names(keys: &BTreeSet<String>) -> String {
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

/// The reading of an answer (`None` when no entry is metered), or why it is not one, with its shape.
fn parse(body: &[u8]) -> (Result<Option<Reading>, &'static str>, Shape) {
    let mut shape = Shape::default();
    let answer = match official::object(body) {
        Ok(answer) => answer,
        Err(_) => return (Err(NOT_EXPECTED), shape),
    };
    shape.top_unused = unused(&answer, TOP_KEYS);
    let Some(models) = answer.get("models").and_then(Value::as_array) else {
        return (Err(NOT_EXPECTED), shape);
    };
    shape.models = models.len();
    let period_end = answer.get("periodEnd").and_then(reset_time);
    let mut windows = Vec::new();
    let mut failed = None;
    let mut unusable = 0;
    for entry in models.iter().filter_map(Value::as_object) {
        shape.entry_unused.extend(unused(entry, ENTRY_KEYS));
        match window(entry, period_end) {
            Ok(Some(window)) => windows.push(window),
            Ok(None) => {}
            Err(reason) => {
                unusable += 1;
                failed = failed.or(Some(reason));
            }
        }
    }
    shape.metered = windows.len() + unusable;
    if let Some(reason) = failed {
        return (Err(reason), shape);
    }
    if windows.is_empty() {
        return (Ok(None), shape);
    }
    // Most used first; a stable sort keeps the answer's order among equals.
    windows.sort_by(|a, b| {
        b.used_percent
            .unwrap_or(0.0)
            .total_cmp(&a.used_percent.unwrap_or(0.0))
    });
    windows.truncate(MAX_WINDOWS);
    let reading = Reading {
        source: UsageSource::OfficialApi,
        windows,
        ..Reading::default()
    };
    (Ok(Some(reading)), shape)
}

/// One entry's window: `None` when it names no model or has no allowance; an error when it is metered and its token
/// count is unusable.
fn window(
    entry: &Map<String, Value>,
    period_end: Option<i64>,
) -> Result<Option<UsageWindow>, &'static str> {
    let Some(model) = entry
        .get("model")
        .and_then(Value::as_str)
        .map(model_name)
        .filter(|model| !model.is_empty())
    else {
        return Ok(None);
    };
    let Some(allowance) = positive(entry.get("fullCap")).or_else(|| positive(entry.get("cap")))
    else {
        return Ok(None);
    };
    let used = entry
        .get("tokensUsed")
        .and_then(Value::as_f64)
        .filter(|used| used.is_finite() && *used >= 0.0)
        .ok_or(BAD_COUNT)?;
    // A tiny allowance can overflow the percent to infinity, which the wire carries as null: not a usable count.
    let percent = Some(used / allowance * 100.0)
        .filter(|percent| percent.is_finite())
        .ok_or(BAD_COUNT)?;
    Ok(Some(UsageWindow {
        name: Some(model),
        window_minutes: Some(MONTH_MINUTES),
        used_percent: Some(percent),
        resets_at_ms: entry.get("periodEnd").and_then(reset_time).or(period_end),
        limited: percent >= 100.0,
        ..UsageWindow::new(WindowKind::Monthly)
    }))
}

/// A model name as a window shows it: trimmed, without control characters (an escape's ESC or CSI cannot start) or
/// invisible format characters, and
/// at most [`MAX_NAME_CHARS`] characters.
fn model_name(model: &str) -> String {
    model
        .chars()
        .filter(|&c| !c.is_control() && !is_format(c))
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_NAME_CHARS)
        .collect()
}

/// Invisible format characters that hide or reorder text: zero-width, bidirectional embeddings, overrides and isolates,
/// the byte order mark. `massorca_ext_package::display_chars::is_format` is the fuller check the server can't reach yet.
fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}'
    )
}

/// A positive finite number.
fn positive(value: Option<&Value>) -> Option<f64> {
    value?
        .as_f64()
        .filter(|number| number.is_finite() && *number > 0.0)
}

/// The keys of `object` that are not in `used`.
fn unused(object: &Map<String, Value>, used: &[&str]) -> BTreeSet<String> {
    object
        .keys()
        .filter(|key| !used.contains(&key.as_str()))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests;
