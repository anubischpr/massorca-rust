//! Host-level usage (decision 0158) through the service. A kind with a host reader has its row under the reserved id
//! `host` only where its agent resolves on the test machine, so these tests use `claude`, which has no host reader: its
//! listing has no host row, and the reserved id names no account of it. The reader mapping and the cache rules for a
//! host row are unit-tested in the server crate.

use massorca_protocol::codes;
use massorca_protocol::methods::usage::{self, HOST_ACCOUNT, UsageList, UsageParams};

use super::common::{connect, remote_code, start, stop, temp_home};
use super::usage::{call, serial};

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
