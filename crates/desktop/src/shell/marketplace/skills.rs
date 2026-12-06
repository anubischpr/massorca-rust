//! The Skills section of the Skills category: the skills agent tools keep on the host the Marketplace shows (SKL-01).
//! It reads when the page opens, when the picked host changes and on Refresh, and shows pv96's states for each answer.

use std::collections::{BTreeMap, BTreeSet};

use gpui::{
    AnyElement, App, Context, Global, IntoElement, ParentElement, Role, SharedString, Styled,
    WeakEntity, div, prelude::*, px,
};
use massorca_protocol::methods::skill_delete::{
    SkillTrashEntry, SkillsDeletePreviewResult, SkillsDeleteResult, SkillsTrashPurgeParams,
    SkillsTrashPurgeResult, SkillsTrashRestoreResult,
};
use massorca_protocol::methods::skill_placement::{
    PlacementAgent, PlacementState, SkillPlacementResult,
};
use massorca_ui::components::badge::Badge;
use massorca_ui::components::banner::{Banner, BannerVariant};
use massorca_ui::components::button::{Button, ButtonVariant};
use massorca_ui::components::empty_state::{EmptyState, EmptyStateVariant};
use massorca_ui::components::error_state::{ErrorState, ErrorStateVariant};
use massorca_ui::components::list_row::{ListRow, RowLeading};
use massorca_ui::tokens::{SPACE_1, SPACE_2, SPACE_3, TYPE_BODY_SM, TYPE_LABEL};
use massorca_ui::{ActiveTheme, IconName, TextStyled};

use super::MarketplaceFrame;
use super::catalogue::{identity_mark, row_leading};
use super::host_pick::effective_target;
use super::item_images;
use crate::model::marketplace::{
    BundledAction, BundledRow, HostTarget, ItemKind, ManagedRow, RootRow, SkillRow,
    bundled_review_sentence, bundled_rows, deletable_skill_ids, delete_result_sentence,
    detected_agents, managed_rows, place_review_sentence, plan_detail_lines, purge_result_sentence,
    remove_review_sentence, result_sentence, root_rows, search_skills, skill_count_line,
    skill_rows, trash_rows,
};
use crate::model::navigation::{MarketplacePage, Page};
use crate::service::{
    PlacementAnswer, PlacementCall, PlacementOutcome, Refusal, ServiceHandle, SkillsListing,
};
use crate::shell::Shell;

/// What the section says while the service it reads through is not connected.
const NOT_CONNECTED: &str = "The service is not connected.";

/// What the section shows for the host it is aimed at.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum SkillsPanel {
    /// The newest read has not been answered yet.
    Scanning,
    /// The host predates skill discovery; the sentence asks for an update.
    UpdateNeeded(String),
    /// The read failed; the sentence says why.
    Refused(String),
    /// The skills the host found, and the roots it read or skipped.
    Found {
        rows: Vec<SkillRow>,
        roots: Vec<RootRow>,
    },
}

/// The host the section lists, as it reads in a sentence, and what the section shows for it.
pub(super) struct SkillsSection {
    pub(super) host: String,
    pub(super) host_key: Option<String>,
    pub(super) skills_request: u64,
    pub(super) panel: SkillsPanel,
    pub(super) roots_open: bool,
    /// Whether the shown host is This computer, the only host skills are placed on.
    pub(super) local: bool,
    /// Skill IDs on the shown host eligible for local deletion (`Home` or `Repo`).
    pub(super) deletable: BTreeSet<String>,
    /// The placement waiting for the owner's confirmation, if one is open.
    pub(super) review: Option<PlacementReview>,
    /// The newest placement answer: the preview under review, or the note of the last change.
    pub(super) answer: Option<PlacementAnswer>,
    /// The skills MassOrca placed on This computer, by name.
    pub(super) placed: Vec<ManagedRow>,
    /// The MassOrca skills this build ships, with their state on This computer; empty on a paired host.
    pub(super) bundled: Vec<BundledRow>,
}

/// A placement or deletion the owner must confirm: placement reviews show inline; delete/purge render in `dialogs.rs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum PlacementReview {
    Place {
        skill_id: String,
        name: String,
        request: u64,
        details_open: bool,
    },
    Remove {
        name: String,
    },
    /// The install or update of a MassOrca skill, for the agents the review names (SKL-04).
    Bundled {
        name: String,
        update: bool,
        agents: Vec<PlacementAgent>,
    },
    /// Safe deletion preview + confirmation dialog for an eligible local skill (SKL-14).
    Delete {
        host: Option<String>,
        skill_id: String,
        name: String,
        request: u64,
        preview: Option<SkillsDeletePreviewResult>,
        loading: bool,
        sending: bool,
        error: Option<String>,
    },
    /// Explicit manual purge confirmation dialog for trashed skills (SKL-14).
    TrashPurge {
        host: Option<String>,
        trash_ids: Vec<String>,
        all: bool,
        label: String,
        count: usize,
        sending: bool,
        error: Option<String>,
    },
}

/// Per-host trash drawer state in `Marketplace > Skills` (SKL-14).
#[derive(Default)]
struct SkillTrashState {
    by_host: BTreeMap<Option<String>, HostTrashState>,
    next_request: u64,
}

impl Global for SkillTrashState {}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct HostTrashState {
    awaited_skills_request: Option<u64>,
    latest_request: u64,
    listing: TrashListing,
    drawer_open: Option<bool>,
    restoring_id: Option<String>,
    notice: Option<(bool, String)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum TrashListing {
    #[default]
    Loading,
    Found(Vec<SkillTrashEntry>),
    UpdateNeeded,
    Refused(String),
}

impl Shell {
    /// The host the Marketplace shows: the pick while it is offered, otherwise This computer.
    pub(in crate::shell) fn shown_target(&self) -> HostTarget {
        effective_target(self.marketplace_pick.target(), &self.marketplace_offers)
    }

    /// Reads the skills of `target` under a new request; only the newest request is awaited, so an older answer never shows.
    pub(in crate::shell) fn read_skills(&mut self, target: &HostTarget, refresh: bool) {
        self.marketplace_skills_request += 1;
        let request = self.marketplace_skills_request;
        let Some(service) = self.service.clone() else {
            return;
        };
        match target {
            HostTarget::Local => {
                // Why: the placed and bundled lists answer under placement numbers, the ones a change refreshes them with.
                let listed = self.next_placement_request();
                service.read_skills(request, refresh);
                service.skill_placement(listed, PlacementCall::Managed);
                service.skill_placement(listed, PlacementCall::BundledList);
            }
            HostTarget::Paired(name) => service.read_host_skills(name.clone(), request, refresh),
        }
    }

    /// Whether the Skills category is the page on screen.
    pub(in crate::shell) fn on_skills_page(&self) -> bool {
        self.model.navigation().page
            == Page::Marketplace(MarketplacePage::Category(ItemKind::Skill))
    }

    /// The request number of the next placement call; only the newest request's answer is shown.
    pub(in crate::shell) fn next_placement_request(&mut self) -> u64 {
        self.marketplace_placement_request += 1;
        self.marketplace_placement_request
    }

    /// Asks for the removal of the copies MassOrca placed for a skill; the Skills page shows the review to confirm.
    pub(in crate::shell) fn ask_remove_placement(&mut self, name: String, cx: &mut Context<Self>) {
        self.marketplace_placement_review = Some(PlacementReview::Remove { name });
        cx.notify();
    }
}

/// What the section shows for an answer; `host` is the paired host's name, or None for This computer.
pub(super) fn panel(
    listing: Option<&SkillsListing>,
    host: Option<&str>,
    connected: bool,
) -> SkillsPanel {
    match listing {
        Some(SkillsListing::Found(found)) => SkillsPanel::Found {
            rows: skill_rows(found),
            roots: root_rows(found),
        },
        Some(SkillsListing::UpdateNeeded) => SkillsPanel::UpdateNeeded(match host {
            Some(name) => format!("Update MassOrca on {name} first."),
            None => "Update MassOrca first.".to_owned(),
        }),
        Some(SkillsListing::Refused(refusal)) => SkillsPanel::Refused(refusal.sentence()),
        None if host.is_none() && !connected => SkillsPanel::Refused(NOT_CONNECTED.to_owned()),
        None => SkillsPanel::Scanning,
    }
}

/// The section for the host the Marketplace shows, from the answer to that host's newest read.
pub(super) fn section_of(shell: &Shell, cx: &App) -> SkillsSection {
    let state = shell.store.read(cx).state();
    let target = shell.shown_target();
    let host = match &target {
        HostTarget::Local => None,
        HostTarget::Paired(name) => Some(name.as_str()),
    };
    let answer = state
        .skills
        .get(&host.map(str::to_owned))
        .filter(|read| read.request == shell.marketplace_skills_request)
        .map(|read| &read.listing);
    let shown = panel(answer, host, state.connection.is_connected());
    // Why: the bundled rows wait for This computer's scan, so Install knows the agent folders it writes to.
    let bundled = match state.bundled.as_ref().map(|held| &held.outcome) {
        Some(PlacementOutcome::Bundled(skills))
            if host.is_none() && matches!(shown, SkillsPanel::Found { .. }) =>
        {
            bundled_rows(skills)
        }
        _ => Vec::new(),
    };
    let deletable = match answer {
        Some(SkillsListing::Found(found)) => deletable_skill_ids(found),
        _ => BTreeSet::new(),
    };
    SkillsSection {
        roots_open: shell.marketplace_roots_open,
        host: match &target {
            HostTarget::Local => "this computer".to_owned(),
            HostTarget::Paired(name) => name.clone(),
        },
        host_key: host.map(str::to_owned),
        skills_request: shell.marketplace_skills_request,
        panel: shown,
        local: host.is_none(),
        deletable,
        review: shell.marketplace_placement_review.clone(),
        answer: state.placement.clone(),
        placed: match state.managed.as_ref().map(|held| &held.outcome) {
            Some(PlacementOutcome::Managed(skills)) => managed_rows(skills),
            _ => Vec::new(),
        },
        bundled,
    }
}

/// The Skills section under the toolbar: the host's skills with Refresh, and pv96's states (SKL-01).
pub(super) fn skills_section(frame: &MarketplaceFrame, cx: &mut App) -> AnyElement {
    let theme = *cx.theme();
    let p = &theme.palette;
    let trash = ensure_trash_loaded(frame, cx);
    let trash_offered = matches!(trash.listing, TrashListing::Found(_));
    let section = &frame.skills;
    let title = format!("Found on {}", section.host);
    let count = match &section.panel {
        SkillsPanel::Found { rows, roots } => format!(
            "{} · {}",
            skill_count_line(rows.len()),
            source_count_line(roots)
        ),
        _ => String::new(),
    };
    let report = match &section.panel {
        SkillsPanel::Found { roots, .. } => {
            Some(roots_report(frame, roots, section.roots_open, cx))
        }
        _ => None,
    };
    let body = match &section.panel {
        SkillsPanel::Scanning => div()
            .text_style(TYPE_BODY_SM)
            .text_color(p.text.tertiary)
            .child("Scanning skills")
            .into_any_element(),
        SkillsPanel::UpdateNeeded(sentence) => Banner::new(
            SharedString::from("marketplace-skills-update"),
            BannerVariant::Info,
            sentence.clone(),
        )
        .into_any_element(),
        SkillsPanel::Refused(sentence) => {
            let shell = frame.shell.clone();
            ErrorState::new("marketplace-skills-error", "Could not scan skills")
                .variant(ErrorStateVariant::Section)
                .explanation(sentence.clone())
                .on_retry(move |_, cx| refresh_skills(&shell, cx))
                .into_any_element()
        }
        SkillsPanel::Found { rows, .. } => found_body(frame, rows, trash_offered, cx),
    };
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .min_w_0()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_1))
                        .child(
                            div()
                                .id("marketplace-skills-heading")
                                .role(Role::Heading)
                                .aria_label(SharedString::from(title.clone()))
                                .text_style(TYPE_LABEL)
                                .text_color(p.text.primary)
                                .child(SharedString::from(title)),
                        )
                        .child(
                            div()
                                .text_style(TYPE_BODY_SM)
                                .text_color(p.text.tertiary)
                                .child(SharedString::from(count)),
                        ),
                )
                .child(refresh_button(frame)),
        )
        .children(bundled_group(frame, cx))
        .child(body)
        .child(placement_panel(frame, cx))
        .children(trash_section(frame, &trash, cx))
        .children(report)
        .into_any_element()
}

/// The skills of the host as list rows, or the state that says why there are none to list.
fn found_body(
    frame: &MarketplaceFrame,
    rows: &[SkillRow],
    trash_offered: bool,
    cx: &App,
) -> AnyElement {
    if rows.is_empty() {
        return EmptyState::new("marketplace-skills-empty", "No skills found")
            .variant(EmptyStateVariant::Section)
            .explanation("The scanned skill folders are empty. Refresh after adding a skill.")
            .action(refresh_button(frame))
            .into_any_element();
    }
    let matches = search_skills(rows, &frame.query);
    if matches.is_empty() {
        return EmptyState::new("marketplace-skills-empty", "No matches")
            .variant(EmptyStateVariant::Section)
            .explanation("No skill matches the current search and filters.")
            .into_any_element();
    }
    let mut list = div().flex().flex_col();
    for row in matches {
        list = list.child(skill_row(frame, row, trash_offered, cx));
    }
    list.into_any_element()
}

/// One skill as a list row: its icon, name, description, agents/root, Place (home local) and Delete (home/repo).
fn skill_row(
    frame: &MarketplaceFrame,
    row: &SkillRow,
    trash_offered: bool,
    cx: &App,
) -> AnyElement {
    let theme = *cx.theme();
    let mut item = ListRow::new(
        SharedString::from(format!("marketplace-skill-{}", row.id)),
        row.name.clone(),
    )
    .leading(RowLeading::Icon(IconName::WandSparkles));
    if let Some(description) = &row.description {
        item = item.secondary(description.clone());
    }
    let mut trailing = div().flex().items_center().gap(px(SPACE_2)).child(
        div()
            .text_style(TYPE_BODY_SM)
            .text_color(theme.palette.text.tertiary)
            .child(trailing_text(row)),
    );
    if frame.skills.local && row.placeable {
        trailing = trailing.child(place_button(frame, row));
    }
    if trash_offered && frame.skills.deletable.contains(&row.id) {
        trailing = trailing.child(delete_button(frame, row));
    }
    item.trailing(trailing).into_any_element()
}

fn delete_button(frame: &MarketplaceFrame, row: &SkillRow) -> Button {
    let shell = frame.shell.clone();
    let host = frame.skills.host_key.clone();
    let (skill_id, name) = (row.id.clone(), row.name.clone());
    Button::new(format!("marketplace-skill-delete-{}", row.id), "Delete")
        .variant(ButtonVariant::Secondary)
        .leading_icon(IconName::Trash2)
        .on_click(move |_, cx| {
            let _ = shell.update(cx, |shell, cx| {
                shell.start_skill_delete(host.clone(), skill_id.clone(), name.clone(), cx);
            });
        })
}

fn place_button(frame: &MarketplaceFrame, row: &SkillRow) -> Button {
    let shell = frame.shell.clone();
    let (skill_id, name) = (row.id.clone(), row.name.clone());
    Button::new(format!("marketplace-skill-place-{}", row.id), "Place")
        .variant(ButtonVariant::Secondary)
        .on_click(move |_, cx| start_place(&shell, skill_id.clone(), name.clone(), cx))
}

/// The MassOrca skills group above the discovered skills: each skill's name, description, state and one action (SKL-04).
fn bundled_group(frame: &MarketplaceFrame, cx: &mut App) -> Option<AnyElement> {
    if frame.skills.bundled.is_empty() {
        return None;
    }
    let theme = *cx.theme();
    let mut group = div().flex().flex_col().gap(px(SPACE_1)).child(
        div()
            .id("marketplace-bundled-heading")
            .role(Role::Heading)
            .text_style(TYPE_LABEL)
            .text_color(theme.palette.text.primary)
            .child("MassOrca skills"),
    );
    for row in &frame.skills.bundled {
        group = group.child(bundled_row(frame, row, cx));
    }
    Some(group.into_any_element())
}

/// One bundled skill as a list row: its description, its state on this computer, and the one action it offers.
fn bundled_row(frame: &MarketplaceFrame, row: &BundledRow, cx: &mut App) -> AnyElement {
    let theme = *cx.theme();
    let logo = row
        .icon
        .as_deref()
        .and_then(|markup| item_images::bundled_icon(&row.name, &row.version, markup, cx));
    let mut item = ListRow::new(
        SharedString::from(format!("marketplace-bundled-{}", row.name)),
        row.name.clone(),
    );
    if let Some(leading) = row_leading(identity_mark(logo, None, Some(ItemKind::Skill))) {
        item = item.leading(leading);
    }
    if !row.description.is_empty() {
        item = item.secondary(row.description.clone());
    }
    let mut trailing = div().flex().items_center().gap(px(SPACE_2)).child(
        div()
            .text_style(TYPE_BODY_SM)
            .text_color(theme.palette.text.tertiary)
            .child(row.state_line.clone()),
    );
    if let Some(action) = row.action {
        trailing = trailing.child(bundled_button(frame, row, action));
    }
    item.trailing(trailing).into_any_element()
}

/// The button of a bundled skill's action: Install and Update open a review, and Remove opens the placed-skill review.
fn bundled_button(frame: &MarketplaceFrame, row: &BundledRow, action: BundledAction) -> Button {
    let shell = frame.shell.clone();
    let name = row.name.clone();
    let agents = row.agents.clone();
    let (id, label) = match action {
        BundledAction::Install => (
            format!("marketplace-bundled-install-{}", row.name),
            "Install",
        ),
        BundledAction::Update => (format!("marketplace-bundled-update-{}", row.name), "Update"),
        BundledAction::Remove => (format!("marketplace-bundled-remove-{}", row.name), "Remove"),
    };
    Button::new(id, label)
        .variant(ButtonVariant::Secondary)
        .on_click(move |_, cx| match action {
            BundledAction::Install => {
                start_bundled(&shell, name.clone(), false, agents.clone(), cx)
            }
            BundledAction::Update => start_bundled(&shell, name.clone(), true, agents.clone(), cx),
            BundledAction::Remove => start_remove(&shell, name.clone(), cx),
        })
}

/// The placement area under the list: the review waiting for the owner, the note of the last change, and the skills
/// MassOrca placed on This computer.
fn placement_panel(frame: &MarketplaceFrame, cx: &App) -> AnyElement {
    let section = &frame.skills;
    let mut panel = div().flex().flex_col().gap(px(SPACE_2));
    match &section.review {
        Some(
            review @ (PlacementReview::Place { .. }
            | PlacementReview::Remove { .. }
            | PlacementReview::Bundled { .. }),
        ) => {
            panel = panel.child(review_body(frame, review, section.answer.as_ref(), cx));
        }
        _ => {
            if let Some(note) = answer_note(section.answer.as_ref()) {
                panel = panel.child(Banner::new(
                    SharedString::from("marketplace-skills-placement-note"),
                    BannerVariant::Info,
                    note,
                ));
            }
        }
    }
    if section.local && !section.placed.is_empty() {
        panel = panel.child(placed_list(frame, &section.placed, cx));
    }
    panel.into_any_element()
}

/// The review: the one sentence to confirm, the folders under "Show details", and the buttons that answer it.
fn review_body(
    frame: &MarketplaceFrame,
    review: &PlacementReview,
    answer: Option<&PlacementAnswer>,
    cx: &App,
) -> AnyElement {
    let theme = *cx.theme();
    let shell = frame.shell.clone();
    let body = div().flex().flex_col().gap(px(SPACE_1));
    match review {
        PlacementReview::Place {
            name,
            request,
            details_open,
            ..
        } => match answer
            .filter(|held| held.request == *request)
            .map(|held| &held.outcome)
        {
            Some(PlacementOutcome::Preview(plan)) => {
                let agents = create_agents(plan);
                let mut actions = div().flex().gap(px(SPACE_2));
                if !agents.is_empty() {
                    let confirm = shell.clone();
                    actions = actions.child(
                        Button::new("marketplace-skill-place-confirm", "Place")
                            .variant(ButtonVariant::Primary)
                            .on_click(move |_, cx| confirm_place(&confirm, cx)),
                    );
                }
                let details = shell.clone();
                let details_label = if *details_open {
                    "Hide details"
                } else {
                    "Show details"
                };
                actions = actions
                    .child(
                        Button::new("marketplace-skill-place-details", details_label)
                            .variant(ButtonVariant::Ghost)
                            .on_click(move |_, cx| toggle_details(&details, cx)),
                    )
                    .child(cancel_button("marketplace-skill-place-cancel", &shell));
                let mut lines =
                    body.child(review_text(place_review_sentence(name, &agents), theme));
                lines = lines.child(actions);
                if *details_open {
                    for line in plan_detail_lines(plan) {
                        lines = lines.child(
                            div()
                                .text_style(TYPE_BODY_SM)
                                .text_color(theme.palette.text.tertiary)
                                .child(SharedString::from(line)),
                        );
                    }
                }
                lines.into_any_element()
            }
            Some(PlacementOutcome::Refused(refusal)) => body
                .child(review_text(refusal.sentence(), theme))
                .child(cancel_button("marketplace-skill-place-cancel", &shell))
                .into_any_element(),
            _ => body
                .child(review_text(
                    format!("Checking what would be placed for {name}."),
                    theme,
                ))
                .child(cancel_button("marketplace-skill-place-cancel", &shell))
                .into_any_element(),
        },
        PlacementReview::Remove { name } => {
            let confirm = shell.clone();
            body.child(review_text(remove_review_sentence(name), theme))
                .child(
                    div()
                        .flex()
                        .gap(px(SPACE_2))
                        .child(
                            Button::new("marketplace-skill-remove-confirm", "Remove")
                                .variant(ButtonVariant::Danger)
                                .on_click(move |_, cx| confirm_remove(&confirm, cx)),
                        )
                        .child(cancel_button("marketplace-skill-remove-cancel", &shell)),
                )
                .into_any_element()
        }
        PlacementReview::Bundled {
            name,
            update,
            agents,
        } => {
            let mut actions = div().flex().gap(px(SPACE_2));
            if !agents.is_empty() {
                let confirm = shell.clone();
                let label = if *update { "Update" } else { "Install" };
                actions = actions.child(
                    Button::new("marketplace-bundled-confirm", label)
                        .variant(ButtonVariant::Primary)
                        .on_click(move |_, cx| confirm_bundled(&confirm, cx)),
                );
            }
            body.child(review_text(
                bundled_review_sentence(name, *update, agents),
                theme,
            ))
            .child(actions.child(cancel_button("marketplace-bundled-cancel", &shell)))
            .into_any_element()
        }
        PlacementReview::Delete { .. } | PlacementReview::TrashPurge { .. } => {
            body.into_any_element()
        }
    }
}

fn review_text(sentence: String, theme: massorca_ui::Theme) -> impl IntoElement {
    div()
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.text.primary)
        .child(SharedString::from(sentence))
}

fn cancel_button(id: &'static str, shell: &WeakEntity<Shell>) -> Button {
    let shell = shell.clone();
    Button::new(id, "Cancel")
        .variant(ButtonVariant::Secondary)
        .on_click(move |_, cx| clear_review(&shell, cx))
}

/// The one-sentence note of the last change, or of a refusal that is not a review.
fn answer_note(answer: Option<&PlacementAnswer>) -> Option<String> {
    match &answer?.outcome {
        PlacementOutcome::Changed(result) => {
            let removing = result
                .agents
                .iter()
                .any(|row| row.state == PlacementState::Removed);
            Some(result_sentence(result, removing))
        }
        PlacementOutcome::Refused(refusal) => Some(refusal.sentence()),
        PlacementOutcome::Preview(_)
        | PlacementOutcome::Managed(_)
        | PlacementOutcome::Bundled(_) => None,
    }
}

/// The skills MassOrca placed, each with the agents it is placed for and a Remove action.
fn placed_list(frame: &MarketplaceFrame, placed: &[ManagedRow], cx: &App) -> AnyElement {
    let theme = *cx.theme();
    let mut list = div().flex().flex_col().gap(px(SPACE_1));
    list = list.child(
        div()
            .id("marketplace-skills-placed-heading")
            .role(Role::Heading)
            .text_style(TYPE_LABEL)
            .text_color(theme.palette.text.primary)
            .child("Placed by MassOrca"),
    );
    for row in placed {
        let shell = frame.shell.clone();
        let name = row.name.clone();
        let remove = Button::new(format!("marketplace-placed-remove-{}", row.name), "Remove")
            .variant(ButtonVariant::Secondary)
            .on_click(move |_, cx| start_remove(&shell, name.clone(), cx));
        list = list.child(
            ListRow::new(
                SharedString::from(format!("marketplace-placed-{}", row.name)),
                row.name.clone(),
            )
            .secondary(row.agents.clone())
            .trailing(remove),
        );
    }
    list.into_any_element()
}

/// The agents a preview would create a folder for: the ones a placement goes to.
fn create_agents(plan: &SkillPlacementResult) -> Vec<PlacementAgent> {
    plan.agents
        .iter()
        .filter(|row| row.state == PlacementState::Create)
        .map(|row| row.agent)
        .collect()
}

/// The agents a placement offers on This computer: the ones whose folder exists here.
fn detected_here(state: &crate::service::StoreState) -> Vec<PlacementAgent> {
    state
        .skills
        .get(&None)
        .and_then(|read| match &read.listing {
            SkillsListing::Found(discovery) => Some(detected_agents(&discovery.sources)),
            _ => None,
        })
        .unwrap_or_default()
}

/// Opens the review of placing a skill: asks what would be placed for the agents whose folder exists here.
fn start_place(shell: &WeakEntity<Shell>, skill_id: String, name: String, cx: &mut App) {
    let _ = shell.update(cx, |shell, cx| {
        let agents = detected_here(shell.store.read(cx).state());
        let request = shell.next_placement_request();
        shell.marketplace_placement_review = Some(PlacementReview::Place {
            skill_id: skill_id.clone(),
            name,
            request,
            details_open: false,
        });
        if let Some(service) = shell.service.clone() {
            service.skill_placement(request, PlacementCall::Preview { skill_id, agents });
        }
        cx.notify();
    });
}

/// Places the agents the previewed review names, once the owner confirms.
fn confirm_place(shell: &WeakEntity<Shell>, cx: &mut App) {
    let _ = shell.update(cx, |shell, cx| {
        let Some(PlacementReview::Place {
            skill_id, request, ..
        }) = shell.marketplace_placement_review.clone()
        else {
            return;
        };
        let agents = match shell.store.read(cx).state().placement.as_ref() {
            Some(held) if held.request == request => match &held.outcome {
                PlacementOutcome::Preview(plan) => create_agents(plan),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };
        if agents.is_empty() {
            return;
        }
        let next = shell.next_placement_request();
        shell.marketplace_placement_review = None;
        if let Some(service) = shell.service.clone() {
            service.skill_placement(next, PlacementCall::Place { skill_id, agents });
        }
        cx.notify();
    });
}

fn toggle_details(shell: &WeakEntity<Shell>, cx: &mut App) {
    let _ = shell.update(cx, |shell, cx| {
        if let Some(PlacementReview::Place { details_open, .. }) =
            shell.marketplace_placement_review.as_mut()
        {
            *details_open = !*details_open;
        }
        cx.notify();
    });
}

fn start_remove(shell: &WeakEntity<Shell>, name: String, cx: &mut App) {
    let _ = shell.update(cx, |shell, cx| shell.ask_remove_placement(name, cx));
}

fn confirm_remove(shell: &WeakEntity<Shell>, cx: &mut App) {
    let _ = shell.update(cx, |shell, cx| {
        let Some(PlacementReview::Remove { name }) = shell.marketplace_placement_review.take()
        else {
            return;
        };
        let next = shell.next_placement_request();
        if let Some(service) = shell.service.clone() {
            service.skill_placement(next, PlacementCall::Unplace { name });
        }
        cx.notify();
    });
}

/// Opens the review of installing or updating a bundled skill: the folders it goes to, or the agents it is placed for.
fn start_bundled(
    shell: &WeakEntity<Shell>,
    name: String,
    update: bool,
    placed: Vec<PlacementAgent>,
    cx: &mut App,
) {
    let _ = shell.update(cx, |shell, cx| {
        let agents = if update {
            placed
        } else {
            detected_here(shell.store.read(cx).state())
        };
        shell.marketplace_placement_review = Some(PlacementReview::Bundled {
            name,
            update,
            agents,
        });
        cx.notify();
    });
}

/// Sends the install or update the owner confirmed, for the agents its review named; nothing is sent for none.
fn confirm_bundled(shell: &WeakEntity<Shell>, cx: &mut App) {
    let _ = shell.update(cx, |shell, cx| {
        let Some(PlacementReview::Bundled {
            name,
            update,
            agents,
        }) = shell.marketplace_placement_review.clone()
        else {
            return;
        };
        if agents.is_empty() {
            return;
        }
        shell.marketplace_placement_review = None;
        let next = shell.next_placement_request();
        let call = if update {
            PlacementCall::BundledRefresh { name }
        } else {
            PlacementCall::BundledInstall { name }
        };
        if let Some(service) = shell.service.clone() {
            service.skill_placement(next, call);
        }
        cx.notify();
    });
}

fn clear_review(shell: &WeakEntity<Shell>, cx: &mut App) {
    let _ = shell.update(cx, |shell, cx| {
        shell.marketplace_placement_review = None;
        cx.notify();
    });
}

fn update_trash(host: &Option<String>, cx: &mut App, f: impl FnOnce(&mut HostTrashState)) {
    cx.update_global::<SkillTrashState, _>(|state, _| {
        f(state.by_host.entry(host.clone()).or_default());
    });
}

fn ensure_trash_loaded(frame: &MarketplaceFrame, cx: &mut App) -> HostTrashState {
    let host_key = frame.skills.host_key.clone();
    let skills_req = frame.skills.skills_request;
    let needs_load = frame.service.is_some()
        && cx
            .default_global::<SkillTrashState>()
            .by_host
            .get(&host_key)
            .is_none_or(|held| held.awaited_skills_request != Some(skills_req));
    if needs_load {
        update_trash(&host_key, cx, |entry| {
            entry.awaited_skills_request = Some(skills_req)
        });
        if let Some(service) = frame.service.clone() {
            spawn_trash_list(service, host_key.clone(), frame.shell.clone(), cx);
        }
    }
    cx.default_global::<SkillTrashState>()
        .by_host
        .get(&host_key)
        .cloned()
        .unwrap_or_default()
}

fn spawn_trash_list(
    service: ServiceHandle,
    host: Option<String>,
    shell: WeakEntity<Shell>,
    cx: &mut App,
) {
    let request = {
        let state = cx.default_global::<SkillTrashState>();
        state.next_request += 1;
        let req = state.next_request;
        state
            .by_host
            .entry(host.clone())
            .or_default()
            .latest_request = req;
        req
    };
    cx.spawn(async move |cx| {
        let result = service.list_skill_trash(host.clone()).await;
        cx.update_global::<SkillTrashState, _>(|state, _| {
            let entry = state.by_host.entry(host).or_default();
            if entry.latest_request > request {
                return;
            }
            entry.listing = match result {
                Ok(Some(entries)) => TrashListing::Found(entries),
                Ok(None) => TrashListing::UpdateNeeded,
                Err(refusal) => TrashListing::Refused(refusal.sentence()),
            };
        });
        let _ = shell.update(cx, |_, cx| cx.notify());
    })
    .detach();
}

fn trash_muted_line(text: &'static str, cx: &App) -> AnyElement {
    div()
        .text_style(TYPE_BODY_SM)
        .text_color(cx.theme().palette.text.tertiary)
        .child(text)
        .into_any_element()
}

fn trash_section(frame: &MarketplaceFrame, trash: &HostTrashState, cx: &App) -> Option<AnyElement> {
    if !matches!(frame.skills.panel, SkillsPanel::Found { .. }) && trash.notice.is_none() {
        return None;
    }
    let host_key = frame.skills.host_key.clone();
    if matches!(trash.listing, TrashListing::UpdateNeeded) {
        let msg = match &host_key {
            Some(name) => {
                format!("Local skill deletion and trash require a newer MassOrca on {name}.")
            }
            None => "Local skill deletion and trash require a newer MassOrca.".to_owned(),
        };
        return Some(
            div()
                .debug_selector(|| "marketplace-skills-trash-update".to_owned())
                .child(Banner::new(
                    SharedString::from("marketplace-skills-trash-update"),
                    BannerVariant::Info,
                    msg,
                ))
                .into_any_element(),
        );
    }
    let has_entries = matches!(&trash.listing, TrashListing::Found(e) if !e.is_empty());
    let open = trash.drawer_open.unwrap_or_else(|| {
        has_entries || trash.notice.is_some() || matches!(&trash.listing, TrashListing::Refused(_))
    });
    let trailing: AnyElement = match &trash.listing {
        TrashListing::Found(entries) if !entries.is_empty() => {
            Badge::count(u32::try_from(entries.len()).unwrap_or(u32::MAX)).into_any_element()
        }
        TrashListing::Found(_) => trash_muted_line("Empty", cx),
        TrashListing::Loading => trash_muted_line("Checking", cx),
        TrashListing::Refused(_) => trash_muted_line("Unavailable", cx),
        TrashListing::UpdateNeeded => return None,
    };
    let (toggle_host, toggle_shell) = (host_key.clone(), frame.shell.clone());
    let mut section = div().flex().flex_col().gap(px(SPACE_1)).child(
        ListRow::new("marketplace-skills-trash", "Trash")
            .leading(RowLeading::Icon(IconName::Trash2))
            .expanded(open)
            .trailing(trailing)
            .on_toggle(move |expanded, _, cx| {
                update_trash(&toggle_host, cx, |entry| entry.drawer_open = Some(expanded));
                let _ = toggle_shell.update(cx, |_, cx| cx.notify());
            }),
    );
    if !open {
        return Some(section.into_any_element());
    }
    if let Some((is_error, msg)) = &trash.notice {
        let variant = if *is_error {
            BannerVariant::Warning
        } else {
            BannerVariant::Info
        };
        section = section.child(Banner::new(
            SharedString::from("marketplace-skills-trash-note"),
            variant,
            msg.clone(),
        ));
    }
    match &trash.listing {
        TrashListing::Loading => section = section.child(trash_muted_line("Checking trash", cx)),
        TrashListing::Refused(reason) => {
            let (retry_shell, retry_host) = (frame.shell.clone(), host_key.clone());
            section = section.child(
                ErrorState::new("marketplace-skills-trash-error", "Could not load trash")
                    .variant(ErrorStateVariant::Section)
                    .explanation(reason.clone())
                    .on_retry(move |_, cx| {
                        let _ = retry_shell.update(cx, |shell, cx| {
                            if let Some(service) = shell.service.clone() {
                                spawn_trash_list(service, retry_host.clone(), cx.weak_entity(), cx);
                            }
                        });
                    }),
            );
        }
        TrashListing::Found(entries) if entries.is_empty() => {
            section = section.child(trash_muted_line("No deleted skills in trash.", cx));
        }
        TrashListing::Found(entries) => {
            let rows = trash_rows(entries);
            for row in &rows {
                let restoring = trash.restoring_id.as_deref() == Some(row.trash_id.as_str());
                section = section.child(trash_entry_row(frame, row, restoring, cx));
            }
            if rows.len() > 1 {
                let (purge_shell, purge_host, count) = (frame.shell.clone(), host_key, rows.len());
                section = section.child(
                    div().flex().justify_end().pt(px(SPACE_1)).child(
                        Button::new("marketplace-skill-trash-purge-all", "Purge all")
                            .variant(ButtonVariant::Secondary)
                            .leading_icon(IconName::Trash2)
                            .on_click(move |_, cx| {
                                let _ = purge_shell.update(cx, |shell, cx| {
                                    shell.start_trash_purge(
                                        purge_host.clone(),
                                        Vec::new(),
                                        true,
                                        "all trashed skills".to_owned(),
                                        count,
                                        cx,
                                    );
                                });
                            }),
                    ),
                );
            }
        }
        TrashListing::UpdateNeeded => {}
    }
    Some(section.into_any_element())
}

fn trash_entry_row(
    frame: &MarketplaceFrame,
    row: &crate::model::marketplace::TrashRow,
    restoring: bool,
    cx: &App,
) -> AnyElement {
    let (r_shell, r_host, r_id) = (
        frame.shell.clone(),
        frame.skills.host_key.clone(),
        row.trash_id.clone(),
    );
    let (p_shell, p_host, p_id, p_name) = (
        frame.shell.clone(),
        frame.skills.host_key.clone(),
        row.trash_id.clone(),
        row.name.clone(),
    );
    let info = match row.kind_label {
        Some(kind) => format!("{} · {kind}", row.source_label),
        None => row.source_label.clone(),
    };
    let trailing = div()
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(cx.theme().palette.text.tertiary)
                .child(info),
        )
        .child(
            Button::new(
                format!("marketplace-skill-trash-restore-{}", row.trash_id),
                "Restore",
            )
            .variant(ButtonVariant::Secondary)
            .leading_icon(IconName::RotateCcw)
            .disabled(restoring)
            .on_click(move |_, cx| {
                let _ = r_shell.update(cx, |shell, cx| {
                    shell.restore_trash_entry(r_host.clone(), r_id.clone(), cx)
                });
            }),
        )
        .child(
            Button::new(
                format!("marketplace-skill-trash-purge-{}", row.trash_id),
                "Purge",
            )
            .variant(ButtonVariant::Secondary)
            .leading_icon(IconName::Trash2)
            .on_click(move |_, cx| {
                let _ = p_shell.update(cx, |shell, cx| {
                    shell.start_trash_purge(
                        p_host.clone(),
                        vec![p_id.clone()],
                        false,
                        p_name.clone(),
                        1,
                        cx,
                    );
                });
            }),
        );
    ListRow::new(
        SharedString::from(format!("marketplace-skill-trash-{}", row.trash_id)),
        row.name.clone(),
    )
    .leading(RowLeading::Icon(IconName::Trash2))
    .secondary(row.original_path.clone())
    .trailing(trailing)
    .into_any_element()
}

impl Shell {
    /// Starts `skills.delete_preview` for one local skill and opens the confirmation dialog.
    pub(super) fn start_skill_delete(
        &mut self,
        host: Option<String>,
        skill_id: String,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let request = self.next_placement_request();
        self.marketplace_placement_review = Some(PlacementReview::Delete {
            host: host.clone(),
            skill_id: skill_id.clone(),
            name,
            request,
            preview: None,
            loading: true,
            sending: false,
            error: None,
        });
        cx.spawn(async move |this, cx| {
            let result = service.preview_skill_delete(host, vec![skill_id]).await;
            let _ = this.update(cx, |shell, cx| {
                shell.finish_skill_delete_preview(request, result, cx)
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_skill_delete_preview(
        &mut self,
        request: u64,
        result: Result<SkillsDeletePreviewResult, Refusal>,
        cx: &mut Context<Self>,
    ) {
        let Some(PlacementReview::Delete {
            request: held,
            preview,
            loading,
            error,
            ..
        }) = self.marketplace_placement_review.as_mut()
        else {
            return;
        };
        if *held != request {
            return;
        }
        *loading = false;
        match result {
            Ok(plan) => *preview = Some(plan),
            Err(refusal) => *error = Some(refusal.sentence()),
        }
        cx.notify();
    }

    /// Sends `skills.delete` with the previewed `guard_token` after dialog confirmation.
    pub(super) fn confirm_skill_delete(&mut self, cx: &mut Context<Self>) {
        let Some(PlacementReview::Delete {
            host,
            skill_id,
            name,
            preview,
            loading,
            sending,
            ..
        }) = self.marketplace_placement_review.clone()
        else {
            return;
        };
        if loading || sending {
            return;
        }
        let Some(guard_token) = preview.and_then(|plan| plan.guard_token) else {
            return;
        };
        let Some(service) = self.service.clone() else {
            return;
        };
        if let Some(PlacementReview::Delete { sending, error, .. }) =
            self.marketplace_placement_review.as_mut()
        {
            *sending = true;
            *error = None;
        }
        cx.spawn(async move |this, cx| {
            let result = service
                .delete_skills(host.clone(), vec![skill_id], guard_token)
                .await;
            let _ = this.update(cx, |shell, cx| {
                shell.finish_skill_delete(host, &name, result, cx)
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_skill_delete(
        &mut self,
        host: Option<String>,
        name: &str,
        result: Result<SkillsDeleteResult, Refusal>,
        cx: &mut Context<Self>,
    ) {
        match result.and_then(|res| {
            delete_result_sentence(name, &res).map_err(|msg| Refusal::Failed {
                code: "skill.delete_failed".to_owned(),
                message: msg,
            })
        }) {
            Ok(msg) => {
                self.marketplace_placement_review = None;
                self.set_trash_notice(&host, false, msg, cx);
                self.refresh_skills_and_trash(host, true, cx);
            }
            Err(refusal) => {
                if let Some(PlacementReview::Delete { sending, error, .. }) =
                    self.marketplace_placement_review.as_mut()
                {
                    *sending = false;
                    *error = Some(refusal.sentence());
                }
            }
        }
        cx.notify();
    }

    fn restore_trash_entry(
        &mut self,
        host: Option<String>,
        trash_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        update_trash(&host, cx, |entry| {
            entry.restoring_id = Some(trash_id.clone());
            entry.notice = None;
        });
        cx.spawn(async move |this, cx| {
            let result = service.restore_skill_trash(host.clone(), trash_id).await;
            let _ = this.update(cx, |shell, cx| shell.finish_trash_restore(host, result, cx));
        })
        .detach();
        cx.notify();
    }

    fn finish_trash_restore(
        &mut self,
        host: Option<String>,
        result: Result<SkillsTrashRestoreResult, Refusal>,
        cx: &mut Context<Self>,
    ) {
        update_trash(&host, cx, |entry| entry.restoring_id = None);
        match result {
            Ok(res) => {
                self.set_trash_notice(&host, false, format!("Restored {}.", res.name), cx);
                self.refresh_skills_and_trash(host, true, cx);
            }
            Err(refusal) => self.set_trash_notice(&host, true, refusal.sentence(), cx),
        }
        cx.notify();
    }

    fn start_trash_purge(
        &mut self,
        host: Option<String>,
        trash_ids: Vec<String>,
        all: bool,
        label: String,
        count: usize,
        cx: &mut Context<Self>,
    ) {
        self.marketplace_placement_review = Some(PlacementReview::TrashPurge {
            host,
            trash_ids,
            all,
            label,
            count,
            sending: false,
            error: None,
        });
        cx.notify();
    }

    /// Sends `skills.trash.purge` after explicit confirmation.
    pub(super) fn confirm_trash_purge(&mut self, cx: &mut Context<Self>) {
        let Some(PlacementReview::TrashPurge {
            host,
            trash_ids,
            all,
            sending,
            ..
        }) = self.marketplace_placement_review.clone()
        else {
            return;
        };
        if sending {
            return;
        }
        let Some(service) = self.service.clone() else {
            return;
        };
        if let Some(PlacementReview::TrashPurge { sending, error, .. }) =
            self.marketplace_placement_review.as_mut()
        {
            *sending = true;
            *error = None;
        }
        let params = SkillsTrashPurgeParams { trash_ids, all };
        cx.spawn(async move |this, cx| {
            let result = service.purge_skill_trash(host.clone(), params).await;
            let _ = this.update(cx, |shell, cx| shell.finish_trash_purge(host, result, cx));
        })
        .detach();
        cx.notify();
    }

    fn finish_trash_purge(
        &mut self,
        host: Option<String>,
        result: Result<SkillsTrashPurgeResult, Refusal>,
        cx: &mut Context<Self>,
    ) {
        match result.and_then(|res| {
            purge_result_sentence(res.purged_ids.len(), res.failed.len()).map_err(|msg| {
                Refusal::Failed {
                    code: "skill.trash_purge_failed".to_owned(),
                    message: msg,
                }
            })
        }) {
            Ok(msg) => {
                self.marketplace_placement_review = None;
                self.set_trash_notice(&host, false, msg, cx);
                self.refresh_skills_and_trash(host, false, cx);
            }
            Err(refusal) => {
                if let Some(PlacementReview::TrashPurge { sending, error, .. }) =
                    self.marketplace_placement_review.as_mut()
                {
                    *sending = false;
                    *error = Some(refusal.sentence());
                }
                self.refresh_skills_and_trash(host, false, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn dismiss_skill_review(&mut self, cx: &mut Context<Self>) {
        self.marketplace_placement_review = None;
        cx.notify();
    }

    fn set_trash_notice(
        &self,
        host: &Option<String>,
        is_error: bool,
        msg: String,
        cx: &mut Context<Self>,
    ) {
        update_trash(host, cx, |entry| entry.notice = Some((is_error, msg)));
    }

    fn refresh_skills_and_trash(
        &mut self,
        host: Option<String>,
        refresh_discovery: bool,
        cx: &mut Context<Self>,
    ) {
        if refresh_discovery {
            let target = match &host {
                Some(name) => HostTarget::Paired(name.clone()),
                None => HostTarget::Local,
            };
            self.read_skills(&target, true);
        }
        if let Some(service) = self.service.clone() {
            let skills_req = self.marketplace_skills_request;
            update_trash(&host, cx, |entry| {
                entry.awaited_skills_request = Some(skills_req)
            });
            spawn_trash_list(service, host, cx.weak_entity(), cx);
        }
    }
}

/// The agents that have a skill and the root it was read from, such as "Claude · Claude home".
fn trailing_text(row: &SkillRow) -> String {
    if row.agents.is_empty() {
        row.source.clone()
    } else {
        format!("{} · {}", row.agents.join(", "), row.source)
    }
}

/// "1 source" or "3 sources": the roots that were read in full.
fn source_count_line(roots: &[RootRow]) -> String {
    let read = roots
        .iter()
        .filter(|root| root.exists && root.skip_reason.is_none())
        .count();
    if read == 1 {
        "1 source".to_owned()
    } else {
        format!("{read} sources")
    }
}

/// The Refresh action in the section header, which reads the shown host's skills again.
fn refresh_button(frame: &MarketplaceFrame) -> Button {
    let shell = frame.shell.clone();
    Button::new("marketplace-skills-refresh", "Refresh")
        .variant(ButtonVariant::Secondary)
        .leading_icon(IconName::RefreshCw)
        .on_click(move |_, cx| refresh_skills(&shell, cx))
}

/// Reads the shown host's skills again, from Refresh or Retry.
fn refresh_skills(shell: &WeakEntity<Shell>, cx: &mut App) {
    let _ = shell.update(cx, |shell, cx| {
        let target = shell.shown_target();
        shell.read_skills(&target, true);
        cx.notify();
    });
}

/// The "Where MassOrca looked" report: each root the scan read or skipped, and why it was skipped (SKL-01).
fn roots_report(frame: &MarketplaceFrame, roots: &[RootRow], open: bool, cx: &App) -> AnyElement {
    let shell = frame.shell.clone();
    let mut report = div().flex().flex_col().child(
        ListRow::new("marketplace-skills-roots", "Where MassOrca looked")
            .expanded(open)
            .on_toggle(move |expanded, _, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    shell.marketplace_roots_open = expanded;
                    cx.notify();
                });
            }),
    );
    if open {
        for (index, root) in roots.iter().enumerate() {
            report = report.child(root_row(index, root, cx));
        }
    }
    report.into_any_element()
}

/// One root of the report: its label, its agents and kind, and why it was skipped when it was.
fn root_row(index: usize, root: &RootRow, cx: &App) -> AnyElement {
    let theme = *cx.theme();
    let mut row = ListRow::new(
        SharedString::from(format!("marketplace-root-{index}")),
        root.label.clone(),
    );
    if let Some(reason) = root.skip_reason {
        row = row.secondary(reason);
    }
    row.trailing(
        div()
            .text_style(TYPE_BODY_SM)
            .text_color(theme.palette.text.tertiary)
            .child(root_trailing(root)),
    )
    .into_any_element()
}

/// The agents of a root and its kind, such as "Claude · Home".
fn root_trailing(root: &RootRow) -> String {
    let mut parts = Vec::new();
    if !root.agents.is_empty() {
        parts.push(root.agents.join(", "));
    }
    if let Some(kind) = root.kind {
        parts.push(kind.to_owned());
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::Refusal;

    #[test]
    fn a_root_names_its_agents_and_kind_and_leaves_out_what_it_lacks() {
        let root = RootRow {
            label: "Claude home".to_owned(),
            agents: vec!["Claude"],
            kind: Some("Home"),
            exists: true,
            skip_reason: None,
        };
        assert_eq!(root_trailing(&root), "Claude · Home");
        let shared = RootRow {
            label: "Shared folder".to_owned(),
            agents: Vec::new(),
            kind: None,
            exists: true,
            skip_reason: None,
        };
        assert_eq!(root_trailing(&shared), "");
    }
    use massorca_protocol::methods::skills::SkillDiscovery;

    fn empty_discovery() -> SkillDiscovery {
        SkillDiscovery {
            ..crate::service::fixtures::base_skill_discovery()
        }
    }

    #[test]
    fn a_host_that_predates_skill_discovery_is_asked_to_update_it() {
        let listing = SkillsListing::UpdateNeeded;
        assert_eq!(
            panel(Some(&listing), Some("vps"), true),
            SkillsPanel::UpdateNeeded("Update MassOrca on vps first.".to_owned())
        );
        assert_eq!(
            panel(Some(&listing), None, true),
            SkillsPanel::UpdateNeeded("Update MassOrca first.".to_owned())
        );
    }

    #[test]
    fn a_refused_read_keeps_the_sentence_that_says_why() {
        let listing = SkillsListing::Refused(Refusal::unavailable("the host went away"));
        assert_eq!(
            panel(Some(&listing), Some("vps"), true),
            SkillsPanel::Refused("The host went away".to_owned())
        );
    }

    #[test]
    fn an_unanswered_read_scans_and_this_computer_says_when_its_service_is_not_connected() {
        assert_eq!(panel(None, Some("vps"), false), SkillsPanel::Scanning);
        assert_eq!(panel(None, None, true), SkillsPanel::Scanning);
        assert_eq!(
            panel(None, None, false),
            SkillsPanel::Refused(NOT_CONNECTED.to_owned())
        );
    }

    #[test]
    fn an_answer_that_lists_skills_shows_them_as_found() {
        let listing = SkillsListing::Found(empty_discovery());
        assert_eq!(
            panel(Some(&listing), None, true),
            SkillsPanel::Found {
                rows: Vec::new(),
                roots: Vec::new(),
            }
        );
    }

    use crate::service::Command;
    use crate::shell::service_tests::{Rig, click, draw, rig};
    use gpui::{TestAppContext, VisualTestContext};
    use massorca_protocol::methods::skill_delete::{
        SkillDeleteEntryResult, SkillDeletePlanEntry, SkillDeleteStatus,
    };
    use massorca_protocol::methods::skills::{DiscoveredSkill, SkillSourceKind};

    fn local_skill(id: &str, name: &str, kind: SkillSourceKind) -> DiscoveredSkill {
        DiscoveredSkill {
            id: id.to_owned(),
            name: name.to_owned(),
            source_kind: kind,
            source_label: "Claude home".to_owned(),
            directory_path: Some(format!("/h/.claude/skills/{name}")),
            ..crate::service::fixtures::base_discovered_skill()
        }
    }

    fn drain_skill_open(
        rig: &mut Rig,
        cx: &mut VisualTestContext,
        skills: Vec<DiscoveredSkill>,
        trash: Option<Vec<SkillTrashEntry>>,
    ) {
        draw(cx);
        cx.run_until_parked();
        while let Some(cmd) = rig.script.next() {
            match cmd {
                Command::Skills { request, .. } | Command::HostSkills { request, .. } => {
                    let _ = rig.updates.send(crate::service::StoreUpdate::Skills(
                        crate::service::SkillsRead {
                            host: None,
                            request,
                            listing: SkillsListing::Found(SkillDiscovery {
                                skills: skills.clone(),
                                sources: Vec::new(),
                                ..crate::service::fixtures::base_skill_discovery()
                            }),
                        },
                    ));
                }
                Command::SkillTrashList { reply, .. } => {
                    let _ = reply.send(Ok(trash.clone()));
                }
                _ => {}
            }
        }
        cx.run_until_parked();
        draw(cx);
    }

    #[gpui::test]
    fn delete_previews_confirms_with_guard_restores_and_purges_and_hides_on_older_host(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[]);
        rig.shell.update(cx, |shell, cx| {
            shell.open_marketplace(MarketplacePage::Category(ItemKind::Skill), cx);
        });
        drain_skill_open(
            &mut rig,
            cx,
            vec![
                local_skill("h1", "notes", SkillSourceKind::Home),
                local_skill("b1", "massorca", SkillSourceKind::Bundled),
            ],
            Some(Vec::new()),
        );
        assert!(
            cx.debug_bounds("button:marketplace-skill-delete-h1")
                .is_some()
        );
        assert!(
            cx.debug_bounds("button:marketplace-skill-delete-b1")
                .is_none()
        );

        // Delete -> preview -> dialog confirm -> delete with guard_token -> refresh
        click(cx, "button:marketplace-skill-delete-h1");
        match rig.script.next() {
            Some(Command::SkillDeletePreview {
                host,
                skill_ids,
                reply,
            }) => {
                assert_eq!(host, None);
                assert_eq!(skill_ids, vec!["h1"]);
                let _ = reply.send(Ok(SkillsDeletePreviewResult {
                    entries: vec![SkillDeletePlanEntry {
                        skill_id: "h1".to_owned(),
                        name: "notes".to_owned(),
                        source_kind: Some(SkillSourceKind::Home),
                        path: Some("/h/.claude/skills/notes".to_owned()),
                        eligible: true,
                        block_reason: None,
                    }],
                    guard_token: Some("guard-123".to_owned()),
                }));
            }
            _ => panic!("expected SkillDeletePreview"),
        }
        cx.run_until_parked();
        draw(cx);
        assert!(cx.debug_bounds("dialog-panel").is_some());
        assert!(cx.debug_bounds("marketplace-skill-delete-body").is_some());

        click(cx, "dialog-action");
        match rig.script.next() {
            Some(Command::SkillDelete {
                skill_ids,
                guard_token,
                reply,
                ..
            }) => {
                assert_eq!(skill_ids, vec!["h1"]);
                assert_eq!(guard_token, "guard-123");
                let _ = reply.send(Ok(SkillsDeleteResult {
                    entries: vec![SkillDeleteEntryResult {
                        skill_id: "h1".to_owned(),
                        name: "notes".to_owned(),
                        status: SkillDeleteStatus::Deleted,
                        trash_id: Some("t1".to_owned()),
                        block_reason: None,
                        error: None,
                    }],
                }));
            }
            _ => panic!("expected SkillDelete"),
        }
        let trashed = vec![SkillTrashEntry {
            trash_id: "t1".to_owned(),
            skill_id: "h1".to_owned(),
            name: "notes".to_owned(),
            source_kind: SkillSourceKind::Home,
            source_label: "Claude home".to_owned(),
            original_path: "/h/.claude/skills/notes".to_owned(),
            deleted_at: 100,
        }];
        drain_skill_open(&mut rig, cx, Vec::new(), Some(trashed.clone()));
        assert!(cx.debug_bounds("dialog-panel").is_none());
        assert!(
            cx.debug_bounds("button:marketplace-skill-trash-restore-t1")
                .is_some()
        );

        // Restore
        click(cx, "button:marketplace-skill-trash-restore-t1");
        match rig.script.next() {
            Some(Command::SkillTrashRestore {
                trash_id, reply, ..
            }) => {
                assert_eq!(trash_id, "t1");
                let _ = reply.send(Ok(SkillsTrashRestoreResult {
                    trash_id: "t1".to_owned(),
                    name: "notes".to_owned(),
                    restored_path: "/h/.claude/skills/notes".to_owned(),
                }));
            }
            _ => panic!("expected SkillTrashRestore"),
        }
        drain_skill_open(
            &mut rig,
            cx,
            vec![local_skill("h1", "notes", SkillSourceKind::Home)],
            Some(trashed),
        );

        // Manual Purge with confirmation
        click(cx, "button:marketplace-skill-trash-purge-t1");
        draw(cx);
        assert!(cx.debug_bounds("dialog-panel").is_some());
        assert!(cx.debug_bounds("marketplace-skill-purge-body").is_some());
        click(cx, "dialog-action");
        match rig.script.next() {
            Some(Command::SkillTrashPurge { params, reply, .. }) => {
                assert_eq!(params.trash_ids, vec!["t1"]);
                assert!(!params.all);
                let _ = reply.send(Ok(SkillsTrashPurgeResult {
                    purged_ids: vec!["t1".to_owned()],
                    failed: Vec::new(),
                }));
            }
            _ => panic!("expected SkillTrashPurge"),
        }
        drain_skill_open(
            &mut rig,
            cx,
            vec![local_skill("h1", "notes", SkillSourceKind::Home)],
            None,
        );
        // Older host without skills-delete/1 hides Delete and shows update banner gracefully
        assert!(
            cx.debug_bounds("button:marketplace-skill-delete-h1")
                .is_none()
        );
        assert!(cx.debug_bounds("marketplace-skills-trash-update").is_some());
    }
}
