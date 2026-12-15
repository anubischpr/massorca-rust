//! Parent links between workspaces (decision 0202): a workspace records the parent it is linked to, by id.

use std::collections::HashSet;

use massorca_core_store::{WorkspaceParentLink, WorkspaceParentOrigin};
use massorca_protocol::codes;
use massorca_protocol::methods::workspaces::Workspace;

use crate::error::DomainError;
use crate::workspaces::Workspaces;

impl Workspaces {
    /// Makes the workspace `parent` names the parent of the workspace `selector` names, or clears the parent when
    /// `parent` is `None`, and returns the child. A workspace cannot be its own parent, and no link may close a loop of
    /// parents. Each manual link uses `WorkspaceParentOrigin::Manual` (decision 0202).
    pub fn set_workspace_parent(
        &self,
        selector: &str,
        parent: Option<&str>,
    ) -> Result<Workspace, DomainError> {
        self.set_workspace_parent_with_origin(selector, parent, WorkspaceParentOrigin::Manual)
    }

    /// [`Self::set_workspace_parent`] recording an explicit [`WorkspaceParentOrigin`] (e.g. `Orchestration` for
    /// Teamwork integration and worker worktrees).
    pub fn set_workspace_parent_with_origin(
        &self,
        selector: &str,
        parent: Option<&str>,
        origin: WorkspaceParentOrigin,
    ) -> Result<Workspace, DomainError> {
        // Taken before anything is resolved, as create and remove take it: the resolve, the loop walk and the update
        // see one state, so a concurrent link or removal cannot slip between them (decision 0202).
        let _guard = self.lock_mutations();
        let child = self.resolve_workspace(selector)?;
        let link = match parent {
            Some(parent_selector) => {
                let parent_row = self.resolve_workspace(parent_selector)?;
                self.refuse_parent_loop(&child.id, &parent_row.id)?;
                Some(WorkspaceParentLink {
                    parent_id: parent_row.id,
                    origin,
                })
            }
            None => None,
        };
        if !self.store.set_workspace_parent(&child.id, link.as_ref())? {
            return Err(DomainError::new(
                codes::WORKSPACE_NOT_FOUND,
                format!("no workspace named {selector:?}"),
            ));
        }
        Ok(self.view(&child))
    }

    /// Refuses a link of `child` under `parent` when it would make `child` its own parent, or its own ancestor.
    fn refuse_parent_loop(&self, child: &str, parent: &str) -> Result<(), DomainError> {
        if child == parent {
            return Err(DomainError::new(
                codes::WORKSPACE_PARENT_CYCLE,
                "a workspace cannot be its own parent",
            ));
        }
        // Walks up from the parent: meeting the child means the new link would close a loop. The walk stops at a
        // workspace it has seen, so a loop the store already held cannot hang it.
        let mut seen = HashSet::from([parent.to_owned()]);
        let mut ancestor = self.store.workspace_parent(parent)?;
        while let Some(link) = ancestor {
            if link.parent_id == child {
                return Err(DomainError::new(
                    codes::WORKSPACE_PARENT_CYCLE,
                    format!("{child} is an ancestor of {parent}, so it cannot be its parent"),
                ));
            }
            if !seen.insert(link.parent_id.clone()) {
                break;
            }
            ancestor = self.store.workspace_parent(&link.parent_id)?;
        }
        Ok(())
    }
}
