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

use massorca_core_agents::account_credential::Credential;
use massorca_protocol::methods::usage::{ExtraUsage, UsageSource, UsageWindow, WindowKind};
use serde_json::{Map, Value};
use zeroize::Zeroizing;

use super::Reading;
use super::official;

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

/// The reading of an answer, or why it is not one.
pub(super) fn parse(body: &[u8]) -> Result<Reading, String> {
    let answer = official::object(body)?;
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
fn reset_time(value: &Value) -> Option<i64> {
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
