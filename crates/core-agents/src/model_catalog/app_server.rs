//! The Codex model listing (decision 0166, amendment): the `model/list` replies of `codex app-server`, asked over the
//! handshake the chat client sends. The listing writes one message and waits for its reply before it writes the next, so
//! the process is never asked for a model list before it has answered `initialize`. Each page's `nextCursor` is sent back
//! as the next page's `cursor`, up to [`MAX_MODEL_PAGES`] pages. Stderr is a log, never a failure.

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
    spawn_error, too_large,
};
use crate::chat::codex::launch;
use crate::kind::{DiscoverDecl, valid_option_value};
use crate::process_tree;

/// The id of the `initialize` request. The `model/list` pages are numbered after it, one id each.
const INITIALIZE_ID: u64 = 1;
const MODEL_LIST_ID: u64 = 2;
/// The most pages one listing reads. A reply that names a further cursor after the last page ends the listing there.
const MAX_MODEL_PAGES: u64 = 10;

/// One line the process printed, or the news that its output passed the cap.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Line {
    Text(String),
    TooLarge,
}

/// Runs the listing for `program` (decision 0166, amendment): the program starts with the listing's arguments and the
/// account's home, [`converse`] runs the handshake and the pages, and the process is stopped once the answer is read,
/// whatever it was. The text is every line the program printed up to the last reply read, for [`codex_app_server_rows`]
/// to read.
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
    let lines = read_lines(child.stdout.take(), LISTING_OUTPUT_LIMIT);
    drop(read_capped(child.stderr.take(), LISTING_OUTPUT_LIMIT));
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

/// Reads `stream` one line at a time on a thread of its own, so each reply is taken as it arrives. A stream that runs past
/// `limit` bytes sends [`Line::TooLarge`] and stops reading; the channel closes when the stream does.
fn read_lines(stream: Option<impl Read + Send + 'static>, limit: u64) -> mpsc::Receiver<Line> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let Some(stream) = stream else { return };
        // One byte past the limit is read, so a stream of exactly the limit is not taken for a longer one.
        let mut reader = BufReader::new(stream.take(limit.saturating_add(1)));
        let mut line = Vec::new();
        let mut total: u64 = 0;
        loop {
            line.clear();
            let Ok(read) = reader.read_until(b'\n', &mut line) else {
                break;
            };
            if read == 0 {
                break;
            }
            total += read as u64;
            if total > limit {
                let _ = sender.send(Line::TooLarge);
                break;
            }
            let text = String::from_utf8_lossy(&line).trim_end().to_owned();
            if sender.send(Line::Text(text)).is_err() {
                break;
            }
        }
    });
    receiver
}

/// The handshake, then one `model/list` request for each page, one message at a time: `initialize`; `initialized`; then a
/// request for each page, sent once the previous page's reply has arrived and carrying the cursor that reply named. The text
/// holds every line up to the last reply read. A refused request, a stream that ends first, a reply that is late, or an
/// output past the cap fails the listing.
pub(super) fn converse<W: Write>(
    writer: &mut W,
    lines: &mpsc::Receiver<Line>,
    deadline: Instant,
) -> Result<String, ModelListingError> {
    let mut text = String::new();
    send(
        writer,
        &launch::request(INITIALIZE_ID, "initialize", launch::initialize_params()),
    )?;
    reply(lines, INITIALIZE_ID, deadline, &mut text)?;
    send(writer, &launch::notification("initialized"))?;
    let mut cursor: Option<String> = None;
    for page in 0..MAX_MODEL_PAGES {
        let id = MODEL_LIST_ID + page;
        let params = match &cursor {
            Some(next) => json!({ "cursor": next }),
            None => json!({}),
        };
        send(writer, &launch::request(id, "model/list", params))?;
        let message = reply(lines, id, deadline, &mut text)?;
        cursor = message["result"]["nextCursor"]
            .as_str()
            .filter(|next| !next.is_empty())
            .map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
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

/// Keeps every line in `text` until the reply to request `id` arrives, and returns that reply. A message with a `method` is
/// a request or a notification, never a reply. A reply with an `error` fails the listing, and so does an output past the cap.
fn reply(
    lines: &mpsc::Receiver<Line>,
    id: u64,
    deadline: Instant,
    text: &mut String,
) -> Result<Value, ModelListingError> {
    loop {
        let line = match lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Line::Text(line)) => line,
            Ok(Line::TooLarge) => return Err(too_large()),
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
        return Ok(message);
    }
}

/// Whether `id` numbers a `model/list` page.
fn is_page_id(id: u64) -> bool {
    (MODEL_LIST_ID..MODEL_LIST_ID + MAX_MODEL_PAGES).contains(&id)
}

/// The models of the `model/list` replies in `stdout`, page by page (decision 0166, amendment). A hidden model is not
/// listed. A model is named by its `model` value, the one `-m` takes, with its `id` when that is missing. Each reasoning
/// level it lists is kept when it is a valid option value, and a model that lists none takes none. Its `isDefault` is not
/// read: the declaration keeps the default.
pub(super) fn codex_app_server_rows(stdout: &str) -> Vec<Listed> {
    let replies: Vec<Value> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|message| {
            message.get("method").is_none()
                && message["id"].as_u64().is_some_and(is_page_id)
                && message.get("result").is_some()
        })
        .collect();
    replies
        .iter()
        .filter_map(|reply| reply["result"]["data"].as_array())
        .flatten()
        .filter_map(codex_row)
        .collect()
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
        default_effort: None,
        variants: Vec::new(),
        id: id.to_owned(),
        label: clean_label(entry["displayName"].as_str().unwrap_or(""), id),
        efforts,
        resolved: None,
        replaces_declared: true,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use massorca_protocol::methods::agents::ModelListingFailure;
    use serde_json::{Value, json};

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

    /// Runs the handshake with `replies` queued before it starts, and returns what it wrote and its answer. The stream stays
    /// open unless `ends` says it ends first, so a reply that never comes is a timeout, or a disconnect when it ends.
    fn handshake(
        replies: &[&str],
        timeout: Duration,
        ends: bool,
    ) -> (Vec<String>, Result<String, ModelListingError>) {
        let (sender, lines) = mpsc::channel();
        for reply in replies {
            sender
                .send(Line::Text((*reply).to_owned()))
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
    /// The app-server's output for a reply with `data`: the reply is one line, as on the wire, whatever the layout of
    /// the test's text.
    fn listing_text(data: &str) -> String {
        let data = data.lines().map(str::trim).collect::<String>();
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
    fn an_output_past_the_cap_fails_the_listing_as_too_large() {
        let (sender, lines) = mpsc::channel();
        sender
            .send(Line::Text(INITIALIZE_REPLY.to_owned()))
            .expect("the reply is queued");
        sender.send(Line::TooLarge).expect("the cap is queued");
        let mut written = Vec::new();
        let error = converse(
            &mut written,
            &lines,
            Instant::now() + Duration::from_secs(5),
        )
        .expect_err("the output is too large");
        assert_eq!(error.code, ModelListingFailure::Failed);
        assert!(error.message.contains("too large"), "{}", error.message);
    }

    #[test]
    fn a_stream_past_its_limit_is_reported_as_too_large() {
        let lines = read_lines(Some(Cursor::new(vec![b'a'; 20])), 8);
        assert_eq!(lines.recv().ok(), Some(Line::TooLarge));
    }

    #[test]
    fn a_stream_of_exactly_its_limit_is_read_whole() {
        let lines = read_lines(Some(Cursor::new(b"abc\n".to_vec())), 4);
        assert_eq!(lines.recv().ok(), Some(Line::Text("abc".to_owned())));
        assert!(lines.recv().is_err(), "the stream ended after its one line");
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
    fn each_page_asks_for_the_cursor_the_previous_page_named() {
        let first = r#"{"id":2,"result":{"data":[],"nextCursor":"cursor-2"}}"#;
        let second = r#"{"id":3,"result":{"data":[],"nextCursor":null}}"#;
        let (written, answer) = handshake(
            &[INITIALIZE_REPLY, first, second],
            Duration::from_secs(5),
            false,
        );
        assert!(answer.is_ok(), "{answer:?}");
        let requests: Vec<Value> = written
            .iter()
            .map(|line| serde_json::from_str(line).expect("a JSON line"))
            .collect();
        assert_eq!(requests.len(), 4, "{written:?}");
        assert_eq!(requests[2]["params"], json!({}));
        assert_eq!(requests[3]["id"], 3);
        assert_eq!(requests[3]["params"], json!({ "cursor": "cursor-2" }));
    }

    #[test]
    fn the_listing_reads_at_most_ten_pages() {
        let pages: Vec<String> = (MODEL_LIST_ID..MODEL_LIST_ID + 10)
            .map(|id| format!(r#"{{"id":{id},"result":{{"data":[],"nextCursor":"more"}}}}"#))
            .collect();
        let replies: Vec<&str> = std::iter::once(INITIALIZE_REPLY)
            .chain(pages.iter().map(String::as_str))
            .collect();
        let (written, answer) = handshake(&replies, Duration::from_secs(5), false);
        assert!(answer.is_ok(), "{answer:?}");
        assert_eq!(
            written.len(),
            2 + 10,
            "initialize, initialized, then ten pages: {written:?}"
        );
    }

    #[test]
    fn a_model_list_reply_lists_its_visible_models_with_the_levels_each_takes() {
        let text = listing_text(
            r#"{"id":"gpt-6.2-sol","model":"gpt-6.2-sol","displayName":"GPT-6.2 Sol","hidden":false,"defaultReasoningEffort":"medium","supportedReasoningEfforts":[{"reasoningEffort":"low","description":"Quick"},{"reasoningEffort":"high","description":"Deep"}],"isDefault":true},
               {"id":"gpt-6.3-astra","model":"gpt-6.3-astra","displayName":"GPT-6.3 Astra","hidden":true,"supportedReasoningEfforts":[]},
               {"id":"gpt-6-luna","model":"gpt-6-luna","displayName":"","hidden":false,"supportedReasoningEfforts":[]},
               {"id":"gpt-6.1-terra","model":"gpt-6.1-terra","displayName":"GPT-6.1 Terra","hidden":false}"#,
        );
        assert_eq!(
            codex_app_server_rows(&text),
            [
                Listed {
                    default_effort: None,
                    variants: Vec::new(),
                    id: "gpt-6.2-sol".to_owned(),
                    label: "GPT-6.2 Sol".to_owned(),
                    efforts: Some(vec!["low".to_owned(), "high".to_owned()]),
                    resolved: None,
                    replaces_declared: true,
                },
                Listed {
                    default_effort: None,
                    variants: Vec::new(),
                    id: "gpt-6-luna".to_owned(),
                    label: "gpt-6-luna".to_owned(),
                    efforts: Some(Vec::new()),
                    resolved: None,
                    replaces_declared: true,
                },
                Listed {
                    default_effort: None,
                    variants: Vec::new(),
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
    fn the_rows_of_every_page_are_listed_in_page_order_and_named_in_one_form() {
        let first = r#"{"id":2,"result":{"data":[{"model":"gpt-6.2-sol","displayName":"GPT-6.2-Sol","hidden":false}],"nextCursor":"next"}}"#;
        let second = r#"{"id":3,"result":{"data":[{"model":"gpt-6-luna","displayName":"GPT-6-Luna","hidden":false}],"nextCursor":null}}"#;
        let text = format!("{first}\n{second}\n");
        let rows: Vec<(String, String)> = codex_app_server_rows(&text)
            .into_iter()
            .map(|row| (row.id, row.label))
            .collect();
        assert_eq!(
            rows,
            [
                ("gpt-6.2-sol".to_owned(), "GPT-6.2 Sol".to_owned()),
                ("gpt-6-luna".to_owned(), "GPT-6 Luna".to_owned()),
            ]
        );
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
