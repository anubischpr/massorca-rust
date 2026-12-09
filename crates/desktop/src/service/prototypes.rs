//! Prototype catalog and set detail calls (`prototypes/1`, decision 0255): listing captured
//! prototype sets across workspaces, reading individual sets with bounded HTML, and keeping
//! `StoreState` in sync with `prototypes.changed` events.

use massorca_client::{Client, ClientError};
use massorca_protocol::capabilities;
use massorca_protocol::methods::prototypes::{
    PrototypeAnnotateParams, PrototypeAnnotateResult, PrototypeGetParams, PrototypeList,
    PrototypeListParams, PrototypeSet,
};
use tokio::sync::{mpsc, oneshot};

use super::bridge::{Command, ServiceHandle};
use super::refusal::Refusal;
use super::update::StoreUpdate;

/// One `prototype.*` call, answered on its oneshot with the service's answer or refusal.
#[derive(Debug)]
pub(crate) enum PrototypeCommand {
    List {
        params: PrototypeListParams,
        reply: oneshot::Sender<Result<PrototypeList, Refusal>>,
    },
    Get {
        params: PrototypeGetParams,
        reply: oneshot::Sender<Result<PrototypeSet, Refusal>>,
    },
    Annotate {
        params: Box<PrototypeAnnotateParams>,
        reply: oneshot::Sender<Result<PrototypeAnnotateResult, Refusal>>,
    },
}

/// Runs one `prototype.*` call on its own task, updating the store on full catalog refreshes.
pub(super) fn spawn_call(
    client: &Client,
    updates: &mpsc::UnboundedSender<StoreUpdate>,
    command: PrototypeCommand,
) {
    let client = client.clone();
    let updates = updates.clone();
    tokio::spawn(async move {
        match command {
            PrototypeCommand::List { params, reply } => {
                let is_full_catalog = params.workspace.is_none()
                    && params.project.is_none()
                    && params.agent.is_none()
                    && params.include_archived;
                let result = client
                    .prototype_list(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                if is_full_catalog && let Ok(list) = &result {
                    let _ = updates.send(StoreUpdate::PrototypesResync(list.clone()));
                }
                let _ = reply.send(result);
            }
            PrototypeCommand::Get { params, reply } => {
                let result = client
                    .prototype_get(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            }
            PrototypeCommand::Annotate { params, reply } => {
                let result = client
                    .prototype_annotate(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            }
        }
    });
}

/// Answers a `prototype.*` call while the service link is down.
pub(super) fn refuse(command: PrototypeCommand, refusal: Refusal) {
    match command {
        PrototypeCommand::List { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        PrototypeCommand::Get { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        PrototypeCommand::Annotate { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
    }
}

/// Lists all prototype sets (active and archived) on connect. Services without `prototypes/1`
/// return an empty list without failing the connection.
pub(super) async fn list_all(client: &Client) -> Result<PrototypeList, ClientError> {
    if !client.has_capability(capabilities::PROTOTYPES) {
        return Ok(PrototypeList::default());
    }
    match client
        .prototype_list(&PrototypeListParams {
            include_archived: true,
            ..Default::default()
        })
        .await
    {
        Ok(list) => Ok(list),
        Err(ClientError::Remote(_) | ClientError::Protocol(_)) => Ok(PrototypeList::default()),
        Err(error) => Err(error),
    }
}

/// Refreshes the prototype catalog after a `prototypes.changed` event.
pub(super) async fn refresh_for_event(client: &Client) -> Result<StoreUpdate, ClientError> {
    list_all(client).await.map(StoreUpdate::PrototypesResync)
}

impl ServiceHandle {
    /// `prototype.list`: lists captured prototype sets across workspaces or filtered by scope.
    pub async fn prototype_list(
        &self,
        params: PrototypeListParams,
    ) -> Result<PrototypeList, Refusal> {
        self.ask(|reply| Command::Prototypes(PrototypeCommand::List { params, reply }))
            .await
    }

    /// `prototype.get`: reads a captured prototype set, its directions, captured files, and pins.
    pub async fn prototype_get(&self, params: PrototypeGetParams) -> Result<PrototypeSet, Refusal> {
        self.ask(|reply| Command::Prototypes(PrototypeCommand::Get { params, reply }))
            .await
    }

    /// `prototype.annotate`: creates, updates, or deletes an element annotation pin on a prototype set.
    pub async fn prototype_annotate(
        &self,
        params: PrototypeAnnotateParams,
    ) -> Result<PrototypeAnnotateResult, Refusal> {
        self.ask(|reply| {
            Command::Prototypes(PrototypeCommand::Annotate {
                params: Box::new(params),
                reply,
            })
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuse_returns_unavailable_to_every_prototype_command() {
        let refusal = Refusal::unavailable("service is down");

        let (tx, rx) = oneshot::channel();
        refuse(
            PrototypeCommand::List {
                params: PrototypeListParams::default(),
                reply: tx,
            },
            refusal.clone(),
        );
        assert_eq!(rx.blocking_recv().unwrap(), Err(refusal.clone()));

        let (tx, rx) = oneshot::channel();
        refuse(
            PrototypeCommand::Get {
                params: PrototypeGetParams {
                    id: "set-1".to_owned(),
                    workspace: None,
                    include_html: true,
                },
                reply: tx,
            },
            refusal.clone(),
        );
        assert_eq!(rx.blocking_recv().unwrap(), Err(refusal.clone()));

        let (tx, rx) = oneshot::channel();
        refuse(
            PrototypeCommand::Annotate {
                params: Box::new(PrototypeAnnotateParams {
                    id: "set-1".to_owned(),
                    direction: Some("A".to_owned()),
                    selector: Some("button.cta".to_owned()),
                    ..Default::default()
                }),
                reply: tx,
            },
            refusal.clone(),
        );
        assert_eq!(rx.blocking_recv().unwrap(), Err(refusal));
    }
}
