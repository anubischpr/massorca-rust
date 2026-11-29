//! The extra arguments and session reuse of an automation (AUTO-06): which kinds take extra arguments, the safe subset of
//! them, the rule that reuse needs an existing workspace and no extra arguments, and the refusal of a run whose reused
//! session has ended. Argument values never reach a message or a log: a refusal names the rule, not the value.

use std::path::{Component, Path};

use massorca_core_agents::Agents;
use massorca_core_store::{AutomationRow, Store, destination};
use massorca_protocol::methods::terminals::TerminalState;
use massorca_protocol::{ErrorBody, codes};

use super::destination::Refusal;
use crate::features::teams::store_error;

/// The agent kinds that take extra arguments (AUTO-06).
const KINDS: [&str; 6] = ["claude", "codex", "codebuddy", "cursor", "grok", "omp"];
/// The flags the safe subset takes, each with one value.
const FLAGS: [&str; 3] = ["--model", "--effort", "--add-dir"];
/// Most extra arguments one automation keeps.
const MAX_ARGS: usize = 16;
/// Longest one extra argument, in characters.
const MAX_ARG_CHARS: usize = 512;

/// A run whose reused session has ended.
pub(super) const SESSION_GONE: Refusal = Refusal {
    code: codes::AUTOMATION_SESSION_GONE,
    sentence: "The session this automation reuses has ended, so the run did not start.",
};

/// Checks the extra arguments for `kind`, and returns them as the JSON text the store keeps; `None` when there are none.
pub(super) fn check_extra_args(kind: &str, args: &[String]) -> Result<Option<String>, ErrorBody> {
    if args.is_empty() {
        return Ok(None);
    }
    if !KINDS.contains(&kind) {
        return Err(invalid("this agent kind takes no extra arguments"));
    }
    if args.len() > MAX_ARGS {
        return Err(invalid(format!(
            "at most {MAX_ARGS} extra arguments are kept"
        )));
    }
    // Flags and values alike: a value after a flag must not carry a control character either.
    if args.iter().any(|arg| {
        arg.is_empty() || arg.chars().count() > MAX_ARG_CHARS || arg.chars().any(char::is_control)
    }) {
        return Err(invalid(
            "an extra argument is empty, too long or has a control character",
        ));
    }
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if let Some((flag, value)) = arg.split_once('=') {
            check_flag(flag)?;
            check_value(value)?;
            continue;
        }
        check_flag(arg)?;
        match rest.next() {
            Some(value) => check_value(value)?,
            None => return Err(invalid("each extra argument flag needs its value")),
        }
    }
    serde_json::to_string(args)
        .map(Some)
        .map_err(|_| invalid("the extra arguments cannot be kept"))
}

fn check_flag(flag: &str) -> Result<(), ErrorBody> {
    if FLAGS.contains(&flag) {
        return Ok(());
    }
    Err(invalid(
        "only --model, --effort and --add-dir, each with its value, are allowed as extra arguments",
    ))
}

fn check_value(value: &str) -> Result<(), ErrorBody> {
    if value.is_empty() || value.starts_with('-') {
        return Err(invalid("an extra argument flag needs its value"));
    }
    Ok(())
}

/// Checks each `--add-dir` folder: it must lie inside the run's workspace or the automation's project once links are
/// resolved, and a `..` part is refused outright (AUTO-06). A relative folder is taken from the workspace, where the agent
/// starts. Call after [`check_extra_args`].
pub(super) fn check_add_dirs(
    args: &[String],
    workspace: &Path,
    project: &Path,
) -> Result<(), ErrorBody> {
    for (flag, value) in flag_pairs(args) {
        if flag == "--add-dir" && !inside_a_folder(Path::new(value), workspace, project) {
            return Err(invalid(
                "an --add-dir folder must lie inside the automation's project or its workspace",
            ));
        }
    }
    Ok(())
}

/// The flag and value pairs of `args`, in order. Call after [`check_extra_args`], which gives each flag its value.
fn flag_pairs(args: &[String]) -> Vec<(&str, &str)> {
    let mut pairs = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.split_once('=') {
            Some(pair) => pairs.push(pair),
            None => {
                if let Some(value) = rest.next() {
                    pairs.push((arg.as_str(), value.as_str()));
                }
            }
        }
    }
    pairs
}

/// Whether `value` names a folder, once links are resolved, inside `workspace` or `project`.
fn inside_a_folder(value: &Path, workspace: &Path, project: &Path) -> bool {
    if value.components().any(|part| part == Component::ParentDir) {
        return false;
    }
    let candidate = if value.is_absolute() {
        value.to_path_buf()
    } else {
        workspace.join(value)
    };
    // A folder that does not exist, or a link that cannot be followed, is not inside anything.
    let Ok(folder) = candidate.canonicalize() else {
        return false;
    };
    if !folder.is_dir() {
        return false;
    }
    [workspace, project]
        .into_iter()
        .filter_map(|root| root.canonicalize().ok())
        .any(|root| folder.starts_with(root))
}

/// The extra arguments a stored automation keeps. A value the store cannot read is none, so the run starts plainly.
pub(super) fn stored_args(stored: Option<&str>) -> Vec<String> {
    stored
        .and_then(|text| serde_json::from_str::<Vec<String>>(text).ok())
        .unwrap_or_default()
}

/// Reuse needs an existing workspace, and it cannot be combined with extra arguments.
pub(super) fn check_reuse(
    reuse: bool,
    destination_kind: &str,
    has_extra_args: bool,
) -> Result<(), ErrorBody> {
    if !reuse {
        return Ok(());
    }
    if destination_kind != destination::EXISTING_WORKSPACE {
        return Err(reuse_invalid(
            "Session reuse requires an existing workspace target.",
        ));
    }
    if has_extra_args {
        return Err(reuse_invalid(
            "Extra arguments cannot be combined with session reuse.",
        ));
    }
    Ok(())
}

/// The session a reusing automation's newest run used, and what the host can say about it. Loss of contact is never
/// read as an end: a session the host cannot prove either way is `Live`, and the prompt decides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Previous {
    /// No earlier run has a session, or the automation does not reuse one.
    None,
    Live(String),
    /// The session exited, or the agents domain no longer knows it.
    Ended(String),
}

pub(super) fn previous_session(
    store: &Store,
    agents: &Agents,
    row: &AutomationRow,
) -> Result<Previous, ErrorBody> {
    if !row.reuse_session {
        return Ok(Previous::None);
    }
    let Some(session) = store
        .latest_automation_session(&row.id)
        .map_err(store_error)?
    else {
        return Ok(Previous::None);
    };
    Ok(match agents.show(&session) {
        Ok(view) if view.execution.state == TerminalState::Exited => Previous::Ended(session),
        Ok(_) => Previous::Live(session),
        Err(error) if error.code == codes::AGENT_NOT_FOUND => Previous::Ended(session),
        Err(_) => Previous::Live(session),
    })
}

/// A run that would reuse an ended session starts a fresh one when it has an existing workspace to start in. Only when
/// there is none is the run refused, with `automation.session_gone`.
pub(super) fn gate(previous: &Previous, row: &AutomationRow) -> Option<Refusal> {
    match previous {
        Previous::Ended(_) if !fallback_possible(row) => Some(SESSION_GONE),
        _ => None,
    }
}

/// The refusal a run meets from its reused session, judged before its row is written.
pub(super) fn session_refusal(
    store: &Store,
    agents: &Agents,
    row: &AutomationRow,
) -> Option<Refusal> {
    let previous = previous_session(store, agents, row).ok()?;
    gate(&previous, row)
}

/// Whether a run whose reused session has ended can start a fresh session where the automation runs.
pub(super) fn fallback_possible(row: &AutomationRow) -> bool {
    row.destination == destination::EXISTING_WORKSPACE && row.destination_workspace_id.is_some()
}

fn invalid(message: impl Into<String>) -> ErrorBody {
    ErrorBody::new(codes::AUTOMATION_EXTRA_ARGS_INVALID, message)
}

fn reuse_invalid(message: impl Into<String>) -> ErrorBody {
    ErrorBody::new(codes::AUTOMATION_REUSE_INVALID, message)
}

#[cfg(test)]
mod tests {
    use massorca_core_store::{AutomationRow, destination};
    use massorca_protocol::codes;

    use std::path::Path;

    use super::{
        Previous, SESSION_GONE, check_add_dirs, check_extra_args, check_reuse, gate, stored_args,
    };

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| (*arg).to_owned()).collect()
    }

    #[test]
    fn only_the_safe_subset_is_kept_for_a_kind_that_takes_arguments() {
        let kept = check_extra_args("claude", &args(&["--model", "sonnet", "--effort=high"]))
            .unwrap()
            .expect("kept");
        assert_eq!(
            stored_args(Some(&kept)),
            args(&["--model", "sonnet", "--effort=high"])
        );
        assert_eq!(check_extra_args("claude", &[]).unwrap(), None);
    }

    #[test]
    fn a_flag_outside_the_subset_or_without_its_value_is_refused_without_echoing_it() {
        let error =
            check_extra_args("claude", &args(&["--dangerously-skip-permissions"])).unwrap_err();
        assert_eq!(error.code, codes::AUTOMATION_EXTRA_ARGS_INVALID);
        assert!(!error.message.contains("dangerously"), "{}", error.message);
        let error = check_extra_args("claude", &args(&["--model"])).unwrap_err();
        assert_eq!(error.code, codes::AUTOMATION_EXTRA_ARGS_INVALID);
        let error = check_extra_args("claude", &args(&["--model", "--effort"])).unwrap_err();
        assert_eq!(error.code, codes::AUTOMATION_EXTRA_ARGS_INVALID);
    }

    #[test]
    fn a_kind_outside_the_list_takes_no_extra_arguments() {
        let error = check_extra_args("fake", &args(&["--model", "x"])).unwrap_err();
        assert_eq!(error.code, codes::AUTOMATION_EXTRA_ARGS_INVALID);
        assert!(!error.message.contains("fake"), "{}", error.message);
        assert!(check_extra_args("grok", &args(&["--model", "x"])).is_ok());
    }

    #[test]
    fn a_control_character_in_a_flag_or_in_its_value_is_refused() {
        for list in [
            vec!["--model", "son\tnet"],
            vec!["--model", "son\u{7f}net"],
            vec!["--model", "son\nnet"],
            vec!["--model\u{1b}", "sonnet"],
            vec!["--effort=hi\rgh"],
        ] {
            let error = check_extra_args("claude", &args(&list)).unwrap_err();
            assert_eq!(error.code, codes::AUTOMATION_EXTRA_ARGS_INVALID, "{list:?}");
        }
    }

    #[test]
    fn a_reused_session_that_ended_falls_back_when_the_run_has_a_workspace() {
        let mut row = AutomationRow {
            destination: destination::EXISTING_WORKSPACE.to_owned(),
            destination_workspace_id: Some("ws-1".to_owned()),
            ..AutomationRow::default()
        };
        assert_eq!(gate(&Previous::Ended("s".to_owned()), &row), None);
        assert_eq!(gate(&Previous::Live("s".to_owned()), &row), None);
        assert_eq!(gate(&Previous::None, &row), None);
        row.destination_workspace_id = None;
        assert_eq!(
            gate(&Previous::Ended("s".to_owned()), &row),
            Some(SESSION_GONE)
        );
        assert_eq!(gate(&Previous::Live("s".to_owned()), &row), None);
    }

    #[test]
    fn reuse_needs_an_existing_workspace_and_no_extra_arguments() {
        assert!(check_reuse(false, "project_default", true).is_ok());
        let error = check_reuse(true, "project_default", false).unwrap_err();
        assert_eq!(error.code, codes::AUTOMATION_REUSE_INVALID);
        assert_eq!(
            error.message,
            "Session reuse requires an existing workspace target."
        );
        let error = check_reuse(true, "existing_workspace", true).unwrap_err();
        assert_eq!(error.code, codes::AUTOMATION_REUSE_INVALID);
        assert!(check_reuse(true, "existing_workspace", false).is_ok());
    }

    fn add_dir_allowed(list: &[&str], workspace: &Path, project: &Path) -> bool {
        check_add_dirs(&args(list), workspace, project).is_ok()
    }

    #[test]
    fn an_add_dir_folder_must_lie_inside_the_workspace_or_the_project() {
        let root = tempfile::tempdir().expect("a temporary folder");
        let project = root.path().join("app");
        let workspace = project.join("worktree");
        let shared = project.join("shared");
        let outside = root.path().join("outside");
        for folder in [workspace.join("sub"), shared.clone(), outside.clone()] {
            std::fs::create_dir_all(folder).expect("folder made");
        }
        std::fs::write(workspace.join("file.txt"), "text").expect("file made");
        let shared_text = shared.to_str().expect("utf-8 path");
        let outside_text = outside.to_str().expect("utf-8 path");
        assert!(add_dir_allowed(&["--add-dir", "sub"], &workspace, &project));
        assert!(add_dir_allowed(&["--add-dir=sub"], &workspace, &project));
        assert!(add_dir_allowed(
            &["--add-dir", shared_text],
            &workspace,
            &project
        ));
        assert!(!add_dir_allowed(
            &["--add-dir", outside_text],
            &workspace,
            &project
        ));
        assert!(!add_dir_allowed(
            &["--add-dir", "../outside"],
            &workspace,
            &project
        ));
        assert!(!add_dir_allowed(
            &["--add-dir", "../worktree/sub"],
            &workspace,
            &project
        ));
        assert!(!add_dir_allowed(
            &["--add-dir", "missing"],
            &workspace,
            &project
        ));
        assert!(!add_dir_allowed(
            &["--add-dir", "file.txt"],
            &workspace,
            &project
        ));
    }

    #[cfg(unix)]
    #[test]
    fn an_add_dir_link_that_leaves_the_folders_is_refused() {
        let root = tempfile::tempdir().expect("a temporary folder");
        let project = root.path().join("app");
        let workspace = project.join("worktree");
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&workspace).expect("workspace made");
        std::fs::create_dir_all(&outside).expect("outside made");
        std::os::unix::fs::symlink(&outside, workspace.join("escape")).expect("link made");
        assert!(!add_dir_allowed(
            &["--add-dir", "escape"],
            &workspace,
            &project
        ));
    }
}
