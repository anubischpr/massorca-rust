//! Claude's official usage endpoint, `GET https://api.anthropic.com/api/oauth/usage` (decision 0154, amendment of
//! 2026-11-29), and the reading of its answer.
//!
//! - `five_hour` is the session window (300 minutes) and `seven_day` the weekly one (10080 minutes), both unnamed.
//! - The Fable weekly window, named `Fable`, comes from a `limits[]` item of kind `weekly_scoped` for the Fable model,
//!   else from `fable_weekly`, `fable_seven_day` or `seven_day_fable`.
//! - A window's percent is `utilization`, else `used_percentage`, on a 0 to 100 scale and never clamped; a window with
//!   neither has no percent. `resets_at` is an ISO time or an epoch number (above 1e10 milliseconds, else seconds).
//! - Extra usage is `spend` (`used`, `limit` or `cap.money`, `balance`), else the legacy `extra_usage`
//!   (`monthly_limit`, `used_credits`), all in minor units.
//! - An answer with none of these windows is refused, so it fails like any other bad answer.

use massorca_core_agents::account_credential::Credential;
use massorca_protocol::methods::usage::{ExtraUsage, UsageSource, UsageWindow, WindowKind};
use serde_json::{Map, Value};
use zeroize::Zeroizing;

use super::Reading;
use super::official::{self, NOT_EXPECTED};

const SESSION_MINUTES: u32 = 300;
const WEEKLY_MINUTES: u32 = 10_080;
/// The name of the Fable weekly window.
const FABLE: &str = "Fable";
/// The OAuth usage API's beta flag, as Claude Code sends it.
const BETA: &str = "oauth-2025-04-20";
/// The user agent Claude Code sends to the endpoint.
const USER_AGENT: &str = "claude-code/2.1.0";
/// The largest exponent a money amount may have.
const MAX_EXPONENT: u32 = 6;

/// The request headers: the bearer token, the beta flag and Claude Code's user agent.
pub(super) fn headers(credential: &Credential) -> Vec<(&'static str, Zeroizing<String>)> {
    vec![
        official::bearer(credential),
        ("anthropic-beta", Zeroizing::new(BETA.to_owned())),
        ("User-Agent", Zeroizing::new(USER_AGENT.to_owned())),
    ]
}

/// The top-level keys the mapping reads.
const USED_TOP_KEYS: &[&str] = &[
    "five_hour",
    "seven_day",
    "limits",
    "fable_weekly",
    "fable_seven_day",
    "seven_day_fable",
    "spend",
    "extra_usage",
];

/// One debug line with the shape of an answer: whether each of the two windows is absent, null, an object or other, and
/// the names of the top-level keys the mapping did not use. Never a value.
fn log_shape(answer: &Map<String, Value>) {
    let unused = official::unused(answer, USED_TOP_KEYS);
    tracing::debug!(
        five_hour = official::shape_of(answer.get("five_hour")),
        seven_day = official::shape_of(answer.get("seven_day")),
        unused_top_keys = %official::key_names(&unused),
        "read the claude usage answer's shape"
    );
}

/// The reading of an answer, or why it is not one.
pub(super) fn parse(body: &[u8]) -> Result<Reading, String> {
    let answer = official::object(body)?;
    log_shape(&answer);
    let mut windows = Vec::new();
    windows.extend(window(
        answer.get("five_hour"),
        WindowKind::Session,
        SESSION_MINUTES,
    ));
    windows.extend(window(
        answer.get("seven_day"),
        WindowKind::Weekly,
        WEEKLY_MINUTES,
    ));
    if let Some(mut fable) = fable_window(&answer) {
        fable.name = Some(FABLE.to_owned());
        windows.push(fable);
    }
    // An answer with no window is not a reading; as a failure it cannot replace a good kept one.
    if windows.is_empty() {
        return Err(NOT_EXPECTED.to_owned());
    }
    Ok(Reading {
        source: UsageSource::OfficialApi,
        windows,
        extra_usage: spend(answer.get("spend")).or_else(|| legacy(answer.get("extra_usage"))),
        ..Reading::default()
    })
}

/// One window, when the answer has an object for it.
fn window(value: Option<&Value>, kind: WindowKind, minutes: u32) -> Option<UsageWindow> {
    let object = value?.as_object()?;
    let used = number(object.get("utilization")).or_else(|| number(object.get("used_percentage")));
    Some(UsageWindow {
        window_minutes: Some(minutes),
        used_percent: used,
        resets_at_ms: object.get("resets_at").and_then(reset_time),
        limited: used.is_some_and(|used| used >= 100.0),
        ..UsageWindow::new(kind)
    })
}

/// The Fable weekly window: a `weekly_scoped` limit of the Fable model first, then the older named fields.
fn fable_window(answer: &Map<String, Value>) -> Option<UsageWindow> {
    let scoped = answer
        .get("limits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .find(|limit| {
            limit.get("kind").and_then(Value::as_str) == Some("weekly_scoped")
                && number(limit.get("percent")).is_some()
                && limit
                    .get("scope")
                    .and_then(|scope| scope.get("model"))
                    .and_then(|model| model.get("display_name"))
                    .and_then(Value::as_str)
                    .is_some_and(|name| name.trim().eq_ignore_ascii_case(FABLE))
        });
    if let Some(limit) = scoped {
        let mut converted = Map::new();
        if let Some(percent) = limit.get("percent") {
            converted.insert("used_percentage".to_owned(), percent.clone());
        }
        if let Some(resets) = limit.get("resets_at") {
            converted.insert("resets_at".to_owned(), resets.clone());
        }
        return window(
            Some(&Value::Object(converted)),
            WindowKind::Weekly,
            WEEKLY_MINUTES,
        );
    }
    ["fable_weekly", "fable_seven_day", "seven_day_fable"]
        .into_iter()
        .find_map(|key| window(answer.get(key), WindowKind::Weekly, WEEKLY_MINUTES))
}

/// A finite number.
fn number(value: Option<&Value>) -> Option<f64> {
    value?.as_f64().filter(|number| number.is_finite())
}

/// A reset time: an epoch number, a number in a string, or an ISO time.
pub(super) fn reset_time(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => official::epoch_ms(number.as_f64()?),
        Value::String(text) => {
            let text = text.trim();
            if let Ok(number) = text.parse::<f64>() {
                return official::epoch_ms(number);
            }
            text.parse::<jiff::Timestamp>()
                .ok()
                .map(jiff::Timestamp::as_millisecond)
        }
        _ => None,
    }
}

/// A money amount: whole minor units, its exponent (2 when absent, at most 6) and its currency when given.
#[derive(Debug, Clone, PartialEq)]
struct Money {
    minor: i64,
    exponent: u32,
    currency: Option<String>,
}

fn money(value: Option<&Value>) -> Option<Money> {
    let object = value?.as_object()?;
    let minor = whole(object.get("amount_minor"))?;
    let exponent = match object.get("exponent") {
        None | Some(Value::Null) => 2,
        Some(exponent) => u32::try_from(exponent.as_u64()?)
            .ok()
            .filter(|exponent| *exponent <= MAX_EXPONENT)?,
    };
    Some(Money {
        minor,
        exponent,
        currency: currency(object.get("currency")),
    })
}

/// A whole number, given as an integer or as a float with no fraction.
fn whole(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if let Some(whole) = value.as_i64() {
        return Some(whole);
    }
    let float = value.as_f64()?;
    // Below 2^53 a float holds every whole number exactly.
    (float.is_finite() && float.fract() == 0.0 && float.abs() < 9e15).then_some(float as i64)
}

fn currency(value: Option<&Value>) -> Option<String> {
    value?
        .as_str()
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .map(str::to_owned)
}

/// Extra usage from `spend`: nothing when it has neither a limit nor a balance. The amounts share the largest exponent
/// among them; one that does not fit after scaling is left out.
fn spend(value: Option<&Value>) -> Option<ExtraUsage> {
    let spend = value?.as_object()?;
    let used = money(spend.get("used"));
    let cap = spend.get("cap").and_then(|cap| cap.get("money"));
    let limit = money(spend.get("limit")).or_else(|| money(cap));
    let balance = money(spend.get("balance"));
    if limit.is_none() && balance.is_none() {
        return None;
    }
    let present = [&used, &limit, &balance];
    let exponent = present
        .iter()
        .filter_map(|money| money.as_ref().map(|money| money.exponent))
        .max()
        .unwrap_or(2);
    let currency = present
        .iter()
        .find_map(|money| money.as_ref().and_then(|money| money.currency.clone()))
        .unwrap_or_else(|| "USD".to_owned());
    let scaled = |money: &Option<Money>| {
        let money = money.as_ref()?;
        money
            .minor
            .checked_mul(10_i64.checked_pow(exponent - money.exponent)?)
    };
    Some(ExtraUsage {
        currency,
        exponent: u8::try_from(exponent).ok()?,
        spent_minor: scaled(&used),
        limit_minor: scaled(&limit),
        balance_minor: scaled(&balance),
    })
}

/// Extra usage from the legacy `extra_usage`: nothing without a `monthly_limit`.
fn legacy(value: Option<&Value>) -> Option<ExtraUsage> {
    let extra = value?.as_object()?;
    let limit = whole(extra.get("monthly_limit"))?;
    let exponent = extra
        .get("decimal_places")
        .and_then(Value::as_u64)
        .and_then(|places| u8::try_from(places).ok())
        .filter(|places| u32::from(*places) <= MAX_EXPONENT)
        .unwrap_or(2);
    Some(ExtraUsage {
        currency: currency(extra.get("currency")).unwrap_or_else(|| "USD".to_owned()),
        exponent,
        spent_minor: whole(extra.get("used_credits")),
        limit_minor: Some(limit),
        balance_minor: None,
    })
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::usage::{ExtraUsage, UsageSource, WindowKind};
    use serde_json::{Value, json};

    use super::parse;
    use crate::features::usage::Reading;
    use crate::features::usage::fake_endpoint::Captured;

    fn read(answer: &Value) -> Reading {
        parse(answer.to_string().as_bytes()).expect("a reading")
    }

    #[test]
    fn the_session_and_weekly_windows_come_from_five_hour_and_seven_day() {
        let reading = read(&json!({
            "five_hour": { "utilization": 42.5, "resets_at": "2026-11-29T15:00:00+00:00" },
            "seven_day": { "used_percentage": 12.0, "resets_at": 1_795_000_000 },
        }));
        assert_eq!(reading.source, UsageSource::OfficialApi);
        assert_eq!(reading.plan, None, "the endpoint reports no plan");
        let [session, weekly] = &reading.windows[..] else {
            panic!("two windows: {:?}", reading.windows);
        };
        assert_eq!(session.window, WindowKind::Session);
        assert_eq!(session.window_minutes, Some(300));
        assert_eq!(session.used_percent, Some(42.5));
        assert_eq!(session.name, None);
        assert_eq!(
            session.resets_at_ms,
            Some(
                "2026-11-29T15:00:00Z"
                    .parse::<jiff::Timestamp>()
                    .unwrap()
                    .as_millisecond()
            )
        );
        assert_eq!(weekly.window, WindowKind::Weekly);
        assert_eq!(weekly.window_minutes, Some(10_080));
        assert_eq!(weekly.used_percent, Some(12.0));
        assert_eq!(
            weekly.resets_at_ms,
            Some(1_795_000_000_000),
            "epoch seconds"
        );
    }

    #[test]
    fn utilization_wins_over_used_percentage() {
        let reading =
            read(&json!({ "five_hour": { "utilization": 10.0, "used_percentage": 90.0 } }));
        assert_eq!(reading.windows[0].used_percent, Some(10.0));
    }

    #[test]
    fn a_reset_time_may_be_iso_epoch_seconds_or_epoch_milliseconds() {
        for (resets_at, expected) in [
            (json!("2026-11-29T15:00:00.500Z"), 1_795_964_400_500),
            (json!(1_795_964_400), 1_795_964_400_000),
            (json!(1_795_964_400_500_i64), 1_795_964_400_500),
            (json!("1795964400"), 1_795_964_400_000),
        ] {
            let reading =
                read(&json!({ "five_hour": { "utilization": 1.0, "resets_at": resets_at } }));
            assert_eq!(
                reading.windows[0].resets_at_ms,
                Some(expected),
                "{resets_at}"
            );
        }
        let reading = read(&json!({ "five_hour": { "utilization": 1.0, "resets_at": "soon" } }));
        assert_eq!(reading.windows[0].resets_at_ms, None);
    }

    #[test]
    fn a_percent_over_one_hundred_is_kept_and_marks_the_limit_reached() {
        let reading = read(&json!({ "five_hour": { "utilization": 134.0 } }));
        assert_eq!(reading.windows[0].used_percent, Some(134.0));
        assert!(reading.windows[0].limited);
        let below = read(&json!({ "five_hour": { "utilization": 99.9 } }));
        assert!(!below.windows[0].limited);
    }

    #[test]
    fn a_window_without_a_percent_has_none() {
        let reading =
            read(&json!({ "five_hour": { "resets_at": 1_795_964_400 }, "seven_day": null }));
        assert_eq!(reading.windows.len(), 1, "a null window is not given");
        assert_eq!(reading.windows[0].used_percent, None);
        assert!(!reading.windows[0].limited);
        assert_eq!(reading.windows[0].resets_at_ms, Some(1_795_964_400_000));
    }

    #[test]
    fn the_fable_window_is_named_and_comes_after_the_unnamed_ones() {
        for answer in [
            json!({ "fable_seven_day": { "utilization": 33.0 } }),
            json!({ "seven_day_fable": { "utilization": 33.0 } }),
            json!({ "limits": [
                { "kind": "weekly_scoped", "percent": 99.0, "scope": { "model": { "display_name": "Other" } } },
                { "kind": "weekly_scoped", "percent": 33.0, "resets_at": 1_795_964_400,
                  "scope": { "model": { "display_name": " fable " } } },
            ], "fable_seven_day": { "utilization": 77.0 } }),
        ] {
            let mut full = answer.clone();
            full["seven_day"] = json!({ "utilization": 5.0 });
            full["five_hour"] = json!({ "utilization": 1.0 });
            let reading = read(&full);
            let kinds: Vec<_> = reading
                .windows
                .iter()
                .map(|window| (window.window, window.name.as_deref()))
                .collect();
            assert_eq!(
                kinds,
                [
                    (WindowKind::Session, None),
                    (WindowKind::Weekly, None),
                    (WindowKind::Weekly, Some("Fable")),
                ],
                "{answer}"
            );
            assert_eq!(reading.windows[2].used_percent, Some(33.0), "{answer}");
            assert_eq!(reading.windows[2].window_minutes, Some(10_080));
        }
    }

    #[test]
    fn extra_usage_comes_from_spend() {
        let reading = read(&json!({ "five_hour": {}, "spend": {
            "used": { "amount_minor": 1240, "currency": "EUR" },
            "limit": { "amount_minor": 5000, "currency": "EUR", "exponent": 2 },
            "balance": { "amount_minor": 300, "exponent": 2 },
            "percent": 24.8
        }, "extra_usage": { "monthly_limit": 999 } }));
        assert_eq!(
            reading.extra_usage,
            Some(ExtraUsage {
                currency: "EUR".to_owned(),
                exponent: 2,
                spent_minor: Some(1240),
                limit_minor: Some(5000),
                balance_minor: Some(300),
            })
        );
    }

    #[test]
    fn a_spend_limit_may_come_from_its_cap_and_amounts_share_one_exponent() {
        let reading = read(&json!({ "five_hour": {}, "spend": {
            "used": { "amount_minor": 12, "currency": "USD", "exponent": 1 },
            "cap": { "money": { "amount_minor": 50_000, "exponent": 3 } },
        } }));
        assert_eq!(
            reading.extra_usage,
            Some(ExtraUsage {
                currency: "USD".to_owned(),
                exponent: 3,
                spent_minor: Some(1_200),
                limit_minor: Some(50_000),
                balance_minor: None,
            })
        );
    }

    #[test]
    fn a_spend_with_neither_limit_nor_balance_is_no_extra_usage() {
        let reading = read(&json!({ "five_hour": {}, "spend": { "used": { "amount_minor": 5 } } }));
        assert_eq!(reading.extra_usage, None);
        let bad_exponent = read(
            &json!({ "five_hour": {}, "spend": { "limit": { "amount_minor": 5, "exponent": 9 } } }),
        );
        assert_eq!(bad_exponent.extra_usage, None);
    }

    #[test]
    fn legacy_extra_usage_is_read_when_there_is_no_spend() {
        let reading = read(&json!({ "five_hour": {}, "extra_usage": {
            "is_enabled": true, "monthly_limit": 2000, "used_credits": 150.0, "utilization": 7.5
        } }));
        assert_eq!(
            reading.extra_usage,
            Some(ExtraUsage {
                currency: "USD".to_owned(),
                exponent: 2,
                spent_minor: Some(150),
                limit_minor: Some(2000),
                balance_minor: None,
            })
        );
        let no_limit = read(&json!({ "five_hour": {}, "extra_usage": { "used_credits": 150 } }));
        assert_eq!(no_limit.extra_usage, None);
    }

    /// An answer with no window at all is not a reading: it must not replace a good kept one.
    #[test]
    fn an_answer_without_any_window_is_refused() {
        for answer in [
            json!({}),
            json!({ "spend": { "limit": { "amount_minor": 5000 } } }),
            json!({ "five_hour": null, "seven_day": "soon", "limits": [] }),
        ] {
            assert!(parse(answer.to_string().as_bytes()).is_err(), "{answer}");
        }
    }

    #[test]
    fn an_answer_that_is_not_an_object_is_refused_without_its_body() {
        for body in [&b"[1,2]"[..], b"not json fake-token", b""] {
            let error = parse(body).unwrap_err();
            assert!(!error.contains("fake-token"), "{error}");
            assert!(!error.contains("1,2"), "{error}");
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

    /// The shape line names the unused top-level keys (plain ones, the rest counted) and holds no value, nested value,
    /// key name with a space or symbol, or key over 40 characters.
    #[test]
    fn the_shape_line_names_unused_keys_and_no_value() {
        const MARKER: &str = "zqxmarker";
        let odd_key = format!("odd {MARKER} key with a symbol!{}", "x".repeat(30));
        let answer = json!({
            "five_hour": { "utilization": 42.5, "note": format!("{MARKER}-nested") },
            "seven_day": null,
            "plan_label": format!("{MARKER}-value"),
            "accountEmail": format!("{MARKER}@example.invalid"),
            odd_key: MARKER,
        });
        let (result, logs) = parse_logged(&answer);
        assert!(result.is_ok(), "the answer has a window");
        assert!(logs.contains("plan_label"), "{logs}");
        assert!(logs.contains("accountEmail"), "{logs}");
        assert!(logs.contains("and 1 other keys"), "{logs}");
        assert!(!logs.contains(MARKER), "{logs}");
    }

    /// Each of `five_hour` and `seven_day` is named as absent, null, object or other, and the line holds no value.
    #[test]
    fn the_shape_line_says_whether_each_window_is_absent_null_object_or_other() {
        for (answer, five_hour, seven_day) in [
            (
                json!({ "seven_day": { "utilization": 3.0 } }),
                "absent",
                "object",
            ),
            (
                json!({ "five_hour": null, "seven_day": { "utilization": 3.0 } }),
                "null",
                "object",
            ),
            (
                json!({ "five_hour": "zqxmarker soon", "seven_day": [1] }),
                "other",
                "other",
            ),
        ] {
            let (_, logs) = parse_logged(&answer);
            assert!(
                logs.contains(&format!("five_hour=\"{five_hour}\"")),
                "{answer}: {logs}"
            );
            assert!(
                logs.contains(&format!("seven_day=\"{seven_day}\"")),
                "{answer}: {logs}"
            );
            assert!(!logs.contains("zqxmarker"), "{logs}");
        }
    }
}
