//! Codex's official usage endpoint, `GET https://chatgpt.com/backend-api/wham/usage` (decision 0154, amendment of
//! 2026-11-29), and the reading of its answer.
//!
//! - `plan_type` is required and is the plan; an answer without it is not a reading. A plan over 64 characters is
//!   dropped.
//! - `rate_limit.primary_window` and `secondary_window` (`used_percent`, `limit_window_seconds`, `reset_at` in epoch
//!   seconds) are classed by their length, `ceil(seconds / 60)` minutes within one minute of 300 (the session window)
//!   or 10080 (the weekly one), never by which of the two they are. A window of another length is left out.
//! - `rate_limit_reset_credits.available_count` is the reset credits left; zero is an answer.

use massorca_core_agents::account_credential::Credential;
use massorca_protocol::methods::usage::{UsageSource, UsageWindow, WindowKind};
use serde_json::{Map, Value};
use zeroize::Zeroizing;

use super::Reading;
use super::official::{self, NOT_EXPECTED};

const SESSION_MINUTES: u32 = 300;
const WEEKLY_MINUTES: u32 = 10_080;
/// How far a window's length may be off its kind's: older answers are a minute off.
const TOLERANCE_MINUTES: f64 = 1.0;
/// The longest plan name shown; a longer `plan_type` is dropped and the rest of the reading kept.
const MAX_PLAN_CHARS: usize = 64;
/// The user agent Codex sends to the endpoint.
const USER_AGENT: &str = "codex-cli";

/// Path on Codex's official origin for spending one earned rate-limit reset credit.
pub(super) const RESET_CREDITS_CONSUME_PATH: &str =
    "/backend-api/wham/rate-limit-reset-credits/consume";

/// The request headers: the bearer token, the account id when the credential has one, and Codex's user agent.
pub(super) fn headers(credential: &Credential) -> Vec<(&'static str, Zeroizing<String>)> {
    let mut headers = vec![official::bearer(credential)];
    if let Some(account_id) = credential.account_id() {
        headers.push((
            "ChatGPT-Account-Id",
            Zeroizing::new(account_id.expose().to_owned()),
        ));
    }
    headers.push(("User-Agent", Zeroizing::new(USER_AGENT.to_owned())));
    headers
}

/// Headers for `POST /backend-api/wham/rate-limit-reset-credits/consume`.
pub(super) fn consume_headers(credential: &Credential) -> Vec<(&'static str, Zeroizing<String>)> {
    let mut headers = headers(credential);
    headers.push((
        "Content-Type",
        Zeroizing::new("application/json".to_owned()),
    ));
    headers
}

/// The top-level keys the mapping reads.
const USED_TOP_KEYS: &[&str] = &["plan_type", "rate_limit", "rate_limit_reset_credits"];

/// One debug line with the shape of an answer: whether each of the two windows is absent, null, an object or other, and
/// the names of the top-level keys the mapping did not use. Never a value.
fn log_shape(answer: &Map<String, Value>, limits: Option<&Map<String, Value>>) {
    let unused = official::unused(answer, USED_TOP_KEYS);
    tracing::debug!(
        primary_window = official::shape_of(limits.and_then(|limits| limits.get("primary_window"))),
        secondary_window = official::shape_of(limits.and_then(|limits| limits.get("secondary_window"))),
        unused_top_keys = %official::key_names(&unused),
        "read the codex usage answer's shape"
    );
}

/// The reading of an answer, or why it is not one.
pub(super) fn parse(body: &[u8]) -> Result<Reading, String> {
    let answer = official::object(body)?;
    let limits = answer.get("rate_limit").and_then(Value::as_object);
    log_shape(&answer, limits);
    let plan = answer
        .get("plan_type")
        .and_then(Value::as_str)
        .ok_or_else(|| NOT_EXPECTED.to_owned())?;
    let mut windows: Vec<UsageWindow> = Vec::new();
    for key in ["primary_window", "secondary_window"] {
        if let Some(window) = limits.and_then(|limits| window(limits.get(key)))
            && windows.iter().all(|seen| seen.window != window.window)
        {
            windows.push(window);
        }
    }
    windows.sort_by_key(|window| window.window_minutes);
    Ok(Reading {
        source: UsageSource::OfficialApi,
        windows,
        // A plan name longer than any vendor's is not shown.
        plan: (plan.chars().count() <= MAX_PLAN_CHARS).then(|| plan.to_owned()),
        reset_credits_available: reset_credits(&answer),
        ..Reading::default()
    })
}

/// One window, when its length is the session's or the week's.
fn window(value: Option<&Value>) -> Option<UsageWindow> {
    let object = value?.as_object()?;
    let seconds = number(object.get("limit_window_seconds")).filter(|seconds| *seconds > 0.0)?;
    let minutes = (seconds / 60.0).ceil();
    let Some((kind, canonical)) = [
        (WindowKind::Session, SESSION_MINUTES),
        (WindowKind::Weekly, WEEKLY_MINUTES),
    ]
    .into_iter()
    .find(|(_, canonical)| (minutes - f64::from(*canonical)).abs() <= TOLERANCE_MINUTES) else {
        tracing::debug!("codex window of {} minutes left out", minutes as u64);
        return None;
    };
    let used = number(object.get("used_percent"));
    Some(UsageWindow {
        window_minutes: Some(canonical),
        used_percent: used,
        resets_at_ms: number(object.get("reset_at")).and_then(official::epoch_ms),
        limited: used.is_some_and(|used| used >= 100.0),
        ..UsageWindow::new(kind)
    })
}

/// The reset credits left, when the answer counts them.
fn reset_credits(answer: &Map<String, Value>) -> Option<u32> {
    count_u32(
        answer
            .get("rate_limit_reset_credits")
            .and_then(|credits| credits.get("available_count")),
    )
}

/// Parses a 2xx response from `POST /backend-api/wham/rate-limit-reset-credits/consume`, returning the remaining
/// reset credits when the vendor includes them.
pub(super) fn parse_consume(body: &[u8]) -> Result<Option<u32>, String> {
    if body.iter().all(|byte| byte.is_ascii_whitespace()) {
        return Ok(None);
    }
    let answer = official::object(body)?;
    Ok(reset_credits(&answer).or_else(|| {
        ["available_count", "remaining", "reset_credits_available"]
            .into_iter()
            .find_map(|key| count_u32(answer.get(key)))
    }))
}

fn count_u32(value: Option<&Value>) -> Option<u32> {
    let count = number(value)?;
    let count = count.floor().max(0.0);
    (count <= f64::from(u32::MAX)).then_some(count as u32)
}

/// A finite number.
fn number(value: Option<&Value>) -> Option<f64> {
    value?.as_f64().filter(|number| number.is_finite())
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::usage::{UsageSource, WindowKind};
    use serde_json::{Value, json};

    use super::{parse, parse_consume};
    use crate::features::usage::Reading;
    use crate::features::usage::fake_endpoint::Captured;

    fn read(answer: &Value) -> Reading {
        parse(answer.to_string().as_bytes()).expect("a reading")
    }

    #[test]
    fn the_plan_windows_and_reset_credits_are_read() {
        let reading = read(&json!({
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": { "used_percent": 12.5, "limit_window_seconds": 18_000, "reset_at": 1_795_964_400 },
                "secondary_window": { "used_percent": 40.0, "limit_window_seconds": 604_800, "reset_at": 1_796_000_000 }
            },
            "rate_limit_reset_credits": { "available_count": 2 }
        }));
        assert_eq!(reading.source, UsageSource::OfficialApi);
        assert_eq!(reading.plan.as_deref(), Some("plus"));
        assert_eq!(reading.reset_credits_available, Some(2));
        let [session, weekly] = &reading.windows[..] else {
            panic!("two windows: {:?}", reading.windows);
        };
        assert_eq!(session.window, WindowKind::Session);
        assert_eq!(session.window_minutes, Some(300));
        assert_eq!(session.used_percent, Some(12.5));
        assert_eq!(session.resets_at_ms, Some(1_795_964_400_000));
        assert_eq!(weekly.window, WindowKind::Weekly);
        assert_eq!(weekly.window_minutes, Some(10_080));
        assert_eq!(weekly.used_percent, Some(40.0));
        assert_eq!(weekly.name, None);
    }

    #[test]
    fn windows_are_classed_by_length_not_by_position() {
        let reading = read(&json!({
            "plan_type": "pro",
            "rate_limit": {
                "primary_window": { "used_percent": 40.0, "limit_window_seconds": 604_799 },
                "secondary_window": { "used_percent": 12.5, "limit_window_seconds": 18_030 }
            }
        }));
        let kinds: Vec<_> = reading
            .windows
            .iter()
            .map(|window| (window.window, window.used_percent))
            .collect();
        assert_eq!(
            kinds,
            [
                (WindowKind::Session, Some(12.5)),
                (WindowKind::Weekly, Some(40.0))
            ]
        );
    }

    #[test]
    fn a_window_of_another_length_or_without_one_is_left_out() {
        let reading = read(&json!({
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": { "used_percent": 5.0, "limit_window_seconds": 3_600 },
                "secondary_window": { "used_percent": 5.0 }
            }
        }));
        assert!(reading.windows.is_empty(), "{:?}", reading.windows);
    }

    #[test]
    fn a_percent_over_one_hundred_is_kept_and_a_missing_one_stays_absent() {
        let reading = read(&json!({
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": { "used_percent": 112.0, "limit_window_seconds": 18_000 },
                "secondary_window": { "limit_window_seconds": 604_800 }
            }
        }));
        assert_eq!(reading.windows[0].used_percent, Some(112.0));
        assert!(reading.windows[0].limited);
        assert_eq!(reading.windows[1].used_percent, None);
        assert!(!reading.windows[1].limited);
    }

    #[test]
    fn zero_reset_credits_is_an_answer_and_none_is_unknown() {
        let zero = read(
            &json!({ "plan_type": "plus", "rate_limit_reset_credits": { "available_count": 0 } }),
        );
        assert_eq!(zero.reset_credits_available, Some(0));
        let unknown = read(&json!({ "plan_type": "plus" }));
        assert_eq!(unknown.reset_credits_available, None);
    }

    #[test]
    fn a_plan_type_over_64_characters_is_dropped_and_the_reading_kept() {
        let long = "p".repeat(65);
        let reading = read(&json!({ "plan_type": long }));
        assert_eq!(reading.plan, None);
        let edge = "p".repeat(64);
        let reading = read(&json!({ "plan_type": edge }));
        assert_eq!(reading.plan.as_deref(), Some(edge.as_str()));
    }

    #[test]
    fn an_answer_without_a_plan_type_is_refused() {
        for answer in [
            json!({ "rate_limit": {} }),
            json!({ "plan_type": 3 }),
            json!(["plus"]),
        ] {
            assert!(parse(answer.to_string().as_bytes()).is_err(), "{answer}");
        }
    }

    /// Runs `answer` through [`parse`] with a capture subscriber at trace: the result, and every log line.
    fn parse_logged(answer: &Value) -> (Result<Reading, String>, String) {
        let captured = Captured::default();
        let _log_lock = crate::features::usage::fake_endpoint::log_capture_lock();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(captured.clone())
            .with_ansi(false)
            .finish();
        let result = tracing::subscriber::with_default(subscriber, || {
            // Another test thread may have cached this call site as disabled while no subscriber was set.
            tracing::callsite::rebuild_interest_cache();
            parse(answer.to_string().as_bytes())
        });
        (result, captured.text())
    }

    /// A window of another length is logged by its minutes only: no value of it, and no plan name.
    #[test]
    fn a_window_of_another_length_is_logged_by_its_minutes_only() {
        const MARKER: &str = "zqxmarker";
        let (result, logs) = parse_logged(&json!({
            "plan_type": format!("{MARKER}-plan"),
            "rate_limit": {
                "primary_window": { "used_percent": 5.0, "limit_window_seconds": 3_600, "reset_at": MARKER },
                "secondary_window": { "used_percent": 6.0, "limit_window_seconds": 3_601 }
            }
        }));
        assert!(result.is_ok(), "the plan is a reading");
        assert!(
            logs.contains("codex window of 60 minutes left out"),
            "{logs}"
        );
        assert!(
            logs.contains("codex window of 61 minutes left out"),
            "{logs}"
        );
        assert!(!logs.contains(MARKER), "{logs}");
    }

    /// The shape line names each window as absent, null or object, and the unused top-level keys (the rest counted), and
    /// holds no value or odd key name.
    #[test]
    fn the_shape_line_names_window_kinds_and_unused_keys_but_no_value() {
        const MARKER: &str = "zqxmarker";
        let odd_key = format!("odd {MARKER} key with a symbol!{}", "x".repeat(30));
        let (result, logs) = parse_logged(&json!({
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": { "used_percent": 12.5, "limit_window_seconds": 18_000 },
                "secondary_window": null
            },
            "rate_limit_reset_credits": { "available_count": 2 },
            "email_hint": format!("{MARKER}@example.invalid"),
            odd_key: MARKER,
        }));
        assert!(result.is_ok(), "the plan is a reading");
        assert!(logs.contains("primary_window=\"object\""), "{logs}");
        assert!(logs.contains("secondary_window=\"null\""), "{logs}");
        assert!(logs.contains("email_hint"), "{logs}");
        assert!(logs.contains("and 1 other keys"), "{logs}");
        assert!(!logs.contains(MARKER), "{logs}");
    }

    #[test]
    fn parse_consume_reads_optional_remaining_count_and_accepts_empty_body() {
        assert_eq!(parse_consume(b"").unwrap(), None);
        assert_eq!(parse_consume(b"   ").unwrap(), None);
        assert_eq!(parse_consume(b"{}").unwrap(), None);
        assert_eq!(
            parse_consume(br#"{"rate_limit_reset_credits":{"available_count":2}}"#).unwrap(),
            Some(2)
        );
        assert_eq!(parse_consume(br#"{"available_count":1}"#).unwrap(), Some(1));
        assert_eq!(parse_consume(br#"{"remaining":0}"#).unwrap(), Some(0));
        assert_eq!(
            parse_consume(br#"{"reset_credits_available":3}"#).unwrap(),
            Some(3)
        );
        assert!(parse_consume(b"[1,2]").is_err());
    }
}
