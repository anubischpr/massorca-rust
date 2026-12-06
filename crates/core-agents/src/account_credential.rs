//! An account's access token, lent to a closure for one vendor request (decision 0176).
//!
//! [`Agents::with_account_credential`] checks the target URL against the kind's official vendor origin, reads the
//! credential file of one account, and lends only its access token (and, for `codex`, its account id) to a closure as
//! a [`Credential`], beside the [`CheckedUrl`]; it returns only what the closure returns. No setting gates it (owner
//! ruling of 2026-11-28): with a URL the check refuses, it refuses before touching the store or the disk. The file is reached through the same checks as showing credentials
//! and launching ([`crate::credentials`]), with its directories pinned on Windows while it is read.
//!
//! The refresh token and the rest of the file never leave this crate. The token is never logged, never put in an
//! argument list or a child's environment, and never put in a protocol type: [`Secret`] has no `Display`, `Serialize`
//! or `Clone`, its `Debug` is `[redacted]`, and its bytes are zeroed when it is dropped, as is the whole file read.

use std::fmt;

use zeroize::Zeroizing;

use crate::access_token;
use crate::credentials;
use crate::sessions::{AgentError, Agents};
use crate::vendor_endpoint::{self, CheckedUrl, EndpointRefused};

/// An account's access token, lent to a closure. Zeroed when dropped; `Debug` prints `[redacted]`; no `Display`,
/// `Serialize` or `Clone`, so it cannot be formatted, sent or kept by accident.
///
/// ```compile_fail
/// use massorca_core_agents::account_credential::Secret;
/// fn copy(secret: &Secret) -> Secret {
///     Secret::clone(secret)
/// }
/// ```
///
/// ```compile_fail
/// fn show(secret: &massorca_core_agents::account_credential::Secret) -> String {
///     format!("{secret}")
/// }
/// ```
///
/// ```compile_fail
/// fn send(secret: &massorca_core_agents::account_credential::Secret) -> String {
///     serde_json::to_string(secret).unwrap()
/// }
/// ```
pub struct Secret(Zeroizing<String>);

impl Secret {
    /// A secret holding `value`, for the lenders in this crate.
    pub(crate) fn new(value: Zeroizing<String>) -> Self {
        Self(value)
    }

    /// The access token. Use it only in the request to the [`CheckedUrl`] it was lent with.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// What is lent to the closure: the access token and, for `codex`, the account id from the same file (decision 0176,
/// amendment A1). `Debug` shows neither value; there is no `Display`, `Serialize` or `Clone`.
///
/// ```compile_fail
/// fn copy(credential: &massorca_core_agents::account_credential::Credential) {
///     let _: massorca_core_agents::account_credential::Credential = credential.clone();
/// }
/// ```
pub struct Credential {
    token: Secret,
    account_id: Option<Secret>,
    expires_at_ms: Option<i64>,
    plan: Option<String>,
    fingerprint: Fingerprint,
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credential")
            .field("token", &self.token)
            .field("account_id", &self.account_id)
            .field("expires_at_ms", &self.expires_at_ms)
            .finish_non_exhaustive()
    }
}

/// Which access token a credential holds, without holding it: a keyed hash of the token, its keys random for each run of
/// the service, so it says nothing outside this process and cannot be checked against a guess (decision 0056, amendment
/// of 2026-11-30). Equal for the same token, so a caller can tell that a token was rotated, or that it is one the vendor
/// already refused. `Debug` prints no value.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint(u64);

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Fingerprint")
    }
}

impl Fingerprint {
    /// The fingerprint of `bytes`, under this run's keys.
    pub fn of(bytes: &[u8]) -> Self {
        use std::hash::BuildHasher;
        static KEYS: std::sync::OnceLock<std::hash::RandomState> = std::sync::OnceLock::new();
        Self(
            KEYS.get_or_init(std::hash::RandomState::new)
                .hash_one(bytes),
        )
    }
}

impl Credential {
    /// When the access token expires, in epoch milliseconds, when the kind records it (decision 0056, amendment of
    /// 2026-11-30): `claudeAiOauth.expiresAt` in Claude Code's file, the `exp` claim of Codex's token. `None` when it is
    /// not known; the token is then sent and the vendor's answer decides.
    pub fn expires_at_ms(&self) -> Option<i64> {
        self.expires_at_ms
    }

    /// Whether the access token has expired at `now_ms`. A token with no known expiry has not.
    pub fn expired(&self, now_ms: i64) -> bool {
        self.expires_at_ms.is_some_and(|expiry| expiry <= now_ms)
    }

    /// Which token this is, without the token (see [`Fingerprint`]).
    pub fn fingerprint(&self) -> Fingerprint {
        self.fingerprint
    }

    /// The access token. Use it only in the request to the [`CheckedUrl`] it was lent with.
    pub fn token(&self) -> &Secret {
        &self.token
    }

    /// The plan the vendor reports for the account, as the vendor writes it (`claudeAiOauth.subscriptionType` in Claude
    /// Code's file). Not a secret, but it is lent for the usage reading only and never logged. `None` when the kind keeps
    /// none, or the file names none, empty, or over 64 characters.
    pub fn plan(&self) -> Option<&str> {
        self.plan.as_deref()
    }

    /// The account id (`tokens.account_id` in Codex's `auth.json`), for the `ChatGPT-Account-Id` header of that same
    /// request only. `None` for every kind but `codex`, and for a `codex` file without it (the header is optional).
    pub fn account_id(&self) -> Option<&Secret> {
        self.account_id.as_ref()
    }
}

/// Why an account's access token was not lent. No variant ever holds anything read from a file.
#[derive(Debug, thiserror::Error)]
pub enum CredentialAccessError {
    /// The URL is not on the kind's official vendor origin, or the kind has none; nothing was read.
    #[error(transparent)]
    Endpoint(#[from] EndpointRefused),
    /// This crate knows no access token in the kind's credential file; nothing was read.
    #[error("agent kind {kind} has no known access token in its credential file")]
    TokenUnsupported { kind: String },
    /// The credential file has no access token as a plain non-empty string where the kind keeps it.
    #[error(
        "the credential file of account {account} of agent kind {kind} holds no usable access token"
    )]
    TokenMissing { kind: String, account: String },
    /// The credential file has an account id that is not a plain non-empty string (an escaped one included).
    #[error(
        "the credential file of account {account} of agent kind {kind} holds an unusable account id"
    )]
    AccountIdInvalid { kind: String, account: String },
    /// The kind, the account or its files were refused, with the code showing credentials would give
    /// (`agent.kind_not_found`, `agent.account_not_found`, `agent.credentials_unsupported`,
    /// `agent.credentials_invalid`...).
    #[error("{}", .0.message)]
    Refused(AgentError),
}

impl From<AgentError> for CredentialAccessError {
    fn from(error: AgentError) -> Self {
        Self::Refused(error)
    }
}

impl Agents {
    /// Lends the access token of `account` of `kind` (and, for `codex`, its account id) to `use_credential` as a
    /// [`Credential`], with `url` once it is checked, and returns what `use_credential` returns (decision 0176).
    ///
    /// Refused, in this order: for a `url` that [`vendor_endpoint::check_url`] refuses
    /// (not https, not the kind's official origin, or a kind with none); for an unknown or invalid kind; for a kind
    /// whose token this crate does not know; for an account that is not one of `kind`'s; for a link anywhere from
    /// `<profile>/agents` to the credential file, or a file that is missing, not a regular file, over 1 MiB, changed
    /// while read or not UTF-8; for a file with no access token; for a `codex` file whose account id is present but not
    /// a plain non-empty string. The first touches neither the store nor the disk. The homes lock is held only while
    /// the file is read, never while `use_credential` runs.
    ///
    /// The request to `url` must not follow redirects (see [`CheckedUrl`]). Blocking: it reads the store and the disk.
    pub fn with_account_credential<T>(
        &self,
        kind: &str,
        account: &str,
        url: &str,
        use_credential: impl FnOnce(&CheckedUrl, &Credential) -> T,
    ) -> Result<T, CredentialAccessError> {
        let checked = vendor_endpoint::check_url(kind, url)?;
        credentials::declared_kind(self.profile_dir(), self.kind_packages(), kind)?;
        let path = access_token::token_path(kind).ok_or_else(|| {
            CredentialAccessError::TokenUnsupported {
                kind: kind.to_owned(),
            }
        })?;
        self.account_of(kind, account)?;
        let bytes = {
            let _gate = credentials::lock_homes();
            credentials::read_account_credential(
                self.profile_dir(),
                self.kind_packages(),
                kind,
                account,
            )?
        };
        // Borrowed from the zeroed buffer: neither the text nor a value is copied until each value alone is.
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| CredentialAccessError::Refused(credentials::not_text(kind, account)))?;
        let token = access_token::find_token(text, &path).ok_or_else(|| {
            CredentialAccessError::TokenMissing {
                kind: kind.to_owned(),
                account: account.to_owned(),
            }
        })?;
        let account_id = match access_token::account_id_path(kind) {
            None => None,
            Some(path) => access_token::find_optional(text, &path).map_err(|_| {
                CredentialAccessError::AccountIdInvalid {
                    kind: kind.to_owned(),
                    account: account.to_owned(),
                }
            })?,
        };
        let credential = Credential {
            token: Secret(Zeroizing::new(token.to_owned())),
            account_id: account_id.map(|id| Secret(Zeroizing::new(id.to_owned()))),
            expires_at_ms: access_token::expiry_ms(kind, text, token),
            plan: access_token::plan_of(kind, text).map(str::to_owned),
            fingerprint: Fingerprint::of(token.as_bytes()),
        };
        drop(bytes);
        Ok(use_credential(&checked, &credential))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use massorca_core_store::{AgentAccountRow, now_ms};
    use massorca_protocol::codes;

    use super::*;
    use crate::paths;
    use crate::sessions::tests::service;

    const ACCOUNT: &str = "0195c0de-0000-7000-8000-0000000000a1";
    const CODEX_ACCOUNT: &str = "0195c0de-0000-7000-8000-0000000000a2";
    const URL: &str = "https://api.anthropic.com/api/oauth/usage";
    const CODEX_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
    /// The shape of Claude Code's `.credentials.json`, with fake values.
    const FAKE_CLAUDE_FILE: &str = r#"{"claudeAiOauth":{"accessToken":"fake-access-token","refreshToken":"fake-refresh-token","expiresAt":1,"scopes":["user:inference"]}}"#;
    /// The shape of Codex's `auth.json`, with fake values.
    const FAKE_CODEX_FILE: &str = r#"{"OPENAI_API_KEY":null,"tokens":{"id_token":"fake-id-token","access_token":"fake-codex-access","refresh_token":"fake-codex-refresh","account_id":"fake-account"},"last_refresh":"2026-01-01T00:00:00Z"}"#;

    /// A service with one account of `claude` and one of `codex` whose fake credential files are in a temporary
    /// profile.
    fn fixture() -> (Agents, tempfile::TempDir) {
        let (agents, _workspace, profile) = service();
        for (kind, account, file, text) in [
            ("claude", ACCOUNT, ".credentials.json", FAKE_CLAUDE_FILE),
            ("codex", CODEX_ACCOUNT, "auth.json", FAKE_CODEX_FILE),
        ] {
            add_account(&agents, kind, account);
            let home = paths::account_home(profile.path(), kind, account);
            fs::create_dir_all(&home).unwrap();
            fs::write(home.join(file), text).unwrap();
        }
        (agents, profile)
    }

    fn claude_file(profile: &tempfile::TempDir) -> std::path::PathBuf {
        paths::account_home(profile.path(), "claude", ACCOUNT).join(".credentials.json")
    }

    fn codex_file(profile: &tempfile::TempDir) -> std::path::PathBuf {
        paths::account_home(profile.path(), "codex", CODEX_ACCOUNT).join("auth.json")
    }

    #[test]
    fn the_subscription_type_is_lent_beside_the_token_in_the_same_read() {
        let (agents, profile) = fixture();
        let file = claude_file(&profile);
        fs::write(
            &file,
            r#"{"claudeAiOauth":{"accessToken":"fake-access-token","refreshToken":"fake-refresh-token","expiresAt":1,"subscriptionType":"max"}}"#,
        )
        .unwrap();
        let (token, plan) = agents
            .with_account_credential("claude", ACCOUNT, URL, |_, credential| {
                (
                    credential.token().expose().to_owned(),
                    credential.plan().map(str::to_owned),
                )
            })
            .unwrap();
        assert_eq!(token, "fake-access-token");
        assert_eq!(plan.as_deref(), Some("max"));
        fs::write(&file, FAKE_CLAUDE_FILE).unwrap();
        let plan = agents
            .with_account_credential("claude", ACCOUNT, URL, |_, credential| {
                credential.plan().map(str::to_owned)
            })
            .unwrap();
        assert_eq!(plan, None, "a file with no subscription type lends no plan");
    }

    /// The token and account id lent for the codex account, as plain strings for the assertions.
    fn codex_lent(agents: &Agents) -> Result<(String, Option<String>), CredentialAccessError> {
        agents.with_account_credential("codex", CODEX_ACCOUNT, CODEX_URL, |_, credential| {
            (
                credential.token().expose().to_owned(),
                credential.account_id().map(|id| id.expose().to_owned()),
            )
        })
    }

    fn add_account(agents: &Agents, kind: &str, account: &str) {
        agents
            .store()
            .insert_agent_account(&AgentAccountRow {
                id: account.to_owned(),
                kind: kind.to_owned(),
                label: "account".to_owned(),
                created_at: now_ms(),
                identity: None,
                state: "signed_in".to_owned(),
                origin: "import".to_owned(),
            })
            .unwrap();
    }

    fn refused_code<T: fmt::Debug>(result: Result<T, CredentialAccessError>) -> String {
        match result {
            Err(CredentialAccessError::Refused(error)) => error.code.to_string(),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn only_the_access_token_is_lent_with_the_checked_url_and_the_closure_value_is_returned() {
        let (agents, _profile) = fixture();
        let length = agents
            .with_account_credential("claude", ACCOUNT, URL, |checked, credential| {
                assert_eq!(checked.as_str(), URL);
                assert_eq!(checked.kind(), "claude");
                assert_eq!(credential.token().expose(), "fake-access-token");
                credential.token().expose().len()
            })
            .unwrap();
        assert_eq!(length, "fake-access-token".len());
        let codex = agents
            .with_account_credential("codex", CODEX_ACCOUNT, CODEX_URL, |_, credential| {
                credential.token().expose().to_owned()
            })
            .unwrap();
        assert_eq!(codex, "fake-codex-access");
    }

    #[test]
    fn a_url_off_the_official_origin_is_refused_before_the_home_is_read() {
        let (agents, profile) = fixture();
        // Were the home read, a missing agents directory would be refused differently.
        fs::remove_dir_all(paths::agents_dir(profile.path())).unwrap();
        for url in [
            "http://api.anthropic.com/api/oauth/usage",
            "https://example.com/api/oauth/usage",
            "https://chatgpt.com/backend-api/wham/usage",
            "https://api.anthropic.com.example.com/",
            "https://api.anthropic.com@example.com/",
            "https://api.anthropic.com\\@example.com/",
            "https://api.anthr\u{043e}pic.com/",
            "https://api.anthropic.com:8443/",
            "not a url",
        ] {
            let mut called = false;
            let result =
                agents.with_account_credential("claude", ACCOUNT, url, |_, _| called = true);
            assert!(
                matches!(result, Err(CredentialAccessError::Endpoint(_))),
                "{url}: {result:?}"
            );
            assert!(!called, "{url}");
        }
        assert!(!paths::agents_dir(profile.path()).exists());
    }

    #[test]
    fn a_file_without_the_access_token_is_refused_naming_no_value() {
        let (agents, profile) = fixture();
        for text in [
            r#"{"claudeAiOauth":{"refreshToken":"fake-refresh-token"}}"#,
            r#"{"claudeAiOauth":{"accessToken":12345,"refreshToken":"fake-refresh-token"}}"#,
            r#"{"claudeAiOauth":{"accessToken":"","refreshToken":"fake-refresh-token"}}"#,
            r#"{"fake-refresh-token":true}"#,
        ] {
            fs::write(claude_file(&profile), text).unwrap();
            let result = agents.with_account_credential("claude", ACCOUNT, URL, |_, _| ());
            let Err(error @ CredentialAccessError::TokenMissing { .. }) = result else {
                panic!("{text}: expected a missing token, got {result:?}");
            };
            let message = error.to_string();
            assert!(!message.contains("fake"), "{message}");
            assert!(!message.contains("12345"), "{message}");
            assert!(!format!("{error:?}").contains("fake"));
        }
    }

    #[test]
    fn debug_is_redacted() {
        let (agents, _profile) = fixture();
        let printed = agents
            .with_account_credential("claude", ACCOUNT, URL, |_, credential| {
                format!("{:?}", credential.token())
            })
            .unwrap();
        assert_eq!(printed, "[redacted]");
        let direct = Secret(Zeroizing::new("fake-access-token".to_owned()));
        assert_eq!(format!("{direct:?}"), "[redacted]");
        assert_eq!(format!("{direct:#?}"), "[redacted]");
    }

    #[test]
    fn the_expiry_and_fingerprint_are_lent_and_the_fingerprint_follows_the_token() {
        let (agents, profile) = fixture();
        let lend = |agents: &Agents| {
            agents
                .with_account_credential("claude", ACCOUNT, URL, |_, credential| {
                    let printed = format!("{credential:?}");
                    assert!(!printed.contains("fake"), "{printed}");
                    (
                        credential.expires_at_ms(),
                        credential.expired(2),
                        credential.expired(0),
                        credential.fingerprint(),
                    )
                })
                .unwrap()
        };
        let (expiry, expired_later, expired_before, first) = lend(&agents);
        assert_eq!(expiry, Some(1), "the fake file expires at 1 ms");
        assert!(expired_later);
        assert!(!expired_before);
        assert_eq!(
            lend(&agents).3,
            first,
            "the same token, the same fingerprint"
        );
        fs::write(
            claude_file(&profile),
            r#"{"claudeAiOauth":{"accessToken":"fake-rotated-token","refreshToken":"fake-refresh-token"}}"#,
        )
        .unwrap();
        let (expiry, expired, _, rotated) = lend(&agents);
        assert_eq!(expiry, None, "no expiry is unknown");
        assert!(!expired, "an unknown expiry is sent");
        assert_ne!(rotated, first, "a rotated token has another fingerprint");
        assert_eq!(format!("{rotated:?}"), "Fingerprint");
    }

    #[test]
    fn codex_lends_the_token_and_the_account_id() {
        let (agents, _profile) = fixture();
        let (token, account_id) = codex_lent(&agents).unwrap();
        assert_eq!(token, "fake-codex-access");
        assert_eq!(account_id.as_deref(), Some("fake-account"));
    }

    #[test]
    fn codex_without_an_account_id_lends_the_token_and_none() {
        let (agents, profile) = fixture();
        for text in [
            r#"{"tokens":{"id_token":"fake-id-token","access_token":"fake-codex-access","refresh_token":"fake-codex-refresh"}}"#,
            r#"{"tokens":{"access_token":"fake-codex-access","account_id":null}}"#,
        ] {
            fs::write(codex_file(&profile), text).unwrap();
            let (token, account_id) = codex_lent(&agents).unwrap();
            assert_eq!(token, "fake-codex-access", "{text}");
            assert_eq!(account_id, None, "{text}");
        }
    }

    #[test]
    fn an_unusable_codex_account_id_is_refused_naming_no_value() {
        let (agents, profile) = fixture();
        for text in [
            r#"{"tokens":{"access_token":"fake-codex-access","account_id":"fake\/account"}}"#,
            r#"{"tokens":{"access_token":"fake-codex-access","account_id":"fake\"account"}}"#,
            r#"{"tokens":{"access_token":"fake-codex-access","account_id":""}}"#,
            r#"{"tokens":{"access_token":"fake-codex-access","account_id":98765}}"#,
            r#"{"tokens":{"access_token":"fake-codex-access","account_id":"fake-a","account_id":"fake-b"}}"#,
        ] {
            fs::write(codex_file(&profile), text).unwrap();
            let mut called = false;
            let result =
                agents.with_account_credential("codex", CODEX_ACCOUNT, CODEX_URL, |_, _| {
                    called = true
                });
            let Err(error @ CredentialAccessError::AccountIdInvalid { .. }) = result else {
                panic!("{text}: expected an unusable account id, got {result:?}");
            };
            assert!(!called, "{text}");
            for shown in [error.to_string(), format!("{error:?}")] {
                assert!(!shown.contains("fake"), "{shown}");
                assert!(!shown.contains("98765"), "{shown}");
            }
        }
    }

    #[test]
    fn claude_lends_no_account_id() {
        let (agents, profile) = fixture();
        // Even a Codex-shaped account id in Claude's file is not looked for.
        fs::write(
            claude_file(&profile),
            r#"{"claudeAiOauth":{"accessToken":"fake-access-token"},"tokens":{"account_id":"fake-account"}}"#,
        )
        .unwrap();
        let none = agents
            .with_account_credential("claude", ACCOUNT, URL, |_, credential| {
                credential.account_id().is_none()
            })
            .unwrap();
        assert!(none, "claude lends no account id");
    }

    #[test]
    fn the_credential_debug_shows_no_value() {
        let (agents, _profile) = fixture();
        let printed = agents
            .with_account_credential("codex", CODEX_ACCOUNT, CODEX_URL, |_, credential| {
                assert!(credential.account_id().is_some());
                [
                    format!("{credential:?}"),
                    format!("{credential:#?}"),
                    format!("{:?}", credential.account_id()),
                ]
            })
            .unwrap();
        for shown in printed {
            assert!(!shown.contains("fake"), "{shown}");
            assert!(shown.contains("[redacted]"), "{shown}");
        }
    }

    #[test]
    fn an_unknown_kind_or_account_is_refused() {
        let (agents, _profile) = fixture();
        // An unknown kind has no official origin, so its URL is refused first.
        assert!(matches!(
            agents.with_account_credential("nope", ACCOUNT, URL, |_, _| ()),
            Err(CredentialAccessError::Endpoint(
                EndpointRefused::NoOfficialOrigin { .. }
            ))
        ));
        let unknown = "0195c0de-0000-7000-8000-0000000000ff";
        assert_eq!(
            refused_code(agents.with_account_credential("claude", unknown, URL, |_, _| ())),
            codes::AGENT_ACCOUNT_NOT_FOUND
        );
        // An account of another kind is not this kind's.
        assert_eq!(
            refused_code(agents.with_account_credential("codex", ACCOUNT, CODEX_URL, |_, _| ())),
            codes::AGENT_ACCOUNT_NOT_FOUND
        );
        assert_eq!(
            refused_code(agents.with_account_credential("claude", "../escape", URL, |_, _| ())),
            codes::AGENT_ACCOUNT_NOT_FOUND
        );
    }

    #[test]
    fn a_kind_without_an_official_endpoint_is_refused_before_anything_is_read() {
        let (agents, _profile) = fixture();
        // `antigravity` is a valid built-in kind with no vendor origin.
        assert!(matches!(
            agents.with_account_credential("antigravity", ACCOUNT, URL, |_, _| ()),
            Err(CredentialAccessError::Endpoint(EndpointRefused::NoOfficialOrigin { kind }))
                if kind == "antigravity"
        ));
    }

    /// `gentle-shell` has an official origin for its usual key only (0176, amendment for Gentle Shell): an account of
    /// it has no access token path, so no account credential is ever lent for it, even to its own origin. Giving it a
    /// token path would lend account files to the Nan gateway and needs a separate decision.
    #[test]
    fn gentle_shell_has_an_origin_but_no_account_token() {
        let (agents, _profile) = fixture();
        assert_eq!(access_token::token_path("gentle-shell"), None);
        assert!(matches!(
            agents.with_account_credential(
                "gentle-shell",
                ACCOUNT,
                "https://cloud-api.nan.builders/api/usage/quota",
                |_, _| ()
            ),
            Err(CredentialAccessError::TokenUnsupported { kind }) if kind == "gentle-shell"
        ));
    }

    #[test]
    fn a_fake_vendor_origin_does_not_lend_a_kind_whose_token_is_unknown() {
        let kind = "fake-usage-vendor";
        let account = "0195c0de-0000-7000-8000-0000000000b2";
        let (agents, profile) = fixture();
        let kinds = paths::kinds_dir(profile.path());
        fs::create_dir_all(&kinds).unwrap();
        let decl = serde_json::json!({
            "id": kind, "name": "Fake", "program": ["fake-agent"],
            "credentials": { "home_env": "FAKE_AGENT_HOME", "files": ["token.json"] }
        });
        fs::write(kinds.join(format!("{kind}.json")), decl.to_string()).unwrap();
        add_account(&agents, kind, account);
        let home = paths::account_home(profile.path(), kind, account);
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("token.json"), "fake-token").unwrap();
        let _fake = vendor_endpoint::test_hooks::override_origin(kind, "http://127.0.0.1:9");
        assert!(matches!(
            agents.with_account_credential(kind, account, "http://127.0.0.1:9/usage", |_, _| ()),
            Err(CredentialAccessError::TokenUnsupported { .. })
        ));
    }

    #[test]
    fn a_linked_or_missing_credential_file_is_refused() {
        let (agents, profile) = fixture();
        fs::remove_file(claude_file(&profile)).unwrap();
        assert_eq!(
            refused_code(agents.with_account_credential("claude", ACCOUNT, URL, |_, _| ())),
            codes::AGENT_CREDENTIALS_INVALID
        );
        fs::create_dir(claude_file(&profile)).unwrap();
        assert_eq!(
            refused_code(agents.with_account_credential("claude", ACCOUNT, URL, |_, _| ())),
            codes::AGENT_CREDENTIALS_INVALID
        );
    }

    #[test]
    fn a_file_that_is_not_text_is_refused_without_its_contents() {
        let (agents, profile) = fixture();
        fs::write(claude_file(&profile), b"\xff\xfeZqx9").unwrap();
        let result = agents.with_account_credential("claude", ACCOUNT, URL, |_, _| ());
        let Err(CredentialAccessError::Refused(error)) = result else {
            panic!("expected a refusal");
        };
        assert_eq!(error.code, codes::AGENT_CREDENTIALS_INVALID);
        assert!(!error.message.contains("Zqx9"), "{}", error.message);
    }
}
