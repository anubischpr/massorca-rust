//! The tools the service looks for on its own host, besides git (which core-git reports).

use massorca_protocol::methods::service::ToolKind;

use crate::probe::ToolSpec;

/// The forge CLIs and shells the service probes. WSL is never probed: no WSL command runs from the service.
/// On Windows `bash` is left out because `bash.exe` on `PATH` is usually WSL's launcher; `git-bash` is probed
/// through Git for Windows instead.
pub fn host_tool_specs() -> Vec<ToolSpec> {
    let mut specs = vec![
        ToolSpec {
            id: "gh",
            kind: ToolKind::Forge,
            program: "gh",
            version_args: Some(&["--version"]),
        },
        ToolSpec {
            id: "glab",
            kind: ToolKind::Forge,
            program: "glab",
            version_args: Some(&["--version"]),
        },
        shell("pwsh"),
    ];
    if cfg!(windows) {
        specs.push(shell("powershell"));
        specs.push(shell("git-bash"));
    } else {
        specs.extend(["bash", "zsh", "sh"].map(shell));
    }
    specs
}

/// Official installation documentation URL for a built-in agent CLI (AG-02).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentInstallDoc {
    pub agent_id: &'static str,
    pub url: &'static str,
}

/// Official installation documentation links per built-in agent adapter.
pub const AGENT_INSTALL_DOCS: &[AgentInstallDoc] = &[
    AgentInstallDoc {
        agent_id: "claude",
        url: "https://code.claude.com/docs/en/setup",
    },
    AgentInstallDoc {
        agent_id: "codex",
        url: "https://github.com/openai/codex",
    },
    AgentInstallDoc {
        agent_id: "antigravity",
        url: "https://antigravity.google/docs/getting-started?tab=cli",
    },
    AgentInstallDoc {
        agent_id: "gentle-shell",
        url: "https://github.com/Gentleman-Programming/gentle-shell/blob/main/docs/readme-reference.md",
    },
];

/// Returns the installation documentation URL for `agent_id`, if known.
pub fn agent_install_docs(agent_id: &str) -> Option<&'static str> {
    AGENT_INSTALL_DOCS
        .iter()
        .find(|entry| entry.agent_id == agent_id)
        .map(|entry| entry.url)
}

/// A shell is found on the `PATH` and never started, so no version is read.
fn shell(name: &'static str) -> ToolSpec {
    ToolSpec {
        id: name,
        kind: ToolKind::Shell,
        program: name,
        version_args: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_tool_specs_exclude_wsl_and_bash_on_windows() {
        let specs = host_tool_specs();
        assert!(specs.iter().any(|spec| spec.id == "gh"));
        assert!(specs.iter().any(|spec| spec.id == "glab"));
        assert!(specs.iter().any(|spec| spec.id == "pwsh"));
        assert!(!specs.iter().any(|spec| spec.id == "wsl"));
        if cfg!(windows) {
            assert!(specs.iter().any(|spec| spec.id == "powershell"));
            assert!(specs.iter().any(|spec| spec.id == "git-bash"));
            assert!(!specs.iter().any(|spec| spec.id == "bash"));
        } else {
            assert!(specs.iter().any(|spec| spec.id == "bash"));
            assert!(!specs.iter().any(|spec| spec.id == "git-bash"));
        }
    }

    #[test]
    fn built_in_agents_have_install_docs_urls() {
        assert_eq!(
            agent_install_docs("claude"),
            Some("https://code.claude.com/docs/en/setup")
        );
        assert_eq!(
            agent_install_docs("codex"),
            Some("https://github.com/openai/codex")
        );
        assert_eq!(
            agent_install_docs("antigravity"),
            Some("https://antigravity.google/docs/getting-started?tab=cli")
        );
        assert_eq!(
            agent_install_docs("gentle-shell"),
            Some(
                "https://github.com/Gentleman-Programming/gentle-shell/blob/main/docs/readme-reference.md"
            )
        );
        assert_eq!(agent_install_docs("unknown"), None);
    }
}
