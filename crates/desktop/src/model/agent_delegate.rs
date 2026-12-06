//! The delegate form's rules without a window: the call a submit sends, the id that call carries, the agent the
//! form starts on, and what the form says about its child: where a writing child runs and whether a read-only child
//! can start. A retry of one submit carries that submit's id, so the service answers with the child it made.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use massorca_protocol::methods::agents::{
    AgentDelegateParams, AgentSession, WritingChild as WireWritingChild,
};

use super::agent_kinds::KindChoice;

/// Why the form does not send: its prompt is blank.
pub const PROMPT_REQUIRED: &str = "Write what the child should do first.";

/// Why the form does not send: the host offers no agent to start the child on.
pub const NO_KIND: &str = "No agent kind is available on this host.";

/// What a writing child under its own worktree is told before the person types.
pub const OWN_WORKTREE_NOTICE: &str =
    "The child works in its own copy of the project (a new worktree).";

/// What a writing child in the parent's folder is told before the person types.
pub const SHARED_FOLDER_NOTICE: &str =
    "This workspace has no Git, so the child works in this folder.";

/// What a form says when the person picked the current worktree for a writing child, so it runs there.
pub const SAME_WORKSPACE_NOTICE: &str =
    "The child works in this worktree, and this session waits until it finishes.";

/// What a session that starts no child says when the service gives no reason.
pub const UNAVAILABLE_NOTICE: &str = "This session cannot start a child.";

/// What a session that still starts read-only children says when the service gives no reason.
pub const WRITER_UNAVAILABLE_NOTICE: &str = "This session cannot start a child that writes.";

/// Where a writing child of a session runs, as the service declares it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WritingChild {
    /// A new worktree of the project, so the child's changes stay apart from the parent's.
    OwnWorktree,
    /// The parent's own folder, with no isolation.
    SharedFolder,
    /// No writing child can start under this session.
    Unavailable,
}

/// The `delegation` a session declares: where its writing child runs, whether a read-only child can start, and the
/// reason the service gives when a child cannot start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionDelegation {
    pub writing_child: WritingChild,
    /// Whether a read-only child can start under this session; false means no child can start at all.
    pub read_only_child: bool,
    pub reason: Option<String>,
}

/// The line the Delegate form states before the person types, and whether it keeps Delegate off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacementNotice {
    pub text: String,
    pub blocks_send: bool,
}

/// What the delegate form holds when its person sends it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegateDraft {
    /// The session the child starts under.
    pub parent: String,
    pub prompt: String,
    /// The agent the form chose; `None` when the host offers none.
    pub kind: Option<String>,
    /// The workspace name typed; a read-only child takes none.
    pub name: String,
    pub title: String,
    pub read_only: bool,
    /// The person picked the current worktree for the writing child (the card's manual pick).
    pub same_workspace: bool,
}

/// The call one submit sends, carrying that submit's `request_id`. The prompt is trimmed, and a blank name or
/// title is left to the service's own default.
pub fn delegate_params(
    draft: &DelegateDraft,
    request_id: &str,
) -> Result<AgentDelegateParams, &'static str> {
    let prompt = draft.prompt.trim();
    if prompt.is_empty() {
        return Err(PROMPT_REQUIRED);
    }
    let Some(kind) = &draft.kind else {
        return Err(NO_KIND);
    };
    // The pick only applies to a writing child, and the service refuses it together with a workspace name, so a pick
    // sends no name of its own, as a read-only child does not.
    let same_workspace = draft.same_workspace && !draft.read_only;
    Ok(AgentDelegateParams {
        parent: draft.parent.clone(),
        prompt: prompt.to_owned(),
        kind: Some(kind.clone()),
        name: optional(&draft.name).filter(|_| !draft.read_only && !same_workspace),
        title: optional(&draft.title),
        read_only: draft.read_only,
        same_workspace,
        token: None,
        request_id: Some(request_id.to_owned()),
        permission_mode: None,
        model: None,
        effort: None,
        fast: None,
        auto: false,
    })
}

/// A fresh id for one submit, unique within this process and across its restarts.
pub fn new_request_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!(
        "{}-{nanos:x}-{:x}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// The index of the agent a new form starts on: the parent's, when the host offers it, else the first offered.
pub fn starting_kind(choices: &[KindChoice], parent_kind: &str) -> Option<usize> {
    choices
        .iter()
        .position(|choice| choice.id == parent_kind)
        .or_else(|| (!choices.is_empty()).then_some(0))
}

/// The delegation a session declares, from the options the service sets on its view. An older peer sends none.
pub fn delegation_of(session: &AgentSession) -> Option<SessionDelegation> {
    let options = session.delegation.as_deref()?;
    Some(SessionDelegation {
        writing_child: match options.writing_child {
            WireWritingChild::OwnWorktree => WritingChild::OwnWorktree,
            WireWritingChild::SharedFolder => WritingChild::SharedFolder,
            WireWritingChild::Unavailable | WireWritingChild::Unknown => WritingChild::Unavailable,
        },
        read_only_child: options.read_only_child,
        reason: options.reason.clone(),
    })
}

/// Whether the form offers the current-worktree pick: a writing child of a session whose writing child would get its
/// own worktree, when the person is not on read only. A plain folder has no worktree to pick, so it offers none.
pub fn same_workspace_offered(delegation: &SessionDelegation, read_only: bool) -> bool {
    delegation.read_only_child
        && !read_only
        && delegation.writing_child == WritingChild::OwnWorktree
}

/// The line the form states for the choice it holds. A picked current worktree says so, whatever the session's own
/// line would say; otherwise the session's line applies as before.
pub fn form_notice(
    delegation: &SessionDelegation,
    read_only: bool,
    same_workspace: bool,
) -> Option<PlacementNotice> {
    if same_workspace && same_workspace_offered(delegation, read_only) {
        return Some(notice(SAME_WORKSPACE_NOTICE));
    }
    placement_notice(delegation, read_only)
}

/// What the form says about its child, and whether it keeps Delegate off. A session with no read-only child starts no
/// child at all, so Delegate stays off and the reason shows, whatever its writing child says. Otherwise a writing child
/// is described unless Read only is on, and an unavailable one keeps Delegate off unless Read only is on.
pub fn placement_notice(
    delegation: &SessionDelegation,
    read_only: bool,
) -> Option<PlacementNotice> {
    if !delegation.read_only_child {
        return Some(PlacementNotice {
            text: reason_or(delegation, UNAVAILABLE_NOTICE),
            blocks_send: true,
        });
    }
    match delegation.writing_child {
        WritingChild::Unavailable => Some(PlacementNotice {
            text: reason_or(delegation, WRITER_UNAVAILABLE_NOTICE),
            blocks_send: !read_only,
        }),
        WritingChild::OwnWorktree | WritingChild::SharedFolder if read_only => None,
        WritingChild::OwnWorktree => Some(notice(OWN_WORKTREE_NOTICE)),
        WritingChild::SharedFolder => Some(notice(SHARED_FOLDER_NOTICE)),
    }
}

/// The reason the service gives, trimmed; without one, the fallback line for what the session cannot start.
fn reason_or(delegation: &SessionDelegation, fallback: &'static str) -> String {
    delegation
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

fn notice(text: &str) -> PlacementNotice {
    PlacementNotice {
        text: text.to_owned(),
        blocks_send: false,
    }
}

fn optional(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::fixtures::agent;
    use massorca_protocol::methods::agents::DelegationOptions;

    fn draft() -> DelegateDraft {
        DelegateDraft {
            parent: "s".to_owned(),
            prompt: "  Write the tests  ".to_owned(),
            kind: Some("codex".to_owned()),
            name: " catalog-api ".to_owned(),
            title: String::new(),
            read_only: false,
            same_workspace: false,
        }
    }

    fn choice(id: &str) -> KindChoice {
        KindChoice {
            id: id.to_owned(),
            name: id.to_owned(),
            unavailable: None,
        }
    }

    fn declared(
        writing_child: WritingChild,
        read_only_child: bool,
        reason: Option<&str>,
    ) -> SessionDelegation {
        SessionDelegation {
            writing_child,
            read_only_child,
            reason: reason.map(str::to_owned),
        }
    }

    #[test]
    fn a_submit_sends_the_trimmed_prompt_the_agent_the_name_and_its_request_id() {
        let params = delegate_params(&draft(), "r1").expect("a prompt and an agent are enough");
        assert_eq!(params.parent, "s");
        assert_eq!(params.prompt, "Write the tests");
        assert_eq!(params.kind.as_deref(), Some("codex"));
        assert_eq!(params.name.as_deref(), Some("catalog-api"));
        assert_eq!((params.title.as_deref(), params.read_only), (None, false));
        assert_eq!(params.token, None);
        assert_eq!(params.request_id.as_deref(), Some("r1"));
    }

    #[test]
    fn a_blank_prompt_is_refused_before_any_call() {
        let blank = DelegateDraft {
            prompt: " \n ".to_owned(),
            ..draft()
        };
        assert_eq!(delegate_params(&blank, "r1"), Err(PROMPT_REQUIRED));
    }

    #[test]
    fn a_read_only_child_takes_no_name_of_its_own() {
        let read_only = DelegateDraft {
            read_only: true,
            ..draft()
        };
        let params = delegate_params(&read_only, "r1").expect("sent");
        assert_eq!((params.read_only, params.name), (true, None));
    }

    #[test]
    fn a_typed_title_is_sent_and_a_blank_one_is_left_to_the_service() {
        let titled = DelegateDraft {
            title: " Feed endpoints ".to_owned(),
            ..draft()
        };
        let sent = delegate_params(&titled, "r1").expect("sent");
        assert_eq!(sent.title.as_deref(), Some("Feed endpoints"));
        let untitled = delegate_params(&draft(), "r1").expect("sent");
        assert_eq!(untitled.title, None);
    }

    #[test]
    fn a_form_with_no_agent_to_start_refuses_to_send() {
        let none = DelegateDraft {
            kind: None,
            ..draft()
        };
        assert_eq!(delegate_params(&none, "r1"), Err(NO_KIND));
    }

    #[test]
    fn the_form_starts_on_the_parents_agent_when_the_host_offers_it() {
        let choices = [choice("claude"), choice("codex")];
        assert_eq!(starting_kind(&choices, "codex"), Some(1));
        assert_eq!(starting_kind(&choices, "gemini"), Some(0));
        assert_eq!(starting_kind(&[], "claude"), None);
    }

    #[test]
    fn each_submit_gets_an_id_of_its_own() {
        assert_ne!(new_request_id(), new_request_id());
    }

    #[test]
    fn an_own_worktree_child_is_told_it_gets_a_copy_of_the_project() {
        let delegation = declared(WritingChild::OwnWorktree, true, None);
        let notice = placement_notice(&delegation, false).expect("described");
        assert_eq!(
            (notice.text.as_str(), notice.blocks_send),
            (
                "The child works in its own copy of the project (a new worktree).",
                false
            )
        );
    }

    #[test]
    fn a_shared_folder_child_is_told_the_workspace_has_no_git() {
        let delegation = declared(WritingChild::SharedFolder, true, None);
        let notice = placement_notice(&delegation, false).expect("described");
        assert_eq!(
            (notice.text.as_str(), notice.blocks_send),
            (
                "This workspace has no Git, so the child works in this folder.",
                false
            )
        );
    }

    #[test]
    fn a_read_only_child_needs_no_isolation_line() {
        for writing_child in [WritingChild::OwnWorktree, WritingChild::SharedFolder] {
            let delegation = declared(writing_child, true, None);
            assert_eq!(placement_notice(&delegation, true), None);
        }
    }

    #[test]
    fn an_unavailable_session_that_allows_read_only_children_sends_them_only_with_read_only_on() {
        let reason = "Writing is paused in this session.";
        let delegation = declared(WritingChild::Unavailable, true, Some(reason));
        let read_only_off = placement_notice(&delegation, false).expect("the reason is shown");
        assert_eq!(
            (read_only_off.text.as_str(), read_only_off.blocks_send),
            (reason, true)
        );
        let read_only_on = placement_notice(&delegation, true).expect("the reason is still shown");
        assert_eq!(
            (read_only_on.text.as_str(), read_only_on.blocks_send),
            (reason, false)
        );
    }

    #[test]
    fn an_unavailable_session_without_read_only_children_keeps_delegate_off_whatever_read_only_says()
     {
        let reason = "This session has reached its delegation depth.";
        let delegation = declared(WritingChild::Unavailable, false, Some(reason));
        for read_only in [false, true] {
            let notice = placement_notice(&delegation, read_only).expect("the reason is shown");
            assert_eq!((notice.text.as_str(), notice.blocks_send), (reason, true));
        }
    }

    #[test]
    fn an_unavailable_session_without_a_reason_says_what_it_can_still_start() {
        for reason in [None, Some("  ")] {
            let writes = declared(WritingChild::Unavailable, true, reason);
            let notice = placement_notice(&writes, false).expect("the fallback is shown");
            assert_eq!(
                (notice.text.as_str(), notice.blocks_send),
                (WRITER_UNAVAILABLE_NOTICE, true)
            );
            let starts_nothing = declared(WritingChild::Unavailable, false, reason);
            let notice = placement_notice(&starts_nothing, false).expect("the fallback is shown");
            assert_eq!(
                (notice.text.as_str(), notice.blocks_send),
                (UNAVAILABLE_NOTICE, true)
            );
        }
    }

    #[test]
    fn a_session_that_starts_no_child_blocks_delegate_for_any_writing_child() {
        let reason = "This session has reached its delegation depth.";
        for writing_child in [
            WritingChild::OwnWorktree,
            WritingChild::SharedFolder,
            WritingChild::Unavailable,
        ] {
            for read_only in [false, true] {
                let with_reason = declared(writing_child, false, Some(reason));
                let notice =
                    placement_notice(&with_reason, read_only).expect("the reason is shown");
                assert_eq!((notice.text.as_str(), notice.blocks_send), (reason, true));
                let without_reason = declared(writing_child, false, None);
                let notice =
                    placement_notice(&without_reason, read_only).expect("the fallback is shown");
                assert_eq!(
                    (notice.text.as_str(), notice.blocks_send),
                    (UNAVAILABLE_NOTICE, true)
                );
            }
        }
    }

    #[test]
    fn a_session_that_declares_no_delegation_gives_the_form_no_line() {
        let session = agent("s", "w1", 10);
        assert_eq!(delegation_of(&session), None);
    }

    #[test]
    fn a_session_that_declares_its_options_gives_the_form_its_delegation() {
        let mut session = agent("s", "w1", 10);
        session.delegation = Some(Box::new(DelegationOptions {
            writing_child: WireWritingChild::OwnWorktree,
            read_only_child: true,
            reason: None,
        }));
        assert_eq!(
            delegation_of(&session),
            Some(declared(WritingChild::OwnWorktree, true, None))
        );
        session.delegation = Some(Box::new(DelegationOptions {
            writing_child: WireWritingChild::Unknown,
            read_only_child: false,
            reason: Some("Writing is paused.".to_owned()),
        }));
        assert_eq!(
            delegation_of(&session),
            Some(declared(
                WritingChild::Unavailable,
                false,
                Some("Writing is paused.")
            ))
        );
    }

    #[test]
    fn with_no_pick_the_submit_sends_the_call_it_always_did() {
        let params = delegate_params(&draft(), "r1").expect("sent");
        assert_eq!(
            (
                params.same_workspace,
                params.read_only,
                params.name.as_deref()
            ),
            (false, false, Some("catalog-api"))
        );
    }

    #[test]
    fn a_picked_writing_child_runs_in_the_parent_worktree_and_takes_no_name() {
        let picked = DelegateDraft {
            same_workspace: true,
            ..draft()
        };
        let params = delegate_params(&picked, "r1").expect("sent");
        assert_eq!(
            (params.same_workspace, params.read_only, params.name),
            (true, false, None)
        );
    }

    #[test]
    fn a_read_only_child_never_sends_the_pick() {
        let read_only = DelegateDraft {
            read_only: true,
            same_workspace: true,
            ..draft()
        };
        let params = delegate_params(&read_only, "r1").expect("sent");
        assert_eq!(
            (params.same_workspace, params.read_only, params.name),
            (false, true, None)
        );
    }

    #[test]
    fn the_pick_is_offered_only_to_a_writing_child_of_a_worktree() {
        let own = declared(WritingChild::OwnWorktree, true, None);
        assert!(same_workspace_offered(&own, false));
        assert!(!same_workspace_offered(&own, true));
        let folder = declared(WritingChild::SharedFolder, true, None);
        assert!(!same_workspace_offered(&folder, false));
        let unavailable = declared(WritingChild::Unavailable, true, None);
        assert!(!same_workspace_offered(&unavailable, false));
        let starts_nothing = declared(WritingChild::OwnWorktree, false, Some("depth"));
        assert!(!same_workspace_offered(&starts_nothing, false));
    }

    #[test]
    fn a_picked_worktree_is_described_as_the_parents_and_an_unpicked_one_as_a_copy() {
        let own = declared(WritingChild::OwnWorktree, true, None);
        let picked = form_notice(&own, false, true).expect("described");
        assert_eq!(
            (picked.text.as_str(), picked.blocks_send),
            (SAME_WORKSPACE_NOTICE, false)
        );
        assert_eq!(
            form_notice(&own, false, false),
            placement_notice(&own, false)
        );
        assert_eq!(form_notice(&own, true, true), None);
        let unavailable = declared(WritingChild::Unavailable, true, Some("Writing is paused."));
        assert_eq!(
            form_notice(&unavailable, false, true),
            placement_notice(&unavailable, false)
        );
    }
}
