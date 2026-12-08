//! Interactive visual picker for the six Bot Teams character shapes with live animated previews.

use super::team_shape;
use gpui::{
    App, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, div,
    prelude::*, px,
};
use massorca_protocol::methods::teams::TeamCharacter;
use massorca_ui::components::team_character::{CharacterState, TeamCharacterMark};
use massorca_ui::tokens::{RADIUS_MD, SPACE_1, SPACE_2, TYPE_CAPTION, TYPE_LABEL};
use massorca_ui::{ActiveTheme, TextStyled};

/// Visual six-character selector used in Add/Edit Bot and Edit Team dialogs.
/// The selected character animates in its working state while unselected options react on hover.
pub(super) fn character_picker(
    id_prefix: &'static str,
    selected: TeamCharacter,
    on_pick: impl Fn(TeamCharacter, &mut App) + Clone + 'static,
    cx: &App,
) -> impl IntoElement {
    let theme = *cx.theme();
    let p = theme.palette;
    let selected_label = selected.label();

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_style(TYPE_LABEL)
                .text_color(p.text.secondary)
                .child("Character"),
        )
        .child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .debug_selector(|| "character-picker-selected".to_owned())
                .child(selected_label),
        );

    let tiles =
        div()
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .children(TeamCharacter::ALL.into_iter().map(|character| {
                let wire = character.wire_name().unwrap_or("triangle");
                let is_selected = character == selected;
                let on_pick = on_pick.clone();
                let shape = team_shape(character);
                let tile_id = SharedString::from(format!("{id_prefix}-char-{wire}"));
                let selector = format!("char-option-{wire}");
                let mut tile = div()
                    .id(tile_id)
                    .debug_selector(move || selector.clone())
                    .role(Role::Button)
                    .aria_label(character.label())
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(40.0))
                    .rounded(px(RADIUS_MD))
                    .cursor_pointer()
                    .border_1()
                    .border_color(if is_selected {
                        p.border.focus
                    } else {
                        p.border.subtle
                    })
                    .bg(if is_selected {
                        p.fill.selected_canvas
                    } else {
                        p.surface.sunken
                    })
                    .hover(move |style| {
                        if is_selected {
                            style
                        } else {
                            style.bg(p.fill.hover_canvas).border_color(p.border.default)
                        }
                    })
                    .on_click(move |_, _, cx| on_pick(character, cx))
                    .child(
                        TeamCharacterMark::new(shape, character.label())
                            .id(format!("{id_prefix}-preview-{wire}"))
                            .size(28.0)
                            .state(if is_selected {
                                CharacterState::Working
                            } else {
                                CharacterState::Idle
                            }),
                    );
                if is_selected {
                    tile = tile.border_2();
                }
                tile
            }));

    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(header)
        .child(tiles)
}
