//! What a chat's journal records as written by a file-writing tool (REM-27): the paths `file.read_recorded` may serve.
//! Reads, searches, shell commands, user and assistant text prove nothing about a file, so they never match.

use massorca_protocol::methods::chat::{ChatItemBody, ToolStatus, ToolUse};

/// The tools whose completed call writes the file its input names (`input_summary` is that path for each).
const WRITE_TOOLS: &[&str] = &["Write", "Edit", "MultiEdit", "NotebookEdit"];

/// Whether `body` records the file at the absolute `path` as written: a completed call of a write tool naming it, or a
/// provider's diff of it.
pub(crate) fn records_write(body: &ChatItemBody, path: &str) -> bool {
    match body {
        ChatItemBody::ToolUse(tool) => writes_file(tool, path),
        ChatItemBody::Diff { path: diffed, .. } => diffed == path,
        _ => false,
    }
}

/// A completed write-tool call whose input is exactly `path`. A truncated input cannot name the file, so it proves nothing.
fn writes_file(tool: &ToolUse, path: &str) -> bool {
    tool.status == ToolStatus::Completed
        && !tool.truncated
        && WRITE_TOOLS.contains(&tool.name.as_str())
        && tool.input_summary == path
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::chat::{
        ChatItemBody, DiffStatus, MessageState, ToolStatus, ToolUse,
    };

    use super::records_write;

    const PATH: &str = "/home/person/out/report.html";

    fn tool(name: &str, input: &str, status: ToolStatus) -> ChatItemBody {
        ChatItemBody::ToolUse(ToolUse {
            tool_use_id: "call-1".to_owned(),
            name: name.to_owned(),
            input_summary: input.to_owned(),
            status,
            output_summary: None,
            truncated: false,
        })
    }

    #[test]
    fn a_completed_write_tool_call_records_the_file_it_named() {
        for name in ["Write", "Edit", "MultiEdit", "NotebookEdit"] {
            let body = tool(name, PATH, ToolStatus::Completed);
            assert!(records_write(&body, PATH), "{name} must record its file");
        }
    }

    #[test]
    fn a_write_tool_call_that_did_not_complete_records_nothing() {
        for status in [
            ToolStatus::Started,
            ToolStatus::Failed,
            ToolStatus::Interrupted,
        ] {
            let body = tool("Write", PATH, status);
            assert!(!records_write(&body, PATH), "{status:?} must not record");
        }
    }

    #[test]
    fn a_read_or_search_of_the_path_records_nothing() {
        for name in ["Read", "Glob", "Grep", "WebFetch"] {
            let body = tool(name, PATH, ToolStatus::Completed);
            assert!(
                !records_write(&body, PATH),
                "{name} must not record a write"
            );
        }
    }

    #[test]
    fn a_shell_command_that_writes_the_file_records_nothing() {
        let command = format!("echo hi > {PATH}");
        let body = tool("Bash", &command, ToolStatus::Completed);
        assert!(!records_write(&body, PATH));
        let shell = tool("PowerShell", &command, ToolStatus::Completed);
        assert!(!records_write(&shell, PATH));
    }

    #[test]
    fn text_that_only_mentions_the_path_records_nothing() {
        let user = ChatItemBody::UserMessage {
            text: format!("please write {PATH}"),
        };
        let assistant = ChatItemBody::AssistantMessage {
            text: format!("I wrote {PATH}"),
            state: MessageState::Completed,
        };
        assert!(!records_write(&user, PATH));
        assert!(!records_write(&assistant, PATH));
    }

    #[test]
    fn a_provider_diff_of_the_path_records_it_and_another_path_does_not() {
        let diff = ChatItemBody::Diff {
            path: PATH.to_owned(),
            status: DiffStatus::Added,
            old_path: None,
            patch: String::new(),
            truncated: false,
        };
        assert!(records_write(&diff, PATH));
        assert!(!records_write(&diff, "/home/person/out/other.html"));
    }

    #[test]
    fn a_different_spelling_of_the_path_is_not_the_recorded_one() {
        let body = tool("Write", PATH, ToolStatus::Completed);
        assert!(!records_write(&body, "/home/person/out//report.html"));
        assert!(!records_write(&body, "/home/person/out/Report.html"));
    }

    #[test]
    fn a_truncated_input_cannot_prove_which_file_was_written() {
        let body = ChatItemBody::ToolUse(ToolUse {
            tool_use_id: "call-2".to_owned(),
            name: "Write".to_owned(),
            input_summary: PATH.to_owned(),
            status: ToolStatus::Completed,
            output_summary: None,
            truncated: true,
        });
        assert!(!records_write(&body, PATH));
    }
}
