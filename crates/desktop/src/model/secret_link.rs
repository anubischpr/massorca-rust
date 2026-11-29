//! The secrets an Add can link its name to (decision 0071, A28): the owner's secrets held in other scopes. A link is made
//! from the entry modal of the receiving scope, and it names the secret it links to, so one value serves every linked
//! scope. Free of GPUI, so the rules test without a window.

use massorca_protocol::methods::projects::Project;
use massorca_protocol::methods::secrets::{SecretEntry, SecretLink};

use super::secret_vault::{day, scope_title};

/// One secret an Add can link to: an owned secret held in another scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkChoice {
    /// The variable name, which the link keeps in the receiving scope.
    pub name: String,
    /// The scope that owns the secret, such as "global" or "project:p2".
    pub owner_scope: String,
    /// The owner's title, such as "Global" or "Project beta".
    pub owner_title: String,
    pub rotated_at_ms: i64,
}

impl LinkChoice {
    /// The line under a choice: its owner, and the day it was last rotated.
    pub fn caption(&self) -> String {
        format!("{} · Rotated {}", self.owner_title, day(self.rotated_at_ms))
    }
}

/// The secrets an Add of `scope` can link to: owned secrets held in other scopes. A `fixed_name` (a request's) keeps only
/// the secrets of that name. Sorted by name, then by owner.
pub fn link_choices(
    entries: &[SecretEntry],
    scope: &str,
    fixed_name: Option<&str>,
    projects: &[Project],
) -> Vec<LinkChoice> {
    let mut choices: Vec<LinkChoice> = entries
        .iter()
        .filter(|entry| !entry.linked && entry.scope != scope)
        .filter(|entry| fixed_name.is_none_or(|name| entry.name == name))
        .map(|entry| LinkChoice {
            name: entry.name.clone(),
            owner_scope: entry.scope.clone(),
            owner_title: scope_title(&entry.scope, projects),
            rotated_at_ms: entry.rotated_at_ms,
        })
        .collect();
    choices.sort_by(|a, b| (&a.name, &a.owner_scope).cmp(&(&b.name, &b.owner_scope)));
    choices
}

/// The link an Add sends for `choice`: `name` in `scope` links to the secret of that name the owner holds.
pub fn link_params(scope: &str, choice: &LinkChoice) -> SecretLink {
    SecretLink {
        scope: scope.to_owned(),
        name: choice.name.clone(),
        from_scope: choice.owner_scope.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::fixtures::{base_secret_entry, project};

    const DAY_MS: i64 = 86_400_000;

    fn owned(scope: &str, name: &str, rotated_day: i64) -> SecretEntry {
        SecretEntry {
            scope: scope.to_owned(),
            name: name.to_owned(),
            owner_scope: scope.to_owned(),
            linked: false,
            rotated_at_ms: rotated_day * DAY_MS,
            ..base_secret_entry()
        }
    }

    #[test]
    fn the_choices_are_owned_secrets_held_in_other_scopes_by_name_then_owner() {
        let entries = vec![
            owned("project:p1", "OPENAI_API_KEY", 3),
            owned("global", "OPENAI_API_KEY", 2),
            owned("project:p2", "OPENAI_API_KEY", 5),
            owned("global", "GITHUB_TOKEN", 1),
            SecretEntry {
                linked: true,
                owner_scope: "global".to_owned(),
                ..owned("project:p3", "OPENAI_API_KEY", 4)
            },
        ];

        let choices = link_choices(
            &entries,
            "project:p1",
            None,
            &[project("p1", "alpha"), project("p2", "beta")],
        );

        let shown: Vec<(&str, &str)> = choices
            .iter()
            .map(|choice| (choice.name.as_str(), choice.owner_scope.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("GITHUB_TOKEN", "global"),
                ("OPENAI_API_KEY", "global"),
                ("OPENAI_API_KEY", "project:p2"),
            ],
            "a link of this scope, and the scope itself, are not offered"
        );
    }

    #[test]
    fn a_fixed_name_offers_only_the_secrets_of_that_name() {
        let entries = vec![
            owned("global", "OPENAI_API_KEY", 2),
            owned("global", "GITHUB_TOKEN", 1),
        ];

        let choices = link_choices(&entries, "project:p1", Some("OPENAI_API_KEY"), &[]);

        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0].name, "OPENAI_API_KEY");
    }

    #[test]
    fn a_choice_is_captioned_with_its_owner_and_the_day_it_was_rotated() {
        let choice = LinkChoice {
            name: "OPENAI_API_KEY".to_owned(),
            owner_scope: "global".to_owned(),
            owner_title: "Global".to_owned(),
            rotated_at_ms: 2 * DAY_MS,
        };

        assert_eq!(choice.caption(), "Global · Rotated 3 Jan 1970");
    }

    #[test]
    fn the_link_names_the_receiving_scope_the_name_and_the_owner_scope() {
        let choice = LinkChoice {
            name: "OPENAI_API_KEY".to_owned(),
            owner_scope: "global".to_owned(),
            owner_title: "Global".to_owned(),
            rotated_at_ms: 0,
        };

        assert_eq!(
            link_params("project:p1", &choice),
            SecretLink {
                scope: "project:p1".to_owned(),
                name: "OPENAI_API_KEY".to_owned(),
                from_scope: "global".to_owned(),
            }
        );
    }
}
