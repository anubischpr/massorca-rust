//! Interactive SSH askpass prompts for desktop route dials (REM-03, decision 0139).
//!
//! Each SSH route dial that can prompt starts a [`PromptBroker`](massorca_core_remote::ssh_prompt_broker::PromptBroker)
//! wired to a `massorca` helper executable and a [`PromptAnswerer`] backed by [`SshPromptCoordinator`].
//! The coordinator serializes prompts across concurrent dials, forwards each prompt to the UI via
//! [`StoreUpdate`], and waits for the user's answer (held in [`Zeroizing`]) or cancellation.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use massorca_core_remote::ssh::find_system_ssh;
use massorca_core_remote::ssh_prompt::{
    AnswerCancel, AnswerError, Prompt, PromptAnswerer, PromptKind, PromptSetup, is_explicit_yes,
};
use massorca_core_remote::ssh_version::{AskpassBrokering, VersionReport, probe};
use tokio::sync::mpsc;
use zeroize::Zeroizing;

use super::update::StoreUpdate;

/// Name of the sibling CLI binary that serves as `SSH_ASKPASS` (decision 0028, decision 0139).
const CLI_NAME: &str = if cfg!(windows) {
    "massorca.exe"
} else {
    "massorca"
};

/// How often a waiting prompt checks [`AnswerCancel`] while awaiting a UI response.
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// An interactive SSH askpass prompt waiting for the desktop user's response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshPromptRequest {
    pub id: u64,
    pub host: String,
    pub target: String,
    pub kind: PromptKind,
    pub text: String,
}

/// A non-blocking SSH askpass notice (such as a security-key touch reminder).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshPromptNotice {
    pub id: u64,
    pub host: String,
    pub target: String,
    pub text: String,
}

/// The desktop UI's response to an active [`SshPromptRequest`].
pub enum SshPromptResponse {
    Answer(Zeroizing<String>),
    Declined,
}

impl fmt::Debug for SshPromptResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Answer(_) => f.debug_tuple("Answer").field(&"<redacted>").finish(),
            Self::Declined => f.write_str("Declined"),
        }
    }
}

struct PendingPrompt {
    id: u64,
    reply: SyncSender<Result<Zeroizing<String>, AnswerError>>,
}

struct CoordinatorInner {
    updates: mpsc::UnboundedSender<StoreUpdate>,
    next_id: AtomicU64,
    /// Serializes prompts across concurrent route dials so the modal shows one prompt at a time.
    turn: Mutex<()>,
    pending: Mutex<Option<PendingPrompt>>,
    /// Cached probe result: `None` means unprobed yet; `Some(None)` means unavailable.
    helper: Mutex<Option<Option<PathBuf>>>,
}

/// Coordinates SSH askpass prompt requests between background route dials and the UI thread.
#[derive(Clone)]
pub struct SshPromptCoordinator {
    inner: Arc<CoordinatorInner>,
}

impl fmt::Debug for SshPromptCoordinator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SshPromptCoordinator")
            .finish_non_exhaustive()
    }
}

impl SshPromptCoordinator {
    /// Creates a coordinator that emits prompt requests and notices over `updates`.
    pub fn new(updates: mpsc::UnboundedSender<StoreUpdate>) -> Self {
        Self {
            inner: Arc::new(CoordinatorInner {
                updates,
                next_id: AtomicU64::new(1),
                turn: Mutex::new(()),
                pending: Mutex::new(None),
                helper: Mutex::new(None),
            }),
        }
    }

    /// Resolves a [`PromptSetup`] for `host` (`target`) if the sibling `massorca` helper exists and
    /// the system OpenSSH supports `SSH_ASKPASS_REQUIRE=force`.
    pub async fn prompt_setup_for_host(
        &self,
        host: String,
        target: String,
        suppressed_retry: Arc<AtomicBool>,
    ) -> Option<PromptSetup> {
        let helper = self.resolve_helper_async().await?;
        Some(self.setup_with_helper(host, target, helper, suppressed_retry))
    }

    /// Builds a [`PromptSetup`] using an explicit `helper` path without probing system OpenSSH.
    pub fn setup_with_helper(
        &self,
        host: String,
        target: String,
        helper: PathBuf,
        suppressed_retry: Arc<AtomicBool>,
    ) -> PromptSetup {
        PromptSetup {
            helper,
            answerer: Arc::new(HostPromptAnswerer {
                host,
                target,
                coordinator: self.clone(),
                suppressed_retry,
            }),
        }
    }

    /// Delivers the UI user's `response` to the currently pending prompt `id`.
    /// Returns `true` when `id` matched the active prompt and received the response.
    pub fn resolve(&self, id: u64, response: SshPromptResponse) -> bool {
        let mut pending = self
            .inner
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(current) = pending.as_ref() else {
            return false;
        };
        if current.id != id {
            return false;
        }
        let current = pending.take().expect("checked");
        let answer = match response {
            SshPromptResponse::Answer(secret) => Ok(secret),
            SshPromptResponse::Declined => Err(AnswerError::Declined),
        };
        current.reply.send(answer).is_ok()
    }

    fn clear_pending(&self, id: u64) {
        let mut pending = self
            .inner
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if pending.as_ref().is_some_and(|current| current.id == id) {
            *pending = None;
        }
    }

    async fn resolve_helper_async(&self) -> Option<PathBuf> {
        {
            let cached = self
                .inner
                .helper
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(helper) = cached.as_ref() {
                return helper.clone();
            }
        }
        let probed = tokio::task::spawn_blocking(probe_desktop_helper)
            .await
            .ok()
            .flatten();
        let mut cached = self
            .inner
            .helper
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *cached = Some(probed.clone());
        probed
    }
}

struct HostPromptAnswerer {
    host: String,
    target: String,
    coordinator: SshPromptCoordinator,
    suppressed_retry: Arc<AtomicBool>,
}

impl PromptAnswerer for HostPromptAnswerer {
    fn answer(
        &self,
        prompt: &Prompt,
        cancel: &AnswerCancel,
    ) -> Result<Zeroizing<String>, AnswerError> {
        let _turn = self
            .coordinator
            .inner
            .turn
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if cancel.is_cancelled() {
            self.suppressed_retry.store(true, Ordering::SeqCst);
            return Err(AnswerError::TimedOut);
        }
        if prompt.kind == PromptKind::Notice {
            return Err(AnswerError::Declined);
        }
        let id = self
            .coordinator
            .inner
            .next_id
            .fetch_add(1, Ordering::Relaxed);
        let (reply, rx) = sync_channel(1);
        {
            let mut pending = self
                .coordinator
                .inner
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *pending = Some(PendingPrompt { id, reply });
        }
        let request = SshPromptRequest {
            id,
            host: self.host.clone(),
            target: self.target.clone(),
            kind: prompt.kind,
            text: prompt.text.clone(),
        };
        if self
            .coordinator
            .inner
            .updates
            .send(StoreUpdate::SshPromptRequested(request))
            .is_err()
        {
            self.coordinator.clear_pending(id);
            return Err(AnswerError::Declined);
        }

        loop {
            match rx.recv_timeout(CANCEL_POLL_INTERVAL) {
                Ok(result) => {
                    self.coordinator.clear_pending(id);
                    let _ = self
                        .coordinator
                        .inner
                        .updates
                        .send(StoreUpdate::SshPromptCleared(id));
                    match &result {
                        Err(AnswerError::Declined | AnswerError::TimedOut) => {
                            self.suppressed_retry.store(true, Ordering::SeqCst);
                        }
                        Ok(typed)
                            if prompt.kind == PromptKind::HostKey && !is_explicit_yes(typed) =>
                        {
                            self.suppressed_retry.store(true, Ordering::SeqCst);
                        }
                        _ => {}
                    }
                    return result;
                }
                Err(RecvTimeoutError::Timeout) => {
                    if cancel.is_cancelled() {
                        self.coordinator.clear_pending(id);
                        let _ = self
                            .coordinator
                            .inner
                            .updates
                            .send(StoreUpdate::SshPromptCleared(id));
                        self.suppressed_retry.store(true, Ordering::SeqCst);
                        return Err(AnswerError::TimedOut);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.coordinator.clear_pending(id);
                    let _ = self
                        .coordinator
                        .inner
                        .updates
                        .send(StoreUpdate::SshPromptCleared(id));
                    self.suppressed_retry.store(true, Ordering::SeqCst);
                    return Err(AnswerError::Declined);
                }
            }
        }
    }

    fn notify(&self, prompt: &Prompt) {
        let id = self
            .coordinator
            .inner
            .next_id
            .fetch_add(1, Ordering::Relaxed);
        let _ = self
            .coordinator
            .inner
            .updates
            .send(StoreUpdate::SshPromptNotice(SshPromptNotice {
                id,
                host: self.host.clone(),
                target: self.target.clone(),
                text: prompt.text.clone(),
            }));
    }
}

/// Finds the `massorca` askpass helper sibling of `desktop_exe`, if present.
pub(super) fn find_helper_next_to(desktop_exe: &Path) -> Option<PathBuf> {
    let exe = desktop_exe.parent()?.join(CLI_NAME);
    exe.is_file().then_some(exe)
}

/// Returns `helper` only when OpenSSH supports `SSH_ASKPASS_REQUIRE=force`.
pub(super) fn askpass_helper_for_report(
    helper: Option<PathBuf>,
    report: &VersionReport,
) -> Option<PathBuf> {
    if report.brokering != AskpassBrokering::Available {
        return None;
    }
    helper
}

fn probe_desktop_helper() -> Option<PathBuf> {
    let desktop_exe = std::env::current_exe().ok()?;
    let helper = find_helper_next_to(&desktop_exe)?;
    let ssh = find_system_ssh().ok()?;
    let report = probe(&ssh).ok()?;
    askpass_helper_for_report(Some(helper), &report)
}

#[cfg(test)]
mod tests {
    use std::thread;

    use massorca_core_remote::ssh_askpass::{self, AskpassError, Reply};
    use massorca_core_remote::ssh_prompt_broker::PromptBroker;
    use massorca_core_remote::ssh_version::SshVersion;

    use super::*;

    #[test]
    fn helper_discovery_finds_massorca_next_to_desktop_executable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let desktop = dir.path().join("massorca-desktop");
        assert_eq!(find_helper_next_to(&desktop), None);
        std::fs::write(dir.path().join(CLI_NAME), b"").expect("helper");
        assert_eq!(
            find_helper_next_to(&desktop),
            Some(dir.path().join(CLI_NAME))
        );
    }

    #[test]
    fn askpass_helper_requires_openssh_8_4_or_newer() {
        let helper = PathBuf::from("massorca");
        let available = VersionReport {
            banner: "OpenSSH_9.6p1".to_owned(),
            version: Some(SshVersion { major: 9, minor: 6 }),
            brokering: AskpassBrokering::Available,
        };
        assert_eq!(
            askpass_helper_for_report(Some(helper.clone()), &available),
            Some(helper.clone())
        );
        for brokering in [AskpassBrokering::TooOld, AskpassBrokering::Unknown] {
            let unsupported = VersionReport {
                banner: "OpenSSH_8.3p1".to_owned(),
                version: None,
                brokering,
            };
            assert_eq!(
                askpass_helper_for_report(Some(helper.clone()), &unsupported),
                None
            );
        }
    }

    #[test]
    fn response_debug_redacts_secret_answer() {
        let response = SshPromptResponse::Answer(Zeroizing::new("super-secret-value".to_owned()));
        let rendered = format!("{response:?}");
        assert!(!rendered.contains("super-secret-value"), "{rendered}");
        assert!(rendered.contains("redacted"), "{rendered}");
    }

    #[test]
    fn coordinator_answers_secret_prompt_through_in_memory_broker() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let coordinator = SshPromptCoordinator::new(tx);
        let suppressed = Arc::new(AtomicBool::new(false));
        let setup = coordinator.setup_with_helper(
            "vps".to_owned(),
            "deploy@vps.example".to_owned(),
            PathBuf::from("massorca"),
            Arc::clone(&suppressed),
        );
        let broker = PromptBroker::start(&setup).expect("broker starts");
        let endpoint = broker.wiring().endpoint.clone();
        let nonce = broker.wiring().nonce.as_str().to_owned();

        let helper_thread = thread::spawn(move || {
            ssh_askpass::answer(&endpoint, &nonce, "deploy@vps.example's password: ", None)
        });

        let update = rx.blocking_recv().expect("prompt requested");
        let request = match update {
            StoreUpdate::SshPromptRequested(req) => req,
            other => panic!("expected SshPromptRequested, got {other:?}"),
        };
        assert_eq!(request.host, "vps");
        assert_eq!(request.kind, PromptKind::Secret);

        assert!(coordinator.resolve(
            request.id,
            SshPromptResponse::Answer(Zeroizing::new("passphrase-123".to_owned())),
        ));
        // A second resolve for the same id is ignored.
        assert!(!coordinator.resolve(request.id, SshPromptResponse::Declined));

        let reply = helper_thread
            .join()
            .expect("helper joins")
            .expect("helper succeeds");
        match reply {
            Reply::Answer(secret) => assert_eq!(secret.as_str(), "passphrase-123"),
            Reply::Shown => panic!("expected answer"),
        }
        assert!(!suppressed.load(Ordering::SeqCst));

        let cleared = rx.blocking_recv().expect("prompt cleared");
        assert_eq!(cleared, StoreUpdate::SshPromptCleared(request.id));
    }

    #[test]
    fn declining_or_rejecting_host_key_marks_suppressed_retry() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let coordinator = SshPromptCoordinator::new(tx);
        let suppressed = Arc::new(AtomicBool::new(false));
        let setup = coordinator.setup_with_helper(
            "vps".to_owned(),
            "deploy@vps.example".to_owned(),
            PathBuf::from("massorca"),
            Arc::clone(&suppressed),
        );
        let broker = PromptBroker::start(&setup).expect("broker starts");
        let endpoint = broker.wiring().endpoint.clone();
        let nonce = broker.wiring().nonce.as_str().to_owned();

        let helper_thread = thread::spawn(move || {
            ssh_askpass::answer(&endpoint, &nonce, "deploy@vps.example's password: ", None)
        });

        let request = match rx.blocking_recv().expect("prompt requested") {
            StoreUpdate::SshPromptRequested(req) => req,
            other => panic!("expected SshPromptRequested, got {other:?}"),
        };
        assert!(coordinator.resolve(request.id, SshPromptResponse::Declined));
        let err = helper_thread
            .join()
            .expect("helper joins")
            .expect_err("declined prompt refuses");
        assert!(matches!(err, AskpassError::Refused(_)), "{err:?}");
        assert!(suppressed.load(Ordering::SeqCst));
    }

    #[test]
    fn notice_emits_store_update_without_blocking_helper() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let coordinator = SshPromptCoordinator::new(tx);
        let suppressed = Arc::new(AtomicBool::new(false));
        let setup = coordinator.setup_with_helper(
            "vps".to_owned(),
            "deploy@vps.example".to_owned(),
            PathBuf::from("massorca"),
            suppressed,
        );
        let broker = PromptBroker::start(&setup).expect("broker starts");
        let wiring = broker.wiring();
        let reply = ssh_askpass::answer(
            &wiring.endpoint,
            &wiring.nonce,
            "Confirm user presence for key ED25519-SK",
            Some("none"),
        )
        .expect("notice shown");
        assert!(matches!(reply, Reply::Shown));

        let notice = rx.blocking_recv().expect("notice emitted");
        assert!(
            matches!(
                notice,
                StoreUpdate::SshPromptNotice(SshPromptNotice {
                    ref host,
                    ref target,
                    ref text,
                    ..
                }) if host == "vps"
                    && target == "deploy@vps.example"
                    && text == "Confirm user presence for key ED25519-SK"
            ),
            "{notice:?}"
        );
    }

    #[test]
    fn dropping_broker_cancels_active_prompt_and_clears_ui() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let coordinator = SshPromptCoordinator::new(tx);
        let suppressed = Arc::new(AtomicBool::new(false));
        let setup = coordinator.setup_with_helper(
            "vps".to_owned(),
            "deploy@vps.example".to_owned(),
            PathBuf::from("massorca"),
            Arc::clone(&suppressed),
        );
        let broker = PromptBroker::start(&setup).expect("broker starts");
        let endpoint = broker.wiring().endpoint.clone();
        let nonce = broker.wiring().nonce.as_str().to_owned();

        let helper_thread = thread::spawn(move || {
            ssh_askpass::answer(&endpoint, &nonce, "deploy@vps.example's password: ", None)
        });

        let request = match rx.blocking_recv().expect("prompt requested") {
            StoreUpdate::SshPromptRequested(req) => req,
            other => panic!("expected SshPromptRequested, got {other:?}"),
        };
        drop(broker);

        let cleared = rx.blocking_recv().expect("prompt cleared on drop");
        assert_eq!(cleared, StoreUpdate::SshPromptCleared(request.id));
        let err = helper_thread
            .join()
            .expect("helper joins")
            .expect_err("cancelled prompt refuses");
        assert!(matches!(err, AskpassError::Refused(_)), "{err:?}");
        assert!(suppressed.load(Ordering::SeqCst));
    }
}
