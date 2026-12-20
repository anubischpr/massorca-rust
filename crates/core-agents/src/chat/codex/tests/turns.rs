use massorca_protocol::methods::agents::Outcome;
use massorca_protocol::methods::chat::{ChatItemBody, NoticeLevel, TurnState};
use serde_json::json;

use super::{feed, lines, notify, opened, sent};
use crate::chat::adapter::{ChatAdapter, JournalOp};

#[test]
fn a_failed_turn_shows_its_reason_once_and_retries_are_warnings() {
    let (mut adapter, _) = opened(&[]);
    let retry = feed(
        &mut adapter,
        notify(
            "error",
            json!({ "threadId": "thr-1", "turnId": "t1", "willRetry": true,
                                "error": { "message": "Reconnecting... 1/2" } }),
        ),
    );
    assert!(matches!(
        &retry[0],
        JournalOp::Add {
            body: ChatItemBody::Notice {
                level: NoticeLevel::Warning,
                ..
            },
            ..
        }
    ));
    feed(
        &mut adapter,
        notify(
            "error",
            json!({ "threadId": "thr-1", "turnId": "t1", "willRetry": false,
                                "error": { "message": "at capacity" } }),
        ),
    );
    let end = feed(
        &mut adapter,
        notify(
            "turn/completed",
            json!({ "threadId": "thr-1",
            "turn": { "id": "t1", "status": "failed", "error": { "message": "at capacity" } } }),
        ),
    );
    assert_eq!(
        end,
        [JournalOp::EndTurn {
            state: TurnState::Completed,
            outcome: Some(Outcome::Failure)
        }]
    );
}

#[test]
fn an_interrupt_before_the_turn_is_named_goes_out_when_it_is() {
    let (mut adapter, _) = opened(&[]);
    let start = lines(&adapter.encode_prompt("go"));
    assert!(adapter.encode_interrupt().unwrap().is_empty());
    let ops = feed(
        &mut adapter,
        json!({ "id": start[0]["id"], "result": { "turn": { "id": "t5", "status": "inProgress" } } }),
    );
    assert_eq!(sent(&ops)[0]["params"]["turnId"], "t5");
}

#[test]
fn an_interrupt_with_no_turn_in_flight_is_not_held_for_the_next_turn() {
    let (mut adapter, _) = opened(&[]);
    // Nothing runs, so the interrupt has nothing to stop and must not wait for the next turn.
    assert!(adapter.encode_interrupt().unwrap().is_empty());
    let start = lines(&adapter.encode_prompt("go"));
    let ops = feed(
        &mut adapter,
        json!({ "id": start[0]["id"], "result": { "turn": { "id": "t5", "status": "inProgress" } } }),
    );
    assert!(sent(&ops).is_empty(), "{ops:?}");
}

#[test]
fn a_turn_that_completed_before_its_start_is_answered_is_not_the_running_turn() {
    let (mut adapter, _) = opened(&[]);
    let start = lines(&adapter.encode_prompt("go"));
    feed(
        &mut adapter,
        notify(
            "turn/started",
            json!({ "threadId": "thr-1", "turn": { "id": "t1" } }),
        ),
    );
    feed(
        &mut adapter,
        notify(
            "turn/completed",
            json!({ "threadId": "thr-1", "turn": { "id": "t1", "status": "completed" } }),
        ),
    );
    // The answer to the turn/start arrives after the turn ended, so it names no running turn.
    feed(
        &mut adapter,
        json!({ "id": start[0]["id"], "result": { "turn": { "id": "t1", "status": "inProgress" } } }),
    );
    let interrupt = adapter.encode_interrupt().unwrap();
    assert!(lines(&interrupt).is_empty(), "{:?}", lines(&interrupt));
    assert!(!adapter.encode_prompt("next").is_empty());
}

#[test]
fn an_interrupt_asked_for_a_starting_turn_is_dropped_when_that_turn_completes_first() {
    let (mut adapter, _) = opened(&[]);
    let start = lines(&adapter.encode_prompt("go"));
    // Asked while the turn starts, so it waits for that turn; the turn then completes before its start is answered.
    assert!(adapter.encode_interrupt().unwrap().is_empty());
    feed(
        &mut adapter,
        notify(
            "turn/completed",
            json!({ "threadId": "thr-1", "turn": { "id": "t1", "status": "completed" } }),
        ),
    );
    let ops = feed(
        &mut adapter,
        json!({ "id": start[0]["id"], "result": { "turn": { "id": "t1", "status": "inProgress" } } }),
    );
    assert!(sent(&ops).is_empty(), "{ops:?}");
}

#[test]
fn a_refused_interrupt_clears_turn_hold_and_releases_waiting_prompts() {
    let (mut adapter, _) = opened(&[]);
    let start = lines(&adapter.encode_prompt("go"));
    let _ = feed(
        &mut adapter,
        json!({ "id": start[0]["id"], "result": { "turn": { "id": "t1", "status": "inProgress" } } }),
    );
    let interrupt = lines(&adapter.encode_interrupt().unwrap());
    let interrupt_id = interrupt
        .iter()
        .find(|line| line["method"] == "turn/interrupt")
        .map(|line| line["id"].clone())
        .expect("turn/interrupt must be sent");

    // Prompt sent while waiting on the interrupted turn is held until that turn settles.
    let held = adapter.encode_prompt("follow-up");
    assert!(
        held.is_empty(),
        "prompt should wait while interrupted turn is open"
    );

    // If Codex refuses turn/interrupt (e.g. turn already died without turn/completed), the hold
    // clears and the waiting prompt is released cleanly instead of wedging forever.
    let ops = feed(
        &mut adapter,
        json!({
            "id": interrupt_id,
            "error": { "code": -32000, "message": "turn not active" }
        }),
    );
    let sent_after = sent(&ops);
    assert_eq!(sent_after.len(), 1, "{ops:?}");
    assert_eq!(sent_after[0]["method"], "turn/start");
    assert_eq!(sent_after[0]["params"]["input"][0]["text"], "follow-up");
}

#[test]
fn a_prompt_sent_mid_turn_is_a_turn_start_at_once_and_the_running_turn_goes_on() {
    let (mut adapter, _) = opened(&[]);
    assert!(adapter.live_input(), "Codex takes a message mid-turn");
    let first = lines(&adapter.encode_prompt("go"));
    feed(
        &mut adapter,
        json!({ "id": first[0]["id"], "result": { "turn": { "id": "t1", "status": "inProgress" } } }),
    );
    // Mid-turn: written at once as a `turn/start`, which the app-server steers into t1.
    let steer = lines(&adapter.encode_prompt("also check the docs"));
    assert_eq!(steer.len(), 1, "written at once, not held");
    assert_eq!(steer[0]["method"], "turn/start");
    assert_eq!(steer[0]["params"]["threadId"], "thr-1");
    // Its answer naming the running turn ends nothing, and t1's items still reach the journal.
    let answer = feed(
        &mut adapter,
        json!({ "id": steer[0]["id"], "result": { "turn": { "id": "t1", "status": "inProgress" } } }),
    );
    assert!(answer.is_empty(), "{answer:?}");
    let item = feed(
        &mut adapter,
        notify(
            "item/started",
            json!({ "threadId": "thr-1", "turnId": "t1",
                    "item": { "type": "agentMessage", "id": "m1", "text": "" } }),
        ),
    );
    assert!(
        !item
            .iter()
            .any(|op| matches!(op, JournalOp::EndTurn { .. })),
        "{item:?}"
    );
    let end = feed(
        &mut adapter,
        notify(
            "turn/completed",
            json!({ "threadId": "thr-1", "turn": { "id": "t1", "status": "completed" } }),
        ),
    );
    assert_eq!(
        end,
        [JournalOp::EndTurn {
            state: TurnState::Completed,
            outcome: Some(Outcome::Success)
        }]
    );
}
