//! The provider sign-in status (decision 0188) against fake `gh` and `glab` programs (`tests/support/fake_cli.rs`) in
//! throwaway folders. The real tools, the network and the owner's login are never reached; each test copies the fakes
//! into its own folder, where they answer from files and record their calls.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use massorca_core_hosted_review::HostedReviews;
use massorca_process::test_executable::copy_executable;
use massorca_protocol::methods::git::remotes::Provider;
use massorca_protocol::methods::hosted_review::{
    HostedReviewProgram, HostedReviewProviderStatus, HostedReviewProviderStatusList,
    HostedReviewSignedIn,
};

const FRAGMENT: &str = "gho_FAKEFRAGMENT";
const GH_SIGNED_IN: &str = "github.com\n  \u{2713} Logged in to github.com account octo-user (keyring)\n  - Active account: true\n  - Git operations protocol: https\n  - Token: gho_FAKEFRAGMENT****\n  - Token scopes: 'read:org', 'repo'\n";
const GLAB_SIGNED_IN: &str = "gitlab.com\n  \u{2713} Logged in to gitlab.com as octo-user (/placeholder/glab-cli/config.yml)\n  \u{2713} Token: glpat-FAKEFRAGMENT\n";

/// A throwaway folder holding this test's copies of the fakes and their scenarios; it stands in for the host. The
/// status commands run in the neutral temporary folder with a cleared environment, so each fake finds its scenario as
/// `<name>-scenario` beside its own copy.
struct Host {
    dir: tempfile::TempDir,
}

/// The fakes as cargo built them.
fn built(tool: &str) -> &'static Path {
    Path::new(match tool {
        "fake-gh" => env!("CARGO_BIN_EXE_fake-gh"),
        _ => env!("CARGO_BIN_EXE_fake-glab"),
    })
}

impl Host {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a fake host folder");
        for tool in ["fake-gh", "fake-glab"] {
            let folder = dir.path().join(tool);
            fs::create_dir_all(folder.join(format!("{tool}-scenario"))).expect("a scenario folder");
            let name = built(tool).file_name().expect("the fake's file name");
            // A copy written by this process can be held open by a child another test thread forks, and running it
            // then fails with ETXTBSY: the fake never starts and its call log stays empty.
            copy_executable(built(tool), folder.join(name)).expect("copy the fake");
        }
        Self { dir }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn program(&self, tool: &str) -> PathBuf {
        let name = built(tool).file_name().expect("the fake's file name");
        self.path().join(tool).join(name)
    }

    fn gh(&self) -> PathBuf {
        self.program("fake-gh")
    }

    fn glab(&self) -> PathBuf {
        self.program("fake-glab")
    }

    fn answer(&self, tool: &str, file: &str, contents: &str) {
        fs::write(self.scenario(tool).join(file), contents).expect("write an answer");
    }

    fn scenario(&self, tool: &str) -> PathBuf {
        self.path().join(tool).join(format!("{tool}-scenario"))
    }

    fn read(&self, tool: &str, file: &str) -> String {
        fs::read_to_string(self.scenario(tool).join(file)).unwrap_or_default()
    }

    fn calls(&self, tool: &str) -> Vec<String> {
        self.read(tool, "calls.log")
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn variable_names(&self, tool: &str) -> String {
        self.read(tool, "env.log")
    }

    fn missing_program(&self) -> PathBuf {
        self.path().join("no-such-tool")
    }
}

fn service(gh: PathBuf, glab: PathBuf) -> HostedReviews {
    HostedReviews::new(gh)
        .with_glab(glab)
        .with_status_ttl(Duration::ZERO)
}

fn row(list: &HostedReviewProviderStatusList, provider: Provider) -> &HostedReviewProviderStatus {
    list.providers
        .iter()
        .find(|row| row.provider == provider)
        .expect("a row for the provider")
}

fn wire(list: &HostedReviewProviderStatusList) -> String {
    serde_json::to_string(list).expect("json")
}

#[test]
fn a_signed_in_gh_reports_its_version_account_and_scopes() {
    let host = Host::new();
    host.answer("fake-gh", "version.out", "gh version 2.40.0 (2023-12-07)\n");
    host.answer("fake-gh", "auth.out", GH_SIGNED_IN);

    let list = service(host.gh(), host.missing_program()).provider_status(None);

    let github = row(&list, Provider::Github);
    assert_eq!(github.program, HostedReviewProgram::Found);
    assert_eq!(github.version.as_deref(), Some("2.40.0"));
    assert_eq!(github.signed_in, HostedReviewSignedIn::Yes);
    assert_eq!(github.accounts.len(), 1);
    assert_eq!(github.accounts[0].host, "github.com");
    assert_eq!(github.accounts[0].account.as_deref(), Some("octo-user"));
    assert_eq!(github.accounts[0].active, Some(true));
    assert_eq!(github.accounts[0].scopes, ["read:org", "repo"]);
    assert_eq!(github.diagnostic, "signed in");
    assert_eq!(
        list.providers
            .iter()
            .map(|row| row.provider)
            .collect::<Vec<_>>(),
        [Provider::Github, Provider::Gitlab]
    );
}

#[test]
fn a_signed_out_gh_says_how_to_sign_in() {
    let host = Host::new();
    host.answer("fake-gh", "version.out", "gh version 2.40.0 (2023-12-07)\n");
    host.answer("fake-gh", "auth.fail", "");
    host.answer(
        "fake-gh",
        "auth.err",
        "You are not logged into any GitHub hosts. To log in, run: gh auth login\n",
    );

    let list = service(host.gh(), host.missing_program()).provider_status(None);

    let github = row(&list, Provider::Github);
    assert_eq!(github.program, HostedReviewProgram::Found);
    assert_eq!(github.signed_in, HostedReviewSignedIn::No);
    assert!(github.accounts.is_empty());
    assert_eq!(
        github.diagnostic,
        "not signed in: run `gh auth login` on this host"
    );
}

#[test]
fn a_missing_gh_is_missing_and_says_so() {
    let host = Host::new();

    let list = service(host.missing_program(), host.missing_program()).provider_status(None);

    let github = row(&list, Provider::Github);
    assert_eq!(github.program, HostedReviewProgram::Missing);
    assert_eq!(github.signed_in, HostedReviewSignedIn::Unknown);
    assert_eq!(github.version, None);
    assert_eq!(github.diagnostic, "gh not found on PATH");
    assert_eq!(
        row(&list, Provider::Gitlab).diagnostic,
        "glab not found on PATH"
    );
}

#[test]
fn a_present_glab_reports_its_sign_in_from_stderr() {
    let host = Host::new();
    host.answer("fake-glab", "version.out", "glab 1.36.0 (2024-01-01)\n");
    host.answer("fake-glab", "auth.stderr", GLAB_SIGNED_IN);

    let list = service(host.missing_program(), host.glab()).provider_status(None);

    let gitlab = row(&list, Provider::Gitlab);
    assert_eq!(gitlab.program, HostedReviewProgram::Found);
    assert_eq!(gitlab.version.as_deref(), Some("1.36.0"));
    assert_eq!(gitlab.signed_in, HostedReviewSignedIn::Yes);
    assert_eq!(gitlab.accounts[0].host, "gitlab.com");
    assert_eq!(gitlab.accounts[0].account.as_deref(), Some("octo-user"));
    assert_eq!(
        row(&list, Provider::Github).program,
        HostedReviewProgram::Missing
    );
}

#[test]
fn token_lines_and_login_file_paths_never_leave_the_host() {
    let host = Host::new();
    host.answer("fake-gh", "version.out", "gh version 2.40.0\n");
    host.answer("fake-gh", "auth.out", GH_SIGNED_IN);
    host.answer("fake-glab", "version.out", "glab 1.36.0\n");
    host.answer("fake-glab", "auth.stderr", GLAB_SIGNED_IN);

    let list = service(host.gh(), host.glab()).provider_status(None);

    let text = wire(&list);
    for secret in [
        FRAGMENT,
        "FAKEFRAGMENT",
        "Token",
        "keyring",
        "placeholder",
        "****",
    ] {
        assert!(
            !text.contains(secret),
            "{secret} reached the answer: {text}"
        );
    }
}

#[test]
fn only_version_and_auth_status_are_run_never_a_login_or_a_token_command() {
    let host = Host::new();
    host.answer("fake-gh", "auth.out", GH_SIGNED_IN);
    host.answer("fake-glab", "auth.stderr", GLAB_SIGNED_IN);

    service(host.gh(), host.glab()).provider_status(None);

    for tool in ["fake-gh", "fake-glab"] {
        assert_eq!(
            host.calls(tool),
            ["version --version", "auth auth status"],
            "{tool}"
        );
    }
}

#[test]
fn the_token_variables_are_not_passed_and_prompts_are_off() {
    let host = Host::new();
    host.answer("fake-gh", "auth.out", GH_SIGNED_IN);
    host.answer("fake-glab", "auth.stderr", GLAB_SIGNED_IN);

    service(host.gh(), host.glab()).provider_status(None);

    for tool in ["fake-gh", "fake-glab"] {
        let names = host.variable_names(tool);
        for token in [
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GH_ENTERPRISE_TOKEN",
            "GITHUB_ENTERPRISE_TOKEN",
            "GITLAB_TOKEN",
            "GITLAB_ACCESS_TOKEN",
            "OAUTH_TOKEN",
        ] {
            assert!(
                !names.lines().any(|name| name == token),
                "{token} reached {tool}"
            );
        }
        assert!(names.lines().any(|name| name == "NO_PROMPT"), "{names}");
        assert!(names.lines().any(|name| name == "NO_COLOR"), "{names}");
        // The test process has cargo's variables; none is on the allowlist, so none may reach the tool.
        assert!(
            !names.lines().any(|name| name.starts_with("CARGO")),
            "an inherited variable outside the allowlist reached {tool}: {names}"
        );
        assert!(
            names.lines().any(|name| name == "GH_PROMPT_DISABLED"),
            "{names}"
        );
    }
}

#[test]
fn output_of_an_unknown_shape_is_unknown_with_a_line_count_and_no_text() {
    let host = Host::new();
    host.answer(
        "fake-gh",
        "auth.out",
        "Brand new layout\nsecond line here\n",
    );

    let list = service(host.gh(), host.missing_program()).provider_status(None);

    let github = row(&list, Provider::Github);
    assert_eq!(github.signed_in, HostedReviewSignedIn::Unknown);
    assert_eq!(github.unparsed_lines, Some(2));
    assert!(github.accounts.is_empty());
    let text = wire(&list);
    assert!(
        !text.contains("Brand new") && !text.contains("second line"),
        "{text}"
    );
}

#[test]
fn the_status_is_kept_for_its_lifetime_and_a_zero_lifetime_asks_every_time() {
    let host = Host::new();
    host.answer("fake-gh", "auth.out", GH_SIGNED_IN);
    let kept = HostedReviews::new(host.gh()).with_glab(host.missing_program());
    kept.provider_status(None);
    kept.provider_status(None);
    assert_eq!(host.calls("fake-gh").len(), 2, "one version and one status");

    let fresh = service(host.gh(), host.missing_program());
    fresh.provider_status(None);
    assert_eq!(host.calls("fake-gh").len(), 4);
}

#[test]
fn the_workspace_provider_comes_first() {
    let host = Host::new();
    let service = HostedReviews::new(host.missing_program()).with_glab(host.missing_program());

    let list = service.provider_status(Some(Provider::Gitlab));
    assert_eq!(list.providers[0].provider, Provider::Gitlab);
    assert_eq!(list.providers[1].provider, Provider::Github);

    let list = service.provider_status(Some(Provider::Github));
    assert_eq!(list.providers[0].provider, Provider::Github);
}

#[test]
fn the_fake_glab_is_built_only_with_the_test_support_feature() {
    let manifest = include_str!("../Cargo.toml");
    let glab = manifest
        .split("[[bin]]")
        .find(|section| section.contains("name = \"fake-glab\""))
        .expect("the fake glab is declared");
    assert!(
        glab.contains("required-features = [\"test-support\"]"),
        "the fake glab must not ship in a normal build"
    );
}

#[test]
fn the_tools_run_in_the_neutral_temporary_folder() {
    let host = Host::new();
    host.answer("fake-gh", "auth.out", GH_SIGNED_IN);

    service(host.gh(), host.missing_program()).provider_status(None);

    let ran_in = PathBuf::from(host.read("fake-gh", "cwd.log"));
    let temp = std::env::temp_dir();
    assert_eq!(
        fs::canonicalize(&ran_in).expect("the folder it ran in"),
        fs::canonicalize(&temp).expect("the temporary folder")
    );
}

#[test]
fn a_program_that_cannot_start_says_so_and_not_that_it_timed_out() {
    let host = Host::new();
    // The file exists but is not a program: not executable on Unix, not a valid image on Windows.
    let not_a_program = host.path().join("not-a-program.exe");
    fs::write(&not_a_program, "plain text").expect("write the file");
    let list = service(not_a_program, host.missing_program()).provider_status(None);

    let github = row(&list, Provider::Github);
    assert_eq!(github.signed_in, HostedReviewSignedIn::Unknown);
    assert_eq!(github.diagnostic, "gh could not be started on this host");
}

#[test]
fn concurrent_callers_share_one_refresh() {
    let host = Host::new();
    host.answer("fake-gh", "auth.out", GH_SIGNED_IN);
    let service = HostedReviews::new(host.gh()).with_glab(host.missing_program());

    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| service.provider_status(None));
        }
    });

    assert_eq!(
        host.calls("fake-gh"),
        ["version --version", "auth auth status"],
        "one refresh for every caller"
    );
}

#[test]
fn multi_account_gh_accounts_lists_all_accounts_and_switches_active() {
    let host = Host::new();
    host.answer("fake-gh", "version.out", "gh version 2.60.0 (2025-01-01)\n");
    host.answer(
        "fake-gh",
        "auth.out",
        "github.com\n  \u{2713} Logged in to github.com account work-user (keyring)\n  - Active account: true\n  - Git operations protocol: https\n  - Token: gho_FAKE1****\n  - Token scopes: 'repo'\n  \u{2713} Logged in to github.com account personal-user (keyring)\n  - Active account: false\n  - Git operations protocol: ssh\n  - Token: gho_FAKE2****\n  - Token scopes: 'gist', 'repo'\n  \u{2713} Logged in to github.com account oss-user (keyring)\n  - Active account: false\n  - Git operations protocol: https\n  - Token: gho_FAKE3****\n  - Token scopes: 'read:org'\n",
    );

    let reviews = HostedReviews::new(host.gh())
        .with_glab(host.missing_program())
        .with_status_ttl(Duration::from_secs(60));
    let initial = reviews.gh_accounts(false);
    assert_eq!(initial.accounts.len(), 3);
    assert_eq!(initial.accounts[0].login, "work-user");
    assert!(initial.accounts[0].active);
    assert_eq!(initial.accounts[0].protocol.as_deref(), Some("https"));
    assert_eq!(initial.accounts[1].login, "personal-user");
    assert!(!initial.accounts[1].active);
    assert_eq!(initial.accounts[1].protocol.as_deref(), Some("ssh"));
    assert_eq!(initial.accounts[2].login, "oss-user");
    assert!(!initial.accounts[2].active);

    // Cached second call does not re-spawn `gh`.
    let _ = reviews.gh_accounts(false);
    assert_eq!(host.calls("fake-gh").len(), 2);

    // Refresh bypasses the cache.
    let _ = reviews.gh_accounts(true);
    assert_eq!(host.calls("fake-gh").len(), 4);

    // Update fixture to reflect switched active user and execute switch.
    host.answer(
        "fake-gh",
        "auth.out",
        "github.com\n  \u{2713} Logged in to github.com account work-user (keyring)\n  - Active account: false\n  - Git operations protocol: https\n  - Token: gho_FAKE1****\n  - Token scopes: 'repo'\n  \u{2713} Logged in to github.com account personal-user (keyring)\n  - Active account: true\n  - Git operations protocol: ssh\n  - Token: gho_FAKE2****\n  - Token scopes: 'gist', 'repo'\n  \u{2713} Logged in to github.com account oss-user (keyring)\n  - Active account: false\n  - Git operations protocol: https\n  - Token: gho_FAKE3****\n  - Token scopes: 'read:org'\n",
    );
    let switched = reviews
        .switch_gh_account("github.com", "personal-user")
        .expect("switch succeeds");
    assert!(!switched.accounts[0].active);
    assert!(switched.accounts[1].active);
    assert_eq!(
        host.calls("fake-gh").get(4).map(String::as_str),
        Some("switch auth switch --hostname github.com --user personal-user")
    );
}

#[test]
fn switch_gh_account_rejects_flag_injection() {
    let host = Host::new();
    let reviews = service(host.gh(), host.missing_program());
    assert!(reviews.switch_gh_account("--bad", "user").is_err());
    assert!(reviews.switch_gh_account("github.com", "--user").is_err());
    assert!(host.calls("fake-gh").is_empty());
}
