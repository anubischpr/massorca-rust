//! The Bots section of the Edit team form (pv96): each bot with Edit bot and Remove bot, then Add a bot.

use std::collections::BTreeMap;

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
use massorca_ui::components::model_picker::{AgentBrand, brand_colours, name_colour};
use massorca_ui::components::team_character::TeamCharacterMark;
use massorca_ui::tokens::{Color, SPACE_1, SPACE_2, TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};

/// Contrast-checked brand colour for a bot or system role name against `surface`.
pub(super) fn bot_name_colour(
    kind: &str,
    brands: &BTreeMap<String, AgentBrand>,
    theme: &Theme,
    surface: Color,
) -> Color {
    let p = &theme.palette;
    let colours = brand_colours(brands.get(kind), (p.accent.default, p.accent.fg));
    let chosen = name_colour(colours, surface);
    if chosen.contrast(surface) >= 3.0 {
        chosen
    } else {
        p.text.primary
    }
}

/// Fixed non-deletable system roles (`Coordinator` and `Monitor`) shown separately from user bots.
pub(super) fn system_roles_section(
    team: TeamId,
    teams: &TeamsState,
    brands: &BTreeMap<String, AgentBrand>,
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
            section = section.child(system_role_row(team, role, brands, shell, &theme));
        }
    }
    Some(section)
}

/// One fixed non-deletable system role row: character, name, model summary, and Edit only (no delete).
fn system_role_row(
    team: TeamId,
    role: &TeamSystemRole,
    brands: &BTreeMap<String, AgentBrand>,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> impl IntoElement {
    let role_kind = role.role;
    let role_name = role_title(role_kind);
    let key = role_kind.as_str();
    let name_color = bot_name_colour(&role.kind, brands, theme, theme.palette.surface.sunken);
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
                                .text_color(name_color)
                                .debug_selector(move || format!("team-system-role-name-{key}"))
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
    brands: &BTreeMap<String, AgentBrand>,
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
        |section, bot| section.child(bot_row(team, bot, brands, shell, &theme)),
    )
}

/// One bot of the section: its name and job, with Edit bot and Remove bot.
fn bot_row(
    team: TeamId,
    bot: &Bot,
    brands: &BTreeMap<String, AgentBrand>,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> impl IntoElement {
    let (id, name) = (bot.id, bot.name.clone());
    let name_color = bot_name_colour(&bot.kind, brands, theme, theme.palette.surface.sunken);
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
                        .text_color(name_color)
                        .debug_selector(move || format!("team-form-bot-name-{}", id.0))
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

#[cfg(test)]
mod tests {
    use super::*;
    use massorca_ui::{Appearance, Theme};

    #[test]
    fn bot_name_colour_adapts_contrast_for_light_and_dark_themes() {
        let deep = Color::rgba8(181, 83, 47, 1.0);
        let light_brand = Color::rgba8(244, 244, 247, 1.0);
        let mut brands = BTreeMap::new();
        brands.insert(
            "claude".to_owned(),
            AgentBrand {
                first: deep,
                second: Some(light_brand),
            },
        );
        brands.insert(
            "dim".to_owned(),
            AgentBrand {
                first: Color::rgba8(24, 24, 26, 1.0),
                second: None,
            },
        );

        let dark = Theme::new(Appearance::Dark);
        let light = Theme::new(Appearance::Light);

        // Two-color brand picks the high-contrast variant on each surface.
        assert_eq!(
            bot_name_colour("claude", &brands, &dark, dark.palette.surface.sunken),
            light_brand
        );
        assert_eq!(
            bot_name_colour("claude", &brands, &light, light.palette.surface.sunken),
            deep
        );

        // Unlisted agent falls back to the theme's accent pair with >= 3.0 contrast.
        let fallback_dark = bot_name_colour("unknown", &brands, &dark, dark.palette.surface.sunken);
        assert!(fallback_dark.contrast(dark.palette.surface.sunken) >= 3.0);
        let fallback_light =
            bot_name_colour("unknown", &brands, &light, light.palette.surface.sunken);
        assert!(fallback_light.contrast(light.palette.surface.sunken) >= 3.0);

        // Single unreadable dark brand color on dark surface falls back to primary text.
        assert_eq!(
            bot_name_colour("dim", &brands, &dark, dark.palette.surface.sunken),
            dark.palette.text.primary
        );
    }
}
