//! The Codex model listing (decision 0166, amendment): the `model/list` reply of `codex app-server`, asked over the handshake
//! the chat client sends. The listing writes one message and waits for its reply before it writes the next, so the process
//! is never asked for a model list before it has answered `initialize`.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use massorca_protocol::methods::agents::{ModelListingError, ModelListingFailure};
use serde_json::{Value, json};

use super::{
    LISTING_OUTPUT_LIMIT, Listed, MAX_LISTED_EFFORTS, clean_label, listing_error, read_capped,
    spawn_error,
};
use crate::chat::codex::launch;
use crate::kind::{DiscoverDecl, valid_option_value};
use crate::process_tree;

/// The id of the `initialize` request, and of the `model/list` request that follows it. The chat client numbers its
/// requests the same way.
const INITIALIZE_ID: u64 = 1;
const MODEL_LIST_ID: u64 = 2;

/// Runs the listing for `program` (decision 0166, amendment): the program starts with the listing's arguments and the
/// account's home, [`converse`] runs the handshake and the list request, and the process is stopped once the answer is
/// read, whatever it was. The text is every line the program printed up to the list's reply, for
/// [`codex_app_server_rows`] to read.
pub(super) fn run_listing(
    program: &Path,
    discover: &DiscoverDecl,
    home: Option<(&str, &Path)>,
    strip: &[String],
    timeout: Duration,
) -> Result<String, ModelListingError> {
    let mut command = massorca_process::command(program);
    command
        .args(&discover.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some((name, path)) = home {
        command.env(name, path);
    }
    for name in strip {
        command.env_remove(name);
    }
    let (mut child, mut tree) = process_tree::spawn(&mut command).map_err(spawn_error)?;
    let lines = read_lines(child.stdout.take());
    drop(read_capped(child.stderr.take()));
    let answer = match child.stdin.take() {
        Some(mut stdin) => converse(&mut stdin, &lines, Instant::now() + timeout),
        None => Err(listing_error(
            ModelListingFailure::Failed,
            "the vendor CLI could not be written to",
        )),
    };
    tree.stop();
    let _ = child.kill();
    let _ = child.wait();
    answer
}

/// Reads `stream` one line at a time, to its end or to [`LISTING_OUTPUT_LIMIT`], on a thread of its own, so each reply is
/// taken as it arrives. The channel closes when the stream does.
fn read_lines(stream: Option<impl Read + Send + 'static>) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let Some(stream) = stream else { return };
        let mut reader = BufReader::new(stream.take(LISTING_OUTPUT_LIMIT));
        let mut line = Vec::new();
        while let Ok(read) = reader.read_until(b'\n', &mut line) {
            if read == 0 {
                break;
            }
            let text = String::from_utf8_lossy(&line).trim_end().to_owned();
            line.clear();
            if sender.send(text).is_err() {
                break;
            }
        }
    });
    receiver
}

/// The handshake, then the list request, one message at a time: `initialize`; then `initialized` and `model/list` once the
/// `initialize` reply has arrived; then every line up to the reply to `model/list`. A refused request, a stream that ends
/// first, or a reply that is late fails the listing.
pub(super) fn converse<W: Write>(
    writer: &mut W,
    lines: &mpsc::Receiver<String>,
    deadline: Instant,
) -> Result<String, ModelListingError> {
    let mut text = String::new();
    send(
        writer,
        &launch::request(INITIALIZE_ID, "initialize", launch::initialize_params()),
    )?;
    reply(lines, INITIALIZE_ID, deadline, &mut text)?;
    send(writer, &launch::notification("initialized"))?;
    send(
        writer,
        &launch::request(MODEL_LIST_ID, "model/list", json!({})),
    )?;
    reply(lines, MODEL_LIST_ID, deadline, &mut text)?;
    Ok(text)
}

/// Writes one message and flushes it. A write that fails means the process is gone or refuses its input.
fn send<W: Write>(writer: &mut W, bytes: &[u8]) -> Result<(), ModelListingError> {
    writer
        .write_all(bytes)
        .and_then(|()| writer.flush())
        .map_err(|_| {
            listing_error(
                ModelListingFailure::Failed,
                "the vendor CLI could not be written to",
            )
        })
}

/// Keeps every line in `text` until the reply to request `id` arrives. A message with a `method` is a request or a
/// notification, never a reply, and a reply with an `error` fails the listing.
fn reply(
    lines: &mpsc::Receiver<String>,
    id: u64,
    deadline: Instant,
    text: &mut String,
) -> Result<(), ModelListingError> {
    loop {
        let line = match lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) => line,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(listing_error(
                    ModelListingFailure::TimedOut,
                    "the vendor CLI did not list its models in time",
                ));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(listing_error(
                    ModelListingFailure::Failed,
                    "the vendor CLI exited without listing its models",
                ));
            }
        };
        text.push_str(&line);
        text.push('\n');
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if message.get("method").is_some() || message["id"].as_u64() != Some(id) {
            continue;
        }
        if message.get("error").is_some() {
            return Err(listing_error(
                ModelListingFailure::Failed,
                "the app-server refused the listing",
            ));
        }
        return Ok(());
    }
}

/// The models of the `model/list` reply in `stdout` (decision 0166, amendment). A hidden model is not listed. A model is
/// named by its `model` value, the one `-m` takes, with its `id` when that is missing. Each reasoning level it lists is kept
/// when it is a valid option value, and a model that lists none takes none. Its `isDefault` is not read: the declaration
/// keeps the default.
pub(super) fn codex_app_server_rows(stdout: &str) -> Vec<Listed> {
    let reply = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|message| {
            message.get("method").is_none()
                && message["id"].as_u64() == Some(MODEL_LIST_ID)
                && message.get("result").is_some()
        });
    reply
        .and_then(|reply| {
            reply["result"]["data"]
                .as_array()
                .map(|models| models.iter().filter_map(codex_row).collect::<Vec<Listed>>())
        })
        .unwrap_or_default()
}

/// One model of a `model/list` reply, or none when it is hidden or has no id that is a valid option value.
fn codex_row(entry: &Value) -> Option<Listed> {
    if entry["hidden"] == true {
        return None;
    }
    let id = [&entry["model"], &entry["id"]]
        .into_iter()
        .filter_map(|value| value.as_str().map(str::trim))
        .find(|id| !id.is_empty())?;
    if !valid_option_value(id) {
        return None;
    }
    let efforts = entry["supportedReasoningEfforts"].as_array().map(|levels| {
        levels
            .iter()
            .filter_map(|level| level["reasoningEffort"].as_str())
            .filter(|level| valid_option_value(level))
            .take(MAX_LISTED_EFFORTS)
            .map(str::to_owned)
            .collect::<Vec<String>>()
    });
    Some(Listed {
        id: id.to_owned(),
        label: clean_label(entry["displayName"].as_str().unwrap_or(""), id),
        efforts,
        resolved: None,
        replaces_declared: true,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use massorca_protocol::methods::agents::ModelListingFailure;
    use serde_json::Value;

    use super::*;

    const INITIALIZE_REPLY: &str = r#"{"id":1,"result":{"userAgent":"fake-codex"}}"#;
    const MODEL_LIST_REPLY: &str = r#"{"id":2,"result":{"data":[{"id":"gpt-6-luna","model":"gpt-6-luna","displayName":"GPT-6 Luna","hidden":false,"supportedReasoningEfforts":[{"reasoningEffort":"high","description":"Deep"}],"defaultReasoningEffort":"high","isDefault":false}],"nextCursor":null}}"#;

    /// The lines of what a run wrote, each without its newline.
    fn written_lines(bytes: &[u8]) -> Vec<String> {
        bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect()
    }

    /// Runs the handshake with `replies` queued before it starts, and returns what it wrote and its answer. The stream
    /// stays open unless `ends` says it ends first, so a reply that never comes is a timeout, or a disconnect when it ends.
    fn handshake(
        replies: &[&str],
        timeout: Duration,
        ends: bool,
    ) -> (Vec<String>, Result<String, ModelListingError>) {
        let (sender, lines) = mpsc::channel();
        for reply in replies {
            sender
                .send((*reply).to_owned())
                .expect("the reply is queued");
        }
        if ends {
            drop(sender);
        }
        let mut written = Vec::new();
        let answer = converse(&mut written, &lines, Instant::now() + timeout);
        (written_lines(&written), answer)
    }

    /// The stdout of a run whose `model/list` reply lists `data`: a notification, the `initialize` reply, the list reply.
    fn listing_text(data: &str) -> String {
        format!(
            "{}\n{INITIALIZE_REPLY}\n{{\"id\":2,\"result\":{{\"data\":[{data}],\"nextCursor\":null}}}}\n",
            r#"{"method":"configWarning","params":{}}"#
        )
    }

    #[test]
    fn the_handshake_sends_initialized_then_model_list_once_each_reply_has_arrived() {
        let (written, answer) = handshake(
            &[INITIALIZE_REPLY, MODEL_LIST_REPLY],
            Duration::from_secs(5),
            false,
        );
        let requests: Vec<(Option<u64>, String)> = written
            .iter()
            .map(|line| {
                let message: Value = serde_json::from_str(line).expect("a JSON line");
                assert!(
                    message.get("jsonrpc").is_none(),
                    "the wire leaves out the jsonrpc member: {line}"
                );
                (
                    message["id"].as_u64(),
                    message["method"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();
        assert_eq!(
            requests,
            [
                (Some(1), "initialize".to_owned()),
                (None, "initialized".to_owned()),
                (Some(2), "model/list".to_owned()),
            ]
        );
        assert!(
            answer
                .expect("the listing answers")
                .contains(MODEL_LIST_REPLY)
        );
    }

    #[test]
    fn model_list_is_not_sent_before_the_initialize_reply() {
        let (written, answer) = handshake(&[MODEL_LIST_REPLY], Duration::from_millis(50), false);
        assert_eq!(written.len(), 1, "only initialize goes out: {written:?}");
        assert_eq!(
            answer.expect_err("no reply to initialize").code,
            ModelListingFailure::TimedOut
        );
    }

    #[test]
    fn a_refused_initialize_fails_the_listing_before_model_list_is_sent() {
        let refused = r#"{"id":1,"error":{"code":-32600,"message":"refused"}}"#;
        let (written, answer) = handshake(&[refused], Duration::from_secs(5), false);
        assert_eq!(written.len(), 1, "{written:?}");
        assert_eq!(
            answer.expect_err("initialize was refused").code,
            ModelListingFailure::Failed
        );
    }

    #[test]
    fn a_stream_that_ends_before_the_model_list_reply_fails_the_listing() {
        let (written, answer) = handshake(&[INITIALIZE_REPLY], Duration::from_secs(5), true);
        assert_eq!(
            written.len(),
            3,
            "initialize, initialized and model/list were sent: {written:?}"
        );
        assert_eq!(
            answer.expect_err("the stream ended").code,
            ModelListingFailure::Failed
        );
    }

    #[test]
    fn lines_that_are_not_json_or_not_replies_are_skipped() {
        let noise = [
            "a warning from the vendor CLI",
            r#"{"method":"configWarning","params":{}}"#,
            r#"{"id":7,"result":{}}"#,
        ];
        let replies: Vec<&str> = noise
            .into_iter()
            .chain([INITIALIZE_REPLY, MODEL_LIST_REPLY])
            .collect();
        let (_, answer) = handshake(&replies, Duration::from_secs(5), false);
        assert!(
            answer
                .expect("the listing answers")
                .contains(MODEL_LIST_REPLY)
        );
    }

    #[test]
    fn a_model_list_reply_lists_its_visible_models_with_the_levels_each_takes() {
        let text = listing_text(
            r#"{"id":"gpt-6.2-sol","model":"gpt-6.2-sol","displayName":"GPT-6.2 Sol","hidden":false,"defaultReasoningEffort":"medium","supportedReasoningEfforts":[{"reasoningEffort":"low","description":"Quick"},{"reasoningEffort":"high","description":"Deep"}],"isDefault":true},{"id":"gpt-6.3-astra","model":"gpt-6.3-astra","displayName":"GPT-6.3 Astra","hidden":true,"supportedReasoningEfforts":[]},{"id":"gpt-6-luna","model":"gpt-6-luna","displayName":"","hidden":false,"supportedReasoningEfforts":[]},{"id":"gpt-6.1-terra","model":"gpt-6.1-terra","displayName":"GPT-6.1 Terra","hidden":false}"#,
        );
        assert_eq!(
            codex_app_server_rows(&text),
            [
                Listed {
                    id: "gpt-6.2-sol".to_owned(),
                    label: "GPT-6.2 Sol".to_owned(),
                    efforts: Some(vec!["low".to_owned(), "high".to_owned()]),
                    resolved: None,
                    replaces_declared: true,
                },
                Listed {
                    id: "gpt-6-luna".to_owned(),
                    label: "gpt-6-luna".to_owned(),
                    efforts: Some(Vec::new()),
                    resolved: None,
                    replaces_declared: true,
                },
                Listed {
                    id: "gpt-6.1-terra".to_owned(),
                    label: "GPT-6.1 Terra".to_owned(),
                    efforts: None,
                    resolved: None,
                    replaces_declared: true,
                },
            ]
        );
    }

    #[test]
    fn the_id_stands_in_for_a_missing_model_value_and_a_bad_value_is_skipped() {
        let text = listing_text(
            r#"{"id":"gpt-6-luna","displayName":"GPT-6 Luna","hidden":false},{"model":"bad value","displayName":"Bad","hidden":false}"#,
        );
        let ids: Vec<String> = codex_app_server_rows(&text)
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(ids, ["gpt-6-luna"]);
    }

    #[test]
    fn a_malformed_or_refused_reply_lists_no_models() {
        let refused = r#"{"id":2,"error":{"code":-32600,"message":"not signed in"}}"#;
        let not_a_list = r#"{"id":2,"result":{"data":"nope"}}"#;
        let wrong_id = r#"{"id":1,"result":{"data":[{"model":"gpt-6-luna"}]}}"#;
        for text in ["not json", refused, not_a_list, wrong_id, ""] {
            assert!(codex_app_server_rows(text).is_empty(), "{text}");
        }
    }
}
