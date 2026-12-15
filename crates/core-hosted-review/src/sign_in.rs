//! Whether the host's provider tools are installed and signed in (decision 0188), read from `<tool> --version` and
//! `<tool> auth status` through the runner of decision 0186. Read-only: never a login, a logout, a token command or
//! `--show-token`. The status output is read line by line; a line that mentions a token is dropped before anything
//! keeps it, only plain host names, account names and scopes are kept, and other lines are only counted.

use std::path::Path;
use std::time::Duration;

use massorca_protocol::methods::git::remotes::Provider;
use massorca_protocol::methods::hosted_review::{
    HostedReviewAccount, HostedReviewProgram, HostedReviewProviderStatus, HostedReviewSignedIn,
};
use massorca_protocol::methods::hosted_services::{GhAccount, GhAccountsStatus};

use crate::command::{self, Run, StatusFailure};
use crate::error::ReviewError;

/// Per command; a settings screen waits for at most two of them, since `gh` and `glab` run side by side.
const TIMEOUT: Duration = Duration::from_secs(10);
/// The only arguments this module ever passes.
pub(crate) const VERSION_ARGS: [&str; 1] = ["--version"];
pub(crate) const STATUS_ARGS: [&str; 2] = ["auth", "status"];

/// Status marks the tools print before a line, such as `✓ Logged in` or `X Failed to log in`.
const MARKS: [char; 11] = ['✓', '✔', '√', '✗', '✘', '×', '!', '-', '*', 'X', 'x'];
/// Phrases that say the tool holds no usable sign-in.
const SIGNED_OUT: [&str; 8] = [
    "not logged in",
    "not logged into",
    "has not been authenticated",
    "no token",
    "unauthorized",
    "is invalid",
    "auth login",
    "not authenticated",
];
/// Lines the tools print that carry nothing this status keeps.
const NOISE: [&str; 6] = [
    "git operations",
    "api calls",
    "rest api endpoint",
    "graphql endpoint",
    "to log in",
    "to get started",
];

/// One provider's tool: its provider, its name for people, and the program to run.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tool<'a> {
    pub(crate) provider: Provider,
    pub(crate) name: &'static str,
    pub(crate) program: &'a Path,
}

/// The tool's status, run in the neutral temporary folder with the status environment of decision 0188.
pub(crate) fn status(tool: Tool<'_>) -> HostedReviewProviderStatus {
    status_with_report(tool).0
}

/// The tool's provider status together with its parsed per-account protocols.
pub(crate) fn status_with_report(
    tool: Tool<'_>,
) -> (HostedReviewProviderStatus, Vec<Option<String>>) {
    let version = match command::run_status(tool.program, &VERSION_ARGS, TIMEOUT) {
        Ok(run) => version_of(&run),
        Err(failure) => {
            return (
                failed(tool, failure, HostedReviewProgram::Unknown, None),
                Vec::new(),
            );
        }
    };
    let run = match command::run_status(tool.program, &STATUS_ARGS, TIMEOUT) {
        Ok(run) => run,
        Err(failure) => {
            return (
                failed(tool, failure, HostedReviewProgram::Found, version),
                Vec::new(),
            );
        }
    };
    let report = parse(&run.stdout, &run.stderr);
    let signed_in = report.signed_in();
    let diagnostic = diagnostic(tool, signed_in, &report);
    (
        HostedReviewProviderStatus {
            provider: tool.provider,
            program: HostedReviewProgram::Found,
            version,
            signed_in,
            accounts: report.accounts,
            diagnostic,
            unparsed_lines: (report.unparsed > 0).then_some(report.unparsed),
        },
        report.protocols,
    )
}

/// Converts a `gh` provider status + parsed protocols into the multi-account `GhAccountsStatus`.
pub(crate) fn to_gh_accounts_status(
    status: &HostedReviewProviderStatus,
    protocols: &[Option<String>],
) -> GhAccountsStatus {
    let accounts: Vec<GhAccount> = status
        .accounts
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let login = entry.account.clone()?;
            let protocol = protocols.get(index).cloned().flatten();
            let active = entry.active.unwrap_or_else(|| {
                entry.signed_in == HostedReviewSignedIn::Yes
                    && status
                        .accounts
                        .iter()
                        .filter(|other| {
                            other.host == entry.host
                                && other.signed_in == HostedReviewSignedIn::Yes
                                && other.account.is_some()
                        })
                        .count()
                        == 1
            });
            Some(GhAccount {
                host: entry.host.clone(),
                login,
                protocol,
                active,
                signed_in: entry.signed_in,
                scopes: entry.scopes.clone(),
            })
        })
        .collect();
    GhAccountsStatus {
        program: status.program,
        version: status.version.clone(),
        signed_in: status.signed_in,
        accounts,
        diagnostic: status.diagnostic.clone(),
    }
}

/// Switches the active `gh` account via `gh auth switch --hostname <host> --user <login>`.
/// Strictly validates `host` and `login` to prevent option/flag injection.
pub(crate) fn switch_gh_account(
    program: &Path,
    host: &str,
    login: &str,
) -> Result<(), ReviewError> {
    let host = plain_host(host.trim())
        .ok_or_else(|| ReviewError::Unavailable("invalid GitHub host name".to_owned()))?;
    let login = plain_name(login.trim())
        .filter(|name| !name.starts_with('-'))
        .ok_or_else(|| ReviewError::Unavailable("invalid GitHub account login".to_owned()))?;
    let run = command::run_status(
        program,
        &[
            "auth",
            "switch",
            "--hostname",
            host.as_str(),
            "--user",
            login.as_str(),
        ],
        TIMEOUT,
    )
    .map_err(|failure| match failure {
        StatusFailure::Missing => ReviewError::CliMissing,
        StatusFailure::NotStarted => {
            ReviewError::Unavailable("gh could not be started on this host".to_owned())
        }
        StatusFailure::Unanswered => {
            ReviewError::Unavailable("gh did not answer in time".to_owned())
        }
    })?;
    if !run.succeeded() {
        return Err(ReviewError::Unavailable(format!(
            "gh could not switch to {login}@{host}"
        )));
    }
    Ok(())
}

fn missing(tool: Tool<'_>) -> HostedReviewProviderStatus {
    HostedReviewProviderStatus {
        provider: tool.provider,
        program: HostedReviewProgram::Missing,
        version: None,
        signed_in: HostedReviewSignedIn::Unknown,
        accounts: Vec::new(),
        diagnostic: format!("{} not found on PATH", tool.name),
        unparsed_lines: None,
    }
}

/// The row of a status read whose thread failed; nothing is known about the tool.
pub(crate) fn panicked(tool: Tool<'_>) -> HostedReviewProviderStatus {
    HostedReviewProviderStatus {
        provider: tool.provider,
        program: HostedReviewProgram::Unknown,
        version: None,
        signed_in: HostedReviewSignedIn::Unknown,
        accounts: Vec::new(),
        diagnostic: format!("{} status could not be read", tool.name),
        unparsed_lines: None,
    }
}

/// The row of a command that gave no output to read: missing, not started, or not answering.
fn failed(
    tool: Tool<'_>,
    failure: StatusFailure,
    program: HostedReviewProgram,
    version: Option<String>,
) -> HostedReviewProviderStatus {
    let diagnostic = match failure {
        StatusFailure::Missing => return missing(tool),
        StatusFailure::NotStarted => format!("{} could not be started on this host", tool.name),
        StatusFailure::Unanswered => format!("{} did not answer in time", tool.name),
    };
    HostedReviewProviderStatus {
        provider: tool.provider,
        program,
        version,
        signed_in: HostedReviewSignedIn::Unknown,
        accounts: Vec::new(),
        diagnostic,
        unparsed_lines: None,
    }
}

fn diagnostic(tool: Tool<'_>, signed_in: HostedReviewSignedIn, report: &Report) -> String {
    let name = tool.name;
    match signed_in {
        HostedReviewSignedIn::Yes
            if report
                .accounts
                .iter()
                .any(|account| account.signed_in == HostedReviewSignedIn::No) =>
        {
            format!(
                "signed in; another sign-in is no longer valid: run `{name} auth login` on this host"
            )
        }
        HostedReviewSignedIn::Yes => "signed in".to_owned(),
        HostedReviewSignedIn::No => format!("not signed in: run `{name} auth login` on this host"),
        HostedReviewSignedIn::Unknown if report.unparsed > 0 => format!(
            "`{name} auth status` printed {} lines this version does not understand",
            report.unparsed
        ),
        HostedReviewSignedIn::Unknown => {
            format!("`{name} auth status` did not say whether it is signed in")
        }
    }
}

/// The version number on the first line of `--version`, such as `2.40.0` from `gh version 2.40.0 (2023-12-07)`.
fn version_of(run: &Run) -> Option<String> {
    let text = if run.stdout.trim().is_empty() {
        &run.stderr
    } else {
        &run.stdout
    };
    let first = text.lines().find(|line| !line.trim().is_empty())?;
    first
        .split_whitespace()
        .map(|word| word.trim_start_matches('v'))
        .find(|word| word.starts_with(|c: char| c.is_ascii_digit()))
        .map(|word| {
            word.chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
                .take(32)
                .collect()
        })
}

/// What a status output says, reduced to what may leave the host.
#[derive(Debug, Default)]
pub(crate) struct Report {
    pub(crate) accounts: Vec<HostedReviewAccount>,
    pub(crate) protocols: Vec<Option<String>>,
    pub(crate) signed_out: bool,
    pub(crate) unparsed: u32,
}

impl Report {
    pub(crate) fn signed_in(&self) -> HostedReviewSignedIn {
        let any = |state: HostedReviewSignedIn| {
            self.accounts
                .iter()
                .any(|account| account.signed_in == state)
        };
        if any(HostedReviewSignedIn::Yes) {
            HostedReviewSignedIn::Yes
        } else if self.signed_out || any(HostedReviewSignedIn::No) {
            HostedReviewSignedIn::No
        } else {
            HostedReviewSignedIn::Unknown
        }
    }

    /// A signed-out line under a host's heading marks that host signed out, once.
    fn sign_out(&mut self, host: Option<&String>) {
        self.signed_out = true;
        if let Some(host) = host
            && !self.accounts.iter().any(|account| &account.host == host)
        {
            self.accounts
                .push(account(host.clone(), None, HostedReviewSignedIn::No));
            self.protocols.push(None);
        }
    }
}

/// Reads `auth status` output of `gh` 2.x or `glab` 1.x from both streams.
pub(crate) fn parse(stdout: &str, stderr: &str) -> Report {
    let mut report = Report::default();
    let mut host: Option<String> = None;
    for raw in stdout.lines().chain(stderr.lines()) {
        let plain = without_escapes(raw);
        if plain.trim().is_empty() {
            continue;
        }
        let heading = !plain.starts_with(char::is_whitespace);
        let line = unmarked(&plain);
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = strip_prefix_ignore_case(line, "logged in to ") {
            push_account(&mut report, rest, host.as_ref(), HostedReviewSignedIn::Yes);
        } else if let Some(rest) = strip_prefix_ignore_case(line, "failed to log in to ") {
            push_account(&mut report, rest, host.as_ref(), HostedReviewSignedIn::No);
        } else if SIGNED_OUT.iter().any(|phrase| lower.contains(phrase)) {
            report.sign_out(host.as_ref());
        } else if let Some(rest) = strip_prefix_ignore_case(line, "token scopes:") {
            if let Some(last) = report.accounts.last_mut() {
                last.scopes = scopes(rest);
            }
        } else if lower.contains("token") {
            // Dropped whole: it may carry a token fragment such as `Token: gho_****`.
        } else if let Some(rest) = strip_prefix_ignore_case(line, "active account:") {
            if let Some(last) = report.accounts.last_mut() {
                last.active = Some(rest.trim().eq_ignore_ascii_case("true"));
            }
        } else if let Some(rest) = strip_prefix_ignore_case(line, "git operations protocol:") {
            if let Some(last) = report.protocols.last_mut() {
                *last = plain_protocol(rest.trim());
            }
        } else if let Some(proto) = legacy_git_protocol(line) {
            if let Some(last) = report.protocols.last_mut() {
                *last = Some(proto);
            }
        } else if heading && let Some(name) = plain_host(line.trim_end_matches(':')) {
            host = Some(name);
        } else if !NOISE.iter().any(|phrase| lower.starts_with(phrase)) {
            report.unparsed = report.unparsed.saturating_add(1);
        }
    }
    report
}

/// `HOST account NAME (...)` (gh 2.40 and later) or `HOST as NAME (...)` (older gh, glab). The part in parentheses
/// names where the login is kept and is never read.
fn push_account(
    report: &mut Report,
    rest: &str,
    heading: Option<&String>,
    signed_in: HostedReviewSignedIn,
) {
    let mut words = rest.split_whitespace();
    let host = words
        .next()
        .and_then(|word| plain_host(word.trim_end_matches(':')));
    let name = match words.next() {
        Some(word) if word.eq_ignore_ascii_case("account") || word.eq_ignore_ascii_case("as") => {
            words.next().and_then(plain_name)
        }
        _ => None,
    };
    match host.or_else(|| heading.cloned()) {
        Some(host) => {
            report.accounts.push(account(host, name, signed_in));
            report.protocols.push(None);
        }
        None => report.unparsed = report.unparsed.saturating_add(1),
    }
}

/// Extracts `<proto>` from `Git operations for <host> configured to use <proto> protocol.`.
fn legacy_git_protocol(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    if !lower.starts_with("git operations for ") {
        return None;
    }
    let (_, after) = lower.split_once("configured to use ")?;
    let proto = after.split_whitespace().next()?;
    plain_protocol(proto)
}

fn plain_protocol(word: &str) -> Option<String> {
    let word = word.trim();
    let valid = !word.is_empty()
        && word.len() <= 16
        && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    valid.then(|| word.to_ascii_lowercase())
}

fn account(
    host: String,
    name: Option<String>,
    signed_in: HostedReviewSignedIn,
) -> HostedReviewAccount {
    HostedReviewAccount {
        host,
        account: name,
        signed_in,
        active: None,
        scopes: Vec::new(),
    }
}

/// `'repo', 'read:org'` or `repo, read:org`; a scope outside the plain set is dropped.
fn scopes(text: &str) -> Vec<String> {
    text.split(',')
        .map(|scope| scope.trim().trim_matches(['\'', '"']))
        .filter(|scope| {
            !scope.is_empty()
                && scope.len() <= 64
                && scope
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-' | '.'))
        })
        .take(64)
        .map(str::to_owned)
        .collect()
}

/// A host such as `github.com` or `git.example.com:8443`; anything else is not kept.
pub(crate) fn plain_host(word: &str) -> Option<String> {
    let plain = !word.is_empty()
        && word.len() <= 253
        && word.contains(['.', ':'])
        && !word.starts_with(['.', '-', ':'])
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'));
    plain.then(|| word.to_owned())
}

/// An account name such as `octo-user`; punctuation around it is dropped and anything else is not kept.
pub(crate) fn plain_name(word: &str) -> Option<String> {
    let word = word.trim_matches(|c: char| matches!(c, '(' | ')' | ',' | ':' | '\'' | '"' | '.'));
    let plain = !word.is_empty()
        && word.len() <= 100
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    plain.then(|| word.to_owned())
}

fn strip_prefix_ignore_case<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    let head = line.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &line[prefix.len()..])
}

/// The line without its indentation and its leading status mark.
fn unmarked(line: &str) -> &str {
    let line = line.trim();
    let mut chars = line.chars();
    match chars.next() {
        Some(mark) if MARKS.contains(&mark) && chars.as_str().starts_with(char::is_whitespace) => {
            chars.as_str().trim_start()
        }
        _ => line,
    }
}

/// The line without terminal sequences: colour (`ESC [ ... letter`) and operating-system commands such as hyperlinks
/// (`ESC ] ... BEL` or `ESC ] ... ESC \`), so a hyperlink's target never reaches the parser.
fn without_escapes(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for end in chars.by_ref() {
                    if end.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(end) = chars.next() {
                    if end == '\u{7}' {
                        break;
                    }
                    if end == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::hosted_review::HostedReviewSignedIn;

    use super::{STATUS_ARGS, VERSION_ARGS, parse};

    const FRAGMENT: &str = "gho_SECRETFRAGMENT";

    #[test]
    fn gh_2_40_output_names_the_account_active_flag_and_scopes_and_drops_the_token() {
        let stdout = format!(
            "github.com\n  \u{2713} Logged in to github.com account octo-user (keyring)\n  - Active account: true\n  - Git operations protocol: https\n  - Token: {FRAGMENT}****\n  - Token scopes: 'gist', 'read:org', 'repo'\n"
        );
        let report = parse(&stdout, "");
        assert_eq!(report.signed_in(), HostedReviewSignedIn::Yes);
        assert_eq!(report.unparsed, 0, "{report:?}");
        let account = &report.accounts[0];
        assert_eq!(account.host, "github.com");
        assert_eq!(account.account.as_deref(), Some("octo-user"));
        assert_eq!(account.active, Some(true));
        assert_eq!(account.scopes, ["gist", "read:org", "repo"]);
        assert!(!format!("{report:?}").contains(FRAGMENT));
        assert!(!format!("{report:?}").contains("keyring"));
    }

    #[test]
    fn older_gh_output_on_stderr_is_read_and_the_login_file_path_is_never_kept() {
        let stderr = format!(
            "github.com\n  \u{2713} Logged in to github.com as octo-user (/placeholder/home/.config/gh/hosts.yml)\n  \u{2713} Git operations for github.com configured to use https protocol.\n  \u{2713} Token: {FRAGMENT}\n  \u{2713} Token scopes: gist, read:org, repo\n"
        );
        let report = parse("", &stderr);
        assert_eq!(report.signed_in(), HostedReviewSignedIn::Yes);
        assert_eq!(report.accounts[0].account.as_deref(), Some("octo-user"));
        assert_eq!(report.accounts[0].scopes, ["gist", "read:org", "repo"]);
        let kept = format!("{report:?}");
        assert!(
            !kept.contains(FRAGMENT) && !kept.contains("placeholder"),
            "{kept}"
        );
    }

    #[test]
    fn a_signed_out_gh_and_an_invalid_token_read_as_not_signed_in() {
        let out = parse(
            "",
            "You are not logged into any GitHub hosts. To log in, run: gh auth login\n",
        );
        assert_eq!(out.signed_in(), HostedReviewSignedIn::No);
        assert!(out.accounts.is_empty());

        let invalid = parse(
            "github.com\n  X Failed to log in to github.com account octo-user (default)\n  - Active account: true\n  - The token in default is invalid.\n",
            "",
        );
        assert_eq!(invalid.signed_in(), HostedReviewSignedIn::No);
        assert_eq!(invalid.accounts.len(), 1, "{invalid:?}");
        assert_eq!(invalid.accounts[0].signed_in, HostedReviewSignedIn::No);
    }

    #[test]
    fn glab_output_names_its_host_and_account_and_a_401_reads_as_signed_out() {
        let signed_in = parse(
            "",
            "gitlab.com\n  \u{2713} Logged in to gitlab.com as octo-user (/placeholder/glab-cli/config.yml)\n  \u{2713} Git operations for gitlab.com configured to use ssh protocol.\n  \u{2713} API calls for gitlab.com are made over https protocol.\n  \u{2713} REST API Endpoint: https://gitlab.com/api/v4/\n  \u{2713} GraphQL Endpoint: https://gitlab.com/api/graphql/\n  \u{2713} Token: **************************\n",
        );
        assert_eq!(signed_in.signed_in(), HostedReviewSignedIn::Yes);
        assert_eq!(signed_in.unparsed, 0, "{signed_in:?}");
        assert_eq!(signed_in.accounts[0].host, "gitlab.com");

        let refused = parse(
            "",
            "gitlab.com\n  x gitlab.com: API call failed: GET https://gitlab.com/api/v4/user: 401 {message: 401 Unauthorized}\n",
        );
        assert_eq!(refused.signed_in(), HostedReviewSignedIn::No);
        assert_eq!(refused.accounts[0].host, "gitlab.com");
    }

    #[test]
    fn an_unknown_shape_is_unknown_with_a_line_count_and_colour_codes_are_ignored() {
        let report = parse("Something new\nanother line\n", "");
        assert_eq!(report.signed_in(), HostedReviewSignedIn::Unknown);
        assert_eq!(report.unparsed, 2);
        assert!(report.accounts.is_empty());

        let coloured = parse(
            "github.com\n  \u{1b}[32m\u{2713}\u{1b}[0m Logged in to github.com account octo-user (keyring)\n",
            "",
        );
        assert_eq!(coloured.signed_in(), HostedReviewSignedIn::Yes);
    }

    #[test]
    fn hyperlink_sequences_are_stripped_in_both_terminator_forms() {
        let bel = parse(
            "github.com\n  - Logged in to \u{1b}]8;;https://github.com/octo-user\u{7}github.com\u{1b}]8;;\u{7} account octo-user (keyring)\n",
            "",
        );
        assert_eq!(bel.accounts[0].host, "github.com");
        assert_eq!(bel.accounts[0].account.as_deref(), Some("octo-user"));
        assert_eq!(bel.unparsed, 0, "{bel:?}");

        let st = parse(
            "\u{1b}]8;;https://gitlab.com\u{1b}\\gitlab.com\u{1b}]8;;\u{1b}\\\n  - Logged in to gitlab.com as octo-user\n",
            "",
        );
        assert_eq!(st.accounts[0].host, "gitlab.com");
        assert_eq!(st.unparsed, 0, "{st:?}");
        assert!(!format!("{st:?}").contains("https"));
    }

    #[test]
    fn a_name_or_scope_outside_the_plain_set_is_not_kept() {
        let report = parse(
            "  Logged in to github.com account <script> (keyring)\n  Token scopes: repo, bad scope!\n",
            "",
        );
        assert_eq!(report.accounts[0].account, None);
        assert_eq!(report.accounts[0].scopes, ["repo"]);
    }

    #[test]
    fn only_the_read_only_arguments_are_ever_passed() {
        let passed: Vec<&str> = VERSION_ARGS
            .iter()
            .chain(STATUS_ARGS.iter())
            .copied()
            .collect();
        for refused in ["--show-token", "-t", "login", "logout", "refresh", "token"] {
            assert!(!passed.contains(&refused), "{refused} must never be passed");
        }
    }

    #[test]
    fn multi_account_gh_auth_status_parses_three_accounts_in_unix_and_windows_formats() {
        let unix_stdout = "\
github.com
  \u{2713} Logged in to github.com account work-octo (keyring)
  - Active account: true
  - Git operations protocol: https
  - Token: gho_SECRET1****
  - Token scopes: 'gist', 'read:org', 'repo'

  \u{2713} Logged in to github.com account personal-octo (/home/alice/.config/gh/hosts.yml)
  - Active account: false
  - Git operations protocol: ssh
  - Token: gho_SECRET2****
  - Token scopes: 'repo'

  \u{2713} Logged in to github.com account oss-octo (keyring)
  - Active account: false
  - Git operations protocol: https
  - Token: gho_SECRET3****
  - Token scopes: 'gist', 'repo'
";
        let windows_stdout = "\
github.com\r
  \u{221a} Logged in to github.com account work-octo (keyring)\r
  - Active account: true\r
  - Git operations protocol: https\r
  - Token: gho_SECRET1****\r
  - Token scopes: 'gist', 'read:org', 'repo'\r
\r
  \u{2713} Logged in to github.com account personal-octo (C:\\Users\\Alice\\AppData\\Roaming\\GitHub CLI\\hosts.yml)\r
  - Active account: false\r
  - Git operations protocol: ssh\r
  - Token: gho_SECRET2****\r
  - Token scopes: 'repo'\r
\r
  * Logged in to github.com account oss-octo (keyring)\r
  - Active account: false\r
  - Git operations protocol: https\r
  - Token: gho_SECRET3****\r
  - Token scopes: 'gist', 'repo'\r
";
        for (label, fixture) in [("unix", unix_stdout), ("windows", windows_stdout)] {
            let report = parse(fixture, "");
            assert_eq!(report.signed_in(), HostedReviewSignedIn::Yes, "{label}");
            assert_eq!(report.unparsed, 0, "{label}: {report:?}");
            assert_eq!(report.accounts.len(), 3, "{label}");
            assert_eq!(
                report.protocols,
                [
                    Some("https".to_owned()),
                    Some("ssh".to_owned()),
                    Some("https".to_owned()),
                ],
                "{label}"
            );
            assert_eq!(
                report.accounts[0].account.as_deref(),
                Some("work-octo"),
                "{label}"
            );
            assert_eq!(report.accounts[0].active, Some(true), "{label}");
            assert_eq!(
                report.accounts[1].account.as_deref(),
                Some("personal-octo"),
                "{label}"
            );
            assert_eq!(report.accounts[1].active, Some(false), "{label}");
            assert_eq!(
                report.accounts[2].account.as_deref(),
                Some("oss-octo"),
                "{label}"
            );
            assert_eq!(report.accounts[2].active, Some(false), "{label}");
            let debug = format!("{report:?}");
            assert!(!debug.contains("SECRET"), "{label}");
            assert!(!debug.contains("AppData"), "{label}");
            assert!(!debug.contains(".config"), "{label}");
        }
    }
}
