//! The wire shape of `hosted_review.provider_status` (decision 0188): optional params, the per-provider rows, and values
//! a newer peer may send.

use massorca_protocol::methods::git::remotes::Provider;
use massorca_protocol::methods::hosted_review::{
    HostedReviewAccount, HostedReviewProgram, HostedReviewProviderStatus,
    HostedReviewProviderStatusList, HostedReviewProviderStatusParams, HostedReviewSignedIn,
};
use serde_json::json;

#[test]
fn the_params_are_optional_and_an_empty_object_names_no_workspace() {
    let empty: HostedReviewProviderStatusParams =
        serde_json::from_value(json!({})).expect("empty params parse");
    assert_eq!(empty, HostedReviewProviderStatusParams::default());
    assert_eq!(serde_json::to_value(&empty).expect("json"), json!({}));

    let named: HostedReviewProviderStatusParams =
        serde_json::from_value(json!({ "workspace": "feature" })).expect("params parse");
    assert_eq!(named.workspace.as_deref(), Some("feature"));
}

#[test]
fn a_signed_in_row_names_its_program_accounts_and_scopes() {
    let list = HostedReviewProviderStatusList {
        providers: vec![
            HostedReviewProviderStatus {
                provider: Provider::Github,
                program: HostedReviewProgram::Found,
                version: Some("2.40.0".to_owned()),
                signed_in: HostedReviewSignedIn::Yes,
                accounts: vec![HostedReviewAccount {
                    host: "github.com".to_owned(),
                    account: Some("octo-user".to_owned()),
                    signed_in: HostedReviewSignedIn::Yes,
                    active: Some(true),
                    scopes: vec!["repo".to_owned()],
                }],
                diagnostic: "signed in".to_owned(),
                unparsed_lines: None,
            },
            HostedReviewProviderStatus {
                provider: Provider::Gitlab,
                program: HostedReviewProgram::Missing,
                version: None,
                signed_in: HostedReviewSignedIn::Unknown,
                accounts: Vec::new(),
                diagnostic: "glab not found on PATH".to_owned(),
                unparsed_lines: None,
            },
        ],
    };

    let value = serde_json::to_value(&list).expect("json");

    assert_eq!(
        value,
        json!({ "providers": [
            {
                "provider": "github",
                "program": "found",
                "version": "2.40.0",
                "signed_in": "yes",
                "accounts": [{
                    "host": "github.com",
                    "account": "octo-user",
                    "signed_in": "yes",
                    "active": true,
                    "scopes": ["repo"]
                }],
                "diagnostic": "signed in"
            },
            {
                "provider": "gitlab",
                "program": "missing",
                "signed_in": "unknown",
                "diagnostic": "glab not found on PATH"
            }
        ]})
    );
    let back: HostedReviewProviderStatusList = serde_json::from_value(value).expect("parse");
    assert_eq!(back, list);
}

#[test]
fn values_from_a_newer_peer_read_as_unknown() {
    let row: HostedReviewProviderStatus = serde_json::from_value(json!({
        "provider": "github",
        "program": "sandboxed",
        "signed_in": "expired",
        "diagnostic": "",
        "unparsed_lines": 3
    }))
    .expect("a newer row parses");
    assert_eq!(row.program, HostedReviewProgram::Unknown);
    assert_eq!(row.signed_in, HostedReviewSignedIn::Unknown);
    assert_eq!(row.unparsed_lines, Some(3));
    assert!(row.accounts.is_empty());
}
