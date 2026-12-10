//! The Bot Teams dialogs: New team (screens 4.5), Add bot (D-AG-33) and the confirms for a
//! project or a memory entry. A form reads its fields when it is submitted; a refusal keeps it open
//! with the reason, and nothing changes until the state accepts the change.

use std::collections::{BTreeMap, BTreeSet};

use super::super::Shell;
use super::super::workspace_dialog_views::flow_dialog;
use super::bot_choice::{BotPickerCatalog, OpenedBotChoice, bot_picker, kind_id, sent_values};
use super::bot_skills::{SkillChips, skills_view};
use super::character_picker::character_picker;
use super::home::team_character;
use super::new_project::{NewProjectDialog, new_project_view};
use super::project::{CODE_CHOICES, WORKSPACES_OFF, code_index};
use super::system_role_dialog::{SystemRoleDialog, system_role_dialog_view};
use super::team_bots::{bots_section, system_roles_section};
use super::team_shape;
use crate::model::agent_kinds::{
    KindChoice, bot_kind_choices, sample_bot_kind_choices, session_kind_choices,
};
use crate::model::agent_models::{featured_rows, listing_reasons};
use crate::model::marketplace::MarketplaceItemId;
use crate::model::navigation::MarketplacePage;
use crate::model::service_view::LOCAL_HOST;
use crate::model::shell::HostReach;
use crate::model::teams::{
    Bot, BotChange, BotForm, BotId, LINK_NOT_SAVED, MemoryId, NewBot, NewTeam, ProjectId,
    TeamChange, TeamError, TeamForm, TeamId, TeamPage, TeamsState, access_line, check_name,
};
use crate::model::workspace_flow::{DialogCopy, DialogKind};
use crate::service::ServiceHandle;
use crate::shell::start_page::agent_brands;
use gpui::{
    App, Context, Entity, Focusable, Role, SharedString, Subscription, WeakEntity, Window, div,
    prelude::*, px,
};
use massorca_protocol::methods::agents::AgentKind;
use massorca_protocol::methods::teams::{
    BotAddParams, BotRemoveParams, BotUpdateParams, CodeSource, TeamAccess, TeamCharacter,
    TeamCreateParams, TeamSwarmConfigUpdateParams, TeamUpdateParams,
};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::dialog::{Dialog, DialogVariant, DialogWidth};
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::components::model_picker::{AgentBrand, ModelPicker};
use massorca_ui::components::picker::{PickerEvent, PickerItem, PickerState, PickerView};
use massorca_ui::components::popover::{OverlayLayer, PopoverWidth};
use massorca_ui::components::segmented_control::{Segment, SegmentedControl};
use massorca_ui::components::select::{SelectEvent, SelectView};
use massorca_ui::components::switch::Switch;
use massorca_ui::components::team_character::TeamCharacterMark;
use massorca_ui::components::text_field::{TextField, TextFieldEvent};
use massorca_ui::tokens::{
    RADIUS_FULL, RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, SPACE_HALF, TYPE_BODY_SM, TYPE_BODY_STRONG,
    TYPE_CAPTION, TYPE_LABEL,
};
use massorca_ui::{ActiveTheme, Icon, IconName, IconSize, TextStyled, Theme};

/// Why an Add bot form cannot be sent when the service lists no kind a bot can run on.
const NO_AGENT_KIND: &str = "No agent kind is installed on this service.";
/// Why an Add bot form cannot be sent when every kind the service lists is unavailable on this host.
const NO_AVAILABLE_KIND: &str = "No agent kind is available on this host.";

/// The New team form, or the Edit team form of an existing team: the same fields, with a new team's lead and
/// host or an existing team's shape.
#[derive(Debug)]
pub(in crate::shell) struct TeamFormDialog {
    name: Entity<TextField>,
    purpose: Entity<TextField>,
    mode: TeamFormMode,
    workspaces: bool,
    access: TeamAccess,
    advanced_open: bool,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

/// What a team form does: create a team on a host, or change the fields of a team that exists.
#[derive(Debug)]
pub(in crate::shell) enum TeamFormMode {
    New {
        lead: Entity<SelectView>,
        host_select: Entity<SelectView>,
        host: usize,
    },
    Edit {
        team: TeamId,
        /// The values the form opened with; the edit sends only what differs from them.
        opened: TeamForm,
        opened_access: TeamAccess,
        brands: BTreeMap<String, AgentBrand>,
        max_concurrent_workers: u32,
        opened_max_workers: u32,
    },
}

struct TeamEditValues {
    team: TeamId,
    opened: TeamForm,
    form: TeamForm,
    changed_access: Option<TeamAccess>,
    changed_cap: Option<u32>,
}

impl TeamFormDialog {
    #[cfg(test)]
    pub(super) fn is_edit(&self) -> bool {
        matches!(self.mode, TeamFormMode::Edit { .. })
    }

    /// The team an Edit team form changes, the values it opened with, its values now, and any changed access/concurrency cap;
    /// `None` for a New team form.
    fn edit_values(&self, cx: &App) -> Option<TeamEditValues> {
        match &self.mode {
            TeamFormMode::New { .. } => None,
            TeamFormMode::Edit {
                team,
                opened,
                opened_access,
                max_concurrent_workers,
                opened_max_workers,
                ..
            } => Some(TeamEditValues {
                team: *team,
                opened: opened.clone(),
                form: TeamForm {
                    name: self.name.read(cx).text().to_owned(),
                    purpose: self.purpose.read(cx).text().to_owned(),
                    character: opened.character,
                    workspaces: self.workspaces,
                },
                changed_access: (self.access != *opened_access
                    && self.access != TeamAccess::Unknown)
                    .then_some(self.access),
                changed_cap: (*max_concurrent_workers != *opened_max_workers)
                    .then_some(*max_concurrent_workers),
            }),
        }
    }
}

#[derive(Debug)]
pub(in crate::shell) struct AddBotDialog {
    team: TeamId,
    /// Set on the Edit bot form: the bot it changes and the values it opened with.
    edit: Option<BotEdit>,
    character: TeamCharacter,
    name: Entity<TextField>,
    role: Entity<TextField>,
    /// The kinds the service lists, the ones this host cannot run included: those keep their Marketplace links.
    kinds: Vec<KindChoice>,
    /// The service's agent kinds, which the picker reads for each kind's models and levels.
    catalogue: Vec<AgentKind>,
    /// The shared model picker: the form's "Agent and model" field.
    picker: Entity<ModelPicker>,
    opened: OpenedBotChoice,
    host_select: Entity<SelectView>,
    /// The offered kinds this host cannot run, each with the Marketplace item its link opens.
    unavailable: Vec<UnavailableKind>,
    pub(super) skills: SkillChips,
    return_to_team_edit: Option<Box<TeamFormDialog>>,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

/// The bot an Edit bot form changes, and the values it opened with.
#[derive(Clone, Debug)]
struct BotEdit {
    bot: BotId,
    opened: BotForm,
}

impl AddBotDialog {
    #[cfg(test)]
    pub(super) fn is_edit(&self) -> bool {
        self.edit.is_some()
    }

    /// The values the form holds now, as the service names them.
    fn form(&self, cx: &App) -> BotForm {
        let picker = self.picker.read(cx).state();
        let (model, effort) = sent_values(picker, &self.catalogue, &self.opened);
        BotForm {
            name: self.name.read(cx).text().to_owned(),
            job: self.role.read(cx).text().to_owned(),
            kind: kind_id(picker, &self.opened.agents).unwrap_or_default(),
            model,
            effort,
            skills: self.skills.chosen.clone(),
            character: self.character,
        }
    }

    /// The service's kind the picker's agent names; `None` when the picker names no agent.
    fn kind(&self, cx: &App) -> Option<String> {
        kind_id(self.picker.read(cx).state(), &self.opened.agents)
    }
}

/// A kind the Add bot form lists as unavailable on this host, and the Marketplace item of that kind.
#[derive(Debug)]
struct UnavailableKind {
    id: String,
    name: String,
    item: MarketplaceItemId,
}

#[derive(Debug)]
pub(in crate::shell) struct EditBriefDialog {
    team: TeamId,
    project: ProjectId,
    field: Entity<TextField>,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

/// One Workspaces project option offered inside `Edit project` -> `Advanced options`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WorkspaceLinkChoice {
    id: String,
    name: String,
    detail: String,
}

/// The `Edit project` modal opened from the sidebar project context menu.
#[derive(Debug)]
pub(in crate::shell) struct EditProjectDialog {
    team: TeamId,
    project: ProjectId,
    name: Entity<TextField>,
    opened_name: String,
    goal: Entity<TextField>,
    opened_goal: String,
    owner_team_id: String,
    linked_team_ids: Vec<String>,
    opened_linked_team_ids: Vec<String>,
    link_team_picker: Entity<PickerView>,
    workspaces: bool,
    reach: HostReach,
    link_saved: bool,
    advanced_open: bool,
    workspace_options: Vec<WorkspaceLinkChoice>,
    workspace_picker: Entity<PickerView>,
    source_project: Option<String>,
    opened_source_project: Option<String>,
    link_name: Option<String>,
    code_source: CodeSource,
    opened_code_source: Option<CodeSource>,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

/// Quick picker modal opened by `Link team` in the sidebar project context menu.
#[derive(Debug)]
pub(in crate::shell) struct LinkTeamDialog {
    team: TeamId,
    project: ProjectId,
    project_name: String,
    picker: Entity<PickerView>,
    selected_team_key: Option<String>,
    has_candidates: bool,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

/// The team dialog on screen, if any.
#[derive(Debug)]
pub(in crate::shell) enum TeamDialog {
    /// The New team form, or the Edit team form.
    Team(TeamFormDialog),
    /// Boxed, as its Advanced options make it much larger than the other forms.
    AddBot(Box<AddBotDialog>),
    EditBrief(EditBriefDialog),
    /// The New project form of a team.
    NewProject(NewProjectDialog),
    /// The Edit project modal (Name, Goal, Teams, Connected to code, Advanced options).
    EditProject(Box<EditProjectDialog>),
    /// Quick action dialog to link another host Team to a project.
    LinkTeam(LinkTeamDialog),
    /// Edit modal for fixed Swarm system roles (`Coordinator`, `Monitor`).
    SystemRole(Box<SystemRoleDialog>),
}

impl TeamDialog {
    fn take_return_to_team_edit(&mut self) -> Option<TeamFormDialog> {
        match self {
            TeamDialog::AddBot(dialog) => dialog.return_to_team_edit.take().map(|parent| *parent),
            TeamDialog::SystemRole(dialog) => {
                dialog.return_to_team_edit.take().map(|parent| *parent)
            }
            _ => None,
        }
    }
}

/// A confirm before a Bot Teams item is deleted (X-DLG-01, destructive where it loses data).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum TeamConfirm {
    /// A team goes with its bots, projects and tasks; a refusal of the service shows on its card.
    RemoveTeam {
        team: TeamId,
        name: String,
    },
    DeleteProject {
        team: TeamId,
        project: ProjectId,
        name: String,
        /// Why the service refused the last delete, shown until the confirm closes.
        error: Option<String>,
    },
    DeleteMemory {
        team: TeamId,
        memory: MemoryId,
    },
    /// A bot leaves its team. The service refuses it while the bot owns open tasks, and the reason stays here.
    RemoveBot {
        team: TeamId,
        bot: BotId,
        name: String,
        /// Why the service refused the last removal, shown until the confirm closes.
        error: Option<String>,
    },
}

/// A field whose changes redraw the dialog, so its buttons follow what is typed. Enter submits.
pub(super) fn watched_field(
    label: &'static str,
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<Shell>,
) -> (Entity<TextField>, Subscription) {
    let field = cx.new(|cx| TextField::new(cx).label(label).placeholder(placeholder));
    let subscription = cx.subscribe_in(
        &field,
        window,
        |shell, _, event: &TextFieldEvent, _, cx| match event {
            TextFieldEvent::Changed => cx.notify(),
            TextFieldEvent::Submitted => shell.submit_team_dialog(cx),
        },
    );
    (field, subscription)
}

impl Shell {
    /// "New team" on the Bot teams page. Nothing opens without a connected service.
    pub(in crate::shell) fn open_new_team(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.model.teams().is_connected() {
            return;
        }
        let (name, name_events) = watched_field("Name", "Team name", window, cx);
        let (purpose, purpose_events) =
            watched_field("Purpose", "What the team is for (optional)", window, cx);
        // A new team has no bots yet, so there is no lead bot to choose (4.5).
        let lead = cx.new(|cx| {
            SelectView::new(Vec::<String>::new(), cx)
                .label("Lead bot")
                .placeholder("No bots yet")
                .disabled(true)
                .layer(OverlayLayer::Dialog)
        });
        let hosts: Vec<String> = self
            .model
            .teams()
            .hosts()
            .iter()
            .map(|host| host.name.clone())
            .collect();
        let host_select = cx.new(|cx| {
            SelectView::new(hosts, cx)
                .label("Host")
                .selected(Some(0))
                .layer(OverlayLayer::Dialog)
        });
        let host_events = cx.subscribe_in(
            &host_select,
            window,
            |shell, _, event: &SelectEvent, _, cx| match event {
                SelectEvent::Changed(index) => shell.set_new_team_host(*index, cx),
            },
        );
        self.team_dialog = Some(TeamDialog::Team(TeamFormDialog {
            name,
            purpose,
            mode: TeamFormMode::New {
                lead,
                host_select,
                host: 0,
            },
            workspaces: false,
            access: TeamAccess::Full,
            advanced_open: false,
            error: None,
            _subscriptions: vec![name_events, purpose_events, host_events],
        }));
        cx.notify();
    }

    /// "Add bot" on a team card (D-AG-33).
    pub(in crate::shell) fn open_add_bot(
        &mut self,
        team: TeamId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_bot_form(team, None, window, cx);
    }

    /// "Edit bot" on the Edit team form: the Add bot form, filled with the bot's values.
    pub(super) fn open_edit_bot(
        &mut self,
        team: TeamId,
        bot: BotId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(current) = self
            .model
            .teams()
            .team(team)
            .and_then(|team| team.bot(bot))
            .cloned()
        else {
            return;
        };
        self.open_bot_form(team, Some(current), window, cx);
    }

    /// Brand colours of each agent kind from the extension store, or empty when disconnected.
    pub(super) fn current_agent_brands(&self, cx: &App) -> BTreeMap<String, AgentBrand> {
        match &self.service {
            Some(_) => {
                let state = self.store.read(cx).state();
                let (installed, catalogue) = state.extension_lists();
                agent_brands(installed, catalogue)
            }
            None => BTreeMap::new(),
        }
    }

    /// Takes an open `Edit team` draft for `team` so a child dialog can return to it cleanly.
    pub(super) fn take_parent_team_edit(&mut self, team: TeamId) -> Option<Box<TeamFormDialog>> {
        match self.team_dialog.take() {
            Some(TeamDialog::Team(parent))
                if matches!(
                    &parent.mode,
                    TeamFormMode::Edit {
                        team: parent_team, ..
                    } if *parent_team == team
                ) =>
            {
                Some(Box::new(parent))
            }
            other => {
                self.team_dialog = other;
                None
            }
        }
    }

    /// The Add bot form, or the Edit bot form when `bot` is given.
    fn open_bot_form(
        &mut self,
        team: TeamId,
        bot: Option<Bot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.model.teams().is_connected() {
            return;
        }
        let return_to_team_edit = self.take_parent_team_edit(team);
        let (name, name_events) = watched_field("Name", "Bot name", window, cx);
        let (role, role_events) =
            watched_field("Role", "What this bot is responsible for", window, cx);
        if let Some(current) = &bot {
            name.update(cx, |field, cx| field.set_text(&current.name, window, cx));
            role.update(cx, |field, cx| field.set_text(&current.role, window, cx));
        }
        // A connected service offers the kinds it lists; sample data offers the four built-ins. The picker offers the
        // kinds this host can run, and the others keep their Marketplace links.
        let (kinds, offered, catalogue, brands, reasons, reading, featured, fast_offered) =
            match &self.service {
                Some(_) => {
                    let brands = self.current_agent_brands(cx);
                    let state = self.store.read(cx).state();
                    (
                        bot_kind_choices(&state.agent_kinds),
                        session_kind_choices(&state.agent_kinds),
                        state.agent_kinds.clone(),
                        brands,
                        listing_reasons(&state.agent_model_listings),
                        state.agent_model_reading.clone(),
                        featured_rows(&state.agent_model_listings),
                        state.agent_fast,
                    )
                }
                None => (
                    sample_bot_kind_choices(),
                    sample_bot_kind_choices(),
                    Vec::new(),
                    BTreeMap::new(),
                    BTreeMap::new(),
                    BTreeSet::new(),
                    BTreeMap::new(),
                    false,
                ),
            };
        let stored = bot.as_ref().map(|current| {
            (
                current.kind.as_str(),
                current.model.as_deref(),
                current.effort.as_deref(),
            )
        });
        let (picker_state, opened) = bot_picker(
            &BotPickerCatalog {
                catalogue: &catalogue,
                offered: &offered,
                brands: &brands,
                fast_offered,
                reasons: &reasons,
                reading: &reading,
                featured: &featured,
            },
            stored,
        );
        let picker = cx.new(|cx| {
            ModelPicker::new(picker_state, cx)
                .field_style()
                .layer(OverlayLayer::Dialog)
        });
        let marketplace = self.model.marketplace();
        let unavailable: Vec<UnavailableKind> = kinds
            .iter()
            .filter(|kind| kind.unavailable.is_some())
            .filter_map(|kind| {
                let item = marketplace
                    .items
                    .iter()
                    .find(|item| item.agent_kind.as_deref() == Some(kind.id.as_str()))?;
                Some(UnavailableKind {
                    id: kind.id.clone(),
                    name: kind.name.clone(),
                    item: item.id,
                })
            })
            .collect();
        // Bots run on the team's host; choosing another host waits for per-bot hosts.
        let team_host = self
            .model
            .teams()
            .team(team)
            .map(|team| team.host.clone())
            .unwrap_or_default();
        let host_select = cx.new(|cx| {
            SelectView::new([team_host], cx)
                .label("Host")
                .selected(Some(0))
                .disabled(true)
                .layer(OverlayLayer::Dialog)
        });
        let skills = SkillChips::new(
            bot.as_ref()
                .map(|current| current.skills.clone())
                .unwrap_or_default(),
            self.discovered_skills(cx),
            cx,
        );
        self.ask_skills_once(cx);
        let edit = bot.as_ref().map(|current| BotEdit {
            bot: current.id,
            opened: BotForm::of(current),
        });
        let character = bot.as_ref().map_or_else(
            || {
                let team_bots = self
                    .model
                    .teams()
                    .team(team)
                    .map(|t| t.bots.as_slice())
                    .unwrap_or_default();
                TeamCharacter::ALL
                    .into_iter()
                    .find(|candidate| !team_bots.iter().any(|b| b.character == *candidate))
                    .unwrap_or_else(|| {
                        TeamCharacter::ALL[team_bots.len() % TeamCharacter::ALL.len()]
                    })
            },
            |current| current.character,
        );
        self.team_dialog = Some(TeamDialog::AddBot(Box::new(AddBotDialog {
            team,
            edit,
            character,
            name,
            role,
            kinds,
            catalogue,
            picker,
            opened,
            host_select,
            unavailable,
            skills,
            return_to_team_edit,
            error: None,
            _subscriptions: vec![name_events, role_events],
        })));
        cx.notify();
    }

    pub(super) fn set_new_team_host(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(TeamDialog::Team(TeamFormDialog {
            mode: TeamFormMode::New { host, .. },
            ..
        })) = &mut self.team_dialog
        {
            *host = index;
        }
        cx.notify();
    }

    pub(super) fn set_team_workspaces(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(TeamDialog::Team(dialog)) = &mut self.team_dialog {
            dialog.workspaces = on;
        }
        cx.notify();
    }

    pub(super) fn toggle_team_form_advanced(&mut self, cx: &mut Context<Self>) {
        if let Some(TeamDialog::Team(dialog)) = &mut self.team_dialog {
            dialog.advanced_open = !dialog.advanced_open;
        }
        cx.notify();
    }

    pub(super) fn set_team_access_choice(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(TeamDialog::Team(dialog)) = &mut self.team_dialog {
            dialog.access = if index == 1 {
                TeamAccess::Default
            } else {
                TeamAccess::Full
            };
        }
        cx.notify();
    }

    /// Adjusts the Swarm concurrency cap (`1..=64`, default `5`) on the Edit team form.
    pub(super) fn set_edit_team_max_workers(&mut self, delta: i32, cx: &mut Context<Self>) {
        if let Some(TeamDialog::Team(TeamFormDialog {
            mode:
                TeamFormMode::Edit {
                    max_concurrent_workers,
                    ..
                },
            ..
        })) = &mut self.team_dialog
        {
            let next = i64::from(*max_concurrent_workers) + i64::from(delta);
            *max_concurrent_workers = next.clamp(1, 64) as u32;
        }
        cx.notify();
    }

    /// Chooses the character on the Add/Edit bot form.
    pub(super) fn set_bot_character(&mut self, next: TeamCharacter, cx: &mut Context<Self>) {
        if let Some(TeamDialog::AddBot(dialog)) = &mut self.team_dialog {
            dialog.character = next;
        }
        cx.notify();
    }

    /// Creates a team or adds a bot from the open form. A refusal keeps the form open with why.
    pub(super) fn submit_team_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.team_dialog.take() else {
            return;
        };
        // With a service connected, the form goes to it; sample data changes locally, as before.
        let dialog = match (dialog, self.service.clone()) {
            (TeamDialog::Team(dialog), Some(service)) => {
                return match dialog.edit_values(cx) {
                    Some(values) => self.send_edit_team(service, dialog, values, cx),
                    None => self.send_new_team(service, dialog, cx),
                };
            }
            (TeamDialog::AddBot(dialog), Some(service)) => {
                return self.send_add_bot(service, *dialog, cx);
            }
            (TeamDialog::EditBrief(dialog), Some(service)) => {
                return self.send_edit_brief(service, dialog, cx);
            }
            (TeamDialog::NewProject(dialog), Some(service)) => {
                return self.send_new_project(service, dialog, cx);
            }
            (TeamDialog::EditProject(dialog), Some(service)) => {
                return self.send_edit_project(service, *dialog, cx);
            }
            (TeamDialog::LinkTeam(dialog), Some(service)) => {
                return self.send_link_team(service, dialog, cx);
            }
            (TeamDialog::SystemRole(dialog), Some(service)) => {
                return self.send_system_role_update(service, *dialog, cx);
            }
            (dialog, _) => dialog,
        };
        self.team_dialog = match dialog {
            TeamDialog::Team(mut dialog) => match self.save_team_locally(&dialog, cx) {
                Ok(()) => None,
                Err(error) => {
                    dialog.error = Some(error.message().into());
                    Some(TeamDialog::Team(dialog))
                }
            },
            TeamDialog::EditBrief(mut dialog) => {
                let brief = dialog.field.read(cx).text().to_owned();
                match self
                    .model
                    .teams_mut()
                    .save_brief(dialog.team, dialog.project, &brief)
                {
                    Ok(()) => None,
                    Err(error) => {
                        dialog.error = Some(error.message().into());
                        Some(TeamDialog::EditBrief(dialog))
                    }
                }
            }
            TeamDialog::NewProject(mut dialog) => match self.save_project_locally(&dialog, cx) {
                Ok(()) => None,
                Err(error) => {
                    dialog.error = Some(error.message().into());
                    Some(TeamDialog::NewProject(dialog))
                }
            },
            TeamDialog::EditProject(mut dialog) => {
                match self.save_edit_project_locally(&dialog, cx) {
                    Ok(()) => None,
                    Err(error) => {
                        dialog.error = Some(error.message().into());
                        Some(TeamDialog::EditProject(dialog))
                    }
                }
            }
            TeamDialog::LinkTeam(mut dialog) => match self.save_link_team_locally(&dialog) {
                Ok(()) => None,
                Err(error) => {
                    dialog.error = Some(error.message().into());
                    Some(TeamDialog::LinkTeam(dialog))
                }
            },
            TeamDialog::AddBot(mut dialog) => match self.save_bot_locally(&dialog, cx) {
                Ok(()) => dialog
                    .return_to_team_edit
                    .take()
                    .map(|parent| TeamDialog::Team(*parent)),
                Err(error) => {
                    dialog.error = Some(error.message().into());
                    Some(TeamDialog::AddBot(dialog))
                }
            },
            TeamDialog::SystemRole(mut dialog) => dialog
                .return_to_team_edit
                .take()
                .map(|parent| TeamDialog::Team(*parent)),
        };
        cx.notify();
    }

    /// Creates the team of a New team form, or changes the team of an Edit team form, on sample data.
    fn save_team_locally(&mut self, dialog: &TeamFormDialog, cx: &App) -> Result<(), TeamError> {
        match &dialog.mode {
            TeamFormMode::New { host, .. } => {
                let id = self.model.teams_mut().create_team(NewTeam {
                    name: dialog.name.read(cx).text().to_owned(),
                    purpose: dialog.purpose.read(cx).text().to_owned(),
                    host: *host,
                    workspaces: dialog.workspaces,
                })?;
                if dialog.access != TeamAccess::Full {
                    let _ = self.model.teams_mut().set_access(id, dialog.access);
                }
                Ok(())
            }
            TeamFormMode::Edit { .. } => {
                let Some(values) = dialog.edit_values(cx) else {
                    return Ok(());
                };
                let change = self.team_change(values.team, &values.opened, &values.form)?;
                if !change.is_empty() {
                    self.model.teams_mut().change_team(values.team, &change)?;
                }
                if let Some(access) = values.changed_access {
                    self.model.teams_mut().set_access(values.team, access)?;
                }
                Ok(())
            }
        }
    }

    /// What an Edit team form changes on `team`, which must still be there.
    fn team_change(
        &self,
        team: TeamId,
        opened: &TeamForm,
        form: &TeamForm,
    ) -> Result<TeamChange, TeamError> {
        self.model.teams().team(team).ok_or(TeamError::Missing)?;
        TeamChange::between(opened, form)
    }

    /// Sends the Edit team form: `team.update` carries only the fields it changed, `team.swarm_config_update`
    /// runs if the concurrency cap changed, and an unchanged form sends nothing.
    fn send_edit_team(
        &mut self,
        service: ServiceHandle,
        dialog: TeamFormDialog,
        values: TeamEditValues,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let change = match self.team_change(values.team, &values.opened, &values.form) {
            Ok(change) => change,
            Err(error) => {
                let message = error.message().into();
                return self.finish_team_dialog(TeamDialog::Team(dialog), Some(message), cx);
            }
        };
        if change.is_empty() && values.changed_access.is_none() && values.changed_cap.is_none() {
            return cx.notify();
        }
        let Some(key) = self.team_key(values.team, cx) else {
            let message = TeamError::Missing.message().into();
            return self.finish_team_dialog(TeamDialog::Team(dialog), Some(message), cx);
        };
        let params =
            (!change.is_empty() || values.changed_access.is_some()).then(|| TeamUpdateParams {
                team: key.clone(),
                name: change.name,
                purpose: change.purpose,
                character: change.character,
                access: values.changed_access,
                workspaces: change.workspaces,
            });
        let config_params = values.changed_cap.map(|cap| TeamSwarmConfigUpdateParams {
            team: key,
            max_concurrent_workers: cap,
        });
        let form = TeamDialog::Team(dialog);
        cx.spawn(async move |this, cx| {
            let mut err = None;
            if let Some(params) = params
                && let Err(refusal) = service.update_team(params).await
            {
                err = Some(refusal.message().into());
            }
            if err.is_none()
                && let Some(cfg) = config_params
                && let Err(refusal) = service.update_swarm_config(cfg).await
            {
                err = Some(refusal.message().into());
            }
            this.update(cx, |shell, cx| {
                shell.finish_team_dialog(form, err, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Sends the New team form. A name the form cannot use reopens it at once; the service's refusal reopens it
    /// with its message. An accepted team shows once the teams are read again.
    fn send_new_team(
        &mut self,
        service: ServiceHandle,
        dialog: TeamFormDialog,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let name = dialog.name.read(cx).text().to_owned();
        let purpose = dialog.purpose.read(cx).text().to_owned();
        let workspaces = dialog.workspaces;
        // Default Full leaves access as None so the server applies its admin/non-admin safety fallback.
        let access = (dialog.access != TeamAccess::Full).then_some(dialog.access);
        let form = TeamDialog::Team(dialog);
        let name = match check_name(&name) {
            Ok(name) => name,
            Err(error) => return self.finish_team_dialog(form, Some(error.message().into()), cx),
        };
        let params = TeamCreateParams {
            name,
            purpose: Self::non_empty(&purpose),
            character: None,
            access,
            workspaces: Some(workspaces),
        };
        cx.spawn(async move |this, cx| {
            let answer = service.create_team(params).await;
            this.update(cx, |shell, cx| {
                let message = answer.err().map(|refusal| refusal.message().into());
                shell.finish_team_dialog(form, message, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Adds the bot of an Add bot form, or changes the bot of an Edit bot form, on sample data.
    fn save_bot_locally(&mut self, dialog: &AddBotDialog, cx: &App) -> Result<(), TeamError> {
        let form = dialog.form(cx);
        match &dialog.edit {
            None => self
                .model
                .teams_mut()
                .add_bot(
                    dialog.team,
                    NewBot {
                        name: form.name,
                        role: form.job,
                        kind: form.kind,
                        model: form.model,
                        effort: form.effort,
                        character: Some(form.character),
                    },
                )
                .map(|_| ()),
            Some(edit) => {
                let change = BotChange::between(&edit.opened, &form)?;
                self.model
                    .teams_mut()
                    .change_bot(dialog.team, edit.bot, &change)
            }
        }
    }

    /// Sends the Add bot form, as `send_new_team` sends a team. The bot's team is the service's id for it.
    fn send_add_bot(
        &mut self,
        service: ServiceHandle,
        dialog: AddBotDialog,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        if dialog.edit.is_some() {
            return self.send_edit_bot(service, dialog, cx);
        }
        let name = dialog.name.read(cx).text().to_owned();
        let job = dialog.role.read(cx).text().trim().to_owned();
        let kind = dialog.kind(cx);
        let form = dialog.form(cx);
        let (model, effort, skills, character) =
            (form.model, form.effort, form.skills, form.character);
        let no_kinds = dialog.kinds.is_empty();
        let team = self.team_key(dialog.team, cx);
        let form = TeamDialog::AddBot(Box::new(dialog));
        let name = match check_name(&name) {
            Ok(name) => name,
            Err(error) => return self.finish_team_dialog(form, Some(error.message().into()), cx),
        };
        let Some(team) = team else {
            let missing = TeamError::Missing.message();
            return self.finish_team_dialog(form, Some(missing.into()), cx);
        };
        // The bot's kind is the service's id for the kind the form chose, never one the desktop made up.
        let Some(kind) = kind else {
            let message = if no_kinds {
                NO_AGENT_KIND
            } else {
                NO_AVAILABLE_KIND
            };
            return self.finish_team_dialog(form, Some(message.into()), cx);
        };
        let params = BotAddParams {
            team,
            name,
            job,
            kind,
            model,
            effort,
            lead: false,
            skills,
            character: Some(character),
        };
        cx.spawn(async move |this, cx| {
            let answer = service.add_bot(params).await;
            this.update(cx, |shell, cx| {
                let message = answer.err().map(|refusal| refusal.message().into());
                shell.finish_team_dialog(form, message, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Sends the Edit bot form: `team.bot_update` carries only the fields it changed, and a form that changed nothing
    /// sends nothing. A refusal reopens the form with its message.
    fn send_edit_bot(
        &mut self,
        service: ServiceHandle,
        dialog: AddBotDialog,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let Some(edit) = dialog.edit.clone() else {
            return;
        };
        let team = dialog.team;
        let values = dialog.form(cx);
        let form = TeamDialog::AddBot(Box::new(dialog));
        let change = match BotChange::between(&edit.opened, &values) {
            Ok(change) => change,
            Err(error) => return self.finish_team_dialog(form, Some(error.message().into()), cx),
        };
        if change.is_empty() {
            return self.finish_team_dialog(form, None, cx);
        }
        let (Some(team_key), Some(bot_key)) =
            (self.team_key(team, cx), self.service_key(edit.bot.0, cx))
        else {
            let missing = TeamError::Missing.message();
            return self.finish_team_dialog(form, Some(missing.into()), cx);
        };
        let params = BotUpdateParams {
            team: team_key,
            bot: bot_key,
            name: change.name,
            job: change.job,
            kind: change.kind,
            model: change.model,
            effort: change.effort,
            lead: None,
            skills: change.skills,
            character: change.character,
        };
        cx.spawn(async move |this, cx| {
            let answer = service.update_bot(params).await;
            this.update(cx, |shell, cx| {
                let message = answer.err().map(|refusal| refusal.message().into());
                shell.finish_team_dialog(form, message, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Sends the brief of the Edit brief form, as `send_add_bot` sends a bot. A refusal reopens the form with its
    /// message; an accepted brief shows once the teams are read again.
    fn send_edit_brief(
        &mut self,
        service: ServiceHandle,
        dialog: EditBriefDialog,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let brief = dialog.field.read(cx).text().trim().to_owned();
        let team = self.team_key(dialog.team, cx);
        let project = self.service_key(dialog.project.0, cx);
        let form = TeamDialog::EditBrief(dialog);
        let (Some(team), Some(project)) = (team, project) else {
            let missing = TeamError::Missing.message();
            return self.finish_team_dialog(form, Some(missing.into()), cx);
        };
        cx.spawn(async move |this, cx| {
            let answer = service.save_brief(team, project, brief).await;
            this.update(cx, |shell, cx| {
                let message = answer.err().map(|refusal| refusal.message().into());
                shell.finish_team_dialog(form, message, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Sends a project delete to the service, as `send_add_bot` sends a bot. The project's page goes back to its
    /// team's Board once the service accepts; a refusal reopens the confirm with its message.
    fn send_delete_project(
        &mut self,
        service: ServiceHandle,
        confirm: TeamConfirm,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let TeamConfirm::DeleteProject { team, project, .. } = &confirm else {
            return;
        };
        let (team, project) = (*team, *project);
        let (Some(team_key), Some(project_key)) =
            (self.team_key(team, cx), self.service_key(project.0, cx))
        else {
            let missing = TeamError::Missing.message();
            return self.finish_team_confirm(confirm, Some(missing.into()), cx);
        };
        cx.spawn(async move |this, cx| {
            let answer = service.delete_project(team_key, project_key).await;
            this.update(cx, |shell, cx| {
                match answer {
                    Ok(_) => shell.model.open_team_page(TeamPage::Board(team)),
                    Err(refusal) => {
                        shell.finish_team_confirm(confirm, Some(refusal.message().into()), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Sends a bot removal without `unassign`: a bot that owns open tasks is refused, and the service's words for the
    /// refusal stay on the confirm. The bot leaves the team once the service accepts.
    fn send_remove_bot(
        &mut self,
        service: ServiceHandle,
        confirm: TeamConfirm,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let TeamConfirm::RemoveBot { team, bot, .. } = &confirm else {
            return;
        };
        let (team, bot) = (*team, *bot);
        let (Some(team_key), Some(bot_key)) =
            (self.team_key(team, cx), self.service_key(bot.0, cx))
        else {
            let missing = TeamError::Missing.message();
            return self.finish_team_confirm(confirm, Some(missing.into()), cx);
        };
        let params = BotRemoveParams {
            team: team_key,
            bot: bot_key,
            unassign: false,
        };
        cx.spawn(async move |this, cx| {
            let answer = service.remove_bot(params).await;
            this.update(cx, |shell, cx| {
                if let Err(refusal) = answer {
                    shell.finish_team_confirm(confirm, Some(refusal.message().into()), cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Sends a team delete without `force`: a team with a running task is refused, and the service's words for the
    /// refusal stay on the team's card.
    fn send_delete_team(&mut self, service: ServiceHandle, team: TeamId, cx: &mut Context<Self>) {
        cx.notify();
        self.model.teams_mut().set_removal_notice(team, None);
        let Some(key) = self.team_key(team, cx) else {
            let missing = TeamError::Missing.message().to_owned();
            return self
                .model
                .teams_mut()
                .set_removal_notice(team, Some(missing));
        };
        cx.spawn(async move |this, cx| {
            let answer = service.remove_team(key).await;
            this.update(cx, |shell, cx| {
                let notice = answer.err().map(|refusal| refusal.message());
                shell.model.teams_mut().set_removal_notice(team, notice);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Reopens a confirm the service refused, with its message, unless another confirm has opened meanwhile.
    fn finish_team_confirm(
        &mut self,
        confirm: TeamConfirm,
        message: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let Some(message) = message else {
            return cx.notify();
        };
        if self.team_confirm.is_some() {
            return cx.notify();
        }
        self.team_confirm = Some(match confirm {
            TeamConfirm::DeleteProject {
                team,
                project,
                name,
                ..
            } => TeamConfirm::DeleteProject {
                team,
                project,
                name,
                error: Some(message.to_string()),
            },
            TeamConfirm::RemoveBot {
                team, bot, name, ..
            } => TeamConfirm::RemoveBot {
                team,
                bot,
                name,
                error: Some(message.to_string()),
            },
            other => other,
        });
        cx.notify();
    }

    /// Closes a form the service accepted (`message` is `None`). Otherwise the form comes back with the message,
    /// unless another form has been opened meanwhile.
    pub(super) fn finish_team_dialog(
        &mut self,
        mut form: TeamDialog,
        message: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let Some(message) = message else {
            if self.team_dialog.is_none()
                && let Some(parent) = form.take_return_to_team_edit()
            {
                self.team_dialog = Some(TeamDialog::Team(parent));
            }
            return cx.notify();
        };
        if self.team_dialog.is_some() {
            return cx.notify();
        }
        match &mut form {
            TeamDialog::Team(dialog) => dialog.error = Some(message),
            TeamDialog::AddBot(dialog) => dialog.error = Some(message),
            TeamDialog::EditBrief(dialog) => dialog.error = Some(message),
            TeamDialog::NewProject(dialog) => dialog.error = Some(message),
            TeamDialog::EditProject(dialog) => dialog.error = Some(message),
            TeamDialog::LinkTeam(dialog) => dialog.error = Some(message),
            TeamDialog::SystemRole(dialog) => dialog.error = Some(message),
        }
        self.team_dialog = Some(form);
        cx.notify();
    }

    /// The service's id for a team of this shell, as the store numbered it.
    pub(super) fn team_key(&self, team: TeamId, cx: &App) -> Option<String> {
        self.service_key(team.0, cx)
    }

    /// The service's id for the item the store numbered `number`: a team, a project or a card.
    fn service_key(&self, number: u32, cx: &App) -> Option<String> {
        self.store
            .read(cx)
            .state()
            .team_ids
            .key(number)
            .map(str::to_owned)
    }

    /// The text without its surrounding spaces, or none when it is blank.
    fn non_empty(text: &str) -> Option<String> {
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }

    pub(super) fn close_team_dialog(&mut self, cx: &mut Context<Self>) {
        self.team_dialog = self
            .team_dialog
            .take()
            .and_then(|mut dialog| dialog.take_return_to_team_edit())
            .map(TeamDialog::Team);
        cx.notify();
    }

    fn close_all_team_dialogs(&mut self, cx: &mut Context<Self>) {
        self.team_dialog = None;
        cx.notify();
    }

    /// "Edit brief" on a project page: the brief opens in a field, ready to change.
    pub(super) fn open_edit_brief(
        &mut self,
        team: TeamId,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let brief = self
            .model
            .teams()
            .team(team)
            .and_then(|team| team.project(project))
            .map(|project| project.brief.clone())
            .unwrap_or_default();
        let field = cx.new(|cx| {
            TextField::new(cx)
                .label("Brief")
                .placeholder("What this project is for")
                .with_text(brief)
        });
        let events =
            cx.subscribe_in(
                &field,
                window,
                |shell, _, event: &TextFieldEvent, _, cx| match event {
                    TextFieldEvent::Changed => cx.notify(),
                    TextFieldEvent::Submitted => shell.submit_team_dialog(cx),
                },
            );
        self.team_dialog = Some(TeamDialog::EditBrief(EditBriefDialog {
            team,
            project,
            field,
            error: None,
            _subscriptions: vec![events],
        }));
        cx.notify();
    }

    /// Opens the `Edit project` dialog for `(owner_team, project)` from the project context menu.
    pub(super) fn open_edit_project(
        &mut self,
        team: TeamId,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((owner_team, project_data)) = self.model.teams().project_owner(team, project)
        else {
            return;
        };
        let owner_team_id = owner_team.id;
        let owner_wire_id = if project_data.owner_team_id.is_empty() {
            self.project_team_wire_key(owner_team_id, cx)
        } else {
            project_data.owner_team_id.clone()
        };
        let project_snapshot = project_data.clone();
        let owner_host = owner_team.host.clone();
        let workspaces = owner_team.workspaces;
        let reach = owner_team.reach;

        let (name, name_events) = watched_field("Name", "Project name", window, cx);
        name.update(cx, |field, cx| {
            field.set_text(&project_snapshot.name, window, cx)
        });
        let (goal, goal_events) =
            watched_field("Goal", "What the project is for (optional)", window, cx);
        goal.update(cx, |field, cx| {
            field.set_text(&project_snapshot.goal, window, cx)
        });

        let linked_team_ids = project_snapshot.linked_team_ids.clone();
        let link_items = self.linkable_team_picker_items(
            owner_team_id,
            &owner_wire_id,
            &linked_team_ids,
            &owner_host,
            cx,
        );
        let link_disabled = link_items.is_empty();
        let link_reason = link_disabled.then_some(SharedString::from(
            "No other teams on this host available to link",
        ));
        let link_state =
            PickerState::new("Link team", link_items).empty_match_title("No matching teams");
        let link_team_picker = cx.new(|cx| {
            PickerView::new(
                "edit-project-link-team",
                "Link team",
                "+ Link team",
                link_state,
                cx,
            )
            .layer(OverlayLayer::Dialog)
            .chip_trigger()
            .clear_on_open()
            .max_height(260.0)
            .width(PopoverWidth::Medium)
            .disabled(link_disabled)
            .disabled_reason(link_reason)
            .trigger_selector("edit-project-link-team-trigger")
        });
        let link_team_events =
            cx.subscribe(&link_team_picker, |shell, _, event: &PickerEvent, cx| {
                if let PickerEvent::Chosen(team_key) = event {
                    shell.add_edit_project_linked_team(team_key.as_ref(), cx);
                }
            });

        let workspace_options = self.workspace_link_choices(&owner_host, cx);
        let workspace_items = workspace_link_picker_items(&workspace_options);
        let searchable = workspace_options.len() > 1;
        let selected_source = project_snapshot.source_project.clone();
        let picker_state = PickerState::new("Workspaces projects", workspace_items)
            .empty_match_title("No matching Workspaces projects");
        let workspace_picker = cx.new(|cx| {
            let mut picker = PickerView::new(
                "edit-project-workspace",
                "Workspaces project",
                "Choose a Workspaces project (optional)",
                picker_state,
                cx,
            )
            .layer(OverlayLayer::Dialog)
            .searchable(searchable)
            .clear_on_open()
            .max_height(260.0)
            .width(PopoverWidth::Large)
            .trigger_selector("edit-project-workspace-trigger");
            if let Some(selected) = selected_source.as_deref() {
                picker.set_selected(Some(selected), cx);
            }
            picker
        });
        let workspace_events = cx.subscribe_in(
            &workspace_picker,
            window,
            |shell, picker, event: &PickerEvent, _, cx| {
                if let PickerEvent::Chosen(key) = event {
                    if key.is_empty() {
                        picker.update(cx, |p, cx| p.set_selected(None, cx));
                        shell.set_edit_project_workspace(None, cx);
                    } else {
                        shell.set_edit_project_workspace(Some(key.as_ref()), cx);
                    }
                }
            },
        );

        let code_source = project_snapshot.code_source.unwrap_or(CodeSource::None);
        self.team_dialog = Some(TeamDialog::EditProject(Box::new(EditProjectDialog {
            team: owner_team_id,
            project,
            name,
            opened_name: project_snapshot.name,
            goal,
            opened_goal: project_snapshot.goal,
            owner_team_id: owner_wire_id,
            linked_team_ids: linked_team_ids.clone(),
            opened_linked_team_ids: linked_team_ids,
            link_team_picker,
            workspaces,
            reach,
            link_saved: project_snapshot.link_saved,
            advanced_open: false,
            workspace_options,
            workspace_picker,
            opened_source_project: project_snapshot.source_project.clone(),
            source_project: project_snapshot.source_project,
            link_name: project_snapshot.link,
            opened_code_source: project_snapshot.code_source,
            code_source,
            error: None,
            _subscriptions: vec![name_events, goal_events, link_team_events, workspace_events],
        })));
        cx.notify();
    }

    /// Opens the quick `Link team` picker dialog for `(owner_team, project)`.
    pub(super) fn open_link_project_team(
        &mut self,
        team: TeamId,
        project: ProjectId,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((owner_team, project_data)) = self.model.teams().project_owner(team, project)
        else {
            return;
        };
        let owner_id = owner_team.id;
        let owner_wire_id = if project_data.owner_team_id.is_empty() {
            self.project_team_wire_key(owner_id, cx)
        } else {
            project_data.owner_team_id.clone()
        };
        let owner_host = owner_team.host.clone();
        let project_name = project_data.name.clone();
        let items = self.linkable_team_picker_items(
            owner_id,
            &owner_wire_id,
            &project_data.linked_team_ids,
            &owner_host,
            cx,
        );
        let has_candidates = !items.is_empty();
        let searchable = items.len() > 1;
        let state =
            PickerState::new("Host teams", items).empty_match_title("No other teams on this host");
        let picker = cx.new(|cx| {
            PickerView::new(
                "link-team-picker",
                "Team",
                "Choose a team on this host",
                state,
                cx,
            )
            .layer(OverlayLayer::Dialog)
            .searchable(searchable)
            .clear_on_open()
            .max_height(260.0)
            .width(PopoverWidth::Medium)
            .disabled(!has_candidates)
            .disabled_reason((!has_candidates).then_some(SharedString::from(
                "No other teams on this host available to link",
            )))
            .trigger_selector("link-team-picker-trigger")
        });
        let subscription = cx.subscribe(&picker, |shell, _, event: &PickerEvent, cx| {
            if let PickerEvent::Chosen(team_key) = event {
                if let Some(TeamDialog::LinkTeam(dialog)) = &mut shell.team_dialog {
                    dialog.selected_team_key = Some(team_key.to_string());
                    dialog.error = None;
                }
                cx.notify();
            }
        });
        self.team_dialog = Some(TeamDialog::LinkTeam(LinkTeamDialog {
            team: owner_id,
            project,
            project_name,
            picker,
            selected_team_key: None,
            has_candidates,
            error: None,
            _subscriptions: vec![subscription],
        }));
        cx.notify();
    }

    /// Toggles `archived` on `project` locally and on a connected service.
    pub(super) fn toggle_project_archived(
        &mut self,
        team: TeamId,
        project: ProjectId,
        cx: &mut Context<Self>,
    ) {
        let Some((owner_team, project_data)) = self.model.teams().project_owner(team, project)
        else {
            return;
        };
        let owner_id = owner_team.id;
        let next_archived = !project_data.archived;
        let _ = self
            .model
            .teams_mut()
            .set_project_archived(owner_id, project, next_archived);
        cx.notify();

        let (Some(service), Some(team_key), Some(project_key)) = (
            self.service.clone(),
            self.team_key(owner_id, cx),
            self.service_key(project.0, cx),
        ) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let answer = service
                .set_project_archived(team_key, project_key, next_archived)
                .await;
            if answer.is_err() {
                this.update(cx, |shell, cx| {
                    let _ = shell.model.teams_mut().set_project_archived(
                        owner_id,
                        project,
                        !next_archived,
                    );
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn project_team_wire_key(&self, team: TeamId, cx: &App) -> String {
        self.team_key(team, cx)
            .or_else(|| self.model.teams().team_wire_key(team).map(str::to_owned))
            .unwrap_or_else(|| format!("t{}", team.0))
    }

    fn linkable_team_picker_items(
        &self,
        owner_team: TeamId,
        owner_wire_id: &str,
        linked_team_ids: &[String],
        host: &str,
        cx: &App,
    ) -> Vec<PickerItem> {
        self.model
            .teams()
            .teams()
            .iter()
            .filter(|candidate| candidate.id != owner_team && candidate.host == host)
            .filter_map(|candidate| {
                let key = self.project_team_wire_key(candidate.id, cx);
                if key == owner_wire_id || linked_team_ids.iter().any(|id| id == &key) {
                    return None;
                }
                Some(PickerItem::new(key, candidate.name.clone()).detail(candidate.host.clone()))
            })
            .collect()
    }

    fn workspace_link_choices(&self, host: &str, cx: &App) -> Vec<WorkspaceLinkChoice> {
        let mut choices = Vec::new();
        if host == LOCAL_HOST {
            for project in &self.store.read(cx).state().projects {
                let is_internal = std::path::Path::new(&project.path)
                    .file_name()
                    .is_some_and(|name| name == "bot-teams");
                if !is_internal
                    && !choices
                        .iter()
                        .any(|c: &WorkspaceLinkChoice| c.id == project.id)
                {
                    choices.push(WorkspaceLinkChoice {
                        id: project.id.clone(),
                        name: project.name.clone(),
                        detail: project.path.clone(),
                    });
                }
            }
        }
        if choices.is_empty() {
            for project in &self.model.snapshot().projects {
                if project.hosts.iter().any(|item| item.name == host)
                    && !choices.iter().any(|c| c.id == project.id)
                {
                    choices.push(WorkspaceLinkChoice {
                        id: project.id.clone(),
                        name: project.name.clone(),
                        detail: host.to_owned(),
                    });
                }
            }
        }
        choices
    }

    fn toggle_edit_project_advanced(&mut self, cx: &mut Context<Self>) {
        if let Some(TeamDialog::EditProject(dialog)) = &mut self.team_dialog {
            dialog.advanced_open = !dialog.advanced_open;
        }
        cx.notify();
    }

    fn add_edit_project_linked_team(&mut self, team_key: &str, cx: &mut Context<Self>) {
        let Some(TeamDialog::EditProject(dialog)) = &mut self.team_dialog else {
            return;
        };
        if team_key != dialog.owner_team_id
            && !dialog.linked_team_ids.iter().any(|id| id == team_key)
        {
            dialog.linked_team_ids.push(team_key.to_owned());
        }
        self.refresh_edit_project_team_picker(cx);
        cx.notify();
    }

    fn remove_edit_project_linked_team(&mut self, team_key: &str, cx: &mut Context<Self>) {
        let Some(TeamDialog::EditProject(dialog)) = &mut self.team_dialog else {
            return;
        };
        dialog.linked_team_ids.retain(|id| id != team_key);
        self.refresh_edit_project_team_picker(cx);
        cx.notify();
    }

    fn refresh_edit_project_team_picker(&mut self, cx: &mut Context<Self>) {
        let Some(TeamDialog::EditProject(dialog)) = &self.team_dialog else {
            return;
        };
        let Some(host) = self.model.teams().team(dialog.team).map(|t| t.host.clone()) else {
            return;
        };
        let items = self.linkable_team_picker_items(
            dialog.team,
            &dialog.owner_team_id,
            &dialog.linked_team_ids,
            &host,
            cx,
        );
        let disabled = items.is_empty();
        let reason = disabled.then_some(SharedString::from(
            "No other teams on this host available to link",
        ));
        dialog.link_team_picker.update(cx, |picker, cx| {
            picker.set_items(items, cx);
            picker.set_selected(None, cx);
            picker.set_disabled(disabled, reason, cx);
        });
    }

    fn set_edit_project_workspace(&mut self, id: Option<&str>, cx: &mut Context<Self>) {
        if let Some(TeamDialog::EditProject(dialog)) = &mut self.team_dialog {
            let chosen = id.and_then(|target| {
                dialog
                    .workspace_options
                    .iter()
                    .find(|opt| opt.id == target)
                    .cloned()
            });
            dialog.source_project = chosen.as_ref().map(|opt| opt.id.clone());
            dialog.link_name = chosen.map(|opt| opt.name);
        }
        cx.notify();
    }

    fn set_edit_project_code_source(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(TeamDialog::EditProject(dialog)) = &mut self.team_dialog
            && let Some(source) = CODE_CHOICES.get(index).copied()
            && (dialog.workspaces || index == 0)
        {
            dialog.code_source = source;
        }
        cx.notify();
    }

    fn save_edit_project_locally(
        &mut self,
        dialog: &EditProjectDialog,
        cx: &App,
    ) -> Result<(), TeamError> {
        let name = dialog.name.read(cx).text().to_owned();
        let goal = dialog.goal.read(cx).text().to_owned();
        self.model
            .teams_mut()
            .save_project_details(dialog.team, dialog.project, &name, &goal)?;
        self.model.teams_mut().set_project_linked_teams(
            dialog.team,
            dialog.project,
            dialog.linked_team_ids.clone(),
        )?;
        self.model.teams_mut().set_project_source(
            dialog.team,
            dialog.project,
            dialog.source_project.clone(),
            dialog.link_name.clone(),
            Some(dialog.code_source),
        )?;
        Ok(())
    }

    fn send_edit_project(
        &mut self,
        service: ServiceHandle,
        dialog: EditProjectDialog,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let name = dialog.name.read(cx).text().to_owned();
        let goal = dialog.goal.read(cx).text().trim().to_owned();
        let checked_name = match check_name(&name) {
            Ok(name) => name,
            Err(error) => {
                return self.finish_team_dialog(
                    TeamDialog::EditProject(Box::new(dialog)),
                    Some(error.message().into()),
                    cx,
                );
            }
        };
        let (Some(team_key), Some(project_key)) = (
            self.team_key(dialog.team, cx),
            self.service_key(dialog.project.0, cx),
        ) else {
            return self.finish_team_dialog(
                TeamDialog::EditProject(Box::new(dialog)),
                Some(TeamError::Missing.message().into()),
                cx,
            );
        };

        // Apply optimistic local updates while syncing modified fields to the service.
        let _ = self.model.teams_mut().save_project_details(
            dialog.team,
            dialog.project,
            &checked_name,
            &goal,
        );
        let _ = self.model.teams_mut().set_project_linked_teams(
            dialog.team,
            dialog.project,
            dialog.linked_team_ids.clone(),
        );
        let _ = self.model.teams_mut().set_project_source(
            dialog.team,
            dialog.project,
            dialog.source_project.clone(),
            dialog.link_name.clone(),
            Some(dialog.code_source),
        );

        let name_changed = checked_name != dialog.opened_name;
        let goal_changed = goal != dialog.opened_goal;
        let linked_added: Vec<String> = dialog
            .linked_team_ids
            .iter()
            .filter(|id| !dialog.opened_linked_team_ids.contains(id))
            .cloned()
            .collect();
        let linked_removed: Vec<String> = dialog
            .opened_linked_team_ids
            .iter()
            .filter(|id| !dialog.linked_team_ids.contains(id))
            .cloned()
            .collect();
        let source_changed = dialog.source_project != dialog.opened_source_project;
        let next_source = dialog.source_project.clone();
        let code_changed = Some(dialog.code_source) != dialog.opened_code_source
            && !(dialog.opened_code_source.is_none() && dialog.code_source == CodeSource::None);
        let next_code = dialog.code_source;
        let form = TeamDialog::EditProject(Box::new(dialog));
        if !name_changed
            && !goal_changed
            && linked_added.is_empty()
            && linked_removed.is_empty()
            && !source_changed
            && !code_changed
        {
            return cx.notify();
        }
        let next_name = checked_name;
        let next_goal = goal;
        cx.spawn(async move |this, cx| {
            let mut err = None;
            if name_changed || goal_changed {
                let params = massorca_protocol::methods::teams::TeamProjectUpdateParams {
                    team: team_key.clone(),
                    project: project_key.clone(),
                    name: name_changed.then_some(next_name),
                    goal: goal_changed.then_some(next_goal),
                    brief: None,
                    source_project: None,
                    code_source: None,
                };
                if let Err(refusal) = service.update_team_project(params).await {
                    err = Some(refusal.message().into());
                }
            }
            if err.is_none()
                && source_changed
                && let Err(refusal) = service
                    .set_project_source_project(team_key.clone(), project_key.clone(), next_source)
                    .await
            {
                err = Some(refusal.message().into());
            }
            if err.is_none()
                && code_changed
                && let Err(refusal) = service
                    .set_project_code_source(team_key.clone(), project_key.clone(), next_code)
                    .await
            {
                err = Some(refusal.message().into());
            }
            for target_team in linked_added {
                if err.is_some() {
                    break;
                }
                if let Err(refusal) = service
                    .link_project_team(team_key.clone(), project_key.clone(), target_team)
                    .await
                {
                    err = Some(refusal.message().into());
                }
            }
            for target_team in linked_removed {
                if err.is_some() {
                    break;
                }
                if let Err(refusal) = service
                    .unlink_project_team(team_key.clone(), project_key.clone(), target_team)
                    .await
                {
                    err = Some(refusal.message().into());
                }
            }
            this.update(cx, |shell, cx| {
                shell.finish_team_dialog(form, err, cx);
            })
            .ok();
        })
        .detach();
    }

    fn save_link_team_locally(&mut self, dialog: &LinkTeamDialog) -> Result<(), TeamError> {
        let Some(target) = dialog.selected_team_key.as_deref() else {
            return Err(TeamError::Missing);
        };
        self.model
            .teams_mut()
            .link_project_team(dialog.team, dialog.project, target)
    }

    fn send_link_team(
        &mut self,
        service: ServiceHandle,
        dialog: LinkTeamDialog,
        cx: &mut Context<Self>,
    ) {
        let Some(target_team_key) = dialog.selected_team_key.clone() else {
            return self.finish_team_dialog(
                TeamDialog::LinkTeam(dialog),
                Some(TeamError::Missing.message().into()),
                cx,
            );
        };
        let (Some(team_key), Some(project_key)) = (
            self.team_key(dialog.team, cx),
            self.service_key(dialog.project.0, cx),
        ) else {
            return self.finish_team_dialog(
                TeamDialog::LinkTeam(dialog),
                Some(TeamError::Missing.message().into()),
                cx,
            );
        };
        let _ = self.save_link_team_locally(&dialog);
        cx.notify();
        let form = TeamDialog::LinkTeam(dialog);
        cx.spawn(async move |this, cx| {
            let err = service
                .link_project_team(team_key, project_key, target_team_key)
                .await
                .err()
                .map(|refusal| refusal.message().into());
            this.update(cx, |shell, cx| {
                shell.finish_team_dialog(form, err, cx);
            })
            .ok();
        })
        .detach();
    }

    /// "Edit team" on a team card: the form opens with the team's name, purpose, shape and Workspaces flag.
    pub(super) fn open_team_edit(
        &mut self,
        team: TeamId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(current) = self.model.teams().team(team).cloned() else {
            return;
        };
        if (self.model.teams().is_swarm_offered() || current.swarm.is_some())
            && current.swarm.is_none()
            && let (Some(service), Some(key)) = (self.service.clone(), self.team_key(team, cx))
        {
            service.read_team_swarm(key);
        }
        let max_concurrent_workers = current
            .swarm
            .as_ref()
            .map_or(5, |swarm| swarm.config.max_concurrent_workers);
        let (name, name_events) = watched_field("Name", "Team name", window, cx);
        name.update(cx, |field, cx| field.set_text(&current.name, window, cx));
        let (purpose, purpose_events) =
            watched_field("Purpose", "What the team is for (optional)", window, cx);
        purpose.update(cx, |field, cx| field.set_text(&current.purpose, window, cx));
        let brands = self.current_agent_brands(cx);
        self.team_dialog = Some(TeamDialog::Team(TeamFormDialog {
            name,
            purpose,
            mode: TeamFormMode::Edit {
                team,
                opened: TeamForm::of(&current),
                opened_access: current.access,
                brands,
                max_concurrent_workers,
                opened_max_workers: max_concurrent_workers,
            },
            workspaces: current.workspaces,
            access: current.access,
            advanced_open: false,
            error: None,
            _subscriptions: vec![name_events, purpose_events],
        }));
        cx.notify();
    }

    /// Links a project's Board to a Workspaces project, or to none (4.4).
    /// On a connected service, sends `team.project_update` with `source_project`; on sample data, updates locally.
    #[cfg(test)]
    pub(super) fn set_project_link(
        &mut self,
        team: TeamId,
        project: ProjectId,
        link: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.set_project_source_link(team, project, link.clone(), link, cx);
    }

    /// Links a project's Board to a Workspaces project by `source_id` (and sample `link_name`), or unlinks when `None`.
    #[cfg(test)]
    pub(super) fn set_project_source_link(
        &mut self,
        team: TeamId,
        project: ProjectId,
        source_id: Option<String>,
        link_name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(service) = self.service.clone() {
            let (Some(team_key), Some(project_key)) =
                (self.team_key(team, cx), self.service_key(project.0, cx))
            else {
                return;
            };
            cx.spawn(async move |_this, _cx| {
                let _ = service
                    .set_project_source_project(team_key, project_key, source_id)
                    .await;
            })
            .detach();
            cx.notify();
            return;
        }
        let _ = self
            .model
            .teams_mut()
            .link_project(team, project, link_name);
        cx.notify();
    }

    pub(super) fn open_team_confirm(&mut self, confirm: TeamConfirm, cx: &mut Context<Self>) {
        self.team_confirm = Some(confirm);
        cx.notify();
    }

    pub(super) fn close_team_confirm(&mut self, cx: &mut Context<Self>) {
        self.team_confirm = None;
        cx.notify();
    }

    /// Deletes what the confirm names. The project's page goes back to its team's Board.
    pub(super) fn confirm_team_delete(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = self.team_confirm.take() else {
            return;
        };
        match (confirm, self.service.clone()) {
            (confirm @ TeamConfirm::DeleteProject { .. }, Some(service)) => {
                self.send_delete_project(service, confirm, cx);
            }
            (TeamConfirm::RemoveTeam { team, .. }, Some(service)) => {
                self.send_delete_team(service, team, cx);
            }
            (TeamConfirm::RemoveTeam { team, .. }, None) => {
                if let Err(error) = self.model.teams_mut().remove_team(team) {
                    let notice = error.message().to_owned();
                    self.model
                        .teams_mut()
                        .set_removal_notice(team, Some(notice));
                }
            }
            (TeamConfirm::DeleteProject { team, project, .. }, None) => {
                if self.model.teams_mut().delete_project(team, project).is_ok() {
                    self.model.open_team_page(TeamPage::Board(team));
                }
            }
            (confirm @ TeamConfirm::RemoveBot { .. }, Some(service)) => {
                self.send_remove_bot(service, confirm, cx);
            }
            (
                TeamConfirm::RemoveBot {
                    team, bot, name, ..
                },
                None,
            ) => {
                if let Err(error) = self.model.teams_mut().remove_bot(team, bot) {
                    let confirm = TeamConfirm::RemoveBot {
                        team,
                        bot,
                        name,
                        error: None,
                    };
                    self.finish_team_confirm(confirm, Some(error.message().into()), cx);
                }
            }
            (TeamConfirm::DeleteMemory { team, memory }, _) => {
                let _ = self.model.teams_mut().delete_memory(team, memory);
            }
        }
        cx.notify();
    }
}

/// The team dialog on screen: the New or Edit team form, Add bot or Edit brief.
pub(in crate::shell) fn team_dialog_view(
    dialog: &TeamDialog,
    teams: &TeamsState,
    shell: &WeakEntity<Shell>,
    cx: &App,
) -> Dialog {
    match dialog {
        TeamDialog::Team(form) => team_form_view(form, teams, shell, cx),
        TeamDialog::AddBot(form) => add_bot_view(form, shell, cx),
        TeamDialog::EditBrief(form) => edit_brief_view(form, shell, cx),
        TeamDialog::NewProject(form) => new_project_view(form, shell, cx),
        TeamDialog::EditProject(form) => edit_project_view(form, teams, shell, cx),
        TeamDialog::LinkTeam(form) => link_team_view(form, shell, cx),
        TeamDialog::SystemRole(form) => system_role_dialog_view(form, shell, cx),
    }
}

/// The New team or Edit team form on screen.
fn team_form_view(
    form: &TeamFormDialog,
    teams: &TeamsState,
    shell: &WeakEntity<Shell>,
    cx: &App,
) -> Dialog {
    let theme = *cx.theme();
    let workspaces = {
        let shell = shell.clone();
        Switch::new("team-form-workspaces", form.workspaces)
            .label("Turn on Workspaces in this team")
            .on_change(move |on, _, cx| {
                let _ = shell.update(cx, |shell, cx| shell.set_team_workspaces(on, cx));
            })
    };
    // Plain text wraps; the Switch's own helper line does not wrap inside a dialog.
    let helper = div()
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.text.secondary)
        .child("A Development team can use Workspaces depth. You can change this later.");
    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .child(form.name.clone())
        .child(form.purpose.clone());
    body = match &form.mode {
        TeamFormMode::New {
            lead, host_select, ..
        } => body
            .child(labeled_field("Lead bot", lead.clone(), &theme))
            .child(labeled_field("Host", host_select.clone(), &theme)),
        TeamFormMode::Edit {
            team,
            brands,
            max_concurrent_workers,
            ..
        } => {
            let swarm_visible =
                teams.is_swarm_offered() || teams.team(*team).is_some_and(|t| t.swarm.is_some());
            body = body
                .children(system_roles_section(*team, teams, brands, shell, cx))
                .child(bots_section(*team, teams, brands, shell, cx));
            if swarm_visible {
                body = body.child(swarm_concurrency_control(
                    *max_concurrent_workers,
                    shell,
                    &theme,
                ));
            }
            body
        }
    };
    body = body.child(
        div()
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .child(workspaces)
            .child(helper),
    );
    let p = theme.palette;
    let adv_shell = shell.clone();
    let adv_chevron = if form.advanced_open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    };
    let advanced_toggle = div()
        .id("team-form-advanced-toggle")
        .debug_selector(|| "team-form-advanced-toggle".to_owned())
        .role(Role::Button)
        .flex()
        .items_center()
        .gap(px(SPACE_1))
        .py(px(SPACE_1))
        .rounded(px(RADIUS_MD))
        .cursor_pointer()
        .hover(move |style| style.bg(p.fill.hover_canvas))
        .on_click(move |_, _, cx| {
            let _ = adv_shell.update(cx, |shell, cx| shell.toggle_team_form_advanced(cx));
        })
        .child(
            Icon::new(adv_chevron)
                .size(IconSize::Small)
                .color(p.text.secondary),
        )
        .child(
            div()
                .text_style(TYPE_LABEL)
                .text_color(p.text.primary)
                .child("Advanced options"),
        );
    let mut advanced_section = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .child(advanced_toggle);
    if form.advanced_open {
        let access_field: gpui::AnyElement = if form.access == TeamAccess::Unknown {
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child(access_line(TeamAccess::Unknown))
                .into_any_element()
        } else {
            let access_shell = shell.clone();
            let selected = usize::from(form.access == TeamAccess::Default);
            let control = SegmentedControl::new(
                "team-form-access",
                "Permission level",
                vec![
                    Segment::text("Full access / Bypass"),
                    Segment::text("Ask before running"),
                ],
            )
            .selected(selected)
            .on_change(move |index, _, cx| {
                let _ = access_shell.update(cx, |shell, cx| {
                    shell.set_team_access_choice(index, cx);
                });
            });
            div()
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .child(labeled_field("Permission level", control, &theme))
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child(access_line(form.access)),
                )
                .into_any_element()
        };
        advanced_section = advanced_section.child(
            div()
                .debug_selector(|| "team-form-advanced-body".to_owned())
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .pl(px(SPACE_3))
                .child(access_field),
        );
    }
    body = body.child(advanced_section);
    let can_submit = !form.name.read(cx).text().trim().is_empty();
    let (on_action, on_dismiss) = (shell.clone(), shell.clone());
    let (id, title, action) = match &form.mode {
        TeamFormMode::New { .. } => ("new-team", "New team", "Create team"),
        TeamFormMode::Edit { .. } => ("edit-team", "Edit team", "Save"),
    };
    let mut dialog = Dialog::new(id, title)
        .open(true)
        .child(body)
        .field(form.name.read(cx).focus_handle(cx))
        .action(action)
        .action_disabled(!can_submit)
        .on_action(move |_, cx| {
            let _ = on_action.update(cx, |shell, cx| shell.submit_team_dialog(cx));
        })
        .on_dismiss(move |_, cx| {
            let _ = on_dismiss.update(cx, |shell, cx| shell.close_team_dialog(cx));
        });
    if let Some(error) = form.error.clone() {
        dialog = dialog.error(error);
    }
    dialog
}

fn swarm_concurrency_control(
    cap: u32,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> impl IntoElement {
    let dec = shell.clone();
    let inc = shell.clone();
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .debug_selector(|| "team-swarm-concurrency".to_owned())
        .child(
            div()
                .text_style(TYPE_LABEL)
                .text_color(theme.palette.text.secondary)
                .child("Swarm concurrency"),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .child(
                    Button::new("team-swarm-cap-dec", "-")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Compact)
                        .disabled(cap <= 1)
                        .on_click(move |_, cx| {
                            let _ = dec.update(cx, |shell, cx| {
                                shell.set_edit_team_max_workers(-1, cx);
                            });
                        }),
                )
                .child(
                    div()
                        .text_style(TYPE_BODY_STRONG)
                        .text_color(theme.palette.text.primary)
                        .debug_selector(|| "team-swarm-cap-value".to_owned())
                        .child(format!("{cap} max concurrent workers")),
                )
                .child(
                    Button::new("team-swarm-cap-inc", "+")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Compact)
                        .disabled(cap >= 64)
                        .on_click(move |_, cx| {
                            let _ = inc.update(cx, |shell, cx| {
                                shell.set_edit_team_max_workers(1, cx);
                            });
                        }),
                )
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(theme.palette.text.tertiary)
                        .child("(default 5)"),
                ),
        )
}

pub(super) fn labeled_field(
    label: &'static str,
    control: impl IntoElement,
    theme: &Theme,
) -> impl IntoElement {
    let selector = format!(
        "{}-field-label",
        label.to_ascii_lowercase().replace(' ', "-")
    );
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(
            div()
                .debug_selector(move || selector.clone())
                .text_style(TYPE_LABEL)
                .text_color(theme.palette.text.secondary)
                .child(label),
        )
        .child(control)
}

fn add_bot_view(form: &AddBotDialog, shell: &WeakEntity<Shell>, cx: &App) -> Dialog {
    let theme = *cx.theme();
    let pick_shell = shell.clone();
    let character = character_picker(
        "add-bot",
        form.character,
        move |next, cx| {
            let _ = pick_shell.update(cx, |shell, cx| shell.set_bot_character(next, cx));
        },
        cx,
    );
    let body = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .child(character)
        .child(form.name.clone())
        .child(form.role.clone())
        .child(labeled_field(
            "Agent and model",
            form.picker.clone(),
            &theme,
        ))
        .child(labeled_field("Host", form.host_select.clone(), &theme))
        .children(
            form.unavailable
                .iter()
                .map(|kind| unavailable_link(kind, shell)),
        )
        .child(skills_view(&form.skills, shell, cx));
    let can_submit = !form.name.read(cx).text().trim().is_empty();
    let (on_action, on_dismiss) = (shell.clone(), shell.clone());
    let (id, title) = if form.edit.is_some() {
        ("edit-bot", "Edit bot")
    } else {
        ("add-bot", "Add bot")
    };
    let mut dialog = Dialog::new(id, title)
        .open(true)
        .width(DialogWidth::Large)
        .child(body)
        .field(form.name.read(cx).focus_handle(cx))
        .action(if form.edit.is_some() {
            "Save"
        } else {
            "Add bot"
        })
        .action_disabled(!can_submit)
        .on_action(move |_, cx| {
            let _ = on_action.update(cx, |shell, cx| shell.submit_team_dialog(cx));
        })
        .on_dismiss(move |_, cx| {
            let _ = on_dismiss.update(cx, |shell, cx| shell.close_team_dialog(cx));
        });
    if let Some(error) = form.error.clone() {
        dialog = dialog.error(error);
    }
    dialog
}

/// The link to an unavailable kind's Marketplace page. Following it closes the form.
fn unavailable_link(kind: &UnavailableKind, shell: &WeakEntity<Shell>) -> impl IntoElement {
    let (shell, item) = (shell.clone(), kind.item);
    Button::new(
        format!("add-bot-marketplace-{}", kind.id),
        format!("Open {} in Marketplace", kind.name),
    )
    .variant(ButtonVariant::Ghost)
    .on_click(move |_, cx| {
        let _ = shell.update(cx, |shell, cx| {
            shell.close_all_team_dialogs(cx);
            shell.open_marketplace(MarketplacePage::Item(item), cx);
        });
    })
}

fn edit_brief_view(form: &EditBriefDialog, shell: &WeakEntity<Shell>, cx: &App) -> Dialog {
    let (on_action, on_dismiss) = (shell.clone(), shell.clone());
    let mut dialog = Dialog::new("edit-brief", "Edit brief")
        .open(true)
        .child(form.field.clone())
        .field(form.field.read(cx).focus_handle(cx))
        .action("Save brief")
        .on_action(move |_, cx| {
            let _ = on_action.update(cx, |shell, cx| shell.submit_team_dialog(cx));
        })
        .on_dismiss(move |_, cx| {
            let _ = on_dismiss.update(cx, |shell, cx| shell.close_team_dialog(cx));
        });
    if let Some(error) = form.error.clone() {
        dialog = dialog.error(error);
    }
    dialog
}

fn workspace_link_picker_items(options: &[WorkspaceLinkChoice]) -> Vec<PickerItem> {
    if options.is_empty() {
        return Vec::new();
    }
    let mut items = Vec::with_capacity(options.len() + 1);
    items.push(PickerItem::new("", "None (do not link)"));
    items.extend(
        options.iter().map(|opt| {
            PickerItem::new(opt.id.clone(), opt.name.clone()).detail(opt.detail.clone())
        }),
    );
    items
}

fn connected_to_code_summary(
    workspaces: bool,
    link_name: Option<&str>,
    code_source: CodeSource,
) -> String {
    if !workspaces {
        return "Off (Workspaces is disabled for this team)".to_owned();
    }
    match (link_name, code_source) {
        (Some(name), CodeSource::ExistingRepository) => {
            format!("Connected to {name} (existing repository)")
        }
        (Some(name), _) => format!("Connected to {name}"),
        (None, CodeSource::ExistingRepository) => {
            "Existing repository (no Workspaces project linked)".to_owned()
        }
        (None, CodeSource::NewFolderWithGit) => "New folder with Git".to_owned(),
        (None, CodeSource::None | CodeSource::Unknown) => "Not connected to code".to_owned(),
    }
}

fn resolve_team_display(
    teams: &TeamsState,
    wire_id: &str,
    fallback_id: Option<TeamId>,
) -> (String, TeamCharacter) {
    if let Some(team) = teams
        .team_by_wire_key(wire_id)
        .or_else(|| fallback_id.and_then(|id| teams.team(id)))
    {
        (team.name.clone(), team_character(team))
    } else {
        (wire_id.to_owned(), TeamCharacter::Triangle)
    }
}

fn edit_project_view(
    form: &EditProjectDialog,
    teams: &TeamsState,
    shell: &WeakEntity<Shell>,
    cx: &App,
) -> Dialog {
    let theme = *cx.theme();
    let p = theme.palette;
    let (owner_name, owner_char) =
        resolve_team_display(teams, &form.owner_team_id, Some(form.team));

    let owner_chip = div()
        .debug_selector(|| "edit-project-owner-team-chip".to_owned())
        .flex()
        .items_center()
        .gap(px(SPACE_1))
        .h(px(24.0))
        .px(px(SPACE_2))
        .rounded(px(RADIUS_FULL))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.sunken)
        .child(
            TeamCharacterMark::new(team_shape(owner_char), owner_name.clone())
                .id("edit-project-owner-char")
                .size(16.0),
        )
        .child(
            div()
                .text_style(TYPE_LABEL)
                .text_color(p.text.primary)
                .child(format!("{owner_name}, owner")),
        )
        .child(
            Icon::new(IconName::Lock)
                .size(IconSize::XSmall)
                .color(p.text.tertiary),
        );

    let linked_chips = form.linked_team_ids.iter().enumerate().map(|(index, key)| {
        let (linked_name, linked_char) = resolve_team_display(teams, key, None);
        let remove_shell = shell.clone();
        let remove_key = key.clone();
        let selector = format!("edit-project-linked-team-chip-{index}");
        div()
            .debug_selector(move || selector.clone())
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .h(px(24.0))
            .pl(px(SPACE_2))
            .pr(px(SPACE_HALF))
            .rounded(px(RADIUS_FULL))
            .border_1()
            .border_color(p.border.subtle)
            .bg(p.surface.sunken)
            .child(
                TeamCharacterMark::new(team_shape(linked_char), linked_name.clone())
                    .id(format!("edit-project-linked-char-{index}"))
                    .size(16.0),
            )
            .child(
                div()
                    .text_style(TYPE_LABEL)
                    .text_color(p.text.primary)
                    .child(linked_name.clone()),
            )
            .child(
                IconButton::new(
                    format!("edit-project-linked-team-remove-{index}"),
                    IconName::X,
                    format!("Unlink {linked_name}"),
                )
                .size(ButtonSize::Compact)
                .on_click(move |_, cx| {
                    let _ = remove_shell.update(cx, |shell, cx| {
                        shell.remove_edit_project_linked_team(&remove_key, cx)
                    });
                }),
            )
    });

    let teams_section = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(
            div()
                .text_style(TYPE_LABEL)
                .text_color(p.text.secondary)
                .child("Teams"),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(SPACE_1 + SPACE_HALF))
                .debug_selector(|| "edit-project-teams-chips".to_owned())
                .child(owner_chip)
                .children(linked_chips)
                .child(form.link_team_picker.clone()),
        );

    let code_summary_text =
        connected_to_code_summary(form.workspaces, form.link_name.as_deref(), form.code_source);
    let code_summary = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(
            div()
                .text_style(TYPE_LABEL)
                .text_color(p.text.secondary)
                .child("Connected to code"),
        )
        .child(
            div()
                .debug_selector(|| "edit-project-code-summary".to_owned())
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.primary)
                .child(code_summary_text),
        );

    let adv_toggle_shell = shell.clone();
    let adv_chevron = if form.advanced_open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    };
    let advanced_toggle = div()
        .id("edit-project-advanced-toggle")
        .debug_selector(|| "edit-project-advanced-toggle".to_owned())
        .role(Role::Button)
        .flex()
        .items_center()
        .gap(px(SPACE_1))
        .py(px(SPACE_1))
        .rounded(px(RADIUS_MD))
        .cursor_pointer()
        .hover(move |style| style.bg(p.fill.hover_canvas))
        .on_click(move |_, _, cx| {
            let _ = adv_toggle_shell.update(cx, |shell, cx| shell.toggle_edit_project_advanced(cx));
        })
        .child(
            Icon::new(adv_chevron)
                .size(IconSize::Small)
                .color(p.text.secondary),
        )
        .child(
            div()
                .text_style(TYPE_LABEL)
                .text_color(p.text.primary)
                .child("Advanced options"),
        );

    let mut advanced_section = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .child(advanced_toggle);

    if form.advanced_open {
        let code_shell = shell.clone();
        let code_segments = CODE_CHOICES
            .iter()
            .enumerate()
            .map(|(index, choice)| {
                let seg = Segment::text(choice.label());
                if form.workspaces || index == 0 {
                    seg
                } else {
                    seg.disabled(true).tooltip(WORKSPACES_OFF)
                }
            })
            .collect();
        let code_control =
            SegmentedControl::new("edit-project-code-source", "Code source", code_segments)
                .selected(code_index(Some(form.code_source)))
                .on_change(move |index, _, cx| {
                    let _ = code_shell.update(cx, |shell, cx| {
                        shell.set_edit_project_code_source(index, cx);
                    });
                });

        let workspace_field: gpui::AnyElement = if !form.workspaces {
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child(WORKSPACES_OFF)
                .into_any_element()
        } else if !form.link_saved {
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child(LINK_NOT_SAVED)
                .into_any_element()
        } else if !matches!(form.reach, HostReach::Connected) {
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child("This host can't link projects. Connect it, or leave the link off.")
                .into_any_element()
        } else if form.workspace_options.is_empty() {
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child("No Workspaces projects on this host yet")
                .into_any_element()
        } else {
            labeled_field(
                "Link to a Workspaces project",
                form.workspace_picker.clone(),
                &theme,
            )
            .into_any_element()
        };

        advanced_section = advanced_section.child(
            div()
                .debug_selector(|| "edit-project-advanced-body".to_owned())
                .flex()
                .flex_col()
                .gap(px(SPACE_3))
                .pl(px(SPACE_3))
                .child(workspace_field)
                .children(form.link_name.as_deref().map(|linked| {
                    div()
                        .debug_selector(|| "project-linked-workspaces".to_owned())
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child(format!("Linked Workspaces project: {linked}"))
                }))
                .child(labeled_field("Code source", code_control, &theme))
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child(if form.workspaces {
                            "Records where the code is. Nothing is cloned or created."
                        } else {
                            WORKSPACES_OFF
                        }),
                ),
        );
    }

    let body = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .child(form.name.clone())
        .child(form.goal.clone())
        .child(teams_section)
        .child(code_summary)
        .child(advanced_section);

    let can_submit = !form.name.read(cx).text().trim().is_empty();
    let (on_action, on_dismiss) = (shell.clone(), shell.clone());
    flow_dialog(
        "edit-project",
        DialogCopy {
            kind: DialogKind::Confirm,
            title: "Edit project".to_owned(),
            body: "Update project details, linked teams, and code settings.".to_owned(),
            loss: Vec::new(),
            action: "Save",
        },
        false,
        form.error.as_deref(),
        cx,
        (
            move |_, cx| {
                let _ = on_action.update(cx, |shell, cx| shell.submit_team_dialog(cx));
            },
            move |_, cx| {
                let _ = on_dismiss.update(cx, |shell, cx| shell.close_team_dialog(cx));
            },
        ),
        Some(body.into_any_element()),
    )
    .width(DialogWidth::Large)
    .field(form.name.read(cx).focus_handle(cx))
    .action_disabled(!can_submit)
}

fn link_team_view(form: &LinkTeamDialog, shell: &WeakEntity<Shell>, cx: &App) -> Dialog {
    let theme = *cx.theme();
    let body = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .child(labeled_field("Team", form.picker.clone(), &theme))
        .when(!form.has_candidates, |col| {
            col.child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(theme.palette.text.tertiary)
                    .child("Every other team on this host is already linked to this project."),
            )
        });
    let can_submit = form.selected_team_key.is_some();
    let (on_action, on_dismiss) = (shell.clone(), shell.clone());
    flow_dialog(
        "link-project-team",
        DialogCopy {
            kind: DialogKind::Confirm,
            title: format!("Link team to {}", form.project_name),
            body: "Show this project in another host team's Projects list.".to_owned(),
            loss: Vec::new(),
            action: "Link team",
        },
        false,
        form.error.as_deref(),
        cx,
        (
            move |_, cx| {
                let _ = on_action.update(cx, |shell, cx| shell.submit_team_dialog(cx));
            },
            move |_, cx| {
                let _ = on_dismiss.update(cx, |shell, cx| shell.close_team_dialog(cx));
            },
        ),
        Some(body.into_any_element()),
    )
    .action_disabled(!can_submit)
}

/// What a confirm says the item takes with it, under its title (X-DLG-01).
fn team_confirm_body(confirm: &TeamConfirm) -> &'static str {
    match confirm {
        TeamConfirm::RemoveTeam { .. } => {
            "Its bots, projects and tasks are removed. This cannot be undone."
        }
        TeamConfirm::DeleteProject { .. } => {
            "Its routines stop and its tasks are removed from the Board. This cannot be undone."
        }
        TeamConfirm::RemoveBot { .. } => "The bot leaves the team. This cannot be undone.",
        TeamConfirm::DeleteMemory { .. } => "The team's bots stop using this note.",
    }
}

/// The confirm on screen: a team or a project goes with what it holds; a memory entry is forgotten.
pub(in crate::shell) fn team_confirm_view(
    confirm: &TeamConfirm,
    shell: &WeakEntity<Shell>,
    cx: &App,
) -> Dialog {
    let theme = *cx.theme();
    let (on_action, on_dismiss) = (shell.clone(), shell.clone());
    let error = match confirm {
        TeamConfirm::DeleteProject { error, .. } | TeamConfirm::RemoveBot { error, .. } => {
            error.clone()
        }
        TeamConfirm::RemoveTeam { .. } | TeamConfirm::DeleteMemory { .. } => None,
    };
    let (dialog, action) = match confirm {
        TeamConfirm::RemoveTeam { name, .. } => (
            Dialog::new("delete-team", format!("Delete team {name}?"))
                .variant(DialogVariant::Destructive),
            "Delete team",
        ),
        TeamConfirm::DeleteProject { name, .. } => (
            Dialog::new("delete-project", format!("Delete project {name}?"))
                .variant(DialogVariant::Destructive),
            "Delete project",
        ),
        TeamConfirm::RemoveBot { name, .. } => (
            Dialog::new("remove-bot", format!("Remove bot {name}?"))
                .variant(DialogVariant::Destructive),
            "Remove bot",
        ),
        TeamConfirm::DeleteMemory { .. } => (
            Dialog::new("delete-memory", "Delete this memory?"),
            "Delete memory",
        ),
    };
    let body = team_confirm_body(confirm);
    let dialog = dialog
        .open(true)
        .child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(theme.palette.text.secondary)
                .child(body),
        )
        .action(action)
        .on_action(move |_, cx| {
            let _ = on_action.update(cx, |shell, cx| shell.confirm_team_delete(cx));
        })
        .on_dismiss(move |_, cx| {
            let _ = on_dismiss.update(cx, |shell, cx| shell.close_team_confirm(cx));
        });
    match error {
        Some(message) => dialog.error(SharedString::from(message)),
        None => dialog,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::SampleDataSource;
    use crate::model::marketplace::MarketplaceItemId;
    use crate::model::navigation::{MarketplacePage, Mode, Page};
    use crate::model::teams::{ProjectId, SampleTeamsSource, TeamId, TeamPage};
    use crate::service::fixtures::{agent_kind, team};
    use crate::service::{
        Command, ProjectRecord, Refusal, SkillsListing, SkillsRead, StoreUpdate, TeamCommand,
        TeamRecord, TeamsRead,
    };
    use crate::shell::service_tests::{Rig, click, draw, rig};
    use massorca_protocol::methods::skills::SkillDiscovery;

    /// The next call the UI sent, past the skills read a bot form asks for when none is held.
    fn next_call(rig: &mut Rig) -> Option<Command> {
        loop {
            match rig.script.next() {
                Some(Command::Skills { .. }) => {}
                other => return other,
            }
        }
    }
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use massorca_protocol::methods::agents::{
        AgentKind, KindEffort, KindEffortLevel, KindModel, KindModelChoice, PackageState,
    };
    use massorca_protocol::methods::teams::{Board, TeamCharacter, TeamProject};
    use massorca_ui::{Appearance, Theme};

    fn shell(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        cx.update(|cx| {
            Theme::set(Appearance::Dark, cx);
            crate::shell::bind_keys(cx);
        });
        cx.add_window_view(|window, cx| {
            Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
        })
    }

    fn team_count(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> usize {
        shell.read_with(cx, |shell, _| shell.model().teams().teams().len())
    }

    #[gpui::test]
    fn an_empty_name_keeps_the_new_team_form_open_and_says_why(cx: &mut TestAppContext) {
        let (shell, cx) = shell(cx);
        shell.update_in(cx, |shell, window, cx| shell.open_new_team(window, cx));
        shell.update(cx, |shell, cx| shell.submit_team_dialog(cx));
        shell.read_with(cx, |shell, _| match &shell.team_dialog {
            Some(TeamDialog::Team(form)) => {
                assert_eq!(form.error.as_deref(), Some("Name is required."));
            }
            other => panic!("the New team form should stay open, found {other:?}"),
        });
        assert_eq!(team_count(&shell, cx), 1, "nothing is created");
    }

    #[gpui::test]
    fn add_bot_opens_its_form_for_the_team_and_a_refusal_keeps_it(cx: &mut TestAppContext) {
        let (shell, cx) = shell(cx);
        shell.update_in(cx, |shell, window, cx| {
            shell.open_add_bot(TeamId(1), window, cx);
        });
        shell.read_with(cx, |shell, _| match &shell.team_dialog {
            Some(TeamDialog::AddBot(form)) => assert_eq!(form.team, TeamId(1)),
            other => panic!("the Add bot form should open, found {other:?}"),
        });
        shell.update(cx, |shell, cx| shell.submit_team_dialog(cx));
        shell.read_with(cx, |shell, _| {
            assert!(matches!(shell.team_dialog, Some(TeamDialog::AddBot(_))));
            assert_eq!(shell.model().teams().team(TeamId(1)).unwrap().bots.len(), 3);
        });
    }

    #[gpui::test]
    fn add_bot_offers_the_agents_and_the_teams_host(cx: &mut TestAppContext) {
        let (shell, cx) = shell(cx);
        shell.update_in(cx, |shell, window, cx| {
            shell.open_add_bot(TeamId(1), window, cx);
        });
        shell.read_with(cx, |shell, cx| match &shell.team_dialog {
            Some(TeamDialog::AddBot(form)) => {
                let picker = form.picker.read(cx).state();
                let host = form
                    .host_select
                    .read(cx)
                    .selected_label()
                    .map(ToString::to_string);
                assert_eq!(
                    picker.chip_labels(),
                    ("Claude".into(), Some("Picked from the job".into())),
                    "a new bot opens unset on the first kind"
                );
                assert_eq!(picker.current_agent(), Some(0));
                assert_eq!(host.as_deref(), Some("VPS"));
            }
            other => panic!("the Add bot form should open, found {other:?}"),
        });
    }

    #[gpui::test]
    fn new_team_offers_the_hosts_with_this_pc_chosen(cx: &mut TestAppContext) {
        let (shell, cx) = shell(cx);
        shell.update_in(cx, |shell, window, cx| shell.open_new_team(window, cx));
        shell.read_with(cx, |shell, cx| match &shell.team_dialog {
            Some(TeamDialog::Team(TeamFormDialog {
                mode:
                    TeamFormMode::New {
                        host, host_select, ..
                    },
                ..
            })) => {
                let selected = host_select
                    .read(cx)
                    .selected_label()
                    .map(ToString::to_string);
                assert_eq!(selected.as_deref(), Some("This PC"));
                assert_eq!(*host, 0);
            }
            other => panic!("the New team form should open, found {other:?}"),
        });
    }

    #[gpui::test]
    fn the_bot_teams_home_draws_its_team_cards_and_closes_a_form(cx: &mut TestAppContext) {
        let (shell, cx) = shell(cx);
        shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            cx.notify();
        });
        assert_eq!(
            shell.read_with(cx, |shell, _| shell.model().navigation().mode),
            Mode::BotTeams
        );
        cx.update(|window, cx| window.draw(cx).clear(cx));
        shell.update_in(cx, |shell, window, cx| shell.open_new_team(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        shell.update(cx, |shell, cx| shell.close_team_dialog(cx));
        shell.read_with(cx, |shell, _| assert!(shell.team_dialog.is_none()));
    }

    #[gpui::test]
    fn a_kind_the_host_does_not_detect_is_listed_unavailable_and_its_link_opens_its_page(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        let mut codex = agent_kind("codex", "Codex", PackageState::Enabled);
        codex.detected = false;
        rig.updates
            .send(StoreUpdate::AgentKindsResync(vec![
                agent_kind("claude", "Claude", PackageState::Enabled),
                codex,
            ]))
            .expect("the store listens");
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![team("t1", "Desarrollo")]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_add_bot(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);
        rig.shell
            .read_with(cx, |shell, cx| match &shell.team_dialog {
                Some(TeamDialog::AddBot(form)) => {
                    let picker = form.picker.read(cx).state();
                    let offered: Vec<_> = picker.agents().iter().map(|agent| agent.kind).collect();
                    assert_eq!(
                        offered,
                        vec![massorca_ui::components::agent_icon::AgentKind::Claude],
                        "the kind the host cannot run is not offered"
                    );
                    assert_eq!(picker.current_agent(), Some(0));
                }
                other => panic!("the Add bot form should open, found {other:?}"),
            });
        click(cx, "button:add-bot-marketplace-codex");
        rig.shell.read_with(cx, |shell, _| {
            assert!(shell.team_dialog.is_none(), "the form closes for the page");
            assert_eq!(
                shell.model().navigation().page,
                Page::Marketplace(MarketplacePage::Item(MarketplaceItemId(2)))
            );
        });
    }

    #[gpui::test]
    fn a_turned_off_kind_is_listed_turned_off_and_its_link_opens_its_page(cx: &mut TestAppContext) {
        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.updates
            .send(StoreUpdate::AgentKindsResync(vec![
                agent_kind("claude", "Claude", PackageState::Enabled),
                agent_kind("codex", "Codex", PackageState::Disabled),
            ]))
            .expect("the store listens");
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![team("t1", "Desarrollo")]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_add_bot(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);
        rig.shell
            .read_with(cx, |shell, cx| match &shell.team_dialog {
                Some(TeamDialog::AddBot(form)) => {
                    let picker = form.picker.read(cx).state();
                    let offered: Vec<_> = picker.agents().iter().map(|agent| agent.kind).collect();
                    assert_eq!(
                        offered,
                        vec![massorca_ui::components::agent_icon::AgentKind::Claude],
                        "the turned-off kind is not offered"
                    );
                    assert_eq!(picker.current_agent(), Some(0));
                }
                other => panic!("the Add bot form should open, found {other:?}"),
            });
        click(cx, "button:add-bot-marketplace-codex");
        rig.shell.read_with(cx, |shell, _| {
            assert!(shell.team_dialog.is_none(), "the form closes for the page");
            assert_eq!(
                shell.model().navigation().page,
                Page::Marketplace(MarketplacePage::Item(MarketplaceItemId(2)))
            );
        });
    }

    /// Team t1 with one project, p1, named Checkout and briefed "Old".
    fn team_with_checkout() -> TeamRecord {
        let mut record = team("t1", "Desarrollo");
        record.projects.push(ProjectRecord {
            project: checkout(),
            board: Board {
                project_id: Some("p1".into()),
                ..crate::service::fixtures::base_board()
            },
        });
        record
    }

    fn checkout() -> TeamProject {
        TeamProject {
            ..crate::service::fixtures::base_team_project()
        }
    }

    #[gpui::test]
    fn a_brief_on_a_connected_service_is_sent_and_its_form_closes_once_accepted(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![team_with_checkout()]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_edit_brief(TeamId(1), ProjectId(2), window, cx);
        });
        cx.run_until_parked();
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::SaveBrief {
            team,
            project,
            brief,
            reply,
        })) = next_call(&mut rig)
        else {
            panic!("the brief goes to the service");
        };
        assert_eq!(
            (team.as_str(), project.as_str(), brief.as_str()),
            ("t1", "p1", "Old")
        );
        let _ = reply.send(Ok(checkout()));
        cx.run_until_parked();
        rig.shell.read_with(cx, |shell, _| {
            assert!(shell.team_dialog.is_none(), "the form closes once accepted")
        });
    }

    #[gpui::test]
    fn a_brief_the_service_refuses_keeps_its_form_open_with_the_reason(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![team_with_checkout()]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_edit_brief(TeamId(1), ProjectId(2), window, cx);
        });
        cx.run_until_parked();
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::SaveBrief { reply, .. })) = next_call(&mut rig) else {
            panic!("the brief goes to the service");
        };
        let _ = reply.send(Err(Refusal::Failed {
            code: "team.project_not_found".into(),
            message: "That item is gone. Nothing was changed.".into(),
        }));
        cx.run_until_parked();
        rig.shell
            .read_with(cx, |shell, _| match &shell.team_dialog {
                Some(TeamDialog::EditBrief(form)) => assert_eq!(
                    form.error.as_deref(),
                    Some("That item is gone. Nothing was changed.")
                ),
                other => {
                    panic!("the Edit brief form should stay open with the reason, found {other:?}")
                }
            });
    }

    #[gpui::test]
    fn deleting_a_project_on_a_connected_service_opens_its_team_board_once_accepted(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![team_with_checkout()]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        rig.shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell
                .model
                .open_team_page(TeamPage::Project(TeamId(1), ProjectId(2)));
            cx.notify();
        });
        cx.run_until_parked();
        rig.shell.update(cx, |shell, cx| {
            shell.open_team_confirm(
                TeamConfirm::DeleteProject {
                    team: TeamId(1),
                    project: ProjectId(2),
                    name: "Checkout".into(),
                    error: None,
                },
                cx,
            );
        });
        rig.shell
            .update(cx, |shell, cx| shell.confirm_team_delete(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::DeleteProject {
            team,
            project,
            reply,
        })) = next_call(&mut rig)
        else {
            panic!("the delete goes to the service");
        };
        assert_eq!((team.as_str(), project.as_str()), ("t1", "p1"));
        let _ = reply.send(Ok(checkout()));
        cx.run_until_parked();
        rig.shell.read_with(cx, |shell, _| {
            assert_eq!(
                shell.model().navigation().page,
                Page::Team(TeamPage::Board(TeamId(1)))
            )
        });
    }

    #[gpui::test]
    fn a_team_saved_from_the_edit_form_sends_only_the_field_that_changed(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![team("t1", "Desarrollo")]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_team_edit(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        let name = rig
            .shell
            .read_with(cx, |shell, _| match &shell.team_dialog {
                Some(TeamDialog::Team(form)) => form.name.clone(),
                other => panic!("the Edit team form should open, found {other:?}"),
            });
        name.update_in(cx, |field, window, cx| {
            field.set_text("Platform", window, cx)
        });
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::UpdateTeam { params, .. })) = next_call(&mut rig)
        else {
            panic!("the edit goes to the service");
        };
        assert_eq!(params.team, "t1");
        assert_eq!(params.name.as_deref(), Some("Platform"));
        assert_eq!((params.purpose, params.workspaces), (None, None));
    }

    #[gpui::test]
    fn a_team_removal_the_service_refuses_is_kept_on_its_card(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![team("t1", "Desarrollo")]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        rig.shell.update(cx, |shell, cx| {
            let confirm = TeamConfirm::RemoveTeam {
                team: TeamId(1),
                name: "Desarrollo".into(),
            };
            shell.open_team_confirm(confirm, cx);
        });
        rig.shell
            .update(cx, |shell, cx| shell.confirm_team_delete(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::RemoveTeam { reply, .. })) = next_call(&mut rig) else {
            panic!("the removal goes to the service");
        };
        let _ = reply.send(Err(Refusal::Failed {
            code: "team.task_running".into(),
            message: "A task is running.".into(),
        }));
        cx.run_until_parked();
        rig.shell.read_with(cx, |shell, _| {
            let notice = shell.model().teams().removal_notice(TeamId(1));
            assert_eq!(notice, Some("A task is running."));
        });
    }

    /// Team t1 with one bot, Nora, who reviews and runs as Claude.
    fn team_with_nora() -> TeamRecord {
        use massorca_protocol::methods::teams::Bot as WireBot;
        let mut record = team("t1", "Desarrollo");
        record.bots.push(WireBot {
            id: "b1".into(),
            team_id: "t1".into(),
            name: "Nora".into(),
            job: "Reviews".into(),
            kind: "claude".into(),
            model: None,
            effort: None,
            lead: true,
            created_at_ms: 1,
            skills: Vec::new(),
            character: TeamCharacter::Triangle,
        });
        record
    }

    /// The desktop id of the first bot of team 1, once the team is read.
    fn first_bot(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> BotId {
        shell
            .read_with(cx, |shell, _| {
                shell
                    .model()
                    .teams()
                    .team(TeamId(1))
                    .and_then(|team| team.bots.first())
                    .map(|bot| bot.id)
            })
            .expect("the team has its bot")
    }

    #[gpui::test]
    fn a_bot_saved_from_the_edit_form_sends_only_the_field_that_changed(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![team_with_nora()]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_team_edit(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);
        let bot = first_bot(&rig.shell, cx);
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_edit_bot(TeamId(1), bot, window, cx);
        });
        cx.run_until_parked();
        let name = rig
            .shell
            .read_with(cx, |shell, _| match &shell.team_dialog {
                Some(TeamDialog::AddBot(form)) if form.edit.is_some() => form.name.clone(),
                other => panic!("the Edit bot form should open, found {other:?}"),
            });
        draw(cx);
        name.update_in(cx, |field, window, cx| field.set_text("Lucia", window, cx));
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::UpdateBot { params, .. })) = next_call(&mut rig) else {
            panic!("the edit goes to the service");
        };
        assert_eq!((params.team.as_str(), params.bot.as_str()), ("t1", "b1"));
        assert_eq!(
            (params.name.as_deref(), params.job, params.kind),
            (Some("Lucia"), None, None)
        );
    }

    #[gpui::test]
    fn removing_a_bot_sends_it_without_unassign_and_keeps_the_refusal_on_its_confirm(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![team_with_nora()]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        let bot = first_bot(&rig.shell, cx);
        rig.shell.update(cx, |shell, cx| {
            let confirm = TeamConfirm::RemoveBot {
                team: TeamId(1),
                bot,
                name: "Nora".into(),
                error: None,
            };
            shell.open_team_confirm(confirm, cx);
        });
        rig.shell
            .update(cx, |shell, cx| shell.confirm_team_delete(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::RemoveBot { params, reply })) = next_call(&mut rig)
        else {
            panic!("the removal goes to the service");
        };
        assert_eq!(
            (params.team.as_str(), params.bot.as_str(), params.unassign),
            ("t1", "b1", false)
        );
        let _ = reply.send(Err(Refusal::Failed {
            code: "bot.has_tasks".into(),
            message: "bot Nora owns 1 open task(s); unassign them to remove it".into(),
        }));
        cx.run_until_parked();
        rig.shell
            .read_with(cx, |shell, _| match &shell.team_confirm {
                Some(TeamConfirm::RemoveBot { error, .. }) => assert_eq!(
                    error.as_deref(),
                    Some("bot Nora owns 1 open task(s); unassign them to remove it")
                ),
                other => panic!("the confirm should stay open with the refusal, found {other:?}"),
            });
    }

    #[gpui::test]
    fn edit_team_hides_character_picker_and_saves_workspaces_only(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![team("t1", "Desarrollo")]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_team_edit(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);
        assert!(
            cx.debug_bounds("char-option-square").is_none(),
            "Edit team no longer renders a separate Team character picker"
        );
        rig.shell.update(cx, |shell, cx| {
            shell.set_team_workspaces(true, cx);
        });
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::UpdateTeam { params, .. })) = next_call(&mut rig)
        else {
            panic!("the edit goes to the service");
        };
        assert_eq!(
            (
                params.name,
                params.purpose,
                params.character,
                params.workspaces
            ),
            (None, None, None, Some(true))
        );
    }

    #[gpui::test]
    fn a_team_the_service_refuses_keeps_the_edit_form_open_with_the_reason(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![team("t1", "Desarrollo")]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_team_edit(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        let name = rig
            .shell
            .read_with(cx, |shell, _| match &shell.team_dialog {
                Some(TeamDialog::Team(form)) => form.name.clone(),
                other => panic!("the Edit team form should open, found {other:?}"),
            });
        name.update_in(cx, |field, window, cx| field.set_text("Ops", window, cx));
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::UpdateTeam { reply, .. })) = next_call(&mut rig) else {
            panic!("the edit goes to the service");
        };
        let _ = reply.send(Err(Refusal::NameProblem {
            message: "Name is already used in this host.".into(),
        }));
        cx.run_until_parked();
        rig.shell
            .read_with(cx, |shell, _| match &shell.team_dialog {
                Some(TeamDialog::Team(form)) => {
                    assert!(matches!(form.mode, TeamFormMode::Edit { .. }));
                    assert_eq!(
                        form.error.as_deref(),
                        Some("Name is already used in this host.")
                    );
                }
                other => panic!("the Edit team form should stay open, found {other:?}"),
            });
    }

    #[gpui::test]
    fn a_bot_the_service_refuses_keeps_the_edit_bot_form_open_with_the_reason(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![team_with_nora()]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_team_edit(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);
        let bot = first_bot(&rig.shell, cx);
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_edit_bot(TeamId(1), bot, window, cx);
        });
        cx.run_until_parked();
        let name = rig
            .shell
            .read_with(cx, |shell, _| match &shell.team_dialog {
                Some(TeamDialog::AddBot(form)) if form.edit.is_some() => form.name.clone(),
                other => panic!("the Edit bot form should open, found {other:?}"),
            });
        draw(cx);
        name.update_in(cx, |field, window, cx| field.set_text("Lucia", window, cx));
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::UpdateBot { reply, .. })) = next_call(&mut rig) else {
            panic!("the edit goes to the service");
        };
        let _ = reply.send(Err(Refusal::NameProblem {
            message: "A bot in this team already has that name.".into(),
        }));
        cx.run_until_parked();
        rig.shell
            .read_with(cx, |shell, _| match &shell.team_dialog {
                Some(TeamDialog::AddBot(form)) => {
                    assert!(form.edit.is_some());
                    assert_eq!(
                        form.error.as_deref(),
                        Some("A bot in this team already has that name.")
                    );
                }
                other => panic!("the Edit bot form should stay open, found {other:?}"),
            });
    }

    /// Claude as `agent.kinds` lists it: Haiku takes only low effort, and the kind offers two effort levels.
    fn claude_options() -> AgentKind {
        AgentKind {
            model: Some(KindModel {
                listing: None,
                choices: vec![
                    model_choice("opus", "Opus", None),
                    model_choice("haiku", "Haiku", Some(vec!["low"])),
                ],
            }),
            effort: Some(KindEffort {
                levels: vec![level("low", "Low"), level("high", "High")],
                ..crate::service::fixtures::base_kind_effort()
            }),
            ..agent_kind("claude", "Claude", PackageState::Enabled)
        }
    }

    /// Codex as `agent.kinds` lists it: one model, and one effort level.
    fn codex_options() -> AgentKind {
        AgentKind {
            model: Some(KindModel {
                listing: None,
                choices: vec![model_choice("gpt", "GPT", None)],
            }),
            effort: Some(KindEffort {
                levels: vec![level("high", "High")],
                ..crate::service::fixtures::base_kind_effort()
            }),
            ..agent_kind("codex", "Codex", PackageState::Enabled)
        }
    }

    fn model_choice(id: &str, label: &str, efforts: Option<Vec<&str>>) -> KindModelChoice {
        KindModelChoice {
            default_effort: None,
            variants: Vec::new(),
            id: id.into(),
            label: label.into(),
            efforts: efforts.map(|ids| ids.into_iter().map(str::to_owned).collect()),
            ..crate::service::fixtures::base_kind_model_choice()
        }
    }

    fn level(id: &str, label: &str) -> KindEffortLevel {
        KindEffortLevel {
            id: id.into(),
            label: label.into(),
        }
    }

    /// Team t1 with Nora, who runs as Claude on `model` and `effort`.
    fn team_with_nora_on(model: &str, effort: &str) -> TeamRecord {
        let mut record = team_with_nora();
        record.bots[0].model = Some(model.into());
        record.bots[0].effort = Some(effort.into());
        record
    }

    /// Sends the service's agent kinds and team `record` to the store, as a connect does.
    fn connect(rig: &Rig, kinds: Vec<AgentKind>, record: TeamRecord, cx: &mut VisualTestContext) {
        rig.updates
            .send(StoreUpdate::AgentKindsResync(kinds))
            .expect("the store listens");
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
    }

    /// The bot form on screen, read with `pick`.
    fn bot_form<T>(
        shell: &Entity<Shell>,
        cx: &mut VisualTestContext,
        pick: impl FnOnce(&AddBotDialog) -> T,
    ) -> T {
        shell.read_with(cx, |shell, _| match &shell.team_dialog {
            Some(TeamDialog::AddBot(form)) => pick(form),
            other => panic!("the bot form should be open, found {other:?}"),
        })
    }

    /// Opens the Edit bot form of team 1's first bot from the team's Edit form, as a person does.
    fn open_first_bot_edit(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
        shell.update_in(cx, |shell, window, cx| {
            shell.open_team_edit(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);
        let bot = first_bot(shell, cx);
        shell.update_in(cx, |shell, window, cx| {
            shell.open_edit_bot(TeamId(1), bot, window, cx);
        });
        cx.run_until_parked();
        draw(cx);
    }

    #[gpui::test]
    fn a_new_bot_sends_the_model_and_effort_the_picker_chose(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        connect(
            &rig,
            vec![claude_options(), codex_options()],
            team("t1", "Desarrollo"),
            cx,
        );
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_add_bot(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);
        let name = bot_form(&rig.shell, cx, |form| form.name.clone());
        name.update_in(cx, |field, window, cx| field.set_text("Ada", window, cx));
        click(cx, "model-picker-trigger");
        draw(cx);
        click(cx, "model-row-0");
        draw(cx);
        click(cx, "reasoning-level-1");
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::AddBot { params, .. })) = next_call(&mut rig) else {
            panic!("the bot goes to the service");
        };
        assert_eq!(
            (params.model.as_deref(), params.effort.as_deref()),
            (Some("opus"), Some("high"))
        );
    }

    #[gpui::test]
    fn the_agent_field_opens_on_the_dialog_layer_and_a_new_bot_sends_its_agent_and_model(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        connect(
            &rig,
            vec![claude_options(), codex_options()],
            team("t1", "Desarrollo"),
            cx,
        );
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_add_bot(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);
        let name = bot_form(&rig.shell, cx, |form| form.name.clone());
        name.update_in(cx, |field, window, cx| field.set_text("Ada", window, cx));
        click(cx, "model-picker-trigger");
        draw(cx);
        let picker = bot_form(&rig.shell, cx, |form| form.picker.clone());
        assert_eq!(
            picker.read_with(cx, |picker, _| (picker.is_open(), picker.overlay_layer())),
            (true, OverlayLayer::Dialog)
        );
        click(cx, "rail-codex");
        draw(cx);
        click(cx, "model-row-0");
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::AddBot { params, .. })) = next_call(&mut rig) else {
            panic!("the bot goes to the service");
        };
        assert_eq!(
            (params.kind.as_str(), params.model.as_deref()),
            ("codex", Some("gpt"))
        );
    }

    #[gpui::test]
    fn a_new_bot_sends_no_model_or_effort_while_the_picker_is_untouched(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        connect(&rig, vec![claude_options()], team("t1", "Desarrollo"), cx);
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_add_bot(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);
        let picker = bot_form(&rig.shell, cx, |form| form.picker.clone());
        assert!(
            !picker.read_with(cx, |picker, _| picker.is_open()),
            "the picker starts closed"
        );
        let name = bot_form(&rig.shell, cx, |form| form.name.clone());
        name.update_in(cx, |field, window, cx| field.set_text("Ada", window, cx));
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::AddBot { params, .. })) = next_call(&mut rig) else {
            panic!("the bot goes to the service");
        };
        assert_eq!((params.model, params.effort), (None, None));
    }

    #[gpui::test]
    fn editing_a_bot_prefills_its_stored_model_and_effort(cx: &mut TestAppContext) {
        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        connect(
            &rig,
            vec![claude_options()],
            team_with_nora_on("opus", "high"),
            cx,
        );
        open_first_bot_edit(&rig.shell, cx);
        rig.shell
            .read_with(cx, |shell, app| match &shell.team_dialog {
                Some(TeamDialog::AddBot(form)) => {
                    let sent = form.form(app);
                    assert_eq!(
                        (sent.model.as_deref(), sent.effort.as_deref()),
                        (Some("opus"), Some("high"))
                    );
                    let picker = form.picker.read(app).state();
                    assert_eq!(picker.chip_labels(), ("Opus".into(), Some("High".into())));
                    assert_eq!(picker.current_agent(), Some(0));
                }
                other => panic!("the Edit bot form should open, found {other:?}"),
            });
    }

    #[gpui::test]
    fn an_edit_that_only_renames_the_bot_sends_no_model_or_effort(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        connect(
            &rig,
            vec![claude_options()],
            team_with_nora_on("opus", "high"),
            cx,
        );
        open_first_bot_edit(&rig.shell, cx);
        let name = bot_form(&rig.shell, cx, |form| form.name.clone());
        name.update_in(cx, |field, window, cx| field.set_text("Lucia", window, cx));
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::UpdateBot { params, .. })) = next_call(&mut rig) else {
            panic!("the edit goes to the service");
        };
        assert_eq!(
            (
                params.name.as_deref(),
                params.model,
                params.effort,
                params.skills
            ),
            (Some("Lucia"), None, None, None)
        );
    }

    #[gpui::test]
    fn choosing_the_job_for_a_stored_model_sends_an_empty_model_and_effort(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        connect(
            &rig,
            vec![claude_options()],
            team_with_nora_on("opus", "high"),
            cx,
        );
        open_first_bot_edit(&rig.shell, cx);
        click(cx, "model-picker-trigger");
        draw(cx);
        click(cx, "model-picker-unset");
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::UpdateBot { params, .. })) = next_call(&mut rig) else {
            panic!("the edit goes to the service");
        };
        assert_eq!(
            (params.model.as_deref(), params.effort.as_deref()),
            (Some(""), Some("")),
            "the job's row clears the model and the effort together"
        );
    }

    #[gpui::test]
    fn choosing_the_job_on_another_kind_sends_that_kind_and_clears_the_model_and_effort(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        connect(
            &rig,
            vec![claude_options(), codex_options()],
            team_with_nora_on("opus", "high"),
            cx,
        );
        open_first_bot_edit(&rig.shell, cx);
        click(cx, "model-picker-trigger");
        draw(cx);
        click(cx, "rail-codex");
        draw(cx);
        click(cx, "model-picker-unset");
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::UpdateBot { params, .. })) = next_call(&mut rig) else {
            panic!("the edit goes to the service");
        };
        assert_eq!(
            (
                params.kind.as_deref(),
                params.model.as_deref(),
                params.effort.as_deref()
            ),
            (Some("codex"), Some(""), Some(""))
        );
    }

    #[test]
    fn deleting_a_project_says_its_routines_stop_and_its_tasks_leave_the_board() {
        let confirm = TeamConfirm::DeleteProject {
            team: TeamId(1),
            project: ProjectId(1),
            name: "Desarrollo onboarding".into(),
            error: None,
        };
        assert_eq!(
            team_confirm_body(&confirm),
            "Its routines stop and its tasks are removed from the Board. This cannot be undone."
        );
    }

    /// Sends this computer's discovered skills to the store, as the service's answer does.
    fn discover(rig: &Rig, names: &[&str], cx: &mut VisualTestContext) {
        let skills = names
            .iter()
            .map(|name| {
                serde_json::from_value(serde_json::json!({
                    "id": name,
                    "name": name,
                    "providers": [],
                    "source_kind": "home",
                    "source_label": "Home",
                    "installed": true
                }))
                .expect("a discovered skill")
            })
            .collect();
        rig.updates
            .send(StoreUpdate::Skills(SkillsRead {
                host: None,
                request: 0,
                listing: SkillsListing::Found(SkillDiscovery {
                    skills,
                    sources: Vec::new(),
                    scanned_at: 0,
                }),
            }))
            .expect("the store listens");
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_new_bot_sends_the_skills_picked_from_the_discovered_ones(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        connect(&rig, vec![claude_options()], team("t1", "Desarrollo"), cx);
        discover(&rig, &["review", "deploy"], cx);
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_add_bot(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);
        let name = bot_form(&rig.shell, cx, |form| form.name.clone());
        name.update_in(cx, |field, window, cx| field.set_text("Ada", window, cx));
        click(cx, "bot-skill-add-trigger");
        draw(cx);
        click(cx, "picker-row-1");
        draw(cx);
        assert_eq!(
            bot_form(&rig.shell, cx, |form| form.skills.chosen.clone()),
            vec!["review".to_owned()]
        );
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::AddBot { params, .. })) = next_call(&mut rig) else {
            panic!("the bot goes to the service");
        };
        assert_eq!(params.skills, vec!["review".to_owned()]);
    }

    #[gpui::test]
    fn an_edit_form_opened_before_the_skills_arrive_offers_them_and_sends_the_new_list(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        connect(
            &rig,
            vec![claude_options()],
            team_with_nora_on("opus", "high"),
            cx,
        );
        open_first_bot_edit(&rig.shell, cx);
        assert!(
            bot_form(&rig.shell, cx, |form| form.skills.chosen.is_empty()),
            "a bot has no skills by default"
        );
        discover(&rig, &["deploy"], cx);
        draw(cx);
        click(cx, "bot-skill-add-trigger");
        draw(cx);
        click(cx, "picker-row-0");
        draw(cx);
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::UpdateBot { params, .. })) = next_call(&mut rig) else {
            panic!("the edit goes to the service");
        };
        assert_eq!(params.skills, Some(vec!["deploy".to_owned()]));
    }

    #[gpui::test]
    fn add_bot_renders_character_picker_host_label_and_skill_chips_and_sends_character(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        connect(&rig, vec![claude_options()], team("t1", "Desarrollo"), cx);
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_add_bot(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);

        for selector in [
            "char-option-square",
            "char-option-circle",
            "char-option-triangle",
            "char-option-hexagon",
            "char-option-diamond",
            "char-option-blob",
        ] {
            assert!(
                cx.debug_bounds(selector).is_some(),
                "character option {selector} must render"
            );
        }
        assert!(
            cx.debug_bounds("host-field-label").is_some(),
            "Host label must be visible above host selector"
        );
        assert!(
            cx.debug_bounds("bot-skill-chips").is_some(),
            "Skills chip container must render"
        );

        click(cx, "char-option-blob");
        let name = bot_form(&rig.shell, cx, |form| form.name.clone());
        name.update_in(cx, |field, window, cx| field.set_text("Ada", window, cx));
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::AddBot { params, .. })) = next_call(&mut rig) else {
            panic!("the bot goes to the service");
        };
        assert_eq!(params.character, Some(TeamCharacter::Blob));
    }

    #[gpui::test]
    fn edit_bot_prefills_and_updates_character(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        let mut record = team_with_nora();
        record.bots[0].character = TeamCharacter::Hexagon;
        connect(&rig, vec![claude_options()], record, cx);
        open_first_bot_edit(&rig.shell, cx);

        assert_eq!(
            bot_form(&rig.shell, cx, |form| form.character),
            TeamCharacter::Hexagon
        );
        click(cx, "char-option-diamond");
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::UpdateBot { params, .. })) = next_call(&mut rig) else {
            panic!("the edit goes to the service");
        };
        assert_eq!(params.character, Some(TeamCharacter::Diamond));
    }

    #[gpui::test]
    fn edit_bot_save_resync_and_reopen_preserves_bot_character_distinct_from_team(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        let mut record = team_with_nora();
        record.team.character = TeamCharacter::Square;
        record.bots[0].character = TeamCharacter::Hexagon;
        connect(&rig, vec![claude_options()], record.clone(), cx);

        open_first_bot_edit(&rig.shell, cx);
        assert_eq!(
            bot_form(&rig.shell, cx, |form| form.character),
            TeamCharacter::Hexagon
        );
        click(cx, "char-option-diamond");
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::UpdateBot { params, reply })) = next_call(&mut rig)
        else {
            panic!("the edit goes to the service");
        };
        assert_eq!(params.character, Some(TeamCharacter::Diamond));

        let mut updated_bot = record.bots[0].clone();
        updated_bot.character = TeamCharacter::Diamond;
        let _ = reply.send(Ok(updated_bot.clone()));
        record.bots[0] = updated_bot;
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 2,
                teams: Ok(vec![record.clone()]),
            }))
            .expect("store listens");
        cx.run_until_parked();

        // Coordinator character updates never overwrite user bot's character.
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 3,
                teams: Ok(vec![{
                    let mut updated = record;
                    updated.team.character = TeamCharacter::Blob;
                    updated
                }]),
            }))
            .expect("store listens");
        cx.run_until_parked();

        rig.shell.read_with(cx, |shell, _| {
            let team = shell.model().teams().team(TeamId(1)).unwrap();
            assert_eq!(team.character, TeamCharacter::Blob);
            assert_eq!(team.bots[0].character, TeamCharacter::Diamond);
        });

        // Reopening Edit bot selects the bot's saved character (Diamond), not team.character (Blob).
        open_first_bot_edit(&rig.shell, cx);
        assert_eq!(
            bot_form(&rig.shell, cx, |form| form.character),
            TeamCharacter::Diamond
        );
    }

    #[gpui::test]
    fn edit_team_separates_system_roles_updates_coordinator_and_updates_concurrency_cap(
        cx: &mut TestAppContext,
    ) {
        use crate::service::{SwarmCommand, TeamSwarmRead};
        use massorca_protocol::methods::teams::{
            MonitorState, SwarmCharacter, SystemRoleKind, TeamLaneQueue, TeamSwarmConfig,
            TeamSwarmState, TeamSystemRole,
        };

        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        let record = team_with_nora();
        rig.updates
            .send(StoreUpdate::TeamSwarmOffered(true))
            .expect("store listens");
        rig.updates
            .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
                team: "t1".into(),
                number: 1,
                state: Ok(TeamSwarmState {
                    team_id: "t1".into(),
                    config: TeamSwarmConfig {
                        team_id: "t1".into(),
                        max_concurrent_workers: 5,
                        updated_at_ms: 1,
                    },
                    system_roles: vec![
                        TeamSystemRole {
                            id: "t1:coordinator".into(),
                            team_id: "t1".into(),
                            role: SystemRoleKind::Coordinator,
                            character: SwarmCharacter::Triangle,
                            kind: "claude".into(),
                            model: None,
                            effort: None,
                            enabled: true,
                            created_at_ms: 1,
                            updated_at_ms: 1,
                        },
                        TeamSystemRole {
                            id: "t1:monitor".into(),
                            team_id: "t1".into(),
                            role: SystemRoleKind::Monitor,
                            character: SwarmCharacter::Diamond,
                            kind: "claude".into(),
                            model: Some("haiku".into()),
                            effort: None,
                            enabled: true,
                            created_at_ms: 1,
                            updated_at_ms: 1,
                        },
                    ],
                    monitor_state: MonitorState::Sleeping,
                    missions: Vec::new(),
                    active_workers: Vec::new(),
                    queue: TeamLaneQueue {
                        capacity: 5,
                        running_count: 0,
                        queued_count: 0,
                        running: Vec::new(),
                        queued: Vec::new(),
                    },
                    room_senders: Vec::new(),
                }),
            }))
            .expect("store listens");
        connect(&rig, vec![claude_options()], record, cx);

        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_team_edit(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);

        assert!(cx.debug_bounds("team-system-roles").is_some());
        assert!(cx.debug_bounds("team-system-role-coordinator").is_some());
        assert!(cx.debug_bounds("team-system-role-monitor").is_some());
        assert!(
            cx.debug_bounds("icon-button:team-form-system-role-remove-coordinator")
                .is_none()
                && cx
                    .debug_bounds("button:team-form-system-role-remove-coordinator")
                    .is_none(),
            "system roles have no delete button"
        );
        assert!(cx.debug_bounds("team-swarm-concurrency").is_some());

        // Adjust concurrency cap from 5 -> 6 and save.
        click(cx, "button:team-swarm-cap-inc");
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Swarm(SwarmCommand::UpdateConfig { params, reply })) =
            next_call(&mut rig)
        else {
            panic!("saving concurrency cap sends team.swarm_config_update");
        };
        assert_eq!(
            (params.team.as_str(), params.max_concurrent_workers),
            ("t1", 6)
        );
        let _ = reply.send(Ok(TeamSwarmConfig {
            team_id: "t1".into(),
            max_concurrent_workers: 6,
            updated_at_ms: 2,
        }));
        cx.run_until_parked();

        // Re-open Edit Team, open Coordinator edit dialog, pick Blob character, and save.
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_team_edit(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);
        click(cx, "icon-button:team-form-system-role-edit-coordinator");
        draw(cx);
        click(cx, "char-option-blob");
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Swarm(SwarmCommand::UpdateSystemRole { params, .. })) =
            next_call(&mut rig)
        else {
            panic!("editing Coordinator sends team.system_role_update");
        };
        assert_eq!(params.role, SystemRoleKind::Coordinator);
        assert_eq!(params.character, Some(SwarmCharacter::Blob));
    }

    #[gpui::test]
    fn add_bot_antigravity_orchestrator_variant_renders_above_dialog_and_persists(
        cx: &mut TestAppContext,
    ) {
        use massorca_protocol::methods::agents::ModelVariant;

        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        let variant = |id: &str, planner: &str| ModelVariant {
            id: id.into(),
            label: planner.into(),
            planner: Some(planner.into()),
        };
        let listed = |id: &str, efforts: &[&str]| KindModelChoice {
            id: id.into(),
            label: id.into(),
            efforts: Some(efforts.iter().map(|e| (*e).to_owned()).collect()),
            ..crate::service::fixtures::base_kind_model_choice()
        };
        let mut antigravity = agent_kind("antigravity", "Antigravity", PackageState::Enabled);
        antigravity.effort = Some(KindEffort {
            levels: ["low", "medium", "high"]
                .into_iter()
                .map(|id| level(id, id))
                .collect(),
            default: Some("high".into()),
        });
        antigravity.model = Some(KindModel {
            listing: None,
            choices: vec![
                KindModelChoice {
                    id: "gemini-pro-orchestrator-neon".into(),
                    label: "Orchestrator".into(),
                    variants: vec![
                        variant("gemini-pro-orchestrator-neon", "gemini-4-neon"),
                        variant("gemini-pro-orchestrator", "gemini-4-carbon"),
                    ],
                    ..crate::service::fixtures::base_kind_model_choice()
                },
                listed("gemini-4-neon", &["low", "high"]),
                listed("gemini-4-carbon", &["low", "medium", "high"]),
            ],
        });

        connect(&rig, vec![antigravity], team("t1", "Desarrollo"), cx);
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_add_bot(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);

        let name = bot_form(&rig.shell, cx, |form| form.name.clone());
        name.update_in(cx, |field, window, cx| field.set_text("Orb", window, cx));

        click(cx, "model-picker-trigger");
        draw(cx);
        // Clicking grouped Orchestrator row opens VariantMenu on OverlayLayer::Dialog.
        click(cx, "model-row-0");
        draw(cx);
        // Choosing the second variant ("gemini-4-carbon") must work above the Dialog scrim.
        click(cx, "menu-item-1");
        draw(cx);

        let picker = bot_form(&rig.shell, cx, |form| form.picker.clone());
        assert_eq!(
            picker.read_with(cx, |picker, _| picker.state().choice().model.to_string()),
            "gemini-pro-orchestrator"
        );
        assert!(
            picker.read_with(cx, |picker, _| picker.is_open()),
            "clicking variant keeps ModelPicker open"
        );

        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::AddBot { params, .. })) = next_call(&mut rig) else {
            panic!("the bot goes to the service");
        };
        assert_eq!(params.kind, "antigravity");
        assert_eq!(params.model.as_deref(), Some("gemini-pro-orchestrator"));
        assert_eq!(params.effort.as_deref(), Some("high"));
    }

    #[gpui::test]
    fn add_bot_and_edit_bot_sync_default_effort_and_persist_without_slider_click(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        let mut sonnet = model_choice(
            "sonnet-5-5",
            "Sonnet 5.5",
            Some(vec!["low", "medium", "high"]),
        );
        sonnet.default_effort = Some("high".into());
        let mut opus = model_choice("opus", "Opus", Some(vec!["low", "medium", "high", "max"]));
        opus.default_effort = Some("medium".into());
        let claude = AgentKind {
            model: Some(KindModel {
                listing: None,
                choices: vec![opus, sonnet],
            }),
            effort: Some(KindEffort {
                levels: vec![
                    level("low", "Low"),
                    level("medium", "Medium"),
                    level("high", "High"),
                    level("max", "Max"),
                ],
                default: Some("medium".into()),
            }),
            ..agent_kind("claude", "Claude", PackageState::Enabled)
        };

        // 1. Add bot: pick Sonnet 5.5 from unset without clicking the effort slider.
        connect(&rig, vec![claude], team_with_nora_on("opus", "max"), cx);
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_add_bot(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);
        let name = bot_form(&rig.shell, cx, |form| form.name.clone());
        name.update_in(cx, |field, window, cx| field.set_text("Ada", window, cx));
        click(cx, "model-picker-trigger");
        draw(cx);
        click(cx, "model-row-1");
        draw(cx);
        let picker = bot_form(&rig.shell, cx, |form| form.picker.clone());
        assert_eq!(
            picker.read_with(cx, |picker, _| picker.state().chip_labels()),
            ("Sonnet 5.5".into(), Some("High".into()))
        );
        assert!(cx.debug_bounds("model-picker-note").is_some());
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::AddBot { params, .. })) = next_call(&mut rig) else {
            panic!("the new bot goes to the service");
        };
        assert_eq!(params.model.as_deref(), Some("sonnet-5-5"));
        assert_eq!(params.effort.as_deref(), Some("high"));

        // 2. Edit bot: Nora starts on Opus (Max). Switching to Sonnet 5.5 drops unsupported Max
        // and applies Sonnet 5.5's default (High), saving it without clicking the effort slider.
        open_first_bot_edit(&rig.shell, cx);
        click(cx, "model-picker-trigger");
        draw(cx);
        click(cx, "model-row-1");
        draw(cx);
        let picker = bot_form(&rig.shell, cx, |form| form.picker.clone());
        assert_eq!(
            picker.read_with(cx, |picker, _| picker.state().chip_labels()),
            ("Sonnet 5.5".into(), Some("High".into()))
        );
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::UpdateBot { params, .. })) = next_call(&mut rig) else {
            panic!("the bot edit goes to the service");
        };
        assert_eq!(params.model.as_deref(), Some("sonnet-5-5"));
        assert_eq!(params.effort.as_deref(), Some("high"));
    }

    #[gpui::test]
    fn child_dialogs_preserve_and_restore_edit_team_draft_on_cancel_and_save(
        cx: &mut TestAppContext,
    ) {
        use crate::service::{SwarmCommand, TeamSwarmRead};
        use massorca_protocol::methods::teams::{
            MonitorState, SwarmCharacter, SystemRoleKind, TeamLaneQueue, TeamSwarmConfig,
            TeamSwarmState, TeamSystemRole,
        };

        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        let record = team_with_nora();
        rig.updates
            .send(StoreUpdate::TeamSwarmOffered(true))
            .expect("store listens");
        rig.updates
            .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
                team: "t1".into(),
                number: 1,
                state: Ok(TeamSwarmState {
                    team_id: "t1".into(),
                    config: TeamSwarmConfig {
                        team_id: "t1".into(),
                        max_concurrent_workers: 5,
                        updated_at_ms: 1,
                    },
                    system_roles: vec![TeamSystemRole {
                        id: "t1:coordinator".into(),
                        team_id: "t1".into(),
                        role: SystemRoleKind::Coordinator,
                        character: SwarmCharacter::Triangle,
                        kind: "claude".into(),
                        model: None,
                        effort: None,
                        enabled: true,
                        created_at_ms: 1,
                        updated_at_ms: 1,
                    }],
                    monitor_state: MonitorState::Sleeping,
                    missions: Vec::new(),
                    active_workers: Vec::new(),
                    queue: TeamLaneQueue {
                        capacity: 5,
                        running_count: 0,
                        queued_count: 0,
                        running: Vec::new(),
                        queued: Vec::new(),
                    },
                    room_senders: Vec::new(),
                }),
            }))
            .expect("store listens");
        connect(&rig, vec![claude_options()], record, cx);

        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_team_edit(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);

        // Make unsaved edits on Edit team.
        let (name_field, purpose_field) =
            rig.shell
                .read_with(cx, |shell, _| match &shell.team_dialog {
                    Some(TeamDialog::Team(form)) => (form.name.clone(), form.purpose.clone()),
                    other => panic!("expected Edit team, got {other:?}"),
                });
        name_field.update_in(cx, |f, w, cx| f.set_text("Draft Name", w, cx));
        purpose_field.update_in(cx, |f, w, cx| f.set_text("Draft Purpose", w, cx));
        rig.shell.update(cx, |shell, cx| {
            shell.set_team_workspaces(true, cx);
            shell.set_edit_team_max_workers(1, cx);
        });

        let assert_draft_intact = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
            shell.read_with(cx, |shell, app| match &shell.team_dialog {
                Some(TeamDialog::Team(form)) => {
                    assert!(form.is_edit());
                    assert_eq!(form.name.read(app).text(), "Draft Name");
                    assert_eq!(form.purpose.read(app).text(), "Draft Purpose");
                    assert!(form.workspaces);
                    match &form.mode {
                        TeamFormMode::Edit {
                            max_concurrent_workers,
                            ..
                        } => assert_eq!(*max_concurrent_workers, 6),
                        _ => panic!("expected Edit mode"),
                    }
                }
                other => panic!("expected Edit team restored, got {other:?}"),
            });
        };

        // 1. Open Add bot -> Cancel -> returns to Edit team with draft intact.
        click(cx, "button:team-form-add-bot");
        draw(cx);
        assert!(rig.shell.read_with(cx, |shell, _| matches!(
            shell.team_dialog,
            Some(TeamDialog::AddBot(ref f)) if !f.is_edit()
        )));
        click(cx, "dialog-cancel");
        draw(cx);
        assert_draft_intact(&rig.shell, cx);

        // 2. Open Edit bot -> Cancel -> returns to Edit team with draft intact.
        let bot = first_bot(&rig.shell, cx);
        let edit_bot_selector: &'static str =
            Box::leak(format!("icon-button:team-form-bot-edit-{}", bot.0).into_boxed_str());
        click(cx, edit_bot_selector);
        draw(cx);
        assert!(rig.shell.read_with(cx, |shell, _| matches!(
            shell.team_dialog,
            Some(TeamDialog::AddBot(ref f)) if f.is_edit()
        )));
        click(cx, "dialog-cancel");
        draw(cx);
        assert_draft_intact(&rig.shell, cx);

        // 3. Open Edit bot -> Save (no-op) -> returns to Edit team with draft intact.
        click(cx, edit_bot_selector);
        draw(cx);
        click(cx, "dialog-action");
        draw(cx);
        assert_draft_intact(&rig.shell, cx);

        // 4. Open SystemRole -> Cancel -> returns to Edit team with draft intact.
        click(cx, "icon-button:team-form-system-role-edit-coordinator");
        draw(cx);
        assert!(rig.shell.read_with(cx, |shell, _| matches!(
            shell.team_dialog,
            Some(TeamDialog::SystemRole(_))
        )));
        click(cx, "dialog-cancel");
        draw(cx);
        assert_draft_intact(&rig.shell, cx);

        // 5. Open SystemRole -> change character & Save -> returns to Edit team with draft intact.
        click(cx, "icon-button:team-form-system-role-edit-coordinator");
        draw(cx);
        click(cx, "char-option-blob");
        click(cx, "dialog-action");
        cx.run_until_parked();
        let Some(Command::Swarm(SwarmCommand::UpdateSystemRole { params, reply })) =
            next_call(&mut rig)
        else {
            panic!("expected UpdateSystemRole");
        };
        assert_eq!(params.character, Some(SwarmCharacter::Blob));
        let _ = reply.send(Ok(TeamSystemRole {
            id: "t1:coordinator".into(),
            team_id: "t1".into(),
            role: SystemRoleKind::Coordinator,
            character: SwarmCharacter::Blob,
            kind: "claude".into(),
            model: None,
            effort: None,
            enabled: true,
            created_at_ms: 1,
            updated_at_ms: 2,
        }));
        cx.run_until_parked();
        draw(cx);
        assert_draft_intact(&rig.shell, cx);
    }

    #[gpui::test]
    fn edit_team_renders_brand_colored_bot_and_system_role_names_in_light_and_dark_themes(
        cx: &mut TestAppContext,
    ) {
        use crate::service::TeamSwarmRead;
        use massorca_protocol::methods::teams::{
            MonitorState, SwarmCharacter, SystemRoleKind, TeamLaneQueue, TeamSwarmConfig,
            TeamSwarmState, TeamSystemRole,
        };

        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        let record = team_with_nora();
        rig.updates
            .send(StoreUpdate::TeamSwarmOffered(true))
            .expect("store listens");
        rig.updates
            .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
                team: "t1".into(),
                number: 1,
                state: Ok(TeamSwarmState {
                    team_id: "t1".into(),
                    config: TeamSwarmConfig {
                        team_id: "t1".into(),
                        max_concurrent_workers: 5,
                        updated_at_ms: 1,
                    },
                    system_roles: vec![TeamSystemRole {
                        id: "t1:coordinator".into(),
                        team_id: "t1".into(),
                        role: SystemRoleKind::Coordinator,
                        character: SwarmCharacter::Hexagon,
                        kind: "claude".into(),
                        model: None,
                        effort: None,
                        enabled: true,
                        created_at_ms: 1,
                        updated_at_ms: 1,
                    }],
                    monitor_state: MonitorState::Sleeping,
                    missions: Vec::new(),
                    active_workers: Vec::new(),
                    queue: TeamLaneQueue {
                        capacity: 5,
                        running_count: 0,
                        queued_count: 0,
                        running: Vec::new(),
                        queued: Vec::new(),
                    },
                    room_senders: Vec::new(),
                }),
            }))
            .expect("store listens");
        connect(&rig, vec![claude_options()], record, cx);

        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_team_edit(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        for appearance in [Appearance::Dark, Appearance::Light] {
            cx.update(|_, cx| Theme::set(appearance, cx));
            draw(cx);
            assert!(
                cx.debug_bounds("team-system-role-name-coordinator")
                    .is_some(),
                "Coordinator name renders in {appearance:?}"
            );
            let bot = first_bot(&rig.shell, cx);
            let bot_name_selector: &'static str =
                Box::leak(format!("team-form-bot-name-{}", bot.0).into_boxed_str());
            assert!(
                cx.debug_bounds(bot_name_selector).is_some(),
                "User bot name renders in {appearance:?}"
            );
        }
    }

    #[gpui::test]
    fn edit_project_dialog_renders_owner_lock_and_removable_linked_team_chips(
        cx: &mut TestAppContext,
    ) {
        let (shell, cx) = shell(cx);
        let ops = shell.update(cx, |shell, cx| {
            let ops = shell
                .model
                .teams_mut()
                .create_team(NewTeam {
                    name: "Operaciones".into(),
                    purpose: String::new(),
                    host: 1,
                    workspaces: false,
                })
                .expect("create second team on VPS");
            let ops_key = shell
                .model
                .teams()
                .team_wire_key(ops)
                .expect("ops wire key")
                .to_owned();
            shell
                .model
                .teams_mut()
                .link_project_team(TeamId(1), ProjectId(1), &ops_key)
                .expect("link Operaciones to project");
            cx.notify();
            ops
        });
        shell.update_in(cx, |shell, window, cx| {
            shell.open_edit_project(TeamId(1), ProjectId(1), window, cx);
        });
        draw(cx);

        assert!(
            cx.debug_bounds("edit-project-owner-team-chip").is_some(),
            "owner team chip with lock must render"
        );
        assert!(
            cx.debug_bounds("edit-project-linked-team-chip-0").is_some(),
            "linked team chip must render"
        );

        // Remove linked team via chip X button, update Name and Goal, and save.
        click(cx, "icon-button:edit-project-linked-team-remove-0");
        draw(cx);
        assert!(cx.debug_bounds("edit-project-linked-team-chip-0").is_none());

        let (name_field, goal_field) = shell.read_with(cx, |shell, _| match &shell.team_dialog {
            Some(TeamDialog::EditProject(form)) => (form.name.clone(), form.goal.clone()),
            other => panic!("expected EditProject dialog, found {other:?}"),
        });
        name_field.update_in(cx, |field, window, cx| {
            field.set_text("Onboarding v2", window, cx);
        });
        goal_field.update_in(cx, |field, window, cx| {
            field.set_text("Ramp new bots fast", window, cx);
        });
        shell.update(cx, |shell, cx| shell.submit_team_dialog(cx));

        shell.read_with(cx, |shell, _| {
            assert!(shell.team_dialog.is_none());
            let project = shell
                .model()
                .teams()
                .team(TeamId(1))
                .and_then(|t| t.project(ProjectId(1)))
                .expect("project exists");
            assert_eq!(project.name, "Onboarding v2");
            assert_eq!(project.goal, "Ramp new bots fast");
            assert!(project.linked_team_ids.is_empty());
            assert!(shell.model().teams().team_projects(ops).is_empty());
        });
    }

    #[gpui::test]
    fn link_team_dialog_links_another_host_team_to_project(cx: &mut TestAppContext) {
        let (shell, cx) = shell(cx);
        let ops = shell.update(cx, |shell, cx| {
            let ops = shell
                .model
                .teams_mut()
                .create_team(NewTeam {
                    name: "Operaciones".into(),
                    purpose: String::new(),
                    host: 1,
                    workspaces: false,
                })
                .expect("create second team on VPS");
            cx.notify();
            ops
        });
        shell.update_in(cx, |shell, window, cx| {
            shell.open_link_project_team(TeamId(1), ProjectId(1), window, cx);
        });
        draw(cx);
        click(cx, "link-team-picker-trigger");
        draw(cx);
        click(cx, "picker-row-0");
        draw(cx);
        shell.update(cx, |shell, cx| shell.submit_team_dialog(cx));

        shell.read_with(cx, |shell, _| {
            assert!(shell.team_dialog.is_none());
            let linked = shell.model().teams().team_projects(ops);
            assert_eq!(linked.len(), 1);
            assert_eq!(linked[0].1.id, ProjectId(1));
        });
    }

    #[test]
    fn connected_to_code_summary_formats_workspaces_and_code_source_states() {
        assert_eq!(
            connected_to_code_summary(false, Some("alpha"), CodeSource::ExistingRepository),
            "Off (Workspaces is disabled for this team)"
        );
        assert_eq!(
            connected_to_code_summary(true, Some("alpha"), CodeSource::ExistingRepository),
            "Connected to alpha (existing repository)"
        );
        assert_eq!(
            connected_to_code_summary(true, None, CodeSource::NewFolderWithGit),
            "New folder with Git"
        );
        assert_eq!(
            connected_to_code_summary(true, None, CodeSource::None),
            "Not connected to code"
        );
    }

    #[gpui::test]
    fn new_team_advanced_options_defaults_to_bypass_and_sends_access_none_or_default(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[]);
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![team("t1", "Desarrollo")]),
            }))
            .expect("teams");
        cx.run_until_parked();

        // Default leaves access as None (Full access / Bypass).
        rig.shell
            .update_in(cx, |shell, window, cx| shell.open_new_team(window, cx));
        draw(cx);
        assert!(cx.debug_bounds("team-form-advanced-body").is_none());
        click(cx, "team-form-advanced-toggle");
        draw(cx);
        assert!(cx.debug_bounds("team-form-advanced-body").is_some());
        let name = rig
            .shell
            .read_with(cx, |shell, _| match &shell.team_dialog {
                Some(TeamDialog::Team(form)) => {
                    assert_eq!(form.access, TeamAccess::Full);
                    form.name.clone()
                }
                other => panic!("expected New team dialog, found {other:?}"),
            });
        name.update_in(cx, |field, window, cx| field.set_text("Ops", window, cx));
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::CreateTeam { params, reply })) = next_call(&mut rig)
        else {
            panic!("expected CreateTeam command");
        };
        assert_eq!(params.access, None);
        let _ = reply.send(Ok(team("t2", "Ops").team));
        cx.run_until_parked();

        // Switching to Ask before running sends Some(TeamAccess::Default).
        rig.shell
            .update_in(cx, |shell, window, cx| shell.open_new_team(window, cx));
        draw(cx);
        click(cx, "team-form-advanced-toggle");
        draw(cx);
        click(cx, "segment-label-1");
        draw(cx);
        let name = rig
            .shell
            .read_with(cx, |shell, _| match &shell.team_dialog {
                Some(TeamDialog::Team(form)) => {
                    assert_eq!(form.access, TeamAccess::Default);
                    form.name.clone()
                }
                other => panic!("expected New team dialog, found {other:?}"),
            });
        name.update_in(cx, |field, window, cx| {
            field.set_text("Security", window, cx)
        });
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::CreateTeam { params, .. })) = next_call(&mut rig)
        else {
            panic!("expected CreateTeam command");
        };
        assert_eq!(params.access, Some(TeamAccess::Default));
    }

    #[gpui::test]
    fn edit_team_sends_access_only_when_changed(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[]);
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![team("t1", "Desarrollo")]),
            }))
            .expect("teams");
        cx.run_until_parked();

        // Changing name only leaves params.access == None.
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_team_edit(TeamId(1), window, cx)
        });
        draw(cx);
        let name = rig
            .shell
            .read_with(cx, |shell, _| match &shell.team_dialog {
                Some(TeamDialog::Team(form)) => form.name.clone(),
                other => panic!("expected Edit team dialog, found {other:?}"),
            });
        name.update_in(cx, |field, window, cx| {
            field.set_text("Platform", window, cx)
        });
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::UpdateTeam { params, reply })) = next_call(&mut rig)
        else {
            panic!("expected UpdateTeam command");
        };
        assert_eq!(params.name.as_deref(), Some("Platform"));
        assert_eq!(params.access, None);
        let _ = reply.send(Ok(team("t1", "Platform").team));
        cx.run_until_parked();

        // Changing permission level sends params.access == Some(TeamAccess::Default).
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_team_edit(TeamId(1), window, cx)
        });
        draw(cx);
        click(cx, "team-form-advanced-toggle");
        draw(cx);
        click(cx, "segment-label-1");
        draw(cx);
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::UpdateTeam { params, .. })) = next_call(&mut rig)
        else {
            panic!("expected UpdateTeam command");
        };
        assert_eq!(params.name, None);
        assert_eq!(params.access, Some(TeamAccess::Default));
    }
}
