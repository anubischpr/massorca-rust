//! Service bridge calls for the Tasks page: listing Bot Team tasks, creating tasks from the
//! Tasks composer, loading orchestration runs and their tasks, and checking hosted provider status.

use std::sync::Arc;

use massorca_client::{Client, ClientError};
use massorca_protocol::methods::hosted_review::{
    HostedReviewProviderStatus, HostedReviewProviderStatusParams,
};
use massorca_protocol::methods::orchestration::{RunDetails, RunRef};
use massorca_protocol::methods::tasks::{Task, TaskCreateParams, TaskListParams};
use tokio::sync::{mpsc, oneshot};

use super::Refusal;
use super::bridge::{Command, ServiceHandle};
use super::teams::{self, Sequence};
use super::update::StoreUpdate;

/// Requests the Tasks page issues through the service bridge.
#[derive(Debug)]
pub(crate) enum TaskCommand {
    /// Lists Bot Team tasks across teams (`task.list`).
    ListTasks {
        params: TaskListParams,
        reply: oneshot::Sender<Result<Vec<Task>, Refusal>>,
    },
    /// Creates a task on a Bot Team board (`task.create`), then refreshes teams state.
    CreateTask {
        params: TaskCreateParams,
        reply: oneshot::Sender<Result<Task, Refusal>>,
    },
    /// Lists orchestration runs and loads each run's details (`orchestration.run_list` + `run_show`).
    ListOrchestrationRuns {
        reply: oneshot::Sender<Result<Vec<RunDetails>, Refusal>>,
    },
    /// Queries hosted review provider CLI sign-in status (`hosted_review.provider_status`).
    ProviderStatus {
        reply: oneshot::Sender<Result<Vec<HostedReviewProviderStatus>, Refusal>>,
    },
}

/// Runs one Tasks page RPC call asynchronously on the bridge runtime.
pub(super) fn spawn_call(
    client: &Client,
    command: TaskCommand,
    updates: &mpsc::UnboundedSender<StoreUpdate>,
    team_reads: &Arc<Sequence>,
) {
    let client = client.clone();
    match command {
        TaskCommand::ListTasks { params, reply } => {
            tokio::spawn(async move {
                let answer = match client.task_list(&params).await {
                    Ok(list) => Ok(list.tasks),
                    Err(ClientError::CapabilityMissing { .. }) => Ok(Vec::new()),
                    Err(error) => Err(Refusal::from(&error)),
                };
                let _ = reply.send(answer);
            });
        }
        TaskCommand::CreateTask { params, reply } => {
            let updates = updates.clone();
            let team_reads = Arc::clone(team_reads);
            tokio::spawn(async move {
                let answer = match client.task_create(&params).await {
                    Ok(task) => {
                        if let Ok(read) = teams::read(&client, &team_reads).await {
                            let _ = updates.send(StoreUpdate::Teams(read));
                        }
                        Ok(task)
                    }
                    Err(error) => Err(Refusal::from(&error)),
                };
                let _ = reply.send(answer);
            });
        }
        TaskCommand::ListOrchestrationRuns { reply } => {
            tokio::spawn(async move {
                let answer = load_orchestration_runs(&client).await;
                let _ = reply.send(answer);
            });
        }
        TaskCommand::ProviderStatus { reply } => {
            tokio::spawn(async move {
                let params = HostedReviewProviderStatusParams { workspace: None };
                let answer = match client.hosted_review_provider_status(&params).await {
                    Ok(list) => Ok(list.providers),
                    Err(ClientError::CapabilityMissing { .. }) => Ok(Vec::new()),
                    Err(error) => Err(Refusal::from(&error)),
                };
                let _ = reply.send(answer);
            });
        }
    }
}

async fn load_orchestration_runs(client: &Client) -> Result<Vec<RunDetails>, Refusal> {
    let list = match client.orchestration_run_list().await {
        Ok(list) => list,
        Err(ClientError::CapabilityMissing { .. }) => return Ok(Vec::new()),
        Err(error) => return Err(Refusal::from(&error)),
    };
    let mut details = Vec::with_capacity(list.runs.len());
    for run in list.runs {
        match client.orchestration_run_show(&RunRef { run: run.id }).await {
            Ok(detail) => details.push(detail),
            Err(ClientError::CapabilityMissing { .. }) => return Ok(Vec::new()),
            // A run removed concurrently while refreshing is skipped rather than failing the whole list.
            Err(ClientError::Remote(body)) if body.code.ends_with(".not_found") => continue,
            Err(error) => return Err(Refusal::from(&error)),
        }
    }
    Ok(details)
}

/// Refuses a Tasks page call immediately while the bridge service connection is down.
pub(super) fn refuse(command: TaskCommand, refusal: &Refusal) {
    match command {
        TaskCommand::ListTasks { reply, .. } => {
            let _ = reply.send(Err(refusal.clone()));
        }
        TaskCommand::CreateTask { reply, .. } => {
            let _ = reply.send(Err(refusal.clone()));
        }
        TaskCommand::ListOrchestrationRuns { reply } => {
            let _ = reply.send(Err(refusal.clone()));
        }
        TaskCommand::ProviderStatus { reply } => {
            let _ = reply.send(Err(refusal.clone()));
        }
    }
}

impl ServiceHandle {
    /// Lists Bot Team tasks (`task.list`).
    pub async fn tasks_list(&self, params: TaskListParams) -> Result<Vec<Task>, Refusal> {
        self.ask(|reply| Command::Tasks(TaskCommand::ListTasks { params, reply }))
            .await
    }

    /// Creates a Bot Team task (`task.create`).
    pub async fn create_task(&self, params: TaskCreateParams) -> Result<Task, Refusal> {
        self.ask(|reply| Command::Tasks(TaskCommand::CreateTask { params, reply }))
            .await
    }

    /// Lists orchestration runs and their tasks (`orchestration.run_list` + `orchestration.run_show`).
    pub async fn orchestration_runs_with_tasks(&self) -> Result<Vec<RunDetails>, Refusal> {
        self.ask(|reply| Command::Tasks(TaskCommand::ListOrchestrationRuns { reply }))
            .await
    }

    /// Returns CLI provider sign-in statuses for hosted trackers (`hosted_review.provider_status`).
    pub async fn hosted_provider_status(&self) -> Result<Vec<HostedReviewProviderStatus>, Refusal> {
        self.ask(|reply| Command::Tasks(TaskCommand::ProviderStatus { reply }))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuse_returns_connection_refusal_to_every_tasks_command_variant() {
        let refusal = Refusal::unavailable("service is down");

        let (tx, rx) = oneshot::channel();
        refuse(
            TaskCommand::ListTasks {
                params: TaskListParams::default(),
                reply: tx,
            },
            &refusal,
        );
        assert_eq!(rx.blocking_recv().unwrap(), Err(refusal.clone()));

        let (tx, rx) = oneshot::channel();
        refuse(
            TaskCommand::CreateTask {
                params: TaskCreateParams {
                    team: "t1".to_owned(),
                    title: "Ship it".to_owned(),
                    body: None,
                    bot: None,
                    project: None,
                    origin: None,
                },
                reply: tx,
            },
            &refusal,
        );
        assert_eq!(rx.blocking_recv().unwrap(), Err(refusal.clone()));

        let (tx, rx) = oneshot::channel();
        refuse(TaskCommand::ListOrchestrationRuns { reply: tx }, &refusal);
        assert_eq!(rx.blocking_recv().unwrap(), Err(refusal.clone()));

        let (tx, rx) = oneshot::channel();
        refuse(TaskCommand::ProviderStatus { reply: tx }, &refusal);
        assert_eq!(rx.blocking_recv().unwrap(), Err(refusal));
    }
}
