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
//! - Windows are sorted most used first. An answer with no metered entry is not an error: the row reads as not reported.
//!
//! A key the gateway refuses (HTTP 401 or 403) is [`HostRead::Refused`] with its fingerprint, and it is not sent again
//! until it changes. The key is never in an error, a log line or the wire.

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
/// The reason of a metered entry whose token count is not a finite non-negative number.
const BAD_COUNT: &str = "the gateway's usage answer has an unusable token count";
/// What the request inside the lend gave.
enum Answer {
    Body(Vec<u8>),
    /// The key is refused now, or it is the key already refused, which is not sent again.
    Refused(Fingerprint),
    Failed(&'static str),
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
                return Answer::Refused(fingerprint);
            }
            match official::fetch(checked, &headers(key), TIMEOUT) {
                Ok(Fetched::Body(body)) => Answer::Body(body),
                Ok(Fetched::Status(401 | 403)) => Answer::Refused(fingerprint),
                Ok(Fetched::Status(status)) => Answer::Failed(status_reason(status)),
                Err(failure) => Answer::Failed(failure.reason()),
            }
        });
    match lent {
        Err(UsualKeyError::Missing { .. } | UsualKeyError::Refused(_)) => HostRead::NotConfigured,
        Err(UsualKeyError::Endpoint(_) | UsualKeyError::Unsupported { .. }) => {
            HostRead::Failed("the gateway's usage endpoint was refused")
        }
        Ok(Answer::Refused(fingerprint)) => HostRead::Refused(fingerprint),
        Ok(Answer::Failed(reason)) => HostRead::Failed(reason),
        Ok(Answer::Body(body)) => match parse(&body) {
            Ok(Some(reading)) => HostRead::Reading(reading),
            Ok(None) => HostRead::NotConfigured,
            Err(reason) => HostRead::Failed(reason),
        },
    }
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

/// The reading of an answer (`None` when no entry is metered), or why it is not one.
fn parse(body: &[u8]) -> Result<Option<Reading>, &'static str> {
    let answer = official::object(body).map_err(|_| NOT_EXPECTED)?;
    let models = answer
        .get("models")
        .and_then(Value::as_array)
        .ok_or(NOT_EXPECTED)?;
    let period_end = answer.get("periodEnd").and_then(reset_time);
    let mut windows = Vec::new();
    for entry in models.iter().filter_map(Value::as_object) {
        windows.extend(window(entry, period_end)?);
    }
    if windows.is_empty() {
        return Ok(None);
    }
    // Most used first; a stable sort keeps the answer's order among equals.
    windows.sort_by(|a, b| {
        b.used_percent
            .unwrap_or(0.0)
            .total_cmp(&a.used_percent.unwrap_or(0.0))
    });
    Ok(Some(Reading {
        source: UsageSource::OfficialApi,
        windows,
        ..Reading::default()
    }))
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
        .map(str::trim)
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
    let percent = used / allowance * 100.0;
    Ok(Some(UsageWindow {
        name: Some(model.to_owned()),
        window_minutes: Some(MONTH_MINUTES),
        used_percent: Some(percent),
        resets_at_ms: entry.get("periodEnd").and_then(reset_time).or(period_end),
        limited: percent >= 100.0,
        ..UsageWindow::new(WindowKind::Monthly)
    }))
}

/// A positive finite number.
fn positive(value: Option<&Value>) -> Option<f64> {
    value?
        .as_f64()
        .filter(|number| number.is_finite() && *number > 0.0)
}

#[cfg(test)]
mod tests;
