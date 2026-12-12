//! The grid the session view last drew its terminal at, so a new or resumed session starts its PTY
//! at that size instead of growing once its view attaches: the inbox ConPTY repaints a grown screen
//! anchored at the top, which leaves blank rows below the agent's prompt.

use gpui::App;
use massorca_ui::components::terminal_surface::geometry::{self, CellSize};
use massorca_ui::components::terminal_surface::grid_paint;
use massorca_ui::tokens::SPACE_2;

use super::Shell;
use super::session_view::SESSION_HEADER_HEIGHT;
use crate::model::canvas::Canvas;
use crate::model::navigation::Mode;
use crate::model::regions::Region;

/// The grid a terminal pane fits when it is `width` x `height` pixels: the terminal surface pads its grid by SPACE_2 on
/// each side (`TerminalSurface::render`), so the pane's own size is not the grid's.
pub(crate) fn pane_grid(width: f32, height: f32, cell: CellSize) -> (u16, u16) {
    let padding = 2.0 * SPACE_2;
    geometry::grid_fit(width - padding, height - padding, cell)
}

/// The grid of a session's terminal pane when the Conversation is `width` x `height` pixels: the header sits above the
/// pane, so it is taken off the height first.
pub(crate) fn session_pane_grid(width: f32, height: f32, cell: CellSize) -> (u16, u16) {
    pane_grid(width, height - SESSION_HEADER_HEIGHT, cell)
}

impl Shell {
    /// The (cols, rows) the session view last applied to its terminal, if it has drawn one in this run.
    pub(crate) fn session_grid(&self) -> Option<(u16, u16)> {
        self.session_grid
    }

    /// Whether starting a session from the current start page will auto-open `Session summary`
    /// inline beside the Conversation (narrowing it by `Region::SessionSummary.default_width()`).
    fn session_summary_will_auto_open_inline(&self) -> bool {
        matches!(
            self.model.canvas(),
            Canvas::Home(Mode::Workspaces) | Canvas::Workspace(_)
        ) && self.model.region_offered(Region::SessionSummary)
            && !self.model.regions().is_open(Region::SessionSummary)
            && self.model.window_width() >= Region::SessionSummary.threshold()
    }

    /// The grid a session started now opens its terminal at (`model::start_page::start_grid`): the session view's grid,
    /// else the Conversation fitted to the cells below the session header. A new run opens with no ended bar, notice
    /// or queue dock, so those bands are not subtracted. When starting from a start page that will auto-open
    /// `Session summary` inline, its width is subtracted up front so the terminal starts at the exact size its view
    /// will draw. The Work panel's size is the last fallback.
    pub(crate) fn start_grid(&self, cx: &App) -> (u16, u16) {
        let auto_open_summary = self.session_summary_will_auto_open_inline();
        let fitted = self.conversation_size.get().and_then(|(width, height)| {
            let cell = grid_paint::cell_metrics(cx)?;
            let effective_width = if auto_open_summary {
                (width - Region::SessionSummary.default_width()).max(0.0)
            } else {
                width
            };
            Some(session_pane_grid(effective_width, height, cell))
        });
        let shown = (!auto_open_summary).then(|| self.session_grid()).flatten();
        crate::model::start_page::start_grid(shown, fitted)
    }

    /// Whether the service's record already holds `terminal` at this grid, so a pane fitting to it needs no resize request.
    pub(super) fn terminal_has_grid(&self, terminal: &str, cols: u16, rows: u16, cx: &App) -> bool {
        self.store
            .read(cx)
            .state()
            .terminals
            .iter()
            .any(|record| record.id == terminal && (record.cols, record.rows) == (cols, rows))
    }

    /// Remembers the grid of a paired host's terminal when the open remote session shows it, so a session started next
    /// opens at that grid too.
    pub(super) fn note_remote_grid(&mut self, host: &str, terminal: &str, cols: u16, rows: u16) {
        if self
            .remote_terminal
            .as_ref()
            .is_some_and(|attached| attached.is(host, terminal))
        {
            self.session_grid = Some((cols, rows));
        }
    }

    /// Remembers `terminal`'s new grid when it is the terminal the session view shows.
    pub(super) fn note_terminal_grid(&mut self, terminal: &str, cols: u16, rows: u16, cx: &App) {
        let shown = matches!(self.model.canvas(), Canvas::Session(_))
            .then(|| self.model.snapshot().active_session.clone())
            .flatten()
            .and_then(|id| {
                let state = self.store.read(cx).state();
                state
                    .agents
                    .iter()
                    .find(|session| session.id == id)
                    .and_then(|session| session.terminal_id.clone())
            });
        if shown.as_deref() == Some(terminal) {
            self.session_grid = Some((cols, rows));
        }
    }
}
