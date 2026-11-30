//! Detecting a project's icon again, and filling it from its GitHub owner's avatar (decision 0182). The domain asks for an
//! avatar through a closure and never makes the request itself; an icon the owner set is never replaced.

use std::path::Path;

use massorca_core_store::{ProjectKind as StoreKind, ProjectRow};
use massorca_protocol::methods::projects::{Project, ProjectIcon};

use crate::error::DomainError;
use crate::project_icon_detection::detect_project_icon;
use crate::projects::{not_found, stored_icon};
use crate::workspaces::Workspaces;

/// Asks for the avatar of a GitHub owner: the owner's name in, the icon the avatar makes out.
pub type AvatarFetch<'a> = dyn Fn(&str) -> Option<ProjectIcon> + 'a;

impl Workspaces {
    /// Detects the icon of the project `selector` names again: from its repository's files, else, when `avatar` is given,
    /// from the avatar of its GitHub owner. An icon the owner set is kept and asks for nothing; a detected icon is kept
    /// when nothing is found now.
    pub fn refresh_project_icon(
        &self,
        selector: &str,
        avatar: Option<&AvatarFetch<'_>>,
    ) -> Result<Project, DomainError> {
        let row = self.resolve_project(selector)?;
        if owner_set(&row) {
            return Ok(self.project_view(&row));
        }
        let found =
            detect_project_icon(Path::new(&row.path)).or_else(|| self.avatar_icon(&row, avatar));
        let Some(icon) = found else {
            return Ok(self.project_view(&row));
        };
        match self.store_icon(&row.id, icon, |row: &ProjectRow| !owner_set(row))? {
            Some(project) => Ok(project),
            None => self.show_project(&row.id),
        }
    }

    /// Sets the avatar of the GitHub owner of a project's primary remote as its icon, when the project has no icon at all.
    /// `None` when nothing was set: the project has an icon, its remote is not on GitHub, or no avatar was given.
    pub fn fill_project_avatar(
        &self,
        project_id: &str,
        avatar: &AvatarFetch<'_>,
    ) -> Result<Option<Project>, DomainError> {
        let row = self.resolve_project(project_id)?;
        if row.icon.is_some() {
            return Ok(None);
        }
        let Some(icon) = self.avatar_icon(&row, Some(avatar)) else {
            return Ok(None);
        };
        self.store_icon(&row.id, icon, |row: &ProjectRow| row.icon.is_none())
    }

    /// The avatar of the GitHub owner of the project's primary remote, when `avatar` is given and that remote is on
    /// github.com. Git reads run here, outside the mutation lock.
    fn avatar_icon(
        &self,
        row: &ProjectRow,
        avatar: Option<&AvatarFetch<'_>>,
    ) -> Option<ProjectIcon> {
        let fetch = avatar?;
        let owner = self.github_owner(row)?;
        fetch(owner.as_str())
    }

    /// The owner of the primary remote of a git project, when that remote is on github.com.
    fn github_owner(&self, row: &ProjectRow) -> Option<String> {
        if row.kind != StoreKind::Git {
            return None;
        }
        self.git
            .remote_identities(Path::new(&row.path))
            .ok()?
            .into_iter()
            .find(|remote| remote.primary && remote.host == "github.com")
            .map(|remote| remote.owner)
    }

    /// Stores `icon` on the project `id` when `replaceable` allows the icon it has now to be replaced, re-read under the
    /// mutation lock. `None` when it does not allow it.
    fn store_icon(
        &self,
        id: &str,
        icon: ProjectIcon,
        replaceable: fn(&ProjectRow) -> bool,
    ) -> Result<Option<Project>, DomainError> {
        let _guard = self.lock_mutations();
        let row = self.resolve_project(id)?;
        if !replaceable(&row) {
            return Ok(None);
        }
        let stored = stored_icon(Some(&icon))?;
        if !self.store.set_project_icon(&row.id, stored.as_deref())? {
            return Err(not_found(&row.name));
        }
        Ok(Some(self.project_view(&ProjectRow {
            icon: stored,
            ..row
        })))
    }
}

/// Whether the row's icon was set by its owner. An icon this build cannot read counts as the owner's, so it is kept.
fn owner_set(row: &ProjectRow) -> bool {
    row.icon.as_deref().is_some_and(|stored| {
        !ProjectIcon::from_stored(stored).is_some_and(|icon| icon.is_detected())
    })
}
