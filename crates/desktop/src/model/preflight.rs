//! Startup preflight checks (PLAT-08): checks `git`, `gh`, `glab`, terminal shells (excluding WSL),
//! and agent CLIs once connected, producing both a structured [`PreflightReport`] and the Canvas [`PreflightNotice`].

use massorca_protocol::methods::agents::{AgentKind, PackageState};
use massorca_protocol::methods::service::{
    GitStatus as ServiceGitStatus, ToolInfo, ToolKind, ToolList, ToolState,
};

use super::git_availability::{GIT_TOOL, GitState, git_row_for};
use crate::service::Refusal;

const GH_TOOL: &str = "gh";
const GLAB_TOOL: &str = "glab";

/// State of a single tool check in [`PreflightReport`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckStatus {
    NotChecked,
    Present {
        version: Option<String>,
        path: Option<String>,
    },
    Missing,
    TooOld {
        version: String,
        required: String,
    },
    Unknown {
        reason: String,
    },
}

/// A named tool check (`git`, `gh`, `glab`, or a terminal shell).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCheck {
    pub id: String,
    pub status: CheckStatus,
}

/// An agent CLI check from `agent.kinds`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentCliCheck {
    pub id: String,
    pub name: String,
    pub detected: bool,
    pub enabled: bool,
    pub path: Option<String>,
}

/// Structured startup preflight status covering git, forge CLIs, shells, and agent CLIs (never WSL).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreflightReport {
    pub connected: bool,
    pub git: CheckStatus,
    pub gh: CheckStatus,
    pub glab: CheckStatus,
    pub shells: Vec<ToolCheck>,
    pub agent_clis: Vec<AgentCliCheck>,
    pub agent_clis_checked: bool,
}

impl PreflightReport {
    /// Whether git is usable or not yet reported missing/too old.
    pub fn git_ok(&self) -> bool {
        !matches!(self.git, CheckStatus::Missing | CheckStatus::TooOld { .. })
    }

    /// Whether at least one terminal shell was detected (or shells were not yet reported).
    pub fn has_shell(&self) -> bool {
        self.shells.is_empty()
            || self
                .shells
                .iter()
                .any(|shell| matches!(shell.status, CheckStatus::Present { .. }))
    }

    /// Whether at least one agent CLI was detected (or agent kinds were not yet answered).
    pub fn has_agent_cli(&self) -> bool {
        !self.agent_clis_checked || self.agent_clis.iter().any(|cli| cli.detected)
    }

    /// Whether at least one forge CLI (`gh` or `glab`) is installed.
    pub fn has_forge_cli(&self) -> bool {
        matches!(self.gh, CheckStatus::Present { .. })
            || matches!(self.glab, CheckStatus::Present { .. })
    }
}

/// A notice above the Canvas: title and actionable guidance when required startup tools are missing or outdated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreflightNotice {
    pub title: String,
    pub message: String,
}

/// Builds the full startup preflight report for this host (no WSL detection).
pub fn preflight_report(
    connected: bool,
    tools: Option<&ToolList>,
    answer: Option<&Result<Option<ServiceGitStatus>, Refusal>>,
    agent_kinds: &[AgentKind],
    agent_kinds_answered: bool,
) -> PreflightReport {
    if !connected {
        return PreflightReport {
            connected: false,
            git: CheckStatus::NotChecked,
            gh: CheckStatus::NotChecked,
            glab: CheckStatus::NotChecked,
            shells: Vec::new(),
            agent_clis: Vec::new(),
            agent_clis_checked: false,
        };
    }

    let git_row = git_row_for(tools, answer);
    let git_path = tools
        .and_then(|list| list.tools.iter().find(|tool| tool.id == GIT_TOOL))
        .and_then(|tool| tool.path.clone());
    let git = match git_row.state {
        GitState::NotChecked => CheckStatus::NotChecked,
        GitState::Present { version } => CheckStatus::Present {
            version: (!version.is_empty()).then_some(version),
            path: git_path,
        },
        GitState::Missing => CheckStatus::Missing,
        GitState::TooOld { version, required } => CheckStatus::TooOld { version, required },
        GitState::Unknown { reason } => CheckStatus::Unknown { reason },
        GitState::Unreported => CheckStatus::Unknown {
            reason: "the service does not report Git".to_owned(),
        },
    };

    let gh = tool_status(tools, GH_TOOL);
    let glab = tool_status(tools, GLAB_TOOL);
    let shells = tools
        .map(|list| {
            list.tools
                .iter()
                .filter(|tool| tool.kind == ToolKind::Shell && !is_wsl_id(&tool.id))
                .map(|tool| ToolCheck {
                    id: tool.id.clone(),
                    status: status_of_tool(tool),
                })
                .collect()
        })
        .unwrap_or_default();

    let agent_clis = if agent_kinds_answered {
        agent_kinds
            .iter()
            .map(|kind| AgentCliCheck {
                id: kind.id.clone(),
                name: kind.name.clone(),
                detected: kind.detected && kind.problems.is_empty(),
                enabled: kind.package.state == PackageState::Enabled,
                path: kind.program_path.clone(),
            })
            .collect()
    } else {
        Vec::new()
    };

    PreflightReport {
        connected: true,
        git,
        gh,
        glab,
        shells,
        agent_clis,
        agent_clis_checked: agent_kinds_answered,
    }
}

/// The Canvas notice for this host while connected, checking `git`, `gh`, `glab`, shells, and agent CLIs.
pub fn preflight_notice_for(
    connected: bool,
    tools: Option<&ToolList>,
    answer: Option<&Result<Option<ServiceGitStatus>, Refusal>>,
    agent_kinds: &[AgentKind],
    agent_kinds_answered: bool,
) -> Option<PreflightNotice> {
    if !connected {
        return None;
    }
    let report = preflight_report(connected, tools, answer, agent_kinds, agent_kinds_answered);
    let row = git_row_for(tools, answer);
    let git_issue = matches!(row.state, GitState::Missing | GitState::TooOld { .. });
    let agent_issue = !report.has_agent_cli();
    let shell_issue = !report.has_shell();

    if git_issue {
        let mut message = row.detail;
        if agent_issue {
            message.push_str(" No supported agent CLI was found.");
        }
        if shell_issue {
            message.push_str(" No supported terminal shell was found.");
        }
        return Some(PreflightNotice {
            title: row.word,
            message,
        });
    }

    if agent_issue {
        let mut message = "No supported agent CLI was found on this host. Install an agent CLI such as Claude, Codex, Antigravity, or Gentle Shell, then restart MassOrca to check again.".to_owned();
        if shell_issue {
            message.push_str(" No supported terminal shell was found.");
        }
        return Some(PreflightNotice {
            title: "No agent CLI found".to_owned(),
            message,
        });
    }

    if shell_issue {
        let message = if cfg!(windows) {
            "No supported terminal shell was found on this host. Install PowerShell or Git Bash, then restart MassOrca to check again."
        } else {
            "No supported terminal shell was found on this host. Install bash, zsh, sh, or pwsh, then restart MassOrca to check again."
        };
        return Some(PreflightNotice {
            title: "No terminal shell found".to_owned(),
            message: message.to_owned(),
        });
    }

    None
}

/// The notice for this computer's git while connected (compatibility wrapper over [`preflight_notice_for`]).
pub fn preflight_notice(
    connected: bool,
    tools: Option<&ToolList>,
    answer: Option<&Result<Option<ServiceGitStatus>, Refusal>>,
) -> Option<PreflightNotice> {
    preflight_notice_for(connected, tools, answer, &[], false)
}

fn tool_status(tools: Option<&ToolList>, id: &str) -> CheckStatus {
    let Some(tool) = tools.and_then(|list| list.tools.iter().find(|tool| tool.id == id)) else {
        return CheckStatus::NotChecked;
    };
    status_of_tool(tool)
}

fn status_of_tool(tool: &ToolInfo) -> CheckStatus {
    match tool.state {
        ToolState::Present => CheckStatus::Present {
            version: tool.version.clone(),
            path: tool.path.clone(),
        },
        ToolState::Missing => CheckStatus::Missing,
        ToolState::TooOld => CheckStatus::TooOld {
            version: tool.version.clone().unwrap_or_default(),
            required: String::new(),
        },
        ToolState::Unknown => CheckStatus::Unknown {
            reason: format!("the service could not verify {}", tool.id),
        },
        ToolState::Other => CheckStatus::Unknown {
            reason: format!("unknown state for {}", tool.id),
        },
    }
}

fn is_wsl_id(id: &str) -> bool {
    id.to_ascii_lowercase().contains("wsl")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{DataSource, SampleDataSource};
    use crate::model::git_availability::git_row;
    use crate::model::shell_state::ShellModel;
    use crate::service::fixtures::agent_kind;
    use massorca_protocol::methods::agents::PackageState;
    use massorca_protocol::methods::service::{ToolInfo, ToolKind, ToolState};

    fn missing() -> PreflightNotice {
        PreflightNotice {
            title: "Not installed".to_owned(),
            message: "Install Git, then restart MassOrca to check again.".to_owned(),
        }
    }

    fn too_old() -> PreflightNotice {
        PreflightNotice {
            title: "Too old".to_owned(),
            message: "Upgrade Git, then restart MassOrca to check again.".to_owned(),
        }
    }

    fn with_notice(notice: Option<PreflightNotice>) -> ShellModel {
        let mut snapshot = SampleDataSource.snapshot();
        snapshot.preflight = notice;
        ShellModel::new(snapshot, 1440.0)
    }

    fn tool(id: &str, kind: ToolKind, state: ToolState, version: Option<&str>) -> ToolInfo {
        ToolInfo {
            id: id.to_owned(),
            kind,
            state,
            version: version.map(str::to_owned),
            path: (state != ToolState::Missing).then(|| format!("/bin/{id}")),
        }
    }

    #[test]
    fn a_missing_git_reaches_the_canvas_with_the_settings_row_words() {
        let answer = Ok(Some(ServiceGitStatus::Missing));
        let notice = preflight_notice(true, None, Some(&answer)).expect("a notice");
        let row = git_row(Some(&answer));
        assert_eq!(notice.title, row.word);
        assert_eq!(notice.message, row.detail);
        assert_eq!(notice.title, "Not installed");
        assert!(
            notice.message.contains("restart MassOrca"),
            "{}",
            notice.message
        );
    }

    #[test]
    fn a_too_old_git_names_both_versions() {
        let answer = Ok(Some(ServiceGitStatus::TooOld {
            version: "2.20.1".to_owned(),
            required: "2.25.0".to_owned(),
        }));
        let notice = preflight_notice(true, None, Some(&answer)).expect("a notice");
        assert_eq!(notice.title, "Too old");
        assert!(notice.message.contains("2.20.1"), "{}", notice.message);
        assert!(notice.message.contains("2.25.0"), "{}", notice.message);
        assert!(
            notice.message.contains("restart MassOrca"),
            "{}",
            notice.message
        );
    }

    #[test]
    fn the_git_tool_decides_the_notice_over_an_older_report() {
        let tools = ToolList {
            tools: vec![tool(GIT_TOOL, ToolKind::Vcs, ToolState::Missing, None)],
        };
        let present = Ok(Some(ServiceGitStatus::Present {
            version: "2.49.0".to_owned(),
        }));
        let notice = preflight_notice(true, Some(&tools), Some(&present)).expect("a notice");
        assert_eq!(notice.title, "Not installed");
    }

    #[test]
    fn present_unknown_unreported_refused_and_unanswered_git_draw_no_notice() {
        let present = Ok(Some(ServiceGitStatus::Present {
            version: "2.49.0".to_owned(),
        }));
        let unknown = Ok(Some(ServiceGitStatus::Unknown {
            reason: "timed out".to_owned(),
        }));
        let refused = Err(Refusal::unavailable("the service went away"));
        assert_eq!(preflight_notice(true, None, Some(&present)), None);
        assert_eq!(preflight_notice(true, None, Some(&unknown)), None);
        assert_eq!(
            preflight_notice(true, None, Some(&Ok(None))),
            None,
            "unreported"
        );
        assert_eq!(
            preflight_notice(true, None, Some(&refused)),
            None,
            "refused"
        );
        assert_eq!(preflight_notice(true, None, None), None, "not checked yet");
    }

    #[test]
    fn nothing_is_named_while_the_link_is_down() {
        let answer = Ok(Some(ServiceGitStatus::Missing));
        assert_eq!(preflight_notice(false, None, Some(&answer)), None);
        let report = preflight_report(false, None, Some(&answer), &[], true);
        assert!(!report.connected);
        assert_eq!(report.git, CheckStatus::NotChecked);
    }

    #[test]
    fn report_tracks_git_gh_glab_shells_and_agent_clis_without_wsl() {
        let tools = ToolList {
            tools: vec![
                tool("git", ToolKind::Vcs, ToolState::Present, Some("2.49.0")),
                tool("gh", ToolKind::Forge, ToolState::Present, Some("2.65.0")),
                tool("glab", ToolKind::Forge, ToolState::Missing, None),
                tool("pwsh", ToolKind::Shell, ToolState::Missing, None),
                tool("git-bash", ToolKind::Shell, ToolState::Present, None),
                tool("wsl", ToolKind::Shell, ToolState::Missing, None),
            ],
        };
        let mut missing_codex = agent_kind("codex", "Codex", PackageState::Enabled);
        missing_codex.detected = false;
        let claude = agent_kind("claude", "Claude", PackageState::Enabled);

        let report = preflight_report(true, Some(&tools), None, &[claude, missing_codex], true);

        assert!(report.git_ok());
        assert!(report.has_forge_cli());
        assert!(matches!(report.gh, CheckStatus::Present { .. }));
        assert_eq!(report.glab, CheckStatus::Missing);
        assert!(report.has_shell());
        assert_eq!(report.shells.len(), 2, "wsl is excluded");
        assert!(report.shells.iter().all(|s| !s.id.contains("wsl")));
        assert!(report.has_agent_cli());
        assert_eq!(report.agent_clis.len(), 2);
        assert_eq!(
            preflight_notice_for(
                true,
                Some(&tools),
                None,
                &[agent_kind("claude", "Claude", PackageState::Enabled)],
                true
            ),
            None
        );
    }

    #[test]
    fn missing_all_agent_clis_or_all_shells_produces_a_startup_notice() {
        let tools_with_shell = ToolList {
            tools: vec![
                tool("git", ToolKind::Vcs, ToolState::Present, Some("2.49.0")),
                tool("gh", ToolKind::Forge, ToolState::Missing, None),
                tool("glab", ToolKind::Forge, ToolState::Missing, None),
                tool("pwsh", ToolKind::Shell, ToolState::Present, None),
            ],
        };
        let mut missing_claude = agent_kind("claude", "Claude", PackageState::Enabled);
        missing_claude.detected = false;
        let agent_notice =
            preflight_notice_for(true, Some(&tools_with_shell), None, &[missing_claude], true)
                .expect("missing agent CLI notice");
        assert_eq!(agent_notice.title, "No agent CLI found");
        assert!(agent_notice.message.contains("agent CLI"));

        let tools_no_shell = ToolList {
            tools: vec![
                tool("git", ToolKind::Vcs, ToolState::Present, Some("2.49.0")),
                tool("pwsh", ToolKind::Shell, ToolState::Missing, None),
                tool("git-bash", ToolKind::Shell, ToolState::Missing, None),
            ],
        };
        let shell_notice = preflight_notice_for(
            true,
            Some(&tools_no_shell),
            None,
            &[agent_kind("claude", "Claude", PackageState::Enabled)],
            true,
        )
        .expect("missing shell notice");
        assert_eq!(shell_notice.title, "No terminal shell found");
        assert!(shell_notice.message.contains("terminal shell"));
    }

    #[test]
    fn a_dismissed_notice_stays_hidden_until_the_service_reports_a_different_problem() {
        let mut model = with_notice(Some(missing()));
        assert_eq!(model.preflight(), Some(&missing()));
        model.dismiss_preflight();
        assert_eq!(model.preflight(), None, "dismissed");

        let mut snapshot = SampleDataSource.snapshot();
        snapshot.preflight = Some(missing());
        model.set_snapshot(snapshot);
        assert_eq!(
            model.preflight(),
            None,
            "the same problem on a later snapshot"
        );

        let mut snapshot = SampleDataSource.snapshot();
        snapshot.preflight = Some(too_old());
        model.set_snapshot(snapshot);
        assert_eq!(model.preflight(), Some(&too_old()), "a different problem");
    }

    #[test]
    fn a_fixed_git_clears_the_notice_and_a_later_problem_shows_again() {
        let mut model = with_notice(Some(missing()));
        model.dismiss_preflight();
        model.set_snapshot(SampleDataSource.snapshot());
        assert_eq!(model.preflight(), None, "fixed");

        let mut snapshot = SampleDataSource.snapshot();
        snapshot.preflight = Some(missing());
        model.set_snapshot(snapshot);
        assert_eq!(model.preflight(), Some(&missing()), "broken again");
    }
}
