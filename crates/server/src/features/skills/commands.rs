//! The skill commands: `skills installed` and `skills roots` (SKL-01), and placing skills for agent tools (SKL-02), in the
//! home folder or one workspace (decision 0150).

use serde_json::{Value, json};

use crate::commands::CommandDescriptor;

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        command(
            "skills.installed",
            "List the installed skills this host finds",
            "skills.discover",
            discover_args(),
        ),
        command(
            "skills.roots",
            "List the skill roots this host reads, and why one was skipped",
            "skills.discover",
            discover_args(),
        ),
        command(
            "skills.preview",
            "Show what placing a skill for agent tools would do",
            "skills.place-preview",
            place_args(),
        ),
        command(
            "skills.place",
            "Place a skill for agent tools",
            "skills.place",
            place_args(),
        ),
        command(
            "skills.unplace",
            "Remove the copies MassOrca placed for a skill",
            "skills.unplace",
            json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": { "type": "string" },
                    "agents": { "type": "array", "items": { "enum": PLACEMENT_AGENTS } },
                    "scope": { "enum": PLACEMENT_SCOPES },
                    "workspace_id": { "type": "string" }
                }
            }),
        ),
        command(
            "skills.agents",
            "Add agents to, or drop agents from, a placed skill, without re-placing the others",
            "skills.agents",
            agents_args(),
        ),
        command(
            "skills.managed",
            "List the skills MassOrca placed on this host",
            "skills.managed",
            json!({ "type": "object", "properties": {} }),
        ),
    ]
}

/// The agent ids a placement accepts; the same ids pv96 uses.
const PLACEMENT_AGENTS: [&str; 11] = [
    "codex", "claude", "cursor", "gemini", "droid", "continue", "trae", "grok", "aug", "muse",
    "zcode",
];

/// The scopes a placement accepts; `global` is the default when `scope` is absent.
const PLACEMENT_SCOPES: [&str; 2] = ["global", "workspace"];

fn place_args() -> Value {
    json!({
        "type": "object",
        "required": ["skill_id", "agents"],
        "properties": {
            "skill_id": { "type": "string" },
            "agents": { "type": "array", "minItems": 1, "items": { "enum": PLACEMENT_AGENTS } },
            "scope": { "enum": PLACEMENT_SCOPES },
            "workspace_id": { "type": "string" }
        }
    })
}

fn agents_args() -> Value {
    json!({
        "type": "object",
        "required": ["name"],
        "properties": {
            "name": { "type": "string" },
            "add": { "type": "array", "items": { "enum": PLACEMENT_AGENTS } },
            "drop": { "type": "array", "items": { "enum": PLACEMENT_AGENTS } },
            "scope": { "enum": PLACEMENT_SCOPES },
            "workspace_id": { "type": "string" }
        }
    })
}

fn command(id: &str, title: &str, method: &str, args_schema: Value) -> CommandDescriptor {
    CommandDescriptor {
        id: id.to_owned(),
        title: title.to_owned(),
        method: method.to_owned(),
        args_schema,
    }
}

fn discover_args() -> Value {
    json!({
        "type": "object",
        "properties": {
            "refresh": { "type": "boolean" },
            "source_kinds": {
                "type": "array",
                "items": { "enum": ["home", "repo", "bundled", "plugin"] }
            }
        }
    })
}
