//! The hosted review commands (decisions 0186 and 0188): one per `hosted-review/1` and `hosted-review-status/1` method.
//! Ids are the CLI paths.

use serde_json::{Value, json};

use crate::commands::CommandDescriptor;

pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
    vec![
        command(
            "review.show",
            "Show the pull or merge request of a workspace's branch",
            "hosted_review.for_branch",
            workspace_args(json!({})),
        ),
        command(
            "review.create",
            "Create a pull or merge request of a workspace's branch into a base branch",
            "hosted_review.create",
            json!({
                "type": "object",
                "required": ["workspace", "base", "title"],
                "properties": {
                    "workspace": { "type": "string" },
                    "base": { "type": "string" },
                    "title": { "type": "string" },
                    "body": { "type": "string" },
                    "draft": { "type": "boolean" }
                }
            }),
        ),
        command(
            "review.can-create",
            "Show whether a pull or merge request can be created from a workspace's branch",
            "hosted_review.creation_eligibility",
            workspace_args(json!({})),
        ),
        command(
            "review.providers",
            "Show whether this host's gh and glab are installed and signed in",
            "hosted_review.provider_status",
            json!({
                "type": "object",
                "properties": { "workspace": { "type": "string" } }
            }),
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

/// A schema that requires `workspace` and allows `extra` properties.
fn workspace_args(extra: Value) -> Value {
    let mut properties = json!({ "workspace": { "type": "string" } });
    if let (Some(all), Some(extra)) = (properties.as_object_mut(), extra.as_object()) {
        all.extend(extra.clone());
    }
    json!({ "type": "object", "required": ["workspace"], "properties": properties })
}
