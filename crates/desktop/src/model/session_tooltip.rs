//! What a session row's tooltip says (SidebarRow, "Session row tooltip", A101): the full title, the agent and model, the
//! branch or folder, and the last activity in words. Free of GPUI, so the rules test without a window.

use super::shell::{AgentState, SessionRow};
use super::usage::ago_text;

/// Where a session runs: its branch, or the path of a folder session, which has no branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionPlace {
    Branch(String),
    Folder(String),
}

/// A session row's tooltip before it is worded: what the service sent for the session and when it was last active.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionTooltip {
    pub title: String,
    /// The agent's name; empty when none is known.
    pub agent_name: String,
    /// The model's label; None when the service sent none.
    pub model_label: Option<String>,
    pub place: Option<SessionPlace>,
    /// The paired remote host name; None for local sessions on This PC.
    pub host: Option<String>,
    pub running: bool,
    /// When the agent last reported activity, in ms since the Unix epoch; None before its first report.
    pub last_activity_ms: Option<i64>,
}

impl SessionTooltip {
    /// Attaches the remote host name shown in the session hover tooltip.
    pub fn with_host(mut self, host: Option<String>) -> Self {
        self.host = host;
        self
    }
}

/// The tooltip facts of a session row.
pub fn session_tooltip(row: &SessionRow) -> SessionTooltip {
    SessionTooltip {
        title: row.title.clone(),
        agent_name: row.agent_name.clone(),
        model_label: row.model_label.clone(),
        place: row
            .branch
            .clone()
            .map(SessionPlace::Branch)
            .or_else(|| row.path.clone().map(SessionPlace::Folder)),
        host: None,
        running: row.state == AgentState::Running,
        last_activity_ms: row.last_activity_ms,
    }
}

/// The tone a tooltip line is drawn in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TooltipTone {
    Primary,
    Secondary,
    Tertiary,
}

/// One line of a session tooltip: its words, its tone, and whether it is set in mono (a branch or a path).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TooltipText {
    pub text: String,
    pub tone: TooltipTone,
    pub mono: bool,
}

/// The lines of a session tooltip at `now_ms`, in order: the title; the agent and model; the branch or folder path; the
/// last activity in words, "Running now" or "Active 12 min ago". A line whose value the service did not send is left out.
pub fn session_tooltip_lines(tooltip: &SessionTooltip, now_ms: i64) -> Vec<TooltipText> {
    let mut lines = vec![TooltipText {
        text: tooltip.title.clone(),
        tone: TooltipTone::Primary,
        mono: false,
    }];
    let agent = match (tooltip.agent_name.is_empty(), &tooltip.model_label) {
        (false, Some(model)) => Some(format!("{} · {model}", tooltip.agent_name)),
        (false, None) => Some(tooltip.agent_name.clone()),
        (true, Some(model)) => Some(model.clone()),
        (true, None) => None,
    };
    lines.extend(agent.map(|text| TooltipText {
        text,
        tone: TooltipTone::Secondary,
        mono: false,
    }));
    if let Some(place) = &tooltip.place {
        let text = match place {
            SessionPlace::Branch(branch) => branch.clone(),
            SessionPlace::Folder(path) => path.clone(),
        };
        lines.push(TooltipText {
            text,
            tone: TooltipTone::Secondary,
            mono: true,
        });
    }
    if let Some(host) = tooltip
        .host
        .as_deref()
        .map(str::trim)
        .filter(|host| !host.is_empty())
    {
        lines.push(TooltipText {
            text: format!("Host: {host}"),
            tone: TooltipTone::Secondary,
            mono: false,
        });
    }
    let activity = if tooltip.running {
        Some("Running now".to_owned())
    } else {
        tooltip
            .last_activity_ms
            .map(|at| format!("Active {}", ago_text(now_ms - at)))
    };
    lines.extend(activity.map(|text| TooltipText {
        text,
        tone: TooltipTone::Tertiary,
        mono: false,
    }));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE_MS: i64 = 60_000;

    fn tooltip() -> SessionTooltip {
        SessionTooltip {
            title: "Feed endpoints".into(),
            agent_name: "Claude".into(),
            model_label: Some("Opus 5.5".into()),
            place: Some(SessionPlace::Branch("feat/feed".into())),
            host: None,
            running: false,
            last_activity_ms: Some(0),
        }
    }

    fn texts(lines: &[TooltipText]) -> Vec<&str> {
        lines.iter().map(|line| line.text.as_str()).collect()
    }

    #[test]
    fn the_title_agent_model_branch_and_activity_are_four_lines_in_order() {
        let lines = session_tooltip_lines(&tooltip(), 12 * MINUTE_MS);
        assert_eq!(
            texts(&lines),
            [
                "Feed endpoints",
                "Claude · Opus 5.5",
                "feat/feed",
                "Active 12 min ago"
            ]
        );
        assert_eq!(lines[0].tone, TooltipTone::Primary);
        assert_eq!(lines[1].tone, TooltipTone::Secondary);
        assert!(lines[2].mono, "the branch is set in mono");
        assert_eq!(lines[3].tone, TooltipTone::Tertiary);
    }

    #[test]
    fn a_running_session_says_running_now_in_place_of_its_activity() {
        let running = SessionTooltip {
            running: true,
            ..tooltip()
        };
        let lines = session_tooltip_lines(&running, 12 * MINUTE_MS);
        assert_eq!(
            lines.last().map(|line| line.text.as_str()),
            Some("Running now")
        );
    }

    #[test]
    fn a_folder_session_shows_its_path_in_mono_in_place_of_a_branch() {
        let folder = SessionTooltip {
            place: Some(SessionPlace::Folder("D:/notes".into())),
            ..tooltip()
        };
        let lines = session_tooltip_lines(&folder, 0);
        assert!(
            lines
                .iter()
                .any(|line| line.text == "D:/notes" && line.mono)
        );
        assert!(!lines.iter().any(|line| line.text == "feat/feed"));
    }

    #[test]
    fn a_line_the_service_did_not_send_is_left_out() {
        let bare = SessionTooltip {
            model_label: None,
            place: None,
            last_activity_ms: None,
            ..tooltip()
        };
        assert_eq!(
            texts(&session_tooltip_lines(&bare, 0)),
            ["Feed endpoints", "Claude"]
        );
        let unnamed = SessionTooltip {
            agent_name: String::new(),
            model_label: None,
            ..tooltip()
        };
        assert_eq!(
            texts(&session_tooltip_lines(&unnamed, 12 * MINUTE_MS)),
            ["Feed endpoints", "feat/feed", "Active 12 min ago"]
        );
    }

    #[test]
    fn a_model_without_an_agent_name_is_still_shown() {
        let model_only = SessionTooltip {
            agent_name: String::new(),
            ..tooltip()
        };
        let lines = session_tooltip_lines(&model_only, 0);
        assert_eq!(lines[1].text, "Opus 5.5");
    }

    #[test]
    fn a_remote_session_includes_its_host_name_in_the_tooltip() {
        let remote = SessionTooltip {
            host: Some("gpu-box".into()),
            ..tooltip()
        };
        let lines = session_tooltip_lines(&remote, 12 * MINUTE_MS);
        assert_eq!(
            texts(&lines),
            [
                "Feed endpoints",
                "Claude · Opus 5.5",
                "feat/feed",
                "Host: gpu-box",
                "Active 12 min ago"
            ]
        );
        assert_eq!(lines[3].tone, TooltipTone::Secondary);
        assert!(!lines[3].mono);
    }
}
