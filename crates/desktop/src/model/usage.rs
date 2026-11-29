//! This computer's agent accounts' usage, as the rail rings and the usage popover show it (ACC-09, ACC-10, ACC-15): a
//! ring per account with a reading, the 5-hour and weekly windows, and the newer-MassOrca state for a service that
//! cannot report usage. Free of GPUI.

use massorca_protocol::methods::usage::{
    AccountUsage, Collection, UsageList, UsageParams, UsageState, UsageWindow, WindowKind,
};

use super::agent_sessions::agent_of_kind;
use super::shell::{Agent, UsageAccount, UsageModel, UsageStatus, UsageWindowLine};

/// The usage colour slots the rings cycle through, as the core assigns them (decision 0154).
const USAGE_SLOTS: usize = 6;

/// The rail's usage rings: one per agent account, with no setting to turn on. Nothing shows before the store is loaded, or
/// for a host whose usage is off or that has no account; a placeholder ring shows while the service's answer is not known
/// or when it cannot report usage.
pub fn rings(
    loaded: bool,
    offered: bool,
    list: Option<&UsageList>,
    now_ms: i64,
) -> Vec<UsageModel> {
    if !loaded {
        return Vec::new();
    }
    if !offered {
        return vec![placeholder(UsageStatus::NeedsNewerService)];
    }
    let Some(list) = list else {
        return vec![placeholder(UsageStatus::Loading)];
    };
    match list.collection {
        // An older host with usage off has nothing to show, and offers no switch.
        Collection::Off => Vec::new(),
        Collection::Unknown => vec![placeholder(UsageStatus::Unavailable)],
        Collection::On => list
            .accounts
            .iter()
            .enumerate()
            .map(|(index, account)| ring(account, index, now_ms))
            .collect(),
    }
}

/// The ring's reading for an account: the 5-hour window's percent when the vendor recorded it, else the weekly one's.
/// A missing percent is unknown and never zero; an error holds no numbers, so no stale percent shows (ACC-15).
pub fn status_of(account: &AccountUsage) -> UsageStatus {
    match account.state {
        UsageState::Pending => UsageStatus::Loading,
        UsageState::Ok => {
            percent_of(account).map_or(UsageStatus::NotReported, UsageStatus::Percent)
        }
        UsageState::NoData => UsageStatus::NotReported,
        UsageState::Error => UsageStatus::Failed,
        UsageState::Unknown => UsageStatus::Unavailable,
    }
}

/// One window's line in the popover: its name, what it holds, its percentage and when it resets.
pub fn window_line(window: &UsageWindow, now_ms: i64) -> UsageWindowLine {
    let title = match window.window {
        WindowKind::Session if window.window_minutes == Some(300) => "5-hour window".to_owned(),
        WindowKind::Session => "Session window".to_owned(),
        WindowKind::Weekly => "Weekly window".to_owned(),
        WindowKind::Unknown => "Limit window".to_owned(),
    };
    let percent = window
        .used_percent
        .filter(|percent| percent.is_finite())
        .map(|percent| percent.max(0.0) as f32);
    let value = match (percent, window.tokens) {
        (Some(percent), _) => format!("{} % used", percent.round() as u64),
        (None, Some(tokens)) => tokens_text(tokens),
        (None, None) => "Not reported".to_owned(),
    };
    let resets = match window.resets_at_ms {
        Some(at) if at > now_ms => resets_text(at, now_ms),
        _ => String::new(),
    };
    UsageWindowLine {
        title,
        value,
        resets,
        percent,
        limited: window.limited,
    }
}

/// When a window resets: "Resets in 2 h 10 min", or "Resets Monday 09:00" when it is more than a day away.
fn resets_text(at: i64, now_ms: i64) -> String {
    const DAY_MS: i64 = 24 * 60 * 60 * 1000;
    if at - now_ms > DAY_MS
        && let Ok(when) = jiff::Timestamp::from_millisecond(at)
    {
        let local = when.to_zoned_datetime(jiff::tz::TimeZone::system());
        return format!("Resets {}", local.strftime("%A %H:%M"));
    }
    format!("Resets in {}", span_text(at - now_ms))
}

/// How long a span of milliseconds reads, in its largest whole unit: "45 min", "2 h", "1 h 30 min", "3 days".
pub fn span_text(ms: i64) -> String {
    let minutes = ms.max(0) / 60_000;
    if minutes < 60 {
        return format!("{minutes} min");
    }
    let hours = minutes / 60;
    if hours < 24 {
        let rest = minutes % 60;
        return if rest == 0 {
            format!("{hours} h")
        } else {
            format!("{hours} h {rest} min")
        };
    }
    match hours / 24 {
        1 => "1 day".to_owned(),
        days => format!("{days} days"),
    }
}

/// How long ago a time was, such as "just now", "3 min ago" or "2 days ago".
pub fn ago_text(ms: i64) -> String {
    let minutes = ms.max(0) / 60_000;
    if minutes < 1 {
        "just now".to_owned()
    } else if minutes < 60 {
        format!("{minutes} min ago")
    } else if minutes < 24 * 60 {
        format!("{} h ago", minutes / 60)
    } else {
        match minutes / (24 * 60) {
            1 => "1 day ago".to_owned(),
            days => format!("{days} days ago"),
        }
    }
}

/// The current time as the epoch milliseconds the usage readings carry.
pub fn now_ms() -> i64 {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
}

/// The order of a reading's windows in the popover and the ring: the 5-hour session, then the weekly, then the rest (A102).
fn window_rank(kind: WindowKind) -> u8 {
    match kind {
        WindowKind::Session => 0,
        WindowKind::Weekly => 1,
        WindowKind::Unknown => 2,
    }
}

/// The percent a ring draws: the 5-hour window's when the vendor recorded it, else the weekly one's. A missing percent is
/// unknown, never zero. Named windows are not skipped yet: the protocol has no name field until part 2b.
fn percent_of(account: &AccountUsage) -> Option<u8> {
    let used = |kind: WindowKind| {
        account
            .windows
            .iter()
            .find(|window| window.window == kind)
            .and_then(|window| window.used_percent)
    };
    let percent = used(WindowKind::Session).or_else(|| used(WindowKind::Weekly))?;
    percent.is_finite().then(|| percent.max(0.0).round() as u8)
}

/// One account's ring, with its windows and times, in the order the service lists the accounts.
fn ring(account: &AccountUsage, index: usize, now_ms: i64) -> UsageModel {
    let drawn = account
        .windows
        .iter()
        .find(|window| window.window == WindowKind::Session)
        .or_else(|| {
            account
                .windows
                .iter()
                .find(|window| window.window == WindowKind::Weekly)
        });
    let resets_in = drawn
        .and_then(|window| window.resets_at_ms)
        .filter(|at| *at > now_ms)
        .map(|at| span_text(at - now_ms))
        .unwrap_or_default();
    let mut ring = UsageModel::new(
        agent_of_kind(&account.kind),
        slot_for(index),
        status_of(account),
        resets_in,
    );
    ring.label = account.label.clone();
    ring.account = Some(UsageAccount {
        kind: account.kind.clone(),
        account: account.account.clone(),
    });
    let mut windows: Vec<&UsageWindow> = account.windows.iter().collect();
    windows.sort_by_key(|window| window_rank(window.window));
    ring.windows = windows
        .into_iter()
        .map(|window| window_line(window, now_ms))
        .collect();
    ring.read_text = account
        .fetched_at_ms
        .map(|at| ago_text(now_ms - at))
        .unwrap_or_default();
    ring.error = account
        .error
        .clone()
        .filter(|_| account.state == UsageState::Error);
    ring
}

/// A ring that is not an account: the state of usage on this computer.
fn placeholder(status: UsageStatus) -> UsageModel {
    UsageModel::new(Agent::Unknown, 1, status, String::new())
}

impl UsageModel {
    /// What a refresh of this ring names: its account, or only its kind for a ring that is not one. `None` for a
    /// placeholder, which names neither, so a refresh never reads every account (A104).
    pub fn refresh_params(&self) -> Option<UsageParams> {
        match (&self.account, kind_of_agent(self.agent)) {
            (Some(account), _) => Some(UsageParams {
                kind: Some(account.kind.clone()),
                account: Some(account.account.clone()),
            }),
            (None, Some(kind)) => Some(UsageParams {
                kind: Some(kind.to_owned()),
                account: None,
            }),
            (None, None) => None,
        }
    }
}

/// The kind id the service names for an agent, or `None` for an agent the desktop has no kind for.
fn kind_of_agent(agent: Agent) -> Option<&'static str> {
    match agent {
        Agent::Claude => Some("claude"),
        Agent::Codex => Some("codex"),
        Agent::Antigravity => Some("antigravity"),
        Agent::GentleShell => Some("gentle-shell"),
        Agent::Gemini => Some("gemini"),
        Agent::OpenCode => Some("opencode"),
        Agent::Cursor => Some("cursor"),
        Agent::Unknown => None,
    }
}

/// The colour slot of the `index`th ring, cycling through the six the core assigns.
fn slot_for(index: usize) -> u8 {
    u8::try_from(index % USAGE_SLOTS + 1).unwrap_or(1)
}

/// A token count, in millions, thousands or whole tokens.
fn tokens_text(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1} M tokens", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{} k tokens", tokens / 1_000)
    } else {
        format!("{tokens} tokens")
    }
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::usage::{
        AccountUsage, UsageList, UsageState, UsageWindow, WindowKind,
    };

    use super::*;

    const NOW: i64 = 10_000_000;
    const HOUR: i64 = 3_600_000;

    fn account(kind: &str, id: &str, state: UsageState) -> AccountUsage {
        AccountUsage {
            state,
            ..AccountUsage::pending(kind, id, "work")
        }
    }

    fn session(percent: Option<f64>, tokens: Option<u64>) -> UsageWindow {
        UsageWindow {
            window_minutes: Some(300),
            used_percent: percent,
            tokens,
            resets_at_ms: Some(NOW + 2 * HOUR),
            ..UsageWindow::new(WindowKind::Session)
        }
    }

    #[test]
    fn a_missing_percent_is_unknown_and_a_reported_zero_is_zero() {
        let mut claude = account("claude", "a-1", UsageState::Ok);
        claude.windows = vec![session(None, Some(120_000))];
        assert_eq!(status_of(&claude), UsageStatus::NotReported);
        let mut codex = account("codex", "a-2", UsageState::Ok);
        codex.windows = vec![session(Some(0.0), None)];
        assert_eq!(status_of(&codex), UsageStatus::Percent(0));
    }

    #[test]
    fn the_five_hour_window_draws_the_ring_and_the_weekly_one_is_the_fallback() {
        let mut codex = account("codex", "a-2", UsageState::Ok);
        codex.windows = vec![
            UsageWindow {
                used_percent: Some(35.0),
                ..UsageWindow::new(WindowKind::Weekly)
            },
            session(Some(62.4), None),
        ];
        assert_eq!(status_of(&codex), UsageStatus::Percent(62));
        codex.windows.remove(1);
        assert_eq!(status_of(&codex), UsageStatus::Percent(35));
        codex.windows.clear();
        assert_eq!(status_of(&codex), UsageStatus::NotReported);
    }

    #[test]
    fn an_error_holds_no_stale_percent_and_an_unknown_state_is_unavailable() {
        let mut codex = account("codex", "a-2", UsageState::Error);
        codex.error = Some("the log folder is locked".into());
        codex.windows = vec![session(Some(90.0), None)];
        assert_eq!(status_of(&codex), UsageStatus::Failed);
        let unknown = account("codex", "a-3", UsageState::Unknown);
        assert_eq!(status_of(&unknown), UsageStatus::Unavailable);
    }

    #[test]
    fn off_and_an_empty_host_show_no_ring_and_an_older_service_says_it_needs_a_newer_build() {
        assert!(rings(true, true, Some(&UsageList::off()), NOW).is_empty());
        assert!(rings(true, true, Some(&UsageList::on(Vec::new())), NOW).is_empty());
        let older = rings(true, false, None, NOW);
        assert_eq!(older.len(), 1);
        assert_eq!(older[0].status, UsageStatus::NeedsNewerService);
    }

    #[test]
    fn nothing_shows_before_the_store_is_loaded_and_a_pending_read_is_loading() {
        assert!(rings(false, true, None, NOW).is_empty());
        let unread = rings(true, true, None, NOW);
        assert_eq!(unread[0].status, UsageStatus::Loading);
        let pending = UsageList::on(vec![account("claude", "a-1", UsageState::Pending)]);
        assert_eq!(
            rings(true, true, Some(&pending), NOW)[0].status,
            UsageStatus::Loading
        );
    }

    #[test]
    fn each_account_gets_a_ring_in_order_with_its_windows_and_times() {
        let mut claude = account("claude", "a-1", UsageState::Ok);
        claude.label = "work".into();
        claude.fetched_at_ms = Some(NOW - 180_000);
        claude.windows = vec![
            session(None, Some(1_200_000)),
            UsageWindow {
                tokens: Some(9_000_000),
                resets_at_ms: Some(NOW + 3 * 24 * HOUR),
                ..UsageWindow::new(WindowKind::Weekly)
            },
        ];
        let codex = account("codex", "a-2", UsageState::NoData);
        let lines = rings(true, true, Some(&UsageList::on(vec![claude, codex])), NOW);
        assert_eq!(lines.len(), 2);
        assert_eq!((lines[0].agent, lines[0].slot), (Agent::Claude, 1));
        assert_eq!(lines[0].label, "work");
        assert_eq!(
            lines[0].account,
            Some(UsageAccount {
                kind: "claude".into(),
                account: "a-1".into()
            })
        );
        assert_eq!(lines[0].status, UsageStatus::NotReported);
        assert_eq!(lines[0].read_text, "3 min ago");
        assert_eq!(lines[0].windows[0].title, "5-hour window");
        assert_eq!(lines[0].windows[0].value, "1.2 M tokens");
        assert_eq!(lines[0].windows[0].resets, "Resets in 2 h");
        assert_eq!(lines[0].windows[1].title, "Weekly window");
        assert_eq!(lines[0].windows[1].value, "9.0 M tokens");
        assert!(lines[0].windows[1].resets.starts_with("Resets "));
        assert_eq!((lines[1].agent, lines[1].slot), (Agent::Codex, 2));
        assert_eq!(lines[1].status, UsageStatus::NotReported);
    }

    #[test]
    fn a_window_names_its_percent_and_its_limit_and_an_unreported_one_says_so() {
        let percent = window_line(&session(Some(62.4), None), NOW);
        assert_eq!(percent.value, "62 % used");
        let limited = window_line(
            &UsageWindow {
                limited: true,
                ..session(Some(100.0), None)
            },
            NOW,
        );
        assert!(limited.limited);
        assert_eq!(window_line(&session(None, None), NOW).value, "Not reported");
    }

    #[test]
    fn a_reading_above_100_percent_keeps_its_figure_and_is_over_the_limit() {
        let mut claude = account("claude", "a-1", UsageState::Ok);
        claude.windows = vec![session(Some(104.0), None)];
        assert_eq!(status_of(&claude), UsageStatus::Percent(104));
        let line = window_line(&session(Some(104.0), None), NOW);
        assert_eq!(line.percent, Some(104.0));
        assert_eq!(line.value, "104 % used");
    }

    #[test]
    fn spans_and_ages_read_in_the_largest_whole_unit() {
        assert_eq!(span_text(45 * 60_000), "45 min");
        assert_eq!(span_text(2 * HOUR), "2 h");
        assert_eq!(span_text(90 * 60_000), "1 h 30 min");
        assert_eq!(span_text(24 * HOUR), "1 day");
        assert_eq!(span_text(3 * 24 * HOUR), "3 days");
        assert_eq!(ago_text(20_000), "just now");
        assert_eq!(ago_text(3 * 60_000), "3 min ago");
        assert_eq!(ago_text(5 * HOUR), "5 h ago");
    }

    #[test]
    fn a_refresh_names_the_account_or_the_kind_and_a_placeholder_names_nothing() {
        let claude = ring(&account("claude", "a-1", UsageState::Ok), 0, NOW);
        assert_eq!(
            claude.refresh_params(),
            Some(UsageParams {
                kind: Some("claude".into()),
                account: Some("a-1".into()),
            })
        );
        let kind_only = UsageModel::new(Agent::Codex, 1, UsageStatus::Unavailable, String::new());
        assert_eq!(
            kind_only.refresh_params(),
            Some(UsageParams {
                kind: Some("codex".into()),
                account: None,
            })
        );
        assert_eq!(placeholder(UsageStatus::Unavailable).refresh_params(), None);
    }
}
