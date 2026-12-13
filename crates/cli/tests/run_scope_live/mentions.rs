//! Mention case of the owner's child-session goal (decision 0191): a message that names another kind, typed into a parent
//! run, starts nothing by itself. The receiving run reads the sentence, decides the job, and starts the child with `massorca`.

use crate::support::*;

/// The owner's sentence, with the other kind named. The receiving run turns it into a child session.
const MENTION: &str = "utiliza @fakeb en una sesión hija para explorar la lista de archivos";
/// The job the receiving run hands to the child.
const JOB: &str = "explorar la lista de archivos";
/// The read-only delegation discipline instruction prepended unconditionally by `delegated_child_prompt`.
const READ_ONLY_DELEGATION_INSTRUCTION: &str = "[MassOrca read-only delegation: inspect and analyze only; do not modify, create, or delete workspace files, and do not run git write commands.]";

#[test]
fn a_mention_starts_nothing_and_the_parent_run_starts_the_child_with_massorca() {
    let sandbox = sandbox();
    git_project(&sandbox, "repo");
    workspace(&sandbox, "repo", "lead");
    let parent = start_run(&sandbox, KIND, "lead");
    let before = session_ids(&sandbox);

    // The owner's message is typed into the parent's composer. The app starts nothing when it is sent.
    sandbox.json_ok("default", &["agent", "prompt", &parent.session, MENTION]);
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "status",
            &parent.session,
            "--until",
            "done",
            "--timeout",
            UNTIL_SECS,
        ],
    );
    assert_eq!(
        session_ids(&sandbox),
        before,
        "sending the message started no session"
    );

    // The receiving run reads the sentence and starts the child of the named kind, read-only, in its own project.
    let child = run_ok(
        &sandbox,
        &parent,
        &[
            "agent",
            "delegate",
            "--kind",
            OTHER_KIND,
            "--prompt",
            JOB,
            "--read-only",
            "--title",
            "Explorar archivos",
        ],
    );
    let child_id = id_of(&child);
    assert_eq!(child["kind"], OTHER_KIND, "{child}");
    assert_eq!(child["parent_id"], parent.session.as_str(), "{child}");
    let done = run_ok(
        &sandbox,
        &parent,
        &[
            "agent",
            "status",
            &child_id,
            "--until",
            "done",
            "--timeout",
            UNTIL_SECS,
        ],
    );
    assert_eq!(
        done["result"],
        format!("done: {READ_ONLY_DELEGATION_INSTRUCTION}\n\n{JOB}").as_str(),
        "{done}"
    );
}
