//! The skills agent tools keep on this host, as the Skills section lists them (SKL-01): one row per skill,
//! however many folders hold it, and each root with why it was or was not read.

use std::collections::BTreeSet;

use massorca_protocol::methods::skill_delete::{
    SkillDeleteBlockReason, SkillDeleteStatus, SkillTrashEntry, SkillsDeletePreviewResult,
    SkillsDeleteResult,
};
use massorca_protocol::methods::skills::{
    DiscoveredSkill, SkillDiscovery, SkillProvider, SkillSource, SkillSourceKind, SkipReason,
};

/// One skill as a row of the Skills section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillRow {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    /// The agents whose folders hold the skill, as their labels, in the order the service lists them.
    pub agents: Vec<&'static str>,
    /// The label of the root the skill was read from.
    pub source: String,
    /// Whether MassOrca may place this skill: only a skill in an agent tool's home folder is copied.
    pub placeable: bool,
    /// Whether a copy of the skill is installed in an agent folder.
    pub installed: bool,
}

/// One root a scan read or skipped, as the per-root report lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootRow {
    pub label: String,
    /// The agents that read the root, as their labels.
    pub agents: Vec<&'static str>,
    /// Home, Workspace, Bundled or Plugin; None for a kind a newer service sends.
    pub kind: Option<&'static str>,
    pub exists: bool,
    /// Why the root was not read in full; None when it was read.
    pub skip_reason: Option<&'static str>,
}

/// A trashed skill row for the Trash drawer in Marketplace > Skills (SKL-14).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashRow {
    pub trash_id: String,
    pub name: String,
    pub source_label: String,
    pub kind_label: Option<&'static str>,
    pub original_path: String,
    pub deleted_at: i64,
}

/// Skill IDs from a discovery scan whose source kind allows safe deletion (`Home` or `Repo`).
pub fn deletable_skill_ids(discovery: &SkillDiscovery) -> BTreeSet<String> {
    discovery
        .skills
        .iter()
        .filter(|s| matches!(s.source_kind, SkillSourceKind::Home | SkillSourceKind::Repo))
        .map(|s| s.id.clone())
        .collect()
}

/// Plain-English explanation for why the server blocked a skill from deletion.
pub fn delete_block_reason_text(reason: SkillDeleteBlockReason) -> &'static str {
    match reason {
        SkillDeleteBlockReason::NotFound => "This skill was not found on disk anymore.",
        SkillDeleteBlockReason::Bundled => "Built-in MassOrca skills cannot be deleted here.",
        SkillDeleteBlockReason::Plugin => "Plugin skills are managed by their extension package.",
        SkillDeleteBlockReason::Symlink => "Linked skill folders cannot be deleted automatically.",
        SkillDeleteBlockReason::OutsideRoots => "This path is outside allowed skill folders.",
        SkillDeleteBlockReason::Unreadable => "This skill folder could not be read safely.",
        SkillDeleteBlockReason::Unknown => "This skill cannot be deleted by this build.",
    }
}

/// One-sentence prompt in the delete confirmation dialog.
pub fn delete_review_sentence(name: &str, preview: Option<&SkillsDeletePreviewResult>) -> String {
    match preview {
        None => format!("Checking what deleting {name} will affect."),
        Some(p) if p.guard_token.is_some() && p.entries.iter().any(|e| e.eligible) => {
            format!("Move {name} to MassOrca trash? You can restore it from Trash later.")
        }
        Some(_) => format!("{name} cannot be moved to trash."),
    }
}

/// Exact server-planned paths (or block reasons) shown inside the delete confirmation dialog.
pub fn delete_plan_lines(preview: &SkillsDeletePreviewResult) -> Vec<String> {
    preview
        .entries
        .iter()
        .map(|e| {
            if e.eligible {
                match (e.source_kind.and_then(kind_label), e.path.as_deref()) {
                    (Some(kind), Some(path)) => format!("{kind}: {path}"),
                    (None, Some(path)) => path.to_owned(),
                    (_, None) => e.skill_id.clone(),
                }
            } else {
                let label = if e.name.is_empty() {
                    &e.skill_id
                } else {
                    &e.name
                };
                let reason = e
                    .block_reason
                    .map(delete_block_reason_text)
                    .unwrap_or("Blocked by the server.");
                format!("{label}: {reason}")
            }
        })
        .collect()
}

/// Guard line shown in the delete confirmation dialog when the server issued a `guard_token`.
pub fn delete_guard_line(preview: &SkillsDeletePreviewResult) -> Option<String> {
    preview
        .guard_token
        .as_deref()
        .map(|t| format!("Guard: {t}"))
}

/// User-facing status after `skills.delete`, or error text when nothing was moved to trash.
pub fn delete_result_sentence(name: &str, result: &SkillsDeleteResult) -> Result<String, String> {
    if result
        .entries
        .iter()
        .any(|e| e.status == SkillDeleteStatus::Deleted)
    {
        return Ok(format!("Moved {name} to trash."));
    }
    if let Some(err) = result.entries.iter().find_map(|e| e.error.as_deref()) {
        return Err(err.to_owned());
    }
    if let Some(reason) = result.entries.iter().find_map(|e| e.block_reason) {
        return Err(delete_block_reason_text(reason).to_owned());
    }
    Err(format!("Could not move {name} to trash."))
}

/// Trashed skills sorted newest deletion first, then by name ignoring case.
pub fn trash_rows(entries: &[SkillTrashEntry]) -> Vec<TrashRow> {
    let mut rows: Vec<TrashRow> = entries
        .iter()
        .map(|e| TrashRow {
            trash_id: e.trash_id.clone(),
            name: e.name.clone(),
            source_label: e.source_label.clone(),
            kind_label: kind_label(e.source_kind),
            original_path: e.original_path.clone(),
            deleted_at: e.deleted_at,
        })
        .collect();
    rows.sort_by(|a, b| {
        b.deleted_at
            .cmp(&a.deleted_at)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.trash_id.cmp(&b.trash_id))
    });
    rows
}

/// One-sentence prompt in the manual purge confirmation dialog.
pub fn purge_review_sentence(label: &str, count: usize, all: bool) -> String {
    if all {
        format!("Permanently delete all {count} trashed skills? This cannot be undone.")
    } else {
        format!("Permanently delete {label} from trash? This cannot be undone.")
    }
}

/// User-facing status after `skills.trash.purge`.
pub fn purge_result_sentence(purged: usize, failed: usize) -> Result<String, String> {
    match (purged, failed) {
        (0, f) if f > 0 => Err("Could not purge from trash.".to_owned()),
        (p, f) if f > 0 => Err(format!("Purged {p}, {f} failed.")),
        (1, 0) => Ok("Permanently deleted 1 trashed skill.".to_owned()),
        (p, 0) => Ok(format!("Permanently deleted {p} trashed skills.")),
        _ => unreachable!(),
    }
}

/// The rows of a discovery, sorted by name ignoring case, then by id.
pub fn skill_rows(discovery: &SkillDiscovery) -> Vec<SkillRow> {
    let mut rows: Vec<SkillRow> = discovery.skills.iter().map(skill_row).collect();
    rows.sort_by_cached_key(|row| (row.name.to_lowercase(), row.id.clone()));
    rows
}

fn skill_row(skill: &DiscoveredSkill) -> SkillRow {
    SkillRow {
        id: skill.id.clone(),
        name: skill.name.clone(),
        description: skill.description.clone(),
        agents: agent_labels(&skill.providers),
        source: skill.source_label.clone(),
        placeable: skill.source_kind == SkillSourceKind::Home,
        installed: skill.installed,
    }
}

/// The roots of a discovery, in the order the service lists them.
pub fn root_rows(discovery: &SkillDiscovery) -> Vec<RootRow> {
    discovery.sources.iter().map(root_row).collect()
}

fn root_row(source: &SkillSource) -> RootRow {
    RootRow {
        label: source.label.clone(),
        agents: agent_labels(&source.providers),
        kind: kind_label(source.source_kind),
        exists: source.exists,
        skip_reason: source.skipped_reason.map(skip_label),
    }
}

/// The rows whose name or description contains the query, ignoring case and surrounding spaces.
/// An empty query keeps every row.
pub fn search_skills<'a>(rows: &'a [SkillRow], query: &str) -> Vec<&'a SkillRow> {
    let query = query.trim().to_lowercase();
    rows.iter()
        .filter(|row| {
            query.is_empty()
                || row.name.to_lowercase().contains(&query)
                || row
                    .description
                    .as_deref()
                    .is_some_and(|text| text.to_lowercase().contains(&query))
        })
        .collect()
}

/// "1 skill", or "3 skills".
pub fn skill_count_line(count: usize) -> String {
    if count == 1 {
        "1 skill".to_owned()
    } else {
        format!("{count} skills")
    }
}

/// The labels of the agents this build knows, each once, in the order the service lists them.
fn agent_labels(providers: &[SkillProvider]) -> Vec<&'static str> {
    let mut labels: Vec<&'static str> = Vec::new();
    for provider in providers {
        let label = match provider {
            SkillProvider::Codex => "Codex",
            SkillProvider::Claude => "Claude",
            SkillProvider::AgentSkills => "Agent Skills",
            SkillProvider::Unknown => continue,
        };
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    labels
}

fn kind_label(kind: SkillSourceKind) -> Option<&'static str> {
    match kind {
        SkillSourceKind::Home => Some("Home"),
        SkillSourceKind::Repo => Some("Workspace"),
        SkillSourceKind::Bundled => Some("Bundled"),
        SkillSourceKind::Plugin => Some("Plugin"),
        SkillSourceKind::Unknown => None,
    }
}

/// The words pv96's Skills page uses for a root it did not read; a truncated root has no pv96 words yet.
fn skip_label(reason: SkipReason) -> &'static str {
    match reason {
        SkipReason::Missing => "Folder not found",
        SkipReason::Truncated => "Scan stopped early",
        SkipReason::Unreadable | SkipReason::Unknown => "Not scanned",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(
        id: &str,
        name: &str,
        description: Option<&str>,
        providers: &[SkillProvider],
        source: &str,
    ) -> DiscoveredSkill {
        DiscoveredSkill {
            id: id.to_owned(),
            name: name.to_owned(),
            description: description.map(str::to_owned),
            providers: providers.to_vec(),
            source_label: source.to_owned(),
            ..crate::service::fixtures::base_discovered_skill()
        }
    }

    fn root(
        label: &str,
        kind: SkillSourceKind,
        providers: &[SkillProvider],
        exists: bool,
        skipped: Option<SkipReason>,
    ) -> SkillSource {
        SkillSource {
            id: label.to_owned(),
            label: label.to_owned(),
            source_kind: kind,
            providers: providers.to_vec(),
            exists,
            skipped_reason: skipped,
            ..crate::service::fixtures::base_skill_source()
        }
    }

    fn discovery(skills: Vec<DiscoveredSkill>, sources: Vec<SkillSource>) -> SkillDiscovery {
        SkillDiscovery {
            skills,
            sources,
            ..crate::service::fixtures::base_skill_discovery()
        }
    }

    #[test]
    fn skills_are_listed_by_name_ignoring_case_with_their_agents_and_source() {
        let found = discovery(
            vec![
                skill(
                    "b",
                    "release-notes",
                    Some("Writes notes"),
                    &[SkillProvider::Claude, SkillProvider::Codex],
                    "Claude home",
                ),
                skill(
                    "a",
                    "Changelog",
                    None,
                    &[SkillProvider::AgentSkills],
                    "Shared folder",
                ),
            ],
            Vec::new(),
        );
        let rows = skill_rows(&found);
        let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, ["Changelog", "release-notes"]);
        assert_eq!(rows[0].agents, ["Agent Skills"]);
        assert_eq!(rows[1].agents, ["Claude", "Codex"]);
        assert_eq!(rows[1].source, "Claude home");
        assert_eq!(rows[1].description.as_deref(), Some("Writes notes"));
        assert_eq!(rows[0].description, None);
        assert!(rows[0].installed);
    }

    #[test]
    fn a_provider_or_kind_from_a_newer_service_is_left_out_rather_than_shown_raw() {
        let found = discovery(
            vec![skill(
                "a",
                "x",
                None,
                &[SkillProvider::Unknown, SkillProvider::Codex],
                "Home",
            )],
            vec![root(
                "Home",
                SkillSourceKind::Unknown,
                &[SkillProvider::Unknown],
                true,
                None,
            )],
        );
        assert_eq!(skill_rows(&found)[0].agents, ["Codex"]);
        let roots = root_rows(&found);
        assert_eq!(roots[0].kind, None);
        assert!(roots[0].agents.is_empty());
    }

    #[test]
    fn each_root_reports_its_agents_kind_existence_and_why_it_was_not_read() {
        let found = discovery(
            Vec::new(),
            vec![
                root(
                    "Claude home",
                    SkillSourceKind::Home,
                    &[SkillProvider::Claude],
                    true,
                    None,
                ),
                root(
                    "Project",
                    SkillSourceKind::Repo,
                    &[SkillProvider::AgentSkills],
                    true,
                    Some(SkipReason::Truncated),
                ),
                root(
                    "Codex home",
                    SkillSourceKind::Home,
                    &[SkillProvider::Codex],
                    false,
                    Some(SkipReason::Missing),
                ),
                root(
                    "Plugin cache",
                    SkillSourceKind::Plugin,
                    &[],
                    true,
                    Some(SkipReason::Unreadable),
                ),
            ],
        );
        let roots = root_rows(&found);
        assert_eq!(
            roots[0],
            RootRow {
                label: "Claude home".to_owned(),
                agents: vec!["Claude"],
                kind: Some("Home"),
                exists: true,
                skip_reason: None,
            }
        );
        assert_eq!(roots[1].kind, Some("Workspace"));
        assert_eq!(roots[1].skip_reason, Some("Scan stopped early"));
        assert!(!roots[2].exists);
        assert_eq!(roots[2].skip_reason, Some("Folder not found"));
        assert_eq!(roots[3].kind, Some("Plugin"));
        assert_eq!(roots[3].skip_reason, Some("Not scanned"));
    }

    #[test]
    fn the_search_matches_names_and_descriptions_ignoring_case_and_empty_keeps_every_row() {
        let found = discovery(
            vec![
                skill("a", "Changelog", None, &[], "Home"),
                skill("b", "notes", Some("Writes a CHANGELOG entry"), &[], "Home"),
            ],
            Vec::new(),
        );
        let rows = skill_rows(&found);
        assert_eq!(search_skills(&rows, "  changelog ").len(), 2);
        assert_eq!(search_skills(&rows, "").len(), 2);
        assert_eq!(search_skills(&rows, "entry")[0].name, "notes");
        assert!(search_skills(&rows, "missing").is_empty());
    }

    #[test]
    fn the_count_line_says_skill_or_skills() {
        assert_eq!(skill_count_line(0), "0 skills");
        assert_eq!(skill_count_line(1), "1 skill");
        assert_eq!(skill_count_line(3), "3 skills");
    }

    #[test]
    fn only_home_and_repo_skills_are_deletable_and_plan_lines_show_paths_and_guard() {
        let mut repo = skill("r1", "repo-skill", None, &[], "Repo");
        repo.source_kind = SkillSourceKind::Repo;
        let mut bundled = skill("b1", "massorca", None, &[], "Bundled");
        bundled.source_kind = SkillSourceKind::Bundled;
        let mut plugin = skill("p1", "plug", None, &[], "Plugin");
        plugin.source_kind = SkillSourceKind::Plugin;
        let home = skill("h1", "notes", None, &[], "Claude home");
        let ids = deletable_skill_ids(&discovery(vec![home, repo, bundled, plugin], Vec::new()));
        assert_eq!(ids, BTreeSet::from(["h1".to_owned(), "r1".to_owned()]));

        let preview = SkillsDeletePreviewResult {
            entries: vec![
                massorca_protocol::methods::skill_delete::SkillDeletePlanEntry {
                    skill_id: "h1".to_owned(),
                    name: "notes".to_owned(),
                    source_kind: Some(SkillSourceKind::Home),
                    path: Some("/h/.claude/skills/notes".to_owned()),
                    eligible: true,
                    block_reason: None,
                },
            ],
            guard_token: Some("sha256:abc".to_owned()),
        };
        assert_eq!(
            delete_plan_lines(&preview),
            ["Home: /h/.claude/skills/notes"]
        );
        assert_eq!(
            delete_guard_line(&preview).as_deref(),
            Some("Guard: sha256:abc")
        );
        assert!(delete_review_sentence("notes", Some(&preview)).contains("Move notes"));
    }

    #[test]
    fn blocked_preview_and_trash_rows_format_clearly() {
        let blocked = SkillsDeletePreviewResult {
            entries: vec![
                massorca_protocol::methods::skill_delete::SkillDeletePlanEntry {
                    skill_id: "h1".to_owned(),
                    name: "notes".to_owned(),
                    source_kind: Some(SkillSourceKind::Home),
                    path: None,
                    eligible: false,
                    block_reason: Some(SkillDeleteBlockReason::Symlink),
                },
            ],
            guard_token: None,
        };
        assert!(delete_review_sentence("notes", Some(&blocked)).contains("cannot be moved"));
        assert!(delete_plan_lines(&blocked)[0].contains("Linked skill folders"));
        let rows = trash_rows(&[
            SkillTrashEntry {
                trash_id: "t1".to_owned(),
                skill_id: "h1".to_owned(),
                name: "older".to_owned(),
                source_kind: SkillSourceKind::Home,
                source_label: "Claude home".to_owned(),
                original_path: "/h/.claude/skills/older".to_owned(),
                deleted_at: 10,
            },
            SkillTrashEntry {
                trash_id: "t2".to_owned(),
                skill_id: "r1".to_owned(),
                name: "newer".to_owned(),
                source_kind: SkillSourceKind::Repo,
                source_label: "Repo".to_owned(),
                original_path: "/ws/.agents/skills/newer".to_owned(),
                deleted_at: 20,
            },
        ]);
        assert_eq!(rows[0].trash_id, "t2");
        assert_eq!(rows[0].kind_label, Some("Workspace"));
        assert!(purge_review_sentence("newer", 1, false).contains("Permanently delete newer"));
        assert_eq!(
            purge_result_sentence(1, 0),
            Ok("Permanently deleted 1 trashed skill.".to_owned())
        );
    }
}
