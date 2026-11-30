//! Names why OpenSSH refused a batch login, from the lines it printed (decision 0137).
//!
//! A batch ssh never asks, so a host that needs a security key touch, a PIN, a password, a Kerberos ticket or a new
//! host key fails at once. The matching reads only OpenSSH's own stderr wording; nothing here runs ssh.

use serde::Serialize;

use crate::ssh::SshError;

/// OpenSSH exits with 255 when its own connection or authentication fails.
const SSH_OWN_FAILURE: i32 = 255;

/// Why a batch ssh could not log in; serialised as `host_key_unknown`, `security_key`, `kerberos` or `login_refused`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SshAuthFailure {
    /// `Host key verification failed.`: the host's key is not in known_hosts, and batch mode cannot ask.
    HostKeyUnknown,
    /// A FIDO2 key (`sk-ecdsa`, `sk-ed25519`) was tried and needs a touch or PIN, or was not plugged in.
    SecurityKey,
    /// The host offered only GSSAPI, or GSSAPI itself failed: no Kerberos ticket, or one the host refused.
    Kerberos,
    /// `Permission denied`: no key the agent holds was accepted, and a password or passphrase cannot be asked.
    LoginRefused,
}

impl SshAuthFailure {
    /// What to do about it, without the target: callers add the command that runs ssh interactively.
    pub fn hint(self) -> &'static str {
        match self {
            Self::HostKeyUnknown => {
                "ssh does not know this host's key, and a batch ssh cannot ask to accept it; check the key and add it \
                 to known_hosts, or run `massorca host add-ssh <target> --interactive` in a terminal to accept it there"
            }
            Self::SecurityKey => {
                "this host needs a security key touch or PIN, which a batch ssh cannot ask for; run \
                 `massorca host add-ssh <target> --interactive` in a terminal, or load the key into ssh-agent"
            }
            Self::Kerberos => {
                "the Kerberos (GSSAPI) login failed; run kinit to get a ticket and check GSSAPIAuthentication in \
                 your ssh config, or run `massorca host add-ssh <target> --interactive` in a terminal to log in another way"
            }
            Self::LoginRefused => {
                "the host refused the login, and a batch ssh cannot ask for a password or passphrase; add the key to \
                 ssh-agent, or run `massorca host add-ssh <target> --interactive` in a terminal"
            }
        }
    }
}

/// What OpenSSH prints about a FIDO2 key: its `-SK` key types and names, the touch notice, a missing device, a PIN.
const SECURITY_KEY_WORDS: [&str; 8] = [
    "-sk ",
    "-sk\"",
    "sk-ecdsa",
    "sk-ssh-ed25519",
    "user presence",
    "device not found",
    "requires a pin",
    "enter pin for",
];
/// What OpenSSH prints when GSSAPI itself fails.
const KERBEROS_WORDS: [&str; 2] = ["gss failure", "kerberos"];
/// What OpenSSH prints for any other refused login.
const REFUSED_WORDS: [&str; 3] = [
    "permission denied",
    "sign_and_send_pubkey",
    "too many authentication failures",
];

/// The failure OpenSSH's stderr describes, if it is one of the login failures above. Checked in the order of the
/// enum, so a security key wins over the `Permission denied` line that follows it.
pub fn classify(stderr: &str) -> Option<SshAuthFailure> {
    let text = stderr.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    if text.contains("host key verification failed") {
        Some(SshAuthFailure::HostKeyUnknown)
    } else if has(&SECURITY_KEY_WORDS) {
        Some(SshAuthFailure::SecurityKey)
    } else if has(&KERBEROS_WORDS) || only_gssapi_offered(&text) {
        Some(SshAuthFailure::Kerberos)
    } else if has(&REFUSED_WORDS) {
        Some(SshAuthFailure::LoginRefused)
    } else {
        None
    }
}

/// Whether a `permission denied (a,b)` line lists only `gssapi-*` methods.
fn only_gssapi_offered(text: &str) -> bool {
    let Some((_, rest)) = text.split_once("permission denied (") else {
        return false;
    };
    let methods = rest.split_once(')').map_or(rest, |(methods, _)| methods);
    !methods.is_empty()
        && methods
            .split(',')
            .all(|method| method.trim().starts_with("gssapi"))
}

impl SshError {
    /// The login failure behind an ssh exit 255, if its stderr names one.
    pub fn auth_failure(&self) -> Option<SshAuthFailure> {
        match self {
            SshError::Failed { status, stderr } if *status == SSH_OWN_FAILURE => classify(stderr),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_host_key_is_named() {
        assert_eq!(
            classify("Host key verification failed."),
            Some(SshAuthFailure::HostKeyUnknown)
        );
    }

    #[test]
    fn a_security_key_that_needs_a_touch_or_is_absent_is_named() {
        for stderr in [
            "sign_and_send_pubkey: signing failed for ED25519-SK \"/home/deploy/.ssh/id_ed25519_sk\" from agent: agent refused operation\ndeploy@vps.example.ts.net: Permission denied (publickey).",
            "sign_and_send_pubkey: signing failed for ECDSA-SK \"/home/deploy/.ssh/id_ecdsa_sk\": device not found\ndeploy@vps.example.ts.net: Permission denied (publickey).",
            "Confirm user presence for key ED25519-SK SHA256:placeholder\ndeploy@vps.example.ts.net: Permission denied (publickey).",
            "Load key \"/home/deploy/.ssh/id_ed25519_sk\": key type sk-ssh-ed25519@openssh.com requires a PIN",
        ] {
            assert_eq!(
                classify(stderr),
                Some(SshAuthFailure::SecurityKey),
                "{stderr}"
            );
        }
    }

    #[test]
    fn a_gssapi_only_refusal_or_a_gss_failure_is_kerberos() {
        for stderr in [
            "deploy@vps.example.ts.net: Permission denied (gssapi-with-mic).",
            "deploy@vps.example.ts.net: Permission denied (gssapi-keyex,gssapi-with-mic).",
            "Unspecified GSS failure.  Minor code may provide more information\nNo Kerberos credentials available (default cache: FILE:/tmp/krb5cc_1000)\ndeploy@vps.example.ts.net: Permission denied (publickey,gssapi-with-mic).",
        ] {
            assert_eq!(classify(stderr), Some(SshAuthFailure::Kerberos), "{stderr}");
        }
    }

    #[test]
    fn any_other_permission_denied_is_a_refused_login() {
        for stderr in [
            "deploy@vps.example.ts.net: Permission denied (publickey).",
            "deploy@vps.example.ts.net: Permission denied (publickey,gssapi-with-mic,password).",
            "deploy@100.64.0.10: Permission denied (keyboard-interactive).",
            "Received disconnect from 100.64.0.10 port 22:2: Too many authentication failures",
        ] {
            assert_eq!(
                classify(stderr),
                Some(SshAuthFailure::LoginRefused),
                "{stderr}"
            );
        }
    }

    #[test]
    fn network_failures_are_not_login_failures() {
        for stderr in [
            "ssh: connect to host vps.example.ts.net port 22: Connection refused",
            "ssh: Could not resolve hostname vps.example.ts.net: Name or service not known",
            "ssh: connect to host 100.64.0.10 port 22: Connection timed out",
            "boom",
            "",
        ] {
            assert_eq!(classify(stderr), None, "{stderr}");
        }
    }

    #[test]
    fn only_an_ssh_exit_255_is_classified() {
        let denied = "deploy@vps.example.ts.net: Permission denied (publickey).";
        let failed = |status| SshError::Failed {
            status,
            stderr: denied.to_owned(),
        };
        assert_eq!(
            failed(255).auth_failure(),
            Some(SshAuthFailure::LoginRefused)
        );
        assert_eq!(failed(1).auth_failure(), None);
        assert_eq!(SshError::NotFound.auth_failure(), None);
    }

    #[test]
    fn every_hint_names_what_to_run() {
        for (failure, needle) in [
            (SshAuthFailure::HostKeyUnknown, "known_hosts"),
            (SshAuthFailure::SecurityKey, "security key"),
            (SshAuthFailure::Kerberos, "kinit"),
            (SshAuthFailure::LoginRefused, "ssh-agent"),
        ] {
            let hint = failure.hint();
            assert!(hint.contains(needle), "{failure:?}: {hint}");
            assert!(hint.contains("--interactive"), "{failure:?}: {hint}");
        }
    }

    #[test]
    fn failures_serialise_as_stable_names() {
        let names: Vec<String> = [
            SshAuthFailure::HostKeyUnknown,
            SshAuthFailure::SecurityKey,
            SshAuthFailure::Kerberos,
            SshAuthFailure::LoginRefused,
        ]
        .iter()
        .map(|failure| serde_json::to_string(failure).expect("serialises"))
        .collect();
        assert_eq!(
            names,
            [
                "\"host_key_unknown\"",
                "\"security_key\"",
                "\"kerberos\"",
                "\"login_refused\""
            ]
        );
    }
}
