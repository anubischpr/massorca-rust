//! The trigger of a form field that opens a list: sunken, bordered, 28 px, with the up-and-down chevron. Select and
//! the model picker's field style both draw it, so they cannot drift apart.

use gpui::prelude::FluentBuilder;
use gpui::{StatefulInteractiveElement, Styled, px};

use crate::Theme;
use crate::icon::{Icon, IconName, IconSize};
use crate::style::{StateFill, Surface};
use crate::tokens::{RADIUS_MD, SIZE_CONTROL_DEFAULT, SPACE_2};

/// Styles `trigger` as a field: the focus edge while `open`, the strong edge otherwise, and the disabled look with no
/// hover fills when `disabled`. A caller may set its own edge colour afterwards, as Select does for an error.
pub fn field_trigger<E>(trigger: E, theme: &Theme, open: bool, disabled: bool) -> E
where
    E: StatefulInteractiveElement + Styled + FluentBuilder,
{
    let p = theme.palette;
    let (fill, edge) = if disabled {
        (p.fill.disabled, p.border.disabled)
    } else if open {
        (p.surface.sunken, p.border.focus)
    } else {
        (p.surface.sunken, p.border.strong)
    };
    let trigger = trigger
        .flex()
        .items_center()
        .justify_between()
        .gap(px(SPACE_2))
        .h(px(SIZE_CONTROL_DEFAULT))
        .px(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .bg(fill)
        .border_color(edge)
        .when(open, |el| el.border_2())
        .when(!open, |el| el.border_1());
    if disabled {
        trigger
    } else {
        trigger.state_fills(theme, Surface::Raised)
    }
}

/// The chevron at the field's end: accent while open, secondary text otherwise.
pub fn field_trigger_chevron(theme: &Theme, open: bool) -> Icon {
    let p = theme.palette;
    Icon::new(IconName::ChevronsUpDown)
        .size(IconSize::Small)
        .color(if open { p.accent.fg } else { p.text.secondary })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::Appearance;
    use gpui::{InteractiveElement, div};

    fn edge(open: bool, disabled: bool) -> Option<gpui::Hsla> {
        let theme = Theme::new(Appearance::Dark);
        let mut trigger = field_trigger(div().id("field"), &theme, open, disabled);
        trigger.style().border_color
    }

    #[test]
    fn the_edge_is_strong_closed_focus_open_and_quiet_disabled() {
        let p = Theme::new(Appearance::Dark).palette;
        assert_eq!(edge(false, false), Some(p.border.strong.into()));
        assert_eq!(edge(true, false), Some(p.border.focus.into()));
        assert_eq!(edge(false, true), Some(p.border.disabled.into()));
    }

    #[test]
    fn the_field_is_a_control_tall() {
        let theme = Theme::new(Appearance::Dark);
        let mut trigger = field_trigger(div().id("field"), &theme, false, false);
        assert_eq!(
            trigger.style().size.height,
            Some(px(SIZE_CONTROL_DEFAULT).into())
        );
    }
}
