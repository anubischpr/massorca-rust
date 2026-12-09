//! The Bots section of the Edit team form (pv96): each bot with Edit bot and Remove bot, then Add a bot.

use super::super::Shell;
use super::dialogs::TeamConfirm;
use super::system_role_dialog::{role_model_summary, role_title};
use super::{swarm_shape, team_shape};
use crate::model::teams::{Bot, TeamId, TeamsState};
use gpui::{App, IntoElement, ParentElement, Styled, WeakEntity, div, prelude::*, px};
use massorca_protocol::methods::teams::{SystemRoleKind, TeamSystemRole};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::components::team_character::TeamCharacterMark;
use massorca_ui::tokens::{SPACE_1, SPACE_2, TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};

/// Fixed non-deletable system roles (`Coordinator` and `Monitor`) shown separately from user bots.
pub(super) fn system_roles_section(
    team: TeamId,
    teams: &TeamsState,
    shell: &WeakEntity<Shell>,
    cx: &App,
) -> Option<impl IntoElement> {
    let theme = *cx.theme();
    let team_data = teams.team(team)?;
    if !teams.is_swarm_offered() && team_data.swarm.is_none() {
        return None;
    }
    let mut roles: Vec<&TeamSystemRole> = team_data
        .swarm
        .as_ref()
        .map(|s| s.system_roles.iter().collect())
        .unwrap_or_default();
    roles.sort_by_key(|role| match role.role {
        SystemRoleKind::Coordinator => 0,
        SystemRoleKind::Monitor => 1,
        SystemRoleKind::Unknown => 2,
    });

    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_style(TYPE_BODY_STRONG)
                .text_color(theme.palette.text.primary)
                .child("System roles"),
        )
        .child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(theme.palette.text.tertiary)
                .child("Fixed · cannot be removed"),
        );

    let mut section = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .debug_selector(|| "team-system-roles".to_owned())
        .child(header);
    if roles.is_empty() {
        section = section.child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(theme.palette.text.tertiary)
                .child("Coordinator and Monitor are loading…"),
        );
    } else {
        for role in roles {
            section = section.child(system_role_row(team, role, shell, &theme));
        }
    }
    Some(section)
}

/// One fixed non-deletable system role row: character, name, model summary, and Edit only (no delete).
fn system_role_row(
    team: TeamId,
    role: &TeamSystemRole,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> impl IntoElement {
    let role_kind = role.role;
    let role_name = role_title(role_kind);
    let key = role_kind.as_str();
    let edit_shell = shell.clone();
    let edit = IconButton::new(
        format!("team-form-system-role-edit-{key}"),
        IconName::Pencil,
        format!("Edit {role_name}"),
    )
    .size(ButtonSize::Compact)
    .on_click(move |window, cx| {
        let _ = edit_shell.update(cx, |shell, cx| {
            shell.open_system_role_edit(team, role_kind, window, cx);
        });
    });

    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(SPACE_2))
        .debug_selector(move || format!("team-system-role-{key}"))
        .child(
            TeamCharacterMark::new(swarm_shape(role.character), role_name)
                .id(format!("edit-team-system-role-char-{key}"))
                .size(24.0),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_1))
                        .child(
                            div()
                                .text_style(TYPE_BODY_STRONG)
                                .text_color(theme.palette.text.primary)
                                .child(role_name),
                        )
                        .when(!role.enabled, |row| {
                            row.child(Badge::tag("Disabled").tone(BadgeTone::Warning))
                        }),
                )
                .child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(theme.palette.text.secondary)
                        .child(role_model_summary(role)),
                ),
        )
        .child(edit)
}

/// The Bots section of an Edit team form: the team's permanent user bots, then Add a bot.
pub(super) fn bots_section(
    team: TeamId,
    teams: &TeamsState,
    shell: &WeakEntity<Shell>,
    cx: &App,
) -> impl IntoElement {
    let theme = *cx.theme();
    let bots = teams
        .team(team)
        .map(|team| team.bots.as_slice())
        .unwrap_or_default();
    let add = {
        let shell = shell.clone();
        Button::new("team-form-add-bot", "Add a bot")
            .variant(ButtonVariant::Secondary)
            .on_click(move |window, cx| {
                let _ = shell.update(cx, |shell, cx| shell.open_add_bot(team, window, cx));
            })
    };
    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_style(TYPE_BODY_STRONG)
                .text_color(theme.palette.text.primary)
                .child("Bots"),
        )
        .child(add);
    bots.iter().fold(
        div().flex().flex_col().gap(px(SPACE_1)).child(header),
        |section, bot| section.child(bot_row(team, bot, shell, &theme)),
    )
}

/// One bot of the section: its name and job, with Edit bot and Remove bot.
fn bot_row(team: TeamId, bot: &Bot, shell: &WeakEntity<Shell>, theme: &Theme) -> impl IntoElement {
    let (id, name) = (bot.id, bot.name.clone());
    let edit = {
        let shell = shell.clone();
        IconButton::new(
            format!("team-form-bot-edit-{}", id.0),
            IconName::Pencil,
            "Edit bot",
        )
        .size(ButtonSize::Compact)
        .on_click(move |window, cx| {
            let _ = shell.update(cx, |shell, cx| shell.open_edit_bot(team, id, window, cx));
        })
    };
    let remove = {
        let shell = shell.clone();
        IconButton::new(
            format!("team-form-bot-remove-{}", id.0),
            IconName::Trash2,
            "Remove bot",
        )
        .size(ButtonSize::Compact)
        .on_click(move |_, cx| {
            let confirm = TeamConfirm::RemoveBot {
                team,
                bot: id,
                name: name.clone(),
                error: None,
            };
            let _ = shell.update(cx, |shell, cx| shell.open_team_confirm(confirm, cx));
        })
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(SPACE_2))
        .child(
            TeamCharacterMark::new(team_shape(bot.character), bot.name.clone())
                .id(format!("edit-team-bot-char-{}", id.0))
                .size(24.0),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_style(TYPE_BODY_STRONG)
                        .text_color(theme.palette.text.primary)
                        .child(bot.name.clone()),
                )
                .child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(theme.palette.text.secondary)
                        .child(bot.role.clone()),
                ),
        )
        .child(edit)
        .child(remove)
}
