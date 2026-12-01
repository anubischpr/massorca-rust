//! The one table that reads git's message text (decision 0010). Each pattern is checked against real git
//! output under `LC_ALL=C` by a test; text that matches none stays `git.failed`.

use massorca_protocol::codes;

use crate::error::GitError;

/// `(code, phrase)`: the first phrase found in stderr names the failure.
const PATTERNS: &[(&str, &str)] = &[
    (codes::GIT_INDEX_LOCKED, "index.lock': File exists"),
    // Authentication first: git adds "Could not read from remote repository" to these as well.
    (codes::GIT_AUTH_REQUIRED, "terminal prompts disabled"),
    (codes::GIT_AUTH_REQUIRED, "could not read Username"),
    (codes::GIT_AUTH_REQUIRED, "could not read Password"),
    (codes::GIT_AUTH_REQUIRED, "Authentication failed"),
    (codes::GIT_AUTH_REQUIRED, "Permission denied (publickey"), // untested: needs a real remote
    (codes::GIT_HOST_KEY_UNKNOWN, "Host key verification failed"), // untested: needs a real remote
    (
        codes::GIT_REMOTE_NOT_FOUND,
        "does not appear to be a git repository",
    ),
    (codes::GIT_REMOTE_NOT_FOUND, "Repository not found"), // untested
    (codes::GIT_REMOTE_UNREACHABLE, "Could not resolve host"), // untested: needs a real remote
    (codes::GIT_REMOTE_UNREACHABLE, "Failed to connect to"),
    (codes::GIT_REMOTE_UNREACHABLE, "Connection refused"),
    (codes::GIT_REMOTE_UNREACHABLE, "Connection timed out"), // untested: needs a real remote
    (codes::GIT_REMOTE_UNREACHABLE, "Network is unreachable"), // untested: needs a real remote
    (codes::GIT_LOCAL_CHANGES, "would be overwritten by merge"), // untested
    (codes::GIT_LOCAL_CHANGES, "You have unstaged changes"), // untested
    (
        codes::GIT_LOCAL_CHANGES,
        "Your index contains uncommitted changes",
    ), // untested
    (codes::GIT_IDENTITY_UNKNOWN, "Please tell me who you are"),
    (codes::GIT_IDENTITY_UNKNOWN, "empty ident name"),
    // Both the local-changes and the untracked-files refusals end their heading this way.
    (
        codes::GIT_CHECKOUT_WOULD_OVERWRITE,
        "would be overwritten by checkout:",
    ),
];

/// The files a refused checkout names: the tab-indented lines under each "would be overwritten" heading, sorted.
pub(crate) fn overwritten_paths(error: &GitError) -> Vec<String> {
    let GitError::Failed { stderr, .. } = error else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    let mut listing = false;
    for line in stderr.lines() {
        if line.contains("would be overwritten by checkout:") {
            listing = true;
        } else if let Some(path) = line.strip_prefix('\t').filter(|_| listing) {
            paths.push(path.trim_end().to_owned());
        } else {
            listing = false;
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

/// The protocol code a failed git command maps to, when its message is one the table knows.
pub fn failure_code(error: &GitError) -> Option<&'static str> {
    let GitError::Failed { stderr, .. } = error else {
        return None;
    };
    PATTERNS
        .iter()
        .find(|(_, phrase)| stderr.contains(phrase))
        .map(|(code, _)| *code)
        .or_else(|| names_missing_repository(stderr).then_some(codes::GIT_REMOTE_NOT_FOUND))
}

/// `fatal: repository '<url>' does not exist` (a clone of a missing local path, every version since the 2.25
/// baseline) and `fatal: repository '<url>' not found` (an HTTP 404). Matched as a whole line, so a path that "does
/// not exist" in another command's message is never read as a missing remote.
fn names_missing_repository(stderr: &str) -> bool {
    stderr.lines().map(str::trim_end).any(|line| {
        line.strip_prefix("fatal: repository '")
            .is_some_and(|rest| rest.ends_with("' does not exist") || rest.ends_with("' not found"))
    })
}

#[cfg(test)]
mod tests {
    use massorca_protocol::codes;

    use super::failure_code;
    use crate::error::GitError;

    fn code_of(stderr: &str) -> Option<&'static str> {
        failure_code(&GitError::Failed {
            args: vec!["clone".to_owned()],
            code: Some(128),
            stderr: stderr.to_owned(),
        })
    }

    /// Each wording git prints for a clone of a repository that is not there, by transport and platform.
    #[test]
    fn every_missing_repository_wording_is_remote_not_found() {
        let wordings = [
            // A missing local path, Linux and macOS, Git 2.25 through current.
            "fatal: repository '/tmp/origin/no-such.git' does not exist\n",
            // A missing local path on Windows, where Git for Windows hands the path to upload-pack.
            "fatal: 'C:/Users/someone/AppData/Local/Temp/origin/no-such.git' does not appear to be a git repository\nfatal: Could not read from remote repository.\n\nPlease make sure you have the correct access rights\nand the repository exists.\n",
            // A missing file:// URL and a missing ssh path.
            "fatal: '/srv/git/no-such.git' does not appear to be a git repository\nfatal: Could not read from remote repository.\n",
            // HTTPS 404 from a hosting provider, with and without its remote line.
            "remote: Repository not found.\nfatal: repository 'https://example.invalid/acme/no-such.git/' not found\n",
            "fatal: repository 'https://example.invalid/acme/no-such.git/' not found\n",
        ];
        for wording in wordings {
            assert_eq!(
                code_of(wording),
                Some(codes::GIT_REMOTE_NOT_FOUND),
                "{wording}"
            );
        }
    }

    #[test]
    fn a_path_missing_in_another_command_is_not_a_missing_remote() {
        assert_eq!(
            code_of("fatal: path 'src/a.rs' does not exist in 'HEAD'\n"),
            None
        );
        assert_eq!(code_of("fatal: repository 'x' was moved\n"), None);
    }
}
