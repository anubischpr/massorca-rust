//! Edit dialog for fixed non-deletable Swarm system roles (`Coordinator` and `Monitor`):
//! character shape (visual 6-character picker), agent kind & model (unified ModelPicker),
//! and enabled toggle, wired to `team.system_role_update`.

use std::collections::{BTreeMap, BTreeSet};

use super::super::Shell;
use super::super::workspace_dialog_views::flow_dialog;
use super::bot_choice::{BotPickerCatalog, OpenedBotChoice, bot_picker, kind_id, sent_values};
use super::character_picker::character_picker;
use super::dialogs::{TeamDialog, TeamFormDialog};
use crate::model::agent_kinds::{bot_kind_choices, sample_bot_kind_choices, session_kind_choices};
use crate::model::agent_models::{featured_rows, listing_reasons};
use crate::model::teams::{TeamError, TeamId, swarm_to_team_character, team_to_swarm_character};
use crate::model::workspace_flow::{DialogCopy, DialogKind};
use crate::service::ServiceHandle;
use crate::shell::start_page::agent_brands;
use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, SharedString, Styled, WeakEntity,
    Window, div, px,
};
use massorca_protocol::methods::agents::AgentKind;
use massorca_protocol::methods::teams::{
    SystemRoleKind, TeamCharacter, TeamSystemRole, TeamSystemRoleUpdateParams,
};
use massorca_ui::components::dialog::{Dialog, DialogWidth};
use massorca_ui::components::model_picker::ModelPicker;
use massorca_ui::components::popover::OverlayLayer;
use massorca_ui::components::switch::Switch;
use massorca_ui::tokens::{SPACE_1, SPACE_3, TYPE_BODY_SM, TYPE_LABEL};
use massorca_ui::{ActiveTheme, TextStyled};

/// Form state for editing `Coordinator` or `Monitor` on a team.
#[derive(Debug)]
pub(in crate::shell) struct SystemRoleDialog {
    pub(super) team: TeamId,
    pub(super) role: SystemRoleKind,
    pub(super) character: TeamCharacter,
    pub(super) opened_character: TeamCharacter,
    pub(super) catalogue: Vec<AgentKind>,
    pub(super) picker: Entity<ModelPicker>,
    pub(super) opened: OpenedBotChoice,
    pub(super) opened_kind: String,
    pub(super) opened_model: Option<String>,
    pub(super) opened_effort: Option<String>,
    pub(super) enabled: bool,
    pub(super) opened_enabled: bool,
    pub(super) return_to_team_edit: Option<Box<TeamFormDialog>>,
    pub(super) error: Option<SharedString>,
}

impl Shell {
    /// Opens the edit dialog for `Coordinator` or `Monitor` on `team`.
    pub(in crate::shell) fn open_system_role_edit(
        &mut self,
        team: TeamId,
        role_kind: SystemRoleKind,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(team_data) = self.model.teams().team(team).cloned() else {
            return;
        };
        let Some(role) = team_data.system_role(role_kind).cloned() else {
            return;
        };
        let (offered, catalogue, brands, reasons, reading, featured, fast_offered) =
            match &self.service {
                Some(_) => {
                    let state = self.store.read(cx).state();
                    let (installed, catalogue) = state.extension_lists();
                    (
                        session_kind_choices(&state.agent_kinds),
                        state.agent_kinds.clone(),
                        agent_brands(installed, catalogue),
                        listing_reasons(&state.agent_model_listings),
                        state.agent_model_reading.clone(),
                        featured_rows(&state.agent_model_listings),
                        state.agent_fast,
                    )
                }
                None => (
                    sample_bot_kind_choices(),
                    Vec::new(),
                    BTreeMap::new(),
                    BTreeMap::new(),
                    BTreeSet::new(),
                    BTreeMap::new(),
                    false,
                ),
            };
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
            Some((
                role.kind.as_str(),
                role.model.as_deref(),
                role.effort.as_deref(),
            )),
        );
        // Ensure at least one offered kind exists when testing without full catalogue.
        let _ = bot_kind_choices(&catalogue);
        let picker = cx.new(|cx| {
            ModelPicker::new(picker_state, cx)
                .field_style()
                .layer(OverlayLayer::Dialog)
        });
        let character = swarm_to_team_character(role.character);
        let return_to_team_edit = self.take_parent_team_edit(team);
        self.team_dialog = Some(TeamDialog::SystemRole(Box::new(SystemRoleDialog {
            team,
            role: role.role,
            character,
            opened_character: character,
            catalogue,
            picker,
            opened,
            opened_kind: role.kind,
            opened_model: role.model,
            opened_effort: role.effort,
            enabled: role.enabled,
            opened_enabled: role.enabled,
            return_to_team_edit,
            error: None,
        })));
        cx.notify();
    }

    pub(super) fn set_system_role_character(
        &mut self,
        next: TeamCharacter,
        cx: &mut Context<Self>,
    ) {
        if let Some(TeamDialog::SystemRole(dialog)) = &mut self.team_dialog {
            dialog.character = next;
        }
        cx.notify();
    }

    pub(super) fn set_system_role_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if let Some(TeamDialog::SystemRole(dialog)) = &mut self.team_dialog {
            dialog.enabled = enabled;
        }
        cx.notify();
    }

    pub(super) fn send_system_role_update(
        &mut self,
        service: ServiceHandle,
        dialog: SystemRoleDialog,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let params = system_role_update_params(&dialog, cx);
        let Some(team_key) = self.team_key(dialog.team, cx) else {
            let message = TeamError::Missing.message().into();
            return self.finish_team_dialog(
                TeamDialog::SystemRole(Box::new(dialog)),
                Some(message),
                cx,
            );
        };
        let Some(mut params) = params else {
            // Nothing changed; return to Edit Team or close cleanly.
            return self.finish_team_dialog(TeamDialog::SystemRole(Box::new(dialog)), None, cx);
        };
        params.team = team_key;
        let form = TeamDialog::SystemRole(Box::new(dialog));
        cx.spawn(async move |this, cx| {
            let answer = service.update_system_role(params).await;
            this.update(cx, |shell, cx| {
                let message = answer.err().map(|refusal| refusal.message().into());
                shell.finish_team_dialog(form, message, cx);
            })
            .ok();
        })
        .detach();
    }
}

fn system_role_update_params(
    dialog: &SystemRoleDialog,
    cx: &App,
) -> Option<TeamSystemRoleUpdateParams> {
    let picker = dialog.picker.read(cx).state();
    let kind = kind_id(picker, &dialog.opened.agents);
    let (model, effort) = sent_values(picker, &dialog.catalogue, &dialog.opened);

    let character_changed = (dialog.character != dialog.opened_character)
        .then(|| team_to_swarm_character(dialog.character));
    let kind_changed = kind.filter(|k| k != &dialog.opened_kind);
    let model_changed = (model != dialog.opened_model).then(|| model.unwrap_or_default());
    let effort_changed = (effort != dialog.opened_effort).then(|| effort.unwrap_or_default());
    let enabled_changed = (dialog.enabled != dialog.opened_enabled).then_some(dialog.enabled);

    if character_changed.is_none()
        && kind_changed.is_none()
        && model_changed.is_none()
        && effort_changed.is_none()
        && enabled_changed.is_none()
    {
        return None;
    }

    Some(TeamSystemRoleUpdateParams {
        team: String::new(),
        role: dialog.role,
        character: character_changed,
        kind: kind_changed,
        model: model_changed,
        effort: effort_changed,
        enabled: enabled_changed,
    })
}

/// Renders the System Role Edit dialog (`Coordinator` or `Monitor`).
pub(super) fn system_role_dialog_view(
    form: &SystemRoleDialog,
    shell: &WeakEntity<Shell>,
    cx: &App,
) -> Dialog {
    let theme = *cx.theme();
    let p = theme.palette;
    let role_name = role_title(form.role);
    let description = match form.role {
        SystemRoleKind::Coordinator => {
            "Fixed system role that routes Conference Room messages and coordinates Swarm work groups. Cannot be removed."
        }
        SystemRoleKind::Monitor => {
            "Fixed lightweight system role that watches active missions for stalls while awake. Cannot be removed."
        }
        SystemRoleKind::Unknown => "Fixed system role.",
    };

    let pick_shell = shell.clone();
    let picker_el = character_picker(
        "system-role",
        form.character,
        move |next, cx| {
            let _ = pick_shell.update(cx, |shell, cx| shell.set_system_role_character(next, cx));
        },
        cx,
    );

    let switch_shell = shell.clone();
    let enabled_switch = Switch::new("system-role-enabled", form.enabled)
        .label("Enabled")
        .on_change(move |on, _, cx| {
            let _ = switch_shell.update(cx, |shell, cx| shell.set_system_role_enabled(on, cx));
        });

    let body = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .child(picker_el)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .text_style(TYPE_LABEL)
                        .text_color(p.text.secondary)
                        .child("Agent and model"),
                )
                .child(form.picker.clone()),
        )
        .child(enabled_switch)
        .child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child("System roles use the team's Swarm defaults and cannot be deleted."),
        );

    let (on_action, on_dismiss) = (shell.clone(), shell.clone());
    let title = format!("Edit {role_name}");
    flow_dialog(
        "edit-system-role",
        DialogCopy {
            kind: DialogKind::Confirm,
            title,
            body: description.to_owned(),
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
}

pub(super) fn role_title(role: SystemRoleKind) -> &'static str {
    match role {
        SystemRoleKind::Coordinator => "Coordinator",
        SystemRoleKind::Monitor => "Monitor",
        SystemRoleKind::Unknown => "System role",
    }
}

/// Summary label for a system role row.
pub(super) fn role_model_summary(role: &TeamSystemRole) -> String {
    match (&role.model, &role.effort) {
        (Some(model), Some(effort)) => format!("{} · {model} ({effort})", role.kind),
        (Some(model), None) => format!("{} · {model}", role.kind),
        (None, _) => format!("{} · Default model", role.kind),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::fixtures::{agent_kind, base_kind_model_choice, team};
    use crate::service::{Command, StoreUpdate, SwarmCommand, TeamSwarmRead, TeamsRead};
    use crate::shell::service_tests::{click, draw, rig};
    use gpui::TestAppContext;
    use massorca_protocol::methods::agents::{
        KindEffort, KindEffortLevel, KindModel, KindModelChoice, PackageState,
    };
    use massorca_protocol::methods::teams::{
        MonitorState, SwarmCharacter, TeamLaneQueue, TeamSwarmConfig, TeamSwarmState,
    };

    fn level(id: &str, label: &str) -> KindEffortLevel {
        KindEffortLevel {
            id: id.into(),
            label: label.into(),
        }
    }

    fn model_choice(
        id: &str,
        label: &str,
        efforts: Option<Vec<&str>>,
        default_effort: Option<&str>,
    ) -> KindModelChoice {
        KindModelChoice {
            default_effort: default_effort.map(str::to_owned),
            id: id.into(),
            label: label.into(),
            efforts: efforts.map(|ids| ids.into_iter().map(str::to_owned).collect()),
            ..base_kind_model_choice()
        }
    }

    fn claude_with_sonnet_default() -> AgentKind {
        AgentKind {
            model: Some(KindModel {
                listing: None,
                choices: vec![
                    model_choice(
                        "opus",
                        "Opus",
                        Some(vec!["low", "medium", "high", "max"]),
                        Some("medium"),
                    ),
                    model_choice(
                        "sonnet-5-5",
                        "Sonnet 5.5",
                        Some(vec!["low", "medium", "high"]),
                        Some("high"),
                    ),
                ],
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
        }
    }

    #[gpui::test]
    fn edit_system_role_syncs_default_effort_and_persists_without_slider_click(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        rig.updates
            .send(StoreUpdate::AgentKindsResync(vec![
                claude_with_sonnet_default(),
            ]))
            .expect("store listens");
        rig.updates
            .send(StoreUpdate::TeamSwarmOffered(true))
            .expect("store listens");
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![team("t1", "Platform")]),
            }))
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
        cx.run_until_parked();

        // 1. From unset model/effort, picking Sonnet 5.5 shows High in trigger and persists it on Save.
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_system_role_edit(TeamId(1), SystemRoleKind::Coordinator, window, cx);
        });
        cx.run_until_parked();
        draw(cx);
        click(cx, "model-picker-trigger");
        draw(cx);
        click(cx, "model-row-1");
        draw(cx);
        let picker = rig
            .shell
            .read_with(cx, |shell, _| match &shell.team_dialog {
                Some(TeamDialog::SystemRole(dialog)) => dialog.picker.clone(),
                other => panic!("expected SystemRole dialog, found {other:?}"),
            });
        assert_eq!(
            picker.read_with(cx, |picker, _| picker.state().chip_labels()),
            ("Sonnet 5.5".into(), Some("High".into()))
        );
        assert!(cx.debug_bounds("model-picker-note").is_some());
        click(cx, "dialog-action");
        cx.run_until_parked();
        let Some(Command::Swarm(SwarmCommand::UpdateSystemRole { params, reply })) =
            rig.script.next()
        else {
            panic!("expected UpdateSystemRole");
        };
        assert_eq!(params.model.as_deref(), Some("sonnet-5-5"));
        assert_eq!(params.effort.as_deref(), Some("high"));
        let _ = reply.send(Ok(TeamSystemRole {
            id: "t1:coordinator".into(),
            team_id: "t1".into(),
            role: SystemRoleKind::Coordinator,
            character: SwarmCharacter::Hexagon,
            kind: "claude".into(),
            model: Some("sonnet-5-5".into()),
            effort: Some("high".into()),
            enabled: true,
            created_at_ms: 1,
            updated_at_ms: 2,
        }));
        cx.run_until_parked();

        // 2. From Opus at Max (unsupported by Sonnet 5.5), switching to Sonnet 5.5 applies High.
        rig.updates
            .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
                team: "t1".into(),
                number: 2,
                state: Ok(TeamSwarmState {
                    team_id: "t1".into(),
                    config: TeamSwarmConfig {
                        team_id: "t1".into(),
                        max_concurrent_workers: 5,
                        updated_at_ms: 2,
                    },
                    system_roles: vec![TeamSystemRole {
                        id: "t1:coordinator".into(),
                        team_id: "t1".into(),
                        role: SystemRoleKind::Coordinator,
                        character: SwarmCharacter::Hexagon,
                        kind: "claude".into(),
                        model: Some("opus".into()),
                        effort: Some("max".into()),
                        enabled: true,
                        created_at_ms: 1,
                        updated_at_ms: 2,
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
        cx.run_until_parked();

        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_system_role_edit(TeamId(1), SystemRoleKind::Coordinator, window, cx);
        });
        cx.run_until_parked();
        draw(cx);
        click(cx, "model-picker-trigger");
        draw(cx);
        click(cx, "model-row-1");
        draw(cx);
        click(cx, "dialog-action");
        cx.run_until_parked();
        let Some(Command::Swarm(SwarmCommand::UpdateSystemRole { params, .. })) = rig.script.next()
        else {
            panic!("expected UpdateSystemRole");
        };
        assert_eq!(params.model.as_deref(), Some("sonnet-5-5"));
        assert_eq!(params.effort.as_deref(), Some("high"));
    }
}
