//! The workspace start page (D-AG-01, J3): what the Canvas shows for a workspace with no session
//! open. It names the workspace's project and host, the facts the service reported, and the actions
//! that cannot run yet, drawn disabled with the reason. Opening a project from the heading or the
//! placement row uses the project menu of the create form; choosing a row opens that project's
//! workspace or the start page with no workspace.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, SharedString, Subscription, WeakEntity, Window, div, px,
};
use massorca_protocol::methods::agents::AgentKind;
use massorca_protocol::methods::extensions::ExtensionItem;
use massorca_ui::components::banner::{Banner, BannerVariant};
use massorca_ui::components::button::{Button, ButtonVariant};
use massorca_ui::components::composer::{AccessMode, Composer, ComposerEvent};
use massorca_ui::components::invocation_banner::hex_colour;
use massorca_ui::components::model_picker::{
    AgentAvailability, AgentBrand, AgentOption, Choice, ModelList, ModelOption, PickerState,
    VariantOption,
};
use massorca_ui::components::popover::OverlayLayer;
use massorca_ui::components::rose_logo::rose_logo;
use massorca_ui::components::segmented_control::{Segment, SegmentedControl, SegmentedStyle};
use massorca_ui::components::settings_row::{SettingsRow, SettingsSection};
use massorca_ui::components::tooltip::{Tooltip, tooltip_view};
use massorca_ui::tokens::{
    LAYOUT_CONVERSATION_READING, SPACE_2, SPACE_6, SPACE_8, TYPE_CAPTION, TYPE_HEADING,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

use super::Shell;
use super::start_placement::{host_pill, pill_focus, placement_card, readonly_pill};
use super::workspace_dialogs::{MenuTarget, project_menu};
use crate::launch_options::DebugFocus;
use crate::model::agent_kinds::{KindChoice, session_kind_choices};
use crate::model::agent_models::{
    choice_kind, declared_model, declared_models, featured_rows, is_on_demand, listing_reasons,
    preselected_model,
};
use crate::model::agent_sessions::agent_of_kind;
use crate::model::home_start::{ADD_A_PROJECT, HOME_START, home_choice};
use crate::model::marketplace::ItemKind;
use crate::model::navigation::MarketplacePage;
use crate::model::permission_modes::{
    DEFAULT_ACCESS_LEVEL_KEY, DEFAULT_TAG, DefaultAccessLevel, ModeChoice, remembered_mode,
    resolve_default_access_mode, select_resolved_mode, start_choices,
};
use crate::model::start_page::{
    CHOOSE_AN_AGENT, ChatAvailability, NO_AGENTS_INSTALLED, StartMode, StartOptions,
    StartingSession, TERMINAL_NOTE, VOICE_LATER, WorkspaceStart, fast_reason, send_reason,
    start_options, start_params, start_refusal_sentence,
};
use crate::model::work_panel::terminal_unavailable;
use crate::model::workspace_flow::ProjectChoice;
use crate::service::{Refusal, StartedSession};
use crate::ui_state;
use massorca_protocol::codes;
use massorca_protocol::methods::chat::RunType;

/// What the start page draws: the workspace, its composer, the shell to act through, and whether
/// the service is connected, which "Open terminal" needs.
pub(super) struct StartFrame {
    /// The heading's project icon popover, when it is open for this page's project (decision 0091).
    pub project_icon: Option<crate::model::project_icon::ProjectIconPopover>,
    pub page: WorkspaceStart,
    pub composer: Entity<Composer>,
    pub shell: WeakEntity<Shell>,
    pub connected: bool,
    /// The start in flight for this workspace, shown under the composer.
    pub starting: Option<String>,
    /// Where the session the composer starts opens.
    pub mode: StartMode,
    /// The service refused because the data folder is not secured.
    pub profile_unsafe: bool,
    /// Whether the service offers `history/1` and `history-import/1`.
    pub history_import_offered: bool,
}

/// The banner a data folder that is not secured gets: the service refuses every call until the
/// owner runs the CLI, since no protocol method secures it (`profile.unsafe_location`).
pub(super) const PROFILE_UNSAFE_TEXT: &str = "This data folder is not secured, so the service refuses every call. Run `massorca profile secure --yes` in a terminal, then try again.";

/// The banner on both start pages while the last refusal was `profile.unsafe_location`.
pub(super) fn profile_banner() -> impl IntoElement {
    div()
        .debug_selector(|| "start-profile-banner".to_owned())
        .child(
            Banner::new(
                "start-profile-banner",
                BannerVariant::Warning,
                PROFILE_UNSAFE_TEXT,
            )
            .title("Secure the data folder"),
        )
}

/// A workspace's start page composer, with the subscription that logs its drafts in a debug launch and
/// starts a session when the user sends.
#[derive(Debug)]
pub(super) struct StartComposer {
    pub entity: Entity<Composer>,
    pub mode: StartMode,
    /// The (kind, mode) the person last picked on the chip or applied from the default access setting.
    pub picked: Option<(String, String)>,
    /// Last `sessions.default_access_level` applied to this composer.
    pub applied_access_level: Option<DefaultAccessLevel>,
    /// Last agent kind id applied to this composer's access chip.
    pub applied_kind: Option<String>,
    /// Whether the user manually picked a chip entry for the current agent and setting.
    pub manual_access_override: bool,
    /// Whether Chat is available for the picked agent, as the page's last frame read it (decision 0101, D11).
    pub chat: ChatAvailability,
    _events: Subscription,
}

/// The folder action beside a path-too-long refusal: it opens Settings at General, where the workspace folder is set.
const CHANGE_FOLDER_ACTION: &str = "Change workspaces folder";

/// The start page for one workspace, centred in the Canvas.
pub(super) fn start_page(frame: StartFrame, window: &mut Window, cx: &mut App) -> AnyElement {
    let theme = *cx.theme();
    let p = &theme.palette;
    let page = &frame.page;

    let project_link = {
        let shell = frame.shell.clone();
        project_title_link(
            "start-project-link",
            page.project.clone(),
            &theme,
            move |window, cx| {
                let _ = shell.update(cx, |shell, cx| shell.open_start_project_menu(window, cx));
            },
        )
    };
    let heading = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .justify_center()
        .text_style(TYPE_HEADING)
        .text_color(p.text.primary)
        .child("What should we work on in ")
        .child(project_link)
        .child("?");
    let heading = {
        let (open_shell, choose_shell) = (frame.shell.clone(), frame.shell.clone());
        let (open_project, choose_project) = (page.project_id.clone(), page.project_id.clone());
        let refusal = frame
            .project_icon
            .as_ref()
            .and_then(|popover| popover.refusal.clone());
        let icon = massorca_ui::components::project_icon_popover::ProjectIconControl::new(
            "start-project-icon",
            super::project_mark::project_mark(&page.icon),
            frame.project_icon.is_some(),
            move |open, _, cx| {
                let _ = open_shell.update(cx, |shell, cx| {
                    let canvas = shell.model.canvas();
                    shell.project_icon =
                        open.then(|| crate::model::project_icon::ProjectIconPopover {
                            project: open_project.clone(),
                            refusal: None,
                            canvas,
                        });
                    cx.notify();
                });
            },
            move |choice, _, cx| {
                let _ = choose_shell.update(cx, |shell, cx| {
                    shell.choose_project_icon(choose_project.clone(), choice, cx);
                });
            },
        )
        .current(match &page.icon {
            crate::model::project_icon::ProjectGlyph::Lucide(name) => Some(name.as_str()),
            _ => None,
        })
        .refusal(refusal.map(gpui::SharedString::from));
        div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(massorca_ui::tokens::SPACE_3))
            .child(icon)
            .child(heading)
    };

    let host = host_pill(
        "start-host",
        page.host,
        &theme,
        pill_focus("start-host", window, cx),
    );
    let project = {
        let shell = frame.shell.clone();
        super::start_placement::pill_with(
            "start-project",
            super::project_mark::project_mark(&page.icon),
            page.project.clone(),
            None,
            true,
            &theme,
            pill_focus("start-project", window, cx),
        )
        .on_click(move |_, window, cx| {
            let _ = shell.update(cx, |shell, cx| shell.open_start_project_menu(window, cx));
        })
    };
    let branch = readonly_pill(
        "start-branch",
        IconName::GitBranch,
        page.branch
            .clone()
            .unwrap_or_else(|| "No branch".to_owned()),
        page.branch.is_some(),
        &theme,
    );
    let placement = placement_card(host, project, branch, &theme);
    // The real composer: the Chat / Terminal switch sits in its bottom row (A32). The placement card joins its top edge.
    let composer = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(placement)
                .child(frame.composer.clone()),
        )
        .when(frame.mode == StartMode::Terminal, |column| {
            column.child(
                div()
                    .debug_selector(|| "start-terminal-note".to_owned())
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.secondary)
                    .child(TERMINAL_NOTE),
            )
        })
        .when_some(frame.starting.clone(), |column, status| {
            column.child(starting_line(status, &theme))
        });

    let facts = SettingsSection::new("start-facts", "Workspace")
        .row(fact_row("start-name", "Name", page.name.clone()))
        .row(fact_row(
            "start-project-fact",
            "Project",
            page.project.clone(),
        ))
        .row(fact_row("start-path", "Path", page.path.clone()))
        .row(fact_row(
            "start-branch-fact",
            "Branch",
            page.branch.clone().unwrap_or_else(|| "None".to_owned()),
        ))
        .row(fact_row("start-state", "State", page.state.to_owned()));

    let mut column = div()
        .debug_selector(|| "start-column".to_owned())
        .w_full()
        .max_w(px(LAYOUT_CONVERSATION_READING))
        .flex()
        .flex_col()
        .gap(px(SPACE_6))
        .child(div().flex().justify_center().child(rose_logo()))
        .child(heading)
        .when(frame.profile_unsafe, |column| {
            column.child(profile_banner())
        })
        .child(composer);
    if page.missing {
        column = column.child(
            Banner::new(
                "start-missing",
                BannerVariant::Warning,
                "This folder is missing from disk.",
            )
            .detail(page.path.clone()),
        );
    }
    column = column.child(facts).child(actions(&frame));

    div()
        .id("start-page")
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .items_center()
        .p(px(SPACE_8))
        .child(column)
        .into_any_element()
}

/// The project's name in a page heading: dotted underlined, and clickable to change the project (D-AG-01).
pub(super) fn project_title_link(
    id: &'static str,
    name: String,
    theme: &Theme,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .cursor_pointer()
        .border_b_1()
        .border_dashed()
        .border_color(theme.palette.text.tertiary)
        .child(name)
        .on_click(move |_, window, cx| on_click(window, cx))
}

/// The start in flight, under the composer until the service answers (D-AG-01 States).
pub(super) fn starting_line(status: String, theme: &Theme) -> impl IntoElement {
    div()
        .debug_selector(|| "start-status".to_owned())
        .text_style(TYPE_CAPTION)
        .text_color(theme.palette.text.tertiary)
        .child(status)
}

/// A kind's mode entries as the composer's chip shows them; a bypass mode carries the warning glyph.
/// The mode a start sends: the entry the chip shows, and only when the chip was built from exactly these choices.
/// A chip showing another list, or an index past its end, sends no mode, so the vendor CLI starts in its default.
pub(super) fn sent_mode(
    choices: &[ModeChoice],
    shown: &[AccessMode],
    index: usize,
) -> Option<String> {
    if access_modes(choices).as_slice() != shown {
        return None;
    }
    choices.get(index)?.id.clone()
}

pub(super) fn access_modes(choices: &[ModeChoice]) -> Vec<AccessMode> {
    choices
        .iter()
        .map(|choice| AccessMode {
            name: choice.name.clone().into(),
            icon: choice.icon,
            bypass: choice.bypass,
        })
        .collect()
}

/// The secondary text of each of a kind's mode entries, in the same order as `access_modes`.
pub(super) fn access_details(choices: &[ModeChoice]) -> Vec<Option<SharedString>> {
    choices
        .iter()
        .map(|choice| choice.detail.clone().map(SharedString::from))
        .collect()
}

/// The tag of each of a kind's mode entries, in the same order as `access_modes`: the declared default's row only.
pub(super) fn access_tags(choices: &[ModeChoice]) -> Vec<Option<SharedString>> {
    choices
        .iter()
        .map(|choice| choice.default.then(|| SharedString::from(DEFAULT_TAG)))
        .collect()
}

/// The installed kinds as the picker's rail offers them: each kind's declared models with the levels each accepts. A
/// kind that declares no models is its own one row, with the levels the kind declares. Each agent carries the brand
/// colours its Marketplace listing gives. A model takes Fast only while the service offers `agent-fast/1` and the model
/// declares it (decision 0165); otherwise the model names why, when its kind says so. An on-demand listing that is being
/// read is `Loading` (decision 0166, amendment).
pub(super) fn picker_agents(
    kinds: &[AgentKind],
    installed: &[KindChoice],
    brands: &BTreeMap<String, AgentBrand>,
    fast_offered: bool,
    reasons: &BTreeMap<String, String>,
    reading: &BTreeSet<String>,
    featured: &BTreeMap<String, usize>,
) -> Vec<AgentOption> {
    installed
        .iter()
        .map(|choice| {
            let kind = kinds.iter().find(|kind| kind.id == choice.id);
            let declared = kind.map(declared_models).unwrap_or_default();
            let kind_reason = kind_fast_reason(kind);
            let models = if declared.is_empty() {
                let (efforts, default_effort) = kind.map_or_else(|| (Vec::new(), 0), kind_levels);
                let takes_fast = kind
                    .and_then(|kind| kind.fast.as_ref())
                    .is_some_and(|fast| fast.supported);
                vec![ModelOption {
                    id: choice.id.clone().into(),
                    name: choice.name.clone().into(),
                    efforts,
                    default_effort,
                    variants: Vec::new(),
                    fast: fast_offered && takes_fast,
                    fast_reason: kind_reason,
                }]
            } else {
                declared
                    .into_iter()
                    .map(|model| ModelOption {
                        id: model.id.into(),
                        name: model.label.into(),
                        efforts: model
                            .efforts
                            .into_iter()
                            .map(|effort| SharedString::from(effort.label))
                            .collect(),
                        default_effort: model.default_effort,
                        variants: model
                            .variants
                            .into_iter()
                            .map(|variant| VariantOption {
                                id: variant.id.into(),
                                name: variant.label.into(),
                                efforts: variant
                                    .efforts
                                    .into_iter()
                                    .map(|effort| SharedString::from(effort.label))
                                    .collect(),
                                default_effort: variant.default_effort,
                            })
                            .collect(),
                        fast: fast_offered && model.fast,
                        fast_reason: if model.fast {
                            None
                        } else {
                            kind_reason.clone()
                        },
                    })
                    .collect()
            };
            let listing_runs = reading.contains(&choice.id)
                && (kind.is_some_and(is_on_demand) || reasons.contains_key(&choice.id));
            AgentOption {
                kind: super::rail::agent_kind(agent_of_kind(&choice.id)),
                availability: AgentAvailability::Ready,
                list: if listing_runs {
                    ModelList::Loading
                } else {
                    ModelList::Loaded
                },
                models,
                brand: brands.get(&choice.id).copied(),
                listing_reason: reasons
                    .get(&choice.id)
                    .map(|reason| SharedString::from(reason.clone())),
                featured_rows: featured.get(&choice.id).copied().filter(|&count| count > 0),
            }
        })
        .collect()
}

/// The reason a kind gives for taking no fast mode (`AgentKind.fast`), when it gives one.
fn kind_fast_reason(kind: Option<&AgentKind>) -> Option<SharedString> {
    kind?
        .fast
        .as_ref()
        .filter(|fast| !fast.supported)
        .and_then(|fast| fast.reason.clone())
        .map(SharedString::from)
}

/// A kind's own levels as its picker row lists them, in declared order, and the index of its declared default.
fn kind_levels(kind: &AgentKind) -> (Vec<SharedString>, usize) {
    let Some(effort) = &kind.effort else {
        return (Vec::new(), 0);
    };
    let default = effort
        .default
        .as_deref()
        .and_then(|id| effort.levels.iter().position(|level| level.id == id))
        .unwrap_or(0);
    let labels = effort
        .levels
        .iter()
        .map(|level| SharedString::from(level.label.clone()))
        .collect();
    (labels, default)
}

/// The brand colours of each agent kind, from the Marketplace listing of the package that declares it, the installed
/// package before the catalogue's. The first listed colour starts the fill and the second, when given, ends it.
pub(super) fn agent_brands(
    installed: &[ExtensionItem],
    catalogue: &[ExtensionItem],
) -> BTreeMap<String, AgentBrand> {
    let mut brands = BTreeMap::new();
    for entry in installed.iter().chain(catalogue) {
        if entry.listing.category != "agents" {
            continue;
        }
        let (Some(kind), Some(banner)) = (entry.agents.first(), entry.listing.banner.as_ref())
        else {
            continue;
        };
        let Some(first) = banner.colors.first().and_then(|text| hex_colour(text)) else {
            continue;
        };
        let second = banner.colors.get(1).and_then(|text| hex_colour(text));
        brands
            .entry(kind.id.clone())
            .or_insert(AgentBrand { first, second });
    }
    brands
}

/// The model and effort the picker chose, as `agent.start` takes them: the declared id of the chosen model and of the
/// level at the chosen index. A row no kind declares as a model sends neither.
pub(super) fn picked_options(
    picker: &PickerState,
    offered: bool,
    kinds: &[AgentKind],
) -> StartOptions {
    let chosen = picker.choice().effort;
    if let Some((_, model)) = declared_model(kinds, &picker.choice().model) {
        if let Some(variant) = model.variant(&picker.choice().model) {
            // A variant is a whole model id, sent in place of the model; its chosen planner level goes as the effort, which
            // the kind sends in its launch settings (decision 0211). No planner level, when the listing names none.
            let level = chosen
                .and_then(|index| variant.efforts.get(index))
                .map(|level| level.id.as_str());
            return start_options(offered, Some(&variant.id), level);
        }
        let effort = chosen
            .and_then(|index| model.efforts.get(index))
            .map(|effort| effort.id.as_str());
        return start_options(offered, Some(&model.id), effort);
    }
    // A kind that declares levels but no model offers them on its own row, and sends the level without a model.
    let Some(kind) = kinds.iter().find(|kind| kind.id == picker.choice().model) else {
        return StartOptions::default();
    };
    let effort = kind
        .effort
        .as_ref()
        .zip(chosen)
        .and_then(|(effort, index)| effort.levels.get(index))
        .map(|level| level.id.as_str());
    start_options(offered, None, effort)
}

/// The Chat / Terminal switch of the composer's bottom row: where the session it starts opens.
fn start_mode_switch(
    shell: WeakEntity<Shell>,
    workspace: String,
) -> impl Fn(&mut Window, &mut App) -> AnyElement + 'static {
    move |_: &mut Window, cx: &mut App| -> AnyElement {
        let (mode, chat) = shell
            .upgrade()
            .map(|shell| {
                let shell = shell.read(cx);
                (
                    shell.start_mode(&workspace, cx),
                    shell.chat_availability(&workspace, cx),
                )
            })
            .unwrap_or((StartMode::Terminal, ChatAvailability::new(false, None)));
        let (shell, workspace) = (shell.clone(), workspace.clone());
        SegmentedControl::new("start-mode", "start-mode-group", mode_segments(&chat))
            .selected(mode.index())
            .style(SegmentedStyle::Sunken)
            .on_change(move |index, _, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    shell.set_start_mode(&workspace, StartMode::from_index(index), cx);
                });
            })
            .into_any_element()
    }
}

/// The switch's two segments. Chat is off, with the reason `chat` gives, while Chat is not available.
pub(super) fn mode_segments(chat: &ChatAvailability) -> Vec<Segment> {
    let segment = Segment::icon_text(IconName::MessageSquare, "Chat");
    let segment = match chat.reason() {
        Some(reason) => segment.disabled(true).tooltip(reason.to_owned()),
        None => segment,
    };
    vec![
        segment,
        Segment::icon_text(IconName::SquareTerminal, "Terminal"),
    ]
}

/// One read-only fact of the workspace, as a settings row with its value on the right.
fn fact_row(id: &'static str, label: &'static str, value: String) -> SettingsRow {
    SettingsRow::new(id, label).control(fact_value(id, &value))
}

/// A read-only value inside the control column. It shrinks to that column rather than widening the
/// row: a path gives way in the middle and keeps its last segment; the full text is the tooltip
/// (SettingsRow.md, long content).
fn fact_value(id: &'static str, value: &str) -> impl IntoElement {
    let (head, tail) = split_last_segment(value);
    div()
        .id(SharedString::from(format!("{id}-value")))
        .debug_selector(move || format!("{id}-value"))
        .flex_1()
        .min_w_0()
        .flex()
        .flex_row()
        .justify_end()
        .text_body()
        .tooltip(tooltip_view(Tooltip::new(value.to_owned())))
        .child(
            div()
                .debug_selector(move || format!("{id}-value-head"))
                .min_w_0()
                .truncate()
                .child(head.to_owned()),
        )
        .child(
            div()
                .debug_selector(move || format!("{id}-value-tail"))
                .flex_none()
                .max_w_full()
                .truncate()
                .child(tail.to_owned()),
        )
}

/// Splits a value before its last path segment: the head may shrink, the tail (the last segment
/// with its separator) stays whole. A value without a separator is all tail.
pub(super) fn split_last_segment(value: &str) -> (&str, &str) {
    value.split_at(value.rfind(['/', '\\']).unwrap_or(0))
}

/// "Open terminal": shows the Work panel with a new terminal in this workspace. Off, with its
/// reason, while the service is not connected.
fn open_terminal_button(frame: &StartFrame) -> impl IntoElement {
    let (shell, workspace) = (frame.shell.clone(), frame.page.id.clone());
    let button = Button::new("start-terminal", "Open terminal")
        .variant(ButtonVariant::Secondary)
        .leading_icon(IconName::SquareTerminal);
    let button = match terminal_unavailable(true, frame.connected) {
        Some(reason) => button.disabled(true).tooltip(reason),
        None => button.on_click(move |window, cx| {
            let _ = shell.update(cx, |shell, cx| {
                shell.open_terminal(workspace.clone(), window, cx);
            });
        }),
    };
    div()
        .debug_selector(|| "start-terminal".to_owned())
        .child(button)
}

/// "Import history…": opens the local conversation history import dialog for this workspace.
fn import_history_button(frame: &StartFrame) -> impl IntoElement {
    let (shell, workspace) = (frame.shell.clone(), frame.page.id.clone());
    let button = Button::new("start-import-history", "Import history…")
        .variant(ButtonVariant::Secondary)
        .leading_icon(IconName::History);
    let reason = if !frame.connected {
        Some("Connect to MassOrca to import conversation history.")
    } else if !frame.history_import_offered {
        Some("This service does not offer conversation history import yet.")
    } else {
        None
    };
    let button = match reason {
        Some(reason) => button.disabled(true).tooltip(reason),
        None => button.on_click(move |_, cx| {
            let _ = shell.update(cx, |shell, cx| {
                shell.open_history_import(workspace.clone(), cx);
            });
        }),
    };
    div()
        .debug_selector(|| "start-import-history".to_owned())
        .child(button)
}

/// The actions the page will have. Removing the workspace uses the existing flow; the rest wait
/// for the layer they need.
fn actions(frame: &StartFrame) -> AnyElement {
    let shell = frame.shell.clone();
    let id = frame.page.id.clone();
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap(px(SPACE_2))
        .child(open_terminal_button(frame))
        .child(import_history_button(frame))
        .child({
            let shell = shell.clone();
            Button::new("start-source-control", "Source control")
                .variant(ButtonVariant::Secondary)
                .leading_icon(IconName::GitBranch)
                .on_click(move |_, cx| {
                    let _ = shell.update(cx, |shell, cx| shell.open_source_control(cx));
                })
        })
        .child(
            Button::new("start-remove", "Delete workspace…")
                .variant(ButtonVariant::Ghost)
                .leading_icon(IconName::Trash2)
                .on_click(move |_, cx| {
                    let _ = shell.update(cx, |shell, cx| shell.open_remove(&id, cx));
                }),
        )
        .into_any_element()
}

impl Shell {
    /// The project menu of the start page: the rows the create form uses, with this workspace's
    /// project checked. It opens where the pointer is.
    pub(super) fn open_start_project_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.store.read(cx).state().clone();
        let current = self
            .model
            .selected_workspace()
            .and_then(|id| crate::model::start_page::workspace_start(&state, id))
            .map(|page| ProjectChoice::Project(page.project_id));
        let (entries, choices) = project_menu(&state.projects, current.as_ref());
        self.open_menu(
            entries,
            MenuTarget::StartProject(choices),
            OverlayLayer::Dialog,
            window.mouse_position(),
            window,
            cx,
        );
    }

    /// Choosing a project opens its first workspace; "No project" opens the start page with no
    /// workspace. Nothing is created.
    pub(super) fn open_start_project(&mut self, choice: ProjectChoice, cx: &mut Context<Self>) {
        let workspace = match choice {
            ProjectChoice::Project(id) => {
                crate::model::start_page::first_workspace_of(self.store.read(cx).state(), &id)
            }
            ProjectChoice::NoProject => None,
        };
        self.model.select_workspace(workspace);
        cx.notify();
    }

    /// "New session" in a workspace's menu: that workspace's start page, with no session open.
    pub(super) fn open_new_session(&mut self, workspace: &str, cx: &mut Context<Self>) {
        self.model.close_session();
        self.model.open_workspace(workspace);
        cx.notify();
    }

    /// The composer of a workspace's start page, created on first use and then kept, so the
    /// draft stays while the page redraws or the workspace is shown again. Each frame keeps its
    /// agents and Send in step with the store and the start in flight.
    pub(super) fn start_composer(
        &mut self,
        workspace_id: &str,
        cx: &mut Context<Self>,
    ) -> Entity<Composer> {
        let log_drafts = self.debug_focus == Some(DebugFocus::Composer);
        let entity =
            self.start_composers
                .entry(workspace_id.to_owned())
                .or_insert_with(|| {
                    let workspace = workspace_id.to_owned();
                    let switch = start_mode_switch(cx.entity().downgrade(), workspace.clone());
                    let picker = PickerState::new(
                        Vec::new(),
                        Choice {
                            model: SharedString::default(),
                            effort: None,
                            fast: false,
                        },
                    );
                    let entity = cx.new(|cx| {
                        Composer::new(picker, Vec::new(), cx)
                            .leading_control(switch)
                            .voice_unavailable(VOICE_LATER)
                            .sends_empty()
                            .joined_top(true)
                    });
                    let events = cx.subscribe(
                        &entity,
                        move |shell, composer, event: &ComposerEvent, cx| match event {
                            ComposerEvent::DraftChanged if log_drafts => {
                                let draft = composer.read(cx).draft(cx);
                                let _ = writeln!(
                                    std::io::stderr(),
                                    "massorca-desktop: debug composer draft={draft:?}"
                                );
                            }
                            ComposerEvent::Send(prompt) => {
                                // The start page clears the prompt as it sends and gives it back on a refusal.
                                composer.update(cx, |composer, cx| composer.set_draft("", cx));
                                if workspace == HOME_START {
                                    shell.start_from_home(prompt, composer.clone(), cx);
                                } else {
                                    shell.start_session(&workspace, prompt, composer.clone(), cx);
                                }
                            }
                            ComposerEvent::ErrorAction => shell.open_general_settings(cx),
                            ComposerEvent::OpenMarketplace => shell
                                .open_marketplace(MarketplacePage::Category(ItemKind::Agent), cx),
                            ComposerEvent::AccessChanged(index) => {
                                shell.record_start_pick(&workspace, *index, composer.clone(), cx);
                                shell.remember_start_mode(&composer, *index, cx);
                            }
                            ComposerEvent::RefreshModels(agent) => {
                                shell.refresh_agent_models(*agent, cx);
                            }
                            ComposerEvent::ListingOpened(agent) => {
                                shell.open_agent_listing(*agent, cx);
                            }
                            ComposerEvent::ModelChanged(_) => {
                                // Refresh the access chip and chat support immediately for the newly picked agent.
                                shell.refresh_start_composer(&composer, &workspace, cx);
                                composer.update(cx, |_, cx| cx.notify());
                                cx.notify();
                            }
                            ComposerEvent::AttachFiles => {
                                shell.attach_start_files(&workspace, composer.clone(), cx);
                            }
                            ComposerEvent::PasteFromClipboard => {
                                shell.attach_start_clipboard(&workspace, &composer, cx);
                            }
                            ComposerEvent::DroppedFiles(paths) => {
                                shell.attach_start_paths(&workspace, paths, &composer, cx);
                            }
                            ComposerEvent::RemoveAttachment(id) => {
                                shell.remove_start_attachment(&workspace, *id, &composer, cx);
                            }
                            ComposerEvent::MentionQuery(query) => {
                                let target = if workspace == HOME_START {
                                    super::composer_mentions::ComposerMentionTarget::HomeStart
                                } else {
                                    super::composer_mentions::ComposerMentionTarget::Workspace(
                                        workspace.clone(),
                                    )
                                };
                                shell.handle_composer_mention_query(
                                    &target,
                                    composer.clone(),
                                    query.clone(),
                                    cx,
                                );
                            }
                            _ => {}
                        },
                    );
                    StartComposer {
                        entity,
                        mode: StartMode::default(),
                        picked: None,
                        applied_access_level: None,
                        applied_kind: None,
                        manual_access_override: false,
                        // Set by `refresh_start_composer`, which runs right after this composer is created.
                        chat: ChatAvailability::Available,
                        _events: events,
                    }
                })
                .entity
                .clone();
        self.refresh_start_composer(&entity, workspace_id, cx);
        entity
    }

    /// Whether Chat is available for `workspace`'s picked agent, as the page's last frame read it (decision 0101).
    pub(super) fn chat_availability(&self, workspace: &str, cx: &App) -> ChatAvailability {
        self.start_composers.get(workspace).map_or_else(
            || ChatAvailability::new(self.store.read(cx).state().agent_chat, None),
            |start| start.chat.clone(),
        )
    }

    /// Where a session started from `workspace`'s page opens: the switch's choice (Chat until it says otherwise),
    /// or Terminal while Chat is not available for the picked agent.
    pub(super) fn start_mode(&self, workspace: &str, cx: &App) -> StartMode {
        self.start_composers
            .get(workspace)
            .map(|composer| composer.mode)
            .unwrap_or_default()
            .offered(self.chat_availability(workspace, cx).is_available())
    }

    /// The switch's choice for `workspace`, kept with its composer so it survives redraws.
    pub(super) fn set_start_mode(
        &mut self,
        workspace: &str,
        mode: StartMode,
        cx: &mut Context<Self>,
    ) {
        if let Some(composer) = self.start_composers.get_mut(workspace) {
            composer.mode = mode;
            composer.entity.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    /// Refreshes every cached start composer (workspace start pages and `+ Create`) when store
    /// settings such as `sessions.default_access_level` change.
    pub(super) fn refresh_all_start_composers(&mut self, cx: &mut Context<Self>) {
        self.retry_timed_out_model_listings(cx);
        let targets: Vec<(String, Entity<Composer>)> = self
            .start_composers
            .iter()
            .map(|(workspace, start)| (workspace.clone(), start.entity.clone()))
            .collect();
        for (workspace, composer) in targets {
            self.refresh_start_composer(&composer, &workspace, cx);
        }
    }

    /// Keeps a start composer in step with the store: the kinds it offers, and why Send is off.
    fn refresh_start_composer(
        &mut self,
        composer: &Entity<Composer>,
        workspace_id: &str,
        cx: &mut Context<Self>,
    ) {
        let (choices, connected, kinds, agent_fast, brands) = {
            let state = self.store.read(cx).state();
            (
                session_kind_choices(&state.agent_kinds),
                state.connection.is_connected(),
                state.agent_kinds.clone(),
                state.agent_fast,
                {
                    let (installed, catalogue) = state.extension_lists();
                    agent_brands(installed, catalogue)
                },
            )
        };
        let installed_kinds: Vec<AgentKind> = kinds
            .iter()
            .filter(|kind| choices.iter().any(|choice| choice.id == kind.id))
            .cloned()
            .collect();
        let preselect = preselected_model(&installed_kinds).map(SharedString::from);
        let listings = &self.store.read(cx).state().agent_model_listings;
        let reasons = listing_reasons(listings);
        let featured = featured_rows(listings);
        let reading = self.store.read(cx).state().agent_model_reading.clone();
        composer.update(cx, |composer, cx| {
            composer.set_picker_agents(
                picker_agents(
                    &kinds, &choices, &brands, agent_fast, &reasons, &reading, &featured,
                ),
                preselect,
                cx,
            );
            // The picker says so and links to the Marketplace; a list not read yet is not "none installed".
            composer.set_no_agents_installed(connected && choices.is_empty(), cx);
            // Fast needs the service's speed (`agent-fast/1`) and a model that takes it; the picker says why it is off.
            composer.set_picker_fast_reason(fast_reason(agent_fast).map(SharedString::from), cx);
        });
        let chosen = composer
            .read(cx)
            .picker()
            .read(cx)
            .state()
            .choice()
            .model
            .clone();
        // The mode chip follows the chosen kind and `sessions.default_access_level`; a manual pick
        // persists across refreshes until the setting, selected agent, or mode list changes.
        let default_level = DefaultAccessLevel::from_setting(
            self.store
                .read(cx)
                .state()
                .config_value(DEFAULT_ACCESS_LEVEL_KEY),
        );
        let chosen_kind = choice_kind(&kinds, chosen.as_ref());
        let chosen_kind_id = chosen_kind.map(|kind| kind.id.clone());
        let (prev_level, prev_kind) = self
            .start_composers
            .get(workspace_id)
            .map(|start| (start.applied_access_level, start.applied_kind.clone()))
            .unwrap_or((None, None));
        let level_changed = prev_level != Some(default_level);
        let kind_changed = prev_kind != chosen_kind_id;
        let (modes, details, tags, resolved_selection) =
            chosen_kind.map_or_else(Default::default, |kind| {
                let choices = start_choices(kind);
                let resolved = if default_level == DefaultAccessLevel::AgentDefault {
                    // Under AgentDefault, restore the last non-bypass pick for this kind if any.
                    let saved = crate::ui_state::saved_start_mode(cx, &kind.id);
                    let remembered = remembered_mode(kind, saved.as_deref()).map(str::to_owned);
                    select_resolved_mode(kind, &choices, remembered.as_deref(), false)
                } else {
                    let target = resolve_default_access_mode(kind, default_level);
                    select_resolved_mode(
                        kind,
                        &choices,
                        target.as_deref(),
                        default_level == DefaultAccessLevel::Max,
                    )
                };
                (
                    access_modes(&choices),
                    access_details(&choices),
                    access_tags(&choices),
                    resolved,
                )
            });
        let modes_changed = composer.read(cx).access_modes() != modes.as_slice();
        let should_apply = modes_changed || level_changed || kind_changed;
        composer.update(cx, |composer, cx| {
            let keep = if should_apply {
                resolved_selection.0
            } else {
                composer.access_index()
            };
            composer.set_access_modes(modes, keep, cx);
            composer.set_access_details(details, cx);
            composer.set_access_tags(tags, cx);
        });
        if let Some(start) = self.start_composers.get_mut(workspace_id) {
            start.applied_access_level = Some(default_level);
            start.applied_kind = chosen_kind_id;
            if should_apply {
                start.manual_access_override = false;
                start.picked = resolved_selection.1;
            }
        }
        // Chat follows the picked agent: its chat support, or no agent picked yet.
        let chat = {
            let state = self.store.read(cx).state();
            let agent = choice_kind(&state.agent_kinds, chosen.as_ref());
            ChatAvailability::new(
                state.agent_chat,
                agent.map(|kind| (kind.name.as_str(), state.agent_kind_chat.get(&kind.id))),
            )
        };
        if let Some(start) = self.start_composers.get_mut(workspace_id) {
            start.chat = chat;
        }
        let kind_chosen =
            chosen_kind.is_some_and(|kind| choices.iter().any(|choice| choice.id == kind.id));
        let starting = self
            .start_pending
            .as_ref()
            .filter(|pending| pending.workspace == workspace_id);
        let no_project = workspace_id == HOME_START
            && home_choice(
                &self.store.read(cx).state().projects,
                self.home_project.as_ref(),
            )
            .is_none();
        let reason = send_reason(connected, !choices.is_empty(), kind_chosen, starting)
            .or_else(|| no_project.then(|| ADD_A_PROJECT.to_owned()))
            .map(SharedString::from);
        composer.update(cx, |composer, cx| composer.set_send_unavailable(reason, cx));
    }

    /// Sends the first prompt of a new session with the chosen kind. Nothing shows as started until the
    /// service answers.
    fn start_session(
        &mut self,
        workspace: &str,
        prompt: &str,
        composer: Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let (kind, permission_mode) = match self.chosen_start(&composer, cx) {
            Ok(chosen) => chosen,
            Err(refusal) => return refuse_send(prompt, &composer, refusal, cx),
        };
        let options = self.chosen_options(&composer, cx);
        let grid = self.start_grid(cx);
        let pending_attachments = self.take_pending_start_attachments(workspace);
        let staged_attachments = if !pending_attachments.is_empty() {
            let root = self.workspace_root_for_id(workspace, cx);
            match super::composer_attachments::stage_attachments_into_or_fallback(
                &pending_attachments,
                root.as_deref(),
            ) {
                Ok(paths) => {
                    composer.update(cx, |composer, cx| composer.set_attachments(Vec::new(), cx));
                    paths
                }
                Err(reason) => {
                    self.restore_pending_start_attachments(
                        workspace,
                        pending_attachments,
                        &composer,
                        cx,
                    );
                    return refuse_send(prompt, &composer, reason, cx);
                }
            }
        } else {
            Vec::new()
        };
        let params = start_params(
            Some(workspace),
            &kind.id,
            prompt,
            permission_mode,
            options,
            grid,
        );
        let chat = self.start_mode(workspace, cx) == StartMode::Chat;
        self.start_pending = Some(StartingSession {
            workspace: workspace.to_owned(),
            kind_name: kind.name,
        });
        let workspace_key = workspace.to_owned();
        let prompt = prompt.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = service
                .start_session_with_attachments(params, staged_attachments, chat)
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if answer.is_err() && !pending_attachments.is_empty() {
                    shell.restore_pending_start_attachments(
                        &workspace_key,
                        pending_attachments,
                        &composer,
                        cx,
                    );
                }
                shell.finish_start(&prompt, composer, answer, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Remembers the explicit mode picked on the chip of `composer`'s kind; picking the CLI's default clears it.
    fn remember_start_mode(
        &self,
        composer: &Entity<Composer>,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let chosen = composer
            .read(cx)
            .picker()
            .read(cx)
            .state()
            .choice()
            .model
            .to_string();
        let Some(declared) = choice_kind(&self.store.read(cx).state().agent_kinds, &chosen) else {
            return;
        };
        let mode = start_choices(declared)
            .get(index)
            .and_then(|choice| choice.id.clone());
        let kind = declared.id.clone();
        ui_state::remember_start_mode(cx, &kind, mode.as_deref());
    }

    /// The model, effort and speed `composer`'s picker chose, sent only when the service offers them. Fast is sent
    /// only when the person chose it on a model that takes it and the service offers `agent-fast/1`.
    pub(super) fn chosen_options(&self, composer: &Entity<Composer>, cx: &App) -> StartOptions {
        let state = self.store.read(cx).state();
        let picker = composer.read(cx).picker().read(cx).state();
        let mut options = picked_options(picker, state.agent_options, &state.agent_kinds);
        options.fast = (state.agent_fast && picker.choice().fast).then_some(true);
        options
    }

    /// The composer's chosen kind, and the permission mode its access chip picked; or the refusal Send
    /// shows when no agent is installed or none is chosen.
    pub(super) fn chosen_start(
        &self,
        composer: &Entity<Composer>,
        cx: &App,
    ) -> Result<(KindChoice, Option<String>), String> {
        let chosen = composer
            .read(cx)
            .picker()
            .read(cx)
            .state()
            .choice()
            .model
            .to_string();
        let kinds = &self.store.read(cx).state().agent_kinds;
        let installed = session_kind_choices(kinds);
        if installed.is_empty() {
            return Err(NO_AGENTS_INSTALLED.to_owned());
        }
        let kind = choice_kind(kinds, &chosen)
            .and_then(|declared| installed.into_iter().find(|kind| kind.id == declared.id))
            .ok_or_else(|| CHOOSE_AN_AGENT.to_owned())?;
        // `session_kind_choices` lists only kinds that can start, so an unavailable kind is refused above.
        let shown = kinds
            .iter()
            .find(|declared| declared.id == kind.id)
            .and_then(|declared| {
                let composer = composer.read(cx);
                sent_mode(
                    &start_choices(declared),
                    composer.access_modes(),
                    composer.access_index(),
                )
            });
        // A mode goes out only when the person picked it for this kind and the chip still shows it.
        let picked = self
            .start_composers
            .values()
            .find(|start| start.entity == *composer)
            .and_then(|start| start.picked.as_ref())
            .filter(|(picked_kind, _)| *picked_kind == kind.id)
            .map(|(_, mode)| mode.clone());
        let permission_mode = shown.filter(|mode| picked.as_ref() == Some(mode));
        Ok((kind, permission_mode))
    }

    /// Records the chip entry the person chose on a start composer, by mode id; the CLI's default clears it.
    fn record_start_pick(
        &mut self,
        workspace: &str,
        index: usize,
        composer: Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let chosen = composer
            .read(cx)
            .picker()
            .read(cx)
            .state()
            .choice()
            .model
            .to_string();
        let picked =
            choice_kind(&self.store.read(cx).state().agent_kinds, &chosen).and_then(|kind| {
                let mode = start_choices(kind).get(index)?.id.clone()?;
                Some((kind.id.clone(), mode))
            });
        if let Some(start) = self.start_composers.get_mut(workspace) {
            start.picked = picked;
            start.manual_access_override = true;
        }
    }

    /// Keeps the data-folder banner in step with the last answer: on after `profile.unsafe_location`,
    /// off after any call goes through.
    pub(super) fn note_refusal(&mut self, refusal: Option<&Refusal>) {
        match refusal {
            None => self.profile_unsafe = false,
            Some(refusal) if refusal.code() == Some(codes::PROFILE_UNSAFE_LOCATION) => {
                self.profile_unsafe = true;
            }
            Some(_) => {}
        }
    }

    /// The service's answer to a start. The session opens in the Canvas once the Sidebar lists it; a terminal session's
    /// terminal then takes the keyboard, and a chat session's composer does. A chat the service could not run started
    /// as a terminal session, which says why above it. A refusal gives the prompt back to the composer with its sentence.
    pub(super) fn finish_start(
        &mut self,
        prompt: &str,
        composer: Entity<Composer>,
        answer: Result<StartedSession, Refusal>,
        cx: &mut Context<Self>,
    ) {
        self.start_pending = None;
        self.note_refusal(answer.as_ref().err());
        match answer {
            Ok(started) => {
                composer.update(cx, |composer, cx| composer.set_error(None, cx));
                // Both arms open the started session in the Canvas (owner ruling 2026-11-25): the session the person
                // started is what they see.
                let session = started.session;
                if session.run == RunType::Chat {
                    self.focus_started_chat = Some(session.id.clone());
                } else {
                    self.focus_started_terminal = session.terminal_id.clone();
                }
                if let Some(why) = started.fell_back {
                    self.session_notices.insert(
                        session.id.clone(),
                        format!("Started a terminal session instead of a chat: {why}"),
                    );
                }
                self.model.open_started_session(session.id);
            }
            Err(refusal) => composer.update(cx, |composer, cx| {
                composer.set_draft(prompt, cx);
                composer.set_error(Some(start_refusal_sentence(&refusal).into()), cx);
                if matches!(refusal, Refusal::PathTooLong { .. }) {
                    composer.set_error_action(Some(CHANGE_FOLDER_ACTION.into()), cx);
                }
            }),
        }
        cx.notify();
    }

    /// Opens Settings at General, where the workspace folder is set.
    pub(super) fn open_general_settings(&mut self, cx: &mut Context<Self>) {
        self.open_settings(
            crate::model::settings_sections::SettingsSection::General,
            cx,
        );
    }

    /// Puts the focus in the selected workspace's start page composer (the debug focus).
    pub(super) fn focus_start_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.model.selected_workspace().map(str::to_owned) else {
            return;
        };
        let composer = self.start_composer(&id, cx);
        composer.update(cx, |composer, cx| composer.focus(window, cx));
    }
}

/// Send was refused before any call: the prompt goes back with the reason above the composer.
pub(super) fn refuse_send(
    prompt: &str,
    composer: &Entity<Composer>,
    refusal: String,
    cx: &mut Context<Shell>,
) {
    composer.update(cx, |composer, cx| {
        composer.set_draft(prompt, cx);
        composer.set_error(Some(refusal.into()), cx);
    });
    cx.notify();
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};
    use massorca_protocol::methods::agents::{AgentKind, PackageState, PermissionMode};
    use massorca_protocol::methods::config::ConfigValue;
    use massorca_ui::components::composer::ComposerEvent;
    use serde_json::json;

    use crate::model::home_start::HOME_START;
    use crate::model::marketplace::UnavailableMarketplace;
    use crate::model::permission_modes::DEFAULT_ACCESS_LEVEL_KEY;
    use crate::model::teams::{TeamsSource, UnavailableTeams};
    use crate::service::fixtures::{agent_kind, project, workspace};
    use crate::service::{ConnectionState, Script, StoreUpdate};
    use crate::shell::{Shell, bind_keys};
    use crate::store::ServiceStore;
    use gpui::AppContext;
    use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

    fn mode(id: &str, label: &str, bypass: bool) -> PermissionMode {
        PermissionMode {
            id: id.into(),
            label: label.into(),
            description: Some(format!("{label} description")),
            bypass,
            ..crate::service::fixtures::base_permission_mode()
        }
    }

    fn claude() -> AgentKind {
        let mut kind = agent_kind("claude", "Claude", PackageState::Enabled);
        kind.permission_modes = vec![
            mode("default", "Manual", false),
            mode("acceptEdits", "Edit automatically", false),
            mode("plan", "Plan", false),
            mode("auto", "Auto", false),
            mode("bypassPermissions", "Bypass permissions", true),
        ];
        kind.default_permission_mode = Some("auto".into());
        kind
    }

    fn codex() -> AgentKind {
        let mut kind = agent_kind("codex", "Codex", PackageState::Enabled);
        kind.permission_modes = vec![
            mode("auto", "Auto", false),
            mode("read-only", "Safe read-only browsing", false),
            mode("full-access", "Dangerous full access", true),
        ];
        kind.default_permission_mode = Some("auto".into());
        kind
    }

    fn setup_shell(
        cx: &mut TestAppContext,
    ) -> (
        gpui::Entity<Shell>,
        UnboundedSender<StoreUpdate>,
        Script,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            massorca_ui::Theme::set(massorca_ui::Appearance::Dark, cx);
            bind_keys(cx);
        });
        let (updates, rx) = unbounded_channel();
        let (handle, script) = crate::service::ServiceHandle::scripted();
        let (shell, cx) = cx.add_window_view(|window, cx| {
            let store = cx.new(|cx| ServiceStore::following(rx, cx));
            Shell::with_store(
                store,
                Some(handle),
                None,
                UnavailableTeams.teams(),
                Box::new(UnavailableMarketplace),
                window,
                cx,
            )
        });
        updates
            .send(StoreUpdate::Connection(ConnectionState::Connected {
                server: "massorca".into(),
                version: "0.1.0".into(),
            }))
            .expect("store listens");
        updates
            .send(StoreUpdate::Resync {
                projects: vec![project("p1", "alpha")],
                workspaces: vec![workspace("w1", "p1", "fix-login", 1)],
            })
            .expect("store listens");
        updates
            .send(StoreUpdate::AgentKindsResync(vec![claude(), codex()]))
            .expect("store listens");
        cx.run_until_parked();
        (shell, updates, script, cx)
    }

    fn set_access_level(
        updates: &UnboundedSender<StoreUpdate>,
        cx: &mut VisualTestContext,
        level: &str,
    ) {
        updates
            .send(StoreUpdate::ConfigChanged(ConfigValue {
                owner: "core".into(),
                key: DEFAULT_ACCESS_LEVEL_KEY.into(),
                value: json!(level),
                default: json!("agent_default"),
                is_default: level == "agent_default",
                ..Default::default()
            }))
            .expect("store listens");
        cx.run_until_parked();
    }

    #[gpui::test]
    fn reactive_default_access_level_updates_chip_for_setting_and_agent_changes_while_respecting_manual_override(
        cx: &mut TestAppContext,
    ) {
        let (shell, updates, mut script, cx) = setup_shell(cx);
        shell.update(cx, |shell, _| shell.model.open_workspace("w1"));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let composer = shell.update(cx, |shell, cx| shell.start_composer("w1", cx));
        assert_eq!(
            composer.read_with(cx, |c, _| c.access_index()),
            0,
            "starts at Claude default Auto"
        );

        // Changing setting to Max immediately selects Claude's bypass mode and sends it.
        set_access_level(&updates, cx, "max");
        let (idx, bypass) = composer.read_with(cx, |c, _| {
            let i = c.access_index();
            (i, c.access_modes()[i].bypass)
        });
        assert_eq!(idx, 4);
        assert!(bypass);

        let (kind, mode_id) =
            shell.read_with(cx, |shell, cx| shell.chosen_start(&composer, cx).unwrap());
        assert_eq!(kind.id, "claude");
        assert_eq!(mode_id.as_deref(), Some("bypassPermissions"));

        // Manually overriding the chip sticks across unrelated store updates.
        composer.update(cx, |c, cx| {
            c.set_access(3, cx);
            cx.emit(ComposerEvent::AccessChanged(3));
        });
        cx.run_until_parked();
        updates
            .send(StoreUpdate::AgentOptionsOffered(true))
            .expect("store listens");
        cx.run_until_parked();
        assert_eq!(composer.read_with(cx, |c, _| c.access_index()), 3);
        assert!(shell.read_with(cx, |shell, _| {
            shell.start_composers["w1"].manual_access_override
        }));

        // Changing agent to Codex immediately updates chip to Codex's Max mode (full-access).
        composer.update(cx, |c, cx| {
            c.picker().update(cx, |picker, cx| {
                picker.set_choice(
                    massorca_ui::components::model_picker::Choice {
                        model: "codex".into(),
                        effort: None,
                        fast: false,
                    },
                    cx,
                );
            });
            cx.emit(ComposerEvent::ModelChanged(
                massorca_ui::components::model_picker::Choice {
                    model: "codex".into(),
                    effort: None,
                    fast: false,
                },
            ));
        });
        cx.run_until_parked();
        let (kind, mode_id) =
            shell.read_with(cx, |shell, cx| shell.chosen_start(&composer, cx).unwrap());
        assert_eq!(kind.id, "codex");
        assert_eq!(mode_id.as_deref(), Some("full-access"));

        // Changing setting to ReadOnly updates Codex chip immediately to read-only.
        set_access_level(&updates, cx, "read_only");
        let (_, mode_id) =
            shell.read_with(cx, |shell, cx| shell.chosen_start(&composer, cx).unwrap());
        assert_eq!(mode_id.as_deref(), Some("read-only"));

        // Verify Home Start (`+ Create`) also receives reactive default access level updates.
        let home_composer = shell.update(cx, |shell, cx| shell.start_composer(HOME_START, cx));
        set_access_level(&updates, cx, "max");
        let (home_kind, home_mode) = shell.read_with(cx, |shell, cx| {
            shell.chosen_start(&home_composer, cx).unwrap()
        });
        assert_eq!(home_kind.id, "claude");
        assert_eq!(home_mode.as_deref(), Some("bypassPermissions"));
        assert!(script.next().is_none());
    }

    #[gpui::test]
    fn start_page_and_home_create_wire_clipboard_bmp_drop_remove_and_staging(
        cx: &mut TestAppContext,
    ) {
        use gpui::{ClipboardItem, Image, ImageFormat};
        use std::io::Cursor;

        let (shell, updates, mut script, cx) = setup_shell(cx);
        let ws_dir = tempfile::tempdir().expect("workspace tempdir");
        let mut ws = workspace("w1", "p1", "fix-login", 1);
        ws.path = ws_dir.path().to_string_lossy().into_owned();
        updates
            .send(StoreUpdate::Resync {
                projects: vec![project("p1", "alpha")],
                workspaces: vec![ws],
            })
            .expect("store listens");
        cx.run_until_parked();

        // Build a 4x4 BMP image (simulating Windows Win+Shift+S / PrintScreen CF_DIB).
        let img = image::DynamicImage::ImageRgba8(image::ImageBuffer::from_pixel(
            4,
            4,
            image::Rgba([20, 120, 220, 255]),
        ));
        let mut bmp = Vec::new();
        img.write_to(&mut Cursor::new(&mut bmp), image::ImageFormat::Bmp)
            .expect("encode bmp");
        let gpui_bmp = Image::from_bytes(ImageFormat::Bmp, bmp);

        // 1. `+ Create` (`HOME_START`) supports paste, drop, preview chips, and remove.
        let home_composer = shell.update(cx, |shell, cx| shell.start_composer(HOME_START, cx));
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_image(&gpui_bmp)));
        home_composer.update(cx, |_, cx| cx.emit(ComposerEvent::PasteFromClipboard));
        cx.run_until_parked();

        let (count, first_id, first_name, has_preview) = home_composer.read_with(cx, |c, _| {
            let atts = c.attachments();
            let first = atts.first().cloned();
            let preview = first
                .as_ref()
                .and_then(|a| c.attachment_preview(a.id))
                .and_then(|p| p.image_source())
                .is_some();
            (
                atts.len(),
                first.as_ref().map(|a| a.id).unwrap_or(0),
                first.map(|a| a.name.to_string()).unwrap_or_default(),
                preview,
            )
        });
        assert_eq!(count, 1);
        assert!(first_name.ends_with(".png"));
        assert!(has_preview);

        home_composer.update(cx, |_, cx| {
            cx.emit(ComposerEvent::RemoveAttachment(first_id))
        });
        cx.run_until_parked();
        assert_eq!(home_composer.read_with(cx, |c, _| c.attachments().len()), 0);

        // 2. Workspace start page stages pending attachments into `<workspace_root>/.massorca/attachments/` on send.
        let ws_composer = shell.update(cx, |shell, cx| shell.start_composer("w1", cx));
        let ext_dir = tempfile::tempdir().expect("external tempdir");
        let ext_file = ext_dir.path().join("brief.md");
        std::fs::write(&ext_file, b"# Brief").expect("write brief");
        ws_composer.update(cx, |_, cx| {
            cx.emit(ComposerEvent::DroppedFiles(vec![ext_file]));
            cx.emit(ComposerEvent::PasteFromClipboard);
        });
        cx.run_until_parked();
        assert_eq!(ws_composer.read_with(cx, |c, _| c.attachments().len()), 2);

        ws_composer.update(cx, |_, cx| cx.emit(ComposerEvent::Send("go".to_owned())));
        cx.run_until_parked();
        assert_eq!(ws_composer.read_with(cx, |c, _| c.attachments().len()), 0);
        let staged_dir = ws_dir.path().join(".massorca").join("attachments");
        let staged_entries: Vec<_> = std::fs::read_dir(&staged_dir)
            .expect("staged dir exists")
            .filter_map(Result::ok)
            .collect();
        assert_eq!(staged_entries.len(), 2);

        // Consume the started command cleanly.
        let _ = script.next();
    }
}
