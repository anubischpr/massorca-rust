//! `massorca usage` (decision 0154, owner ruling of 2026-11-28): always on, with no setting, one row per account read
//! from fake Codex logs in a throwaway profile.

mod harness;

use std::fs;

use harness::{Sandbox, stdout_text};
use massorca_core_agents::paths::valid_account_home;
use massorca_core_store::{AgentAccountRow, Store};

const ACCOUNT: &str = "0195c0de-0000-7000-8000-0000000000d1";

fn insert_codex_account(sandbox: &Sandbox) {
    let store = Store::open(sandbox.profile_dir("p").join("store.sqlite3")).unwrap();
    store
        .insert_agent_account(&AgentAccountRow {
            id: ACCOUNT.to_owned(),
            kind: "codex".to_owned(),
            label: "work".to_owned(),
            created_at: 1,
            identity: None,
            state: "signed_in".to_owned(),
            origin: "import".to_owned(),
        })
        .unwrap();
    let home = valid_account_home(&sandbox.profile_dir("p"), "codex", ACCOUNT).unwrap();
    let log = home
        .join("sessions")
        .join("2026")
        .join("11")
        .join("26")
        .join("rollout-a.jsonl");
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    // The record's time only orders records; the reset an hour from now keeps its percent current.
    let line = format!(
        r#"{{"timestamp":"2026-01-01T00:00:00Z","type":"event_msg","payload":{{"type":"token_count","rate_limits":{{"primary":{{"used_percent":25.0,"window_minutes":300,"resets_at":{}}}}}}}}}"#,
        now + 3600
    );
    fs::write(log, format!("{line}\n")).unwrap();
}

#[test]
fn usage_is_on_with_no_setting_and_the_old_switch_is_gone() {
    let sandbox = Sandbox::new();
    let on = sandbox.json_ok("p", &["usage"]);
    assert_eq!(on["collection"], "on", "{on}");
    let text = stdout_text(&sandbox.run("p", &["usage"]).success());
    assert!(text.contains("no agent accounts with usage"), "{text}");
    assert!(!text.contains("usage.enabled"), "{text}");
    sandbox
        .run("p", &["settings", "set", "usage.enabled", "true"])
        .failure();
}

#[test]
fn refresh_reads_each_account_from_its_logs() {
    let sandbox = Sandbox::new();
    // The first command makes the profile and its store.
    sandbox.json_ok("p", &["usage"]);
    insert_codex_account(&sandbox);

    let result = sandbox.json_ok("p", &["usage", "--refresh"]);
    assert_eq!(result["collection"], "on", "{result}");
    let account = &result["accounts"][0];
    assert_eq!(account["kind"], "codex", "{result}");
    assert_eq!(account["state"], "ok", "{result}");
    assert_eq!(account["windows"][0]["used_percent"], 25.0, "{result}");

    let text = stdout_text(&sandbox.run("p", &["usage", "--kind", "codex"]).success());
    assert!(text.contains("25%"), "{text}");
    assert!(text.contains("work"), "{text}");
}
