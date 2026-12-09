//! A bot form's Skills chips (D-AG-33): the skills it keeps, and those the host discovered that it can still add.

use std::path::Path;

use massorca_protocol::methods::skills::{DiscoveredSkill, SkillDiscovery};
use massorca_protocol::methods::teams::MAX_BOT_SKILLS;

/// Why the Skills picker offers nothing to add.
pub const NO_SKILLS_FOUND: &str = "No skills found on this host. Add them in Marketplace > Skills.";
/// Why the Skills picker is off once a bot keeps the most skills it may.
pub const SKILLS_FULL: &str = "A bot keeps at most 50 skills.";

/// One discovered skill offered by the bot skills picker, with optional metadata for search and display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillOption {
    pub name: String,
    pub description: Option<String>,
    pub source: Option<String>,
}

/// True when `skill` represents a blank entry or an internal helper folder starting with `_` (such as `_shared`).
fn is_internal_helper_skill(skill: &DiscoveredSkill) -> bool {
    let name = skill.name.trim();
    if name.is_empty() || name.starts_with('_') {
        return true;
    }
    if let Some(dir) = skill.directory_path.as_deref()
        && Path::new(dir)
            .file_name()
            .and_then(|folder| folder.to_str())
            .is_some_and(|folder| folder.starts_with('_'))
    {
        return true;
    }
    false
}

/// The discovered skills a host offers for bots, excluding internal helper folders (`_*`), sorted and deduplicated by name.
pub fn discovered_skill_options(discovery: &SkillDiscovery) -> Vec<SkillOption> {
    let mut options: Vec<SkillOption> = Vec::new();
    for skill in &discovery.skills {
        if is_internal_helper_skill(skill) {
            continue;
        }
        let name = skill.name.trim().to_owned();
        let description = skill
            .description
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned);
        let source =
            (!skill.source_label.trim().is_empty()).then(|| skill.source_label.trim().to_owned());
        if let Some(existing) = options.iter_mut().find(|opt| opt.name == name) {
            if existing.description.is_none() {
                existing.description = description;
            }
            if existing.source.is_none() {
                existing.source = source;
            }
        } else {
            options.push(SkillOption {
                name,
                description,
                source,
            });
        }
    }
    options.sort_by_key(|option| option.name.to_lowercase());
    options
}

/// The names of the skills a host discovered, each once, sorted, excluding internal helper folders (`_*`).
pub fn discovered_skill_names(discovery: &SkillDiscovery) -> Vec<String> {
    discovered_skill_options(discovery)
        .into_iter()
        .map(|option| option.name)
        .collect()
}

/// The discovered skills the bot does not keep yet, in the order given.
pub fn skills_to_add(discovered: &[String], chosen: &[String]) -> Vec<String> {
    discovered
        .iter()
        .filter(|name| !chosen.contains(name))
        .cloned()
        .collect()
}

/// The discovered skill options the bot does not keep yet, in the order given.
pub fn available_skill_options(discovered: &[SkillOption], chosen: &[String]) -> Vec<SkillOption> {
    discovered
        .iter()
        .filter(|option| !chosen.contains(&option.name))
        .cloned()
        .collect()
}

/// Filters skill options case-insensitively by name, description, or source label.
pub fn filter_skill_options<'a>(options: &'a [SkillOption], query: &str) -> Vec<&'a SkillOption> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return options.iter().collect();
    }
    options
        .iter()
        .filter(|option| {
            option.name.to_lowercase().contains(&needle)
                || option
                    .description
                    .as_deref()
                    .is_some_and(|desc| desc.to_lowercase().contains(&needle))
                || option
                    .source
                    .as_deref()
                    .is_some_and(|src| src.to_lowercase().contains(&needle))
        })
        .collect()
}

/// `chosen` with `skill` added at the end; a repeat, a blank, or a full list changes nothing.
pub fn with_skill(chosen: &[String], skill: &str) -> Vec<String> {
    let mut kept = chosen.to_vec();
    let skill = skill.trim();
    if !skill.is_empty() && !kept.iter().any(|name| name == skill) && kept.len() < MAX_BOT_SKILLS {
        kept.push(skill.to_owned());
    }
    kept
}

/// `chosen` without `skill`.
pub fn without_skill(chosen: &[String], skill: &str) -> Vec<String> {
    chosen
        .iter()
        .filter(|name| *name != skill)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::skills::{DiscoveredSkill, SkillSourceKind};

    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    fn skill(name: &str) -> DiscoveredSkill {
        DiscoveredSkill {
            id: name.to_owned(),
            name: name.to_owned(),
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
        }
    }

    #[test]
    fn discovered_names_are_sorted_once_without_blanks() {
        let discovery = SkillDiscovery {
            skills: vec![
                skill("review"),
                skill("Deploy"),
                skill(" "),
                skill("review"),
            ],
            sources: Vec::new(),
            scanned_at: 0,
        };
        assert_eq!(
            discovered_skill_names(&discovery),
            names(&["Deploy", "review"])
        );
    }

    #[test]
    fn the_picker_offers_only_skills_the_bot_does_not_keep() {
        let discovered = names(&["deploy", "notes", "review"]);
        assert_eq!(
            skills_to_add(&discovered, &names(&["review"])),
            names(&["deploy", "notes"])
        );
    }

    #[test]
    fn a_skill_is_added_once_at_the_end_and_removed_by_name() {
        let chosen = with_skill(&names(&["review"]), " deploy ");
        assert_eq!(chosen, names(&["review", "deploy"]));
        assert_eq!(with_skill(&chosen, "review"), chosen);
        assert_eq!(without_skill(&chosen, "review"), names(&["deploy"]));
    }

    #[test]
    fn a_full_list_takes_no_more_skills() {
        let full: Vec<String> = (0..MAX_BOT_SKILLS).map(|n| format!("skill-{n}")).collect();
        assert_eq!(with_skill(&full, "one-more"), full);
    }

    #[test]
    fn internal_helper_folders_starting_with_underscore_are_excluded() {
        let mut helper_dir = skill("helper");
        helper_dir.directory_path = Some("/home/user/.agents/skills/_shared".to_owned());
        let discovery = SkillDiscovery {
            skills: vec![
                skill("review"),
                skill("_shared"),
                skill(" _internal "),
                helper_dir,
                skill("deploy"),
            ],
            sources: Vec::new(),
            scanned_at: 0,
        };
        assert_eq!(
            discovered_skill_names(&discovery),
            names(&["deploy", "review"])
        );
    }

    #[test]
    fn options_filter_case_insensitively_by_name_description_and_source() {
        let mut review = skill("review");
        review.description = Some("Audit PR diffs".to_owned());
        review.source_label = "Claude home".to_owned();
        let mut deploy = skill("Deploy");
        deploy.description = Some("Ship release".to_owned());
        deploy.source_label = "Workspace".to_owned();
        let discovery = SkillDiscovery {
            skills: vec![review, deploy],
            sources: Vec::new(),
            scanned_at: 0,
        };
        let options = discovered_skill_options(&discovery);
        assert_eq!(filter_skill_options(&options, "DEP").len(), 1);
        assert_eq!(filter_skill_options(&options, "audit pr")[0].name, "review");
        assert_eq!(
            filter_skill_options(&options, "workspace")[0].name,
            "Deploy"
        );
        assert!(filter_skill_options(&options, "missing").is_empty());
    }
}
