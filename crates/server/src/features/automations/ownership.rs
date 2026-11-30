//! Automation owners (AUTO-08): the owner each automation shows, and the fence a run or an edit passes. A client echoes
//! the owner it saw; an older client that sends none has the owner the service has now captured for it here, at the
//! protocol boundary. An automation that is not owned never runs.

use massorca_core_store::{
    AutomationOwnerRow, OwnerHost, Store, automation_owner_reason, automation_owner_state,
};
use massorca_protocol::methods::automations::{
    AutomationOwner, AutomationOwnerHost, AutomationOwnerState, AutomationOwnership,
};
use massorca_protocol::{ErrorBody, codes};

use crate::features::teams::store_error;

/// The owner and classification of the automation `id`; `None` while it has no owner row.
pub(super) fn ownership(store: &Store, id: &str) -> Result<Option<AutomationOwnership>, ErrorBody> {
    let Some(row) = store.automation_owner(id).map_err(store_error)? else {
        return Ok(None);
    };
    let authority = store.service_host_id().map_err(store_error)?;
    Ok(Some(ownership_of(&row, authority)))
}

fn ownership_of(row: &AutomationOwnerRow, authority: String) -> AutomationOwnership {
    let state = match row.state.as_str() {
        automation_owner_state::OWNED => AutomationOwnerState::Owned,
        automation_owner_state::ORPHAN => AutomationOwnerState::Orphan,
        automation_owner_state::AMBIGUOUS => AutomationOwnerState::Ambiguous,
        _ => AutomationOwnerState::Unknown,
    };
    let target = match &row.host {
        OwnerHost::Ssh { target, .. } => target.as_str(),
        _ => "",
    };
    let (reason_code, reason) = match row.reason.as_deref() {
        Some(reason) => {
            let (code, text) = reason_of(reason, target);
            (Some(code.to_owned()), Some(text))
        }
        None => (None, None),
    };
    AutomationOwnership {
        owner: AutomationOwner {
            authority,
            host: host_of(&row.host),
            revision: row.revision,
        },
        state,
        reason_code,
        reason,
    }
}

fn host_of(host: &OwnerHost) -> AutomationOwnerHost {
    match host {
        OwnerHost::ThisHost => AutomationOwnerHost::ThisHost,
        OwnerHost::Ssh { target, generation } => AutomationOwnerHost::Ssh {
            target: target.clone(),
            generation: *generation,
        },
        OwnerHost::Unrecognised { .. } => AutomationOwnerHost::Unknown,
    }
}

/// The protocol code of a stored orphan reason, and its sentence.
fn reason_of(reason: &str, target: &str) -> (&'static str, String) {
    match reason {
        automation_owner_reason::SSH_TARGET_REMOVED => (
            codes::AUTOMATION_SSH_TARGET_REMOVED,
            format!("its SSH target {target} is not registered, so it never runs"),
        ),
        automation_owner_reason::SSH_GENERATION_CHANGED => (
            codes::AUTOMATION_SSH_GENERATION_CHANGED,
            format!(
                "its SSH target {target} was registered again since its owner was captured, so it never runs"
            ),
        ),
        automation_owner_reason::SSH_RUNS_UNAVAILABLE => (
            codes::AUTOMATION_SSH_RUNS_UNAVAILABLE,
            format!(
                "its owner is the SSH target {target}, where this service cannot run anything yet, so it never runs"
            ),
        ),
        automation_owner_reason::WORKSPACE_SPANS_HOSTS => (
            codes::AUTOMATION_WORKSPACE_SPANS_HOSTS,
            format!(
                "its project lives on this host while its owner is the SSH target {target}, so it never runs"
            ),
        ),
        _ => (
            codes::AUTOMATION_OWNER_AMBIGUOUS,
            "its owner is unclear, so it never runs".to_owned(),
        ),
    }
}

/// The refusal of a run of an automation that is not owned: the conflict code its reason maps to.
fn not_owned(ownership: &AutomationOwnership) -> ErrorBody {
    let code = match ownership.reason_code.as_deref() {
        Some(codes::AUTOMATION_SSH_TARGET_REMOVED) => codes::AUTOMATION_SSH_TARGET_REMOVED,
        Some(codes::AUTOMATION_WORKSPACE_SPANS_HOSTS | codes::AUTOMATION_SSH_RUNS_UNAVAILABLE) => {
            codes::AUTOMATION_DESTINATION_INVALID
        }
        _ => codes::AUTOMATION_FENCING_REQUIRED,
    };
    let reason = ownership
        .reason
        .clone()
        .unwrap_or_else(|| "its owner is unclear, so it never runs".to_owned());
    with_owner(
        ErrorBody::new(code, format!("the automation did not run: {reason}")),
        ownership,
    )
}

fn with_owner(mut error: ErrorBody, ownership: &AutomationOwnership) -> ErrorBody {
    error.data = serde_json::to_value(ownership).ok();
    error
}

/// Checks the owner a client echoed against the owner now. `None` is an older client's request: the owner now is the
/// one it saw. Returns the owner now.
pub(super) fn fence(
    store: &Store,
    id: &str,
    expected: Option<&AutomationOwner>,
) -> Result<AutomationOwnership, ErrorBody> {
    let Some(ownership) = ownership(store, id)? else {
        return Err(ErrorBody::new(
            codes::AUTOMATION_FENCING_REQUIRED,
            "the automation has no owner yet; read it again",
        ));
    };
    let Some(expected) = expected else {
        return Ok(ownership);
    };
    if *expected == ownership.owner {
        return Ok(ownership);
    }
    if let AutomationOwnerHost::Ssh { target, .. } = &expected.host {
        let registered = store
            .ssh_target(target)
            .map_err(store_error)?
            .is_some_and(|target| target.registered);
        if !registered {
            return Err(with_owner(
                ErrorBody::new(
                    codes::AUTOMATION_SSH_TARGET_REMOVED,
                    format!("the SSH target {target} the request names is not registered"),
                ),
                &ownership,
            ));
        }
    }
    Err(with_owner(
        ErrorBody::new(
            codes::AUTOMATION_OWNER_CHANGED,
            "the automation's owner changed since it was read; read it again",
        ),
        &ownership,
    ))
}

/// The fence of a disable or a removal: as [`fence`], except that an automation without an owner row passes when the
/// caller echoed no owner, as before AUTO-08, since it never runs anyway. `None` then.
pub(super) fn fence_cleanup(
    store: &Store,
    id: &str,
    expected: Option<&AutomationOwner>,
) -> Result<Option<AutomationOwnership>, ErrorBody> {
    if expected.is_none() && ownership(store, id)?.is_none() {
        return Ok(None);
    }
    fence(store, id, expected).map(Some)
}

/// The fence of a run: the echoed owner is the owner now, and the automation is owned. Returns the owner's revision,
/// which the run's write checks again, so an owner changed meanwhile records nothing.
pub(super) fn fence_run(
    store: &Store,
    id: &str,
    expected: Option<&AutomationOwner>,
) -> Result<i64, ErrorBody> {
    runnable(&fence(store, id, expected)?)
}

/// The owner's revision when the automation may run; otherwise the refusal its orphan reason maps to.
pub(super) fn runnable(ownership: &AutomationOwnership) -> Result<i64, ErrorBody> {
    if ownership.state == AutomationOwnerState::Owned {
        Ok(ownership.owner.revision)
    } else {
        Err(not_owned(ownership))
    }
}

/// The fence a recorded run passes again right before its agent starts: the automation is still owned at the revision
/// the run was recorded at. Otherwise the owner-changed refusal, or the one its orphan reason maps to.
pub(super) fn still_runnable(store: &Store, id: &str, revision: i64) -> Result<(), ErrorBody> {
    let Some(ownership) = ownership(store, id)? else {
        return Err(ErrorBody::new(
            codes::AUTOMATION_FENCING_REQUIRED,
            "the automation lost its owner before its agent started",
        ));
    };
    if ownership.owner.revision != revision {
        return Err(with_owner(
            ErrorBody::new(
                codes::AUTOMATION_OWNER_CHANGED,
                "the automation's owner changed after the run was recorded, so its agent did not start",
            ),
            &ownership,
        ));
    }
    runnable(&ownership).map(|_| ())
}

/// The refusal of a write whose owner check failed: the fence again with the owner it was given, which now names the
/// change, or a fencing conflict when the owner moved and back.
pub(super) fn lost_fence(store: &Store, id: &str, seen: &AutomationOwner, run: bool) -> ErrorBody {
    let checked = if run {
        fence_run(store, id, Some(seen)).map(|_| ())
    } else {
        fence(store, id, Some(seen)).map(|_| ())
    };
    checked.err().unwrap_or_else(|| {
        ErrorBody::new(
            codes::AUTOMATION_FENCING_REQUIRED,
            "the automation's owner changed while the request ran; read it again",
        )
    })
}

/// Whether an automation shown with `ownership` is counted as an orphan.
pub(super) fn is_orphan(ownership: Option<&AutomationOwnership>) -> bool {
    ownership.is_some_and(|ownership| ownership.state != AutomationOwnerState::Owned)
}
