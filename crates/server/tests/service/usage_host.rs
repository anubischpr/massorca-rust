//! Host-level usage (decision 0158) through the service. In a build with test hooks no host reader searches PATH: a test
//! service lists an Antigravity host row only for a program the test registered. The first test finds none, the second
//! registers a fake agy and reads it. The `claude` tests stay on a kind with no host reader.

use std::fs;
use std::path::{Path, PathBuf};

use std::time::{Duration, Instant};

use massorca_client::Client;
use massorca_core_agents::antigravity_usage::host_programs;
use massorca_protocol::codes;
use massorca_protocol::methods::usage::{
    self, AccountUsage, HOST_ACCOUNT, UsageList, UsageParams, UsageSource, UsageState,
};

use super::common::{connect, remote_code, start, stop, temp_home};
use super::usage::{call, serial};

/// The usage reply of agy 1.2.11 for one weekly pool at 60% used.
const FAKE_USAGE: &str = r#"{"conversation_id":"","status":"SUCCESS","num_turns":0,"command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.4,"reset_time":"2026-10-07T08:08:35Z"}]}]}}}"#;

/// Writes an `agy` program into `folder`: it writes `marker` when it runs, then answers `--version` and `/usage` as
/// agy 1.2.11 does. A `.cmd` script on Windows, an executable shell script elsewhere.
fn write_fake_agy(folder: &Path, marker: &Path) -> PathBuf {
    let marker = marker.display().to_string();
    if cfg!(windows) {
        let path = folder.join("agy.cmd");
        let body = format!(
            "@echo off\r\ntype nul > \"{marker}\"\r\nif \"%~1\"==\"--version\" (\r\necho agy version 1.2.11\r\n) else (\r\necho {usage}\r\n)\r\n",
            usage = FAKE_USAGE
        );
        fs::write(&path, body).expect("the fake agy");
        path
    } else {
        let path = folder.join("agy");
        let body = format!(
            "#!/bin/sh\ntouch '{marker}'\ncase \"$1\" in\n--version) echo 'agy version 1.2.11' ;;\n*) echo '{usage}' ;;\nesac\n",
            usage = FAKE_USAGE
        );
        massorca_process::test_executable::write_executable(&path, &body);
        path
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kind_with_no_host_reader_lists_no_host_row() {
    let _serial = serial().await;
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let claude = UsageParams {
        kind: Some("claude".to_owned()),
        account: None,
    };
    assert_eq!(
        call(&client, usage::LIST, &claude).await,
        UsageList::on(Vec::new())
    );
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_reserved_host_id_names_no_account_of_a_kind_with_no_host_reader() {
    let _serial = serial().await;
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let by_host = UsageParams {
        kind: Some("claude".to_owned()),
        account: Some(HOST_ACCOUNT.to_owned()),
    };
    for method in [usage::LIST, usage::REFRESH] {
        let refused = client
            .call::<_, UsageList>(method, &by_host)
            .await
            .expect_err("no claude account is the host");
        assert_eq!(
            remote_code(&refused),
            codes::REQUEST_INVALID_PARAMS,
            "{method}"
        );
    }
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_default_test_service_lists_no_antigravity_host_row() {
    let _serial = serial().await;
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    for method in [usage::LIST, usage::REFRESH] {
        // Nothing is registered, and a build with test hooks never searches PATH: no host row, whatever PATH holds. The
        // service cannot put a decoy agy on its own PATH without `unsafe`, which this workspace denies, so the decoy is
        // checked at the host layer (usage/host.rs), and this test asserts the gate itself.
        let answer = call(&client, method, &UsageParams::default()).await;
        assert!(
            answer
                .accounts
                .iter()
                .all(|row| row.account != HOST_ACCOUNT),
            "{method}: {answer:?}"
        );
    }
    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_registered_fake_is_the_program_the_antigravity_host_reader_runs() {
    let _serial = serial().await;
    let folder = tempfile::tempdir().expect("a temporary folder");
    let marker = folder.path().join("fake-ran");
    let fake = write_fake_agy(folder.path(), &marker);
    let _registration = host_programs::register_program("antigravity", &fake);
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let antigravity = UsageParams {
        kind: Some("antigravity".to_owned()),
        account: None,
    };
    // A host read runs off the request: the refresh answers at once, and the row is read on its own task.
    call(&client, usage::REFRESH, &antigravity).await;
    let row = host_row_once_read(&client, &antigravity).await;
    assert_eq!(row.state, UsageState::Ok, "{row:?}");
    assert_eq!(row.source, UsageSource::Cli);
    assert_eq!(row.windows[0].used_percent, Some(60.0));
    assert!(marker.exists(), "the registered program ran");
    stop(running).await;
}

/// The antigravity host row once its read has stored: a refresh answers before the read lands, so the row is listed as
/// pending until then. Waits up to a minute, then answers the last row listed.
async fn host_row_once_read(client: &Client, params: &UsageParams) -> AccountUsage {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let answer = call(client, usage::LIST, params).await;
        let row = answer
            .accounts
            .into_iter()
            .find(|row| row.account == HOST_ACCOUNT)
            .expect("the host row of the registered fake");
        if row.state != UsageState::Pending || Instant::now() >= deadline {
            return row;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
