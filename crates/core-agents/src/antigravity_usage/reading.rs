//! Reads the quota out of the envelope agy prints for `/usage` in print mode with `--output-format json`.
//!
//! The payload is `command.data`, not `response`: `response` is a tab-joined rendering that rounds the fraction to a
//! whole percent and drops the bucket ids and `disabled`.

use massorca_protocol::methods::usage::{UsageWindow, WindowKind};
use serde_json::{Map, Value};

/// Seven days in minutes: the length of agy's `weekly` window.
const WEEKLY_MINUTES: u32 = 10_080;
/// Five hours in minutes: the length of agy's `5h` window.
const SESSION_MINUTES: u32 = 300;

/// The quota windows in the first line of `stdout` that is a usage envelope. `None` when no line is one, or when the
/// envelope holds no usable bucket.
pub fn windows_from_stdout(stdout: &str) -> Option<Vec<UsageWindow>> {
    json_lines(stdout).find_map(|value| windows_of_envelope(&value))
}

/// Whether a line of `stdout` shows that agy ran a model turn: a `num_turns` above zero, or a conversation id. A prompt
/// starts a conversation and spends quota; a command reply has neither.
pub fn shows_model_turn(stdout: &str) -> bool {
    json_lines(stdout).any(|value| {
        value
            .get("num_turns")
            .and_then(Value::as_f64)
            .is_some_and(|turns| turns > 0.0)
            || value
                .get("conversation_id")
                .and_then(Value::as_str)
                .is_some_and(|id| !id.is_empty())
    })
}

/// The JSON objects on the lines of `text` that start with `{`; any other line is log noise.
fn json_lines(text: &str) -> impl Iterator<Item = Value> + '_ {
    text.lines().filter_map(|line| {
        let line = line.trim();
        if line.starts_with('{') {
            serde_json::from_str::<Value>(line).ok()
        } else {
            None
        }
    })
}

/// The windows of a successful usage reply; `None` for any other envelope.
fn windows_of_envelope(value: &Value) -> Option<Vec<UsageWindow>> {
    if value.get("status")?.as_str()? != "SUCCESS" {
        return None;
    }
    // `/usage` and `/quota` both answer as `usage`, so another command's data never reads as quota.
    let command = value.get("command")?;
    if command.get("name")?.as_str()? != "usage" {
        return None;
    }
    let groups = command.get("data")?.get("groups")?.as_array()?;
    let windows: Vec<UsageWindow> = groups
        .iter()
        .filter_map(Value::as_object)
        .flat_map(group_windows)
        .collect();
    (!windows.is_empty()).then_some(windows)
}

/// The windows of one group's enabled buckets; a group without a name has none.
fn group_windows(group: &Map<String, Value>) -> Vec<UsageWindow> {
    let Some(name) = group
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
    else {
        return Vec::new();
    };
    // A disabled bucket is dropped: the tier does not meter it, so drawing it would claim headroom it lacks.
    let buckets: Vec<&Map<String, Value>> = group
        .get("buckets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter(|bucket| bucket.get("disabled").and_then(Value::as_bool) != Some(true))
        .collect();
    let window_of = |bucket: &Map<String, Value>| {
        bucket
            .get("window")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    buckets
        .iter()
        .filter_map(|bucket| {
            let window = window_of(bucket);
            let alike = buckets
                .iter()
                .filter(|other| window_of(other) == window)
                .count();
            bucket_window(bucket, name, alike)
        })
        .collect()
}

/// The window of one enabled bucket, `alike` being how many of its group's enabled buckets share its window; `None` when
/// it has no id or no finite remaining fraction.
fn bucket_window(bucket: &Map<String, Value>, group: &str, alike: usize) -> Option<UsageWindow> {
    bucket
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?;
    let remaining = bucket
        .get("remaining_fraction")?
        .as_f64()
        .filter(|fraction| fraction.is_finite())?;
    // Clamped before the cast, so an out-of-range fraction reads as 0% or 100% used.
    let percent = ((1.0 - remaining) * 100.0).round().clamp(0.0, 100.0) as u8;
    let (kind, minutes) = match bucket.get("window").and_then(Value::as_str) {
        Some("weekly") => (WindowKind::Weekly, Some(WEEKLY_MINUTES)),
        Some("5h") => (WindowKind::Session, Some(SESSION_MINUTES)),
        // An unknown window keeps its name and no length, so it is never drawn as a weekly limit.
        _ => (WindowKind::Unknown, None),
    };
    let bucket_name = bucket
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty());
    Some(UsageWindow {
        name: Some(capped(label(group, bucket_name, kind, alike))),
        window_minutes: minutes,
        used_percent: Some(f64::from(percent)),
        // agy sends the epoch for a pool with nothing to reset: that is no reset time, not one in 1970.
        resets_at_ms: bucket
            .get("reset_time")
            .and_then(Value::as_str)
            .and_then(reset_ms)
            .filter(|at| *at > 0),
        ..UsageWindow::new(kind)
    })
}

/// The window's name: the group's. The window's kind already says weekly or five-hour, and agy's bucket names ("Weekly
/// Limit Remaining") would contradict the percent used drawn beside them. Only a window of unknown kind, or one that
/// shares its window with another bucket of the group, adds the bucket's name to tell it apart.
fn label(group: &str, bucket: Option<&str>, kind: WindowKind, alike: usize) -> String {
    match bucket {
        Some(bucket) if kind == WindowKind::Unknown || alike > 1 => format!("{group} · {bucket}"),
        _ => group.to_owned(),
    }
}

/// The longest window name kept, in characters: a longer name from agy is cut here.
const NAME_CHARS: usize = 80;

/// `name` cut to [`NAME_CHARS`] characters.
fn capped(name: String) -> String {
    name.chars().take(NAME_CHARS).collect()
}

/// An RFC 3339 reset time as Unix milliseconds; `None` for any other text.
fn reset_ms(text: &str) -> Option<i64> {
    text.parse::<jiff::Timestamp>()
        .ok()
        .map(|at| at.as_millisecond())
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::usage::WindowKind;
    use serde_json::{Value, json};

    use super::*;

    /// The `/usage` envelope agy 1.2.11 printed, recorded verbatim: a command reply, `num_turns` 0, no conversation.
    const REAL_AGY_1_2_11_STDOUT: &str = r#"{"conversation_id":"","status":"SUCCESS","response":"Gemini Models\tWeekly Limit Remaining\t100%\t2026-10-07T08:08:35Z\nClaude and GPT models\tWeekly Limit Remaining\t100%\t2026-10-07T08:08:35Z\n","duration_seconds":0,"num_turns":0,"usage":{"input_tokens":0,"output_tokens":0,"thinking_tokens":0,"cache_read_tokens":0,"total_tokens":0},"command":{"name":"usage","data":{"description":"Within each group, models share a weekly limit.","groups":[{"name":"Gemini Models","description":"Models within this group: Gemini Flash, Gemini Pro","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":1,"reset_time":"2026-10-07T08:08:35Z"}]},{"name":"Claude and GPT models","description":"Models within this group: Claude Opus, Claude Sonnet, GPT-OSS","buckets":[{"id":"3p-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":1,"reset_time":"2026-10-07T08:08:35Z"}]}]}}}"#;

    fn epoch_ms(text: &str) -> i64 {
        text.parse::<jiff::Timestamp>()
            .expect("an RFC 3339 time")
            .as_millisecond()
    }

    fn envelope(groups: Value) -> String {
        json!({
            "status": "SUCCESS",
            "command": { "name": "usage", "data": { "description": "Pool help.", "groups": groups } }
        })
        .to_string()
    }

    fn window(
        kind: WindowKind,
        name: &str,
        minutes: Option<u32>,
        used: f64,
        resets_at_ms: Option<i64>,
    ) -> UsageWindow {
        UsageWindow {
            name: Some(name.to_owned()),
            window_minutes: minutes,
            used_percent: Some(used),
            resets_at_ms,
            ..UsageWindow::new(kind)
        }
    }

    #[test]
    fn the_recorded_1_2_11_payload_reads_as_two_weekly_pools() {
        let reset = Some(epoch_ms("2026-10-07T08:08:35Z"));
        assert_eq!(
            windows_from_stdout(REAL_AGY_1_2_11_STDOUT),
            Some(vec![
                window(
                    WindowKind::Weekly,
                    "Gemini Models",
                    Some(10_080),
                    0.0,
                    reset
                ),
                window(
                    WindowKind::Weekly,
                    "Claude and GPT models",
                    Some(10_080),
                    0.0,
                    reset
                ),
            ])
        );
    }

    #[test]
    fn log_noise_around_the_envelope_is_skipped() {
        let stdout = format!(
            "I0926 16:22:51.157090 quota_manager.go:36] doRefreshQuota\n{REAL_AGY_1_2_11_STDOUT}\nBye."
        );
        assert_eq!(
            windows_from_stdout(&stdout).map(|windows| windows.len()),
            Some(2)
        );
    }

    #[test]
    fn output_without_an_envelope_reads_nothing() {
        for stdout in ["You are not logged into Antigravity.", "", "{ not json"] {
            assert_eq!(windows_from_stdout(stdout), None, "{stdout:?}");
        }
    }

    #[test]
    fn a_five_hour_bucket_is_the_session_window_and_a_weekly_one_is_weekly() {
        let stdout = envelope(json!([{
            "name": "Gemini Models",
            "buckets": [
                { "id": "gemini-5h", "name": "5h Limit Remaining", "window": "5h", "remaining_fraction": 0.25, "reset_time": "2026-09-30T12:00:00Z" },
                { "id": "gemini-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 0.5, "reset_time": "2026-10-07T00:00:00Z" }
            ]
        }]));
        let windows = windows_from_stdout(&stdout).expect("the envelope reads");
        assert_eq!(windows[0].window, WindowKind::Session);
        assert_eq!(windows[0].window_minutes, Some(300));
        assert_eq!(windows[0].used_percent, Some(75.0));
        assert_eq!(windows[1].window, WindowKind::Weekly);
        assert_eq!(windows[1].window_minutes, Some(10_080));
        assert_eq!(windows[1].used_percent, Some(50.0));
    }

    #[test]
    fn a_group_with_several_buckets_names_each_window_apart() {
        let stdout = envelope(json!([{
            "name": "Gemini Models",
            "buckets": [
                { "id": "gemini-5h", "name": "5h", "window": "5h", "remaining_fraction": 1 },
                { "id": "gemini-weekly", "name": "Weekly", "window": "weekly", "remaining_fraction": 1 }
            ]
        }]));
        let names: Vec<Option<String>> = windows_from_stdout(&stdout)
            .unwrap_or_default()
            .into_iter()
            .map(|window| window.name)
            .collect();
        // The kind tells the two windows apart, so each is named by its group only.
        assert_eq!(
            names,
            [
                Some("Gemini Models".to_owned()),
                Some("Gemini Models".to_owned())
            ]
        );
    }

    #[test]
    fn a_bucket_name_is_kept_only_where_the_kind_cannot_tell_windows_apart() {
        let stdout = envelope(json!([{
            "name": "Gemini Models",
            "buckets": [
                { "id": "a", "name": "Pro Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 1 },
                { "id": "b", "name": "Flash Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 1 },
                { "id": "c", "name": "Daily", "window": "daily", "remaining_fraction": 1 }
            ]
        }]));
        let names: Vec<Option<String>> = windows_from_stdout(&stdout)
            .unwrap_or_default()
            .into_iter()
            .map(|window| window.name)
            .collect();
        assert_eq!(
            names,
            [
                Some("Gemini Models · Pro Weekly Limit Remaining".to_owned()),
                Some("Gemini Models · Flash Weekly Limit Remaining".to_owned()),
                Some("Gemini Models · Daily".to_owned())
            ]
        );
    }

    #[test]
    fn an_epoch_reset_time_is_no_reset_time() {
        let stdout = envelope(json!([{
            "name": "Claude and GPT models",
            "buckets": [{ "id": "3p-weekly", "window": "weekly", "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z" }]
        }]));
        let windows = windows_from_stdout(&stdout).expect("the envelope reads");
        assert_eq!(windows[0].resets_at_ms, None);
    }

    #[test]
    fn a_disabled_bucket_is_dropped_rather_than_drawn_as_unused() {
        let stdout = envelope(json!([{
            "name": "Gemini Models",
            "buckets": [
                { "id": "gemini-5h", "name": "5h", "window": "5h", "remaining_fraction": 1, "disabled": true },
                { "id": "gemini-weekly", "name": "Weekly", "window": "weekly", "remaining_fraction": 0, "reset_time": "2026-10-01T00:00:00Z" }
            ]
        }]));
        assert_eq!(
            windows_from_stdout(&stdout),
            Some(vec![window(
                WindowKind::Weekly,
                "Gemini Models",
                Some(10_080),
                100.0,
                Some(epoch_ms("2026-10-01T00:00:00Z")),
            )])
        );
    }

    #[test]
    fn an_unrecognised_window_is_a_named_bucket_of_unknown_kind() {
        let stdout = envelope(json!([{
            "name": "Gemini Models",
            "buckets": [{ "id": "gemini-monthly", "window": "monthly", "remaining_fraction": 0.4 }]
        }]));
        assert_eq!(
            windows_from_stdout(&stdout),
            Some(vec![window(
                WindowKind::Unknown,
                "Gemini Models",
                None,
                60.0,
                None
            )])
        );
    }

    #[test]
    fn a_fraction_outside_zero_to_one_is_clamped_to_the_percent_range() {
        let stdout = envelope(json!([{
            "name": "G",
            "buckets": [
                { "id": "a", "window": "weekly", "remaining_fraction": 1.4 },
                { "id": "b", "window": "5h", "remaining_fraction": -0.2 }
            ]
        }]));
        let used: Vec<Option<f64>> = windows_from_stdout(&stdout)
            .expect("the envelope reads")
            .iter()
            .map(|window| window.used_percent)
            .collect();
        assert_eq!(used, [Some(0.0), Some(100.0)]);
    }

    #[test]
    fn a_reset_time_that_is_not_a_timestamp_is_unknown() {
        let stdout = envelope(json!([{
            "name": "G",
            "buckets": [{ "id": "a", "window": "weekly", "remaining_fraction": 1, "reset_time": "soon" }]
        }]));
        let windows = windows_from_stdout(&stdout).expect("the envelope reads");
        assert_eq!(windows[0].resets_at_ms, None);
    }

    #[test]
    fn a_bucket_needs_an_id_and_a_finite_fraction() {
        let without_id = envelope(json!([{
            "name": "G",
            "buckets": [{ "window": "weekly", "remaining_fraction": 1 }]
        }]));
        let text_fraction = envelope(json!([{
            "name": "G",
            "buckets": [{ "id": "a", "window": "weekly", "remaining_fraction": "1" }]
        }]));
        assert_eq!(windows_from_stdout(&without_id), None);
        assert_eq!(windows_from_stdout(&text_fraction), None);
    }

    #[test]
    fn only_a_successful_usage_reply_with_a_usable_bucket_reads() {
        let usable = json!([{ "name": "G", "buckets": [{ "id": "a", "window": "weekly", "remaining_fraction": 1 }] }]);
        let all_disabled = json!([{
            "name": "G",
            "buckets": [{ "id": "a", "window": "weekly", "remaining_fraction": 1, "disabled": true }]
        }]);
        let replies = [
            json!({ "status": "ERROR", "command": { "name": "usage", "data": { "groups": usable } } }),
            json!({ "status": "SUCCESS", "command": { "name": "models", "data": { "groups": usable } } }),
            json!({ "status": "SUCCESS" }),
            json!({ "status": "SUCCESS", "command": { "name": "usage", "data": {} } }),
            json!({ "status": "SUCCESS", "command": { "name": "usage", "data": { "groups": [] } } }),
            json!({ "status": "SUCCESS", "command": { "name": "usage", "data": { "groups": [{ "name": "G", "buckets": [{ "id": "a" }] }] } } }),
            json!({ "status": "SUCCESS", "command": { "name": "usage", "data": { "groups": all_disabled } } }),
            json!("nope"),
            Value::Null,
        ];
        for reply in replies {
            assert_eq!(windows_from_stdout(&reply.to_string()), None, "{reply}");
        }
    }

    #[test]
    fn a_window_name_is_cut_at_eighty_characters() {
        let long = "x".repeat(300);
        let stdout = envelope(json!([{
            "name": long,
            "buckets": [{ "id": "b", "window": "weekly", "remaining_fraction": 0.5 }]
        }]));
        let windows = windows_from_stdout(&stdout).expect("a usage reading");
        assert_eq!(
            windows[0].name.as_deref().map(|name| name.chars().count()),
            Some(80)
        );
    }

    #[test]
    fn a_turn_or_a_conversation_shows_a_model_turn() {
        let turn = r#"{"conversation_id":"28a5ca91-301f-4050-8efc-9c82c4e64df3","status":"ERROR","response":"","num_turns":1}"#;
        assert!(shows_model_turn(turn));
        assert!(shows_model_turn(r#"{"status":"SUCCESS","num_turns":2}"#));
        assert!(shows_model_turn(&format!("log noise\n{turn}")));
    }

    #[test]
    fn a_command_reply_shows_no_model_turn() {
        assert!(!shows_model_turn(REAL_AGY_1_2_11_STDOUT));
        assert!(!shows_model_turn(
            "I0926 quota_manager.go:45] doRefreshQuota\nBye."
        ));
    }
}
