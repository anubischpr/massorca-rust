//! Full-page Teamwork Campaign view (`Page::Teamwork`) rendered in the Canvas.

use gpui::{
    AnyElement, App, InteractiveElement, IntoElement, ParentElement, Styled, WeakEntity, div,
    prelude::*, px,
};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::empty_state::EmptyState;
use massorca_ui::components::scroll_area::{ScrollArea, ScrollAxis};
use massorca_ui::tokens::{
    RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, SPACE_4, TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION,
    TYPE_HEADING,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled};

use super::Shell;
use super::work_panel_teamwork::phase_badge;

const RUN_LIST_WIDTH: f32 = 280.0;

impl Shell {
    /// Renders `Page::Teamwork` filling the Canvas.
    pub(super) fn render_teamwork_page(&self, shell: WeakEntity<Shell>, cx: &App) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let state = self.store.read(cx).state();
        let runs: Vec<_> = state.teamwork_runs().into_iter().cloned().collect();
        let connected = state.connection.is_connected();

        let refresh_shell = shell.clone();
        let top_bar = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .px(px(SPACE_4))
            .py(px(SPACE_3))
            .border_b_1()
            .border_color(p.border.subtle)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .text_style(TYPE_HEADING)
                            .text_color(p.text.primary)
                            .child("Teamwork Campaigns"),
                    )
                    .child(
                        div()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.tertiary)
                            .child("Multi-milestone autonomous orchestration, Decision Gates, and Run Boards."),
                    ),
            )
            .child(
                Button::new("teamwork-page-refresh", "Refresh")
                    .size(ButtonSize::Compact)
                    .variant(ButtonVariant::Secondary)
                    .leading_icon(IconName::RotateCw)
                    .disabled(!connected)
                    .on_click(move |_, cx| {
                        let _ = refresh_shell.update(cx, |s, _| {
                            if let Some(service) = &s.service {
                                service.refresh_teamwork_runs();
                            }
                        });
                    }),
            );

        if runs.is_empty() {
            return div()
                .debug_selector(|| "teamwork-page-empty".to_owned())
                .flex_1()
                .h_full()
                .flex()
                .flex_col()
                .child(top_bar)
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .p(px(SPACE_4))
                        .child(
                            EmptyState::new("teamwork-empty", "No Teamwork runs yet")
                                .icon(IconName::Workflow)
                                .explanation(
                                    "Start a campaign from a workspace composer using /massorca:teamwork or `massorca teamwork start`.",
                                )
                                .into_any_element(),
                        ),
                )
                .into_any_element();
        }

        let selected_id = self
            .work_panel_teamwork
            .selected_run_on_page
            .as_deref()
            .and_then(|id| {
                runs.iter()
                    .find(|r| r.run.id == id)
                    .map(|r| r.run.id.as_str())
            })
            .unwrap_or_else(|| runs[0].run.id.as_str());

        let mut list_col = div().flex().flex_col().gap(px(SPACE_2)).p(px(SPACE_3));
        for run in &runs {
            let is_selected = run.run.id == selected_id;
            let (phase_label, phase_tone) =
                phase_badge(run.run.phase.unwrap_or_default(), run.run.pause_reason);
            let pending = run.pending_gates_count();
            let title = if run.run.title.trim().is_empty() {
                "Teamwork Run".to_owned()
            } else {
                run.run.title.clone()
            };
            let sh = shell.clone();
            let rid = run.run.id.clone();

            let mut row = div()
                .id(format!("teamwork-page-run-{}", run.run.id))
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .p(px(SPACE_2))
                .rounded(px(RADIUS_MD))
                .border_1()
                .border_color(if is_selected {
                    p.border.focus
                } else {
                    p.border.subtle
                })
                .bg(if is_selected {
                    p.surface.raised
                } else {
                    p.surface.sunken
                })
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    let _ = sh.update(cx, |s, cx| {
                        s.work_panel_teamwork.selected_run_on_page = Some(rid.clone());
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .text_style(TYPE_BODY_STRONG)
                        .text_color(p.text.primary)
                        .child(title),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(SPACE_1))
                        .child(Badge::tag(phase_label).tone(phase_tone)),
                );
            if pending > 0 {
                row = row.child(Badge::tag(format!("{pending} gate(s)")).tone(BadgeTone::Warning));
            }
            if let Some(branch) = &run.run.integration_branch {
                row = row.child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child(branch.clone()),
                );
            }
            list_col = list_col.child(row);
        }

        let detail = runs
            .iter()
            .find(|r| r.run.id == selected_id)
            .map(|snapshot| self.render_teamwork_run_view(snapshot, shell.clone(), cx))
            .unwrap_or_else(|| div().into_any_element());

        div()
            .debug_selector(|| "teamwork-page".to_owned())
            .flex_1()
            .h_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(top_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .w(px(RUN_LIST_WIDTH))
                            .flex_none()
                            .h_full()
                            .border_r_1()
                            .border_color(p.border.subtle)
                            .child(
                                ScrollArea::new("teamwork-page-list-scroll")
                                    .axis(ScrollAxis::Vertical)
                                    .child(list_col),
                            ),
                    )
                    .child(div().flex_1().min_w_0().h_full().flex().child(detail)),
            )
            .into_any_element()
    }
}
