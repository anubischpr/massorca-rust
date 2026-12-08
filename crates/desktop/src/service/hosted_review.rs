//! Hosted review calls, event reads, and paced queue requests for the desktop bridge (decisions 0186, 0189, 0200).
//!
//! On connect and on workspace changes, eligible git worktrees are queued via `hosted_review.enqueue_refresh`
//! (active worktrees first, capped to the server's 64-entry queue) rather than querying `for_branch` in a burst.
//! Answers reach the store when `hosted_review.changed` arrives (read via `hosted_review.for_branch`) or from an
//! explicit `refresh_now` or `for_branch` call.

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use massorca_client::{Client, ClientError};
use massorca_protocol::capabilities;
use massorca_protocol::methods::agents::AgentSession;
use massorca_protocol::methods::hosted_review::{
    HostedReviewForBranch, HostedReviewRateLimit, HostedReviewRateLimitParams,
    HostedReviewRefreshParams, HostedReviewRefreshQueued, HostedReviewWorkspaceParams,
};
use massorca_protocol::methods::workspaces::{Workspace, WorkspaceKind, WorkspaceState};
use tokio::sync::{mpsc, oneshot};

use super::bridge::{Command, ServiceHandle};
use super::refusal::Refusal;
use super::update::StoreUpdate;

/// Maximum workspaces queued on a single resync, matching the server queue's 64-entry cap (decision 0200).
pub(super) const MAX_RESYNC_QUEUE: usize = 64;

/// Orders `hosted_review.for_branch` and `refresh_now` deliveries per workspace across connections of one bridge,
/// so an older read never overwrites a newer one.
#[derive(Debug, Default)]
pub(super) struct HostedReviewFreshness {
    requested: AtomicU64,
    delivered: Mutex<BTreeMap<String, u64>>,
}

impl HostedReviewFreshness {
    /// Numbers a read that is about to start.
    pub(super) fn request(&self) -> u64 {
        self.requested.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Sends the answer of read `number` for `workspace`, unless a newer read for it has already delivered.
    pub(super) fn deliver(
        &self,
        number: u64,
        workspace: String,
        updates: &mpsc::UnboundedSender<StoreUpdate>,
        result: Result<HostedReviewForBranch, Refusal>,
    ) {
        let mut delivered = self
            .delivered
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let newest = delivered.entry(workspace.clone()).or_default();
        if number <= *newest {
            return;
        }
        *newest = number;
        let _ = updates.send(StoreUpdate::HostedReview { workspace, result });
    }
}

/// One hosted-review call sent from the UI to the bridge runtime.
#[derive(Debug)]
pub(crate) enum HostedReviewCommand {
    ForBranch {
        workspace: String,
        reply: oneshot::Sender<Result<HostedReviewForBranch, Refusal>>,
    },
    EnqueueRefresh {
        workspace: String,
        active: bool,
        reply: oneshot::Sender<Result<HostedReviewRefreshQueued, Refusal>>,
    },
    RefreshNow {
        workspace: String,
        reply: oneshot::Sender<Result<HostedReviewForBranch, Refusal>>,
    },
    RateLimit {
        force: bool,
        reply: oneshot::Sender<Result<HostedReviewRateLimit, Refusal>>,
    },
}

impl ServiceHandle {
    /// `hosted_review.for_branch`: reads the pull or merge request of `workspace`'s branch and updates the store.
    pub async fn hosted_review_for_branch(
        &self,
        workspace: &str,
    ) -> Result<HostedReviewForBranch, Refusal> {
        self.ask(|reply| {
            Command::HostedReview(HostedReviewCommand::ForBranch {
                workspace: workspace.to_owned(),
                reply,
            })
        })
        .await
    }

    /// `hosted_review.enqueue_refresh`: queues a paced background refresh for `workspace` (decision 0200).
    pub async fn hosted_review_enqueue_refresh(
        &self,
        workspace: &str,
        active: bool,
    ) -> Result<HostedReviewRefreshQueued, Refusal> {
        self.ask(|reply| {
            Command::HostedReview(HostedReviewCommand::EnqueueRefresh {
                workspace: workspace.to_owned(),
                active,
                reply,
            })
        })
        .await
    }

    /// Queues a paced background refresh without waiting for the reply (for UI focus/click events).
    pub fn enqueue_hosted_review(&self, workspace: &str, active: bool) {
        let (reply, _) = oneshot::channel();
        self.send(Command::HostedReview(HostedReviewCommand::EnqueueRefresh {
            workspace: workspace.to_owned(),
            active,
            reply,
        }));
    }

    /// `hosted_review.refresh_now`: asks the provider now (within the 3-in-30s burst) and updates the store.
    pub async fn hosted_review_refresh_now(
        &self,
        workspace: &str,
    ) -> Result<HostedReviewForBranch, Refusal> {
        self.ask(|reply| {
            Command::HostedReview(HostedReviewCommand::RefreshNow {
                workspace: workspace.to_owned(),
                reply,
            })
        })
        .await
    }

    /// `hosted_review.rate_limit`: reads the host's `gh` request budget and active pause state (decision 0189).
    pub async fn hosted_review_rate_limit(
        &self,
        force: bool,
    ) -> Result<HostedReviewRateLimit, Refusal> {
        self.ask(|reply| Command::HostedReview(HostedReviewCommand::RateLimit { force, reply }))
            .await
    }
}

/// Whether `workspace` is an active git worktree eligible for branch review lookups.
pub(super) fn is_review_eligible(workspace: &Workspace) -> bool {
    workspace.kind == WorkspaceKind::Worktree
        && workspace.branch.is_some()
        && workspace.state != WorkspaceState::Removing
        && !workspace.missing
        && !workspace.archived
}

/// Orders eligible workspaces for `hosted_review.enqueue_refresh` after a resync: active workspaces
/// (those with a non-archived session or marked pinned) first, then inactive ones, capped at [`MAX_RESYNC_QUEUE`].
pub(super) fn resync_refresh_targets(
    workspaces: &[Workspace],
    sessions: &[AgentSession],
) -> Vec<HostedReviewRefreshParams> {
    let active_workspaces: HashSet<&str> = sessions
        .iter()
        .filter(|session| !session.archived)
        .map(|session| session.workspace_id.as_str())
        .collect();
    let mut active = Vec::new();
    let mut inactive = Vec::new();
    for workspace in workspaces.iter().filter(|ws| is_review_eligible(ws)) {
        let is_active = workspace.pinned || active_workspaces.contains(workspace.id.as_str());
        let params = HostedReviewRefreshParams {
            workspace: workspace.id.clone(),
            active: is_active,
        };
        if is_active {
            active.push(params);
        } else {
            inactive.push(params);
        }
    }
    active.extend(inactive);
    active.truncate(MAX_RESYNC_QUEUE);
    active
}

/// Queues every eligible workspace on the server's paced refresh queue in the background (decision 0200).
pub(super) fn enqueue_resync(client: &Client, workspaces: &[Workspace], sessions: &[AgentSession]) {
    if !client.has_capability(capabilities::HOSTED_REVIEW_REFRESH) {
        return;
    }
    let targets = resync_refresh_targets(workspaces, sessions);
    if targets.is_empty() {
        return;
    }
    let client = client.clone();
    tokio::spawn(async move {
        for params in targets {
            match client.hosted_review_enqueue_refresh(&params).await {
                Ok(queued) if !queued.queued => break,
                Ok(_) => {}
                Err(ClientError::CapabilityMissing { .. }) => break,
                Err(_) => break,
            }
        }
    });
}

/// Queues a single eligible workspace for a paced background refresh (decision 0200).
pub(super) fn enqueue_workspace(client: &Client, workspace: &Workspace, active: bool) {
    if !client.has_capability(capabilities::HOSTED_REVIEW_REFRESH) || !is_review_eligible(workspace)
    {
        return;
    }
    let client = client.clone();
    let params = HostedReviewRefreshParams {
        workspace: workspace.id.clone(),
        active,
    };
    tokio::spawn(async move {
        let _ = client.hosted_review_enqueue_refresh(&params).await;
    });
}

/// Reads `hosted_review.for_branch` in the background after `hosted_review.changed` and delivers it in order.
pub(super) fn read_in_background(
    client: &Client,
    workspace: &str,
    updates: &mpsc::UnboundedSender<StoreUpdate>,
    order: &Arc<HostedReviewFreshness>,
) {
    if !client.has_capability(capabilities::HOSTED_REVIEW) {
        return;
    }
    let (client, workspace) = (client.clone(), workspace.to_owned());
    let updates = updates.clone();
    let order = Arc::clone(order);
    let number = order.request();
    tokio::spawn(async move {
        let result = client
            .hosted_review_for_branch(&HostedReviewWorkspaceParams {
                workspace: workspace.clone(),
            })
            .await
            .map_err(|error| Refusal::from(&error));
        order.deliver(number, workspace, &updates, result);
    });
}

/// Runs one hosted-review command on its own task so slow provider calls never stall the event loop.
pub(super) fn spawn_call(
    client: &Client,
    command: HostedReviewCommand,
    updates: &mpsc::UnboundedSender<StoreUpdate>,
    order: &Arc<HostedReviewFreshness>,
) {
    let client = client.clone();
    let updates = updates.clone();
    let order = Arc::clone(order);
    tokio::spawn(async move {
        match command {
            HostedReviewCommand::ForBranch { workspace, reply } => {
                let number = order.request();
                let result = client
                    .hosted_review_for_branch(&HostedReviewWorkspaceParams {
                        workspace: workspace.clone(),
                    })
                    .await
                    .map_err(|error| Refusal::from(&error));
                order.deliver(number, workspace, &updates, result.clone());
                let _ = reply.send(result);
            }
            HostedReviewCommand::EnqueueRefresh {
                workspace,
                active,
                reply,
            } => {
                let result = client
                    .hosted_review_enqueue_refresh(&HostedReviewRefreshParams { workspace, active })
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            }
            HostedReviewCommand::RefreshNow { workspace, reply } => {
                let number = order.request();
                let result = client
                    .hosted_review_refresh_now(&HostedReviewWorkspaceParams {
                        workspace: workspace.clone(),
                    })
                    .await
                    .map_err(|error| Refusal::from(&error));
                order.deliver(number, workspace, &updates, result.clone());
                let _ = reply.send(result);
            }
            HostedReviewCommand::RateLimit { force, reply } => {
                let result = client
                    .hosted_review_rate_limit(&HostedReviewRateLimitParams { force })
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            }
        }
    });
}

/// Refuses a hosted-review command immediately while the bridge is disconnected.
pub(super) fn refuse_while_down(command: HostedReviewCommand, refusal: Refusal) {
    match command {
        HostedReviewCommand::ForBranch { reply, .. }
        | HostedReviewCommand::RefreshNow { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        HostedReviewCommand::EnqueueRefresh { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        HostedReviewCommand::RateLimit { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use massorca_protocol::methods::git::remotes::Provider;
    use massorca_protocol::methods::hosted_review::{
        HostedReview, HostedReviewChecks, HostedReviewStale, HostedReviewStaleReason,
        HostedReviewState,
    };
    use massorca_protocol::methods::workspaces::WorkspaceKind;

    use super::*;
    use crate::service::StoreState;
    use crate::service::fixtures::{agent, project, workspace};

    fn review(
        number: u64,
        checks: HostedReviewChecks,
        stale: Option<HostedReviewStale>,
    ) -> HostedReviewForBranch {
        HostedReviewForBranch::Review {
            provider: Provider::Github,
            review: HostedReview {
                number,
                title: format!("PR {number}"),
                state: HostedReviewState::Open,
                url: format!("https://github.com/acme/widgets/pull/{number}"),
                checks,
            },
            stale,
        }
    }

    #[test]
    fn resync_targets_prioritize_active_and_pinned_and_skip_ineligible() {
        let idle = workspace("w-idle", "p1", "idle", 1);
        let with_session = workspace("w-active", "p1", "active", 2);
        let mut pinned = workspace("w-pinned", "p1", "pinned", 3);
        pinned.pinned = true;

        let mut folder = workspace("w-folder", "p1", "folder", 4);
        folder.kind = WorkspaceKind::Folder;
        folder.branch = None;

        let mut archived = workspace("w-archived", "p1", "archived", 5);
        archived.archived = true;

        let mut missing = workspace("w-missing", "p1", "missing", 6);
        missing.missing = true;

        let mut removing = workspace("w-removing", "p1", "removing", 7);
        removing.state = WorkspaceState::Removing;

        let mut branchless = workspace("w-nobranch", "p1", "detached", 8);
        branchless.branch = None;

        let mut archived_session = agent("s-arch", "w-idle", 1);
        archived_session.archived = true;
        let live_session = agent("s-live", "w-active", 2);

        let targets = resync_refresh_targets(
            &[
                idle,
                with_session,
                pinned,
                folder,
                archived,
                missing,
                removing,
                branchless,
            ],
            &[archived_session, live_session],
        );

        assert_eq!(
            targets,
            vec![
                HostedReviewRefreshParams {
                    workspace: "w-active".into(),
                    active: true,
                },
                HostedReviewRefreshParams {
                    workspace: "w-pinned".into(),
                    active: true,
                },
                HostedReviewRefreshParams {
                    workspace: "w-idle".into(),
                    active: false,
                },
            ]
        );
    }

    #[test]
    fn resync_targets_cap_at_the_64_entry_queue_limit() {
        let workspaces: Vec<Workspace> = (0..80)
            .map(|i| workspace(&format!("w-{i}"), "p1", &format!("b-{i}"), i))
            .collect();
        let targets = resync_refresh_targets(&workspaces, &[]);
        assert_eq!(targets.len(), MAX_RESYNC_QUEUE);
    }

    #[test]
    fn freshness_drops_out_of_order_answers_per_workspace() {
        let freshness = HostedReviewFreshness::default();
        let (tx, mut rx) = mpsc::unbounded_channel();

        let first = freshness.request();
        let second = freshness.request();
        freshness.deliver(
            second,
            "w1".into(),
            &tx,
            Ok(review(20, HostedReviewChecks::Passing, None)),
        );
        // Older response for the same workspace must be dropped.
        freshness.deliver(
            first,
            "w1".into(),
            &tx,
            Ok(review(10, HostedReviewChecks::Failing, None)),
        );
        // An older response for another workspace is still accepted because w2 has not delivered yet.
        freshness.deliver(
            first,
            "w2".into(),
            &tx,
            Ok(review(30, HostedReviewChecks::Pending, None)),
        );

        let one = rx.try_recv().expect("second delivery for w1");
        assert!(matches!(
            one,
            StoreUpdate::HostedReview {
                workspace,
                result: Ok(HostedReviewForBranch::Review { review: r, .. }),
            } if workspace == "w1" && r.number == 20
        ));
        let two = rx.try_recv().expect("first delivery for w2");
        assert!(matches!(
            two,
            StoreUpdate::HostedReview {
                workspace,
                result: Ok(HostedReviewForBranch::Review { review: r, .. }),
            } if workspace == "w2" && r.number == 30
        ));
        assert!(rx.try_recv().is_err(), "stale w1 delivery was dropped");
    }

    #[test]
    fn store_state_tracks_review_updates_stale_and_workspace_removal() {
        let now = Instant::now();
        let mut state = StoreState::default();
        state.apply(
            StoreUpdate::Resync {
                projects: vec![project("p1", "alpha")],
                workspaces: vec![workspace("w1", "p1", "feat", 1)],
            },
            now,
        );
        state.apply(StoreUpdate::HostedReviewOffered(true), now);
        state.apply(StoreUpdate::HostedReviewRefreshOffered(true), now);
        assert!(state.hosted_review_offered);
        assert!(state.hosted_review_refresh);

        state.apply(
            StoreUpdate::HostedReview {
                workspace: "w1".into(),
                result: Ok(review(
                    7,
                    HostedReviewChecks::Failing,
                    Some(HostedReviewStale {
                        reason: HostedReviewStaleReason::RateLimited,
                        answered_at: 100,
                        retry_at: Some(200),
                    }),
                )),
            },
            now,
        );
        assert!(matches!(
            state.hosted_review("w1"),
            Some(Ok(HostedReviewForBranch::Review {
                review: HostedReview { number: 7, .. },
                stale: Some(HostedReviewStale {
                    reason: HostedReviewStaleReason::RateLimited,
                    ..
                }),
                ..
            }))
        ));

        // Updates for unknown workspaces are ignored.
        state.apply(
            StoreUpdate::HostedReview {
                workspace: "ghost".into(),
                result: Ok(review(99, HostedReviewChecks::Passing, None)),
            },
            now,
        );
        assert!(state.hosted_review("ghost").is_none());

        // WorkspaceGone removes its hosted review entry.
        state.apply(StoreUpdate::WorkspaceGone("w1".into()), now);
        assert!(state.hosted_review("w1").is_none());
    }

    #[test]
    fn refuse_while_down_answers_all_commands() {
        let (tx, mut rx) = oneshot::channel();
        refuse_while_down(
            HostedReviewCommand::EnqueueRefresh {
                workspace: "w1".into(),
                active: true,
                reply: tx,
            },
            Refusal::unavailable("down"),
        );
        assert!(matches!(
            rx.try_recv(),
            Ok(Err(Refusal::Unavailable { .. }))
        ));
    }
}
