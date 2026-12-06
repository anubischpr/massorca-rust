//! The broker of one ssh run's askpass prompts (decision 0139). It listens on an owner-only endpoint, answers the
//! helper's requests while the run lasts, and when the run ends it forgets its nonce and removes its endpoint.

use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use uuid::Uuid;
use zeroize::Zeroizing;

use crate::ssh_askpass::{
    ANSWER_WAIT, AskpassError, MAX_REQUEST_BYTES, ReplyOut, Request, nonce_matches,
};
use crate::ssh_endpoint::{self, Connection};
use crate::ssh_prompt::{
    AnswerCancel, AnswerError, Prompt, PromptAnswerer, PromptKind, PromptSetup, host_key_reply,
    is_explicit_yes,
};

/// How long a helper may take to send its request.
const REQUEST_WAIT: Duration = Duration::from_secs(10);
/// How long a helper may take to read the reply.
const REPLY_WAIT: Duration = Duration::from_secs(10);
/// How long a cancelled reader has to give the terminal back before the broker moves on.
const CANCEL_GRACE: Duration = Duration::from_secs(5);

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
    /// How long the user has to answer one prompt.
    answer_wait: Duration,
    /// Held by the thread reading the user's answer, so a reader that outlived its prompt finishes before the next
    /// prompt is asked, and a late line never answers a later prompt.
    reader: Arc<Mutex<()>>,
    /// The wait of the prompt being asked now, if any: dropping the broker cancels it, so the terminal is given back.
    in_flight: Mutex<Option<AnswerCancel>>,
}

/// The outcome of one request, before it is written: an answer, zeroed once written, a notice to show once the
/// helper is let go, or the reason for a refusal.
enum Outcome {
    Answer(Zeroizing<String>),
    Notice(Prompt),
    Refused(String),
}

impl PromptBroker {
    /// Starts the broker for one run: a new endpoint, a new nonce, and the thread that serves them.
    pub fn start(setup: &PromptSetup) -> Result<Self, AskpassError> {
        Self::start_with_wait(setup, ANSWER_WAIT)
    }

    fn start_with_wait(setup: &PromptSetup, answer_wait: Duration) -> Result<Self, AskpassError> {
        let listener = ssh_endpoint::Listener::bind()?;
        let endpoint = listener.endpoint().to_owned();
        let nonce = Zeroizing::new(new_nonce());
        let shared = Arc::new(Shared {
            nonce: Mutex::new(Some(nonce.clone())),
            stop: AtomicBool::new(false),
            answerer: Arc::clone(&setup.answerer),
            answer_wait,
            reader: Arc::new(Mutex::new(())),
            in_flight: Mutex::new(None),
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
        // A prompt still waiting for the user ends now, so its terminal prompt goes away with the run.
        if let Ok(in_flight) = self.shared.in_flight.lock()
            && let Some(cancel) = in_flight.as_ref()
        {
            cancel.cancel();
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
        let notice = handle(&mut connection, shared);
        // The helper is let go first, so a notice never holds it or the endpoint.
        drop(connection);
        if let Some(prompt) = notice {
            shared.answerer.notify(&prompt);
        }
    }
}

/// Answers one request, and returns a notice still to be shown.
fn handle(connection: &mut Connection, shared: &Shared) -> Option<Prompt> {
    let _ = connection.set_timeouts(REQUEST_WAIT, REPLY_WAIT);
    let outcome = match read_request(connection) {
        Ok(request) => answer(request, shared),
        Err(reason) => Outcome::Refused(reason),
    };
    write_outcome(connection, &outcome);
    match outcome {
        Outcome::Notice(prompt) => Some(prompt),
        Outcome::Answer(_) | Outcome::Refused(_) => None,
    }
}

/// One request line: the nonce, the prompt and its type. Anything else is refused without a prompt being shown.
fn read_request(connection: &mut Connection) -> Result<Request, String> {
    let mut reader = BufReader::new(Read::by_ref(connection).take(MAX_REQUEST_BYTES));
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
    let prompt = Prompt::new(&request.prompt, request.prompt_type.as_deref());
    let kind = prompt.kind;
    if kind == PromptKind::Notice {
        return Outcome::Notice(prompt);
    }
    // Every failure below is a refusal, so the helper exits non-zero and ssh reads no answer, never a yes.
    match ask(shared, prompt) {
        Ok(typed) => match kind {
            PromptKind::HostKey => {
                Outcome::Answer(Zeroizing::new(host_key_reply(&typed).to_owned()))
            }
            PromptKind::Confirm if is_explicit_yes(&typed) => {
                Outcome::Answer(Zeroizing::new("yes".to_owned()))
            }
            PromptKind::Confirm => Outcome::Refused("the question was answered no".to_owned()),
            PromptKind::Secret => Outcome::Answer(typed),
            PromptKind::Notice => Outcome::Refused("a notice takes no answer".to_owned()),
        },
        Err(error) => Outcome::Refused(error.to_string()),
    }
}

/// Asks the user on a thread of its own, so a user who never answers ends the wait after `answer_wait` rather than
/// holding the run open. On timeout the reader is cancelled and given `CANCEL_GRACE` to restore the terminal; its
/// answer, if one still comes, is discarded.
fn ask(shared: &Shared, prompt: Prompt) -> Result<Zeroizing<String>, AnswerError> {
    let (sender, receiver) = mpsc::channel();
    let answerer = Arc::clone(&shared.answerer);
    let reader = Arc::clone(&shared.reader);
    let cancel = AnswerCancel::new(shared.answer_wait);
    let reader_cancel = cancel.clone();
    {
        let mut in_flight = shared
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // Checked under the lock Drop takes: a prompt started as the run ends is cancelled, never left waiting.
        if shared.stop.load(Ordering::SeqCst) {
            return Err(AnswerError::Failed("the ssh run has ended".to_owned()));
        }
        *in_flight = Some(cancel.clone());
    }
    let spawned = thread::Builder::new()
        .name("massorca-askpass-prompt".to_owned())
        .spawn(move || {
            let _turn = reader.lock().unwrap_or_else(PoisonError::into_inner);
            let answer = if reader_cancel.is_cancelled() {
                Err(AnswerError::TimedOut)
            } else {
                answerer.answer(&prompt, &reader_cancel)
            };
            let _ = sender.send(answer);
        });
    let answer = match spawned {
        Err(error) => Err(AnswerError::Failed(format!(
            "the prompt could not be shown: {error}"
        ))),
        Ok(_) => match receiver.recv_timeout(shared.answer_wait) {
            Ok(answer) => answer,
            Err(_) => {
                cancel.cancel();
                let _ = receiver.recv_timeout(CANCEL_GRACE);
                Err(AnswerError::TimedOut)
            }
        },
    };
    *shared
        .in_flight
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;
    answer
}

/// Writes the reply as one JSON line, then closes the exchange.
fn write_outcome(connection: &mut Connection, outcome: &Outcome) {
    let written = match outcome {
        Outcome::Answer(answer) => serde_json::to_writer(
            &mut *connection,
            &ReplyOut {
                answer: Some(answer.as_str()),
                shown: None,
                refused: None,
            },
        ),
        Outcome::Notice(_) => serde_json::to_writer(
            &mut *connection,
            &ReplyOut {
                answer: None,
                shown: Some(true),
                refused: None,
            },
        ),
        Outcome::Refused(reason) => serde_json::to_writer(
            &mut *connection,
            &ReplyOut {
                answer: None,
                shown: None,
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
    use std::time::Instant;

    use super::*;
    use crate::ssh_askpass::{self, Reply};

    /// Answers from a script, in order, and remembers every prompt it was asked and every notice it showed.
    struct Scripted {
        replies: Mutex<VecDeque<Result<String, AnswerError>>>,
        asked: Mutex<Vec<Prompt>>,
        noticed: Mutex<Vec<Prompt>>,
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
                noticed: Mutex::new(Vec::new()),
            })
        }

        fn asked(&self) -> Vec<Prompt> {
            self.asked.lock().expect("the record").clone()
        }

        fn noticed(&self) -> Vec<Prompt> {
            self.noticed.lock().expect("the record").clone()
        }
    }

    impl PromptAnswerer for Scripted {
        fn answer(
            &self,
            prompt: &Prompt,
            _cancel: &AnswerCancel,
        ) -> Result<Zeroizing<String>, AnswerError> {
            self.asked.lock().expect("the record").push(prompt.clone());
            let reply = self
                .replies
                .lock()
                .expect("the script")
                .pop_front()
                .unwrap_or(Err(AnswerError::Declined));
            reply.map(Zeroizing::new)
        }

        fn notify(&self, prompt: &Prompt) {
            self.noticed
                .lock()
                .expect("the record")
                .push(prompt.clone());
        }
    }

    fn setup(answerer: Arc<dyn PromptAnswerer>) -> PromptSetup {
        PromptSetup {
            helper: PathBuf::from("massorca"),
            answerer,
        }
    }

    fn start(answerer: &Arc<Scripted>) -> PromptBroker {
        PromptBroker::start(&setup(Arc::clone(answerer) as Arc<dyn PromptAnswerer>))
            .expect("a broker")
    }

    /// Asks the broker as the helper does and returns the answer; a shown notice or a refusal fails the test.
    fn answer(
        endpoint: &str,
        nonce: &str,
        prompt: &str,
    ) -> Result<Zeroizing<String>, AskpassError> {
        typed_answer(endpoint, nonce, prompt, None)
    }

    fn typed_answer(
        endpoint: &str,
        nonce: &str,
        prompt: &str,
        prompt_type: Option<&str>,
    ) -> Result<Zeroizing<String>, AskpassError> {
        match ssh_askpass::answer(endpoint, nonce, prompt, prompt_type)? {
            Reply::Answer(answer) => Ok(answer),
            Reply::Shown => panic!("expected an answer, the broker showed a notice"),
        }
    }

    fn refusal(result: Result<Zeroizing<String>, AskpassError>) -> String {
        match result {
            Err(AskpassError::Refused(reason)) => reason,
            Err(other) => panic!("expected a refusal, got {other}"),
            Ok(answer) => panic!("expected a refusal, got the answer {:?}", answer.as_str()),
        }
    }

    const PASSWORD: &str = "deploy@vps's password: ";
    const HOST_KEY: &str = "Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
    const CONFIRM: &str = "Allow use of key deploy@vps?";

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
        let reason = refusal(answer(&endpoint, "not-the-nonce", PASSWORD));
        assert!(reason.contains("not allowed"), "{reason}");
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
    fn a_confirm_question_gets_yes_only_for_an_explicit_yes_and_is_refused_otherwise() {
        let answerer = Scripted::new(vec![
            Ok("yes"),
            Ok(""),
            Ok("y"),
            Err(AnswerError::Declined),
            Err(AnswerError::Failed("the terminal went away".to_owned())),
        ]);
        let broker = start(&answerer);
        let wiring = broker.wiring();
        let ask = || typed_answer(&wiring.endpoint, &wiring.nonce, CONFIRM, Some("confirm"));
        assert_eq!(ask().expect("answered").as_str(), "yes");
        assert_eq!(refusal(ask()), "the question was answered no", "Enter");
        assert_eq!(refusal(ask()), "the question was answered no", "a bare y");
        assert_eq!(refusal(ask()), "the prompt was declined", "a closed dialog");
        assert_eq!(refusal(ask()), "the terminal went away", "an error");
        assert!(
            answerer
                .asked()
                .iter()
                .all(|prompt| prompt.kind == PromptKind::Confirm)
        );
    }

    #[test]
    fn an_unknown_prompt_type_is_a_confirm_question() {
        let answerer = Scripted::new(vec![Ok("")]);
        let broker = start(&answerer);
        let wiring = broker.wiring();
        let reason = refusal(typed_answer(
            &wiring.endpoint,
            &wiring.nonce,
            "Proceed?",
            Some("future-kind"),
        ));
        assert_eq!(reason, "the question was answered no");
        assert_eq!(answerer.asked()[0].kind, PromptKind::Confirm);
    }

    #[test]
    fn a_notice_is_shown_at_once_and_nothing_is_read() {
        let answerer = Scripted::new(vec![Ok("must not be read")]);
        let broker = start(&answerer);
        let wiring = broker.wiring();
        let touch = "Confirm user presence for key ED25519-SK SHA256:placeholder";
        let started = Instant::now();
        let reply = ssh_askpass::answer(&wiring.endpoint, &wiring.nonce, touch, Some("none"))
            .expect("shown");
        assert!(matches!(reply, Reply::Shown), "{reply:?}");
        assert!(started.elapsed() < Duration::from_secs(5), "no waiting");
        assert!(answerer.asked().is_empty(), "a notice reads nothing");
        // The notice is shown after the helper is let go; the next request waits for it.
        let after = answer(&wiring.endpoint, &wiring.nonce, PASSWORD).expect("answered");
        assert_eq!(after.as_str(), "must not be read");
        let noticed = answerer.noticed();
        assert_eq!(noticed.len(), 1);
        assert_eq!(noticed[0].kind, PromptKind::Notice);
        assert_eq!(noticed[0].text, touch);
    }

    /// The first prompt's reader ignores the user until cancelled, then takes a while to give the terminal back; every
    /// later prompt is answered at once. Records the order of what happened.
    struct SlowFirst {
        first: AtomicBool,
        events: Mutex<Vec<&'static str>>,
    }

    impl SlowFirst {
        fn record(&self, event: &'static str) {
            self.events.lock().expect("the record").push(event);
        }
    }

    impl PromptAnswerer for SlowFirst {
        fn answer(
            &self,
            _prompt: &Prompt,
            cancel: &AnswerCancel,
        ) -> Result<Zeroizing<String>, AnswerError> {
            if self.first.swap(false, Ordering::SeqCst) {
                self.record("first asked");
                while !cancel.is_cancelled() {
                    thread::sleep(Duration::from_millis(10));
                }
                thread::sleep(Duration::from_millis(100));
                self.record("first gave the terminal back");
                return Ok(Zeroizing::new("yes".to_owned()));
            }
            self.record("second asked");
            Ok(Zeroizing::new("second answer".to_owned()))
        }

        fn notify(&self, _prompt: &Prompt) {}
    }

    #[test]
    fn a_timed_out_question_is_refused_and_its_late_line_never_answers_the_next_prompt() {
        let answerer = Arc::new(SlowFirst {
            first: AtomicBool::new(true),
            events: Mutex::new(Vec::new()),
        });
        let broker = PromptBroker::start_with_wait(
            &setup(Arc::clone(&answerer) as Arc<dyn PromptAnswerer>),
            Duration::from_millis(200),
        )
        .expect("a broker");
        let wiring = broker.wiring();
        let timed_out = typed_answer(&wiring.endpoint, &wiring.nonce, CONFIRM, Some("confirm"));
        assert_eq!(
            refusal(timed_out),
            "no answer came in time",
            "a timeout is a no"
        );
        let next = answer(&wiring.endpoint, &wiring.nonce, PASSWORD).expect("answered");
        assert_eq!(next.as_str(), "second answer", "the late yes was discarded");
        assert_eq!(
            *answerer.events.lock().expect("the record"),
            [
                "first asked",
                "first gave the terminal back",
                "second asked"
            ],
            "the cancelled reader finished before the next prompt was asked"
        );
    }

    /// Waits for the user until its prompt is cancelled, then reports that it returned.
    struct WaitsForCancel {
        asked: Mutex<mpsc::Sender<()>>,
        returned: Mutex<mpsc::Sender<()>>,
    }

    impl PromptAnswerer for WaitsForCancel {
        fn answer(
            &self,
            _prompt: &Prompt,
            cancel: &AnswerCancel,
        ) -> Result<Zeroizing<String>, AnswerError> {
            let _ = self.asked.lock().expect("the record").send(());
            while !cancel.is_cancelled() {
                thread::sleep(Duration::from_millis(10));
            }
            let _ = self.returned.lock().expect("the record").send(());
            Err(AnswerError::Declined)
        }

        fn notify(&self, _prompt: &Prompt) {}
    }

    #[test]
    fn dropping_the_broker_cancels_a_prompt_still_waiting_for_the_user() {
        let (asked_tx, asked_rx) = mpsc::channel();
        let (returned_tx, returned_rx) = mpsc::channel();
        let answerer = Arc::new(WaitsForCancel {
            asked: Mutex::new(asked_tx),
            returned: Mutex::new(returned_tx),
        });
        let broker = PromptBroker::start_with_wait(
            &setup(Arc::clone(&answerer) as Arc<dyn PromptAnswerer>),
            Duration::from_secs(60),
        )
        .expect("a broker");
        let endpoint = broker.wiring().endpoint.clone();
        let nonce = broker.wiring().nonce.as_str().to_owned();
        let (client_tx, client_rx) = mpsc::channel();
        thread::spawn(move || {
            let refused = matches!(
                ssh_askpass::answer(&endpoint, &nonce, PASSWORD, None),
                Err(AskpassError::Refused(_))
            );
            let _ = client_tx.send(refused);
        });
        asked_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the prompt is shown");
        let started = Instant::now();
        drop(broker);
        returned_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the waiting prompt observes the cancel and returns");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(
            client_rx
                .recv_timeout(Duration::from_secs(10))
                .expect("the helper is answered"),
            "the helper is refused once the run has ended"
        );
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
