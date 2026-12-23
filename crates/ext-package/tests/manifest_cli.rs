//! The `cli` block of an agent adapter: `verify` is optional, and `sourceChecked` is a date when given (0062).

use massorca_ext_package::manifest::agent::{
    UpdateSource, declares_vendor_commands, is_vendor_program,
};
use massorca_ext_package::{Manifest, Problem, parse, validate};
use serde_json::{Value, json};

fn package(cli: Value) -> Value {
    json!({
        "id": "massorca.codex", "name": "Codex", "version": "1.0.0", "publisher": "massorca",
        "description": "A coding agent.", "api": "1.0", "requires": { "massorca": ">=0.1.0" },
        "surfaces": ["desktop"], "modes": ["workspaces"],
        "permissions": [{ "kind": "process", "scope": { "programs": ["codex"] }, "reason": "Runs it." }],
        "contributes": { "agentAdapters": [{ "id": "codex", "kind": "agents/codex.json", "cli": cli }] }
    })
}

fn problems(cli: Value) -> Vec<Problem> {
    let manifest: Manifest =
        parse(&serde_json::to_vec(&package(cli)).expect("json")).expect("shape");
    validate(&manifest)
}

#[test]
fn a_cli_without_verify_is_valid() {
    let cli = json!({
        "binary": "codex", "source": "https://github.com/openai/codex", "sourceChecked": "2026-11-22",
        "install": [{ "os": "linux", "command": ["npm", "install", "-g", "@openai/codex"] }]
    });
    assert!(problems(cli).is_empty());
}

#[test]
fn a_verify_that_does_not_start_with_the_binary_is_refused() {
    let cli = json!({ "binary": "codex", "verify": ["other", "--version"], "source": "https://vendor.example/x" });
    assert!(
        problems(cli)
            .iter()
            .any(|problem| problem.path.ends_with("/verify"))
    );
}

#[test]
fn source_checked_must_be_a_real_date() {
    for good in ["2026-11-22", "2024-02-29"] {
        let cli = json!({ "binary": "codex", "source": "https://vendor.example/x", "sourceChecked": good });
        assert!(problems(cli).is_empty(), "{good}");
    }
    for bad in [
        "2026-13-01",
        "2026-11-00",
        "2026-11-32",
        "26-11-22",
        "2026/11/22",
        "2026-11-2x",
        "",
    ] {
        let cli = json!({ "binary": "codex", "source": "https://vendor.example/x", "sourceChecked": bad });
        assert!(
            problems(cli)
                .iter()
                .any(|problem| problem.path.ends_with("/sourceChecked")),
            "{bad}"
        );
    }
}

#[test]
fn an_install_program_must_be_on_the_vendor_allowlist_and_bare() {
    for program in ["sh", "curl", "/usr/bin/npm", "./npm", "C:/Tools/npm.exe"] {
        let cli = json!({
            "binary": "codex", "source": "https://vendor.example/x",
            "install": [{ "os": "linux", "command": [program, "install"] }]
        });
        assert!(
            problems(cli)
                .iter()
                .any(|problem| problem.path.ends_with("/install/0/command")),
            "{program} is refused"
        );
    }
    let allowed = json!({
        "binary": "codex", "source": "https://vendor.example/x",
        "install": [{ "os": "linux", "command": ["npm", "install", "-g", "@openai/codex"] }]
    });
    assert!(problems(allowed).is_empty());
}

#[test]
fn an_uninstall_never_runs_a_self_uninstall_even_from_the_clis_own_binary() {
    let own_uninstall = json!({
        "binary": "gentle-shell", "source": "https://github.com/vendor/gentle-shell",
        "uninstall": [{ "os": "linux", "command": ["gentle-shell", "self-uninstall", "--yes"] }]
    });
    assert!(
        problems(own_uninstall)
            .iter()
            .any(|problem| problem.path.ends_with("/uninstall/0/command")),
        "a vendor's self-uninstall deletes its data, so it never runs"
    );
    let allowlisted = json!({
        "binary": "gentle-shell", "source": "https://github.com/vendor/gentle-shell",
        "uninstall": [{ "os": "linux", "command": ["npm", "uninstall", "-g", "gentle-shell"] }]
    });
    assert!(problems(allowlisted).is_empty());
    let own_install = json!({
        "binary": "gentle-shell", "source": "https://github.com/vendor/gentle-shell",
        "install": [{ "os": "linux", "command": ["gentle-shell", "install"] }]
    });
    assert!(
        problems(own_install)
            .iter()
            .any(|problem| problem.path.ends_with("/install/0/command")),
        "an install never starts the CLI itself"
    );
    let other_uninstall = json!({
        "binary": "gentle-shell", "source": "https://github.com/vendor/gentle-shell",
        "uninstall": [{ "os": "linux", "command": ["gentle-tools", "self-uninstall"] }]
    });
    assert!(
        problems(other_uninstall)
            .iter()
            .any(|problem| problem.path.ends_with("/uninstall/0/command")),
        "an uninstall starts only an allowlisted program"
    );
}

#[test]
fn update_source_accepts_valid_variants_and_rejects_malformed_ones() {
    let valid_cases = [
        (
            json!({ "kind": "npm", "package": "@anthropic-ai/claude-code" }),
            UpdateSource::Npm {
                package: "@anthropic-ai/claude-code".to_owned(),
            },
        ),
        (
            json!({ "kind": "npm", "package": "gentle-pi" }),
            UpdateSource::Npm {
                package: "gentle-pi".to_owned(),
            },
        ),
        (
            json!({ "kind": "github_release", "repo": "cli/cli", "tagPrefix": "v" }),
            UpdateSource::GithubRelease {
                repo: "cli/cli".to_owned(),
                tag_prefix: Some("v".to_owned()),
            },
        ),
        (
            json!({ "kind": "github_release", "repo": "git-for-windows/git", "tag_prefix": "v" }),
            UpdateSource::GithubRelease {
                repo: "git-for-windows/git".to_owned(),
                tag_prefix: Some("v".to_owned()),
            },
        ),
        (
            json!({ "kind": "github_release", "repo": "owner/repo" }),
            UpdateSource::GithubRelease {
                repo: "owner/repo".to_owned(),
                tag_prefix: None,
            },
        ),
        (
            json!({ "kind": "winget", "id": "OpenJS.NodeJS.LTS" }),
            UpdateSource::Winget {
                id: "OpenJS.NodeJS.LTS".to_owned(),
            },
        ),
        (json!({ "kind": "node_lts" }), UpdateSource::NodeLts),
    ];
    for (source, expected) in valid_cases {
        let cli = json!({
            "binary": "codex",
            "source": "https://vendor.example/x",
            "updateSource": source
        });
        let manifest: Manifest =
            parse(&serde_json::to_vec(&package(cli)).expect("json")).expect("shape");
        assert_eq!(validate(&manifest), Vec::new(), "{expected:?}");
        let parsed_cli = manifest.cli_of("codex").expect("cli");
        assert_eq!(parsed_cli.update_source.as_ref(), Some(&expected));
        assert!(declares_vendor_commands(parsed_cli));
    }

    let invalid_cases = [
        (
            json!({ "kind": "npm", "package": "" }),
            "/updateSource/package",
        ),
        (
            json!({ "kind": "npm", "package": "@scope/" }),
            "/updateSource/package",
        ),
        (
            json!({ "kind": "npm", "package": "../evil" }),
            "/updateSource/package",
        ),
        (
            json!({ "kind": "npm", "package": "pkg with space" }),
            "/updateSource/package",
        ),
        (
            json!({ "kind": "github_release", "repo": "no-slash" }),
            "/updateSource/repo",
        ),
        (
            json!({ "kind": "github_release", "repo": "a/b/c" }),
            "/updateSource/repo",
        ),
        (
            json!({ "kind": "github_release", "repo": "../repo" }),
            "/updateSource/repo",
        ),
        (
            json!({ "kind": "github_release", "repo": "cli/cli", "tagPrefix": "" }),
            "/updateSource/tagPrefix",
        ),
        (
            json!({ "kind": "github_release", "repo": "cli/cli", "tagPrefix": "v 1" }),
            "/updateSource/tagPrefix",
        ),
        (
            json!({ "kind": "winget", "id": "NoDot" }),
            "/updateSource/id",
        ),
        (
            json!({ "kind": "winget", "id": "Git..Git" }),
            "/updateSource/id",
        ),
    ];
    for (source, suffix) in invalid_cases {
        let cli = json!({
            "binary": "codex",
            "source": "https://vendor.example/x",
            "updateSource": source
        });
        let found = problems(cli);
        assert!(
            found.iter().any(|problem| problem.path.ends_with(suffix)),
            "expected error at {suffix}, got {found:?}"
        );
    }

    // Unknown updateSource kind is rejected at parse time.
    let unknown = json!({
        "binary": "codex",
        "source": "https://vendor.example/x",
        "updateSource": { "kind": "homebrew", "formula": "codex" }
    });
    assert!(parse(&serde_json::to_vec(&package(unknown)).expect("json")).is_err());
}

#[test]
fn agy_update_is_on_the_vendor_allowlist() {
    let argv = vec!["agy".to_owned(), "update".to_owned()];
    assert!(is_vendor_program(&argv));
    let cli = json!({
        "binary": "agy",
        "source": "https://antigravity.google/docs/getting-started?tab=cli",
        "update": [{ "os": "windows", "command": ["agy", "update"] }]
    });
    assert_eq!(problems(cli), Vec::new());
}
