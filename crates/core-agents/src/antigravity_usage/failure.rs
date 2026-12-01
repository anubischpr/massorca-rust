//! Classifies why agy did not answer `/usage` with a quota reading: the structured `AGY_ERROR` line first, then the
//! sentence agy prints.

use serde_json::Value;

/// Why agy could not give the quota.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// No account is signed in.
    SignedOut,
    /// The account is signed in but has no Antigravity subscription.
    NoSubscription,
    /// The account's quota is used up for now.
    RateLimited,
    /// The Antigravity service failed.
    ServerError,
}

/// The line prefix agy puts before a structured error, followed by a JSON object.
const STRUCTURED_PREFIX: &str = "AGY_ERROR:";

/// Sentences agy prints when no account is signed in, matched case-insensitively.
const SIGNED_OUT_SENTENCES: [&str; 12] = [
    "not logged into antigravity",
    "not logged in",
    "not signed in",
    "not authenticated",
    "not-authenticated",
    "unauthenticated",
    "run agy login",
    "please sign in",
    "please log in",
    "sign in to antigravity",
    "no credentials",
    "authentication required",
];

/// The cause the output of a failed read names, from its stdout and stderr; `None` when it names none. A structured
/// error outranks a sentence, since its status is the stable signal.
pub fn classify(stdout: &str, stderr: &str) -> Option<Cause> {
    let structured = stdout
        .lines()
        .chain(stderr.lines())
        .filter_map(structured_error)
        .find_map(|error| cause_of_structured(&error));
    if structured.is_some() {
        return structured;
    }
    let text = format!("{stdout}\n{stderr}").to_lowercase();
    SIGNED_OUT_SENTENCES
        .iter()
        .any(|sentence| text.contains(*sentence))
        .then_some(Cause::SignedOut)
}

/// The JSON object after the `AGY_ERROR:` prefix on `line`, when there is one.
fn structured_error(line: &str) -> Option<Value> {
    let (_, payload) = line.split_once(STRUCTURED_PREFIX)?;
    let payload = payload.trim();
    if !payload.starts_with('{') {
        return None;
    }
    serde_json::from_str::<Value>(payload)
        .ok()
        .filter(Value::is_object)
}

/// The cause a structured error names: its `status` word, else its HTTP-style `error_code`.
fn cause_of_structured(error: &Value) -> Option<Cause> {
    let status = error
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let code = error.get("error_code").and_then(Value::as_i64);
    if status.eq_ignore_ascii_case("UNAUTHENTICATED") || code == Some(401) {
        return Some(Cause::SignedOut);
    }
    if status.eq_ignore_ascii_case("PERMISSION_DENIED") || code == Some(403) {
        return Some(Cause::NoSubscription);
    }
    if status.eq_ignore_ascii_case("RESOURCE_EXHAUSTED") || code == Some(429) {
        return Some(Cause::RateLimited);
    }
    code.filter(|code| (500..600_i64).contains(code))
        .map(|_| Cause::ServerError)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// What agy 1.2.11 printed when the account had used up its weekly pool, recorded verbatim.
    const REAL_RESOURCE_EXHAUSTED: &str = r#"error: Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 167h51m3s.
AGY_ERROR: {"short_error":"RESOURCE_EXHAUSTED (code 429): Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 167h51m3s.","status":"RESOURCE_EXHAUSTED","error_code":429,"code_kind":"http","retryable":true,"error_id":"6baa4ce9-c373-4086-bb0d-fbb8421bacf3-1"}"#;

    fn agy_error(fields: serde_json::Value) -> String {
        format!("AGY_ERROR: {fields}")
    }

    #[test]
    fn the_recorded_resource_exhausted_line_is_rate_limiting_not_sign_out() {
        assert_eq!(
            classify(REAL_RESOURCE_EXHAUSTED, ""),
            Some(Cause::RateLimited)
        );
    }

    #[test]
    fn an_unauthenticated_status_or_401_is_signed_out() {
        let by_status = agy_error(json!({ "status": "UNAUTHENTICATED" }));
        let by_code = agy_error(json!({ "error_code": 401 }));
        assert_eq!(classify(&by_status, ""), Some(Cause::SignedOut));
        assert_eq!(classify(&by_code, ""), Some(Cause::SignedOut));
    }

    #[test]
    fn a_permission_denied_or_403_is_an_account_without_a_subscription() {
        let by_status = agy_error(json!({ "status": "PERMISSION_DENIED" }));
        let by_code = agy_error(json!({ "error_code": 403 }));
        assert_eq!(classify(&by_status, ""), Some(Cause::NoSubscription));
        assert_eq!(classify(&by_code, ""), Some(Cause::NoSubscription));
    }

    #[test]
    fn a_5xx_is_a_server_error() {
        let line = agy_error(json!({ "error_code": 503 }));
        assert_eq!(classify(&line, ""), Some(Cause::ServerError));
    }

    #[test]
    fn a_sign_in_sentence_is_signed_out_when_no_structured_error_is_printed() {
        for output in [
            "You are not logged into Antigravity.",
            "Error: not signed in. Run `agy` to continue.",
            "please sign in to continue",
            "AUTHENTICATION REQUIRED",
        ] {
            assert_eq!(classify(output, ""), Some(Cause::SignedOut), "{output}");
        }
    }

    #[test]
    fn a_structured_status_outranks_a_sentence_that_disagrees() {
        let stderr = agy_error(json!({ "status": "RESOURCE_EXHAUSTED" }));
        assert_eq!(classify("not logged in", &stderr), Some(Cause::RateLimited));
    }

    #[test]
    fn a_structured_error_is_found_after_other_text_on_its_line() {
        let line = format!(
            "warning: retrying {}",
            agy_error(json!({ "error_code": 429 }))
        );
        assert_eq!(classify(&line, ""), Some(Cause::RateLimited));
    }

    #[test]
    fn output_that_names_no_cause_classifies_as_none() {
        let unknown_status = agy_error(json!({ "status": "SOMETHING_NEW" }));
        let outputs = [
            r#"{"status":"SUCCESS","command":{"name":"usage"}}"#,
            "I0926 quota_manager.go:45] doRefreshQuota: starting reload",
            "AGY_ERROR: {not json",
            unknown_status.as_str(),
            "",
        ];
        for output in outputs {
            assert_eq!(classify(output, ""), None, "{output}");
        }
    }
}
