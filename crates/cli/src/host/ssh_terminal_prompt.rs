//! The terminal side of ssh's prompts (decision 0139). The user answers at this computer's terminal: a secret without
//! echo, a host-key or confirm question as an explicit yes whose default is no, and a notice shown without waiting.

use std::io::{self, IsTerminal, Write};
use std::sync::Arc;

use massorca_client::Hosts;
use massorca_core_remote::ssh::find_system_ssh;
use massorca_core_remote::ssh_prompt::{
    AnswerCancel, AnswerError, Prompt, PromptAnswerer, PromptKind, PromptSetup, escape_for_display,
};
use massorca_core_remote::ssh_version::{AskpassBrokering, probe};
use zeroize::Zeroizing;

use crate::secret_input::{Echo, prompt_line};

const HOST_KEY_QUESTION: &str =
    "Trust this host key? Type yes to trust it; anything else, including Enter, refuses [yes/N]: ";
const CONFIRM_QUESTION: &str =
    "Answer yes? Type yes to agree; anything else, including Enter, answers no [yes/N]: ";

/// Asks ssh's prompts on this process's terminal. It refuses when stdin is not a terminal, since nothing can be asked.
#[derive(Debug)]
pub struct TerminalPrompts {
    /// The ssh destination the run targets, named before each prompt.
    pub host: String,
}

impl PromptAnswerer for TerminalPrompts {
    fn answer(
        &self,
        prompt: &Prompt,
        cancel: &AnswerCancel,
    ) -> Result<Zeroizing<String>, AnswerError> {
        let Some((echo, question)) = how_to_ask(prompt.kind) else {
            return Err(AnswerError::Declined);
        };
        if !io::stdin().is_terminal() {
            return Err(AnswerError::NoTerminal);
        }
        writeln!(
            io::stderr(),
            "{}",
            labelled_prompt(&self.host, &prompt.text)
        )
        .map_err(failed)?;
        let cancelled = || cancel.is_cancelled();
        match prompt_line(question, echo, Some(&cancelled)) {
            Ok(typed) => Ok(Zeroizing::new(typed)),
            Err(error) if error.code == "prompt.timed_out" => Err(AnswerError::TimedOut),
            Err(error) if error.code == "secret.cancelled" => Err(AnswerError::Declined),
            Err(error) => Err(AnswerError::Failed(error.message)),
        }
    }

    /// The notice as ssh gave it, escaped, on one line; nothing is read, so the terminal is not held.
    fn notify(&self, prompt: &Prompt) {
        let _ = writeln!(
            io::stderr(),
            "{}",
            labelled_prompt(&self.host, &prompt.text)
        );
    }
}

/// ssh's prompt text under the host it is for, both escaped: `[host] text`.
fn labelled_prompt(host: &str, text: &str) -> String {
    format!(
        "[{}] {}",
        escape_for_display(host),
        escape_for_display(text)
    )
}

/// How a prompt of `kind` is asked: whether what is typed is shown, and the line that asks. A notice is never asked.
fn how_to_ask(kind: PromptKind) -> Option<(Echo, &'static str)> {
    match kind {
        PromptKind::Secret => Some((Echo::Hidden, "Answer: ")),
        PromptKind::HostKey => Some((Echo::Visible, HOST_KEY_QUESTION)),
        PromptKind::Confirm => Some((Echo::Visible, CONFIRM_QUESTION)),
        PromptKind::Notice => None,
    }
}

fn failed(error: io::Error) -> AnswerError {
    AnswerError::Failed(error.to_string())
}

/// Returns terminal askpass prompts when stdin is a terminal, `name` dials through an SSH route, and the system
/// OpenSSH supports `SSH_ASKPASS_REQUIRE=force`. Direct hosts, non-terminal runs, and older or unreadable ssh return
/// `None` so batch mode and ssh-agent auth continue working unchanged.
pub async fn route_prompts_for_terminal(hosts: &Hosts, name: &str) -> Option<PromptSetup> {
    if !io::stdin().is_terminal() {
        return None;
    }
    let route = hosts.route(name).ok().flatten()?;
    let target = route.ssh_target;
    tokio::task::spawn_blocking(move || terminal_prompts_if_supported(target))
        .await
        .ok()
        .flatten()
}

fn terminal_prompts_if_supported(target: String) -> Option<PromptSetup> {
    let program = find_system_ssh().ok()?;
    let report = probe(&program).ok()?;
    let helper = std::env::current_exe().ok()?;
    terminal_prompts_for_report(target, &report, helper)
}

fn terminal_prompts_for_report(
    target: String,
    report: &massorca_core_remote::ssh_version::VersionReport,
    helper: std::path::PathBuf,
) -> Option<PromptSetup> {
    if report.brokering != AskpassBrokering::Available {
        return None;
    }
    Some(PromptSetup {
        helper,
        answerer: Arc::new(TerminalPrompts { host: target }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_never_echoed_and_a_question_defaults_to_no() {
        assert_eq!(
            how_to_ask(PromptKind::Secret),
            Some((Echo::Hidden, "Answer: "))
        );
        for kind in [PromptKind::HostKey, PromptKind::Confirm] {
            let (echo, question) = how_to_ask(kind).expect("asked");
            assert_eq!(echo, Echo::Visible, "{kind:?}");
            assert!(question.contains("including Enter"), "{question}");
            assert!(question.ends_with("[yes/N]: "), "{question}");
        }
    }

    #[test]
    fn a_notice_is_never_asked() {
        assert_eq!(how_to_ask(PromptKind::Notice), None);
        let notice = Prompt::new("Confirm user presence for key ED25519-SK", Some("none"));
        let cancel = AnswerCancel::new(std::time::Duration::from_secs(60));
        let prompts = TerminalPrompts {
            host: "deploy@vps.example".to_owned(),
        };
        assert_eq!(prompts.answer(&notice, &cancel), Err(AnswerError::Declined));
    }

    #[test]
    fn a_prompt_is_labelled_with_its_host_and_both_parts_are_escaped() {
        assert_eq!(
            labelled_prompt("deploy@vps.example", "deploy@vps.example's password: "),
            "[deploy@vps.example] deploy@vps.example's password: "
        );
        assert_eq!(
            labelled_prompt("vps\u{1b}[2J", "first\nsecond"),
            "[vps\\u{1b}[2J] first\\u{a}second"
        );
    }

    #[test]
    fn terminal_route_prompts_require_openssh_8_4_or_later() {
        use massorca_core_remote::ssh_version::{SshVersion, VersionReport};
        let helper = std::path::PathBuf::from("massorca");
        let available = VersionReport {
            banner: "OpenSSH_9.6p1".to_owned(),
            version: Some(SshVersion { major: 9, minor: 6 }),
            brokering: AskpassBrokering::Available,
        };
        assert!(
            terminal_prompts_for_report(
                "deploy@vps.example".to_owned(),
                &available,
                helper.clone()
            )
            .is_some()
        );
        for brokering in [AskpassBrokering::TooOld, AskpassBrokering::Unknown] {
            let unsupported = VersionReport {
                banner: "OpenSSH_8.3p1".to_owned(),
                version: None,
                brokering,
            };
            assert!(
                terminal_prompts_for_report(
                    "deploy@vps.example".to_owned(),
                    &unsupported,
                    helper.clone()
                )
                .is_none(),
                "{brokering:?}"
            );
        }
    }
}
