//! The broker of one ssh run's askpass prompts (decision 0139). It listens on an owner-only endpoint, answers the
//! helper's requests while the run lasts, and when the run ends it forgets its nonce and removes its endpoint.

use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use uuid::Uuid;
use zeroize::Zeroizing;

use crate::ssh_askpass::{
    ANSWER_WAIT, AskpassError, MAX_REQUEST_BYTES, ReplyOut, Request, nonce_matches,
};
use crate::ssh_endpoint::{self, Connection};
use crate::ssh_prompt::{
    AnswerError, Prompt, PromptAnswerer, PromptKind, PromptSetup, host_key_reply,
};

/// How long a helper may take to send its request.
const REQUEST_WAIT: Duration = Duration::from_secs(10);
/// How long a helper may take to read the reply.
const REPLY_WAIT: Duration = Duration::from_secs(10);

/// What a run's helper needs to reach its broker: the helper program ssh runs, the endpoint, and the run's nonce. The
/// nonce is secret to the run: it is handed to ssh's environment and to nothing else, and it is never logged.
pub struct PromptWiring {
    pub helper: PathBuf,
    pub endpoint: String,
    pub nonce: Zeroizing<String>,
}

impl fmt::Debug for PromptWiring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PromptWiring")
            .field("helper", &self.helper)
            .field("endpoint", &self.endpoint)
            .field("nonce", &"<redacted>")
            .finish()
    }
}

/// One run's broker. Dropping it ends the run's prompts: the nonce is forgotten at once, and the endpoint is removed.
pub struct PromptBroker {
    wiring: PromptWiring,
    shared: Arc<Shared>,
}

/// State the serving thread and the broker share.
struct Shared {
    /// The run's nonce while the run lasts. Dropping the broker clears it, so nothing is answered after.
    nonce: Mutex<Option<Zeroizing<String>>>,
    stop: AtomicBool,
    answerer: Arc<dyn PromptAnswerer>,
}

/// The outcome of one request, before it is written: an answer, zeroed once written, or the reason for a refusal.
enum Outcome {
    Answer(Zeroizing<String>),
    Refused(String),
}

impl PromptBroker {
    /// Starts the broker for one run: a new endpoint, a new nonce, and the thread that serves them.
    pub fn start(setup: &PromptSetup) -> Result<Self, AskpassError> {
        let listener = ssh_endpoint::Listener::bind()?;
        let endpoint = listener.endpoint().to_owned();
        let nonce = Zeroizing::new(new_nonce());
        let shared = Arc::new(Shared {
            nonce: Mutex::new(Some(nonce.clone())),
            stop: AtomicBool::new(false),
            answerer: Arc::clone(&setup.answerer),
        });
        let worker = Arc::clone(&shared);
        let spawned = thread::Builder::new()
            .name("massorca-askpass".to_owned())
            .spawn(move || serve(&listener, &worker));
        if let Err(error) = spawned {
            ssh_endpoint::remove(&endpoint);
            return Err(AskpassError::Start(format!(
                "the prompt thread could not start: {error}"
            )));
        }
        Ok(Self {
            wiring: PromptWiring {
                helper: setup.helper.clone(),
                endpoint,
                nonce,
            },
            shared,
        })
    }

    /// What the run's ssh needs in its environment to reach this broker.
    pub fn wiring(&self) -> &PromptWiring {
        &self.wiring
    }
}

impl Drop for PromptBroker {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Ok(mut nonce) = self.shared.nonce.lock() {
            // Replacing the value drops the old one, which zeroes it.
            *nonce = None;
        }
        ssh_endpoint::poke(&self.wiring.endpoint);
        ssh_endpoint::remove(&self.wiring.endpoint);
    }
}

impl fmt::Debug for PromptBroker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PromptBroker")
            .field("wiring", &self.wiring)
            .finish_non_exhaustive()
    }
}

/// Serves requests until the broker is dropped. Each request is one connection.
fn serve(listener: &ssh_endpoint::Listener, shared: &Shared) {
    while !shared.stop.load(Ordering::SeqCst) {
        let Ok(mut connection) = listener.accept() else {
            break;
        };
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        handle(&mut connection, shared);
    }
}

fn handle(connection: &mut Connection, shared: &Shared) {
    let _ = connection.set_timeouts(REQUEST_WAIT, REPLY_WAIT);
    let outcome = match read_request(connection) {
        Ok(request) => answer(request, shared),
        Err(reason) => Outcome::Refused(reason),
    };
    write_outcome(connection, &outcome);
}

/// One request line: the nonce and the prompt. Anything else is refused without a prompt being shown.
fn read_request(connection: &mut Connection) -> Result<Request, String> {
    let mut reader = BufReader::new(connection.by_ref().take(MAX_REQUEST_BYTES));
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|_| "the request could not be read".to_owned())?;
    serde_json::from_str(&line).map_err(|_| "the request is malformed".to_owned())
}

/// Answers one request. The nonce is checked before anything is shown, so a wrong one never reaches the user.
fn answer(request: Request, shared: &Shared) -> Outcome {
    if shared.stop.load(Ordering::SeqCst) {
        return Outcome::Refused("the ssh run has ended".to_owned());
    }
    let allowed = shared
        .nonce
        .lock()
        .ok()
        .and_then(|nonce| {
            nonce
                .as_ref()
                .map(|expected| nonce_matches(expected.as_str(), &request.nonce))
        })
        .unwrap_or(false);
    if !allowed {
        return Outcome::Refused("this prompt is not allowed for this run".to_owned());
    }
    let prompt = Prompt::new(&request.prompt);
    let kind = prompt.kind;
    match ask(shared, prompt) {
        Ok(typed) => match kind {
            PromptKind::HostKey => {
                Outcome::Answer(Zeroizing::new(host_key_reply(&typed).to_owned()))
            }
            PromptKind::Secret => Outcome::Answer(typed),
        },
        Err(error) => Outcome::Refused(error.to_string()),
    }
}

/// Asks the user on a thread of its own, so a user who never answers ends the wait after `ANSWER_WAIT` rather than
/// holding the run open.
fn ask(shared: &Shared, prompt: Prompt) -> Result<Zeroizing<String>, AnswerError> {
    let (sender, receiver) = mpsc::channel();
    let answerer = Arc::clone(&shared.answerer);
    thread::Builder::new()
        .name("massorca-askpass-prompt".to_owned())
        .spawn(move || {
            let _ = sender.send(answerer.answer(&prompt));
        })
        .map_err(|error| AnswerError::Failed(format!("the prompt could not be shown: {error}")))?;
    receiver
        .recv_timeout(ANSWER_WAIT)
        .unwrap_or_else(|_| Err(AnswerError::Failed("no answer came in time".to_owned())))
}

/// Writes the reply as one JSON line, then closes the exchange.
fn write_outcome(connection: &mut Connection, outcome: &Outcome) {
    let written = match outcome {
        Outcome::Answer(answer) => serde_json::to_writer(
            &mut *connection,
            &ReplyOut {
                answer: Some(answer.as_str()),
                refused: None,
            },
        ),
        Outcome::Refused(reason) => serde_json::to_writer(
            &mut *connection,
            &ReplyOut {
                answer: None,
                refused: Some(reason.as_str()),
            },
        ),
    };
    if written.is_ok() {
        let _ = connection
            .write_all(b"\n")
            .and_then(|()| connection.flush());
    }
}

/// Two random UUIDs in hex: 244 random bits, unique to one run.
fn new_nonce() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::path::Path;

    use super::*;
    use crate::ssh_askpass::answer;

    /// Answers from a script, in order, and remembers every prompt it was asked.
    struct Scripted {
        replies: Mutex<VecDeque<Result<String, AnswerError>>>,
        asked: Mutex<Vec<Prompt>>,
    }

    impl Scripted {
        fn new(replies: Vec<Result<&str, AnswerError>>) -> Arc<Self> {
            Arc::new(Self {
                replies: Mutex::new(
                    replies
                        .into_iter()
                        .map(|reply| reply.map(str::to_owned))
                        .collect(),
                ),
                asked: Mutex::new(Vec::new()),
            })
        }

        fn asked(&self) -> Vec<Prompt> {
            self.asked.lock().expect("the record").clone()
        }
    }

    impl PromptAnswerer for Scripted {
        fn answer(&self, prompt: &Prompt) -> Result<Zeroizing<String>, AnswerError> {
            self.asked.lock().expect("the record").push(prompt.clone());
            let reply = self
                .replies
                .lock()
                .expect("the script")
                .pop_front()
                .unwrap_or(Err(AnswerError::Declined));
            reply.map(Zeroizing::new)
        }
    }

    fn start(answerer: &Arc<Scripted>) -> PromptBroker {
        let setup = PromptSetup {
            helper: PathBuf::from("massorca"),
            answerer: Arc::clone(answerer) as Arc<dyn PromptAnswerer>,
        };
        PromptBroker::start(&setup).expect("a broker")
    }

    const PASSWORD: &str = "deploy@vps's password: ";
    const HOST_KEY: &str = "Are you sure you want to continue connecting (yes/no/[fingerprint])? ";

    #[test]
    fn a_secret_reaches_the_helper_for_the_right_nonce_and_is_asked_once() {
        let answerer = Scripted::new(vec![Ok("hunter2")]);
        let broker = start(&answerer);
        let wiring = broker.wiring();
        let reply = answer(&wiring.endpoint, &wiring.nonce, PASSWORD).expect("answered");
        assert_eq!(reply.as_str(), "hunter2");
        let asked = answerer.asked();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].kind, PromptKind::Secret);
        assert_eq!(asked[0].text, PASSWORD);
    }

    #[test]
    fn a_wrong_nonce_is_refused_and_the_user_is_never_asked() {
        let answerer = Scripted::new(vec![Ok("hunter2")]);
        let broker = start(&answerer);
        let endpoint = broker.wiring().endpoint.clone();
        match answer(&endpoint, "not-the-nonce", PASSWORD) {
            Err(AskpassError::Refused(reason)) => {
                assert!(reason.contains("not allowed"), "{reason}");
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert!(answerer.asked().is_empty(), "no prompt for a wrong nonce");
    }

    #[test]
    fn a_host_key_question_gets_no_when_the_user_only_presses_enter() {
        let answerer = Scripted::new(vec![Ok("")]);
        let broker = start(&answerer);
        let wiring = broker.wiring();
        let reply = answer(&wiring.endpoint, &wiring.nonce, HOST_KEY).expect("answered");
        assert_eq!(reply.as_str(), "no", "an empty answer is never a yes");
        assert_eq!(answerer.asked()[0].kind, PromptKind::HostKey);
    }

    #[test]
    fn a_host_key_question_gets_yes_only_when_the_user_types_yes() {
        let answerer = Scripted::new(vec![Ok("yes\n"), Ok("y")]);
        let broker = start(&answerer);
        let wiring = broker.wiring();
        let accepted = answer(&wiring.endpoint, &wiring.nonce, HOST_KEY).expect("answered");
        assert_eq!(accepted.as_str(), "yes");
        let shortened = answer(&wiring.endpoint, &wiring.nonce, HOST_KEY).expect("answered");
        assert_eq!(shortened.as_str(), "no", "a bare y is not yes");
    }

    #[test]
    fn a_declined_prompt_is_refused_to_the_helper() {
        let answerer = Scripted::new(vec![Err(AnswerError::Declined)]);
        let broker = start(&answerer);
        let wiring = broker.wiring();
        match answer(&wiring.endpoint, &wiring.nonce, PASSWORD) {
            Err(AskpassError::Refused(reason)) => assert_eq!(reason, "the prompt was declined"),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn dropping_the_broker_forgets_the_nonce_and_removes_the_endpoint() {
        let answerer = Scripted::new(vec![Ok("hunter2")]);
        let broker = start(&answerer);
        let endpoint = broker.wiring().endpoint.clone();
        let nonce = broker.wiring().nonce.as_str().to_owned();
        drop(broker);
        assert!(
            answer(&endpoint, &nonce, PASSWORD).is_err(),
            "a run that ended answers nothing"
        );
        assert!(answerer.asked().is_empty(), "no prompt after the run ended");
        assert!(!Path::new(&endpoint).exists() || cfg!(windows));
    }

    #[test]
    fn the_nonce_is_long_random_and_differs_between_runs() {
        let first = new_nonce();
        let second = new_nonce();
        assert_eq!(first.len(), 64);
        assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }
}
