//! The askpass side of decision 0139: the protocol between the `massorca` binary that ssh runs as SSH_ASKPASS and the
//! prompt broker of its run. The helper answers one prompt over the run's owner-only endpoint and prints only the
//! answer for ssh; it never logs the prompt, the nonce or the answer.

use std::io::{BufRead, BufReader, Read, Write};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::ssh_endpoint;

/// Names the broker's endpoint. Its presence is what makes the `massorca` binary act as askpass.
pub const ENDPOINT_ENV: &str = "MASSORCA_ASKPASS_ENDPOINT";
/// Carries the run's nonce. It is valid for this run's broker only, and only while the run lasts.
pub const NONCE_ENV: &str = "MASSORCA_ASKPASS_NONCE";
/// The longest request the broker reads. A prompt is cut to 1024 characters, so this leaves room for escapes.
pub const MAX_REQUEST_BYTES: u64 = 16 * 1024;
/// The longest reply the helper reads.
const MAX_REPLY_BYTES: u64 = 64 * 1024;
/// How long the broker waits for the user to answer one prompt before it refuses.
pub const ANSWER_WAIT: Duration = Duration::from_secs(300);
/// How long the helper waits for a reply: the broker's answer wait plus a margin, so a silent broker still ends.
const REPLY_WAIT: Duration = Duration::from_secs(330);
/// How long the helper may take to send its request.
const REQUEST_WAIT: Duration = Duration::from_secs(10);

/// Why a prompt could not be answered through the broker.
#[derive(Debug, thiserror::Error)]
pub enum AskpassError {
    #[error(
        "no prompt broker is running for this ssh run; run `massorca host add-ssh --interactive` in a terminal"
    )]
    NoBroker,
    #[error("the prompt endpoint is not owned by this user, so it was not used")]
    NotOwned,
    #[error("the prompt endpoint cannot be used: {0}")]
    Unusable(String),
    #[error("the prompt broker could not start: {0}")]
    Start(String),
    #[error("the prompt was refused: {0}")]
    Refused(String),
    #[error("the prompt broker sent a reply that was not understood")]
    BadReply,
}

/// What the helper sends: the run's nonce and ssh's prompt text, as data.
#[derive(Serialize)]
struct RequestOut<'a> {
    nonce: &'a str,
    prompt: &'a str,
}

/// What the broker reads. The broker keeps it only while it answers.
#[derive(Deserialize)]
pub(crate) struct Request {
    pub nonce: String,
    pub prompt: String,
}

/// The broker's reply: the answer, or the reason it refused. Exactly one of the two is set.
#[derive(Serialize)]
pub(crate) struct ReplyOut<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<&'a str>,
}

#[derive(Deserialize)]
struct ReplyIn {
    #[serde(default)]
    answer: Option<String>,
    #[serde(default)]
    refused: Option<String>,
}

/// Asks the broker at `endpoint` to answer `prompt` for the run that `nonce` names, and returns the answer. The answer
/// is held in a zeroizing buffer; the request never carries it.
pub fn answer(
    endpoint: &str,
    nonce: &str,
    prompt: &str,
) -> Result<Zeroizing<String>, AskpassError> {
    let mut connection = ssh_endpoint::connect(endpoint)?;
    connection
        .set_timeouts(REPLY_WAIT, REQUEST_WAIT)
        .map_err(|error| AskpassError::Unusable(error.to_string()))?;
    let mut request =
        serde_json::to_vec(&RequestOut { nonce, prompt }).map_err(|_| AskpassError::BadReply)?;
    request.push(b'\n');
    connection
        .write_all(&request)
        .and_then(|()| connection.flush())
        .map_err(|error| AskpassError::Unusable(error.to_string()))?;
    let mut reader = BufReader::new((&mut connection).take(MAX_REPLY_BYTES));
    let mut line = Zeroizing::new(String::new());
    reader
        .read_line(&mut line)
        .map_err(|error| AskpassError::Unusable(error.to_string()))?;
    let reply: ReplyIn = serde_json::from_str(&line).map_err(|_| AskpassError::BadReply)?;
    match (reply.answer, reply.refused) {
        (Some(answer), _) => Ok(Zeroizing::new(answer)),
        (None, Some(reason)) => Err(AskpassError::Refused(reason)),
        (None, None) => Err(AskpassError::BadReply),
    }
}

/// Whether `given` is the run's `expected` nonce. Compared without stopping at the first difference; an empty nonce
/// never matches, so a broker with no nonce refuses everything.
pub fn nonce_matches(expected: &str, given: &str) -> bool {
    !expected.is_empty() && bool::from(expected.as_bytes().ct_eq(given.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_nonce_matches() {
        let nonce = "0123456789abcdef0123456789abcdef";
        assert!(nonce_matches(nonce, nonce));
        assert!(!nonce_matches(nonce, "0123456789abcdef0123456789abcdee"));
        assert!(!nonce_matches(nonce, &nonce[..16]));
        assert!(!nonce_matches(nonce, &format!("{nonce}0")));
        assert!(!nonce_matches(nonce, ""));
        assert!(!nonce_matches("", ""), "an empty nonce is never a match");
    }
}
