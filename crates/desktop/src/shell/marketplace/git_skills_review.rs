//! Review and target-agent selection dialog for skills discovered in a cloned GitHub repository.

use std::collections::BTreeSet;

use gpui::{AnyElement, App, Context, Global, SharedString, WeakEntity, div, prelude::*, px};
use massorca_protocol::methods::extensions::{GitInstallSkillsParams, GitSkillCandidate};
use massorca_protocol::methods::skill_placement::PlacementAgent;
use massorca_ui::components::button::{Button, ButtonVariant};
use massorca_ui::components::checkbox::Checkbox;
use massorca_ui::tokens::{SPACE_1, SPACE_2, SPACE_3, TYPE_BODY_SM, TYPE_LABEL, TYPE_MONO_SM};
use massorca_ui::{ActiveTheme, TextStyled};

use crate::model::marketplace::agent_label;
use crate::model::workspace_flow::{DialogCopy, DialogKind};
use crate::shell::Shell;
use crate::shell::workspace_dialog_views::flow_dialog;

const ALL_AGENTS: [PlacementAgent; 12] = [
    PlacementAgent::Codex,
    PlacementAgent::Claude,
    PlacementAgent::Cursor,
    PlacementAgent::Gemini,
    PlacementAgent::Droid,
    PlacementAgent::Continue,
    PlacementAgent::Trae,
    PlacementAgent::Grok,
    PlacementAgent::Aug,
    PlacementAgent::Muse,
    PlacementAgent::Zcode,
    PlacementAgent::Antigravity,
];

/// Open review state for a GitHub repository containing one or more `SKILL.md` files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GitSkillsReview {
    pub staging_id: String,
    pub url: String,
    pub skills: Vec<GitSkillCandidate>,
    pub selected_skills: BTreeSet<String>,
    pub detected_agents: Vec<PlacementAgent>,
    pub selected_agents: BTreeSet<usize>,
    pub sending: bool,
    pub error: Option<String>,
}

#[derive(Default)]
pub(super) struct GitSkillsReviewState(pub Option<GitSkillsReview>);

impl Global for GitSkillsReviewState {}

/// Opens the skill review dialog with all found skills and detected target agents pre-selected.
pub(super) fn open(
    staging_id: String,
    url: String,
    skills: Vec<GitSkillCandidate>,
    detected_agents: Vec<PlacementAgent>,
    cx: &mut App,
) {
    let selected_skills = skills.iter().map(|skill| skill.id.clone()).collect();
    let selected_agents = ALL_AGENTS
        .iter()
        .enumerate()
        .filter(|(_, agent)| detected_agents.contains(agent))
        .map(|(idx, _)| idx)
        .collect();
    cx.set_global(GitSkillsReviewState(Some(GitSkillsReview {
        staging_id,
        url,
        skills,
        selected_skills,
        detected_agents,
        selected_agents,
        sending: false,
        error: None,
    })));
}

#[cfg(test)]
pub(super) fn is_open(cx: &App) -> bool {
    cx.try_global::<GitSkillsReviewState>()
        .is_some_and(|state| state.0.is_some())
}

impl Shell {
    pub(super) fn toggle_git_skill(&mut self, id: String, checked: bool, cx: &mut Context<Self>) {
        if let Some(review) = cx.default_global::<GitSkillsReviewState>().0.as_mut() {
            if checked {
                review.selected_skills.insert(id);
            } else {
                review.selected_skills.remove(&id);
            }
            review.error = None;
            cx.notify();
        }
    }

    pub(super) fn toggle_git_skill_agent(
        &mut self,
        idx: usize,
        checked: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(review) = cx.default_global::<GitSkillsReviewState>().0.as_mut() {
            if checked {
                review.selected_agents.insert(idx);
            } else {
                review.selected_agents.remove(&idx);
            }
            review.error = None;
            cx.notify();
        }
    }

    pub(super) fn select_all_detected_git_skill_agents(&mut self, cx: &mut Context<Self>) {
        if let Some(review) = cx.default_global::<GitSkillsReviewState>().0.as_mut() {
            review.selected_agents = ALL_AGENTS
                .iter()
                .enumerate()
                .filter(|(_, agent)| review.detected_agents.contains(agent))
                .map(|(idx, _)| idx)
                .collect();
            review.error = None;
            cx.notify();
        }
    }

    pub(super) fn confirm_git_skills_install(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let params = {
            let Some(review) = cx.default_global::<GitSkillsReviewState>().0.as_mut() else {
                return;
            };
            if review.sending
                || review.selected_skills.is_empty()
                || review.selected_agents.is_empty()
            {
                return;
            }
            review.sending = true;
            review.error = None;
            let skill_ids = review
                .skills
                .iter()
                .filter(|skill| review.selected_skills.contains(&skill.id))
                .map(|skill| skill.id.clone())
                .collect();
            let agents = review
                .selected_agents
                .iter()
                .filter_map(|&idx| ALL_AGENTS.get(idx).copied())
                .collect();
            GitInstallSkillsParams {
                staging_id: review.staging_id.clone(),
                skill_ids,
                agents,
                target: Default::default(),
            }
        };
        let staging_id = params.staging_id.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = service.git_install_skills(params).await;
            let _ = this.update(cx, |shell, cx| {
                let state = cx.default_global::<GitSkillsReviewState>();
                match result {
                    Ok(_) => {
                        if state
                            .0
                            .as_ref()
                            .is_some_and(|review| review.staging_id == staging_id)
                        {
                            state.0 = None;
                        }
                        let target = shell.shown_target();
                        shell.read_skills(&target, true);
                    }
                    Err(refusal) => {
                        if let Some(review) = state
                            .0
                            .as_mut()
                            .filter(|review| review.staging_id == staging_id)
                        {
                            review.sending = false;
                            review.error = Some(refusal.sentence());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn cancel_git_skills_install(&mut self, cx: &mut Context<Self>) {
        let taken = cx.default_global::<GitSkillsReviewState>().0.take();
        if let Some(review) = taken
            && let Some(service) = self.service.clone()
        {
            let staging_id = review.staging_id;
            cx.spawn(async move |_, _| {
                let _ = service.git_cancel_extension(staging_id).await;
            })
            .detach();
        }
        cx.notify();
    }
}

/// Renders the GitHub skills review & target-agent dialog when open.
pub(super) fn dialog(_shell: &Shell, weak: &WeakEntity<Shell>, cx: &App) -> Option<AnyElement> {
    let review = cx.try_global::<GitSkillsReviewState>()?.0.as_ref()?;
    let p = &cx.theme().palette;

    let mut skills_box = div().flex().flex_col().gap(px(SPACE_1)).min_w_0();
    for skill in &review.skills {
        let id = skill.id.clone();
        let checked = review.selected_skills.contains(&id);
        let label = format!("{} ({})", skill.name, skill.relative_path);
        let toggle = weak.clone();
        let id_for_toggle = id.clone();
        let mut item = div().flex().flex_col().gap(px(2.0)).child(
            Checkbox::new(
                SharedString::from(format!("marketplace-git-skill-{}", skill.id)),
                checked,
            )
            .label(label)
            .disabled(review.sending)
            .on_change(move |on, _, cx| {
                let _ = toggle.update(cx, |shell, cx| {
                    shell.toggle_git_skill(id_for_toggle.clone(), on, cx)
                });
            }),
        );
        if let Some(desc) = &skill.description {
            item = item.child(
                div()
                    .pl(px(24.0))
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.tertiary)
                    .child(desc.clone()),
            );
        }
        skills_box = skills_box.child(item);
    }

    let select_detected = if review.detected_agents.is_empty() {
        None
    } else {
        let pick = weak.clone();
        Some(
            Button::new(
                "marketplace-git-skills-select-detected",
                "Select all detected",
            )
            .variant(ButtonVariant::Ghost)
            .disabled(review.sending)
            .on_click(move |_, cx| {
                let _ = pick.update(cx, |shell, cx| {
                    shell.select_all_detected_git_skill_agents(cx)
                });
            }),
        )
    };

    let mut agents_header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(SPACE_2))
        .child(
            div()
                .text_style(TYPE_LABEL)
                .text_color(p.text.primary)
                .child("Install for target agents"),
        );
    if let Some(btn) = select_detected {
        agents_header = agents_header.child(btn);
    }

    let mut agents_box = div().flex().flex_wrap().gap(px(SPACE_2)).min_w_0();
    for (idx, agent) in ALL_AGENTS.iter().enumerate() {
        let checked = review.selected_agents.contains(&idx);
        let detected = review.detected_agents.contains(agent);
        let label = if detected {
            format!("{} (detected)", agent_label(*agent))
        } else {
            agent_label(*agent).to_owned()
        };
        let toggle = weak.clone();
        agents_box = agents_box.child(
            Checkbox::new(
                SharedString::from(format!("marketplace-git-agent-{idx}")),
                checked,
            )
            .label(label)
            .disabled(review.sending)
            .on_change(move |on, _, cx| {
                let _ = toggle.update(cx, |shell, cx| shell.toggle_git_skill_agent(idx, on, cx));
            }),
        );
    }

    let body = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .min_w_0()
        .child(
            div()
                .text_style(TYPE_MONO_SM)
                .text_color(p.text.secondary)
                .child(review.url.clone()),
        )
        .child(
            div()
                .text_style(TYPE_LABEL)
                .text_color(p.text.primary)
                .child("Skills"),
        )
        .child(skills_box)
        .child(agents_header)
        .child(agents_box);

    let can_install =
        !review.sending && !review.selected_skills.is_empty() && !review.selected_agents.is_empty();
    let (confirm, dismiss) = (weak.clone(), weak.clone());
    let copy = DialogCopy {
        kind: DialogKind::Confirm,
        title: "Install skills from GitHub".to_owned(),
        body: format!(
            "Found {} skill(s). Choose the skills and target agents to install.",
            review.skills.len()
        ),
        loss: Vec::new(),
        action: if review.sending {
            "Installing..."
        } else {
            "Install skills"
        },
    };
    let dialog = flow_dialog(
        "marketplace-git-skills-review",
        copy,
        review.sending,
        review.error.as_deref(),
        cx,
        (
            move |_, cx| {
                let _ = confirm.update(cx, |shell, cx| shell.confirm_git_skills_install(cx));
            },
            move |_, cx| {
                let _ = dismiss.update(cx, |shell, cx| shell.cancel_git_skills_install(cx));
            },
        ),
        Some(body.into_any_element()),
    )
    .cancel_label("Cancel")
    .action_disabled(!can_install);
    Some(dialog.into_any_element())
}
