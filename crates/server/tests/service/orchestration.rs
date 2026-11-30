//! Orchestration over the wire (decision 0190): the capability, values a CLI cannot send (an unknown status or scope, a
//! blank request id), and that a refused mutation records no receipt.

use massorca_protocol::methods::orchestration::{self, RequestReceipt, RequestState};
use massorca_protocol::{capabilities, codes};
use serde_json::{Value, json};

use super::common::{connect, remote_code, start, stop, temp_home};

#[tokio::test]
async fn values_outside_the_contract_are_refused_and_leave_no_receipt() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    assert!(client.has_capability(capabilities::ORCHESTRATION));

    let created: Value = client
        .call(orchestration::RUN_CREATE, &json!({ "title": "wire" }))
        .await
        .expect("a run is created without a terminal");
    let run = created["run"]["id"].as_str().expect("run id").to_owned();
    assert_eq!(created["repeated"], false);
    assert!(created.get("terminal").is_none(), "{created}");
    let task: Value = client
        .call(
            orchestration::TASK_CREATE,
            &json!({ "run": run, "title": "lexer" }),
        )
        .await
        .expect("a task is created");
    let task = task["task"]["id"].as_str().expect("task id").to_owned();

    let refused = [
        (
            orchestration::TASK_UPDATE,
            json!({ "task": task, "status": "finished", "request_id": "r1" }),
        ),
        (
            orchestration::TASK_LIST,
            json!({ "run": run, "status": "finished" }),
        ),
        (
            orchestration::RESET,
            json!({ "scope": "everything", "request_id": "r2" }),
        ),
        (orchestration::RUN_CREATE, json!({ "request_id": "  " })),
        (
            orchestration::TASK_CREATE,
            json!({ "run": run, "title": " ", "request_id": "r3" }),
        ),
    ];
    let long_id = "r".repeat(129);
    let long_title = "t".repeat(513);
    let refused = refused.into_iter().chain([
        (orchestration::RUN_CREATE, json!({ "request_id": long_id })),
        (orchestration::RUN_CREATE, json!({ "title": long_title })),
        (
            orchestration::TASK_CREATE,
            json!({ "run": run, "title": long_title }),
        ),
    ]);
    for (method, params) in refused {
        let error = client
            .call::<_, Value>(method, &params)
            .await
            .expect_err("refused");
        assert_eq!(
            remote_code(&error),
            codes::REQUEST_INVALID_PARAMS,
            "{method} {params}"
        );
    }
    for request in ["r1", "r2", "r3"] {
        let receipt: RequestReceipt = client
            .call(
                orchestration::REQUEST_SHOW,
                &json!({ "request_id": request }),
            )
            .await
            .expect("request_show answers");
        assert_eq!(receipt.state, RequestState::Unknown, "{request}");
    }
    let listed: Value = client
        .call(orchestration::TASK_LIST, &json!({ "run": run }))
        .await
        .expect("tasks list");
    assert_eq!(listed["tasks"][0]["status"], "pending", "{listed}");
    assert_eq!(listed["tasks"].as_array().map(Vec::len), Some(1));
    stop(running).await;
}
