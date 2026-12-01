//! The tooltip of a session row as the view draws it: the lines the model worded, in the tones the spec gives them (A101).

use massorca_ui::components::row_tooltip::{RowTooltipLine, RowTooltipTone};

use crate::model::session_tooltip::{SessionTooltip, TooltipTone, session_tooltip_lines};
use crate::model::usage::now_ms;

/// The hover card lines of a session at this moment, in the view's tones.
pub(super) fn row_tooltip_lines(tooltip: &SessionTooltip) -> Vec<RowTooltipLine> {
    session_tooltip_lines(tooltip, now_ms())
        .into_iter()
        .map(|line| RowTooltipLine {
            text: line.text.into(),
            tone: match line.tone {
                TooltipTone::Primary => RowTooltipTone::Primary,
                TooltipTone::Secondary => RowTooltipTone::Secondary,
                TooltipTone::Tertiary => RowTooltipTone::Tertiary,
            },
            mono: line.mono,
        })
        .collect()
}
