//! Usage and limits of each agent account, read on the host that runs the agent (capability `usage/1`, decision 0154).
//!
//! Each host answers for itself only, for every active agent account: no setting turns it off (owner ruling of
//! 2026-11-28), so a current host always answers `collection: "on"`. The service keeps one cached reading per account and
//! refreshes it on its own cadence, backing off after a failed read and never reading an account that is signed out. Reads answer from that cache and never fetch; a reader subscribes to [`TOPIC_USAGE_CHANGED`] and reads
//! again when it fires.

use serde::{Deserialize, Serialize};

/// Params: [`UsageParams`]. Result: [`UsageList`], from the cache.
pub const LIST: &str = "usage.list";
/// Params: [`UsageParams`]. Result: [`UsageList`], after one fetch of each selected account. A fetch is skipped for an
/// account read in the last few seconds, and concurrent refreshes of one account share one fetch.
pub const REFRESH: &str = "usage.refresh";
/// Params: [`CodexResetCreditParams`]. Result: [`CodexResetCreditResult`]. Spends one Codex rate-limit reset credit
/// when `confirm` is true and `dry_run` is false (capability `usage-codex-reset-credit/1`, decision 0253).
pub const CODEX_RESET_CREDIT: &str = "usage.codex_reset_credit";
/// Event topic: an account's usage reading changed, or was dropped because the account is gone. The id is
/// `<kind>/<account id>`.
pub const TOPIC_USAGE_CHANGED: &str = "usage.changed";
/// The reserved account id of a host-level row: a kind with no MassOrca account reads its usage on this host as one row
/// under this id, which no account can take (decision 0158).
pub const HOST_ACCOUNT: &str = "host";

/// Selects accounts: every account of every kind with a usage reader when both are absent. An account id the host does
/// not know is refused with an error, never answered with an empty list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// An account id, or [`HOST_ACCOUNT`] for a host-level row; the kind is then optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

/// Params of `usage.codex_reset_credit` (capability `usage-codex-reset-credit/1`, decision 0253).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexResetCreditParams {
    /// Codex account id; defaults to the active Codex account on this host when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// Must be `true` to spend a reset credit; `false` returns a refusal without contacting the vendor.
    #[serde(default)]
    pub confirm: bool,
    /// When `true`, validates the target Codex account and previews the action without spending a credit.
    #[serde(default)]
    pub dry_run: bool,
}

/// Result of `usage.codex_reset_credit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexResetCreditResult {
    pub account: String,
    pub label: String,
    /// Whether one reset credit was spent by this call.
    #[serde(default)]
    pub spent: bool,
    /// Whether the call ran in preview mode without spending.
    #[serde(default)]
    pub dry_run: bool,
    /// Reset credits remaining after the call (or cached count in dry-run), when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_credits_available: Option<u32>,
    /// Human-readable summary of what happened or why nothing was spent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Result of `usage.list` and `usage.refresh`: one entry per account, by kind then account creation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageList {
    /// Whether this host collects usage. A current host always answers `on`; the field stays because older clients read
    /// it, and `off` comes only from an older host whose usage switch was off.
    pub collection: Collection,
    /// The accounts; always empty when `collection` is `off`.
    #[serde(default)]
    pub accounts: Vec<AccountUsage>,
}

/// Whether a host collects usage. A current host always answers [`Collection::On`]; [`Collection::Off`] stays for older
/// hosts, which had a usage switch that was off by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Collection {
    On,
    Off,
    #[serde(other)]
    Unknown,
}

impl UsageList {
    /// The answer of a host that collects usage.
    pub fn on(accounts: Vec<AccountUsage>) -> Self {
        Self {
            collection: Collection::On,
            accounts,
        }
    }

    /// The answer of an older host whose collection was off; a current host never gives it.
    pub fn off() -> Self {
        Self {
            collection: Collection::Off,
            accounts: Vec::new(),
        }
    }
}

/// The last reading of one account.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AccountUsage {
    pub kind: String,
    /// An account id, or [`HOST_ACCOUNT`] for a host-level row.
    pub account: String,
    pub label: String,
    pub state: UsageState,
    /// The subscription plan the vendor reports, under the vendor's own name for it, such as `plus`; for Gentle Shell, the
    /// gateway's name `Nan`, which the key's gateway is. Absent when none is reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// The windows the reading found. Empty unless `state` is `ok`, or `error` while the windows of an earlier `ok`
    /// reading are kept: `windows_read_at_ms` then says when they were read.
    #[serde(default)]
    pub windows: Vec<UsageWindow>,
    /// When the windows shown were read. Set when `state` is `ok`, and when an `error` still shows the windows of an
    /// earlier `ok` reading, which are kept for 30 minutes after that read, or 24 hours when the windows show the limit
    /// reached (ACC-15). Absent otherwise. Kept in the service's memory only, per account; cleared when the account is
    /// removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_read_at_ms: Option<i64>,
    /// The reset credits the account can still spend, when the vendor reports them (Codex). Zero is an answer; absent
    /// means the count is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_credits_available: Option<u32>,
    /// Money the account can spend past its windows, when the vendor reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_usage: Option<ExtraUsage>,
    /// When the service last tried to read the account, successful or not. Absent before the first read. The time the
    /// shown windows were read is `windows_read_at_ms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at_ms: Option<i64>,
    /// The time of the newest record the reading used: how fresh the figures are, not when they were read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at_ms: Option<i64>,
    /// When the service reads the account next on its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_fetch_at_ms: Option<i64>,
    /// Why the last read failed; set only when `state` is `error`. Never holds file contents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub source: UsageSource,
}

/// The state of an account's reading.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageState {
    /// Not read yet; the service reads it shortly.
    #[default]
    Pending,
    Ok,
    /// The account's folder holds no usage records the reader knows.
    NoData,
    /// The last read failed; `error` says why. Windows still shown are those of an earlier `ok` reading, as of
    /// `windows_read_at_ms`. The service tries again later, backing off.
    Error,
    /// The account's vendor sign-in is missing, so its usage is not read at all; it is read again once it is signed in.
    /// Also the state of a signed-in account whose sign-in the vendor's usage endpoint still refuses after its own CLI
    /// was run to refresh it (decision 0056, amendment of 2026-11-30); the account's own state is not changed by that,
    /// and its usage is read again once its credential changes.
    SignedOut,
    /// The account's sign-in expired, or the vendor's usage endpoint refused it, while a live session of the account
    /// runs: that session's CLI refreshes the sign-in itself, and the service reads again on its next cycle (decision
    /// 0056, amendment of 2026-11-30). Not an error. Windows still shown are those of an earlier `ok` reading, as of
    /// `windows_read_at_ms`, kept as an `error` keeps them. A client that does not know it reads it as `Unknown`.
    Refreshing,
    /// The agent's version cannot report usage: update the agent. The service keeps the row and checks again later,
    /// without retrying the read (decision 0158).
    UpdateRequired,
    /// The vendor's gateway refused the API key the agent uses on this host (HTTP 401 or 403), so usage cannot be read.
    /// No figures; not an error with a retry: the same key is not sent again until it changes, and nothing refreshes it
    /// (decision 0158, amendment for Gentle Shell). A client that does not know it reads it as `Unknown`.
    KeyRefused,
    /// A state this client does not know.
    #[serde(other)]
    Unknown,
}

/// Where a reading comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageSource {
    /// The vendor CLI's own logs and state files in the account's folder; nothing is fetched.
    #[default]
    LocalLogs,
    /// The vendor's official usage endpoint, asked with the account's own credential (decisions 0154 and 0176).
    OfficialApi,
    /// The vendor CLI's own usage command, run on this host with the CLI's own sign-in; no credential is lent (decision
    /// 0158).
    Cli,
    #[serde(other)]
    Unknown,
}

/// Money an account can spend past its windows, as the vendor reports it: amounts in minor units of one currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtraUsage {
    /// The ISO 4217 code of the currency, such as `USD`.
    pub currency: String,
    /// The decimal places of `currency`: with 2, 1240 reads as 12.40. Both amounts use it.
    pub exponent: u8,
    /// The amount spent, in minor units of `currency`. Absent when the vendor does not report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent_minor: Option<i64>,
    /// The spend limit, in minor units of `currency`. Absent when the account has no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_minor: Option<i64>,
    /// The remaining prepaid balance, in minor units of `currency`. Absent when the vendor does not report one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance_minor: Option<i64>,
}

/// One limit window of an account.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageWindow {
    pub window: WindowKind,
    /// The model or pool the window is for, such as `Fable` or a Cursor pool. Absent for the account's own window of its
    /// kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The window's length, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_minutes: Option<u32>,
    /// Percent of the window's limit used, when the vendor recorded it. Absent means unknown, never 0. A value above 100
    /// is usage past the limit: the wire does not clamp it, and the client decides how to draw it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<i64>,
    /// Tokens the account's logs record in the window, when the reader counts them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    /// The vendor reported the limit as reached in this window.
    #[serde(default)]
    pub limited: bool,
}

/// Which limit a window is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowKind {
    /// The short window: Claude's 5-hour session, Codex's primary limit.
    Session,
    /// The 7-day window.
    Weekly,
    /// The 30-day window: a plan's monthly allowance.
    Monthly,
    #[serde(other)]
    Unknown,
}

impl AccountUsage {
    /// An account not read yet.
    pub fn pending(kind: &str, account: &str, label: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            account: account.to_owned(),
            label: label.to_owned(),
            state: UsageState::Pending,
            plan: None,
            windows: Vec::new(),
            windows_read_at_ms: None,
            reset_credits_available: None,
            extra_usage: None,
            fetched_at_ms: None,
            observed_at_ms: None,
            next_fetch_at_ms: None,
            error: None,
            source: UsageSource::LocalLogs,
        }
    }

    /// The id of this account's [`TOPIC_USAGE_CHANGED`] events.
    pub fn event_id(&self) -> String {
        format!("{}/{}", self.kind, self.account)
    }
}

impl UsageWindow {
    /// A window with nothing known but its kind.
    pub fn new(window: WindowKind) -> Self {
        Self {
            window,
            name: None,
            window_minutes: None,
            used_percent: None,
            started_at_ms: None,
            resets_at_ms: None,
            tokens: None,
            limited: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AccountUsage, CodexResetCreditParams, CodexResetCreditResult, HOST_ACCOUNT, UsageList,
        UsageSource, UsageState, UsageWindow, WindowKind,
    };
    use serde_json::json;

    #[test]
    fn a_reading_has_its_wire_names() {
        let mut usage = AccountUsage::pending("codex", "a-1", "work");
        usage.state = UsageState::Ok;
        usage.fetched_at_ms = Some(2_000);
        usage.windows = vec![UsageWindow {
            window_minutes: Some(300),
            used_percent: Some(12.5),
            resets_at_ms: Some(9_000),
            ..UsageWindow::new(WindowKind::Session)
        }];
        let value = serde_json::to_value(&usage).unwrap();
        assert_eq!(
            value,
            json!({
                "kind": "codex", "account": "a-1", "label": "work", "state": "ok",
                "windows": [{
                    "window": "session", "window_minutes": 300, "used_percent": 12.5,
                    "resets_at_ms": 9000, "limited": false
                }],
                "fetched_at_ms": 2000, "source": "local_logs"
            })
        );
        assert_eq!(
            serde_json::from_value::<AccountUsage>(value).unwrap(),
            usage
        );
        assert_eq!(usage.event_id(), "codex/a-1");
    }

    #[test]
    fn the_host_row_and_the_new_names_have_their_wire_names() {
        assert_eq!(HOST_ACCOUNT, "host");
        assert_eq!(
            serde_json::to_value(UsageState::UpdateRequired).unwrap(),
            json!("update_required")
        );
        assert_eq!(
            serde_json::to_value(UsageSource::Cli).unwrap(),
            json!("cli")
        );
        assert_eq!(
            serde_json::from_value::<UsageState>(json!("update_required")).unwrap(),
            UsageState::UpdateRequired
        );
        assert_eq!(
            serde_json::from_value::<UsageSource>(json!("cli")).unwrap(),
            UsageSource::Cli
        );
    }

    #[test]
    fn unknown_names_from_a_newer_peer_still_decode() {
        let usage: AccountUsage = serde_json::from_value(json!({
            "kind": "claude", "account": "a-2", "label": "x", "state": "throttled",
            "windows": [{ "window": "quarterly" }], "source": "a_future_source"
        }))
        .unwrap();
        assert_eq!(usage.state, UsageState::Unknown);
        assert_eq!(usage.source, UsageSource::Unknown);
        assert_eq!(usage.windows[0].window, WindowKind::Unknown);
        assert_eq!(usage.source, super::UsageSource::Unknown);
        assert!(!usage.windows[0].limited);
        assert_eq!(
            serde_json::to_value(UsageList::off()).unwrap(),
            json!({ "collection": "off", "accounts": [] })
        );
    }

    #[test]
    fn codex_reset_credit_types_default_optional_fields() {
        let params: CodexResetCreditParams = serde_json::from_value(json!({})).unwrap();
        assert_eq!(params, CodexResetCreditParams::default());
        assert!(!params.confirm);
        assert!(!params.dry_run);
        assert_eq!(params.account, None);

        let result: CodexResetCreditResult = serde_json::from_value(json!({
            "account": "a-1",
            "label": "work"
        }))
        .unwrap();
        assert!(!result.spent);
        assert!(!result.dry_run);
        assert_eq!(result.reset_credits_available, None);
        assert_eq!(result.message, None);

        let full = CodexResetCreditResult {
            account: "a-1".to_owned(),
            label: "work".to_owned(),
            spent: true,
            dry_run: false,
            reset_credits_available: Some(1),
            message: Some("spent 1 Codex reset credit".to_owned()),
        };
        let encoded = serde_json::to_value(&full).unwrap();
        assert_eq!(
            serde_json::from_value::<CodexResetCreditResult>(encoded).unwrap(),
            full
        );
    }
}
