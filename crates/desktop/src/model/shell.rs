//! The view models the shell renders from (decision 0023). A `DataSource`
//! fills them; views never read anything else.

use super::preflight::PreflightNotice;

/// An agent the app can run. Mapped to `massorca_ui` icons by the views.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Agent {
    Claude,
    Codex,
    Antigravity,
    GentleShell,
    Gemini,
    OpenCode,
    Cursor,
    /// A kind the desktop has no mark for, such as one the profile declares.
    Unknown,
}

/// The six agent states (P30).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentState {
    Running,
    Waiting,
    Idle,
    Error,
    Unreachable,
    Done,
}

impl AgentState {}

/// Whether the app can reach a host right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostReach {
    Connected,
    /// Unreachable since this many minutes (honest state: show the age).
    Unreachable {
        minutes: u32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionRow {
    pub id: String,
    pub title: String,
    pub agent: Agent,
    pub state: AgentState,
    /// The workspace the session runs in. It shows in the row's tooltip, never as a row (A97).
    pub workspace_id: String,
    /// The current or last run's terminal, which the Work panel shows; None for a chat session.
    pub terminal_id: Option<String>,
    /// The branch of the session's worktree; None for a plain folder.
    pub branch: Option<String>,
    /// The worktree's path, or the folder's path.
    pub path: Option<String>,
    /// Where a child session runs: "Current worktree", or the branch of its own worktree. None for a top session.
    pub place: Option<String>,
    /// A child that runs in another worktree than its parent's; its row shows a branch icon (WS-35).
    pub own_worktree: bool,
    /// Whether the row offers to bring this child back: it has finished and has not been brought back yet.
    pub can_bring_back: bool,
    /// The agent's latest `waiting` or `done` has not been marked seen (WS-33); never folded.
    pub unread: bool,
    /// The session is archived (decision 0163): the Sidebar and the palette leave it out until Show archived is on.
    pub archived: bool,
    /// When the agent last reported activity (`activity.at_ms`), in ms since the Unix epoch; None before its first
    /// report. The palette shows how long ago (CommandPalette, A13).
    pub last_activity_ms: Option<i64>,
    /// The agent's name as its kind lists it ("Claude"), else the kind's id; the tooltip names the agent with it.
    pub agent_name: String,
    /// The model's label as the picker lists it ("Opus 5.5"), else the id the service sent; None when none was sent.
    pub model_label: Option<String>,
    /// The start of the session's last message, one line in the Sessions tab (decision 0168); None when none was sent.
    pub preview: Option<String>,
    /// Child sessions, shown indented under the parent (A83 to A85).
    pub children: Vec<SessionRow>,
}

/// A workspace with no session yet, drawn as one session row with the idle glyph until its first session replaces
/// it (A97).
#[derive(Clone, Debug, PartialEq)]
pub struct PlaceholderRow {
    pub workspace_id: String,
    /// The branch of the workspace's worktree, or the folder's name for a plain folder.
    pub title: String,
    /// The chosen agent's mark, else the configured default's, else `Agent::Unknown` (a neutral glyph).
    pub agent: Agent,
    pub branch: Option<String>,
    /// The worktree's path, or the folder's path.
    pub path: Option<String>,
    /// The project's own checkout, registered in place (`workspace-in-place/1`), which the row marks.
    pub in_place: bool,
    /// Whether the workspace is archived (decision 0187): hidden until Show archived is on, then dimmed.
    pub archived: bool,
    /// Whether the workspace is pinned (decision 0187): shown with a badge, without reordering rows.
    pub pinned: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceRow {
    pub id: String,
    pub name: String,
    pub branch: Option<String>,
    /// Label colour, one of the six usage colours (1 to 6), never a status colour (P29).
    pub usage_slot: u8,
    /// Whether the workspace is archived (decision 0187): hidden in the Sidebar until Show archived is on.
    pub archived: bool,
    /// Whether the workspace is pinned (decision 0187): shown with a badge, without reordering rows.
    pub pinned: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HostGroup {
    pub name: String,
    pub reach: HostReach,
    /// The workspaces the host has, for the palette. The Sidebar lists none of them (A97).
    pub workspaces: Vec<WorkspaceRow>,
    /// The top sessions the host runs, oldest first, each with its children below it (A97).
    pub sessions: Vec<SessionRow>,
    /// The workspaces with no session yet, listed after the sessions where the first one will appear (A97).
    pub placeholders: Vec<PlaceholderRow>,
}

/// A project is the top level of the Sidebar, with one host row per host (A10).
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectGroup {
    pub id: String,
    pub name: String,
    /// What the project's row and pickers draw (decision 0091).
    pub icon: crate::model::project_icon::ProjectGlyph,
    /// The owner or org of the project's remote, drawn after its name (A10); None until the protocol carries one.
    pub owner: Option<String>,
    /// A folder that is not a Git repository: its row shows the No Git marker (WS-02).
    pub plain_folder: bool,
    pub hosts: Vec<HostGroup>,
}

/// What the shell knows about one provider's usage (D-SH-15, UsageRing.md states).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsageStatus {
    /// The percentage left in the window that draws the ring, 0 to 100 (A106).
    Percent(u8),
    /// The account's own limit is not reported, though windows came back: track only, with no dot (A106).
    TokensOnly,
    /// Asked for and not back yet.
    Loading,
    /// The provider reports no usage.
    NotReported,
    /// The usage cannot be had.
    Unavailable,
    /// The account has no usable sign-in: track only, named "Claude signed out", and the popover asks it to sign in.
    SignedOut,
    /// The last read failed (A103). `last` is the percentage left of the windows the service still keeps, when it keeps any.
    Failed { last: Option<u8> },
    /// The sign-in is refreshing by the agent's own CLI (A114). `last` is the percentage left of the windows the service
    /// still keeps, when it keeps any: the ring keeps its arc and the popover its bars.
    Refreshing { last: Option<u8> },
    /// The agent is too old to report usage: track only, with no dot, and the popover says to update it (A118).
    UpdateRequired,
    /// The gateway refused the API key the host reads with, so usage cannot be read (A116).
    KeyRefused,
    /// The service does not report usage (`usage/1`), so it needs a newer MassOrca.
    NeedsNewerService,
}

impl UsageStatus {
    /// The line the usage popover leads with. `None` while loading, when a skeleton shows.
    pub fn headline(self) -> Option<String> {
        match self {
            Self::Percent(left) => Some(format!("{left}% left")),
            Self::TokensOnly => Some("Limits were not reported, so only token counts show.".into()),
            Self::Loading => None,
            Self::NotReported => Some("Usage not reported".into()),
            Self::Unavailable => Some("Usage unavailable".into()),
            Self::SignedOut => Some("Signed out".into()),
            Self::Failed { .. } => Some("Usage could not be read".into()),
            Self::Refreshing { .. } => Some("Refreshing sign-in".into()),
            Self::UpdateRequired => Some("This version can't report usage".into()),
            Self::KeyRefused => {
                Some("The gateway refused the API key, so usage can't be read.".into())
            }
            Self::NeedsNewerService => Some("Usage unavailable".into()),
        }
    }
}

/// Usage of one provider, for the rail rings (D-SH-15).
#[derive(Clone, Debug, PartialEq)]
pub struct UsageModel {
    pub agent: Agent,
    /// The arc colour slot, 1 to 6, that the core assigns in order of first use.
    pub slot: u8,
    pub status: UsageStatus,
    /// Time until the window resets, such as "2 days". Empty when the provider does not say.
    pub resets_in: String,
    /// The account's label, such as "work"; empty for a ring that is not an account.
    pub label: String,
    /// The account the ring reads, which a refresh names; `None` for a ring that is not an account.
    pub account: Option<UsageAccount>,
    /// The plan the vendor reports, with its first letter capital, such as "Plus"; `None` when it reports none.
    pub plan: Option<String>,
    /// The reset credits the account can still spend (Codex); `None` when the count is not known.
    pub reset_credits: Option<u32>,
    /// The money the account can spend past its windows, when the vendor reports it.
    pub extra: Option<UsageExtra>,
    /// The limit windows the account reports, in the order the popover draws them.
    pub windows: Vec<UsageWindowLine>,
    /// How long ago the account was read, such as "3 min ago"; empty when it was never read.
    pub read_text: String,
    /// The counts a tokens-only ring names, such as "297k tokens this week"; `None` when no window counts tokens (A106).
    pub ring_tokens: Option<String>,
    /// The headline model a Gentle Shell ring reads, as the gateway names it, such as "GLM-4.6"; `None` for other rings (A116).
    pub ring_model: Option<String>,
    /// When that model's window resets, as the ring name says it: "resets December 1" or "resets in 3 days" (A116).
    pub ring_reset: Option<String>,
    /// The 5-hour window's percentage left, which draws the inner arc of a double ring; `None` for a single ring.
    pub ring_inner: Option<u8>,
    /// Why the last read failed; the ring then holds no numbers.
    pub error: Option<String>,
}

/// The account a usage ring reads, by agent kind and account id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageAccount {
    pub kind: String,
    pub account: String,
}

/// The value of a window that reports neither a percentage nor a token count.
pub const WINDOW_NOT_REPORTED: &str = "Not reported";

/// One limit window of an account, as the usage popover lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageWindowLine {
    /// The window's name, such as "5-hour window", "Weekly, Fable" or a named bucket.
    pub title: String,
    /// What the window holds at its trailing edge: "38% left", "Limit reached", or "297k tokens" (A106).
    pub value: String,
    /// When the window resets, such as "Resets in 2 h 10 min"; empty when unknown.
    pub resets: String,
    /// The percentage left, from 0 to 100; `None` when the window reports only tokens.
    pub left: Option<u8>,
    /// Nothing is left: the limit is reached (A106).
    pub reached: bool,
}

/// Money past an account's windows: the amount as the popover writes it, and the share of the spend limit used when a
/// limit is known.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageExtra {
    /// The amount, such as "$12.40 of $50", "$8 balance" or "1,200 credits".
    pub amount: String,
    /// The share of the spend limit used, from 0 to 1; `None` when no limit is known.
    pub fraction: Option<f32>,
}

impl UsageModel {
    /// A ring with its status and no account details, which the sample data and the placeholders use.
    pub fn new(agent: Agent, slot: u8, status: UsageStatus, resets_in: String) -> Self {
        Self {
            agent,
            slot,
            status,
            resets_in,
            label: String::new(),
            account: None,
            plan: None,
            reset_credits: None,
            extra: None,
            ring_tokens: None,
            ring_model: None,
            ring_reset: None,
            ring_inner: None,
            windows: Vec::new(),
            read_text: String::new(),
            error: None,
        }
    }
}

/// Breakdown of active agent runs between Workspaces and background Bot Teams / team-room sessions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AgentRunBreakdown {
    pub workspaces_waiting: u32,
    pub workspaces_running: u32,
    pub bot_teams_waiting: u32,
    pub bot_teams_running: u32,
}

impl AgentRunBreakdown {
    /// Derives a Workspaces-only breakdown from a `StatusBarModel` when no live store breakdown is available.
    pub fn from_status(status: &StatusBarModel) -> Self {
        Self {
            workspaces_waiting: status.waiting,
            workspaces_running: status.running,
            bot_teams_waiting: 0,
            bot_teams_running: 0,
        }
    }
}

/// The Status bar items (D-SH-05). Memory and ports are `None` when no source reports them: their
/// items are then hidden rather than shown with a placeholder.
#[derive(Clone, Debug, PartialEq)]
pub struct StatusBarModel {
    pub waiting: u32,
    pub running: u32,
    pub memory: Option<String>,
    pub terminals: u32,
    pub ports: Option<u32>,
    pub hosts_total: u32,
    pub hosts_unreachable: u32,
}

impl StatusBarModel {
    pub fn agents_text(&self) -> String {
        self.agents_text_with(AgentRunBreakdown::from_status(self))
    }

    /// Status bar label distinguishing Workspaces runs from background Bot Teams / team-room runs.
    pub fn agents_text_with(&self, breakdown: AgentRunBreakdown) -> String {
        let has_teams = breakdown.bot_teams_waiting > 0 || breakdown.bot_teams_running > 0;
        if !has_teams {
            return match (breakdown.workspaces_waiting, breakdown.workspaces_running) {
                (0, 0) => "Agents: idle".into(),
                (0, r) => format!("{r} running"),
                (w, _) => format!("{w} waiting for you"),
            };
        }
        let team_suffix = if breakdown.bot_teams_waiting > 0 {
            format!("{} team waiting", breakdown.bot_teams_waiting)
        } else {
            format!("{} team", breakdown.bot_teams_running)
        };
        match (breakdown.workspaces_waiting, breakdown.workspaces_running) {
            (0, 0) if breakdown.bot_teams_waiting > 0 => {
                format!("{} team waiting for you", breakdown.bot_teams_waiting)
            }
            (0, 0) => format!("{} team running", breakdown.bot_teams_running),
            (0, r) => format!("{r} running · {team_suffix}"),
            (w, _) => format!("{w} waiting for you · {team_suffix}"),
        }
    }

    /// The Memory item carries its label, as sh-empty-app draws it: "Memory 1.22 GB".
    pub fn memory_text(&self) -> Option<String> {
        self.memory
            .as_ref()
            .map(|memory| format!("Memory {memory}"))
    }

    /// The Bot Teams copy of the terminals item: a count, as bt-board draws it.
    pub fn bot_teams_terminals_text(&self) -> String {
        format!("Terminals {}", self.terminals)
    }

    /// The Bot Teams copy of the ports item: a count, as bt-board draws it.
    pub fn bot_teams_ports_text(&self) -> Option<String> {
        self.ports.map(|ports| format!("Ports {ports}"))
    }

    /// The Bot Teams copy of the hosts item: only the unreachable hosts are named, as bt-board draws it.
    pub fn bot_teams_hosts_text(&self) -> String {
        if self.hosts_unreachable == 0 {
            return self.hosts_text();
        }
        let noun = if self.hosts_unreachable == 1 {
            "host"
        } else {
            "hosts"
        };
        format!("{} {noun} unreachable", self.hosts_unreachable)
    }

    pub fn terminals_text(&self) -> String {
        plural(self.terminals, "terminal", "No terminals")
    }

    pub fn ports_text(&self) -> Option<String> {
        self.ports.map(|ports| plural(ports, "port", "No ports"))
    }

    /// The agents item's tooltip, with the running count spelled out (D-SH-05).
    pub fn agents_tooltip(&self) -> String {
        self.agents_tooltip_with(AgentRunBreakdown::from_status(self))
    }

    /// Status bar tooltip spelling out Workspaces vs Bot Teams session counts.
    pub fn agents_tooltip_with(&self, breakdown: AgentRunBreakdown) -> String {
        let has_teams = breakdown.bot_teams_waiting > 0 || breakdown.bot_teams_running > 0;
        if !has_teams {
            return match (breakdown.workspaces_waiting, breakdown.workspaces_running) {
                (0, 0) => "Agents: idle".into(),
                (0, r) => format!("Agents: {r} running"),
                (w, 0) => format!("Agents: {w} waiting for you"),
                (w, r) => format!("Agents: {w} waiting for you, {r} running"),
            };
        }
        let ws = format_scope_counts(breakdown.workspaces_waiting, breakdown.workspaces_running);
        let teams = format_scope_counts(breakdown.bot_teams_waiting, breakdown.bot_teams_running);
        format!("Workspaces: {ws} · Bot Teams: {teams}")
    }

    /// The hosts item's tooltip, which names the disconnected count.
    pub fn hosts_tooltip(&self) -> String {
        if self.hosts_unreachable > 0 {
            format!(
                "Hosts: {} connected, {} disconnected",
                self.hosts_total.saturating_sub(self.hosts_unreachable),
                self.hosts_unreachable
            )
        } else {
            format!("Hosts: {} connected", self.hosts_total)
        }
    }

    pub fn hosts_text(&self) -> String {
        if self.hosts_unreachable > 0 {
            format!(
                "{} of {} hosts unreachable",
                self.hosts_unreachable, self.hosts_total
            )
        } else {
            plural(self.hosts_total, "host", "No hosts")
        }
    }
}

fn plural(n: u32, word: &str, none: &str) -> String {
    match n {
        0 => none.into(),
        1 => format!("1 {word}"),
        n => format!("{n} {word}s"),
    }
}

fn format_scope_counts(waiting: u32, running: u32) -> String {
    match (waiting, running) {
        (0, 0) => "idle".into(),
        (0, r) => format!("{r} running"),
        (w, 0) => format!("{w} waiting for you"),
        (w, r) => format!("{w} waiting for you, {r} running"),
    }
}

/// The session with this id, searched through every project, host, workspace and child.
pub fn find_session<'a>(projects: &'a [ProjectGroup], id: &str) -> Option<&'a SessionRow> {
    projects
        .iter()
        .flat_map(|project| &project.hosts)
        .flat_map(|host| &host.sessions)
        .find_map(|session| find_in(session, id))
}

fn find_in<'a>(session: &'a SessionRow, id: &str) -> Option<&'a SessionRow> {
    if session.id == id {
        return Some(session);
    }
    session.children.iter().find_map(|child| find_in(child, id))
}

/// How the link to the service looks, which sets the colour of its status item and notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceTone {
    Ok,
    Busy,
    Warning,
    Unreachable,
}

/// The Status bar's service item (decision 0028).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceStatus {
    pub tone: ServiceTone,
    pub text: String,
    pub tooltip: String,
}

/// The banner above the Canvas while the service is not connected (X-CN-01).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceNotice {
    pub tone: ServiceTone,
    pub message: String,
    /// The reason or the retry timer, behind the banner's Details.
    pub detail: Option<String>,
    /// Whether the banner offers "Retry now".
    pub retry: bool,
}

/// Everything the shell shows at one moment.
#[derive(Clone, Debug, PartialEq)]
pub struct ShellSnapshot {
    pub projects: Vec<ProjectGroup>,
    pub usage: Vec<UsageModel>,
    pub status: StatusBarModel,
    /// Title of the open session, if any.
    pub session_title: Option<String>,
    /// Id of the open session, which the Sidebar marks as selected.
    pub active_session: Option<String>,
    /// How many prototypes the Workspaces navigation counts (D-SH-01).
    pub prototypes: u32,
    /// How many Teamwork Decision Gates are currently awaiting resolution.
    pub teamwork_pending_gates: u32,
    /// The service link, when the data comes from a service. Sample data has none.
    pub service_status: Option<ServiceStatus>,
    pub service_notice: Option<ServiceNotice>,
    /// The startup preflight notice for git, when the service reports it missing or too old (PLAT-08).
    pub preflight: Option<PreflightNotice>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> StatusBarModel {
        StatusBarModel {
            waiting: 1,
            running: 2,
            memory: Some("1.22 GB".into()),
            terminals: 2,
            ports: Some(0),
            hosts_total: 2,
            hosts_unreachable: 0,
        }
    }

    #[test]
    fn find_session_reaches_child_sessions() {
        use crate::data::{DataSource, SampleDataSource};
        let snap = SampleDataSource.snapshot();
        assert_eq!(
            find_session(&snap.projects, "s1b").map(|s| s.title.as_str()),
            Some("Catalog tests")
        );
        assert!(find_session(&snap.projects, "missing").is_none());
    }

    #[test]
    fn status_tooltips_spell_out_the_counts() {
        let mut s = status();
        assert_eq!(s.agents_tooltip(), "Agents: 1 waiting for you, 2 running");
        assert_eq!(s.hosts_tooltip(), "Hosts: 2 connected");
        s.hosts_unreachable = 1;
        assert_eq!(s.hosts_tooltip(), "Hosts: 1 connected, 1 disconnected");
    }

    #[test]
    fn an_idle_agents_item_reads_agents_idle_as_the_shell_screen_does() {
        let mut s = status();
        s.waiting = 0;
        s.running = 0;
        assert_eq!(s.agents_text(), "Agents: idle");
        assert_eq!(s.agents_tooltip(), "Agents: idle");
    }

    #[test]
    fn the_memory_item_names_its_value() {
        assert_eq!(status().memory_text(), Some("Memory 1.22 GB".into()));
    }

    #[test]
    fn memory_and_ports_have_no_copy_without_a_source() {
        let mut s = status();
        s.memory = None;
        s.ports = None;
        assert_eq!(s.memory_text(), None);
        assert_eq!(s.ports_text(), None);
        assert_eq!(s.bot_teams_ports_text(), None);
    }

    #[test]
    fn bot_teams_copy_counts_terminals_ports_and_unreachable_hosts() {
        let mut s = status();
        s.terminals = 0;
        assert_eq!(s.bot_teams_terminals_text(), "Terminals 0");
        assert_eq!(s.bot_teams_ports_text(), Some("Ports 0".into()));
        s.terminals = 2;
        assert_eq!(s.bot_teams_terminals_text(), "Terminals 2");
        assert_eq!(s.bot_teams_hosts_text(), "2 hosts");
        s.hosts_unreachable = 1;
        assert_eq!(s.bot_teams_hosts_text(), "1 host unreachable");
        s.hosts_unreachable = 2;
        assert_eq!(s.bot_teams_hosts_text(), "2 hosts unreachable");
    }

    #[test]
    fn status_bar_copy_matches_the_shell_screen() {
        let mut s = status();
        assert_eq!(s.agents_text(), "1 waiting for you");
        assert_eq!(s.terminals_text(), "2 terminals");
        assert_eq!(s.ports_text(), Some("No ports".into()));
        assert_eq!(s.hosts_text(), "2 hosts");
        s.hosts_unreachable = 1;
        assert_eq!(s.hosts_text(), "1 of 2 hosts unreachable");
        s.waiting = 0;
        assert_eq!(s.agents_text(), "2 running");
    }

    #[test]
    fn breakdown_distinguishes_workspaces_and_bot_teams_runs() {
        let s = status();
        let hidden_team_only = AgentRunBreakdown {
            workspaces_waiting: 0,
            workspaces_running: 0,
            bot_teams_waiting: 0,
            bot_teams_running: 1,
        };
        assert_eq!(s.agents_text_with(hidden_team_only), "1 team running");
        assert_eq!(
            s.agents_tooltip_with(hidden_team_only),
            "Workspaces: idle · Bot Teams: 1 running"
        );

        let mixed = AgentRunBreakdown {
            workspaces_waiting: 0,
            workspaces_running: 2,
            bot_teams_waiting: 0,
            bot_teams_running: 1,
        };
        assert_eq!(s.agents_text_with(mixed), "2 running · 1 team");
        assert_eq!(
            s.agents_tooltip_with(mixed),
            "Workspaces: 2 running · Bot Teams: 1 running"
        );

        let team_waiting = AgentRunBreakdown {
            workspaces_waiting: 1,
            workspaces_running: 0,
            bot_teams_waiting: 2,
            bot_teams_running: 0,
        };
        assert_eq!(
            s.agents_text_with(team_waiting),
            "1 waiting for you · 2 team waiting"
        );
        assert_eq!(
            s.agents_tooltip_with(team_waiting),
            "Workspaces: 1 waiting for you · Bot Teams: 2 waiting for you"
        );
    }

    #[test]
    fn usage_copy_follows_the_ring_states() {
        assert_eq!(
            UsageStatus::Percent(62).headline().as_deref(),
            Some("62% left")
        );
        assert_eq!(UsageStatus::Loading.headline(), None);
        assert_eq!(
            UsageStatus::NotReported.headline().as_deref(),
            Some("Usage not reported")
        );
        assert_eq!(
            UsageStatus::TokensOnly.headline().as_deref(),
            Some("Limits were not reported, so only token counts show.")
        );
        assert_eq!(
            UsageStatus::Unavailable.headline().as_deref(),
            Some("Usage unavailable")
        );
        assert_eq!(
            UsageStatus::Failed { last: None }.headline().as_deref(),
            Some("Usage could not be read")
        );
        assert_eq!(
            UsageStatus::NeedsNewerService.headline().as_deref(),
            Some("Usage unavailable")
        );
        assert_eq!(
            UsageStatus::Refreshing { last: Some(38) }
                .headline()
                .as_deref(),
            Some("Refreshing sign-in")
        );
        assert_eq!(
            UsageStatus::UpdateRequired.headline().as_deref(),
            Some("This version can't report usage")
        );
    }

    #[test]
    fn gateway_key_refused_headline_says_the_gateway_refused_the_key() {
        assert_eq!(
            UsageStatus::KeyRefused.headline().as_deref(),
            Some("The gateway refused the API key, so usage can't be read.")
        );
    }
}
