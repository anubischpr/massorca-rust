//! The grid the session view last drew its terminal at, so a new or resumed session starts its PTY
//! at that size instead of growing once its view attaches: the inbox ConPTY repaints a grown screen
//! anchored at the top, which leaves blank rows below the agent's prompt.

use gpui::App;
use massorca_ui::components::terminal_surface::geometry::{self, CellSize};
use massorca_ui::components::terminal_surface::grid_paint;
use massorca_ui::tokens::{BORDER_SPLITTER_HIT, SPACE_2};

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

    /// Logical width taken from the start page Conversation when `open_pending_session` opens
    /// `Session summary` and/or `Work panel` inline beside the new session (`canvas.rs`).
    fn auto_opened_inline_width(&self) -> f32 {
        let on_start_page = matches!(
            self.model.canvas(),
            Canvas::Home(Mode::Workspaces) | Canvas::Workspace(_)
        );
        if !on_start_page {
            return 0.0;
        }
        let width = self.model.window_width();
        let summary_auto = self.model.region_offered(Region::SessionSummary)
            && !self.model.region_visible(Region::SessionSummary)
            && width >= Region::SessionSummary.threshold();
        let summary_width = if summary_auto {
            Region::SessionSummary.default_width()
        } else {
            0.0
        };
        let work_panel_auto =
            !self.model.region_visible(Region::WorkPanel) && width >= Region::WorkPanel.threshold();
        let work_panel_width = if work_panel_auto {
            let mut limits = self.model.work_panel_limits();
            if summary_width > 0.0 {
                limits.room = (limits.room - summary_width).max(0.0);
                limits.max = limits.room.max(limits.min);
            }
            self.model
                .work_panel_width()
                .clamp(limits.min, limits.ceiling())
                + BORDER_SPLITTER_HIT
        } else {
            0.0
        };
        summary_width + work_panel_width
    }

    /// The grid a session started now opens its terminal at (`model::start_page::start_grid`): the session view's grid,
    /// else the Conversation fitted to the cells below the session header. A new run opens with no ended bar, notice
    /// or queue dock, so those bands are not subtracted. When starting from a start page that will auto-open
    /// `Session summary` and/or `Work panel` inline, their width is subtracted up front so the terminal starts at the
    /// exact size its view will draw. The Work panel's size is the last fallback.
    pub(crate) fn start_grid(&self, cx: &App) -> (u16, u16) {
        let auto_open_width = self.auto_opened_inline_width();
        let fitted = self.conversation_size.get().and_then(|(width, height)| {
            let cell = grid_paint::cell_metrics(cx)?;
            let effective_width = (width - auto_open_width).max(0.0);
            Some(session_pane_grid(effective_width, height, cell))
        });
        let shown = (auto_open_width == 0.0)
            .then(|| self.session_grid())
            .flatten();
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
