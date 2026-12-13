//! Live embedded browser control bridge (`browser.*`, capability `browser/1`).
//!
//! Tracks open embedded browser tabs reported by MassOrca Desktop and routes agent/CLI
//! `browser.tabs`, `browser.navigate`, `browser.eval`, and `browser.inspect` requests to the
//! connected Desktop host over its live `browser.host.subscribe` command stream.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use massorca_protocol::methods::browser::{
    self, BrowserEvalParams, BrowserEvalResult, BrowserHostCommand, BrowserHostCommandKind,
    BrowserHostRegisterParams, BrowserHostRegisterResult, BrowserHostReplyParams,
    BrowserHostReplyResult, BrowserHostSubscribeParams, BrowserInspectParams, BrowserInspectResult,
    BrowserNavigateParams, BrowserNavigateResult, BrowserTabInfo, BrowserTabsParams,
    BrowserTabsResult, MAX_RESULT_BYTES, MAX_SCRIPT_BYTES, MAX_SELECTOR_BYTES,
    is_allowed_agent_navigation_url,
};
use massorca_protocol::{ErrorBody, capabilities, codes};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::method::{StreamSource, encode};
use crate::owner::Owner;
use crate::permission::Permission;
use crate::registry::RegistrationHandle;

/// Maximum time an agent/CLI browser command waits for Desktop to respond.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
/// Maximum queued outbound browser commands for a single Desktop host.
const HOST_QUEUE_CAPACITY: usize = 32;
/// Maximum accepted `host_id` length.
const MAX_HOST_ID_BYTES: usize = 128;

const ERR_NO_TAB: &str = "browser.no_tab";
const ERR_TAB_NOT_FOUND: &str = "browser.tab_not_found";
const ERR_TIMEOUT: &str = "browser.timeout";
const ERR_COMMAND_FAILED: &str = "browser.command_failed";

pub(super) mod commands {
    use serde_json::json;

    use crate::commands::{CommandDescriptor, command};

    pub(crate) fn descriptors() -> Vec<CommandDescriptor> {
        vec![
            command(
                "browser.tabs",
                "List open tabs in MassOrca's embedded browser",
                "browser.tabs",
                json!({
                    "type": "object",
                    "properties": {
                        "workspace_id": { "type": "string", "description": "Optional workspace id filter" }
                    }
                }),
            ),
            command(
                "browser.navigate",
                "Navigate a live tab in MassOrca's embedded browser to a URL",
                "browser.navigate",
                json!({
                    "type": "object",
                    "required": ["url"],
                    "properties": {
                        "tab_id": { "type": "string", "description": "Optional tab id; defaults to the active embedded browser tab" },
                        "url": { "type": "string", "description": "Target http://, https://, or about:blank URL" }
                    }
                }),
            ),
            command(
                "browser.eval",
                "Evaluate JavaScript in a live tab of MassOrca's embedded browser and return JSON",
                "browser.eval",
                json!({
                    "type": "object",
                    "required": ["script"],
                    "properties": {
                        "tab_id": { "type": "string", "description": "Optional tab id; defaults to the active embedded browser tab" },
                        "script": { "type": "string", "description": "JavaScript expression or statements to run in the page" }
                    }
                }),
            ),
            command(
                "browser.inspect",
                "Inspect the page and matching DOM elements in MassOrca's embedded browser",
                "browser.inspect",
                json!({
                    "type": "object",
                    "properties": {
                        "tab_id": { "type": "string", "description": "Optional tab id; defaults to the active embedded browser tab" },
                        "selector": { "type": "string", "description": "Optional CSS selector to match elements on the page" }
                    }
                }),
            ),
        ]
    }
}

#[derive(Debug)]
struct ConnectedHost {
    tabs: Vec<BrowserTabInfo>,
    commands_tx: Option<mpsc::Sender<Value>>,
    stream_token: u64,
}

#[derive(Debug)]
struct PendingCommand {
    host_id: String,
    reply: oneshot::Sender<BrowserHostReplyParams>,
}

/// In-memory router connecting agent RPC calls to live MassOrca Desktop embedded browser hosts.
#[derive(Debug, Default)]
struct BrowserHub {
    hosts: Mutex<BTreeMap<String, ConnectedHost>>,
    pending: Mutex<HashMap<String, PendingCommand>>,
    next_id: AtomicU64,
}

impl BrowserHub {
    fn new() -> Self {
        Self::default()
    }

    fn next_token(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn register_tabs(&self, host_id: String, tabs: Vec<BrowserTabInfo>) -> usize {
        let count = tabs.len();
        let mut hosts = self
            .hosts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = hosts.entry(host_id).or_insert_with(|| ConnectedHost {
            tabs: Vec::new(),
            commands_tx: None,
            stream_token: 0,
        });
        entry.tabs = tabs;
        count
    }

    fn attach_host_stream(self: &Arc<Self>, host_id: String) -> StreamSource {
        let (tx, rx) = mpsc::channel(HOST_QUEUE_CAPACITY);
        let token = self.next_token();
        {
            let mut hosts = self
                .hosts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let entry = hosts
                .entry(host_id.clone())
                .or_insert_with(|| ConnectedHost {
                    tabs: Vec::new(),
                    commands_tx: None,
                    stream_token: 0,
                });
            entry.commands_tx = Some(tx.clone());
            entry.stream_token = token;
        }
        let hub = Arc::clone(self);
        tokio::spawn(async move {
            tx.closed().await;
            hub.detach_host_stream(&host_id, token);
        });
        rx
    }

    fn detach_host_stream(&self, host_id: &str, token: u64) {
        let should_fail_pending = {
            let mut hosts = self
                .hosts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(entry) = hosts.get(host_id)
                && entry.stream_token == token
            {
                hosts.remove(host_id);
                true
            } else {
                false
            }
        };
        if should_fail_pending {
            let orphaned: Vec<(String, oneshot::Sender<BrowserHostReplyParams>)> = {
                let mut pending = self
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let keys: Vec<String> = pending
                    .iter()
                    .filter(|(_, item)| item.host_id == host_id)
                    .map(|(id, _)| id.clone())
                    .collect();
                keys.into_iter()
                    .filter_map(|id| pending.remove(&id).map(|item| (id, item.reply)))
                    .collect()
            };
            for (request_id, tx) in orphaned {
                let _ = tx.send(BrowserHostReplyParams {
                    request_id,
                    ok: false,
                    result: None,
                    error: Some(
                        "MassOrca Desktop disconnected before the browser command finished"
                            .to_owned(),
                    ),
                });
            }
        }
    }

    fn list_tabs(&self, workspace_filter: Option<&str>) -> BrowserTabsResult {
        let hosts = self
            .hosts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut host_connected = false;
        let mut tabs = Vec::new();
        for host in hosts.values() {
            if host.commands_tx.as_ref().is_some_and(|tx| !tx.is_closed()) {
                host_connected = true;
                for tab in &host.tabs {
                    if workspace_filter.is_none_or(|ws| tab.workspace_id.as_deref() == Some(ws)) {
                        tabs.push(tab.clone());
                    }
                }
            }
        }
        BrowserTabsResult {
            host_connected,
            tabs,
        }
    }

    fn resolve_target(
        &self,
        requested_tab_id: Option<&str>,
    ) -> Result<(String, String, mpsc::Sender<Value>), ErrorBody> {
        let hosts = self
            .hosts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut any_connected = false;
        let mut first_tab: Option<(String, String, mpsc::Sender<Value>)> = None;
        let mut active_tab: Option<(String, String, mpsc::Sender<Value>)> = None;

        for (host_id, host) in hosts.iter() {
            let Some(tx) = host.commands_tx.as_ref().filter(|tx| !tx.is_closed()) else {
                continue;
            };
            any_connected = true;
            for tab in &host.tabs {
                if let Some(wanted) = requested_tab_id {
                    if tab.tab_id == wanted {
                        return Ok((host_id.clone(), tab.tab_id.clone(), tx.clone()));
                    }
                } else {
                    if tab.active && active_tab.is_none() {
                        active_tab = Some((host_id.clone(), tab.tab_id.clone(), tx.clone()));
                    }
                    if first_tab.is_none() {
                        first_tab = Some((host_id.clone(), tab.tab_id.clone(), tx.clone()));
                    }
                }
            }
        }

        if let Some(wanted) = requested_tab_id {
            if !any_connected {
                return Err(ErrorBody::new(
                    ERR_NO_TAB,
                    "MassOrca Desktop is not connected with an open embedded browser tab; open a Browser tab in the Work panel first",
                ));
            }
            return Err(ErrorBody::new(
                ERR_TAB_NOT_FOUND,
                format!(
                    "no open embedded browser tab with id '{wanted}'; run `massorca browser tabs` to list open tabs"
                ),
            ));
        }

        active_tab.or(first_tab).ok_or_else(|| {
            if any_connected {
                ErrorBody::new(
                    ERR_NO_TAB,
                    "no embedded browser tab is currently open in MassOrca Desktop; open a Browser tab in the Work panel first",
                )
            } else {
                ErrorBody::new(
                    ERR_NO_TAB,
                    "MassOrca Desktop is not connected with an open embedded browser tab; open a Browser tab in the Work panel first",
                )
            }
        })
    }

    fn resolve_reply(&self, reply: BrowserHostReplyParams) -> bool {
        let entry = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            pending.remove(&reply.request_id)
        };
        match entry {
            Some(item) => item.reply.send(reply).is_ok(),
            None => false,
        }
    }

    async fn dispatch_command<R: DeserializeOwned>(
        &self,
        tab_id: Option<&str>,
        command: BrowserHostCommandKind,
        timeout: Duration,
    ) -> Result<R, ErrorBody> {
        let (host_id, resolved_tab_id, tx) = self.resolve_target(tab_id)?;
        let request_id = format!("brw-{}", self.next_token());
        let wire = BrowserHostCommand {
            request_id: request_id.clone(),
            tab_id: resolved_tab_id,
            command,
        };
        let encoded = encode(&wire)?;
        let (reply_tx, reply_rx) = oneshot::channel();
        {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            pending.insert(
                request_id.clone(),
                PendingCommand {
                    host_id,
                    reply: reply_tx,
                },
            );
        }
        if tx.send(encoded).await.is_err() {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            pending.remove(&request_id);
            return Err(ErrorBody::new(
                ERR_NO_TAB,
                "MassOrca Desktop browser host disconnected while dispatching command",
            ));
        }
        let reply = match tokio::time::timeout(timeout, reply_rx).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => {
                return Err(ErrorBody::new(
                    ERR_COMMAND_FAILED,
                    "embedded browser command was cancelled before replying",
                ));
            }
            Err(_) => {
                let mut pending = self
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                pending.remove(&request_id);
                return Err(ErrorBody::new(
                    ERR_TIMEOUT,
                    format!(
                        "embedded browser command timed out after {}s; ensure the browser tab is loaded and responsive",
                        timeout.as_secs()
                    ),
                ));
            }
        };
        if !reply.ok {
            let message = reply
                .error
                .filter(|msg| !msg.trim().is_empty())
                .unwrap_or_else(|| "embedded browser command failed".to_owned());
            return Err(ErrorBody::new(ERR_COMMAND_FAILED, message));
        }
        let payload = reply.result.unwrap_or(Value::Null);
        serde_json::from_value(payload).map_err(|err| {
            ErrorBody::new(
                codes::INTERNAL,
                format!("browser host returned malformed result payload: {err}"),
            )
        })
    }
}

fn validate_host_id(host_id: &str) -> Result<String, ErrorBody> {
    let trimmed = host_id.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_HOST_ID_BYTES {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            format!("host_id must be 1..={MAX_HOST_ID_BYTES} bytes"),
        ));
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let methods = &registries.methods;
    let cap = capabilities::BROWSER;
    let hub = Arc::new(BrowserHub::new());

    let tabs_hub = Arc::clone(&hub);
    let nav_hub = Arc::clone(&hub);
    let eval_hub = Arc::clone(&hub);
    let inspect_hub = Arc::clone(&hub);
    let reg_hub = Arc::clone(&hub);
    let sub_hub = Arc::clone(&hub);
    let reply_hub = Arc::clone(&hub);

    Ok(vec![
        registries.capabilities.register(cap, Owner::Core)?,
        methods.register(
            Owner::Core,
            browser::TABS,
            cap,
            Permission::Read,
            move |_ctx: RequestCtx, params: BrowserTabsParams| {
                let hub = Arc::clone(&tabs_hub);
                async move {
                    let filter = params
                        .workspace_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    Ok(hub.list_tabs(filter))
                }
            },
        )?,
        methods.register(
            Owner::Core,
            browser::NAVIGATE,
            cap,
            Permission::Workspace,
            move |_ctx: RequestCtx, params: BrowserNavigateParams| {
                let hub = Arc::clone(&nav_hub);
                async move {
                    let url = params.url.trim().to_owned();
                    if !is_allowed_agent_navigation_url(&url) {
                        return Err(ErrorBody::new(
                            codes::REQUEST_INVALID_PARAMS,
                            "url must be a valid http://, https://, or about:blank address",
                        ));
                    }
                    let tab_id = params
                        .tab_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    hub.dispatch_command::<BrowserNavigateResult>(
                        tab_id,
                        BrowserHostCommandKind::Navigate { url },
                        COMMAND_TIMEOUT,
                    )
                    .await
                }
            },
        )?,
        methods.register(
            Owner::Core,
            browser::EVAL,
            cap,
            Permission::Workspace,
            move |_ctx: RequestCtx, params: BrowserEvalParams| {
                let hub = Arc::clone(&eval_hub);
                async move {
                    if params.script.trim().is_empty() {
                        return Err(ErrorBody::new(
                            codes::REQUEST_INVALID_PARAMS,
                            "script must not be empty",
                        ));
                    }
                    if params.script.len() > MAX_SCRIPT_BYTES {
                        return Err(ErrorBody::new(
                            codes::REQUEST_INVALID_PARAMS,
                            format!("script exceeds {MAX_SCRIPT_BYTES} byte limit"),
                        ));
                    }
                    let tab_id = params
                        .tab_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    hub.dispatch_command::<BrowserEvalResult>(
                        tab_id,
                        BrowserHostCommandKind::Eval {
                            script: params.script,
                        },
                        COMMAND_TIMEOUT,
                    )
                    .await
                }
            },
        )?,
        methods.register(
            Owner::Core,
            browser::INSPECT,
            cap,
            Permission::Read,
            move |_ctx: RequestCtx, params: BrowserInspectParams| {
                let hub = Arc::clone(&inspect_hub);
                async move {
                    let selector = params
                        .selector
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    if let Some(sel) = selector.as_deref()
                        && sel.len() > MAX_SELECTOR_BYTES
                    {
                        return Err(ErrorBody::new(
                            codes::REQUEST_INVALID_PARAMS,
                            format!("selector exceeds {MAX_SELECTOR_BYTES} byte limit"),
                        ));
                    }
                    let tab_id = params
                        .tab_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    hub.dispatch_command::<BrowserInspectResult>(
                        tab_id,
                        BrowserHostCommandKind::Inspect { selector },
                        COMMAND_TIMEOUT,
                    )
                    .await
                }
            },
        )?,
        methods.register(
            Owner::Core,
            browser::HOST_REGISTER,
            cap,
            Permission::HostAdmin,
            move |_ctx: RequestCtx, params: BrowserHostRegisterParams| {
                let hub = Arc::clone(&reg_hub);
                async move {
                    let host_id = validate_host_id(&params.host_id)?;
                    let tab_count = hub.register_tabs(host_id, params.tabs);
                    Ok(BrowserHostRegisterResult { tab_count })
                }
            },
        )?,
        methods.register_stream(
            Owner::Core,
            browser::HOST_SUBSCRIBE,
            cap,
            Permission::HostAdmin,
            move |_ctx: RequestCtx, params: BrowserHostSubscribeParams| {
                let hub = Arc::clone(&sub_hub);
                async move {
                    let host_id = validate_host_id(&params.host_id)?;
                    Ok(hub.attach_host_stream(host_id))
                }
            },
        )?,
        methods.register(
            Owner::Core,
            browser::HOST_REPLY,
            cap,
            Permission::HostAdmin,
            move |_ctx: RequestCtx, params: BrowserHostReplyParams| {
                let hub = Arc::clone(&reply_hub);
                async move {
                    if params.request_id.trim().is_empty() {
                        return Err(ErrorBody::new(
                            codes::REQUEST_INVALID_PARAMS,
                            "request_id must not be empty",
                        ));
                    }
                    if let Some(result) = &params.result {
                        let encoded = serde_json::to_vec(result).unwrap_or_default();
                        if encoded.len() > MAX_RESULT_BYTES {
                            let accepted = hub.resolve_reply(BrowserHostReplyParams {
                                request_id: params.request_id,
                                ok: false,
                                result: None,
                                error: Some(format!(
                                    "browser command result exceeded {MAX_RESULT_BYTES} bytes"
                                )),
                            });
                            return Ok(BrowserHostReplyResult { accepted });
                        }
                    }
                    let accepted = hub.resolve_reply(params);
                    Ok(BrowserHostReplyResult { accepted })
                }
            },
        )?,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_tab(id: &str, url: &str, active: bool, ws: &str) -> BrowserTabInfo {
        BrowserTabInfo {
            tab_id: id.to_owned(),
            url: url.to_owned(),
            title: format!("Title {id}"),
            active,
            workspace_id: Some(ws.to_owned()),
            session_id: Some("s1".to_owned()),
        }
    }

    #[tokio::test]
    async fn browser_hub_lists_tabs_and_routes_eval_to_active_or_named_tab() {
        let hub = Arc::new(BrowserHub::new());
        assert!(!hub.list_tabs(None).host_connected);

        let mut stream = hub.attach_host_stream("desktop-1".to_owned());
        hub.register_tabs(
            "desktop-1".to_owned(),
            vec![
                sample_tab("browser-1", "https://example.com", false, "w1"),
                sample_tab("browser-2", "https://www.google.com/", true, "w2"),
            ],
        );

        let all = hub.list_tabs(None);
        assert!(all.host_connected);
        assert_eq!(all.tabs.len(), 2);
        assert_eq!(hub.list_tabs(Some("w2")).tabs.len(), 1);

        // Dispatch eval without tab_id -> routes to active tab `browser-2`.
        let hub_for_reply = Arc::clone(&hub);
        let responder = tokio::spawn(async move {
            let raw = stream.recv().await.expect("command pushed");
            let cmd: BrowserHostCommand = serde_json::from_value(raw).expect("valid command");
            assert_eq!(cmd.tab_id, "browser-2");
            assert!(matches!(
                cmd.command,
                BrowserHostCommandKind::Eval { ref script } if script == "document.title"
            ));
            let accepted = hub_for_reply.resolve_reply(BrowserHostReplyParams {
                request_id: cmd.request_id,
                ok: true,
                result: Some(json!({
                    "tab_id": "browser-2",
                    "url": "https://www.google.com/",
                    "value": "Guugle"
                })),
                error: None,
            });
            assert!(accepted);
        });

        let eval_result: BrowserEvalResult = hub
            .dispatch_command(
                None,
                BrowserHostCommandKind::Eval {
                    script: "document.title".to_owned(),
                },
                Duration::from_secs(2),
            )
            .await
            .expect("eval succeeds");
        responder.await.expect("responder finishes");
        assert_eq!(eval_result.tab_id, "browser-2");
        assert_eq!(eval_result.value, json!("Guugle"));
    }

    #[tokio::test]
    async fn browser_hub_returns_clear_errors_for_missing_tab_timeout_and_host_disconnect() {
        let hub = Arc::new(BrowserHub::new());
        let no_host = hub
            .dispatch_command::<BrowserEvalResult>(
                None,
                BrowserHostCommandKind::Eval {
                    script: "1+1".to_owned(),
                },
                Duration::from_millis(50),
            )
            .await
            .expect_err("no host error");
        assert_eq!(no_host.code, ERR_NO_TAB);

        let mut stream = hub.attach_host_stream("desktop-1".to_owned());
        hub.register_tabs(
            "desktop-1".to_owned(),
            vec![sample_tab("browser-1", "https://example.com", true, "w1")],
        );

        let missing = hub
            .dispatch_command::<BrowserEvalResult>(
                Some("browser-99"),
                BrowserHostCommandKind::Eval {
                    script: "1+1".to_owned(),
                },
                Duration::from_millis(50),
            )
            .await
            .expect_err("missing tab error");
        assert_eq!(missing.code, ERR_TAB_NOT_FOUND);

        // Timeout when host does not reply.
        let timed_out = hub
            .dispatch_command::<BrowserEvalResult>(
                None,
                BrowserHostCommandKind::Eval {
                    script: "1+1".to_owned(),
                },
                Duration::from_millis(40),
            )
            .await
            .expect_err("timeout error");
        assert_eq!(timed_out.code, ERR_TIMEOUT);
        // Drain the timed-out command from stream.
        let _ = stream.recv().await;

        // Dropping the host stream immediately fails in-flight commands and clears tabs.
        let hub_for_call = Arc::clone(&hub);
        let pending_call = tokio::spawn(async move {
            hub_for_call
                .dispatch_command::<BrowserEvalResult>(
                    None,
                    BrowserHostCommandKind::Eval {
                        script: "2+2".to_owned(),
                    },
                    Duration::from_secs(5),
                )
                .await
        });
        let _ = stream.recv().await.expect("command arrived");
        drop(stream);

        let disconnect_err = pending_call
            .await
            .expect("join")
            .expect_err("host disconnect fails pending command");
        assert_eq!(disconnect_err.code, ERR_COMMAND_FAILED);
        assert!(disconnect_err.message.contains("disconnected"));
    }
}
