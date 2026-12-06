//! Opt-in screenshots of every shell page and state the sample data reaches, in both themes, at
//! the 1440x900 artboard size (decision 0025). Each shot opens a fresh shell and drives it with
//! the keys and clicks a user sends, so no shot inherits another shot's state. The service-backed
//! states run a real service on a temporary profile.
//!
//! Run `cargo test -p massorca-desktop --test screenshots -- --ignored --test-threads=1`. PNGs go
//! to `$MASSORCA_SCREENSHOT_DIR`, else `target/screenshots/`.

#[path = "support/drive.rs"]
mod drive;
#[path = "support/service.rs"]
mod service;
#[path = "../../ui/tests/support/mod.rs"]
mod support;

use drive::{click, hover, press, right_click, type_text};
use gpui::{AnyWindowHandle, AppContext, HeadlessAppContext, WindowHandle, px, size};
use massorca_desktop::data::{DataSource, SampleDataSource};
use massorca_desktop::model::shell::{AgentState, SessionRow, ShellSnapshot, UsageModel};
use massorca_desktop::model::teams::SampleTeamsSource;
use massorca_desktop::model::usage::rings;
use massorca_desktop::service::{ConnectionState, ServiceHandle};
use massorca_desktop::shell::{self, Shell};
use massorca_desktop::store::ClientDataSource;
use massorca_protocol::methods::usage::{
    AccountUsage, ExtraUsage, HOST_ACCOUNT, UsageList, UsageState, UsageWindow, WindowKind,
};
use massorca_protocol::methods::workspaces::Workspace;
use massorca_ui::{Appearance, Assets, Theme};
use service::{LocalService, add_project_and_workspace, block_on, profile, repo};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// The artboard height; every shot is this tall.
const HEIGHT: f32 = 900.0;
/// The artboard width, and the default width of every shot.
const WIDTH: f32 = 1440.0;
/// How long a service-backed shot waits for the bridge before it gives up.
const LIMIT: Duration = Duration::from_secs(15);

/// The palette, quick-open and settings keys: Mod is Cmd on macOS and Ctrl elsewhere.
const PALETTE_KEY: &str = if cfg!(target_os = "macos") {
    "cmd-k"
} else {
    "ctrl-k"
};
const QUICK_OPEN_KEY: &str = if cfg!(target_os = "macos") {
    "cmd-p"
} else {
    "ctrl-p"
};
const SETTINGS_KEY: &str = if cfg!(target_os = "macos") {
    "cmd-,"
} else {
    "ctrl-,"
};

// Where the artboard draws its controls, in window pixels at 1440x900 (see the baseline PNGs).
const MODE_BUTTON: (f32, f32) = (24.0, 24.0);
const TASKS_BUTTON: (f32, f32) = (24.0, 66.0);
const CALENDAR_BUTTON: (f32, f32) = (24.0, 106.0);
const MARKETPLACE_BUTTON: (f32, f32) = (24.0, 146.0);
const USAGE_RING: (f32, f32) = (24.0, 832.0);
const CREATE_BUTTON: (f32, f32) = (176.0, 53.0);
const PROTOTYPES_ROW: (f32, f32) = (120.0, 114.0);
const AUTOMATIONS_ROW: (f32, f32) = (127.0, 174.0);
const WORKSPACE_ROW: (f32, f32) = (150.0, 334.0);
const UNREACHABLE_SESSION_ROW: (f32, f32) = (200.0, 574.0);
const STATUS_HOSTS: (f32, f32) = (1357.0, 888.0);
/// The Status bar's Keyboard shortcuts item, at its right end (A108).
const SHORTCUT_ITEM: (f32, f32) = (1418.0, 888.0);
const SESSION_SUMMARY_TOGGLE: (f32, f32) = (1220.0, 18.0);
const WORK_PANEL_TOGGLE: (f32, f32) = (1252.0, 18.0);
const PROJECT_SIDEBAR_TOGGLE: (f32, f32) = (1284.0, 18.0);
const TEAM_CONFERENCE_ROW: (f32, f32) = (152.0, 142.0);
const TEAM_BOARD_ROW: (f32, f32) = (120.0, 170.0);
const NEW_TEAM_BUTTON: (f32, f32) = (1363.0, 345.0);
const TEAM_ADD_BOT_BUTTON: (f32, f32) = (519.0, 575.0);
/// The workspace-remove item of the Sidebar row menu, under the workspace row.
const REMOVE_ITEM: (f32, f32) = (170.0, 352.0);
/// The Remove button of the remove dialog that opens from the row menu.
const CONFIRM_REMOVE: (f32, f32) = (854.0, 483.0);
/// The project button of the start page with no workspace.
const CHOOSE_PROJECT: (f32, f32) = (720.0, 350.0);
/// The title bar's New chat button, which selects the open session's workspace, so its project's sessions list.
const NEW_CHAT_BUTTON: (f32, f32) = (1330.0, 18.0);
/// The Claude session row "Implementation of master catalogs", whose tooltip names its agent and model (A101).
const LEAD_SESSION_ROW: (f32, f32) = (200.0, 334.0);

/// The centre of Settings navigation item `index`, in the spec's order (232 px column, 32 px rows).
fn settings_nav(index: usize) -> (f32, f32) {
    (110.0, 62.0 + 32.0 * index as f32)
}

/// Which data a shot's shell starts from.
#[derive(Clone, Copy)]
enum Data {
    /// The sample projects with the sample session open, as the app starts on sample data.
    Sample,
    /// The sample projects with no session open, so the start pages show.
    NoSession,
    /// No projects and no session: the empty start page.
    Empty,
    /// A client to a service that is not running, so the shell says it cannot reach it.
    Unreachable,
    /// The sample tree with fixed session states, previews and activity, for the HIST-02 shots.
    Hist02,
    /// One account's usage as `usage.list` reports it, mapped as the shell maps it, so the rail needs no service (A102).
    UsageFixture(FixtureState),
}

/// The states of a usage ring and its popover: readings the service can report, mapped as the shell maps them (A102).
#[derive(Clone, Copy)]
enum FixtureState {
    Normal,
    WarnAndLimit,
    OneWindow,
    Loading,
    Error,
    Unavailable,
    NotReported,
    OverLimit,
    ManyWindows,
    ErrorKept,
    CodexPlan,
    NamedWindows,
    Extra,
    TokenOnly,
    AllTokenOnly,
    RefreshingKept,
    RefreshingDropped,
    UpdateRequired,
    HostRow,
    KeyRefused,
    MonthlyPerModel,
}

impl Data {
    /// The snapshot of the sample-backed variants; `Unreachable` takes its data from the service.
    fn snapshot(self) -> ShellSnapshot {
        let mut snapshot = SampleDataSource.snapshot();
        match self {
            Data::Sample | Data::Unreachable => {}
            Data::Hist02 => hist02_fixture(&mut snapshot),
            Data::UsageFixture(state) => snapshot.usage = fixture_usage(state),
            Data::NoSession => {
                snapshot.session_title = None;
                snapshot.active_session = None;
            }
            Data::Empty => {
                snapshot.projects.clear();
                snapshot.session_title = None;
                snapshot.active_session = None;
            }
        }
        snapshot
    }
}

/// Steps that bring a fresh shell to the state a shot shows.
type Reach = fn(&mut HeadlessAppContext, AnyWindowHandle) -> anyhow::Result<()>;

/// One screenshot: its file stem after `shell-{theme}-`, its window width, its data and its steps.
struct Shot {
    name: &'static str,
    width: f32,
    data: Data,
    reach: Reach,
}

/// A shot of the sample session at the artboard width.
const fn sample(name: &'static str, reach: Reach) -> Shot {
    Shot {
        name,
        width: WIDTH,
        data: Data::Sample,
        reach,
    }
}

/// A shot of the sample session at a narrower window width.
const fn narrow(width: f32, name: &'static str) -> Shot {
    Shot {
        name,
        width,
        data: Data::Sample,
        reach: nothing,
    }
}

const SHOTS: &[Shot] = &[
    sample("", nothing),
    sample("palette", palette),
    sample("palette-recent", palette_recent),
    sample("palette-no-match", palette_no_match),
    sample("palette-sessions", palette_sessions),
    sample("quick-open", quick_open),
    sample("usage-popover", usage_popover),
    sample("status-menu", status_menu),
    sample("focus-zone", focus_zone),
    sample("session-summary", session_summary),
    sample("work-panel", work_panel),
    sample("project-sidebar", project_sidebar),
    sample("session-host-unreachable", unreachable_session),
    sample("tasks-page", tasks_page),
    sample("calendar-page", calendar_page),
    sample("marketplace-page", marketplace_page),
    Shot {
        name: "marketplace-narrow-880",
        width: 880.0,
        data: Data::Sample,
        reach: marketplace_page,
    },
    sample("prototypes-page", prototypes_page),
    sample("automations-page", automations_page),
    sample("settings-general", settings_section::<0>),
    sample("settings-agents", settings_section::<1>),
    sample("settings-appearance", settings_section::<2>),
    sample("settings-input", settings_section::<3>),
    sample("settings-terminal", settings_section::<4>),
    sample("settings-sources", settings_section::<5>),
    sample("settings-hosts", settings_section::<6>),
    sample("settings-notifications", settings_section::<7>),
    sample("settings-extensions", settings_section::<8>),
    sample("settings-vault", settings_section::<9>),
    sample("settings-privacy", settings_section::<10>),
    sample("settings-routing", settings_section::<11>),
    Shot {
        name: "start-empty",
        width: WIDTH,
        data: Data::Empty,
        reach: nothing,
    },
    Shot {
        name: "start-workspace",
        width: WIDTH,
        data: Data::NoSession,
        reach: start_workspace,
    },
    Shot {
        name: "create-workspace",
        width: WIDTH,
        data: Data::Unreachable,
        reach: create_workspace,
    },
    Shot {
        name: "notice-unreachable",
        width: WIDTH,
        data: Data::Unreachable,
        reach: wait_for_service,
    },
    sample("bot-teams-home", bot_teams_home),
    sample("bot-teams-conference", bot_teams_conference),
    sample("bot-teams-board", bot_teams_board),
    sample("bot-teams-new-team", bot_teams_new_team),
    sample("bot-teams-add-bot", bot_teams_add_bot),
    // The ws-narrow artboard's own widths for steps 1 to 3, then 720 px for step 4 (below 728).
    narrow(1300.0, "narrow-1300"),
    narrow(1100.0, "narrow-1100"),
    narrow(880.0, "narrow-880"),
    narrow(720.0, "narrow-720"),
];

#[test]
#[ignore = "writes PNG screenshots; run with -- --ignored"]
fn shell_screenshots() -> anyhow::Result<()> {
    let Some((mut cx, _platform)) = support::headless_context(Arc::new(Assets)) else {
        return Ok(());
    };
    cx.update(|app| massorca_ui::init(Appearance::Dark, app))?;
    cx.update(shell::bind_keys);
    support::assert_geist_loaded(&cx)?;
    let dir = support::output_dir()?;
    // The profile of the unreachable shots: an empty home, so no real service is ever reached.
    let home = TempDir::new()?;

    for (theme, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        cx.update(|app| Theme::set(appearance, app));
        for shot in SHOTS {
            let window = open(&mut cx, shot, home.path())?;
            (shot.reach)(&mut cx, window)?;
            let stem = match shot.name {
                "" => format!("shell-{theme}"),
                name => format!("shell-{theme}-{name}"),
            };
            support::write_png(&mut cx, window, &dir.join(format!("{stem}.png")))?;
            cx.update_window(window, |_, window, _| window.remove_window())?;
        }
    }
    Ok(())
}

/// The Project sidebar's tab strip places: Files, then Sessions (ProjectSidebarTabs).
const SESSIONS_TAB: usize = 1;

/// The HIST-02 shots of the real shell, in both themes: the sidebar row tooltip, the Sessions tab and the palette row.
const HIST02_SHOTS: &[Shot] = &[
    Shot {
        name: "hist02-tooltip",
        width: WIDTH,
        data: Data::Hist02,
        reach: hist02_tooltip,
    },
    Shot {
        name: "hist02-sessions-tab",
        width: WIDTH,
        data: Data::Hist02,
        reach: hist02_sessions_tab,
    },
    Shot {
        name: "hist02-palette-row",
        width: WIDTH,
        data: Data::Hist02,
        reach: palette_sessions,
    },
];

#[test]
#[ignore = "writes PNG screenshots; run with -- --ignored"]
fn hist02_fixture_screenshots() -> anyhow::Result<()> {
    let Some((mut cx, _platform)) = support::headless_context(Arc::new(Assets)) else {
        return Ok(());
    };
    cx.update(|app| massorca_ui::init(Appearance::Dark, app))?;
    cx.update(shell::bind_keys);
    support::assert_geist_loaded(&cx)?;
    let dir = support::output_dir()?;
    // The profile of the shots: an empty home, so no real service is ever reached.
    let home = TempDir::new()?;

    for (theme, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        cx.update(|app| Theme::set(appearance, app));
        for shot in HIST02_SHOTS {
            let window = open(&mut cx, shot, home.path())?;
            (shot.reach)(&mut cx, window)?;
            let stem = format!("shell-{theme}-{}", shot.name);
            support::write_png(&mut cx, window, &dir.join(format!("{stem}.png")))?;
            cx.update_window(window, |_, window, _| window.remove_window())?;
        }
    }
    Ok(())
}

/// Hovers the Claude session row, so its tooltip is up with the agent and the model (A101).
fn hist02_tooltip(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    hover(cx, window, LEAD_SESSION_ROW)?;
    cx.advance_clock(massorca_ui::tokens::DURATION_TOOLTIP_DELAY);
    support::draw(cx, window)
}

/// Opens the Project sidebar with its palette command, then New chat selects the open session's workspace, so the
/// Sessions tab lists that project's sessions. The palette runs first: the composer New chat focuses takes the keys.
fn hist02_sessions_tab(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    press(cx, window, PALETTE_KEY)?;
    type_text(cx, window, "project sidebar")?;
    press(cx, window, "enter")?;
    click(cx, window, NEW_CHAT_BUTTON)?;
    let Some(shell_window) = window.downcast::<Shell>() else {
        anyhow::bail!("the window is not the shell");
    };
    shell_window.update(cx, |shell, _, cx| {
        shell.select_project_tab_index(SESSIONS_TAB, cx);
    })?;
    cx.run_until_parked();
    support::draw(cx, window)
}

/// The fixture: the sample tree with each session's state, preview and activity set by its place, so the shots show a
/// waiting row, a running row, an unreachable row and idle rows. The "feed" session is idle with an "ago" caption (A13).
/// The tree keeps its shape, so the rows the other shots click stay where they are.
fn hist02_fixture(snapshot: &mut ShellSnapshot) {
    let now = massorca_desktop::model::usage::now_ms();
    let mut rank = 0;
    for project in &mut snapshot.projects {
        for host in &mut project.hosts {
            for session in &mut host.sessions {
                hist02_session(session, &mut rank, now);
            }
        }
    }
}

fn hist02_session(session: &mut SessionRow, rank: &mut usize, now: i64) {
    let feed = session.title.to_lowercase().contains("feed");
    let (state, minutes, preview) = match (feed, *rank) {
        (true, _) => (
            AgentState::Done,
            12,
            Some("Add pagination to the list route"),
        ),
        (false, 0) => (
            AgentState::Waiting,
            3,
            Some("Which redirect URL should it use?"),
        ),
        (false, 1) => (AgentState::Running, 1, None),
        (false, 2) => (AgentState::Unreachable, 5, None),
        (false, _) => (AgentState::Done, 30, Some("All green")),
    };
    *rank += 1;
    session.state = state;
    session.last_activity_ms = Some(now - minutes * MINUTE_MS);
    session.preview = preview.map(str::to_owned);
    session.model_label = Some("Opus 5.5".to_owned());
    for child in &mut session.children {
        hist02_session(child, rank, now);
    }
}

/// Opens a shell of `shot`'s width and data, drawn at 1x so each PNG is the artboard's pixel size.
fn open(cx: &mut HeadlessAppContext, shot: &Shot, home: &Path) -> anyhow::Result<AnyWindowHandle> {
    let window_size = size(px(shot.width), px(HEIGHT));
    let window: AnyWindowHandle = match shot.data {
        Data::Unreachable => {
            let source = ClientDataSource::start(profile(home)?, None)?;
            cx.open_window(window_size, |window, cx| {
                cx.new(|cx| Shell::with_client(source, window, cx))
            })?
            .into()
        }
        data => {
            let fixed = Fixed(data.snapshot());
            cx.open_window(window_size, |window, cx| {
                cx.new(|cx| Shell::new(&fixed, &SampleTeamsSource, window, cx))
            })?
            .into()
        }
    };
    // The test platform paints at 2x by default; 1x makes each PNG the artboard's pixel size.
    cx.simulate_window_scale_factor_change(window, 1.0);
    Ok(window)
}

/// A fixed snapshot in place of the sample data, for the variants of `Data`.
struct Fixed(ShellSnapshot);

impl DataSource for Fixed {
    fn snapshot(&self) -> ShellSnapshot {
        self.0.clone()
    }
}

fn nothing(_: &mut HeadlessAppContext, _: AnyWindowHandle) -> anyhow::Result<()> {
    Ok(())
}

fn palette(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    press(cx, window, PALETTE_KEY)
}

/// Runs "Toggle sidebar" from the palette, so it comes back under Recent when the palette reopens.
fn palette_recent(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    press(cx, window, PALETTE_KEY)?;
    type_text(cx, window, "sidebar")?;
    press(cx, window, "enter")?;
    press(cx, window, PALETTE_KEY)
}

fn palette_no_match(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    press(cx, window, PALETTE_KEY)?;
    type_text(cx, window, "zzqx")
}

fn palette_sessions(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    press(cx, window, PALETTE_KEY)?;
    type_text(cx, window, "feed")
}

fn quick_open(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    press(cx, window, QUICK_OPEN_KEY)
}

fn usage_popover(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    click(cx, window, USAGE_RING)
}

/// Clicks the Status bar's Keyboard shortcuts item, which opens its list above the bar (A108).
fn shortcut_list(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    click(cx, window, SHORTCUT_ITEM)
}

/// The clock the fixture shots read usage at, so their check and reset times are the same on every run.
const FIXTURE_NOW_MS: i64 = 1_800_000_000_000;
const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;

/// One account as `usage.list` reports it, mapped by the shell's own usage mapping (A102).
fn fixture_usage(state: FixtureState) -> Vec<UsageModel> {
    rings(
        true,
        true,
        Some(&UsageList::on(vec![fixture_account(state)])),
        FIXTURE_NOW_MS,
    )
}

/// The account a state reads as: the windows, plan, reset credits, extra usage and read times the service carries for it
/// (A102, A103). Nothing else is set.
fn fixture_account(state: FixtureState) -> AccountUsage {
    let mut account = AccountUsage::pending("claude", "a-1", "work");
    account.state = UsageState::Ok;
    account.fetched_at_ms = Some(FIXTURE_NOW_MS - MINUTE_MS);
    account.windows_read_at_ms = Some(FIXTURE_NOW_MS - MINUTE_MS);
    match state {
        FixtureState::Normal => {
            account.windows = vec![
                session(62.0, 2 * HOUR_MS + 10 * MINUTE_MS),
                weekly(41.0, 3 * DAY_MS),
            ];
        }
        FixtureState::WarnAndLimit => {
            account.windows = vec![session(96.0, 38 * MINUTE_MS), weekly(84.0, 3 * DAY_MS)];
        }
        FixtureState::OneWindow => account.windows = vec![weekly(35.0, 4 * DAY_MS)],
        FixtureState::OverLimit => {
            account.windows = vec![
                UsageWindow {
                    limited: true,
                    ..session(100.0, 12 * MINUTE_MS)
                },
                weekly(96.0, 3 * DAY_MS),
            ];
        }
        FixtureState::ManyWindows => {
            account.windows = vec![
                session(62.0, 2 * HOUR_MS + 10 * MINUTE_MS),
                weekly(41.0, 3 * DAY_MS),
                other(30.0, 2 * DAY_MS),
                other(12.0, 3 * DAY_MS),
                other(50.0, 2 * HOUR_MS),
                other(9.0, 4 * DAY_MS),
            ];
        }
        FixtureState::Loading => {
            account.state = UsageState::Pending;
            account.fetched_at_ms = None;
            account.windows_read_at_ms = None;
        }
        FixtureState::Error => {
            account.state = UsageState::Error;
            account.error = Some("the log folder is locked".into());
            account.windows_read_at_ms = None;
        }
        FixtureState::ErrorKept => {
            account.state = UsageState::Error;
            account.error = Some("the log folder is locked".into());
            account.windows_read_at_ms = Some(FIXTURE_NOW_MS - 12 * MINUTE_MS);
            account.windows = vec![
                session(62.0, 2 * HOUR_MS + 10 * MINUTE_MS),
                weekly(41.0, 3 * DAY_MS),
            ];
        }
        FixtureState::RefreshingKept => {
            account.state = UsageState::Refreshing;
            account.windows = vec![
                session(62.0, 2 * HOUR_MS + 10 * MINUTE_MS),
                weekly(41.0, 3 * DAY_MS),
            ];
            account.windows_read_at_ms = Some(FIXTURE_NOW_MS - 12 * MINUTE_MS);
        }
        FixtureState::RefreshingDropped => {
            account.state = UsageState::Refreshing;
            account.windows_read_at_ms = None;
        }
        FixtureState::UpdateRequired => {
            account.kind = "antigravity".into();
            account.account = HOST_ACCOUNT.into();
            account.state = UsageState::UpdateRequired;
            account.windows_read_at_ms = None;
        }
        FixtureState::HostRow => {
            account.kind = "gentle-shell".into();
            account.account = HOST_ACCOUNT.into();
            account.windows = vec![
                named_monthly("GLM-4.6", 82.0, 9 * DAY_MS),
                named_monthly("GPT-5", 40.0, 9 * DAY_MS),
            ];
        }
        FixtureState::KeyRefused => {
            account.kind = "gentle-shell".into();
            account.account = HOST_ACCOUNT.into();
            account.label = "Gentle Shell".into();
            account.state = UsageState::KeyRefused;
        }
        FixtureState::MonthlyPerModel => {
            account.kind = "gentle-shell".into();
            account.account = HOST_ACCOUNT.into();
            account.label = "Gentle Shell".into();
            // Resets Dec 1, 2027 12:00 UTC, so the popover reads "Resets Dec 1" and the ring "resets December 1" (A116).
            let reset = 320 * DAY_MS + 4 * HOUR_MS;
            account.windows = vec![
                named_monthly("GLM-4.6", 82.0, reset),
                named_monthly("Kimi K2", 36.0, reset),
                named_monthly("Qwen3 Coder", 19.0, reset),
                named_monthly("DeepSeek V3.2", 7.0, reset),
                named_monthly("Mistral Large", 3.0, reset),
                named_monthly("Gemma 3", 1.0, reset),
            ];
        }
        FixtureState::Unavailable => account.state = UsageState::Unknown,
        FixtureState::NotReported => {
            account.state = UsageState::NoData;
            account.windows_read_at_ms = None;
        }
        FixtureState::CodexPlan => {
            account.kind = "codex".into();
            account.account = "a-2".into();
            account.plan = Some("plus".into());
            account.reset_credits_available = Some(2);
            account.windows = vec![session(85.0, 38 * MINUTE_MS), weekly(40.0, 3 * DAY_MS)];
        }
        FixtureState::NamedWindows => {
            account.kind = "gemini".into();
            account.account = "a-3".into();
            account.windows = vec![
                named_bucket("Gemini 2.5 Pro", 40.0),
                named_bucket("Gemini 2.5 Flash", 12.0),
                named_bucket("Gemini 2.0 Flash", 70.0),
                named_bucket("Gemini 2.5 Flash Lite", 5.0),
                named_bucket("Gemini Embedding", 0.0),
            ];
        }
        FixtureState::Extra => {
            account.windows = vec![
                session(62.0, 2 * HOUR_MS + 10 * MINUTE_MS),
                weekly(41.0, 3 * DAY_MS),
                named_weekly("Fable", 20.0, 3 * DAY_MS),
            ];
            account.extra_usage = Some(ExtraUsage {
                currency: "USD".into(),
                exponent: 2,
                spent_minor: Some(1240),
                limit_minor: Some(5000),
                balance_minor: None,
            });
        }
        FixtureState::TokenOnly => {
            account.windows = vec![
                session(62.0, 2 * HOUR_MS + 10 * MINUTE_MS),
                weekly_tokens(297_000, 3 * DAY_MS),
            ];
        }
        FixtureState::AllTokenOnly => {
            account.windows = vec![
                session_tokens(0, 2 * HOUR_MS + 10 * MINUTE_MS),
                weekly_tokens(297_000, 3 * DAY_MS),
            ];
        }
    }
    account
}

/// A bucket a provider names, such as one model's allowance, with its percentage used.
fn named_bucket(name: &str, percent: f64) -> UsageWindow {
    UsageWindow {
        name: Some(name.to_owned()),
        used_percent: Some(percent),
        resets_at_ms: Some(FIXTURE_NOW_MS + 2 * DAY_MS),
        ..UsageWindow::new(WindowKind::Unknown)
    }
}

/// A weekly window of one model, such as "Fable".
fn named_weekly(name: &str, percent: f64, resets_in_ms: i64) -> UsageWindow {
    UsageWindow {
        name: Some(name.to_owned()),
        ..weekly(percent, resets_in_ms)
    }
}

/// A monthly window of one model, such as "GLM-4.6": the gateway's allowance per model (A116).
fn named_monthly(name: &str, percent: f64, resets_in_ms: i64) -> UsageWindow {
    UsageWindow {
        name: Some(name.to_owned()),
        used_percent: Some(percent),
        resets_at_ms: Some(FIXTURE_NOW_MS + resets_in_ms),
        ..UsageWindow::new(WindowKind::Monthly)
    }
}

/// A 5-hour window that counts tokens and reports no percentage.
fn session_tokens(tokens: u64, resets_in_ms: i64) -> UsageWindow {
    UsageWindow {
        window_minutes: Some(300),
        tokens: Some(tokens),
        resets_at_ms: Some(FIXTURE_NOW_MS + resets_in_ms),
        ..UsageWindow::new(WindowKind::Session)
    }
}

/// A weekly window that counts tokens and reports no percentage.
fn weekly_tokens(tokens: u64, resets_in_ms: i64) -> UsageWindow {
    UsageWindow {
        tokens: Some(tokens),
        resets_at_ms: Some(FIXTURE_NOW_MS + resets_in_ms),
        ..UsageWindow::new(WindowKind::Weekly)
    }
}

/// A 5-hour session window, with its percent and when it resets.
fn session(percent: f64, resets_in_ms: i64) -> UsageWindow {
    UsageWindow {
        window_minutes: Some(300),
        used_percent: Some(percent),
        resets_at_ms: Some(FIXTURE_NOW_MS + resets_in_ms),
        ..UsageWindow::new(WindowKind::Session)
    }
}

/// A weekly window, with its percent and when it resets.
fn weekly(percent: f64, resets_in_ms: i64) -> UsageWindow {
    UsageWindow {
        window_minutes: Some(10_080),
        used_percent: Some(percent),
        resets_at_ms: Some(FIXTURE_NOW_MS + resets_in_ms),
        ..UsageWindow::new(WindowKind::Weekly)
    }
}

/// A window of a kind the service does not name further, which the popover calls a limit window.
fn other(percent: f64, resets_in_ms: i64) -> UsageWindow {
    UsageWindow {
        used_percent: Some(percent),
        resets_at_ms: Some(FIXTURE_NOW_MS + resets_in_ms),
        ..UsageWindow::new(WindowKind::Unknown)
    }
}

/// The popover is opened by a click, which pins it open (A102).
const USAGE_FIXTURE_SHOTS: &[Shot] = &[
    Shot {
        name: "usage-popover-normal",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::Normal),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-warn-limit",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::WarnAndLimit),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-one-window",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::OneWindow),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-loading",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::Loading),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-error",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::Error),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-unavailable",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::Unavailable),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-not-reported",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::NotReported),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-over-limit",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::OverLimit),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-many-windows",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::ManyWindows),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-error-kept",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::ErrorKept),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-plan-credits",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::CodexPlan),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-named-windows",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::NamedWindows),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-extra-usage",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::Extra),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-token-only",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::TokenOnly),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-all-token-only",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::AllTokenOnly),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-refreshing-kept",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::RefreshingKept),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-refreshing-dropped",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::RefreshingDropped),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-update-required",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::UpdateRequired),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-host-row",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::HostRow),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-key-refused",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::KeyRefused),
        reach: usage_popover,
    },
    Shot {
        name: "usage-popover-monthly-per-model",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::MonthlyPerModel),
        reach: usage_popover,
    },
    Shot {
        name: "usage-hover-normal",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::Normal),
        reach: usage_hover,
    },
    Shot {
        name: "usage-rail-normal",
        width: WIDTH,
        data: Data::UsageFixture(FixtureState::Normal),
        reach: nothing,
    },
];

/// Points at the first ring and waits out the tooltip delay, so the popover opens on hover (A102).
fn usage_hover(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    hover(cx, window, USAGE_RING)?;
    cx.advance_clock(massorca_ui::tokens::DURATION_TOOLTIP_DELAY);
    support::draw(cx, window)
}

/// The usage ring and its popover in every state the service can report, in both themes (A102). Run with
/// `-- --ignored --exact usage_fixture_screenshots`; no service is needed.
#[test]
#[ignore = "writes PNG screenshots; run with -- --ignored"]
fn usage_fixture_screenshots() -> anyhow::Result<()> {
    let Some((mut cx, _platform)) = support::headless_context(Arc::new(Assets)) else {
        return Ok(());
    };
    cx.update(|app| massorca_ui::init(Appearance::Dark, app))?;
    cx.update(shell::bind_keys);
    support::assert_geist_loaded(&cx)?;
    let dir = support::output_dir()?;
    // The profile of the fixture shots: an empty home, so no real service is ever reached.
    let home = TempDir::new()?;

    for (theme, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        cx.update(|app| Theme::set(appearance, app));
        for shot in USAGE_FIXTURE_SHOTS {
            let window = open(&mut cx, shot, home.path())?;
            (shot.reach)(&mut cx, window)?;
            let path = dir.join(format!("shell-{theme}-{}.png", shot.name));
            support::write_png(&mut cx, window, &path)?;
            cx.update_window(window, |_, window, _| window.remove_window())?;
        }
    }
    Ok(())
}

/// The Keyboard shortcuts popover above the Status bar's item, in both themes (A108). Run with
/// `-- --ignored --exact shortcut_list_screenshots`; no service is needed.
#[test]
#[ignore = "writes PNG screenshots; run with -- --ignored"]
fn shortcut_list_screenshots() -> anyhow::Result<()> {
    let Some((mut cx, _platform)) = support::headless_context(Arc::new(Assets)) else {
        return Ok(());
    };
    cx.update(|app| massorca_ui::init(Appearance::Dark, app))?;
    cx.update(shell::bind_keys);
    support::assert_geist_loaded(&cx)?;
    let dir = support::output_dir()?;
    // The sample shell with the list opened by its item: no service is ever reached.
    let home = TempDir::new()?;
    let shot = Shot {
        name: "shortcut-list",
        width: WIDTH,
        data: Data::Sample,
        reach: shortcut_list,
    };
    for (theme, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        cx.update(|app| Theme::set(appearance, app));
        let window = open(&mut cx, &shot, home.path())?;
        (shot.reach)(&mut cx, window)?;
        let path = dir.join(format!("shell-{theme}-{}.png", shot.name));
        support::write_png(&mut cx, window, &path)?;
        cx.update_window(window, |_, window, _| window.remove_window())?;
    }
    Ok(())
}

/// The shots the teams dialog run writes: the Add bot dialog, whose agent and model field is the shared picker (A109).
const TEAMS_DIALOG_SHOTS: &[Shot] = &[sample("bot-teams-add-bot", bot_teams_add_bot)];

/// The Add bot dialog in both themes, as the CI screenshot job writes it. Run with
/// `-- --ignored --exact teams_dialog_screenshots`; no service is needed.
#[test]
#[ignore = "writes PNG screenshots; run with -- --ignored"]
fn teams_dialog_screenshots() -> anyhow::Result<()> {
    let Some((mut cx, _platform)) = support::headless_context(Arc::new(Assets)) else {
        return Ok(());
    };
    cx.update(|app| massorca_ui::init(Appearance::Dark, app))?;
    cx.update(shell::bind_keys);
    support::assert_geist_loaded(&cx)?;
    let dir = support::output_dir()?;
    // The profile of the sample shots: an empty home, so no real service is ever reached.
    let home = TempDir::new()?;

    for (theme, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        cx.update(|app| Theme::set(appearance, app));
        for shot in TEAMS_DIALOG_SHOTS {
            let window = open(&mut cx, shot, home.path())?;
            (shot.reach)(&mut cx, window)?;
            let path = dir.join(format!("shell-{theme}-{}.png", shot.name));
            support::write_png(&mut cx, window, &path)?;
            cx.update_window(window, |_, window, _| window.remove_window())?;
        }
    }
    Ok(())
}

fn status_menu(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    right_click(cx, window, STATUS_HOSTS)
}

fn focus_zone(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    press(cx, window, "f6")
}

fn session_summary(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    click(cx, window, SESSION_SUMMARY_TOGGLE)
}

fn work_panel(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    click(cx, window, WORK_PANEL_TOGGLE)
}

fn project_sidebar(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    click(cx, window, PROJECT_SIDEBAR_TOGGLE)
}

fn unreachable_session(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    click(cx, window, UNREACHABLE_SESSION_ROW)
}

fn tasks_page(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    click(cx, window, TASKS_BUTTON)
}

fn calendar_page(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    click(cx, window, CALENDAR_BUTTON)
}

fn marketplace_page(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    click(cx, window, MARKETPLACE_BUTTON)
}

fn prototypes_page(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    click(cx, window, PROTOTYPES_ROW)
}

fn automations_page(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    click(cx, window, AUTOMATIONS_ROW)
}

/// Opens Settings and chooses section `N`, in the spec's order.
fn settings_section<const N: usize>(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
) -> anyhow::Result<()> {
    press(cx, window, SETTINGS_KEY)?;
    click(cx, window, settings_nav(N))
}

fn start_workspace(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    click(cx, window, WORKSPACE_ROW)
}

fn create_workspace(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    click(cx, window, CREATE_BUTTON)
}

fn bot_teams_home(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    click(cx, window, MODE_BUTTON)
}

fn bot_teams_conference(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
) -> anyhow::Result<()> {
    bot_teams_home(cx, window)?;
    click(cx, window, TEAM_CONFERENCE_ROW)
}

fn bot_teams_board(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    bot_teams_home(cx, window)?;
    click(cx, window, TEAM_BOARD_ROW)
}

fn bot_teams_new_team(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    bot_teams_home(cx, window)?;
    click(cx, window, NEW_TEAM_BUTTON)
}

fn bot_teams_add_bot(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    bot_teams_home(cx, window)?;
    click(cx, window, TEAM_ADD_BOT_BUTTON)
}

/// Lets the bridge's first attempt fail and its update reach the store, which runs on its own
/// thread; a refused local endpoint answers at once, so a second is plenty.
fn wait_for_service(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> anyhow::Result<()> {
    for _ in 0..40 {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(25));
    }
    cx.run_until_parked();
    support::draw(cx, window)
}

/// One service-backed screenshot: writes its PNG for `theme` into `dir`.
type Scenario = fn(&mut HeadlessAppContext, &Path, &str) -> anyhow::Result<()>;

const SCENARIOS: &[Scenario] = &[
    connecting,
    reconnecting,
    demo_start,
    demo_menu,
    demo_remove,
    demo_unsaved,
    demo_ignored,
    create_project_menu,
];

#[test]
#[ignore = "writes PNG screenshots; run with -- --ignored"]
fn service_screenshots() -> anyhow::Result<()> {
    let Some((mut cx, _platform)) = support::headless_context(Arc::new(Assets)) else {
        return Ok(());
    };
    cx.update(|app| massorca_ui::init(Appearance::Dark, app))?;
    cx.update(shell::bind_keys);
    support::assert_geist_loaded(&cx)?;
    let dir = support::output_dir()?;
    for (theme, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        cx.update(|app| Theme::set(appearance, app));
        for scenario in SCENARIOS {
            scenario(&mut cx, &dir, theme)?;
        }
    }
    Ok(())
}

/// A private home below a temporary folder; the temporary folder itself may be shared with other users (ADR 0073).
struct TempHome {
    _temp: TempDir,
    path: PathBuf,
}

impl TempHome {
    fn path(&self) -> &Path {
        &self.path
    }
}

fn temp_home() -> anyhow::Result<TempHome> {
    let temp = TempDir::new()?;
    let path = temp.path().join("home");
    massorca_profile::create_home(&path)?;
    Ok(TempHome { _temp: temp, path })
}

/// A temporary home served by a running service, with the project "demo" and its workspace
/// "fix-login", a worktree of a repository with one commit.
struct Demo {
    home: TempHome,
    service: LocalService,
    workspace: Workspace,
}

fn start_demo() -> anyhow::Result<Demo> {
    let home = temp_home()?;
    let repo_dir = home.path().join("demo");
    repo(&repo_dir)?;
    let service = LocalService::start(profile(home.path())?)?;
    let workspace = block_on(add_project_and_workspace(
        &profile(home.path())?,
        &repo_dir,
        "fix-login",
    ))??;
    Ok(Demo {
        home,
        service,
        workspace,
    })
}

/// Opens a shell that follows the service of `home`, and the handle that reports its link.
fn open_following(
    cx: &mut HeadlessAppContext,
    home: &Path,
) -> anyhow::Result<(WindowHandle<Shell>, ServiceHandle)> {
    let source = ClientDataSource::start(profile(home)?, None)?;
    let link = source.handle();
    let window = cx.open_window(size(px(WIDTH), px(HEIGHT)), |window, cx| {
        cx.new(|cx| Shell::with_client(source, window, cx))
    })?;
    cx.simulate_window_scale_factor_change(window.into(), 1.0);
    Ok((window, link))
}

/// Runs the background work until `done` holds or `LIMIT` passes; returns whether it held.
fn wait_until(cx: &mut HeadlessAppContext, done: impl Fn(&mut HeadlessAppContext) -> bool) -> bool {
    let started = Instant::now();
    loop {
        cx.run_until_parked();
        if done(cx) {
            return true;
        }
        if started.elapsed() > LIMIT {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Lets the background work run for `span`, as a service answer needs a moment to reach the shell.
fn let_work_run(cx: &mut HeadlessAppContext, span: Duration) {
    let started = Instant::now();
    while started.elapsed() < span {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(25));
    }
    cx.run_until_parked();
}

/// Whether the shell lists a workspace called `name`.
fn lists_workspace(cx: &mut HeadlessAppContext, window: WindowHandle<Shell>, name: &str) -> bool {
    window
        .update(cx, |shell, _, _| {
            shell
                .model()
                .snapshot()
                .projects
                .iter()
                .flat_map(|project| &project.hosts)
                .flat_map(|host| &host.workspaces)
                .any(|workspace| workspace.name == name)
        })
        .unwrap_or(false)
}

fn shoot(
    cx: &mut HeadlessAppContext,
    window: WindowHandle<Shell>,
    dir: &Path,
    theme: &str,
    name: &str,
) -> anyhow::Result<()> {
    support::write_png(
        cx,
        window.into(),
        &dir.join(format!("shell-{theme}-{name}.png")),
    )
}

fn close(cx: &mut HeadlessAppContext, window: WindowHandle<Shell>) -> anyhow::Result<()> {
    cx.update_window(window.into(), |_, window, _| window.remove_window())
}

/// A shell following the demo service, with its workspace listed.
fn demo_shell(cx: &mut HeadlessAppContext, demo: &Demo) -> anyhow::Result<WindowHandle<Shell>> {
    let (window, _link) = open_following(cx, demo.home.path())?;
    anyhow::ensure!(
        wait_until(cx, |cx| lists_workspace(cx, window, "fix-login")),
        "the workspace never reached the shell"
    );
    Ok(window)
}

#[cfg(unix)]
fn connecting(cx: &mut HeadlessAppContext, dir: &Path, theme: &str) -> anyhow::Result<()> {
    let home = TempDir::new()?;
    let profile = profile(home.path())?;
    std::fs::create_dir_all(profile.dir())?;
    // A listener that never answers: the bridge's first attempt connects and waits for a welcome.
    let _listener = std::os::unix::net::UnixListener::bind(profile.socket_path())?;
    let (window, _link) = open_following(cx, home.path())?;
    let_work_run(cx, Duration::from_millis(300));
    shoot(cx, window, dir, theme, "notice-connecting")?;
    close(cx, window)
}

#[cfg(not(unix))]
fn connecting(_: &mut HeadlessAppContext, _: &Path, _: &str) -> anyhow::Result<()> {
    Ok(())
}

fn reconnecting(cx: &mut HeadlessAppContext, dir: &Path, theme: &str) -> anyhow::Result<()> {
    let home = TempDir::new()?;
    let service = LocalService::start(profile(home.path())?)?;
    let (window, link) = open_following(cx, home.path())?;
    anyhow::ensure!(
        wait_until(cx, |_| link.connection().is_connected()),
        "the shell never connected"
    );
    service.stop();
    anyhow::ensure!(
        wait_until(cx, |_| matches!(
            link.connection(),
            ConnectionState::Reconnecting { .. }
        )),
        "the shell never noticed the loss"
    );
    shoot(cx, window, dir, theme, "notice-reconnecting")?;
    close(cx, window)
}

fn demo_start(cx: &mut HeadlessAppContext, dir: &Path, theme: &str) -> anyhow::Result<()> {
    let demo = start_demo()?;
    let window = demo_shell(cx, &demo)?;
    click(cx, window.into(), WORKSPACE_ROW)?;
    shoot(cx, window, dir, theme, "start-workspace-demo")?;
    close(cx, window)?;
    demo.service.stop();
    Ok(())
}

fn demo_menu(cx: &mut HeadlessAppContext, dir: &Path, theme: &str) -> anyhow::Result<()> {
    let demo = start_demo()?;
    let window = demo_shell(cx, &demo)?;
    right_click(cx, window.into(), WORKSPACE_ROW)?;
    shoot(cx, window, dir, theme, "sidebar-row-menu")?;
    close(cx, window)?;
    demo.service.stop();
    Ok(())
}

fn demo_remove(cx: &mut HeadlessAppContext, dir: &Path, theme: &str) -> anyhow::Result<()> {
    let demo = start_demo()?;
    let window = demo_shell(cx, &demo)?;
    right_click(cx, window.into(), WORKSPACE_ROW)?;
    click(cx, window.into(), REMOVE_ITEM)?;
    shoot(cx, window, dir, theme, "remove-clean")?;
    close(cx, window)?;
    demo.service.stop();
    Ok(())
}

fn demo_unsaved(cx: &mut HeadlessAppContext, dir: &Path, theme: &str) -> anyhow::Result<()> {
    let demo = start_demo()?;
    std::fs::write(
        Path::new(&demo.workspace.path).join("notes.txt"),
        "unsaved\n",
    )?;
    let window = demo_shell(cx, &demo)?;
    right_click(cx, window.into(), WORKSPACE_ROW)?;
    click(cx, window.into(), REMOVE_ITEM)?;
    click(cx, window.into(), CONFIRM_REMOVE)?;
    let_work_run(cx, Duration::from_millis(1500));
    shoot(cx, window, dir, theme, "remove-unsaved")?;
    close(cx, window)?;
    demo.service.stop();
    Ok(())
}

fn demo_ignored(cx: &mut HeadlessAppContext, dir: &Path, theme: &str) -> anyhow::Result<()> {
    let demo = start_demo()?;
    std::fs::write(
        Path::new(&demo.workspace.path).join("debug.log"),
        "ignored\n",
    )?;
    let window = demo_shell(cx, &demo)?;
    right_click(cx, window.into(), WORKSPACE_ROW)?;
    click(cx, window.into(), REMOVE_ITEM)?;
    click(cx, window.into(), CONFIRM_REMOVE)?;
    let_work_run(cx, Duration::from_millis(1500));
    shoot(cx, window, dir, theme, "remove-ignored")?;
    close(cx, window)?;
    demo.service.stop();
    Ok(())
}

fn create_project_menu(cx: &mut HeadlessAppContext, dir: &Path, theme: &str) -> anyhow::Result<()> {
    let demo = start_demo()?;
    let window = demo_shell(cx, &demo)?;
    click(cx, window.into(), CREATE_BUTTON)?;
    click(cx, window.into(), CHOOSE_PROJECT)?;
    shoot(cx, window, dir, theme, "create-project-menu")?;
    close(cx, window)?;
    demo.service.stop();
    Ok(())
}
