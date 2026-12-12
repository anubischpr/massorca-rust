//! View model for the "Edit project" modal: renaming, attaching local or paired-host folders,
//! updating the project icon, and toggling per-project Marketplace component overrides.

use std::collections::BTreeSet;

use massorca_protocol::methods::agents::PackageState;
use massorca_protocol::methods::extensions::ExtensionState;
use massorca_protocol::methods::projects::{
    Project, ProjectComponentKind, ProjectComponentOverride, ProjectComponentSetParams,
    ProjectFolder, ProjectFolderAddParams, ProjectFolderRemoveParams, ProjectIcon,
    ProjectUpdateParams,
};

use crate::service::{Refusal, SkillsListing, StoreState};

/// A Marketplace component row shown in the Edit Project modal with its per-project override state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectComponentEntry {
    pub kind: ProjectComponentKind,
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
    pub global_enabled: bool,
    pub override_enabled: Option<bool>,
}

impl ProjectComponentEntry {
    /// Whether this component is enabled for the project (explicit override, else global state).
    pub fn effective_enabled(&self) -> bool {
        self.override_enabled.unwrap_or(self.global_enabled)
    }
}

/// Pure form state for the "Edit project" modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectEditForm {
    pub project_id: String,
    pub project_path: String,
    pub original_name: String,
    pub name: String,
    pub original_icon: Option<ProjectIcon>,
    pub icon: Option<ProjectIcon>,
    pub icon_open: bool,
    pub icon_refusal: Option<String>,
    pub folders: Vec<ProjectFolder>,
    pub folders_loading: bool,
    pub folder_path: String,
    pub folder_host_id: Option<String>,
    pub folder_label: String,
    pub folder_busy: bool,
    pub folder_error: Option<String>,
    pub components: Vec<ProjectComponentEntry>,
    pub components_loading: bool,
    pub component_busy: Option<(ProjectComponentKind, String)>,
    pub component_error: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
}

impl ProjectEditForm {
    pub fn new(project: &Project, state: &StoreState) -> Self {
        let components = build_component_entries(state, &[]);
        Self {
            project_id: project.id.clone(),
            project_path: project.path.clone(),
            original_name: project.name.clone(),
            name: project.name.clone(),
            original_icon: project.icon.clone(),
            icon: project.icon.clone(),
            icon_open: false,
            icon_refusal: None,
            folders: Vec::new(),
            folders_loading: true,
            folder_path: String::new(),
            folder_host_id: None,
            folder_label: String::new(),
            folder_busy: false,
            folder_error: None,
            components,
            components_loading: true,
            component_busy: None,
            component_error: None,
            busy: false,
            error: None,
        }
    }

    pub fn can_submit(&self) -> bool {
        !self.busy && !self.name.trim().is_empty()
    }

    pub fn has_pending_profile_changes(&self) -> bool {
        self.name.trim() != self.original_name || self.icon != self.original_icon
    }

    /// Builds `project.update` params when name or icon changed; returns `None` when nothing changed.
    pub fn update_params(&self) -> Option<ProjectUpdateParams> {
        if !self.can_submit() {
            return None;
        }
        let trimmed_name = self.name.trim();
        let name = (trimmed_name != self.original_name).then(|| trimmed_name.to_owned());
        let icon = (self.icon != self.original_icon).then(|| self.icon.clone());
        if name.is_none() && icon.is_none() {
            return None;
        }
        Some(ProjectUpdateParams {
            project: self.project_id.clone(),
            name,
            icon,
            refresh_icon: false,
        })
    }

    pub fn begin_save(&mut self) {
        self.busy = true;
        self.error = None;
    }

    pub fn finish_save_ok(&mut self, updated: &Project) {
        self.busy = false;
        self.error = None;
        self.original_name = updated.name.clone();
        self.name = updated.name.clone();
        self.original_icon = updated.icon.clone();
        self.icon = updated.icon.clone();
    }

    pub fn finish_save_err(&mut self, refusal: &Refusal) {
        self.busy = false;
        self.error = Some(refusal.message());
    }

    pub fn choose_icon(&mut self, icon: Option<ProjectIcon>) {
        self.icon = icon;
        self.icon_open = false;
        self.icon_refusal = None;
    }

    pub fn set_icon_open(&mut self, open: bool) {
        self.icon_open = open;
    }

    pub fn refuse_icon(&mut self, reason: String) {
        self.icon_refusal = Some(reason);
    }

    pub fn can_add_folder(&self) -> bool {
        !self.folder_busy && !self.folder_path.trim().is_empty()
    }

    pub fn add_folder_params(&self) -> Option<ProjectFolderAddParams> {
        self.can_add_folder().then(|| ProjectFolderAddParams {
            project: self.project_id.clone(),
            path: self.folder_path.trim().to_owned(),
            host_id: self.folder_host_id.clone(),
            label: (!self.folder_label.trim().is_empty())
                .then(|| self.folder_label.trim().to_owned()),
        })
    }

    pub fn remove_folder_params(&self, folder_id: &str) -> ProjectFolderRemoveParams {
        ProjectFolderRemoveParams {
            project: self.project_id.clone(),
            folder_id: folder_id.to_owned(),
        }
    }

    pub fn apply_folders(&mut self, folders: Vec<ProjectFolder>) {
        self.folders = folders;
        self.folders_loading = false;
        self.folder_busy = false;
        self.folder_error = None;
    }

    pub fn apply_folder_added(&mut self, folder: ProjectFolder) {
        self.folders.push(folder);
        self.folder_path.clear();
        self.folder_label.clear();
        self.folder_busy = false;
        self.folder_error = None;
    }

    pub fn apply_overrides(&mut self, state: &StoreState, overrides: &[ProjectComponentOverride]) {
        self.components = build_component_entries(state, overrides);
        self.components_loading = false;
        self.component_busy = None;
        self.component_error = None;
    }

    pub fn set_component_params(
        &self,
        kind: ProjectComponentKind,
        component_id: &str,
        enabled: bool,
    ) -> ProjectComponentSetParams {
        ProjectComponentSetParams {
            project: self.project_id.clone(),
            kind,
            component_id: component_id.to_owned(),
            enabled,
        }
    }

    pub fn apply_component_override(&mut self, updated: &ProjectComponentOverride) {
        self.component_busy = None;
        self.component_error = None;
        if let Some(entry) = self
            .components
            .iter_mut()
            .find(|item| item.kind == updated.kind && item.id == updated.component_id)
        {
            entry.override_enabled = Some(updated.enabled);
        }
    }
}

/// Builds the full list of Marketplace components (plugins, MCPs, skills, agents) with per-project overrides.
pub fn build_component_entries(
    state: &StoreState,
    overrides: &[ProjectComponentOverride],
) -> Vec<ProjectComponentEntry> {
    let mut entries = Vec::new();
    let find_override = |kind: ProjectComponentKind, id: &str| {
        overrides
            .iter()
            .find(|ov| ov.kind == kind && ov.component_id == id)
            .map(|ov| ov.enabled)
    };

    if let Some(ext_read) = &state.extensions {
        if let Ok(installed) = &ext_read.installed {
            for item in installed {
                entries.push(ProjectComponentEntry {
                    kind: ProjectComponentKind::Plugin,
                    id: item.id.clone(),
                    label: item.name.clone(),
                    detail: Some(item.id.clone()),
                    global_enabled: item.state == ExtensionState::Enabled,
                    override_enabled: find_override(ProjectComponentKind::Plugin, &item.id),
                });
            }
        }

        let mut seen_mcps = BTreeSet::new();
        for owner in &ext_read.history.points.owners {
            for mcp_id in &owner.mcp_servers {
                if seen_mcps.insert(mcp_id.clone()) {
                    let label = short_component_id(mcp_id).to_owned();
                    entries.push(ProjectComponentEntry {
                        kind: ProjectComponentKind::Mcp,
                        id: mcp_id.clone(),
                        label,
                        detail: Some(owner.owner.clone()),
                        global_enabled: true,
                        override_enabled: find_override(ProjectComponentKind::Mcp, mcp_id),
                    });
                }
            }
        }
    }

    let mut seen_skills = BTreeSet::new();
    if let Some(skills_read) = state.skills.get(&None)
        && let SkillsListing::Found(discovery) = &skills_read.listing
    {
        for skill in &discovery.skills {
            if seen_skills.insert(skill.id.clone()) {
                entries.push(ProjectComponentEntry {
                    kind: ProjectComponentKind::Skill,
                    id: skill.id.clone(),
                    label: skill.name.clone(),
                    detail: Some(skill.source_label.clone()),
                    global_enabled: true,
                    override_enabled: find_override(ProjectComponentKind::Skill, &skill.id),
                });
            }
        }
    }
    if let Some(ext_read) = &state.extensions {
        for owner in &ext_read.history.points.owners {
            for skill_id in &owner.skills {
                if seen_skills.insert(skill_id.clone()) {
                    entries.push(ProjectComponentEntry {
                        kind: ProjectComponentKind::Skill,
                        id: skill_id.clone(),
                        label: short_component_id(skill_id).to_owned(),
                        detail: Some(owner.owner.clone()),
                        global_enabled: true,
                        override_enabled: find_override(ProjectComponentKind::Skill, skill_id),
                    });
                }
            }
        }
    }

    let mut seen_agents = BTreeSet::new();
    for kind in &state.declared_agent_kinds {
        if seen_agents.insert(kind.id.clone()) {
            entries.push(ProjectComponentEntry {
                kind: ProjectComponentKind::Agent,
                id: kind.id.clone(),
                label: kind.name.clone(),
                detail: kind.package.id.clone(),
                global_enabled: kind.package.state != PackageState::Disabled,
                override_enabled: find_override(ProjectComponentKind::Agent, &kind.id),
            });
        }
    }
    if let Some(ext_read) = &state.extensions {
        for owner in &ext_read.history.points.owners {
            for subagent_id in &owner.subagents {
                if seen_agents.insert(subagent_id.clone()) {
                    entries.push(ProjectComponentEntry {
                        kind: ProjectComponentKind::Agent,
                        id: subagent_id.clone(),
                        label: short_component_id(subagent_id).to_owned(),
                        detail: Some(format!("Subagent ({})", owner.owner)),
                        global_enabled: true,
                        override_enabled: find_override(ProjectComponentKind::Agent, subagent_id),
                    });
                }
            }
        }
    }

    for ov in overrides {
        if !entries
            .iter()
            .any(|entry| entry.kind == ov.kind && entry.id == ov.component_id)
        {
            entries.push(ProjectComponentEntry {
                kind: ov.kind,
                id: ov.component_id.clone(),
                label: short_component_id(&ov.component_id).to_owned(),
                detail: None,
                global_enabled: true,
                override_enabled: Some(ov.enabled),
            });
        }
    }

    entries
}

fn short_component_id(key: &str) -> &str {
    key.split_once('/').map_or(key, |(_, short)| short)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::fixtures::{agent_kind, project};
    use crate::service::{ExtensionHistory, ExtensionsRead, SkillsRead};
    use massorca_protocol::methods::extension_points::{ExtensionPointOwner, ExtensionPointsList};
    use massorca_protocol::methods::extensions::{
        ExtensionItem, Listing, Risk, RiskLevel, UninstallEffects,
    };
    use massorca_protocol::methods::skills::{DiscoveredSkill, SkillDiscovery, SkillSourceKind};

    fn sample_extension(id: &str, state: ExtensionState) -> ExtensionItem {
        ExtensionItem {
            id: id.to_owned(),
            name: format!("Name {id}"),
            description: "desc".to_owned(),
            version: "1.0.0".to_owned(),
            publisher: "acme".to_owned(),
            state,
            installed: None,
            listing: Listing {
                logo: None,
                category: "extensions".to_owned(),
                developer: None,
                mention: None,
                banner: None,
                connections: Vec::new(),
                website: None,
                privacy: None,
                terms: None,
            },
            permissions: Vec::new(),
            risk: Risk {
                level: RiskLevel::Low,
                reasons: Vec::new(),
            },
            readme: None,
            agents: Vec::new(),
            programs: Vec::new(),
            detected: None,
            settings: Vec::new(),
            uninstall: UninstallEffects {
                package_files: true,
                storage: false,
                settings: Vec::new(),
                secret_names: Vec::new(),
                secrets_unscoped: false,
                connections: Vec::new(),
                cli_binaries: Vec::new(),
                offered_agent_homes: Vec::new(),
            },
            problem: None,
        }
    }

    #[test]
    fn update_params_only_send_changed_fields() {
        let proj = project("p1", "alpha");
        let mut form = ProjectEditForm::new(&proj, &StoreState::default());
        assert_eq!(form.update_params(), None);

        form.name = "  beta  ".to_owned();
        let params = form.update_params().expect("name changed");
        assert_eq!(params.name.as_deref(), Some("beta"));
        assert_eq!(params.icon, None);

        form.choose_icon(Some(ProjectIcon::Lucide {
            name: "star".to_owned(),
            color: None,
        }));
        let both = form.update_params().expect("both changed");
        assert_eq!(both.name.as_deref(), Some("beta"));
        assert!(both.icon.is_some());
    }

    #[test]
    fn build_component_entries_merges_plugins_mcps_skills_agents_and_overrides() {
        let mut state = StoreState {
            declared_agent_kinds: vec![agent_kind("claude", "Claude Code", PackageState::Enabled)],
            extensions: Some(ExtensionsRead {
                number: 1,
                installed: Ok(vec![sample_extension("acme.demo", ExtensionState::Enabled)]),
                catalogue: Ok(Vec::new()),
                history: ExtensionHistory {
                    rollback_offered: false,
                    log_offered: false,
                    runs: Default::default(),
                    points: ExtensionPointsList {
                        owners: vec![ExtensionPointOwner {
                            owner: "ext:acme.demo".to_owned(),
                            mcp_servers: vec!["acme.demo/srv".to_owned()],
                            subagents: vec!["acme.demo/auditor".to_owned()],
                            ..Default::default()
                        }],
                        problems: Vec::new(),
                    },
                },
            }),
            ..Default::default()
        };
        state.skills.insert(
            None,
            SkillsRead {
                host: None,
                request: 1,
                listing: SkillsListing::Found(SkillDiscovery {
                    skills: vec![DiscoveredSkill {
                        id: "home:review".to_owned(),
                        name: "review".to_owned(),
                        description: None,
                        providers: Vec::new(),
                        source_kind: SkillSourceKind::Home,
                        source_label: "Home".to_owned(),
                        root_path: None,
                        root_paths: Vec::new(),
                        directory_path: None,
                        skill_file_path: None,
                        installed: true,
                        updated_at: None,
                        disable_slash_command: false,
                    }],
                    sources: Vec::new(),
                    scanned_at: 1,
                }),
            },
        );

        let overrides = vec![ProjectComponentOverride {
            project_id: "p1".to_owned(),
            kind: ProjectComponentKind::Mcp,
            component_id: "acme.demo/srv".to_owned(),
            enabled: false,
            updated_at_ms: 50,
        }];
        let entries = build_component_entries(&state, &overrides);
        assert_eq!(entries.len(), 5);
        let mcp = entries
            .iter()
            .find(|e| e.kind == ProjectComponentKind::Mcp)
            .expect("mcp");
        assert!(!mcp.effective_enabled());
        let plugin = entries
            .iter()
            .find(|e| e.kind == ProjectComponentKind::Plugin)
            .expect("plugin");
        assert!(plugin.effective_enabled());
    }
}
