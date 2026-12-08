//! `prototype.list`, `prototype.get`, and `prototype.annotate` over the service (PROTO-02, WS-41, decision 0255).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

use massorca_protocol::methods::events::{ChangeEvent, TOPIC_PROTOTYPES_CHANGED};
use massorca_protocol::methods::prototypes::{
    PrototypeAnnotateParams, PrototypeAnnotationAction, PrototypeGetParams, PrototypeListParams,
};
use massorca_protocol::{capabilities, codes};
use serde_json::json;

use super::common::remote_code;
use super::git_fixture::GitService;

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(path, content).expect("write file");
}

#[tokio::test]
async fn prototype_list_get_and_annotate_round_trip_and_publish_events() {
    let service = GitService::start().await;
    assert!(service.client.has_capability(capabilities::PROTOTYPES));

    let dir = service.dir();
    let set_dir = dir.join("prototypes/20261028-201500-k3f9q2");
    write_file(
        &set_dir.join("request.json"),
        &json!({
            "title": "Checkout Redesign",
            "prompt": "Explore two checkout layouts",
            "agent": "claude",
            "created_at_ms": 1000,
            "main_direction": "B",
            "starred_directions": ["A"]
        })
        .to_string(),
    );
    write_file(
        &set_dir.join("directions.json"),
        &json!({
            "A": { "name": "Single Column", "tradeoff": "Clear flow, longer scroll" },
            "B": { "name": "Two Column", "tradeoff": "Summary always visible" }
        })
        .to_string(),
    );
    write_file(&set_dir.join("A.html"), "<html><body>A</body></html>");
    write_file(&set_dir.join("B.html"), "<html><body>B1</body></html>");
    write_file(&set_dir.join("B-v2.html"), "<html><body>B2</body></html>");

    let archived_dir = dir.join("prototypes/20261027-100000-old001");
    write_file(
        &archived_dir.join("request.json"),
        &json!({ "title": "Old Draft", "agent": "codex", "archived": true, "created_at_ms": 500 })
            .to_string(),
    );
    write_file(&archived_dir.join("A.html"), "<html>Old</html>");

    // Default list excludes archived sets.
    let listed = service
        .client
        .prototype_list(&PrototypeListParams::default())
        .await
        .expect("prototype.list");
    assert_eq!(listed.active_count, 1);
    assert_eq!(listed.sets.len(), 1);
    let summary = &listed.sets[0];
    assert_eq!(summary.id, "20261028-201500-k3f9q2");
    assert_eq!(summary.workspace_id, service.workspace.id);
    assert_eq!(summary.title, "Checkout Redesign");
    assert_eq!(summary.agent.as_deref(), Some("claude"));
    assert_eq!(summary.direction_count, 2);
    assert_eq!(summary.main_direction.as_deref(), Some("B"));
    assert_eq!(summary.directions[1].latest_version, 2);
    assert_eq!(summary.directions[1].file, "B-v2.html");

    // `include_archived: true` returns both, keeping `active_count` at 1.
    let with_archived = service
        .client
        .prototype_list(&PrototypeListParams {
            include_archived: true,
            ..Default::default()
        })
        .await
        .expect("prototype.list archived");
    assert_eq!(with_archived.sets.len(), 2);
    assert_eq!(with_archived.active_count, 1);

    // Agent filter works case-insensitively.
    let codex_only = service
        .client
        .prototype_list(&PrototypeListParams {
            agent: Some("CODEX".to_owned()),
            include_archived: true,
            ..Default::default()
        })
        .await
        .expect("prototype.list agent filter");
    assert_eq!(codex_only.sets.len(), 1);
    assert_eq!(codex_only.sets[0].id, "20261027-100000-old001");

    // Subscribe to events before annotating.
    let mut events = service
        .client
        .subscribe_events()
        .await
        .expect("subscribe events");

    let mut edits = BTreeMap::new();
    edits.insert("fill".to_owned(), "#1d4ed8".to_owned());
    let created = service
        .client
        .prototype_annotate(&PrototypeAnnotateParams {
            id: "20261028-201500-k3f9q2".to_owned(),
            direction: Some("B".to_owned()),
            version: Some(2),
            selector: Some("button.pay".to_owned()),
            element_kind: Some("button".to_owned()),
            label: Some("Pay now".to_owned()),
            note: Some("Use brand blue".to_owned()),
            edits,
            viewport: Some("desktop".to_owned()),
            x: Some(0.5),
            y: Some(0.8),
            ..Default::default()
        })
        .await
        .expect("create pin");
    let pin = created.pin.expect("created pin");
    assert_eq!(pin.id, "pin-1");
    assert_eq!(created.pins.len(), 1);

    // Update the pin.
    let mut patch = BTreeMap::new();
    patch.insert("radius".to_owned(), "12px".to_owned());
    let updated = service
        .client
        .prototype_annotate(&PrototypeAnnotateParams {
            id: "20261028-201500-k3f9q2".to_owned(),
            pin_id: Some("pin-1".to_owned()),
            direction: Some("B".to_owned()),
            selector: Some("button.pay".to_owned()),
            note: Some("Updated note".to_owned()),
            edits: patch,
            ..Default::default()
        })
        .await
        .expect("update pin");
    let updated_pin = updated.pin.expect("updated pin");
    assert_eq!(updated_pin.note.as_deref(), Some("Updated note"));
    assert_eq!(
        updated_pin.edits.get("fill").map(String::as_str),
        Some("#1d4ed8")
    );
    assert_eq!(
        updated_pin.edits.get("radius").map(String::as_str),
        Some("12px")
    );

    // Read via prototype.get with HTML included.
    let full = service
        .client
        .prototype_get(&PrototypeGetParams {
            id: "20261028-201500-k3f9q2".to_owned(),
            workspace: None,
            include_html: true,
        })
        .await
        .expect("prototype.get");
    assert_eq!(full.pins.len(), 1);
    assert_eq!(full.pins[0].id, "pin-1");
    assert_eq!(
        full.direction_html.get("B").map(String::as_str),
        Some("<html><body>B2</body></html>")
    );

    // Delete the pin.
    let deleted = service
        .client
        .prototype_annotate(&PrototypeAnnotateParams {
            id: "20261028-201500-k3f9q2".to_owned(),
            action: PrototypeAnnotationAction::Delete,
            pin_id: Some("pin-1".to_owned()),
            ..Default::default()
        })
        .await
        .expect("delete pin");
    assert!(deleted.pins.is_empty());

    // Deleting again fails with prototype.pin_not_found.
    let err = service
        .client
        .prototype_annotate(&PrototypeAnnotateParams {
            id: "20261028-201500-k3f9q2".to_owned(),
            action: PrototypeAnnotationAction::Delete,
            pin_id: Some("pin-1".to_owned()),
            ..Default::default()
        })
        .await
        .expect_err("pin gone");
    assert_eq!(remote_code(&err), codes::PROTOTYPE_PIN_NOT_FOUND);

    // Verify prototypes.changed events arrived for the three mutations.
    let mut proto_events = 0;
    while proto_events < 3 {
        let item = tokio::time::timeout(Duration::from_secs(5), events.next())
            .await
            .expect("event arrives")
            .expect("stream open")
            .expect("valid json");
        let ev: ChangeEvent = serde_json::from_value(item).expect("ChangeEvent");
        if ev.topic == TOPIC_PROTOTYPES_CHANGED {
            assert_eq!(ev.id, service.workspace.id);
            proto_events += 1;
        }
    }
    assert_eq!(proto_events, 3);
}
