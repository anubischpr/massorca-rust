//! SessionSummaryCard: the cards of the Session summary column, in a fixed order, each shown only
//! when it holds information (docs/design/components/SessionSummaryCard.md). This part is the
//! model: which cards show, the value in each header, and the data behind them. The view draws
//! what the model says.

use crate::components::agent_status::{AgentState, AgentStatus, AgentStatusSize};
use crate::components::button::{Button, ButtonSize, ButtonVariant};
use crate::components::delegation_tree::{
    DelegationNode, DelegationTree, TreeAction, TreeVariant, counts,
};
use crate::components::diff_view::file_icon;
use crate::components::plan_view::{Plan, PlanAction, PlanVariant, PlanView, StepStatus};
use crate::components::switch::ease;
use crate::components::tooltip::{Tooltip, tooltip_view};
use crate::icon::{Icon, IconName, IconSize};
use crate::style::{FocusRing, StateFill, Surface};
use crate::theme::{ActiveTheme, TextStyled, box_shadows};
use crate::tokens::{
    Color, DURATION_CARD_INSERT, DURATION_TOOLTIP_DELAY, EASE_ENTER, Palette, RADIUS_LG, RADIUS_MD,
    RADIUS_SM, SIZE_CONTROL_DEFAULT, SIZE_PROGRESS_HEIGHT, SPACE_1, SPACE_2, SPACE_3, TYPE_BODY_SM,
    TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_MONO_SM,
};
use gpui::prelude::FluentBuilder;
use gpui::{
    Animation, AnimationExt, AnyElement, App, Div, ElementId, Entity, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, RenderOnce, Role, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Window, div, px, relative,
};
use std::collections::HashSet;
use std::rc::Rc;

/// Rows a collapsed card shows at most.
pub const COLLAPSED_ROWS: usize = 6;

/// Maximum number of items previewed in a collapsed Results card.
pub const COLLAPSED_RESULTS_LIMIT: usize = 3;

/// The column's line while no card holds information (D-AG-27 States, empty).
pub const EMPTY_TEXT: &str = "Nothing to summarise yet.";

/// The subtitle of the expanded Results card.
pub const RESULTS_SUBTITLE: &str =
    "URLs of the environment, file changes and visuals recorded in this chat.";

/// The note shown for a remote URL when the Results card is expanded.
const REMOTE_HOST_HINT: &str =
    "This URL is on the remote host. Forward its port to open it on this PC.";

/// The cards of the column, in the order it shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CardKind {
    Environment,
    Plan,
    Checklist,
    Context,
    Results,
    ChildSessions,
    Subagents,
    Connectors,
    BackgroundTasks,
    QaServers,
}

impl CardKind {
    /// Every core card, in the fixed order.
    pub const ALL: [CardKind; 10] = [
        CardKind::Environment,
        CardKind::Plan,
        CardKind::Checklist,
        CardKind::Context,
        CardKind::Results,
        CardKind::ChildSessions,
        CardKind::Subagents,
        CardKind::Connectors,
        CardKind::BackgroundTasks,
        CardKind::QaServers,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Environment => "Environment",
            Self::Plan => "Plan",
            Self::Checklist => "Checklist",
            Self::Context => "Context",
            Self::Results => "Results",
            Self::ChildSessions => "Child sessions",
            Self::Subagents => "Subagents",
            Self::Connectors => "Connectors",
            Self::BackgroundTasks => "Background tasks",
            Self::QaServers => "QA servers",
        }
    }

    /// The icon on the left of the title (A23).
    pub fn icon(self) -> IconName {
        match self {
            Self::Environment => IconName::Server,
            Self::Plan => IconName::List,
            Self::Checklist => IconName::ListChecks,
            Self::Context => IconName::Gauge,
            Self::Results => IconName::WandSparkles,
            Self::ChildSessions => IconName::GitBranch,
            Self::Subagents => IconName::Users,
            Self::Connectors => IconName::Plug,
            Self::BackgroundTasks => IconName::LoaderCircle,
            Self::QaServers => IconName::Globe,
        }
    }

    /// Whether the host feeds the card, so the card dims while the host cannot be reached.
    pub fn host_fed(self) -> bool {
        !matches!(
            self,
            Self::Plan | Self::Checklist | Self::Context | Self::Results
        )
    }
}

/// The environment card: the host and the repository the session runs in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Environment {
    pub host: SharedString,
    pub host_state: AgentState,
    /// When the host was last seen, such as "5 min ago", while it cannot be reached.
    pub last_known: Option<SharedString>,
    pub account: Option<SharedString>,
    pub repository: Option<SharedString>,
    pub branch: Option<SharedString>,
    pub pipeline: Option<SharedString>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChecklistItem {
    pub text: SharedString,
    pub done: bool,
}

/// Context in use: the tokens used out of the total.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextUse {
    pub used: u64,
    pub total: u64,
}

impl ContextUse {
    /// The share used, from 0 to 1 (above 1 once the total is exceeded).
    pub fn fraction(self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            self.used as f32 / self.total as f32
        }
    }

    /// The whole percent in the header.
    pub fn percent(self) -> u32 {
        (self.fraction() * 100.0).round() as u32
    }
}

/// One item of the Results card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResultItem {
    /// A URL on the environment; `remote` when it is on the remote host and cannot open here.
    Url { url: SharedString, remote: bool },
    /// A file the session changed; it opens as a Work panel tab.
    File { path: SharedString },
    /// An artifact, with its kind.
    Artifact {
        name: SharedString,
        kind: SharedString,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subagent {
    pub name: SharedString,
    pub task: SharedString,
    pub state: AgentState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connector {
    pub name: SharedString,
    pub connected: bool,
    pub reason: Option<SharedString>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackgroundTask {
    pub name: SharedString,
    pub state: AgentState,
    pub duration: Option<SharedString>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QaServer {
    pub name: SharedString,
    pub port: u16,
    pub url: SharedString,
    pub state: AgentState,
}

/// What the session reports, as the Session summary shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionSummary {
    pub environment: Option<Environment>,
    pub plan: Option<Plan>,
    pub checklist: Vec<ChecklistItem>,
    pub context: Option<ContextUse>,
    pub results: Vec<ResultItem>,
    pub child_sessions: Vec<DelegationNode>,
    pub subagents: Vec<Subagent>,
    pub connectors: Vec<Connector>,
    pub background: Vec<BackgroundTask>,
    pub qa_servers: Vec<QaServer>,
    /// The host cannot be reached: host-fed cards keep their last values and dim.
    pub stale: bool,
}

impl SessionSummary {
    /// Whether a card holds information. A card without it is never drawn (A35).
    pub fn has(&self, kind: CardKind) -> bool {
        match kind {
            CardKind::Environment => self.environment.is_some(),
            CardKind::Plan => self
                .plan
                .as_ref()
                .is_some_and(|plan| !plan.steps.is_empty() || plan.document.is_some()),
            CardKind::Checklist => !self.checklist.is_empty(),
            CardKind::Context => self.context.is_some(),
            CardKind::Results => !self.results.is_empty(),
            CardKind::ChildSessions => !self.child_sessions.is_empty(),
            CardKind::Subagents => !self.subagents.is_empty(),
            CardKind::Connectors => !self.connectors.is_empty(),
            CardKind::BackgroundTasks => !self.background.is_empty(),
            CardKind::QaServers => !self.qa_servers.is_empty(),
        }
    }

    /// The cards that show, in the fixed order.
    pub fn visible(&self) -> Vec<CardKind> {
        CardKind::ALL
            .into_iter()
            .filter(|kind| self.has(*kind))
            .collect()
    }

    /// The Environment header's glyph and text: the host with its status, or, while the host
    /// cannot be reached, the unreachable glyph and "Last known state, 5 min ago".
    pub fn environment_value(&self) -> Option<(AgentState, String)> {
        let env = self.environment.as_ref()?;
        Some(match (self.stale, &env.last_known) {
            (true, Some(age)) => (AgentState::Unreachable, format!("Last known state, {age}")),
            (true, None) => (AgentState::Unreachable, env.host.to_string()),
            (false, _) => (env.host_state, env.host.to_string()),
        })
    }

    /// The value at the right of a header: "VPS", "3 of 7", "35%", "2 reported" and so on.
    pub fn value(&self, kind: CardKind) -> Option<String> {
        match kind {
            CardKind::Environment => self.environment.as_ref().map(|env| env.host.to_string()),
            CardKind::Plan => self
                .plan
                .as_ref()
                .filter(|plan| !plan.steps.is_empty())
                .map(|plan| {
                    let (done, total) = plan.progress();
                    format!("{done} of {total}")
                }),
            CardKind::Checklist => self.has(kind).then(|| {
                let done = self.checklist.iter().filter(|item| item.done).count();
                format!("{done} of {}", self.checklist.len())
            }),
            CardKind::Context => self
                .context
                .map(|context| format!("{}%", context.percent())),
            CardKind::Results => self
                .has(kind)
                .then(|| format!("{} reported", self.results.len())),
            // Every node counts, the workers under a child too, so a folded card still shows the work going on.
            CardKind::ChildSessions => self.has(kind).then(|| {
                let totals = counts(&self.child_sessions);
                format!("{} · {} working", totals.agents, totals.running)
            }),
            CardKind::Subagents => self.has(kind).then(|| {
                let running = self
                    .subagents
                    .iter()
                    .filter(|agent| agent.state == AgentState::Running)
                    .count();
                format!("{running} running")
            }),
            CardKind::Connectors => self.has(kind).then(|| {
                let connected = self.connectors.iter().filter(|link| link.connected).count();
                format!("{connected} connected")
            }),
            CardKind::BackgroundTasks => self.has(kind).then(|| {
                let running = self
                    .background
                    .iter()
                    .filter(|task| task.state == AgentState::Running)
                    .count();
                format!("{running} running")
            }),
            CardKind::QaServers => self
                .has(kind)
                .then(|| format!("{} detected", self.qa_servers.len())),
        }
    }
}

/// What the reader asked for. The owner keeps which cards are expanded and acts on the rest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SummaryAction {
    /// Expand or collapse a card.
    Toggle(CardKind),
    /// Open the plan as a Work panel tab.
    OpenPlan,
    /// Open a changed file in a Work panel tab.
    OpenFile(SharedString),
    /// Open an artifact in a Work panel tab.
    OpenArtifact(SharedString),
    /// Open a URL in the system browser.
    OpenUrl(SharedString),
    /// Copy a URL.
    CopyUrl(SharedString),
    /// An action from the child sessions tree.
    Tree(TreeAction),
    /// Stop a running background task at the given index in `SessionSummary.background`.
    StopBackgroundTask(usize),
}

/// Receives the actions of the Session summary cards.
pub type SummaryHandler = Rc<dyn Fn(SummaryAction, &mut Window, &mut App)>;

fn emit(
    handler: &Option<SummaryHandler>,
    action: SummaryAction,
    window: &mut Window,
    cx: &mut App,
) {
    if let Some(handler) = handler {
        handler(action, window, cx);
    }
}

/// A click listener that sends one action to the handler.
fn on(
    handler: &Option<SummaryHandler>,
    action: SummaryAction,
) -> impl Fn(&mut Window, &mut App) + 'static {
    let handler = handler.clone();
    move |window, cx| emit(&handler, action.clone(), window, cx)
}

/// One data row: an icon in the field's place and the text, truncated to one line, with a hover
/// tooltip revealing the full text.
fn data_row(
    id: impl Into<ElementId>,
    icon: Option<IconName>,
    text: impl Into<SharedString>,
    color: Color,
    p: &Palette,
) -> Stateful<Div> {
    let text = text.into();
    let tip = text.clone();
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .min_w_0()
        .text_style(TYPE_BODY_SM)
        .text_color(color)
        .when(!tip.is_empty(), |el| {
            el.tooltip(tooltip_view(Tooltip::new(tip)))
                .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
        })
        .children(icon.map(|icon| {
            Icon::new(icon)
                .size(IconSize::XSmall)
                .color(p.text.tertiary)
        }))
        .child(div().min_w_0().truncate().child(text))
}

/// A plan step as a line: its state glyph and text, with a hover tooltip for full step text.
fn step_line(
    id: impl Into<ElementId>,
    text: SharedString,
    status: StepStatus,
    color: Color,
) -> Stateful<Div> {
    let state = match status {
        StepStatus::Pending | StepStatus::Skipped => AgentState::Idle,
        StepStatus::InProgress => AgentState::Running,
        StepStatus::Done => AgentState::Done,
        StepStatus::Blocked => AgentState::Error,
    };
    let tip = text.clone();
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .min_w_0()
        .text_style(TYPE_BODY_SM)
        .text_color(color)
        .when(!tip.is_empty(), |el| {
            el.tooltip(tooltip_view(Tooltip::new(tip)))
                .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
        })
        .child(AgentStatus::new(state).size(AgentStatusSize::XSmall))
        .child(div().min_w_0().truncate().child(text))
}

/// Single-line preview extracted from a possibly multi-line background task command.
fn background_task_preview(command: &str) -> SharedString {
    command
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or(command.trim())
        .to_owned()
        .into()
}

/// Selects the items to preview when the Results card is collapsed: active deployed URLs when any
/// exist, otherwise the top `COLLAPSED_RESULTS_LIMIT` generated items, plus the hidden remainder.
fn collapsed_results_preview(results: &[ResultItem]) -> (Vec<(usize, &ResultItem)>, usize) {
    let urls: Vec<(usize, &ResultItem)> = results
        .iter()
        .enumerate()
        .filter(|(_, item)| matches!(item, ResultItem::Url { .. }))
        .take(COLLAPSED_RESULTS_LIMIT)
        .collect();
    let preview = if !urls.is_empty() {
        urls
    } else {
        results
            .iter()
            .enumerate()
            .take(COLLAPSED_RESULTS_LIMIT)
            .collect()
    };
    let hidden = results.len().saturating_sub(preview.len());
    (preview, hidden)
}

/// The rows of one card: its collapsed rows, or every row once it is expanded.
fn card_rows(
    kind: CardKind,
    summary: &SessionSummary,
    expanded: bool,
    expanded_bg: &Entity<HashSet<usize>>,
    expanded_bg_set: &HashSet<usize>,
    p: &Palette,
    handler: &Option<SummaryHandler>,
) -> Vec<AnyElement> {
    let text = if summary.stale && kind.host_fed() {
        p.text.tertiary
    } else {
        p.text.secondary
    };
    let mut rows: Vec<AnyElement> = Vec::new();
    match kind {
        CardKind::Environment => {
            if let Some(env) = &summary.environment {
                let fields = [
                    ("env-account", IconName::User, &env.account),
                    ("env-repo", IconName::Book, &env.repository),
                    ("env-branch", IconName::GitBranch, &env.branch),
                    ("env-pipeline", IconName::Workflow, &env.pipeline),
                ];
                rows.extend(fields.into_iter().filter_map(|(key, icon, value)| {
                    value
                        .clone()
                        .map(|value| data_row(key, Some(icon), value, text, p).into_any_element())
                }));
                if expanded {
                    rows.push(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .min_w_0()
                            .child(AgentStatus::new(env.host_state).size(AgentStatusSize::XSmall))
                            .child(data_row(
                                "env-host",
                                Some(IconName::Server),
                                env.host.clone(),
                                text,
                                p,
                            ))
                            .into_any_element(),
                    );
                    if let (true, Some(age)) = (summary.stale, &env.last_known) {
                        rows.push(
                            data_row(
                                "env-last-known",
                                None,
                                format!("Last known state, {age}"),
                                p.text.tertiary,
                                p,
                            )
                            .into_any_element(),
                        );
                    }
                }
            }
        }
        CardKind::Plan => {
            if let Some(plan) = &summary.plan {
                if expanded {
                    let plan_handler = handler.clone();
                    let view = PlanView::new("summary-plan", plan.clone())
                        .variant(PlanVariant::Card)
                        .on_action(move |action, window, cx| {
                            if action == PlanAction::Open {
                                emit(&plan_handler, SummaryAction::OpenPlan, window, cx);
                            }
                        });
                    rows.push(view.into_any_element());
                } else {
                    rows.extend(
                        [plan.current(), plan.next()]
                            .into_iter()
                            .flatten()
                            .filter_map(|path| plan.row_at(&path))
                            .enumerate()
                            .map(|(index, row)| {
                                step_line(("summary-plan-step", index), row.text, row.status, text)
                                    .into_any_element()
                            }),
                    );
                }
            }
        }
        CardKind::Checklist => {
            rows.extend(summary.checklist.iter().enumerate().map(|(index, item)| {
                let (icon, color) = if item.done {
                    (IconName::CircleCheck, p.status.success_fg)
                } else {
                    (IconName::Circle, p.text.tertiary)
                };
                let tip = item.text.clone();
                div()
                    .id(("summary-checklist", index))
                    .debug_selector(move || format!("summary-checklist-{index}"))
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .min_w_0()
                    .text_style(TYPE_BODY_SM)
                    .text_color(text)
                    .when(!tip.is_empty(), |el| {
                        el.tooltip(tooltip_view(Tooltip::new(tip)))
                            .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
                    })
                    .child(Icon::new(icon).size(IconSize::XSmall).color(color))
                    .child(div().min_w_0().truncate().child(item.text.clone()))
                    .into_any_element()
            }));
        }
        CardKind::Context => {
            if let Some(context) = summary.context {
                rows.push(
                    div()
                        .relative()
                        .w_full()
                        .h(px(SIZE_PROGRESS_HEIGHT))
                        .rounded_full()
                        .bg(p.progress.track)
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left_0()
                                .w(relative(context.fraction().min(1.0)))
                                .rounded_full()
                                .bg(p.accent.r#default),
                        )
                        .into_any_element(),
                );
                if expanded {
                    rows.push(
                        data_row(
                            "summary-context-tokens",
                            None,
                            format!("{} of {} tokens used", context.used, context.total),
                            text,
                            p,
                        )
                        .into_any_element(),
                    );
                }
            }
        }
        CardKind::Results => {
            let (visible_items, hidden): (Vec<(usize, &ResultItem)>, usize) = if expanded {
                rows.push(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child(RESULTS_SUBTITLE)
                        .into_any_element(),
                );
                (summary.results.iter().enumerate().collect(), 0)
            } else {
                collapsed_results_preview(&summary.results)
            };
            for (index, item) in visible_items {
                let element = match item {
                    ResultItem::Url { url, remote } => {
                        let (open, copy) = (
                            Button::new(("summary-open", index), "Open")
                                .variant(ButtonVariant::Secondary)
                                .size(ButtonSize::Compact)
                                .leading_icon(IconName::ExternalLink)
                                .disabled(*remote)
                                .on_click(on(handler, SummaryAction::OpenUrl(url.clone()))),
                            Button::new(("summary-copy", index), "Copy URL")
                                .variant(ButtonVariant::Secondary)
                                .size(ButtonSize::Compact)
                                .leading_icon(IconName::Copy)
                                .on_click(on(handler, SummaryAction::CopyUrl(url.clone()))),
                        );
                        let mut column = div()
                            .debug_selector(move || format!("summary-result-{index}"))
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_1))
                            .child(data_row(
                                ("summary-url", index),
                                Some(IconName::Globe),
                                url.clone(),
                                text,
                                p,
                            ))
                            .child(div().flex().gap(px(SPACE_2)).child(open).child(copy));
                        if expanded && *remote {
                            column = column.child(
                                div()
                                    .debug_selector(move || format!("summary-remote-hint-{index}"))
                                    .text_style(TYPE_CAPTION)
                                    .text_color(p.text.secondary)
                                    .child(REMOTE_HOST_HINT),
                            );
                        }
                        column.into_any_element()
                    }
                    ResultItem::File { path } => {
                        let file = handler.clone();
                        let path = path.clone();
                        let tip = path.clone();
                        div()
                            .id(("summary-file", index))
                            .debug_selector(move || format!("summary-result-{index}"))
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .min_w_0()
                            .cursor_pointer()
                            .when(!tip.is_empty(), |el| {
                                el.tooltip(tooltip_view(Tooltip::new(tip)))
                                    .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
                            })
                            .child(file_icon(&path, p))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_style(TYPE_MONO_SM)
                                    .text_color(p.accent.fg)
                                    .underline()
                                    .child(path.clone()),
                            )
                            .on_click(move |_, window, cx| {
                                emit(&file, SummaryAction::OpenFile(path.clone()), window, cx)
                            })
                            .into_any_element()
                    }
                    ResultItem::Artifact { name, kind } => {
                        let artifact = handler.clone();
                        let name = name.clone();
                        let tip = name.clone();
                        div()
                            .id(("summary-artifact", index))
                            .debug_selector(move || format!("summary-result-{index}"))
                            .cursor_pointer()
                            .when(!tip.is_empty(), |el| {
                                el.tooltip(tooltip_view(Tooltip::new(tip)))
                                    .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
                            })
                            .child(data_row(
                                ("summary-artifact-name", index),
                                Some(IconName::File),
                                name.clone(),
                                text,
                                p,
                            ))
                            .child(
                                div()
                                    .text_style(TYPE_CAPTION)
                                    .text_color(p.text.tertiary)
                                    .child(kind.clone()),
                            )
                            .on_click(move |_, window, cx| {
                                emit(
                                    &artifact,
                                    SummaryAction::OpenArtifact(name.clone()),
                                    window,
                                    cx,
                                )
                            })
                            .into_any_element()
                    }
                };
                rows.push(element);
            }
            if hidden > 0 {
                rows.push(
                    div()
                        .debug_selector(|| "summary-results-more".to_owned())
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child(format!("+{hidden} more"))
                        .into_any_element(),
                );
            }
        }
        CardKind::ChildSessions => {
            let tree_handler = handler.clone();
            let variant = if expanded {
                TreeVariant::Workspaces
            } else {
                TreeVariant::Card
            };
            rows.push(
                DelegationTree::new("summary-children", summary.child_sessions.clone())
                    .variant(variant)
                    .on_action(move |action, window, cx| {
                        emit(&tree_handler, SummaryAction::Tree(action), window, cx)
                    })
                    .into_any_element(),
            );
        }
        CardKind::Subagents => {
            rows.extend(summary.subagents.iter().enumerate().map(|(index, agent)| {
                let tip: SharedString = if agent.task.is_empty() {
                    agent.name.clone()
                } else {
                    format!("{}: {}", agent.name, agent.task).into()
                };
                div()
                    .id(("summary-subagent", index))
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .min_w_0()
                    .when(!tip.is_empty(), |el| {
                        el.tooltip(tooltip_view(Tooltip::new(tip)))
                            .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
                    })
                    .child(AgentStatus::new(agent.state).size(AgentStatusSize::XSmall))
                    .child(data_row(
                        ("summary-subagent-name", index),
                        None,
                        agent.name.clone(),
                        text,
                        p,
                    ))
                    .child(data_row(
                        ("summary-subagent-task", index),
                        None,
                        agent.task.clone(),
                        p.text.tertiary,
                        p,
                    ))
                    .into_any_element()
            }));
        }
        CardKind::Connectors => {
            rows.extend(summary.connectors.iter().enumerate().map(|(index, link)| {
                let state = if link.connected {
                    AgentState::Done
                } else {
                    AgentState::Error
                };
                let word = if link.connected {
                    "Connected"
                } else {
                    "Not connected"
                };
                let tip: SharedString = match &link.reason {
                    Some(reason) if !reason.is_empty() => {
                        format!("{} — {} ({})", link.name, word, reason).into()
                    }
                    _ => format!("{} — {}", link.name, word).into(),
                };
                let mut line = div()
                    .id(("summary-connector", index))
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .min_w_0()
                    .tooltip(tooltip_view(Tooltip::new(tip)))
                    .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
                    .child(AgentStatus::new(state).size(AgentStatusSize::XSmall))
                    .child(data_row(
                        ("summary-connector-name", index),
                        None,
                        link.name.clone(),
                        text,
                        p,
                    ))
                    .child(data_row(
                        ("summary-connector-word", index),
                        None,
                        word,
                        p.text.tertiary,
                        p,
                    ));
                if let (true, Some(reason)) = (expanded, &link.reason) {
                    line = line.child(data_row(
                        ("summary-connector-reason", index),
                        None,
                        reason.clone(),
                        p.status.danger_fg,
                        p,
                    ));
                }
                line.into_any_element()
            }));
        }
        CardKind::BackgroundTasks => {
            let mut ordered: Vec<(usize, &BackgroundTask)> =
                summary.background.iter().enumerate().collect();
            ordered.sort_by_key(|(_, task)| task.state != AgentState::Running);
            rows.extend(ordered.into_iter().map(|(index, task)| {
                let row_expanded = expanded || expanded_bg_set.contains(&index);
                let full_command = task.name.clone();
                let preview = background_task_preview(&full_command);
                let stop_button = (task.state == AgentState::Running).then(|| {
                    let stop_handler = handler.clone();
                    let danger_bg = p.status.danger_bg;
                    let danger_border = p.status.danger_border;
                    div()
                        .id(("summary-bg-stop", index))
                        .debug_selector(move || format!("summary-bg-stop-{index}"))
                        .role(Role::Button)
                        .aria_label("Stop background task")
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(20.0))
                        .rounded(px(RADIUS_SM))
                        .border_1()
                        .border_color(p.border.default)
                        .bg(p.surface.sunken)
                        .cursor_pointer()
                        .hover(move |s| s.bg(danger_bg).border_color(danger_border))
                        .tooltip(tooltip_view(Tooltip::new("Stop background task")))
                        .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            emit(
                                &stop_handler,
                                SummaryAction::StopBackgroundTask(index),
                                window,
                                cx,
                            );
                        })
                        .child(
                            Icon::new(IconName::Square)
                                .size(IconSize::XSmall)
                                .color(p.status.danger_fg),
                        )
                });
                let duration_el = task.duration.clone().map(|duration| {
                    div()
                        .flex_none()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child(duration)
                });
                let hover_fill = p.fill.hover_raised;
                let toggle_state = expanded_bg.clone();
                let mut row = div()
                    .id(("summary-bg-row", index))
                    .debug_selector(move || format!("summary-bg-row-{index}"))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .min_w_0()
                    .rounded(px(RADIUS_SM))
                    .when(!full_command.is_empty(), |el| {
                        el.tooltip(tooltip_view(Tooltip::new(full_command.clone())))
                            .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
                    });
                if !expanded {
                    row = row
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_fill))
                        .on_click(move |_, _, cx| {
                            toggle_state.update(cx, |set, cx| {
                                if !set.remove(&index) {
                                    set.insert(index);
                                }
                                cx.notify();
                            });
                        });
                }
                if row_expanded {
                    let mut top = div()
                        .flex()
                        .items_start()
                        .gap(px(SPACE_2))
                        .min_w_0()
                        .child(
                            div()
                                .flex_none()
                                .pt(px(3.0))
                                .child(AgentStatus::new(task.state).size(AgentStatusSize::XSmall)),
                        )
                        .child(
                            div()
                                .debug_selector(move || format!("summary-bg-full-{index}"))
                                .flex_1()
                                .min_w_0()
                                .px(px(SPACE_2))
                                .py(px(SPACE_1))
                                .rounded(px(RADIUS_MD))
                                .border_1()
                                .border_color(p.border.subtle)
                                .bg(p.surface.sunken)
                                .text_style(TYPE_MONO_SM)
                                .text_color(text)
                                .child(full_command),
                        );
                    if let Some(duration) = duration_el {
                        top = top.child(div().flex_none().pt(px(2.0)).child(duration));
                    }
                    if let Some(stop) = stop_button {
                        top = top.child(stop);
                    }
                    row = row.child(top);
                } else {
                    let mut line = div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .min_w_0()
                        .child(AgentStatus::new(task.state).size(AgentStatusSize::XSmall))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_style(TYPE_BODY_SM)
                                .text_color(text)
                                .child(preview),
                        );
                    if let Some(duration) = duration_el {
                        line = line.child(duration);
                    }
                    if let Some(stop) = stop_button {
                        line = line.child(stop);
                    }
                    row = row.child(line);
                }
                row.into_any_element()
            }));
        }
        CardKind::QaServers => {
            rows.extend(
                summary
                    .qa_servers
                    .iter()
                    .enumerate()
                    .map(|(index, server)| {
                        let tip: SharedString = format!("{} ({})", server.name, server.url).into();
                        let mut line = div()
                            .id(("summary-qa-server", index))
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .min_w_0()
                            .tooltip(tooltip_view(Tooltip::new(tip)))
                            .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
                            .child(AgentStatus::new(server.state).size(AgentStatusSize::XSmall))
                            .child(data_row(
                                ("summary-qa-name", index),
                                None,
                                server.name.clone(),
                                text,
                                p,
                            ))
                            .child(
                                div()
                                    .text_style(TYPE_MONO_SM)
                                    .text_color(p.text.tertiary)
                                    .child(format!(":{}", server.port)),
                            );
                        if expanded {
                            line = line.child(
                                div()
                                    .text_style(TYPE_MONO_SM)
                                    .text_color(text)
                                    .child(server.url.clone()),
                            );
                        }
                        line.into_any_element()
                    }),
            );
        }
    }
    if !expanded {
        rows.truncate(COLLAPSED_ROWS);
    }
    rows
}

/// One card of the Session summary: a header button with the title and value, and its rows.
#[derive(IntoElement)]
pub struct SessionSummaryCard {
    kind: CardKind,
    summary: Rc<SessionSummary>,
    expanded: bool,
    fresh: bool,
    on_action: Option<SummaryHandler>,
}

impl std::fmt::Debug for SessionSummaryCard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionSummaryCard")
            .field("kind", &self.kind)
            .field("expanded", &self.expanded)
            .finish()
    }
}

impl SessionSummaryCard {
    pub fn new(kind: CardKind, summary: Rc<SessionSummary>) -> Self {
        Self {
            kind,
            summary,
            expanded: false,
            fresh: false,
            on_action: None,
        }
    }

    /// Shows every row of the card (the header's chevron points down).
    pub fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = expanded;
        self
    }

    /// The card has just appeared: it plays the insert over `duration.card-insert`.
    pub fn fresh(mut self, fresh: bool) -> Self {
        self.fresh = fresh;
        self
    }

    pub fn on_action(
        mut self,
        listener: impl Fn(SummaryAction, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_action = Some(Rc::new(listener));
        self
    }
}

impl RenderOnce for SessionSummaryCard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let kind = self.kind;
        let id: ElementId = format!("summary-card-{}", kind.title()).into();
        let focus = window
            .use_keyed_state(id.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone()
            .tab_stop(true);
        let value = self.summary.value(kind);
        let env_value = (kind == CardKind::Environment)
            .then(|| self.summary.environment_value())
            .flatten();
        let dim = self.summary.stale && kind.host_fed();
        let title_color = if dim { p.text.tertiary } else { p.text.primary };
        let toggle = self.on_action.clone();
        let key_toggle = self.on_action.clone();
        let expanded = self.expanded;
        let header = div()
            .id((id.clone(), "header"))
            .role(Role::Button)
            .aria_label(match (&value, &env_value) {
                (Some(value), Some((_, shown))) if shown != value => {
                    format!("{}, {}, {}", kind.title(), value, shown)
                }
                (Some(value), _) => format!("{}, {}", kind.title(), value),
                (None, _) => kind.title().to_owned(),
            })
            .aria_expanded(expanded)
            .track_focus(&focus)
            .focus_ring(&theme)
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .h(px(SIZE_CONTROL_DEFAULT))
            .px(px(SPACE_1))
            .rounded(px(RADIUS_MD))
            .cursor_pointer()
            .state_fills(&theme, Surface::Raised)
            .on_click(move |_, window, cx| emit(&toggle, SummaryAction::Toggle(kind), window, cx))
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    emit(&key_toggle, SummaryAction::Toggle(kind), window, cx);
                }
            })
            .child(
                Icon::new(kind.icon())
                    .size(IconSize::Small)
                    .color(p.text.secondary),
            )
            .child(
                div()
                    .flex_none()
                    .text_style(TYPE_BODY_STRONG)
                    .text_color(title_color)
                    .child(kind.title()),
            )
            // The value takes the rest and truncates before the title does.
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(SPACE_1))
                    .text_style(TYPE_CAPTION)
                    .tabular_figures()
                    .text_color(p.text.secondary)
                    .children(
                        env_value.as_ref().map(|(state, _)| {
                            AgentStatus::new(*state).size(AgentStatusSize::XSmall)
                        }),
                    )
                    .children(
                        env_value
                            .map(|(_, text)| text)
                            .or(value)
                            .map(|text| div().min_w_0().truncate().child(text)),
                    ),
            )
            .child(
                Icon::new(if expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(IconSize::Small)
                .color(p.text.secondary),
            );

        let expanded_bg = window.use_keyed_state((id.clone(), "expanded-bg"), cx, |_, _| {
            HashSet::<usize>::new()
        });
        let expanded_bg_set = expanded_bg.read(cx).clone();
        let rows = card_rows(
            kind,
            &self.summary,
            expanded,
            &expanded_bg,
            &expanded_bg_set,
            &p,
            &self.on_action,
        );
        let card = div()
            .id(id.clone())
            .relative()
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .min_w_0()
            .p(px(SPACE_3))
            .rounded(px(RADIUS_LG))
            .border_1()
            .border_color(p.border.default)
            .bg(p.surface.raised)
            .shadow(box_shadows(theme.shadows.e1))
            .child(header)
            .when(!rows.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_2))
                        .min_w_0()
                        .children(rows),
                )
            });
        if self.fresh && !cx.reduce_motion() {
            card.with_animation(
                (id, "card-insert"),
                Animation::new(DURATION_CARD_INSERT).with_easing(|t| ease(EASE_ENTER, t)),
                |card, t| card.opacity(t).top(px(SPACE_2 * (1.0 - t))),
            )
            .into_any_element()
        } else {
            card.into_any_element()
        }
    }
}

/// The Session summary column: the visible cards in their fixed order.
pub fn summary_column(
    summary: Rc<SessionSummary>,
    expanded: &HashSet<CardKind>,
    fresh: &HashSet<CardKind>,
    on_action: Option<SummaryHandler>,
) -> Div {
    if summary.visible().is_empty() {
        return div().child(EmptyLine);
    }
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .min_w_0()
        .children(summary.visible().into_iter().map(|kind| {
            let mut card = SessionSummaryCard::new(kind, summary.clone())
                .expanded(expanded.contains(&kind))
                .fresh(fresh.contains(&kind));
            card.on_action = on_action.clone();
            card
        }))
}

/// The column's text while no card holds information, in `text.tertiary`.
#[derive(IntoElement)]
struct EmptyLine;

impl RenderOnce for EmptyLine {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .debug_selector(|| "summary-empty".into())
            .text_style(TYPE_BODY_SM)
            .text_color(cx.theme().palette.text.tertiary)
            .child(EMPTY_TEXT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::plan_view::{PlanStep, StepStatus};
    use std::collections::HashSet;

    fn summary() -> SessionSummary {
        SessionSummary {
            environment: Some(Environment {
                host: "VPS".into(),
                host_state: AgentState::Running,
                last_known: None,
                account: Some("ada".into()),
                repository: Some("massorca".into()),
                branch: Some("main".into()),
                pipeline: None,
            }),
            plan: Some(Plan {
                steps: vec![
                    PlanStep::new("Read", StepStatus::Done),
                    PlanStep::new("Write", StepStatus::InProgress),
                    PlanStep::new("Ship", StepStatus::Pending),
                ],
                document: None,
            }),
            context: Some(ContextUse {
                used: 35,
                total: 100,
            }),
            ..SessionSummary::default()
        }
    }

    #[test]
    fn only_cards_with_information_show_in_the_fixed_order() {
        assert_eq!(
            summary().visible(),
            vec![CardKind::Environment, CardKind::Plan, CardKind::Context]
        );
    }

    #[test]
    fn a_plan_without_steps_or_document_is_not_a_card() {
        let mut empty = summary();
        empty.plan = Some(Plan::default());
        assert!(!empty.has(CardKind::Plan));
        empty.plan = Some(Plan {
            steps: Vec::new(),
            document: Some("Read the spec first.".into()),
        });
        assert!(empty.has(CardKind::Plan));
        assert_eq!(empty.value(CardKind::Plan), None);
    }

    #[test]
    fn headers_carry_the_values_the_card_reads() {
        let s = summary();
        assert_eq!(s.value(CardKind::Environment).as_deref(), Some("VPS"));
        assert_eq!(s.value(CardKind::Plan).as_deref(), Some("1 of 3"));
        assert_eq!(s.value(CardKind::Context).as_deref(), Some("35%"));
        assert_eq!(s.value(CardKind::Checklist), None);
    }

    #[test]
    fn counted_headers_follow_the_states() {
        let node = |id: &str, state| {
            DelegationNode::new(
                id,
                crate::components::agent_icon::AgentKind::Claude,
                state,
                "Task",
            )
        };
        let s = SessionSummary {
            checklist: vec![
                ChecklistItem {
                    text: "a".into(),
                    done: true,
                },
                ChecklistItem {
                    text: "b".into(),
                    done: true,
                },
                ChecklistItem {
                    text: "c".into(),
                    done: false,
                },
            ],
            results: vec![
                ResultItem::File {
                    path: "a.rs".into(),
                },
                ResultItem::File {
                    path: "b.rs".into(),
                },
            ],
            child_sessions: vec![
                node("a", AgentState::Running),
                node("b", AgentState::Done),
                node("c", AgentState::Done),
            ],
            background: vec![BackgroundTask {
                name: "build".into(),
                state: AgentState::Running,
                duration: None,
            }],
            qa_servers: vec![
                QaServer {
                    name: "web".into(),
                    port: 3000,
                    url: "http://localhost:3000".into(),
                    state: AgentState::Running,
                },
                QaServer {
                    name: "api".into(),
                    port: 8080,
                    url: "http://localhost:8080".into(),
                    state: AgentState::Running,
                },
            ],
            ..SessionSummary::default()
        };
        assert_eq!(s.value(CardKind::Checklist).as_deref(), Some("2 of 3"));
        assert_eq!(s.value(CardKind::Results).as_deref(), Some("2 reported"));
        assert_eq!(
            s.value(CardKind::ChildSessions).as_deref(),
            Some("3 · 1 working")
        );
        let mut nested = s.clone();
        nested.child_sessions[1].children = vec![
            DelegationNode {
                worker: true,
                ..node("w1", AgentState::Running)
            },
            DelegationNode {
                worker: true,
                ..node("w2", AgentState::Running)
            },
        ];
        assert_eq!(
            nested.value(CardKind::ChildSessions).as_deref(),
            Some("5 · 3 working"),
            "workers under a child count in the header"
        );
        assert_eq!(
            s.value(CardKind::BackgroundTasks).as_deref(),
            Some("1 running")
        );
        assert_eq!(s.value(CardKind::QaServers).as_deref(), Some("2 detected"));
    }

    #[test]
    fn the_environment_header_shows_the_host_glyph_or_the_last_known_state() {
        let mut live = summary();
        assert_eq!(
            live.environment_value(),
            Some((AgentState::Running, "VPS".to_owned()))
        );
        live.stale = true;
        if let Some(env) = live.environment.as_mut() {
            env.last_known = Some("5 min ago".into());
        }
        assert_eq!(
            live.environment_value(),
            Some((
                AgentState::Unreachable,
                "Last known state, 5 min ago".to_owned()
            ))
        );
        assert_eq!(SessionSummary::default().environment_value(), None);
    }

    #[gpui::test]
    fn an_empty_column_says_nothing_to_summarise(cx: &mut gpui::TestAppContext) {
        struct Empty;
        impl gpui::Render for Empty {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                summary_column(
                    Rc::new(SessionSummary::default()),
                    &HashSet::new(),
                    &HashSet::new(),
                    None,
                )
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| Empty);
        cx.run_until_parked();
        assert!(cx.debug_bounds("summary-empty").is_some());
        assert_eq!(EMPTY_TEXT, "Nothing to summarise yet.");
    }

    #[test]
    fn context_rounds_to_a_whole_percent_and_an_empty_total_reads_zero() {
        assert_eq!(ContextUse { used: 1, total: 3 }.percent(), 33);
        assert_eq!(ContextUse { used: 5, total: 0 }.percent(), 0);
    }

    #[test]
    fn every_core_card_is_listed_once_and_six_of_them_are_host_fed() {
        let titles: HashSet<&str> = CardKind::ALL.iter().map(|kind| kind.title()).collect();
        assert_eq!(titles.len(), CardKind::ALL.len());
        assert_eq!(
            CardKind::ALL.iter().filter(|kind| kind.host_fed()).count(),
            6
        );
    }

    #[test]
    fn collapsed_results_preview_caps_generated_items_and_counts_remainder() {
        let items = vec![
            ResultItem::File {
                path: "a.rs".into(),
            },
            ResultItem::File {
                path: "b.rs".into(),
            },
            ResultItem::Artifact {
                name: "report".into(),
                kind: "Markdown".into(),
            },
            ResultItem::File {
                path: "c.rs".into(),
            },
            ResultItem::File {
                path: "d.rs".into(),
            },
        ];
        let (preview, hidden) = collapsed_results_preview(&items);
        let indices: Vec<usize> = preview.iter().map(|(index, _)| *index).collect();
        assert_eq!(indices, vec![0, 1, 2]);
        assert_eq!(hidden, 2);

        let (small_preview, small_hidden) = collapsed_results_preview(&items[..2]);
        assert_eq!(small_preview.len(), 2);
        assert_eq!(small_hidden, 0);
    }

    #[test]
    fn collapsed_results_preview_prioritizes_deployed_urls_and_caps_at_limit() {
        let mixed = vec![
            ResultItem::File {
                path: "src/app.rs".into(),
            },
            ResultItem::Url {
                url: "http://localhost:3000".into(),
                remote: false,
            },
            ResultItem::Artifact {
                name: "screenshot.png".into(),
                kind: "Image".into(),
            },
            ResultItem::Url {
                url: "https://staging.example.com".into(),
                remote: true,
            },
        ];
        let (preview, hidden) = collapsed_results_preview(&mixed);
        let indices: Vec<usize> = preview.iter().map(|(index, _)| *index).collect();
        assert_eq!(indices, vec![1, 3]);
        assert_eq!(hidden, 2);

        let many_urls: Vec<ResultItem> = (0..5)
            .map(|i| ResultItem::Url {
                url: format!("http://localhost:300{i}").into(),
                remote: false,
            })
            .collect();
        let (url_preview, url_hidden) = collapsed_results_preview(&many_urls);
        assert_eq!(url_preview.len(), COLLAPSED_RESULTS_LIMIT);
        assert_eq!(url_hidden, 2);
    }

    struct ResultsHarness {
        summary: Rc<SessionSummary>,
        expanded: bool,
    }

    impl gpui::Render for ResultsHarness {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div().w(px(320.)).child(
                SessionSummaryCard::new(CardKind::Results, self.summary.clone())
                    .expanded(self.expanded),
            )
        }
    }

    #[gpui::test]
    fn collapsed_results_caps_preview_and_shows_more_indicator(cx: &mut gpui::TestAppContext) {
        let summary = Rc::new(SessionSummary {
            results: (0..5)
                .map(|i| ResultItem::File {
                    path: format!("src/file_{i}.rs").into(),
                })
                .collect(),
            ..SessionSummary::default()
        });
        let (view, cx) = cx.add_window_view(|_, _| ResultsHarness {
            summary: summary.clone(),
            expanded: false,
        });
        cx.run_until_parked();

        assert!(cx.debug_bounds("summary-result-0").is_some());
        assert!(cx.debug_bounds("summary-result-1").is_some());
        assert!(cx.debug_bounds("summary-result-2").is_some());
        assert!(cx.debug_bounds("summary-result-3").is_none());
        assert!(cx.debug_bounds("summary-result-4").is_none());
        assert!(
            cx.debug_bounds("summary-results-more").is_some(),
            "collapsed preview with hidden items must show +N more"
        );

        view.update(cx, |harness, cx| {
            harness.expanded = true;
            cx.notify();
        });
        cx.run_until_parked();

        for selector in [
            "summary-result-0",
            "summary-result-1",
            "summary-result-2",
            "summary-result-3",
            "summary-result-4",
        ] {
            assert!(
                cx.debug_bounds(selector).is_some(),
                "expanded card must render {selector}"
            );
        }
        assert!(
            cx.debug_bounds("summary-results-more").is_none(),
            "expanded card must not render +N more"
        );
    }

    #[gpui::test]
    fn collapsed_results_shows_deployed_url_and_more_indicator_over_files(
        cx: &mut gpui::TestAppContext,
    ) {
        let summary = Rc::new(SessionSummary {
            results: vec![
                ResultItem::File {
                    path: "src/a.rs".into(),
                },
                ResultItem::Url {
                    url: "http://localhost:5173".into(),
                    remote: false,
                },
                ResultItem::File {
                    path: "src/b.rs".into(),
                },
            ],
            ..SessionSummary::default()
        });
        let (_, cx) = cx.add_window_view(|_, _| ResultsHarness {
            summary,
            expanded: false,
        });
        cx.run_until_parked();

        assert!(cx.debug_bounds("summary-result-1").is_some());
        assert!(cx.debug_bounds("summary-result-0").is_none());
        assert!(cx.debug_bounds("summary-result-2").is_none());
        assert!(cx.debug_bounds("summary-results-more").is_some());
    }

    #[gpui::test]
    fn remote_host_hint_renders_only_when_expanded_and_remote(cx: &mut gpui::TestAppContext) {
        let summary = Rc::new(SessionSummary {
            results: vec![
                ResultItem::Url {
                    url: "http://127.0.0.1:8080".into(),
                    remote: true,
                },
                ResultItem::Url {
                    url: "http://localhost:3000".into(),
                    remote: false,
                },
            ],
            ..SessionSummary::default()
        });
        let (view, cx) = cx.add_window_view(|_, _| ResultsHarness {
            summary,
            expanded: false,
        });
        cx.run_until_parked();

        assert!(cx.debug_bounds("summary-result-0").is_some());
        assert!(cx.debug_bounds("summary-result-1").is_some());
        assert!(
            cx.debug_bounds("summary-remote-hint-0").is_none(),
            "remote host hint must stay hidden when collapsed"
        );
        assert!(cx.debug_bounds("summary-remote-hint-1").is_none());

        view.update(cx, |harness, cx| {
            harness.expanded = true;
            cx.notify();
        });
        cx.run_until_parked();

        assert!(
            cx.debug_bounds("summary-remote-hint-0").is_some(),
            "remote host hint must render when expanded and remote"
        );
        assert!(
            cx.debug_bounds("summary-remote-hint-1").is_none(),
            "local URL must not render remote host hint even when expanded"
        );
    }

    #[gpui::test]
    fn background_task_rows_expand_on_click_and_stop_button_only_shows_when_running(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::cell::RefCell;

        let actions: Rc<RefCell<Vec<SummaryAction>>> = Rc::new(RefCell::new(Vec::new()));
        let recorded = actions.clone();

        struct BgHarness {
            summary: Rc<SessionSummary>,
            expanded: bool,
            actions: Rc<RefCell<Vec<SummaryAction>>>,
        }

        impl gpui::Render for BgHarness {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                let actions = self.actions.clone();
                div().w(px(288.)).child(
                    SessionSummaryCard::new(CardKind::BackgroundTasks, self.summary.clone())
                        .expanded(self.expanded)
                        .on_action(move |action, _, _| {
                            actions.borrow_mut().push(action);
                        }),
                )
            }
        }

        let summary = Rc::new(SessionSummary {
            background: vec![
                BackgroundTask {
                    name: "sleep 60 && echo \"background wait finished with full details\"".into(),
                    state: AgentState::Running,
                    duration: None,
                },
                BackgroundTask {
                    name: "for i in 1 2 3 4 5 6; do massorca swarm read; done".into(),
                    state: AgentState::Done,
                    duration: Some("30s".into()),
                },
            ],
            ..SessionSummary::default()
        });

        let (view, cx) = cx.add_window_view(|_, _| BgHarness {
            summary,
            expanded: false,
            actions: recorded,
        });
        cx.run_until_parked();

        // Collapsed preview: Stop button shows only on running row 0, not completed row 1.
        assert!(cx.debug_bounds("summary-bg-row-0").is_some());
        assert!(cx.debug_bounds("summary-bg-row-1").is_some());
        assert!(cx.debug_bounds("summary-bg-stop-0").is_some());
        assert!(cx.debug_bounds("summary-bg-stop-1").is_none());
        assert!(cx.debug_bounds("summary-bg-full-0").is_none());
        assert!(cx.debug_bounds("summary-bg-full-1").is_none());

        // Clicking the Stop button emits StopBackgroundTask(0) without toggling full-command expansion.
        let stop_center = cx
            .debug_bounds("summary-bg-stop-0")
            .expect("stop button bounds")
            .center();
        cx.simulate_click(stop_center, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            actions.borrow().as_slice(),
            &[SummaryAction::StopBackgroundTask(0)]
        );
        assert!(
            cx.debug_bounds("summary-bg-full-0").is_none(),
            "clicking Stop must not toggle row expansion"
        );

        // Clicking the row toggles the full command inline.
        let row_bounds = cx
            .debug_bounds("summary-bg-row-0")
            .expect("bg row 0 bounds");
        let left_click = gpui::point(row_bounds.left() + px(24.0), row_bounds.center().y);
        cx.simulate_click(left_click, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("summary-bg-full-0").is_some(),
            "clicking a background task row must reveal the full command"
        );
        assert!(
            cx.debug_bounds("summary-bg-stop-0").is_some(),
            "Stop button must remain visible when row is expanded"
        );

        // Clicking again collapses the inline full command.
        let row_bounds = cx
            .debug_bounds("summary-bg-row-0")
            .expect("bg row 0 bounds");
        let left_click = gpui::point(row_bounds.left() + px(24.0), row_bounds.center().y);
        cx.simulate_click(left_click, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("summary-bg-full-0").is_none());

        // Expanding the whole Background tasks card displays full commands for all tasks.
        view.update(cx, |harness, cx| {
            harness.expanded = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("summary-bg-full-0").is_some());
        assert!(cx.debug_bounds("summary-bg-full-1").is_some());
        assert!(cx.debug_bounds("summary-bg-stop-0").is_some());
        assert!(cx.debug_bounds("summary-bg-stop-1").is_none());
    }

    #[gpui::test]
    fn running_background_task_renders_first_when_collapsed_and_keeps_original_index(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::cell::RefCell;

        let actions: Rc<RefCell<Vec<SummaryAction>>> = Rc::new(RefCell::new(Vec::new()));
        let recorded = actions.clone();

        struct BgOrderHarness {
            summary: Rc<SessionSummary>,
            actions: Rc<RefCell<Vec<SummaryAction>>>,
        }

        impl gpui::Render for BgOrderHarness {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                let actions = self.actions.clone();
                div().w(px(288.)).child(
                    SessionSummaryCard::new(CardKind::BackgroundTasks, self.summary.clone())
                        .expanded(false)
                        .on_action(move |action, _, _| {
                            actions.borrow_mut().push(action);
                        }),
                )
            }
        }

        let mut background: Vec<BackgroundTask> = (0..6)
            .map(|i| BackgroundTask {
                name: format!("echo completed task {i}").into(),
                state: AgentState::Done,
                duration: Some(format!("{i}s").into()),
            })
            .collect();
        background.push(BackgroundTask {
            name: "cargo watch --exec check --all-targets".into(),
            state: AgentState::Running,
            duration: Some("12s".into()),
        });
        let summary = Rc::new(SessionSummary {
            background,
            ..SessionSummary::default()
        });

        let (_view, cx) = cx.add_window_view(|_, _| BgOrderHarness {
            summary,
            actions: recorded,
        });
        cx.run_until_parked();

        // Running task at original index 6 must render first even when collapsed to COLLAPSED_ROWS (6).
        let running_row = cx
            .debug_bounds("summary-bg-row-6")
            .expect("running task at index 6 must be visible while collapsed");
        let first_done_row = cx
            .debug_bounds("summary-bg-row-0")
            .expect("first completed task must be visible");
        assert!(
            running_row.top() < first_done_row.top(),
            "running task ({:?}) must render above completed task 0 ({:?})",
            running_row.top(),
            first_done_row.top()
        );
        assert!(
            cx.debug_bounds("summary-bg-row-5").is_none(),
            "6th completed task must be truncated when collapsed to 6 rows"
        );

        // Stop button on running task targets its original index (6).
        let stop_center = cx
            .debug_bounds("summary-bg-stop-6")
            .expect("stop button for original index 6")
            .center();
        cx.simulate_click(stop_center, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            actions.borrow().as_slice(),
            &[SummaryAction::StopBackgroundTask(6)]
        );

        // Clicking the running row expands full command keyed by its original index (6).
        let running_row = cx
            .debug_bounds("summary-bg-row-6")
            .expect("running task row bounds");
        let left_click = gpui::point(running_row.left() + px(24.0), running_row.center().y);
        cx.simulate_click(left_click, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("summary-bg-full-6").is_some(),
            "clicking running task row must reveal summary-bg-full-6"
        );
    }

    #[gpui::test]
    fn checklist_rows_render_tooltipped_items(cx: &mut gpui::TestAppContext) {
        struct ChecklistHarness {
            summary: Rc<SessionSummary>,
        }
        impl gpui::Render for ChecklistHarness {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div().w(px(240.)).child(SessionSummaryCard::new(
                    CardKind::Checklist,
                    self.summary.clone(),
                ))
            }
        }
        let summary = Rc::new(SessionSummary {
            checklist: vec![
                ChecklistItem {
                    text: "Inspect the workspace folder and summarize every PDF, HTML, and config file".into(),
                    done: true,
                },
                ChecklistItem {
                    text: "Run verifier check on all pages".into(),
                    done: false,
                },
            ],
            ..SessionSummary::default()
        });
        let (_, cx) = cx.add_window_view(|_, _| ChecklistHarness { summary });
        cx.run_until_parked();

        assert!(cx.debug_bounds("summary-checklist-0").is_some());
        assert!(cx.debug_bounds("summary-checklist-1").is_some());
    }

    #[gpui::test]
    fn finished_workers_fold_behind_a_count_that_opens_them_and_worker_rows_do_not_open(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::cell::RefCell;

        struct ChildHarness {
            summary: Rc<SessionSummary>,
            actions: Rc<RefCell<Vec<SummaryAction>>>,
        }

        impl gpui::Render for ChildHarness {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                let actions = self.actions.clone();
                div().w(px(320.)).child(
                    SessionSummaryCard::new(CardKind::ChildSessions, self.summary.clone())
                        .on_action(move |action, _, _| {
                            actions.borrow_mut().push(action);
                        }),
                )
            }
        }

        let worker = |id: &str, state| DelegationNode {
            worker: true,
            navigable: false,
            ..DelegationNode::new(
                id,
                crate::components::agent_icon::AgentKind::Claude,
                state,
                id,
            )
        };
        let mut child_sessions = vec![worker("w-run", AgentState::Running)];
        child_sessions.extend((0..8).map(|i| worker(&format!("w-done-{i}"), AgentState::Done)));
        let summary = Rc::new(SessionSummary {
            child_sessions,
            ..SessionSummary::default()
        });
        let actions: Rc<RefCell<Vec<SummaryAction>>> = Rc::new(RefCell::new(Vec::new()));
        let recorded = actions.clone();
        let (_view, cx) = cx.add_window_view(|_, _| ChildHarness {
            summary,
            actions: recorded,
        });
        cx.run_until_parked();

        assert!(cx.debug_bounds("tree-node-w-run").is_some());
        assert!(cx.debug_bounds("tree-node-w-done-0").is_none());
        assert!(cx.debug_bounds("tree-node-w-done-4").is_none());
        assert!(cx.debug_bounds("tree-node-w-done-5").is_some());
        assert!(cx.debug_bounds("tree-node-w-done-7").is_some());

        let run_row = cx
            .debug_bounds("tree-node-w-run")
            .expect("running worker row")
            .center();
        cx.simulate_click(run_row, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(
            actions.borrow().is_empty(),
            "a worker row that cannot open sends nothing"
        );

        let more = cx
            .debug_bounds("tree-finished-more")
            .expect("+N finished row")
            .center();
        cx.simulate_click(more, gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("tree-node-w-done-0").is_some());
        assert!(cx.debug_bounds("tree-finished-more").is_none());
    }
}
