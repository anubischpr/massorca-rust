//! The wire of a workspace create's startup agent (decision 0175, capability `workspace-startup-agent/1`).

use massorca_protocol::capabilities;
use massorca_protocol::methods::agents::{AgentSession, AgentStartParams};
use massorca_protocol::methods::workspaces::{
    StartupAgentOutcome, WorkspaceCreateParams, WorkspaceStartupAgent,
};
use serde_json::json;

#[test]
fn the_capability_name_matches_the_wire() {
    assert_eq!(
        capabilities::WORKSPACE_STARTUP_AGENT,
        "workspace-startup-agent/1"
    );
}

#[test]
fn a_create_without_a_startup_agent_keeps_its_wire_shape() {
    let params: WorkspaceCreateParams =
        serde_json::from_value(json!({ "project": "notes", "name": "main" })).expect("decodes");
    assert_eq!(params.startup_agent, None);
    let wire = serde_json::to_value(&params).expect("encodes");
    assert!(wire.get("startup_agent").is_none(), "{wire}");
}

#[test]
fn a_startup_agent_names_only_what_it_sets() {
    let bare: WorkspaceCreateParams = serde_json::from_value(json!({
        "project": "notes",
        "startup_agent": { "kind": "claude" }
    }))
    .expect("decodes");
    assert_eq!(
        bare.startup_agent,
        Some(WorkspaceStartupAgent {
            kind: "claude".to_owned(),
            prompt: None,
            chat: false,
            account: None,
            model: None,
            permission_mode: None,
            effort: None,
            fast: None,
        })
    );
    assert_eq!(
        serde_json::to_value(&bare).expect("encodes")["startup_agent"],
        json!({ "kind": "claude" })
    );

    let full = json!({
        "kind": "claude",
        "prompt": "fix the login redirect",
        "chat": true,
        "account": "work",
        "model": "big",
        "permission_mode": "auto",
        "effort": "high",
        "fast": true
    });
    let decoded: WorkspaceStartupAgent = serde_json::from_value(full.clone()).expect("decodes");
    assert_eq!(serde_json::to_value(&decoded).expect("encodes"), full);
}

#[test]
fn the_outcome_is_tagged_by_what_happened() {
    let refused = StartupAgentOutcome::NotStarted {
        code: "agent.kind_not_found".to_owned(),
        message: "no agent kind claude".to_owned(),
    };
    assert_eq!(
        serde_json::to_value(&refused).expect("encodes"),
        json!({
            "outcome": "not_started",
            "code": "agent.kind_not_found",
            "message": "no agent kind claude"
        })
    );

    let session = AgentSession {
        id: "session-1".to_owned(),
        kind: "claude".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        ..AgentSession::default()
    };
    let started = StartupAgentOutcome::Started {
        session: Box::new(session.clone()),
    };
    let wire = serde_json::to_value(&started).expect("encodes");
    assert_eq!(wire["outcome"], "started", "{wire}");
    assert_eq!(wire["session"]["workspace_id"], "workspace-1", "{wire}");
    let decoded: StartupAgentOutcome = serde_json::from_value(wire).expect("decodes");
    assert_eq!(decoded, started);

    let newer: StartupAgentOutcome =
        serde_json::from_value(json!({ "outcome": "parked" })).expect("decodes");
    assert_eq!(newer, StartupAgentOutcome::Unknown);
}

#[test]
fn agent_start_names_the_account_a_run_uses_when_it_is_given() {
    let start: AgentStartParams =
        serde_json::from_value(json!({ "workspace": "w", "kind": "claude" })).expect("decodes");
    assert_eq!(start.account, None);
    let named: AgentStartParams =
        serde_json::from_value(json!({ "workspace": "w", "kind": "claude", "account": "work" }))
            .expect("decodes");
    assert_eq!(named.account.as_deref(), Some("work"));
    assert_eq!(
        serde_json::to_value(&named).expect("encodes")["account"],
        "work"
    );
}
