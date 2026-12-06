//! `workspace.update`: a workspace's name, comment and manual one-line row name. The directory and the branch keep
//! the names they were made with.

use massorca_protocol::codes;
use massorca_protocol::methods::workspaces::{Workspace, WorkspaceUpdateParams};

use crate::create::refused_write;
use crate::error::DomainError;
use crate::names;
use crate::workspaces::Workspaces;

impl Workspaces {
    /// Changes the name, comment and row name `params` names. A field it leaves out keeps its value, and an empty or
    /// whitespace-only comment/row_name clears it (`comment: ""`, `row_name: ""` or whitespace). Refuses a request
    /// that changes nothing, a name the naming rules refuse, a name another workspace holds, or a `row_name` with
    /// control characters (including newlines).
    pub fn update_workspace(
        &self,
        params: WorkspaceUpdateParams,
    ) -> Result<Workspace, DomainError> {
        if params.name.is_none() && params.comment.is_none() && params.row_name.is_none() {
            return Err(DomainError::new(
                codes::REQUEST_INVALID_PARAMS,
                "nothing to update: pass a name, comment or row_name",
            ));
        }
        let row_name_update = normalize_row_name(params.row_name)?;
        let _guard = self.lock_mutations();
        let mut row = self.resolve_workspace(&params.workspace)?;
        // A name a person typed is theirs, so it is never renamed for them again.
        let (name, name_generated) = match &params.name {
            Some(typed) => (names::clean_workspace_name(typed)?, false),
            None => (row.name.clone(), row.name_generated),
        };
        let comment_changed = params.comment.is_some();
        let comment = match params.comment {
            Some(text) if text.is_empty() => None,
            Some(text) => Some(text),
            None => row.comment.clone(),
        };
        if params.name.is_some() || comment_changed {
            self.store
                .update_workspace(&row.id, &name, comment.as_deref(), name_generated)
                .map_err(refused_write)?;
            row.name = name;
            row.comment = comment;
            row.name_generated = name_generated;
        }
        if let Some(row_name) = row_name_update {
            self.store
                .set_workspace_row_name(&row.id, row_name.as_deref())?;
        }
        Ok(self.view(&row))
    }
}

/// Normalizes a manual one-line `row_name` update: `None` is unchanged, empty or whitespace-only clears to `None`,
/// and non-empty text is trimmed and must contain no control characters (decision 0230).
fn normalize_row_name(raw: Option<String>) -> Result<Option<Option<String>>, DomainError> {
    let Some(text) = raw else {
        return Ok(None);
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Some(None));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(DomainError::new(
            codes::REQUEST_INVALID_PARAMS,
            "row_name must be a single line without control characters",
        ));
    }
    Ok(Some(Some(trimmed.to_owned())))
}
