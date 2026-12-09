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

/// Compatible installed target agents in canonical display order, paired with their `ALL_AGENTS` index.
fn visible_detected_agents(detected: &[PlacementAgent]) -> Vec<(usize, PlacementAgent)> {
    ALL_AGENTS
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, agent)| detected.contains(agent))
        .collect()
}

/// Opens the skill review dialog with all found skills and detected target agents pre-selected.
pub(super) fn open(
    staging_id: String,
    url: String,
    skills: Vec<GitSkillCandidate>,
    detected_agents: Vec<PlacementAgent>,
    cx: &mut App,
) {
    let selected_skills = skills.iter().map(|skill| skill.id.clone()).collect();
    let selected_agents = visible_detected_agents(&detected_agents)
        .into_iter()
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
            review.selected_agents = visible_detected_agents(&review.detected_agents)
                .into_iter()
                .map(|(idx, _)| idx)
                .collect();
            review.error = None;
            cx.notify();
        }
    }

    pub(super) fn clear_git_skill_agents(&mut self, cx: &mut Context<Self>) {
        if let Some(review) = cx.default_global::<GitSkillsReviewState>().0.as_mut() {
            review.selected_agents.clear();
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

    let detected_agents = visible_detected_agents(&review.detected_agents);
    let agent_actions = (!detected_agents.is_empty()).then(|| {
        let all_selected = review.selected_agents.len() == detected_agents.len();
        let none_selected = review.selected_agents.is_empty();
        let pick = weak.clone();
        let clear = weak.clone();
        div()
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .child(
                Button::new("marketplace-git-skills-select-detected", "Select all")
                    .variant(ButtonVariant::Ghost)
                    .disabled(review.sending || all_selected)
                    .on_click(move |_, cx| {
                        let _ = pick.update(cx, |shell, cx| {
                            shell.select_all_detected_git_skill_agents(cx)
                        });
                    }),
            )
            .child(
                Button::new("marketplace-git-skills-clear-agents", "Clear")
                    .variant(ButtonVariant::Ghost)
                    .disabled(review.sending || none_selected)
                    .on_click(move |_, cx| {
                        let _ = clear.update(cx, |shell, cx| shell.clear_git_skill_agents(cx));
                    }),
            )
    });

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
    if let Some(actions) = agent_actions {
        agents_header = agents_header.child(actions);
    }

    let mut agents_box = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .min_w_0()
        .debug_selector(|| "marketplace-git-agents-list".to_owned());
    if detected_agents.is_empty() {
        agents_box = agents_box.child(
            div()
                .debug_selector(|| "marketplace-git-agents-empty".to_owned())
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child(
                    "No compatible agents detected on this machine. Install or enable a supported agent to place skills.",
                ),
        );
    } else {
        for (idx, agent) in detected_agents {
            let checked = review.selected_agents.contains(&idx);
            let label = agent_label(agent).to_owned();
            let toggle = weak.clone();
            agents_box = agents_box.child(
                div()
                    .debug_selector(move || format!("marketplace-git-agent-row-{idx}"))
                    .child(
                        Checkbox::new(
                            SharedString::from(format!("marketplace-git-agent-{idx}")),
                            checked,
                        )
                        .label(label)
                        .disabled(review.sending)
                        .on_change(move |on, _, cx| {
                            let _ = toggle
                                .update(cx, |shell, cx| shell.toggle_git_skill_agent(idx, on, cx));
                        }),
                    ),
            );
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::service_tests::{click, draw, rig};
    use gpui::TestAppContext;

    fn sample_skill() -> GitSkillCandidate {
        GitSkillCandidate {
            id: "sk-1".to_owned(),
            slug: "modern-css".to_owned(),
            name: "modern-css".to_owned(),
            description: Some("Modern CSS guidance".to_owned()),
            relative_path: "skills/modern-css/SKILL.md".to_owned(),
        }
    }

    #[gpui::test]
    fn vertical_agent_list_shows_only_detected_agents_and_supports_clear_and_select_all(
        cx: &mut TestAppContext,
    ) {
        let (_rig, cx) = rig(cx, &[]);
        cx.update(|_, cx| {
            open(
                "stage-1".to_owned(),
                "https://github.com/acme/skills".to_owned(),
                vec![sample_skill()],
                vec![PlacementAgent::Claude, PlacementAgent::Antigravity],
                cx,
            );
        });
        cx.run_until_parked();
        draw(cx);

        // Only compatible detected agents are rendered (indexes 1 = Claude, 11 = Antigravity).
        let claude = cx
            .debug_bounds("marketplace-git-agent-row-1")
            .expect("Claude checkbox rendered");
        let antigravity = cx
            .debug_bounds("marketplace-git-agent-row-11")
            .expect("Antigravity checkbox rendered");
        assert!(
            cx.debug_bounds("marketplace-git-agent-row-0").is_none(),
            "non-detected Codex must not be rendered"
        );
        assert!(
            cx.debug_bounds("marketplace-git-agent-row-2").is_none(),
            "non-detected Cursor must not be rendered"
        );
        assert!(
            cx.debug_bounds("marketplace-git-agents-empty").is_none(),
            "empty state is hidden when detected agents exist"
        );

        // Vertical stack: Antigravity sits strictly below Claude at the same leading edge.
        assert!(
            antigravity.origin.y > claude.origin.y,
            "agents stack vertically"
        );
        assert_eq!(antigravity.origin.x, claude.origin.x);

        // Clear unchecks all detected agents; Select all restores them.
        click(cx, "button:marketplace-git-skills-clear-agents");
        draw(cx);
        cx.read(|cx| {
            let review = cx
                .global::<GitSkillsReviewState>()
                .0
                .as_ref()
                .expect("review open");
            assert!(review.selected_agents.is_empty());
        });

        click(cx, "button:marketplace-git-skills-select-detected");
        draw(cx);
        cx.read(|cx| {
            let review = cx
                .global::<GitSkillsReviewState>()
                .0
                .as_ref()
                .expect("review open");
            assert_eq!(review.selected_agents, BTreeSet::from([1, 11]));
        });
    }

    #[gpui::test]
    fn empty_detected_agents_renders_friendly_empty_state_and_disables_install(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[]);
        cx.update(|_, cx| {
            open(
                "stage-empty".to_owned(),
                "https://github.com/acme/skills".to_owned(),
                vec![sample_skill()],
                Vec::new(),
                cx,
            );
        });
        cx.run_until_parked();
        draw(cx);

        assert!(cx.debug_bounds("marketplace-git-agents-empty").is_some());
        assert!(cx.debug_bounds("marketplace-git-agent-row-1").is_none());
        assert!(
            cx.debug_bounds("button:marketplace-git-skills-clear-agents")
                .is_none()
        );

        // Clicking disabled Install sends nothing.
        click(cx, "dialog-action");
        assert!(rig.script.next().is_none());
    }
}
