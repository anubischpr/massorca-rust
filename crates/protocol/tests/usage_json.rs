use massorca_protocol::methods::usage::{
    AccountUsage, ExtraUsage, UsageSource, UsageState, UsageWindow, WindowKind,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::fmt::Debug;

/// Checks that `value` serializes to `expected` and that `expected` decodes back to `value`.
fn assert_wire<T>(value: &T, expected: &Value)
where
    T: Serialize + DeserializeOwned + Debug + PartialEq,
{
    assert_eq!(&serde_json::to_value(value).expect("serializes"), expected);
    let decoded: T = serde_json::from_value(expected.clone()).expect("deserializes");
    assert_eq!(&decoded, value);
}

/// Extra usage in US dollars with nothing reported yet. A test sets only the fields it checks.
fn usd_extra() -> ExtraUsage {
    ExtraUsage {
        currency: "USD".to_owned(),
        exponent: 2,
        spent_minor: None,
        limit_minor: None,
        balance_minor: None,
    }
}

#[test]
fn a_reading_carries_its_plan_reset_credits_and_extra_usage() {
    let usage = AccountUsage {
        state: UsageState::Ok,
        plan: Some("plus".to_owned()),
        reset_credits_available: Some(2),
        extra_usage: Some(ExtraUsage {
            spent_minor: Some(1_240),
            limit_minor: Some(5_000),
            ..usd_extra()
        }),
        ..AccountUsage::pending("codex", "a-1", "work")
    };
    assert_wire(
        &usage,
        &json!({
            "kind": "codex", "account": "a-1", "label": "work", "state": "ok",
            "plan": "plus", "windows": [], "reset_credits_available": 2,
            "extra_usage": {
                "currency": "USD", "exponent": 2, "spent_minor": 1240, "limit_minor": 5000
            },
            "source": "local_logs"
        }),
    );
}

#[test]
fn a_window_for_one_model_carries_its_name() {
    let window = UsageWindow {
        name: Some("Fable".to_owned()),
        used_percent: Some(40.0),
        ..UsageWindow::new(WindowKind::Weekly)
    };
    assert_wire(
        &window,
        &json!({ "window": "weekly", "name": "Fable", "used_percent": 40.0, "limited": false }),
    );
}

#[test]
fn window_kinds_keep_their_wire_names_and_monthly_is_one_of_them() {
    assert_wire(&WindowKind::Session, &json!("session"));
    assert_wire(&WindowKind::Weekly, &json!("weekly"));
    assert_wire(&WindowKind::Monthly, &json!("monthly"));
}

#[test]
fn used_percent_above_100_is_kept_as_reported() {
    let window = UsageWindow {
        used_percent: Some(130.0),
        ..UsageWindow::new(WindowKind::Session)
    };
    assert_wire(
        &window,
        &json!({ "window": "session", "used_percent": 130.0, "limited": false }),
    );
}

#[test]
fn extra_usage_is_minor_units_of_one_currency() {
    let extra = ExtraUsage {
        spent_minor: Some(1_240),
        limit_minor: Some(5_000),
        ..usd_extra()
    };
    assert_wire(
        &extra,
        &json!({ "currency": "USD", "exponent": 2, "spent_minor": 1240, "limit_minor": 5000 }),
    );
}

#[test]
fn extra_usage_without_amounts_still_decodes() {
    let extra: ExtraUsage =
        serde_json::from_value(json!({ "currency": "USD", "exponent": 2 })).expect("decodes");
    assert_eq!(extra.spent_minor, None);
    assert_eq!(extra.limit_minor, None);
    assert_wire(&extra, &json!({ "currency": "USD", "exponent": 2 }));
}

#[test]
fn extra_usage_carries_the_remaining_prepaid_balance() {
    let extra = ExtraUsage {
        balance_minor: Some(2_500),
        ..usd_extra()
    };
    assert_wire(
        &extra,
        &json!({ "currency": "USD", "exponent": 2, "balance_minor": 2500 }),
    );
}

#[test]
fn zero_reset_credits_is_an_answer_and_an_unreported_count_is_absent() {
    let none_left = AccountUsage {
        reset_credits_available: Some(0),
        ..AccountUsage::pending("codex", "a-1", "work")
    };
    let value = serde_json::to_value(&none_left).expect("serializes");
    assert_eq!(value["reset_credits_available"], json!(0));

    let unreported = AccountUsage::pending("codex", "a-1", "work");
    let value = serde_json::to_value(&unreported).expect("serializes");
    assert!(value.get("reset_credits_available").is_none());
}

#[test]
fn a_reading_from_an_older_service_still_decodes() {
    let usage: AccountUsage = serde_json::from_value(json!({
        "kind": "claude", "account": "a-2", "label": "home", "state": "ok",
        "windows": [{
            "window": "session", "window_minutes": 300, "used_percent": 12.5, "limited": false
        }],
        "source": "local_logs"
    }))
    .expect("decodes");
    assert_eq!(usage.plan, None);
    assert_eq!(usage.reset_credits_available, None);
    assert_eq!(usage.extra_usage, None);
    assert_eq!(usage.windows[0].name, None);
    assert_eq!(usage.windows[0].used_percent, Some(12.5));
}

#[test]
fn the_time_the_windows_were_read_is_absent_until_a_reading_has_windows() {
    let kept = AccountUsage {
        state: UsageState::Error,
        windows: vec![UsageWindow {
            used_percent: Some(40.0),
            ..UsageWindow::new(WindowKind::Session)
        }],
        windows_read_at_ms: Some(1_000),
        error: Some("the account's logs could not be read: permission denied".to_owned()),
        ..AccountUsage::pending("claude", "a-1", "work")
    };
    assert_wire(
        &kept,
        &json!({
            "kind": "claude", "account": "a-1", "label": "work", "state": "error",
            "windows": [{ "window": "session", "used_percent": 40.0, "limited": false }],
            "windows_read_at_ms": 1000,
            "error": "the account's logs could not be read: permission denied",
            "source": "local_logs"
        }),
    );
    let unread = AccountUsage::pending("claude", "a-1", "work");
    let value = serde_json::to_value(&unread).expect("serializes");
    assert!(value.get("windows_read_at_ms").is_none());
}

#[test]
fn signed_out_keeps_its_wire_name_and_an_unknown_state_still_decodes() {
    assert_wire(&UsageState::SignedOut, &json!("signed_out"));
    let usage = AccountUsage {
        state: UsageState::SignedOut,
        ..AccountUsage::pending("claude", "a-3", "home")
    };
    assert_wire(
        &usage,
        &json!({
            "kind": "claude", "account": "a-3", "label": "home", "state": "signed_out",
            "windows": [], "source": "local_logs"
        }),
    );
    // An older client that does not know `signed_out` reads it, like any new state, as unknown.
    let decoded: UsageState = serde_json::from_value(json!("signed_out_later")).unwrap();
    assert_eq!(decoded, UsageState::Unknown);
}

#[test]
fn a_current_host_answers_on_and_an_old_host_off_still_decodes() {
    use massorca_protocol::methods::usage::{Collection, UsageList};
    assert_wire(
        &UsageList::on(Vec::new()),
        &json!({ "collection": "on", "accounts": [] }),
    );
    let old: UsageList = serde_json::from_value(json!({ "collection": "off" })).unwrap();
    assert_eq!(old.collection, Collection::Off);
    assert!(old.accounts.is_empty());
}

#[test]
fn the_official_api_source_has_its_wire_name_and_an_unknown_source_still_decodes() {
    assert_wire(&UsageSource::LocalLogs, &json!("local_logs"));
    assert_wire(&UsageSource::OfficialApi, &json!("official_api"));
    // An older client reads a source it does not know as unknown; the unknown example is not `official_api`.
    let decoded: UsageSource = serde_json::from_value(json!("a_future_source")).unwrap();
    assert_eq!(decoded, UsageSource::Unknown);
    let usage = AccountUsage {
        state: UsageState::Ok,
        source: UsageSource::OfficialApi,
        ..AccountUsage::pending("claude", "a-4", "work")
    };
    assert_wire(
        &usage,
        &json!({
            "kind": "claude", "account": "a-4", "label": "work", "state": "ok",
            "windows": [], "source": "official_api"
        }),
    );
}

#[test]
fn refreshing_has_its_wire_name_and_an_older_client_reads_it_as_unknown() {
    assert_wire(&UsageState::Refreshing, &json!("refreshing"));
    let usage = AccountUsage {
        state: UsageState::Refreshing,
        ..AccountUsage::pending("claude", "a-5", "home")
    };
    assert_wire(
        &usage,
        &json!({
            "kind": "claude", "account": "a-5", "label": "home", "state": "refreshing",
            "windows": [], "source": "local_logs"
        }),
    );
    /// The state as a client built before `refreshing` existed declares it.
    #[derive(Debug, PartialEq, serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum OlderUsageState {
        Pending,
        Ok,
        NoData,
        Error,
        SignedOut,
        #[serde(other)]
        Unknown,
    }
    let older: OlderUsageState = serde_json::from_value(json!("refreshing")).unwrap();
    assert_eq!(older, OlderUsageState::Unknown);
}

#[test]
fn key_refused_has_its_wire_name_and_an_older_client_reads_it_as_unknown() {
    assert_wire(&UsageState::KeyRefused, &json!("key_refused"));
    let usage = AccountUsage {
        state: UsageState::KeyRefused,
        ..AccountUsage::pending("gentle-shell", "host", "Gentle Shell")
    };
    assert_wire(
        &usage,
        &json!({
            "kind": "gentle-shell", "account": "host", "label": "Gentle Shell", "state": "key_refused",
            "windows": [], "source": "local_logs"
        }),
    );
    /// The state as a client built before `key_refused` existed declares it.
    #[derive(Debug, PartialEq, serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum OlderUsageState {
        Pending,
        Ok,
        NoData,
        Error,
        SignedOut,
        Refreshing,
        UpdateRequired,
        #[serde(other)]
        Unknown,
    }
    let older: OlderUsageState = serde_json::from_value(json!("key_refused")).unwrap();
    assert_eq!(older, OlderUsageState::Unknown);
    // And this client reads a state newer than itself as unknown, as before.
    let newer: UsageState = serde_json::from_value(json!("key_refused_later")).unwrap();
    assert_eq!(newer, UsageState::Unknown);
}
