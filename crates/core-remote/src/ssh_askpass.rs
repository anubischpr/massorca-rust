//! The askpass side of decision 0139: the protocol between the `massorca` binary that ssh runs as SSH_ASKPASS and the
//! prompt broker of its run. The helper answers one prompt over the run's owner-only endpoint and prints only the
//! answer for ssh; it never logs the prompt, the nonce or the answer.

use std::fmt;
use std::io::{self, Read, Write};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::ssh_endpoint;

/// Names the broker's endpoint. Its presence is what makes the `massorca` binary act as askpass.
pub const ENDPOINT_ENV: &str = "MASSORCA_ASKPASS_ENDPOINT";
/// Carries the run's nonce. It is valid for this run's broker only, and only while the run lasts.
pub const NONCE_ENV: &str = "MASSORCA_ASKPASS_NONCE";
/// Where ssh names the kind of prompt: unset for a secret, `confirm` for a yes-or-no question, `none` for a notice.
pub const PROMPT_TYPE_ENV: &str = "SSH_ASKPASS_PROMPT";
/// The longest request the broker reads: the whole prompt, which is classified before it is cut for display.
pub const MAX_REQUEST_BYTES: u64 = 16 * 1024;
/// The longest reply the helper reads.
const MAX_REPLY_BYTES: usize = 64 * 1024;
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

/// What the helper sends: the run's nonce, ssh's prompt text as data, and ssh's prompt type when it set one.
#[derive(Serialize)]
struct RequestOut<'a> {
    nonce: &'a str,
    prompt: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_type: Option<&'a str>,
}

/// What the broker reads. The broker keeps it only while it answers.
#[derive(Deserialize)]
pub(crate) struct Request {
    pub nonce: String,
    pub prompt: String,
    #[serde(default)]
    pub prompt_type: Option<String>,
}

/// The broker's reply: the answer, a notice shown, or the reason it refused. Exactly one of the three is set.
#[derive(Serialize)]
pub(crate) struct ReplyOut<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shown: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<&'a str>,
}

#[derive(Deserialize)]
struct ReplyIn {
    #[serde(default)]
    answer: Option<String>,
    #[serde(default)]
    shown: Option<bool>,
    #[serde(default)]
    refused: Option<String>,
}

/// What the broker gave back for one prompt.
pub enum Reply {
    /// The answer for ssh, zeroed when dropped.
    Answer(Zeroizing<String>),
    /// A notice was shown; there is nothing to print.
    Shown,
}

impl fmt::Debug for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Answer(_) => f.write_str("Reply::Answer(<redacted>)"),
            Self::Shown => f.write_str("Reply::Shown"),
        }
    }
}

/// Asks the broker at `endpoint` to answer `prompt`, of ssh's `prompt_type`, for the run that `nonce` names. The answer
/// is held in a zeroizing buffer, and so is the reply line it came in; the request never carries it.
pub fn answer(
    endpoint: &str,
    nonce: &str,
    prompt: &str,
    prompt_type: Option<&str>,
) -> Result<Reply, AskpassError> {
    let mut connection = ssh_endpoint::connect(endpoint)?;
    connection
        .set_timeouts(REPLY_WAIT, REQUEST_WAIT)
        .map_err(|error| AskpassError::Unusable(error.to_string()))?;
    let mut request = serde_json::to_vec(&RequestOut {
        nonce,
        prompt,
        prompt_type,
    })
    .map_err(|_| AskpassError::BadReply)?;
    request.push(b'\n');
    connection
        .write_all(&request)
        .and_then(|()| connection.flush())
        .map_err(|error| AskpassError::Unusable(error.to_string()))?;
    let line = read_reply_line(&mut connection)?;
    let reply: ReplyIn = serde_json::from_slice(&line).map_err(|_| AskpassError::BadReply)?;
    match (reply.answer, reply.shown, reply.refused) {
        (Some(answer), _, _) => Ok(Reply::Answer(Zeroizing::new(answer))),
        (None, Some(true), _) => Ok(Reply::Shown),
        (None, _, Some(reason)) => Err(AskpassError::Refused(reason)),
        _ => Err(AskpassError::BadReply),
    }
}

/// Reads the reply up to its newline into a zeroizing buffer sized up front, so it never reallocates and leaves no
/// copy of the answer behind; the read chunk is zeroizing too.
fn read_reply_line(connection: &mut impl Read) -> Result<Zeroizing<Vec<u8>>, AskpassError> {
    let mut line = Zeroizing::new(Vec::with_capacity(MAX_REPLY_BYTES));
    let mut chunk = Zeroizing::new([0_u8; 512]);
    loop {
        let read = match connection.read(&mut chunk[..]) {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(AskpassError::Unusable(error.to_string())),
        };
        if read == 0 {
            return Ok(line);
        }
        let part = &chunk[..read];
        let end = part.iter().position(|byte| *byte == b'\n');
        let kept = &part[..end.unwrap_or(read)];
        if line.len() + kept.len() > MAX_REPLY_BYTES {
            return Err(AskpassError::BadReply);
        }
        line.extend_from_slice(kept);
        if end.is_some() {
            return Ok(line);
        }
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
    fn the_reply_line_ends_at_its_newline_and_a_reply_too_long_is_refused() {
        let mut reply: &[u8] = b"{\"answer\":\"x\"}\nrest";
        let line = read_reply_line(&mut reply).expect("a line");
        assert_eq!(line.as_slice(), b"{\"answer\":\"x\"}");
        let long = vec![b'a'; MAX_REPLY_BYTES + 1];
        assert!(matches!(
            read_reply_line(&mut long.as_slice()),
            Err(AskpassError::BadReply)
        ));
    }

    #[test]
    fn a_reply_debug_shows_its_kind_and_never_the_answer() {
        let reply = Reply::Answer(Zeroizing::new("hunter2-secret".to_owned()));
        let shown = format!("{reply:?}");
        assert!(shown.contains("Answer"), "{shown}");
        assert!(!shown.contains("hunter2"), "{shown}");
        assert_eq!(format!("{:?}", Reply::Shown), "Reply::Shown");
    }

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
