//! The hover card of a list row that carries more than a name: one line per fact, each in its own tone and at most
//! 320 px wide (SidebarRow, "Session row tooltip", A101). The row decides when it shows; the caller fills the lines.

use gpui::{Context, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, px};

use crate::theme::{ActiveTheme, TextStyled};
use crate::tokens::{RADIUS_MD, SPACE_1, SPACE_2, TYPE_BODY_SM, TYPE_MONO_SM};

/// The colour a tooltip line is drawn in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowTooltipTone {
    /// The full title, `text.primary`.
    Primary,
    /// The agent and model, or the branch or folder path, `text.secondary`.
    Secondary,
    /// The last activity in words, `text.tertiary`.
    Tertiary,
}

/// One line of a row tooltip: its words, its tone, and whether it is set in `mono-sm` (a branch or a path).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowTooltipLine {
    pub text: SharedString,
    pub tone: RowTooltipTone,
    pub mono: bool,
}

/// The tooltip view of a row: its lines in order, each truncated with an ellipsis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowTooltip(pub Vec<RowTooltipLine>);

impl Render for RowTooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.theme().palette;
        let lines = self.0.iter().map(|line| {
            let colour = match line.tone {
                RowTooltipTone::Primary => p.text.primary,
                RowTooltipTone::Secondary => p.text.secondary,
                RowTooltipTone::Tertiary => p.text.tertiary,
            };
            let style = if line.mono {
                TYPE_MONO_SM
            } else {
                TYPE_BODY_SM
            };
            div()
                .min_w_0()
                .truncate()
                .text_style(style)
                .text_color(colour)
                .child(line.text.clone())
        });
        div()
            .max_w(px(320.))
            .px(px(SPACE_2))
            .py(px(SPACE_1))
            .rounded(px(RADIUS_MD))
            .bg(p.surface.overlay)
            .border_1()
            .border_color(p.border.default)
            .flex()
            .flex_col()
            .children(lines)
    }
}
