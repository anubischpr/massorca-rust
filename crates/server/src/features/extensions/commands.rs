//! The extension commands (decision 0062): one per `extensions/1` method, ids are the CLI paths.

use serde_json::{Value, json};

use crate::commands::CommandDescriptor;

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        command(
            "extension.list",
            "List the installed extensions",
            "extensions.list",
            no_args(),
        ),
        command(
            "extension.show",
            "Show one extension, installed or from the catalogue",
            "extensions.get",
            args(&["id"], json!({ "id": { "type": "string" } })),
        ),
        command(
            "extension.doctor",
            "Show what detection sees for a package's CLIs, and the PATH it searched",
            "extensions.get",
            args(&["id"], json!({ "id": { "type": "string" } })),
        ),
        command(
            "extension.catalogue",
            "List the built-in catalogue",
            "extensions.catalogue",
            no_args(),
        ),
        command(
            "extension.inspect",
            "Review a package before installing it",
            "extensions.inspect",
            args(&["source"], json!({ "source": { "type": "string" } })),
        ),
        command(
            "extension.install",
            "Install a package after its review is accepted",
            "extensions.install",
            args(
                &["source"],
                json!({
                    "source": { "type": "string" },
                    "consent": { "type": "string" },
                    "run_installer": { "type": "boolean" },
                    "sha256": { "type": "string" }
                }),
            ),
        ),
        command(
            "extension.update",
            "Update an installed extension to its source's current package",
            "extensions.update",
            args(
                &["id"],
                json!({
                    "id": { "type": "string" },
                    "consent": { "type": "string" },
                    "sha256": { "type": "string" }
                }),
            ),
        ),
        command(
            "extension.rollback",
            "Roll an extension back to the version its last update replaced",
            "extensions.rollback",
            args(
                &["id"],
                json!({
                    "id": { "type": "string" },
                    "consent": { "type": "string" }
                }),
            ),
        ),
        command(
            "extension.program-update-review",
            "Show what updating a host program or agent CLI would run",
            "extensions.program_update_review",
            args(
                &["id", "program"],
                json!({ "id": { "type": "string" }, "program": { "type": "string" } }),
            ),
        ),
        command(
            "extension.program-update",
            "Update a host program or agent CLI with the reviewed vendor command",
            "extensions.program_update",
            args(
                &["id", "program", "consent"],
                json!({
                    "id": { "type": "string" },
                    "program": { "type": "string" },
                    "consent": { "type": "string" }
                }),
            ),
        ),
        command(
            "extension.check-updates",
            "Check installed host programs and agent CLIs for upstream updates",
            "extensions.program_updates.check",
            args(
                &[],
                json!({
                    "id": { "type": "string" },
                    "refresh": { "type": "boolean" }
                }),
            ),
        ),
        command(
            "extension.reinstall-review",
            "Show what reinstalling a host program a tool package installed would run",
            "extensions.program_reinstall_review",
            args(
                &["id", "program"],
                json!({ "id": { "type": "string" }, "program": { "type": "string" } }),
            ),
        ),
        command(
            "extension.reinstall",
            "Reinstall a host program a tool package installed, with the reviewed vendor commands",
            "extensions.program_reinstall",
            args(
                &["id", "program", "consent"],
                json!({
                    "id": { "type": "string" },
                    "program": { "type": "string" },
                    "consent": { "type": "string" }
                }),
            ),
        ),
        command(
            "extension.points",
            "List what each owner registered on the tool, skill, view, theme and status-rule points",
            "extensions.points",
            no_args(),
        ),
        command(
            "extension.log",
            "Show the recent install, update, rollback and remove runs of an extension",
            "extensions.log",
            args(&["id"], json!({ "id": { "type": "string" } })),
        ),
        command(
            "extension.enable",
            "Enable an installed extension",
            "extensions.set_enabled",
            args(
                &["id"],
                json!({ "id": { "type": "string" }, "enabled": { "const": true } }),
            ),
        ),
        command(
            "extension.disable",
            "Disable an installed extension, keeping its files and data",
            "extensions.set_enabled",
            args(
                &["id"],
                json!({ "id": { "type": "string" }, "enabled": { "const": false } }),
            ),
        ),
        command(
            "extension.remove",
            "Remove an installed extension and its data",
            "extensions.remove",
            args(
                &["id"],
                json!({
                    "id": { "type": "string" },
                    "delete_agent_homes": { "type": "boolean" },
                    "uninstall_cli": { "type": "boolean" }
                }),
            ),
        ),
        command(
            "extension.settings.get",
            "Show settings of an installed extension",
            "extensions.settings.get",
            args(&["id"], json!({ "id": { "type": "string" } })),
        ),
        command(
            "extension.settings.set",
            "Set one setting of an installed extension",
            "extensions.settings.set",
            args(
                &["id", "key", "value"],
                json!({
                    "id": { "type": "string" },
                    "key": { "type": "string" },
                    "value": {}
                }),
            ),
        ),
        // No CLI command: the desktop's item page shows listed images.
        command(
            "extension.asset",
            "Read a listed image of an extension",
            "extensions.asset",
            args(
                &["id", "path"],
                json!({ "id": { "type": "string" }, "path": { "type": "string" } }),
            ),
        ),
        command(
            "extension.git-inspect",
            "Clone and inspect an HTTPS GitHub/Git repository for extension.json or SKILL.md skills",
            "extensions.git_inspect",
            args(&["url"], json!({ "url": { "type": "string" } })),
        ),
        command(
            "extension.git-install-extension",
            "Install a staged extension cloned from a Git repository",
            "extensions.git_install_extension",
            args(
                &["staging_id"],
                json!({
                    "staging_id": { "type": "string" },
                    "consent": { "type": "string" },
                    "run_installer": { "type": "boolean" }
                }),
            ),
        ),
        command(
            "extension.git-install-skills",
            "Place selected skills discovered in a staged Git repository",
            "extensions.git_install_skills",
            args(
                &["staging_id", "skill_ids", "agents"],
                json!({
                    "staging_id": { "type": "string" },
                    "skill_ids": { "type": "array", "items": { "type": "string" } },
                    "agents": { "type": "array", "items": { "type": "string" } }
                }),
            ),
        ),
        command(
            "extension.git-cancel",
            "Discard a staged Git repository checkout and delete its temporary directory",
            "extensions.git_cancel",
            args(
                &["staging_id"],
                json!({ "staging_id": { "type": "string" } }),
            ),
        ),
    ]
}

fn command(id: &str, title: &str, method: &str, args_schema: Value) -> CommandDescriptor {
    CommandDescriptor {
        id: id.to_owned(),
        title: title.to_owned(),
        method: method.to_owned(),
        args_schema,
    }
}

fn no_args() -> Value {
    json!({ "type": "object", "properties": {} })
}

fn args(required: &[&str], properties: Value) -> Value {
    json!({ "type": "object", "required": required, "properties": properties })
}
