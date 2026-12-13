//! This computer's agent accounts' usage, as the rail rings and the usage popover show it (ACC-09, ACC-10, ACC-15): a
//! ring per account with a reading, the 5-hour and weekly windows, and the newer-MassOrca state for a service that
//! cannot report usage. Free of GPUI.

use massorca_protocol::methods::usage::{
    AccountUsage, Collection, ExtraUsage, HOST_ACCOUNT, UsageList, UsageParams, UsageState,
    UsageWindow, WindowKind,
};

use super::agent_sessions::agent_of_kind;
use super::shell::{Agent, UsageAccount, UsageExtra, UsageModel, UsageStatus, UsageWindowLine};

/// The usage colour slots the rings cycle through, as the core assigns them (decision 0154).
const USAGE_SLOTS: usize = 6;

/// The rail's usage rings: one per agent account, with no setting to turn on. Nothing shows before the store is loaded, or
/// for an older host whose usage is off or a host that has no account; a placeholder ring shows while the service's answer is not known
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
            .map(|(index, account)| ring(&listed_account(account), index, now_ms))
            .filter(|ring| !draws_no_ring(ring))
            .collect(),
    }
}

/// Merges the readings a `usage.refresh` answered into the list held. The answer names only the rows its params selected, so
/// each row replaces the held row of the same kind and account, or is added at the end, and every other row keeps its place
/// (A104): a refresh of one account never removes another account's ring. With no list held, the answer is not a list of
/// this computer, so nothing is kept until the next full list arrives.
pub fn merge_refreshed(held: Option<UsageList>, answer: UsageList) -> Option<UsageList> {
    let mut held = held?;
    for row in answer.accounts {
        let position = held
            .accounts
            .iter()
            .position(|account| account.kind == row.kind && account.account == row.account);
        match position {
            Some(index) => held.accounts[index] = row,
            None => held.accounts.push(row),
        }
    }
    Some(held)
}

/// The ring's reading for an account: the percentage left of the window that draws the ring, token counts only, or not
/// reported (A102, A106). A missing percent is unknown and never zero; an error keeps the last value only while the service
/// keeps the windows (A103).
pub fn status_of(account: &AccountUsage) -> UsageStatus {
    match account.state {
        UsageState::Pending => UsageStatus::Loading,
        UsageState::Ok => reading_status(account),
        UsageState::NoData => UsageStatus::NotReported,
        UsageState::Error => UsageStatus::Failed {
            last: ring_window(account).and_then(window_left),
        },
        // A signed-out account is never read, so it shows as signed out, not as unavailable.
        UsageState::SignedOut => UsageStatus::SignedOut,
        UsageState::Refreshing => UsageStatus::Refreshing {
            last: ring_window(account).and_then(window_left),
        },
        // The agent is too old to report usage until it is updated: its row says so, and is not an error (A118).
        UsageState::UpdateRequired => UsageStatus::UpdateRequired,
        // The gateway refused the API key, so usage cannot be read: its own state, never an error (A116).
        UsageState::KeyRefused => UsageStatus::KeyRefused,
        // An unknown state is never an error: it reads as the neutral unavailable state (A103).
        UsageState::Unknown => UsageStatus::Unavailable,
    }
}

/// A reading with windows: the ring's percentage left; else, when the account's own limit is not reported, the track only
/// (A106); else not reported, when the service returned no window at all.
fn reading_status(account: &AccountUsage) -> UsageStatus {
    if let Some(left) = ring_window(account).and_then(window_left) {
        UsageStatus::Percent(left)
    } else if account.windows.is_empty() {
        UsageStatus::NotReported
    } else {
        UsageStatus::TokensOnly
    }
}

/// One window's line in the popover: its name, what it holds at its trailing edge, its percentage left and when it resets.
pub fn window_line(window: &UsageWindow, now_ms: i64) -> UsageWindowLine {
    let left = window_left(window);
    let value = match (left, window.tokens) {
        (Some(0), _) => "Limit reached".to_owned(),
        (Some(left), _) => format!("{left}% left"),
        (None, Some(tokens)) => tokens_text(tokens),
        (None, None) => super::shell::WINDOW_NOT_REPORTED.to_owned(),
    };
    let resets = match window.resets_at_ms {
        Some(at) if at > now_ms => resets_text(window.window, at, now_ms),
        _ => String::new(),
    };
    UsageWindowLine {
        title: window_title(window),
        value,
        resets,
        left,
        reached: left == Some(0),
    }
}

/// A window's name: its kind and length for the account's own window, or the model's or pool's name for a named one.
fn window_title(window: &UsageWindow) -> String {
    let name = window.name.as_deref().filter(|name| !name.is_empty());
    match (window.window, name) {
        (WindowKind::Weekly, Some(name)) => format!("Weekly, {name}"),
        (WindowKind::Monthly, Some(name)) => format!("Monthly, {name}"),
        (_, Some(name)) => name.to_owned(),
        (WindowKind::Session, None) if window.window_minutes == Some(300) => {
            "5-hour window".to_owned()
        }
        (WindowKind::Session, None) => "Session window".to_owned(),
        (WindowKind::Weekly, None) => "Weekly window".to_owned(),
        (WindowKind::Monthly, None) => "Monthly window".to_owned(),
        (WindowKind::Unknown, None) => "Limit window".to_owned(),
    }
}

/// What is left of a window: nothing when the vendor marks it limited, else what its used percentage leaves, or `None`
/// when it reports no percentage (A106).
fn window_left(window: &UsageWindow) -> Option<u8> {
    if window.limited {
        return Some(0);
    }
    window
        .used_percent
        .filter(|used| used.is_finite())
        .map(left_of)
}

/// What is left of a percentage used: 100 minus the use, rounded down, and never below 0 (A106).
fn left_of(used: f64) -> u8 {
    (100.0 - used.clamp(0.0, 100.0)).floor() as u8
}

/// When a window resets: "Resets in 2 h 10 min", "Resets Monday 09:00" when it is more than a day away, or "Resets Dec 1"
/// for a monthly window more than six days away (A116).
fn resets_text(kind: WindowKind, at: i64, now_ms: i64) -> String {
    const DAY_MS: i64 = 24 * 60 * 60 * 1000;
    if at - now_ms > DAY_MS
        && let Ok(when) = jiff::Timestamp::from_millisecond(at)
    {
        let local = when.to_zoned_datetime(jiff::tz::TimeZone::system());
        if kind == WindowKind::Monthly && at - now_ms > 6 * DAY_MS {
            return format!("Resets {} {}", local.strftime("%b"), local.day());
        }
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
    if ms.max(0) / 60_000 < 1 {
        "just now".to_owned()
    } else {
        format!("{} ago", age_text(ms))
    }
}

/// How long a time was, without "ago", such as "12 min", "3 h" or "2 days"; under a minute, "just now".
pub fn age_text(ms: i64) -> String {
    let minutes = ms.max(0) / 60_000;
    if minutes < 1 {
        "just now".to_owned()
    } else if minutes < 60 {
        format!("{minutes} min")
    } else if minutes < 24 * 60 {
        format!("{} h", minutes / 60)
    } else {
        match minutes / (24 * 60) {
            1 => "1 day".to_owned(),
            days => format!("{days} days"),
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

/// The order of an account's windows in the popover (A102): the 5-hour session, the weekly, a model's weekly, the monthly,
/// then the named buckets and the rest, each group in the order the service gives.
fn window_order(window: &UsageWindow) -> u8 {
    match (window.window, window.name.is_some()) {
        (WindowKind::Session, false) => 0,
        (WindowKind::Weekly, false) => 1,
        (WindowKind::Weekly, true) => 2,
        (WindowKind::Monthly, false) => 3,
        _ => 4,
    }
}

/// The windows a ring reads, all from one group: the account's own windows with a reading, else its first-listed named
/// group with a reading, since a named window never sets the ring while an own window reads (A102, A116).
fn ring_windows(account: &AccountUsage) -> Vec<&UsageWindow> {
    let own: Vec<&UsageWindow> = own_windows(account)
        .filter(|window| window_left(window).is_some())
        .collect();
    if !own.is_empty() {
        return own;
    }
    let Some(group) = account.windows.iter().find_map(|window| {
        window
            .name
            .as_deref()
            .filter(|_| window_left(window).is_some())
    }) else {
        return Vec::new();
    };
    account
        .windows
        .iter()
        .filter(|window| window.name.as_deref() == Some(group) && window_left(window).is_some())
        .collect()
}

/// The window the outer arc reads: the group's longest window with a reading, weekly else monthly, else its 5-hour window.
fn ring_window(account: &AccountUsage) -> Option<&UsageWindow> {
    let windows = ring_windows(account);
    [WindowKind::Weekly, WindowKind::Monthly]
        .into_iter()
        .find_map(|kind| windows.iter().copied().find(|window| window.window == kind))
        .or_else(|| {
            windows
                .iter()
                .copied()
                .find(|window| window.window == WindowKind::Session)
        })
}

/// The window the inner arc reads: the group's 5-hour window, beside a longer outer window; none when the outer is the
/// 5-hour window itself (A116).
fn inner_window(account: &AccountUsage) -> Option<&UsageWindow> {
    let outer = ring_window(account)?;
    if outer.window == WindowKind::Session {
        return None;
    }
    ring_windows(account)
        .into_iter()
        .find(|window| window.window == WindowKind::Session)
}

/// The account's own windows: a named window (a model's or a pool's) never sets the ring.
fn own_windows(account: &AccountUsage) -> impl Iterator<Item = &UsageWindow> {
    account
        .windows
        .iter()
        .filter(|window| window.name.is_none())
}

/// One account's ring, with its windows and times, in the order the service lists the accounts.
fn ring(account: &AccountUsage, index: usize, now_ms: i64) -> UsageModel {
    let resets_in = ring_window(account)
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
    windows.sort_by_key(|&window| window_order(window));
    ring.windows = windows
        .into_iter()
        .map(|window| window_line(window, now_ms))
        .collect();
    ring.plan = account
        .plan
        .as_deref()
        .filter(|plan| !plan.is_empty())
        .map(plan_text);
    ring.reset_credits = account.reset_credits_available;
    ring.extra = account.extra_usage.as_ref().and_then(extra_of);
    ring.ring_tokens = ring_token_counts(account);
    ring.ring_inner = inner_window(account).and_then(window_left);
    if let Some(window) = ring_window(account).filter(|window| window.name.is_some()) {
        ring.ring_model = window.name.clone();
        ring.ring_reset = window
            .resets_at_ms
            .filter(|at| *at > now_ms)
            .map(|at| ring_reset_phrase(window.window, at, now_ms));
    }
    ring.read_text = read_at(account)
        .map(|at| ago_text(now_ms - at))
        .unwrap_or_default();
    ring.error = account
        .error
        .clone()
        .filter(|_| account.state == UsageState::Error);
    ring
}

/// The account as the rail lists it: a Gentle Shell model with no allowance is neither listed nor counted (A116).
fn listed_account(account: &AccountUsage) -> AccountUsage {
    let mut listed = account.clone();
    if matches!(agent_of_kind(&account.kind), Agent::GentleShell) {
        listed
            .windows
            .retain(|window| window.used_percent.is_some());
    }
    listed
}

/// Gentle Shell draws no ring when it has nothing to read: no key, or no model with an allowance (A116).
fn draws_no_ring(ring: &UsageModel) -> bool {
    matches!(ring.agent, Agent::GentleShell) && ring.status == UsageStatus::NotReported
}

/// When a Gentle Shell ring's window resets, as its name says it: "resets December 1" when a monthly window is more than
/// six days away, else "resets in 3 days" (A116).
fn ring_reset_phrase(kind: WindowKind, at: i64, now_ms: i64) -> String {
    const DAY_MS: i64 = 24 * 60 * 60 * 1000;
    if kind == WindowKind::Monthly
        && at - now_ms > 6 * DAY_MS
        && let Ok(when) = jiff::Timestamp::from_millisecond(at)
    {
        let local = when.to_zoned_datetime(jiff::tz::TimeZone::system());
        return format!("resets {} {}", local.strftime("%B"), local.day());
    }
    format!("resets in {}", span_text(at - now_ms))
}

/// When the shown values were read (A103): the windows' own read time, or a fresh reading's fetch time. A kept error never
/// shows its last attempt.
fn read_at(account: &AccountUsage) -> Option<i64> {
    account.windows_read_at_ms.or(match account.state {
        UsageState::Ok
        | UsageState::NoData
        | UsageState::UpdateRequired
        | UsageState::KeyRefused => account.fetched_at_ms,
        _ => None,
    })
}

/// The windows that count tokens, each with its count.
fn counted_windows(account: &AccountUsage) -> impl Iterator<Item = (&UsageWindow, u64)> {
    account
        .windows
        .iter()
        .filter_map(|window| window.tokens.map(|tokens| (window, tokens)))
}

/// The counts a tokens-only ring names, such as "297k tokens this week": the weekly window's when it counts tokens, else
/// the first window's, with its period (A106).
fn ring_token_counts(account: &AccountUsage) -> Option<String> {
    let (window, tokens) = counted_windows(account)
        .find(|(window, _)| window.window == WindowKind::Weekly)
        .or_else(|| counted_windows(account).next())?;
    let period = match window.window {
        WindowKind::Session => " this session",
        WindowKind::Weekly => " this week",
        WindowKind::Monthly => " this month",
        WindowKind::Unknown => "",
    };
    Some(format!("{}{period}", tokens_text(tokens)))
}

/// A ring that is not an account: the state of usage on this computer.
fn placeholder(status: UsageStatus) -> UsageModel {
    UsageModel::new(Agent::Unknown, 1, status, String::new())
}

impl UsageModel {
    /// Whether this ring is a host-level row: the reserved account id `host`, which any kind may use, and which no MassOrca
    /// account owns (A116, A118, A120).
    pub fn is_host_row(&self) -> bool {
        self.account
            .as_ref()
            .is_some_and(|account| account.account == HOST_ACCOUNT)
    }

    /// What a refresh of this ring names: its account. `None` for a ring that is not one, such as a placeholder, so a
    /// refresh never reads every account of a kind (A104).
    pub fn refresh_params(&self) -> Option<UsageParams> {
        self.account.as_ref().map(|account| UsageParams {
            kind: Some(account.kind.clone()),
            account: Some(account.account.clone()),
        })
    }
}

/// The colour slot of the `index`th ring, cycling through the six the core assigns.
fn slot_for(index: usize) -> u8 {
    u8::try_from(index % USAGE_SLOTS + 1).unwrap_or(1)
}

/// A token count in millions or thousands, or whole tokens: "1.2M tokens", "297k tokens", "500 tokens".
fn tokens_text(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M tokens", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{}k tokens", tokens / 1_000)
    } else {
        format!("{tokens} tokens")
    }
}

/// A plan name with its first letter capital, as the popover writes it: "plus" reads "Plus".
fn plan_text(plan: &str) -> String {
    let mut chars = plan.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The extra usage as the popover writes it: spend of a limit, spend alone, a limit alone, or a prepaid balance (A102).
fn extra_of(extra: &ExtraUsage) -> Option<UsageExtra> {
    let money = |minor: i64| money_text(minor, extra.exponent, &extra.currency);
    match (extra.spent_minor, extra.limit_minor, extra.balance_minor) {
        (Some(spent), Some(limit), _) => Some(UsageExtra {
            amount: format!("{} of {}", money(spent), money(limit)),
            fraction: (limit > 0).then(|| (spent as f64 / limit as f64).clamp(0.0, 1.0) as f32),
        }),
        (Some(spent), None, _) => Some(UsageExtra {
            amount: format!("{} spent", money(spent)),
            fraction: None,
        }),
        (None, Some(limit), _) => Some(UsageExtra {
            amount: format!("{} limit", money(limit)),
            fraction: None,
        }),
        (None, None, Some(balance)) => Some(UsageExtra {
            amount: format!("{} balance", money(balance)),
            fraction: None,
        }),
        (None, None, None) => None,
    }
}

/// An amount in minor units of a currency, as the popover writes it: "$12.40", "$50" for a whole amount, "12.50 EUR", or
/// "1,200 credits" for a currency with no decimals.
fn money_text(minor: i64, exponent: u8, currency: &str) -> String {
    let sign = if minor < 0 { "-" } else { "" };
    let digits = minor.unsigned_abs();
    if exponent == 0 {
        return format!("{sign}{} {currency}", group_digits(digits));
    }
    let scale = 10_u64.saturating_pow(u32::from(exponent));
    let whole = group_digits(digits / scale);
    let amount = match digits % scale {
        0 => whole,
        fraction => format!("{whole}.{fraction:0>width$}", width = usize::from(exponent)),
    };
    if currency == "USD" {
        format!("{sign}${amount}")
    } else {
        format!("{sign}{amount} {currency}")
    }
}

/// A whole number with a comma every three digits: "1,200".
fn group_digits(value: u64) -> String {
    let digits = value.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::usage::{
        AccountUsage, ExtraUsage, UsageList, UsageState, UsageWindow, WindowKind,
    };

    use super::*;

    const NOW: i64 = 10_000_000;
    const HOUR: i64 = 3_600_000;
    const DAY_MS: i64 = 24 * HOUR;

    fn account(kind: &str, id: &str, state: UsageState) -> AccountUsage {
        AccountUsage {
            state,
            ..AccountUsage::pending(kind, id, "work")
        }
    }

    fn weekly(percent: Option<f64>) -> UsageWindow {
        UsageWindow {
            used_percent: percent,
            ..UsageWindow::new(WindowKind::Weekly)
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
    fn the_ring_shows_what_is_left_rounded_down_and_never_below_zero() {
        let mut codex = account("codex", "a-2", UsageState::Ok);
        codex.windows = vec![session(Some(61.6), None)];
        assert_eq!(status_of(&codex), UsageStatus::Percent(38));
        codex.windows = vec![session(Some(0.0), None)];
        assert_eq!(status_of(&codex), UsageStatus::Percent(100));
        codex.windows = vec![session(Some(104.0), None)];
        assert_eq!(status_of(&codex), UsageStatus::Percent(0));
        codex.windows = vec![UsageWindow {
            limited: true,
            ..session(None, None)
        }];
        assert_eq!(status_of(&codex), UsageStatus::Percent(0));
    }

    #[test]
    fn a_window_with_no_own_limit_is_track_only_and_no_window_at_all_is_not_reported() {
        let mut claude = account("claude", "a-1", UsageState::Ok);
        claude.windows = vec![session(None, Some(120_000))];
        assert_eq!(status_of(&claude), UsageStatus::TokensOnly);
        claude.windows = vec![session(None, None)];
        assert_eq!(status_of(&claude), UsageStatus::TokensOnly);
        claude.windows = vec![session(Some(0.0), Some(5))];
        assert_eq!(status_of(&claude), UsageStatus::Percent(100));
        claude.windows.clear();
        assert_eq!(status_of(&claude), UsageStatus::NotReported);
    }

    #[test]
    fn the_longest_window_draws_the_outer_ring_and_the_five_hour_one_the_inner() {
        let mut codex = account("codex", "a-2", UsageState::Ok);
        codex.windows = vec![weekly(Some(35.0)), session(Some(62.4), None)];
        let both = ring(&codex, 0, NOW);
        assert_eq!(
            (both.status, both.ring_inner),
            (UsageStatus::Percent(65), Some(37))
        );
        codex.windows.remove(0);
        let session_only = ring(&codex, 0, NOW);
        assert_eq!(
            (session_only.status, session_only.ring_inner),
            (UsageStatus::Percent(37), None)
        );
        codex.windows = vec![weekly(Some(35.0))];
        let weekly_only = ring(&codex, 0, NOW);
        assert_eq!(
            (weekly_only.status, weekly_only.ring_inner),
            (UsageStatus::Percent(65), None)
        );
        codex.windows.clear();
        assert_eq!(status_of(&codex), UsageStatus::NotReported);
    }

    #[test]
    fn an_error_keeps_the_last_value_only_while_the_service_keeps_the_windows() {
        let mut codex = account("codex", "a-2", UsageState::Error);
        codex.error = Some("the log folder is locked".into());
        codex.windows = vec![session(Some(90.0), None)];
        assert_eq!(status_of(&codex), UsageStatus::Failed { last: Some(10) });
        codex.windows.clear();
        assert_eq!(status_of(&codex), UsageStatus::Failed { last: None });
        let unknown = account("codex", "a-3", UsageState::Unknown);
        assert_eq!(status_of(&unknown), UsageStatus::Unavailable);
        let signed_out = account("claude", "a-4", UsageState::SignedOut);
        assert_eq!(status_of(&signed_out), UsageStatus::SignedOut);
    }

    #[test]
    fn gateway_ring_names_its_headline_model_and_when_it_resets() {
        let mut gentle = account("gentle-shell", HOST_ACCOUNT, UsageState::Ok);
        gentle.windows = vec![UsageWindow {
            resets_at_ms: Some(NOW + 9 * DAY_MS),
            ..gateway_monthly("GLM-4.6", 82.0)
        }];
        let ring = &rings(true, true, Some(&UsageList::on(vec![gentle])), NOW)[0];
        let when = jiff::Timestamp::from_millisecond(NOW + 9 * DAY_MS).expect("a valid time");
        let local = when.to_zoned_datetime(jiff::tz::TimeZone::system());
        assert_eq!(ring.ring_model.as_deref(), Some("GLM-4.6"));
        assert_eq!(
            ring.ring_reset,
            Some(format!("resets {} {}", local.strftime("%B"), local.day()))
        );
    }

    #[test]
    fn gateway_ring_reset_within_six_days_reads_in_days() {
        let mut gentle = account("gentle-shell", HOST_ACCOUNT, UsageState::Ok);
        gentle.windows = vec![UsageWindow {
            resets_at_ms: Some(NOW + 3 * DAY_MS),
            ..gateway_monthly("GLM-4.6", 82.0)
        }];
        let ring = &rings(true, true, Some(&UsageList::on(vec![gentle])), NOW)[0];
        assert_eq!(ring.ring_reset.as_deref(), Some("resets in 3 days"));
    }

    #[test]
    fn gateway_model_with_no_allowance_is_neither_listed_nor_counted() {
        let mut gentle = account("gentle-shell", HOST_ACCOUNT, UsageState::Ok);
        gentle.windows = vec![
            gateway_monthly("GLM-4.6", 82.0),
            UsageWindow {
                name: Some("Idle".into()),
                ..UsageWindow::new(WindowKind::Monthly)
            },
        ];
        let ring = &rings(true, true, Some(&UsageList::on(vec![gentle])), NOW)[0];
        let titles: Vec<String> = ring.windows.iter().map(|line| line.title.clone()).collect();
        assert_eq!(titles, ["Monthly, GLM-4.6"]);
    }

    #[test]
    fn gateway_without_a_key_or_a_metered_model_draws_no_ring() {
        let no_key = account("gentle-shell", HOST_ACCOUNT, UsageState::NoData);
        assert!(rings(true, true, Some(&UsageList::on(vec![no_key])), NOW).is_empty());
        let mut idle = account("gentle-shell", HOST_ACCOUNT, UsageState::Ok);
        idle.windows = vec![UsageWindow {
            name: Some("Idle".into()),
            ..UsageWindow::new(WindowKind::Monthly)
        }];
        assert!(rings(true, true, Some(&UsageList::on(vec![idle])), NOW).is_empty());
        let claude = account("claude", "a-1", UsageState::NoData);
        let claude_rings = rings(true, true, Some(&UsageList::on(vec![claude])), NOW);
        assert_eq!(claude_rings[0].status, UsageStatus::NotReported);
    }

    fn gateway_monthly(name: &str, used: f64) -> UsageWindow {
        UsageWindow {
            name: Some(name.into()),
            used_percent: Some(used),
            ..UsageWindow::new(WindowKind::Monthly)
        }
    }

    #[test]
    fn gateway_refused_key_is_its_own_state_and_not_an_error() {
        let mut gentle = account("gentle-shell", HOST_ACCOUNT, UsageState::KeyRefused);
        gentle.fetched_at_ms = Some(NOW - 60_000);
        let ring = &rings(true, true, Some(&UsageList::on(vec![gentle])), NOW)[0];
        assert_eq!(ring.status, UsageStatus::KeyRefused);
        assert_eq!(ring.error, None, "a refused key is not a read error");
        assert_eq!(
            ring.read_text, "1 min ago",
            "a refused key is a successful check"
        );
    }

    #[test]
    fn gateway_ring_shows_the_headline_model_window() {
        let mut gentle = account("gentle-shell", HOST_ACCOUNT, UsageState::Ok);
        gentle.windows = vec![
            gateway_monthly("GLM-4.6", 82.0),
            gateway_monthly("GPT-5", 40.0),
        ];
        let ring = &rings(true, true, Some(&UsageList::on(vec![gentle])), NOW)[0];
        assert_eq!(
            ring.status,
            UsageStatus::Percent(18),
            "the arc follows the headline model"
        );
    }

    #[test]
    fn gateway_monthly_window_is_titled_by_its_model() {
        let line = window_line(&gateway_monthly("GLM-4.6", 82.0), NOW);
        assert_eq!(line.title, "Monthly, GLM-4.6");
    }

    #[test]
    fn gateway_limited_monthly_window_reads_as_limit_reached() {
        let window = UsageWindow {
            limited: true,
            ..gateway_monthly("GPT-5", 120.0)
        };
        let line = window_line(&window, NOW);
        assert_eq!(line.value, "Limit reached");
        assert!(line.reached);
        assert_eq!(line.left, Some(0));
    }

    #[test]
    fn gateway_monthly_reset_more_than_six_days_away_reads_as_a_date() {
        let at = NOW + 9 * DAY_MS;
        let window = UsageWindow {
            resets_at_ms: Some(at),
            ..gateway_monthly("GLM-4.6", 82.0)
        };
        let when = jiff::Timestamp::from_millisecond(at).expect("a valid time");
        let local = when.to_zoned_datetime(jiff::tz::TimeZone::system());
        assert_eq!(
            window_line(&window, NOW).resets,
            format!("Resets {} {}", local.strftime("%b"), local.day())
        );
    }

    #[test]
    fn gateway_keeps_its_models_most_used_first() {
        let mut gentle = account("gentle-shell", HOST_ACCOUNT, UsageState::Ok);
        gentle.windows = vec![
            gateway_monthly("GPT-5", 120.0),
            gateway_monthly("GLM-4.6", 82.0),
            gateway_monthly("Mistral", 40.0),
        ];
        let titles: Vec<String> = ring(&gentle, 0, NOW)
            .windows
            .into_iter()
            .map(|line| line.title)
            .collect();
        assert_eq!(
            titles,
            ["Monthly, GPT-5", "Monthly, GLM-4.6", "Monthly, Mistral"]
        );
    }

    #[test]
    fn a_refreshing_sign_in_keeps_its_last_value_only_while_the_service_keeps_the_windows() {
        let mut claude = account("claude", "a-1", UsageState::Refreshing);
        claude.windows = vec![session(Some(62.0), None)];
        claude.windows_read_at_ms = Some(NOW - HOUR);
        let kept = &rings(true, true, Some(&UsageList::on(vec![claude.clone()])), NOW)[0];
        assert_eq!(kept.status, UsageStatus::Refreshing { last: Some(38) });
        assert_eq!(
            kept.read_text, "1 h ago",
            "the footer shows the age of the last good read"
        );
        claude.windows.clear();
        claude.windows_read_at_ms = None;
        let dropped = &rings(true, true, Some(&UsageList::on(vec![claude])), NOW)[0];
        assert_eq!(dropped.status, UsageStatus::Refreshing { last: None });
        assert_eq!(
            dropped.read_text, "",
            "no Checked line once the values are dropped"
        );
    }

    #[test]
    fn an_agent_too_old_to_report_usage_shows_when_it_was_checked_and_no_values() {
        let mut antigravity = account(
            "antigravity",
            massorca_protocol::methods::usage::HOST_ACCOUNT,
            UsageState::UpdateRequired,
        );
        antigravity.error = Some("a reason that is not shown".into());
        antigravity.fetched_at_ms = Some(NOW - 60_000);
        let ring = &rings(true, true, Some(&UsageList::on(vec![antigravity])), NOW)[0];
        assert_eq!(ring.status, UsageStatus::UpdateRequired);
        assert_eq!(ring.error, None, "an update state is not an error");
        assert_eq!(
            ring.read_text, "1 min ago",
            "the footer shows when the check succeeded"
        );
        assert!(ring.windows.is_empty());
    }

    #[test]
    fn a_host_row_of_any_kind_is_keyed_on_the_host_account_and_reads_its_own_agent() {
        fn monthly_named(name: &str, used: f64) -> UsageWindow {
            UsageWindow {
                name: Some(name.into()),
                used_percent: Some(used),
                ..UsageWindow::new(WindowKind::Monthly)
            }
        }
        let mut gentle = account("gentle-shell", HOST_ACCOUNT, UsageState::Ok);
        gentle.windows = vec![monthly_named("GLM-4.6", 82.0), monthly_named("GPT-5", 40.0)];
        let ring = &rings(true, true, Some(&UsageList::on(vec![gentle])), NOW)[0];
        assert!(
            ring.is_host_row(),
            "the reserved account id makes a host row"
        );
        assert_eq!(ring.agent, Agent::GentleShell);
        assert_eq!(ring.windows.len(), 2, "the monthly named windows are kept");
        let mut claude = account("claude", "a-1", UsageState::Ok);
        claude.windows = vec![session(Some(62.0), None)];
        assert!(!rings(true, true, Some(&UsageList::on(vec![claude])), NOW)[0].is_host_row());
    }

    #[test]
    fn an_unknown_state_is_the_neutral_unavailable_ring_with_no_error_and_no_checked_line() {
        let mut unknown = account("codex", "a-3", UsageState::Unknown);
        unknown.error = Some("a reason from a newer service".into());
        let ring = &rings(true, true, Some(&UsageList::on(vec![unknown])), NOW)[0];
        assert_eq!(ring.status, UsageStatus::Unavailable);
        assert_eq!(ring.error, None, "an unknown state is never an error");
        assert_eq!(ring.read_text, "", "the footer shows no Checked line");
    }

    #[test]
    fn a_refresh_answer_merges_by_kind_and_account_so_host_rows_of_two_kinds_stay_apart() {
        let held = UsageList::on(vec![
            account("antigravity", HOST_ACCOUNT, UsageState::UpdateRequired),
            account("gentle-shell", HOST_ACCOUNT, UsageState::Pending),
        ]);
        let answer = UsageList::on(vec![account("gentle-shell", HOST_ACCOUNT, UsageState::Ok)]);
        let merged = merge_refreshed(Some(held), answer).expect("the list is held");
        let rows: Vec<(&str, UsageState)> = merged
            .accounts
            .iter()
            .map(|account| (account.kind.as_str(), account.state))
            .collect();
        assert_eq!(
            rows,
            [
                ("antigravity", UsageState::UpdateRequired),
                ("gentle-shell", UsageState::Ok)
            ]
        );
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
        assert_eq!(lines[0].status, UsageStatus::TokensOnly);
        assert_eq!(lines[0].read_text, "3 min ago");
        assert_eq!(lines[0].windows[0].title, "5-hour window");
        assert_eq!(lines[0].windows[0].value, "1.2M tokens");
        assert_eq!(lines[0].windows[0].resets, "Resets in 2 h");
        assert_eq!(lines[0].windows[1].title, "Weekly window");
        assert_eq!(lines[0].windows[1].value, "9.0M tokens");
        assert!(lines[0].windows[1].resets.starts_with("Resets "));
        assert_eq!((lines[1].agent, lines[1].slot), (Agent::Codex, 2));
        assert_eq!(lines[1].status, UsageStatus::NotReported);
    }

    #[test]
    fn a_window_names_what_is_left_and_a_limit_reads_limit_reached() {
        let left = window_line(&session(Some(62.4), None), NOW);
        assert_eq!(
            (left.value.as_str(), left.left, left.reached),
            ("37% left", Some(37), false)
        );
        let limited = window_line(
            &UsageWindow {
                limited: true,
                ..session(Some(100.0), None)
            },
            NOW,
        );
        assert_eq!(
            (limited.value.as_str(), limited.left, limited.reached),
            ("Limit reached", Some(0), true)
        );
        let tokens = window_line(&session(None, Some(297_000)), NOW);
        assert_eq!((tokens.value.as_str(), tokens.left), ("297k tokens", None));
        assert_eq!(window_line(&session(None, None), NOW).value, "Not reported");
    }

    #[test]
    fn a_named_window_never_sets_the_ring_while_an_own_window_reads() {
        let mut claude = account("claude", "a-1", UsageState::Ok);
        claude.windows = vec![
            UsageWindow {
                name: Some("Fable".into()),
                ..weekly(Some(99.0))
            },
            session(Some(62.0), None),
        ];
        assert_eq!(status_of(&claude), UsageStatus::Percent(38));
        assert_eq!(ring(&claude, 0, NOW).ring_model, None);
    }

    #[test]
    fn named_windows_with_no_reading_leave_the_ring_track_only() {
        let mut gemini = account("gemini", "a-5", UsageState::Ok);
        gemini.windows = vec![UsageWindow {
            name: Some("Gemini 2.5 Pro".into()),
            tokens: Some(297_000),
            ..UsageWindow::new(WindowKind::Weekly)
        }];
        assert_eq!(status_of(&gemini), UsageStatus::TokensOnly);
        assert_eq!(ring(&gemini, 0, NOW).windows.len(), 1);
    }

    #[test]
    fn antigravity_ring_reads_its_first_listed_named_group_weekly_outside_and_session_inside() {
        let named = |name: &str, window: UsageWindow| UsageWindow {
            name: Some(name.into()),
            ..window
        };
        let mut antigravity = account("antigravity", HOST_ACCOUNT, UsageState::Ok);
        antigravity.windows = vec![
            named("Gemini Models", weekly(Some(32.0))),
            named("Gemini Models", session(Some(21.0), None)),
            named("Claude and GPT models", weekly(Some(0.0))),
            named("Claude and GPT models", session(Some(0.0), None)),
        ];
        let model = ring(&antigravity, 0, NOW);
        assert_eq!(model.status, UsageStatus::Percent(68));
        assert_eq!(model.ring_inner, Some(79));
        assert_eq!(model.ring_model.as_deref(), Some("Gemini Models"));
    }

    #[test]
    fn gateway_ring_skips_a_first_model_with_no_reading_for_the_next_one() {
        let mut gentle = account("gentle-shell", HOST_ACCOUNT, UsageState::Ok);
        gentle.windows = vec![
            UsageWindow {
                name: Some("GLM-4.6".into()),
                ..UsageWindow::new(WindowKind::Monthly)
            },
            gateway_monthly("GPT-5", 40.0),
        ];
        let model = ring(&gentle, 0, NOW);
        assert_eq!(model.status, UsageStatus::Percent(60));
        assert_eq!(model.ring_model.as_deref(), Some("GPT-5"));
    }

    #[test]
    fn the_windows_read_in_the_popover_order_and_a_named_one_takes_its_name() {
        let mut claude = account("claude", "a-1", UsageState::Ok);
        claude.windows = vec![
            UsageWindow {
                name: Some("Fable".into()),
                ..weekly(Some(20.0))
            },
            UsageWindow {
                used_percent: Some(40.0),
                ..UsageWindow::new(WindowKind::Monthly)
            },
            UsageWindow {
                name: Some("Pool".into()),
                used_percent: Some(5.0),
                ..UsageWindow::new(WindowKind::Unknown)
            },
            weekly(Some(10.0)),
            session(Some(30.0), None),
        ];
        let titles: Vec<String> = ring(&claude, 0, NOW)
            .windows
            .into_iter()
            .map(|line| line.title)
            .collect();
        assert_eq!(
            titles,
            [
                "5-hour window",
                "Weekly window",
                "Weekly, Fable",
                "Monthly window",
                "Pool"
            ]
        );
    }

    #[test]
    fn the_plan_reset_credits_and_extra_usage_come_from_the_service() {
        let mut codex = account("codex", "a-2", UsageState::Ok);
        codex.plan = Some("plus".into());
        codex.reset_credits_available = Some(2);
        codex.extra_usage = Some(ExtraUsage {
            currency: "USD".into(),
            exponent: 2,
            spent_minor: Some(1240),
            limit_minor: Some(5000),
            balance_minor: None,
        });
        codex.windows = vec![session(Some(62.0), None)];
        let model = ring(&codex, 0, NOW);
        assert_eq!(model.plan.as_deref(), Some("Plus"));
        assert_eq!(model.reset_credits, Some(2));
        let extra = model.extra.expect("the extra usage is reported");
        assert_eq!(extra.amount, "$12.40 of $50");
        assert!(
            extra
                .fraction
                .is_some_and(|fraction| (fraction - 0.248).abs() < 1e-4)
        );
    }

    #[test]
    fn a_plan_of_any_agent_reads_as_its_plan_and_no_plan_reads_as_none() {
        let mut claude = account("claude", "a-1", UsageState::Ok);
        claude.plan = Some("max".into());
        assert_eq!(ring(&claude, 0, NOW).plan.as_deref(), Some("Max"));
        let bare = account("claude", "a-2", UsageState::Ok);
        assert_eq!(ring(&bare, 1, NOW).plan, None);
    }

    #[test]
    fn a_plan_gets_a_capital_first_letter_and_an_absent_or_empty_plan_shows_nothing() {
        let plan_of = |plan: &str| {
            let mut reported = account("claude", "a-1", UsageState::Ok);
            reported.plan = Some(plan.into());
            ring(&reported, 0, NOW).plan
        };
        assert_eq!(plan_of("pro").as_deref(), Some("Pro"));
        assert_eq!(plan_of("max").as_deref(), Some("Max"));
        assert_eq!(plan_of("Nan").as_deref(), Some("Nan"));
        assert_eq!(plan_of("").as_deref(), None);
        let antigravity = account("antigravity", "a-2", UsageState::Ok);
        assert_eq!(ring(&antigravity, 1, NOW).plan, None);
    }

    #[test]
    fn money_reads_in_its_currency_with_the_decimals_the_service_gives() {
        assert_eq!(money_text(1240, 2, "USD"), "$12.40");
        assert_eq!(money_text(5000, 2, "USD"), "$50");
        assert_eq!(money_text(1250, 2, "EUR"), "12.50 EUR");
        assert_eq!(money_text(1_200, 0, "credits"), "1,200 credits");
    }

    #[test]
    fn a_prepaid_balance_alone_reads_as_a_balance_with_no_bar() {
        let extra = extra_of(&ExtraUsage {
            currency: "USD".into(),
            exponent: 2,
            spent_minor: None,
            limit_minor: None,
            balance_minor: Some(800),
        })
        .expect("a balance is reported");
        assert_eq!(extra.amount, "$8 balance");
        assert_eq!(extra.fraction, None);
    }

    #[test]
    fn tokens_read_in_thousands_and_millions() {
        assert_eq!(tokens_text(297_000), "297k tokens");
        assert_eq!(tokens_text(1_200_000), "1.2M tokens");
        assert_eq!(tokens_text(9_000_000), "9.0M tokens");
        assert_eq!(tokens_text(500), "500 tokens");
    }

    #[test]
    fn the_checked_time_is_when_the_shown_windows_were_read_not_the_last_attempt() {
        let mut claude = account("claude", "a-1", UsageState::Error);
        claude.error = Some("the read timed out".into());
        claude.fetched_at_ms = Some(NOW - 60_000);
        claude.windows = vec![session(Some(62.0), None)];
        claude.windows_read_at_ms = Some(NOW - 12 * 60_000);
        assert_eq!(ring(&claude, 0, NOW).read_text, "12 min ago");
        claude.windows_read_at_ms = None;
        claude.windows.clear();
        assert_eq!(ring(&claude, 0, NOW).read_text, "");
    }

    #[test]
    fn a_tokens_only_ring_names_the_weekly_counts_and_a_session_count_says_this_session() {
        let mut claude = account("claude", "a-1", UsageState::Ok);
        claude.windows = vec![
            session(None, Some(0)),
            UsageWindow {
                tokens: Some(297_000),
                ..UsageWindow::new(WindowKind::Weekly)
            },
        ];
        let model = ring(&claude, 0, NOW);
        assert_eq!(model.status, UsageStatus::TokensOnly);
        assert_eq!(model.ring_tokens.as_deref(), Some("297k tokens this week"));
        let mut session_only = account("claude", "a-2", UsageState::Ok);
        session_only.windows = vec![session(None, Some(0))];
        let session_model = ring(&session_only, 0, NOW);
        assert_eq!(
            session_model.ring_tokens.as_deref(),
            Some("0 tokens this session")
        );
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
    fn a_refresh_names_only_an_account_so_a_ring_without_one_names_nothing() {
        let claude = ring(&account("claude", "a-1", UsageState::Ok), 0, NOW);
        assert_eq!(
            claude.refresh_params(),
            Some(UsageParams {
                kind: Some("claude".into()),
                account: Some("a-1".into()),
            })
        );
        let kind_only = UsageModel::new(Agent::Codex, 1, UsageStatus::Unavailable, String::new());
        assert_eq!(kind_only.refresh_params(), None);
        assert_eq!(placeholder(UsageStatus::Unavailable).refresh_params(), None);
    }

    #[test]
    fn merging_a_recovered_refresh_clears_error_state_and_updates_checked_time_for_all_providers() {
        let six_min_ago = NOW - 6 * 60_000;
        let errored = |kind: &str, id: &str, windows: Vec<UsageWindow>| {
            let mut row = account(kind, id, UsageState::Error);
            row.error = Some("the vendor's usage endpoint could not be reached".into());
            row.windows = windows;
            row.windows_read_at_ms = Some(six_min_ago);
            row.fetched_at_ms = Some(NOW - 60_000);
            row
        };
        let ok = |kind: &str, id: &str, windows: Vec<UsageWindow>| {
            let mut row = account(kind, id, UsageState::Ok);
            row.windows = windows;
            row.windows_read_at_ms = Some(NOW);
            row.fetched_at_ms = Some(NOW);
            row
        };

        let held = UsageList::on(vec![
            errored(
                "antigravity",
                HOST_ACCOUNT,
                vec![UsageWindow {
                    name: Some("Gemini Models".into()),
                    ..weekly(Some(3.0))
                }],
            ),
            errored("claude", "a-1", vec![session(Some(20.0), None)]),
            errored("codex", "a-2", vec![session(Some(30.0), None)]),
            errored(
                "gentle-shell",
                HOST_ACCOUNT,
                vec![gateway_monthly("GLM-4.6", 40.0)],
            ),
        ]);
        let before = rings(true, true, Some(&held), NOW);
        assert_eq!(before.len(), 4);
        for item in &before {
            assert!(matches!(item.status, UsageStatus::Failed { last: Some(_) }));
            assert!(item.error.is_some());
            assert_eq!(item.read_text, "6 min ago");
        }

        let refreshed = UsageList::on(vec![
            ok(
                "antigravity",
                HOST_ACCOUNT,
                vec![UsageWindow {
                    name: Some("Gemini Models".into()),
                    ..weekly(Some(3.0))
                }],
            ),
            ok("claude", "a-1", vec![session(Some(20.0), None)]),
            ok("codex", "a-2", vec![session(Some(30.0), None)]),
            ok(
                "gentle-shell",
                HOST_ACCOUNT,
                vec![gateway_monthly("GLM-4.6", 40.0)],
            ),
        ]);
        let merged = merge_refreshed(Some(held), refreshed).expect("merged list");
        let after = rings(true, true, Some(&merged), NOW);
        assert_eq!(after.len(), 4);
        for item in &after {
            assert!(
                matches!(item.status, UsageStatus::Percent(_)),
                "recovered ring must clear Failed status: {item:?}"
            );
            assert_eq!(item.error, None, "recovered ring must clear error");
            assert_eq!(item.read_text, "just now");
        }
    }
}
