//! Workspace Swarm panel rendered inside the Work panel when `/massorca:swarm` is active.

use gpui::{AnyElement, Context, IntoElement, div};

use super::Shell;

#[derive(Debug, Default)]
pub(super) struct WorkPanelSwarmState;

impl Shell {
    pub(super) fn render_workspace_swarm_panel(
        &mut self,
        _mission_id: &str,
        _coordinator_session_id: &str,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let _ = &self.work_panel_swarm;
        div().into_any_element()
    }
}
