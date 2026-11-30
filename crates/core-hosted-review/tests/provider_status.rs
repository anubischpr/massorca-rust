//! The provider sign-in status (decision 0188) against fake `gh` and `glab` programs (`tests/support/fake_cli.rs`) in
//! throwaway folders. The real tools, the network and the owner's login are never reached; each fake answers from files
//! under `.git/fake-gh` or `.git/fake-glab` of the folder it runs in and records its calls there.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use massorca_core_hosted_review::HostedReviews;
use massorca_protocol::methods::git::remotes::Provider;
use massorca_protocol::methods::hosted_review::{
    HostedReviewProgram, HostedReviewProviderStatus, HostedReviewProviderStatusList,
    HostedReviewSignedIn,
};

const FRAGMENT: &str = "gho_FAKEFRAGMENT";
const GH_SIGNED_IN: &str = "github.com\n  \u{2713} Logged in to github.com account octo-user (keyring)\n  - Active account: true\n  - Git operations protocol: https\n  - Token: gho_FAKEFRAGMENT****\n  - Token scopes: 'read:org', 'repo'\n";
const GLAB_SIGNED_IN: &str = "gitlab.com\n  \u{2713} Logged in to gitlab.com as octo-user (/placeholder/glab-cli/config.yml)\n  \u{2713} Token: glpat-FAKEFRAGMENT\n";

/// A throwaway folder the fakes run in; it stands in for the host's working folder and home.
struct Host {
    dir: tempfile::TempDir,
}

impl Host {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a fake home");
        for folder in ["fake-gh", "fake-glab"] {
            fs::create_dir_all(dir.path().join(".git").join(folder)).expect("a scenario folder");
        }
        Self { dir }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn answer(&self, tool: &str, file: &str, contents: &str) {
        fs::write(self.scenario(tool).join(file), contents).expect("write an answer");
    }

    fn scenario(&self, tool: &str) -> PathBuf {
        self.path().join(".git").join(tool)
    }

    fn calls(&self, tool: &str) -> Vec<String> {
        fs::read_to_string(self.scenario(tool).join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn variable_names(&self, tool: &str) -> String {
        fs::read_to_string(self.scenario(tool).join("env.log")).unwrap_or_default()
    }

    fn missing_program(&self) -> PathBuf {
        self.path().join("no-such-tool")
    }
}

fn fake_gh() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fake-gh"))
}

fn fake_glab() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fake-glab"))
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

    let list = service(fake_gh(), host.missing_program()).provider_status(host.path(), None);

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

    let list = service(fake_gh(), host.missing_program()).provider_status(host.path(), None);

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

    let list =
        service(host.missing_program(), host.missing_program()).provider_status(host.path(), None);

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

    let list = service(host.missing_program(), fake_glab()).provider_status(host.path(), None);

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

    let list = service(fake_gh(), fake_glab()).provider_status(host.path(), None);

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

    service(fake_gh(), fake_glab()).provider_status(host.path(), None);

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

    service(fake_gh(), fake_glab()).provider_status(host.path(), None);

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

    let list = service(fake_gh(), host.missing_program()).provider_status(host.path(), None);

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
    let kept = HostedReviews::new(fake_gh()).with_glab(host.missing_program());
    kept.provider_status(host.path(), None);
    kept.provider_status(host.path(), None);
    assert_eq!(host.calls("fake-gh").len(), 2, "one version and one status");

    let fresh = service(fake_gh(), host.missing_program());
    fresh.provider_status(host.path(), None);
    assert_eq!(host.calls("fake-gh").len(), 4);
}

#[test]
fn the_workspace_provider_comes_first() {
    let host = Host::new();
    let service = HostedReviews::new(host.missing_program()).with_glab(host.missing_program());

    let list = service.provider_status(host.path(), Some(Provider::Gitlab));
    assert_eq!(list.providers[0].provider, Provider::Gitlab);
    assert_eq!(list.providers[1].provider, Provider::Github);

    let list = service.provider_status(host.path(), Some(Provider::Github));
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
