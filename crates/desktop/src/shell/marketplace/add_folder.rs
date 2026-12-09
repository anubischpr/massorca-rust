//! The Add extension dialog: accepts either a local Folder on This computer or an HTTPS GitHub / Git repository
//! URL (`extension.json` extension package or one or more `SKILL.md` skills).

use std::net::IpAddr;

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Entity, WeakEntity, div, px};
use massorca_protocol::methods::extensions::GitInspectResult;
use massorca_ui::components::dialog::Dialog;
use massorca_ui::components::segmented_control::{Segment, SegmentedControl};
use massorca_ui::components::text_field::TextField;
use massorca_ui::tokens::{SPACE_3, TYPE_BODY_SM};
use massorca_ui::{ActiveTheme, TextStyled};

use super::InstallReview;
use super::git_skills_review;
use crate::model::marketplace::HostTarget;
use crate::shell::Shell;
use crate::shell::path_field::{PickKind, path_field};

/// Said when Review is pressed with no folder.
const NO_FOLDER: &str = "Enter the folder that holds the package.";
/// Said for a folder that is not a full path: the service would read a relative one from its own folder.
const NOT_FULL_PATH: &str = "Enter the full path of the folder, such as C:/Users/me/kit.";
/// Said when a paired host is picked: the folder is read on This computer only.
const NOT_THIS_COMPUTER: &str = "Pick This computer to add a package from a folder on it.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::shell) enum AddSourceMode {
    #[default]
    Folder,
    GitHubUrl,
}

/// The Add extension dialog while it is open: source selector, folder/URL fields, loading state and validation error.
#[derive(Debug)]
pub(in crate::shell) struct AddFolderDialog {
    mode: AddSourceMode,
    field: Entity<TextField>,
    url_field: Entity<TextField>,
    request_seq: u64,
    sending: bool,
    error: Option<String>,
}

impl AddFolderDialog {
    #[cfg(test)]
    pub(in crate::shell) fn field(&self) -> &Entity<TextField> {
        &self.field
    }

    #[cfg(test)]
    pub(in crate::shell) fn url_field(&self) -> &Entity<TextField> {
        &self.url_field
    }

    #[cfg(test)]
    pub(in crate::shell) fn mode(&self) -> AddSourceMode {
        self.mode
    }
}

/// The `dir:` source of a folder on This computer, or why that folder cannot be reviewed.
fn folder_source(path: &str, on_this_computer: bool) -> Result<String, &'static str> {
    if !on_this_computer {
        return Err(NOT_THIS_COMPUTER);
    }
    let path = path.trim();
    if path.is_empty() {
        return Err(NO_FOLDER);
    }
    if !std::path::Path::new(path).is_absolute() {
        return Err(NOT_FULL_PATH);
    }
    Ok(format!("dir:{path}"))
}

fn looks_like_git_url(input: &str) -> bool {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("ssh://")
        || lower.starts_with("git://")
        || lower.starts_with("file://")
        || lower.starts_with("ext::")
        || lower.starts_with("github.com/")
        || lower.starts_with("git@")
}

fn normalize_github_input(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.len() >= "github.com/".len()
        && trimmed[.."github.com/".len()].eq_ignore_ascii_case("github.com/")
    {
        format!("https://{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

fn validate_git_url(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter a GitHub or HTTPS Git repository URL.");
    }
    if trimmed.starts_with('-')
        || trimmed
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '@' | '?' | '#'))
    {
        return Err("Invalid repository URL: unsafe or disallowed characters.");
    }
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return Err("Only https:// GitHub or Git repository URLs are supported.");
    };
    let Some((host_raw, path_raw)) = rest.split_once('/') else {
        return Err("Enter a full repository URL such as https://github.com/owner/repo.");
    };
    let host = host_raw.to_ascii_lowercase();
    if host.is_empty()
        || host.contains(':')
        || host.contains('[')
        || host.contains(']')
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<IpAddr>().is_ok()
        || !host.contains('.')
        || host.starts_with('.')
        || host.ends_with('.')
        || host.starts_with('-')
        || host.ends_with('-')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err("Repository host is not allowed.");
    }
    let trimmed_path = path_raw.trim_end_matches('/');
    let segments: Vec<&str> = trimmed_path.split('/').collect();
    if segments.len() < 2
        || segments.iter().any(|seg| {
            seg.is_empty()
                || *seg == "."
                || *seg == ".."
                || !seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
    {
        return Err("Enter a valid repository path such as https://github.com/owner/repo.");
    }
    Ok(format!("https://{host}/{trimmed_path}"))
}

impl Shell {
    fn open_add_extension_with_mode(&mut self, mode: AddSourceMode, cx: &mut Context<Self>) {
        let field = cx.new(|cx| {
            TextField::new(cx)
                .label("Folder")
                .placeholder("Full path of the folder that holds the package")
                .mono()
        });
        let url_field = cx.new(|cx| {
            TextField::new(cx)
                .label("GitHub URL")
                .placeholder("https://github.com/owner/repo")
                .mono()
        });
        self.marketplace_add = Some(AddFolderDialog {
            mode,
            field,
            url_field,
            request_seq: 0,
            sending: false,
            error: None,
        });
        cx.notify();
    }

    /// Opens the Add extension dialog defaulting to a local folder.
    pub(super) fn open_add_extension(&mut self, cx: &mut Context<Self>) {
        self.open_add_extension_with_mode(AddSourceMode::Folder, cx);
    }

    /// Opens the Add extension dialog pre-selected to GitHub URL mode.
    pub(super) fn open_add_extension_git(&mut self, cx: &mut Context<Self>) {
        self.open_add_extension_with_mode(AddSourceMode::GitHubUrl, cx);
    }

    pub(super) fn set_add_extension_mode(&mut self, mode: AddSourceMode, cx: &mut Context<Self>) {
        if let Some(dialog) = self.marketplace_add.as_mut()
            && !dialog.sending
        {
            dialog.mode = mode;
            dialog.error = None;
            cx.notify();
        }
    }

    pub(super) fn close_add_extension(&mut self, cx: &mut Context<Self>) {
        self.marketplace_add = None;
        cx.notify();
    }

    /// Reviews the entered folder or GitHub URL; nothing installs until the review screen is confirmed.
    pub(super) fn submit_add_extension(&mut self, cx: &mut Context<Self>) {
        let Some((mode, folder_text, url_text, sending)) =
            self.marketplace_add.as_ref().map(|dialog| {
                (
                    dialog.mode,
                    dialog.field.read(cx).text().to_owned(),
                    dialog.url_field.read(cx).text().to_owned(),
                    dialog.sending,
                )
            })
        else {
            return;
        };
        if sending {
            return;
        }

        // Auto-detect Git/GitHub URLs entered into the Folder field so either input path works cleanly.
        let use_git = mode == AddSourceMode::GitHubUrl || looks_like_git_url(&folder_text);
        if !use_git {
            let on_this_computer = matches!(self.marketplace_pick.target(), HostTarget::Local);
            match folder_source(&folder_text, on_this_computer) {
                Ok(source) => {
                    self.marketplace_add = None;
                    self.open_package_review(source, cx);
                }
                Err(reason) => {
                    if let Some(dialog) = self.marketplace_add.as_mut() {
                        dialog.error = Some(reason.to_owned());
                    }
                    cx.notify();
                }
            }
            return;
        }

        let raw_url = if mode == AddSourceMode::GitHubUrl {
            url_text
        } else {
            folder_text
        };
        let normalized = normalize_github_input(&raw_url);
        let url = match validate_git_url(&normalized) {
            Ok(url) => url,
            Err(reason) => {
                if let Some(dialog) = self.marketplace_add.as_mut() {
                    dialog.error = Some(reason.to_owned());
                }
                cx.notify();
                return;
            }
        };
        let Some(service) = self.service.clone() else {
            if let Some(dialog) = self.marketplace_add.as_mut() {
                dialog.error = Some("The service is not connected.".to_owned());
            }
            cx.notify();
            return;
        };
        let seq = {
            let Some(dialog) = self.marketplace_add.as_mut() else {
                return;
            };
            dialog.request_seq += 1;
            dialog.sending = true;
            dialog.error = None;
            dialog.request_seq
        };
        cx.notify();

        let cancel_service = service.clone();
        cx.spawn(async move |this, cx| {
            let result = service.git_inspect_extension(url).await;
            let _ = this.update(cx, |shell, cx| {
                let matching = shell
                    .marketplace_add
                    .as_ref()
                    .is_some_and(|dialog| dialog.request_seq == seq);
                if !matching {
                    if let Ok(outcome) = result {
                        let staging_id = match outcome {
                            GitInspectResult::Extension { staging_id, .. }
                            | GitInspectResult::Skills { staging_id, .. } => staging_id,
                        };
                        cx.spawn(async move |_, _| {
                            let _ = cancel_service.git_cancel_extension(staging_id).await;
                        })
                        .detach();
                    }
                    return;
                }

                match result {
                    Ok(GitInspectResult::Extension {
                        staging_id,
                        url,
                        review,
                    }) => {
                        shell.marketplace_add = None;
                        shell.marketplace_review = Some(InstallReview {
                            item: None,
                            source: url,
                            review: Some(*review),
                            run_installer: false,
                            details_open: false,
                            sending: false,
                            error: None,
                            program: None,
                            update: None,
                            reinstall: None,
                            reinstalling: false,
                            staging_id: Some(staging_id),
                        });
                    }
                    Ok(GitInspectResult::Skills {
                        staging_id,
                        url,
                        skills,
                        detected_agents,
                    }) => {
                        shell.marketplace_add = None;
                        git_skills_review::open(staging_id, url, skills, detected_agents, cx);
                    }
                    Err(refusal) => {
                        if let Some(dialog) = shell.marketplace_add.as_mut() {
                            dialog.sending = false;
                            dialog.error = Some(refusal.sentence());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// The Add extension dialog, if it is open.
pub(super) fn dialog(shell: &Shell, weak: &WeakEntity<Shell>, cx: &App) -> Option<AnyElement> {
    let add = shell.marketplace_add.as_ref()?;
    let theme = *cx.theme();
    let (submit, dismiss, switch) = (weak.clone(), weak.clone(), weak.clone());
    let selected = match add.mode {
        AddSourceMode::Folder => 0,
        AddSourceMode::GitHubUrl => 1,
    };

    let mode_picker = SegmentedControl::new(
        "marketplace-add-source-mode",
        "Extension source",
        vec![Segment::text("Folder"), Segment::text("GitHub URL")],
    )
    .selected(selected)
    .disabled(add.sending)
    .on_change(move |index, _, cx| {
        let mode = if index == 1 {
            AddSourceMode::GitHubUrl
        } else {
            AddSourceMode::Folder
        };
        let _ = switch.update(cx, |shell, cx| shell.set_add_extension_mode(mode, cx));
    });

    let source_body = match add.mode {
        AddSourceMode::Folder => div()
            .flex()
            .flex_col()
            .gap(px(SPACE_3))
            .child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(theme.palette.text.secondary)
                    .child(
                        "Adds a package from a folder on this computer, or paste a GitHub URL to inspect extensions or skills.",
                    ),
            )
            .child(path_field(
                "marketplace-add-browse",
                "marketplace-add-field",
                weak.clone(),
                &add.field,
                PickKind::Folder,
                matches!(shell.marketplace_pick.target(), HostTarget::Local),
                !add.sending,
            )),
        AddSourceMode::GitHubUrl => div()
            .flex()
            .flex_col()
            .gap(px(SPACE_3))
            .child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(theme.palette.text.secondary)
                    .child(
                        "Clones a public HTTPS GitHub or Git repository into a temporary folder to inspect its extension manifest or skills. Nothing installs until you confirm.",
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "marketplace-add-url-field".to_owned())
                    .child(add.url_field.clone()),
            ),
    };

    let mut dialog = Dialog::new("marketplace-add-extension-dialog", "Add extension")
        .open(true)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(SPACE_3))
                .child(mode_picker)
                .child(source_body),
        )
        .action(if add.sending {
            "Inspecting..."
        } else {
            "Review"
        })
        .cancel_label("Cancel")
        .busy(add.sending)
        .action_disabled(add.sending)
        .on_action(move |_, cx| {
            let _ = submit.update(cx, |shell, cx| shell.submit_add_extension(cx));
        })
        .on_dismiss(move |_, cx| {
            let _ = dismiss.update(cx, |shell, cx| shell.close_add_extension(cx));
        });
    if let Some(error) = &add.error {
        dialog = dialog.error(error.clone());
    }
    Some(dialog.into_any_element())
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use massorca_protocol::methods::extensions::{
        ExtensionInstalled, ExtensionReview, GitInspectResult, GitSkillCandidate, SourceKind,
        SourceRef,
    };
    use massorca_protocol::methods::skill_placement::{
        AgentPlacement, PlacementAgent, PlacementState, PlacementTopology, SkillPlacementResult,
    };

    use super::{AddSourceMode, folder_source, validate_git_url};
    use crate::service::{Command, ExtensionCommand};
    use crate::shell::marketplace::extension_tests::review;
    use crate::shell::marketplace::git_skills_review;
    use crate::shell::service_tests::{click, draw, rig};

    /// A full path on the platform the test runs on.
    fn full_path() -> &'static str {
        if cfg!(windows) {
            "C:/Users/me/kit"
        } else {
            "/Users/me/kit"
        }
    }

    fn git_extension_review(url: &str) -> ExtensionReview {
        let mut r = review(false);
        r.id = "acme.gitkit".to_owned();
        r.name = "GitKit".to_owned();
        r.source = SourceRef {
            kind: SourceKind::Dir,
            reference: url.to_owned(),
        };
        r.consent = "consent-git-1".to_owned();
        r
    }

    #[test]
    fn a_full_path_on_this_computer_names_the_folder_source() {
        assert_eq!(
            folder_source(full_path(), true),
            Ok(format!("dir:{}", full_path()))
        );
    }

    #[test]
    fn a_relative_or_empty_path_and_a_paired_host_are_refused() {
        assert!(folder_source("kit", true).is_err());
        assert!(folder_source("   ", true).is_err());
        assert!(folder_source(full_path(), false).is_err());
    }

    #[test]
    fn git_url_validation_rejects_unsafe_schemes_and_injections() {
        assert_eq!(
            validate_git_url("https://github.com/googlechrome/modern-web-guidance"),
            Ok("https://github.com/googlechrome/modern-web-guidance".to_owned())
        );
        for bad in [
            "file:///tmp/repo",
            "ext::sh -c calc",
            "http://github.com/acme/repo",
            "-u/usr/bin/id",
            "https://localhost/acme/repo",
            "https://github.com/acme/../secret",
        ] {
            assert!(validate_git_url(bad).is_err(), "must reject {bad}");
        }
    }

    #[gpui::test]
    fn github_url_extension_repo_opens_review_and_cleans_up_on_cancel(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[]);
        rig.shell
            .update(cx, |shell, cx| shell.open_add_extension_git(cx));
        cx.run_until_parked();
        draw(cx);

        let url = "https://github.com/acme/gitkit";
        let field = rig.shell.read_with(cx, |shell, _| {
            let add = shell.marketplace_add.as_ref().expect("dialog open");
            assert_eq!(add.mode(), AddSourceMode::GitHubUrl);
            add.url_field().clone()
        });
        cx.update(|window, cx| field.update(cx, |f, cx| f.set_text(url, window, cx)));

        click(cx, "dialog-action");
        let reply = match rig.script.next() {
            Some(Command::Extension(ExtensionCommand::GitInspect { url: sent, reply })) => {
                assert_eq!(sent, url);
                reply
            }
            _ => panic!("expected GitInspect"),
        };
        let _ = reply.send(Ok(GitInspectResult::Extension {
            staging_id: "stage-ext-1".to_owned(),
            url: url.to_owned(),
            review: Box::new(git_extension_review(url)),
        }));
        cx.run_until_parked();
        draw(cx);

        assert!(rig.shell.read_with(cx, |shell, _| {
            shell.marketplace_add.is_none()
                && shell
                    .marketplace_review
                    .as_ref()
                    .and_then(|r| r.staging_id.as_deref())
                    == Some("stage-ext-1")
        }));

        // Cancelling the extension review must cancel staging on the server.
        click(cx, "dialog-cancel");
        match rig.script.next() {
            Some(Command::Extension(ExtensionCommand::GitCancel { staging_id, reply })) => {
                assert_eq!(staging_id, "stage-ext-1");
                let _ = reply.send(Ok(
                    massorca_protocol::methods::extensions::GitCancelResult { removed: true },
                ));
            }
            _ => panic!("expected GitCancel on review dismiss"),
        }
        cx.run_until_parked();
    }

    #[gpui::test]
    fn github_url_skills_repo_reviews_and_installs_with_detected_agents(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[]);
        rig.shell
            .update(cx, |shell, cx| shell.open_add_extension(cx));
        cx.run_until_parked();
        draw(cx);

        // Auto-detect GitHub URL pasted directly into the Folder input.
        let url = "https://github.com/googlechrome/modern-web-guidance";
        let field = rig.shell.read_with(cx, |shell, _| {
            shell
                .marketplace_add
                .as_ref()
                .expect("dialog open")
                .field()
                .clone()
        });
        cx.update(|window, cx| field.update(cx, |f, cx| f.set_text(url, window, cx)));

        click(cx, "dialog-action");
        let reply = match rig.script.next() {
            Some(Command::Extension(ExtensionCommand::GitInspect { url: sent, reply })) => {
                assert_eq!(sent, url);
                reply
            }
            _ => panic!("expected auto-detected GitInspect"),
        };
        let _ = reply.send(Ok(GitInspectResult::Skills {
            staging_id: "stage-skills-1".to_owned(),
            url: url.to_owned(),
            skills: vec![
                GitSkillCandidate {
                    id: "sk-1".to_owned(),
                    slug: "modern-css".to_owned(),
                    name: "modern-css".to_owned(),
                    description: Some("CSS layers".to_owned()),
                    relative_path: "skills/modern-css/SKILL.md".to_owned(),
                },
                GitSkillCandidate {
                    id: "sk-2".to_owned(),
                    slug: "web-perf".to_owned(),
                    name: "web-perf".to_owned(),
                    description: Some("Optimize CWV".to_owned()),
                    relative_path: "skills/web-perf/SKILL.md".to_owned(),
                },
            ],
            detected_agents: vec![PlacementAgent::Claude],
        }));
        cx.run_until_parked();
        draw(cx);

        assert!(cx.read(git_skills_review::is_open));

        click(cx, "dialog-action");
        match rig.script.next() {
            Some(Command::Extension(ExtensionCommand::GitInstallSkills { params, reply })) => {
                assert_eq!(params.staging_id, "stage-skills-1");
                assert_eq!(params.skill_ids, vec!["sk-1", "sk-2"]);
                assert_eq!(params.agents, vec![PlacementAgent::Claude]);
                let _ = reply.send(Ok(
                    massorca_protocol::methods::extensions::GitInstallSkillsResult {
                        url: url.to_owned(),
                        placed: vec![SkillPlacementResult {
                            name: "modern-css".to_owned(),
                            canonical_path: None,
                            agents: vec![AgentPlacement {
                                agent: PlacementAgent::Claude,
                                state: PlacementState::Placed,
                                path: None,
                                canonical: false,
                                topology: Some(PlacementTopology::Alias),
                            }],
                        }],
                    },
                ));
            }
            _ => panic!("expected GitInstallSkills"),
        }
        cx.run_until_parked();
        draw(cx);
        assert!(!cx.read(git_skills_review::is_open));
    }

    #[gpui::test]
    fn github_url_extension_repo_installs_when_confirmed(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, &[]);
        rig.shell
            .update(cx, |shell, cx| shell.open_add_extension_git(cx));
        cx.run_until_parked();
        draw(cx);

        let url = "https://github.com/acme/gitkit";
        let field = rig.shell.read_with(cx, |shell, _| {
            shell
                .marketplace_add
                .as_ref()
                .expect("dialog open")
                .url_field()
                .clone()
        });
        cx.update(|window, cx| field.update(cx, |f, cx| f.set_text(url, window, cx)));

        click(cx, "dialog-action");
        let reply = match rig.script.next() {
            Some(Command::Extension(ExtensionCommand::GitInspect { reply, .. })) => reply,
            _ => panic!("expected GitInspect"),
        };
        let _ = reply.send(Ok(GitInspectResult::Extension {
            staging_id: "stage-ext-2".to_owned(),
            url: url.to_owned(),
            review: Box::new(git_extension_review(url)),
        }));
        cx.run_until_parked();
        draw(cx);

        click(cx, "dialog-action");
        match rig.script.next() {
            Some(Command::Extension(ExtensionCommand::GitInstallExtension { params, reply })) => {
                assert_eq!(params.staging_id, "stage-ext-2");
                assert_eq!(params.consent.as_deref(), Some("consent-git-1"));
                let _ = reply.send(Ok(ExtensionInstalled {
                    id: "acme.gitkit".to_owned(),
                    version: "1.0.0".to_owned(),
                    source: SourceRef {
                        kind: SourceKind::Dir,
                        reference: url.to_owned(),
                    },
                    sha256: "abc123".to_owned(),
                    enabled: true,
                    installed_at_ms: 1,
                    cli: Vec::new(),
                }));
            }
            _ => panic!("expected GitInstallExtension"),
        }
        cx.run_until_parked();
        draw(cx);
        assert!(
            rig.shell
                .read_with(cx, |shell, _| shell.marketplace_review.is_none())
        );
    }
}
