//! Interactive `massorca-question` card for chat transcripts: renders structured single- or
//! multi-select questions emitted by `/massorca:grill-me`, `/massorca:plan`, or any assistant
//! turn, with an optional custom answer input and a settled summary once answered.

use std::collections::BTreeSet;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, CursorStyle, ElementId, Entity, Render, SharedString, Subscription,
    Window, div, px,
};

use crate::components::agent_status::{AgentState, AgentStatus, AgentStatusSize};
use crate::components::badge::{Badge, BadgeTone};
use crate::components::button::{Button, ButtonSize, ButtonVariant};
use crate::components::text_field::{TextField, TextFieldEvent};
use crate::icon::{Icon, IconName, IconSize};
use crate::theme::{ActiveTheme, TextStyled};
use crate::tokens::{
    Palette, RADIUS_FULL, RADIUS_LG, RADIUS_MD, RADIUS_SM, SPACE_1, SPACE_2, SPACE_3, TYPE_BODY_SM,
    TYPE_BODY_STRONG, TYPE_CAPTION,
};

use super::{TranscriptAction, TranscriptActionHandler};

/// One selectable option inside a [`QuestionRow`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionOption {
    pub label: SharedString,
    pub description: Option<SharedString>,
    pub recommended: bool,
}

/// Lifecycle state of an interactive [`QuestionRow`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuestionState {
    Pending,
    Sending,
    Answered,
}

/// Structured interactive question rendered inline in a chat transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionRow {
    pub question_id: SharedString,
    pub prompt: SharedString,
    pub context: Option<SharedString>,
    pub multi: bool,
    pub options: Vec<QuestionOption>,
    pub state: QuestionState,
    pub answer_summary: Option<SharedString>,
}

/// Formats the user's selected options and optional custom note into the chat reply sent back to
/// the agent. Returns `None` when neither an option nor non-blank custom text is provided.
pub fn format_question_answer(
    options: &[QuestionOption],
    selected: &BTreeSet<usize>,
    custom_text: &str,
) -> Option<String> {
    let chosen: Vec<&str> = selected
        .iter()
        .filter_map(|&ix| options.get(ix).map(|opt| opt.label.as_ref()))
        .collect();
    let note = custom_text.trim();
    match (chosen.len(), note.is_empty()) {
        (0, true) => None,
        (0, false) => Some(note.to_owned()),
        (1, true) => Some(chosen[0].to_owned()),
        (1, false) => Some(format!("{}\n\nNote: {note}", chosen[0])),
        (_, true) => Some(
            chosen
                .into_iter()
                .map(|label| format!("- {label}"))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        (_, false) => {
            let list = chosen
                .into_iter()
                .map(|label| format!("- {label}"))
                .collect::<Vec<_>>()
                .join("\n");
            Some(format!("{list}\n\nNote: {note}"))
        }
    }
}

/// Renders an interactive `massorca-question` card (or a compact settled summary once answered).
pub fn question_card(
    view_key: &SharedString,
    id: &SharedString,
    question: &QuestionRow,
    host_unreachable: Option<&SharedString>,
    on_action: Option<TranscriptActionHandler>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if question.state == QuestionState::Answered {
        let p = cx.theme().palette;
        return answered_card(id, question, p);
    }

    let key = ElementId::Name(SharedString::from(format!("{view_key}-question:{id}")));
    let id_owned = id.clone();
    let initial_question = question.clone();
    let initial_host = host_unreachable.cloned();
    let initial_action = on_action.clone();
    let entity = window.use_keyed_state(key, cx, |window, cx| {
        QuestionCardView::new(
            id_owned,
            initial_question,
            initial_host,
            initial_action,
            window,
            cx,
        )
    });
    entity.update(cx, |card, cx| {
        card.sync(question, host_unreachable, on_action, cx);
    });
    entity.into_any_element()
}

struct QuestionCardView {
    id: SharedString,
    question: QuestionRow,
    host_unreachable: Option<SharedString>,
    on_action: Option<TranscriptActionHandler>,
    selected: BTreeSet<usize>,
    custom_field: Entity<TextField>,
    _field_sub: Subscription,
}

impl QuestionCardView {
    fn new(
        id: SharedString,
        question: QuestionRow,
        host_unreachable: Option<SharedString>,
        on_action: Option<TranscriptActionHandler>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initially_locked = host_unreachable.is_some()
            || on_action.is_none()
            || question.state != QuestionState::Pending;
        let custom_field = cx.new(|cx| {
            TextField::new(cx)
                .placeholder("Or write a custom answer / add a note...")
                .disabled(initially_locked)
        });
        let _field_sub = cx.subscribe_in(
            &custom_field,
            window,
            |this, _, event: &TextFieldEvent, window, cx| match event {
                TextFieldEvent::Changed => cx.notify(),
                TextFieldEvent::Submitted => this.submit_current(window, cx),
            },
        );
        Self {
            id,
            question,
            host_unreachable,
            on_action,
            selected: BTreeSet::new(),
            custom_field,
            _field_sub,
        }
    }

    fn sync(
        &mut self,
        question: &QuestionRow,
        host_unreachable: Option<&SharedString>,
        on_action: Option<TranscriptActionHandler>,
        cx: &mut Context<Self>,
    ) {
        let was_locked = self.locked();
        let changed = self.question != *question
            || self.host_unreachable.as_ref() != host_unreachable
            || self.on_action.is_some() != on_action.is_some();
        self.question = question.clone();
        self.host_unreachable = host_unreachable.cloned();
        self.on_action = on_action;
        let len = self.question.options.len();
        self.selected.retain(|&ix| ix < len);
        let now_locked = self.locked();
        if now_locked != was_locked {
            self.custom_field.update(cx, |field, cx| {
                field.set_disabled(now_locked, cx);
            });
        }
        if changed {
            cx.notify();
        }
    }

    fn locked(&self) -> bool {
        self.host_unreachable.is_some()
            || self.on_action.is_none()
            || self.question.state != QuestionState::Pending
    }

    fn toggle_option(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.locked() || index >= self.question.options.len() {
            return;
        }
        if self.question.multi {
            if !self.selected.remove(&index) {
                self.selected.insert(index);
            }
        } else if self.selected.contains(&index) {
            self.selected.clear();
        } else {
            self.selected.clear();
            self.selected.insert(index);
        }
        cx.notify();
    }

    fn submit_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked() {
            return;
        }
        let custom = self.custom_field.read(cx).text().to_owned();
        let Some(answer) = format_question_answer(&self.question.options, &self.selected, &custom)
        else {
            return;
        };
        if let Some(handler) = self.on_action.clone() {
            handler(
                TranscriptAction::AnswerQuestion {
                    question_id: self.question.question_id.clone(),
                    answer: answer.into(),
                },
                window,
                cx,
            );
        }
    }

    fn submit_recommended(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked() {
            return;
        }
        let Some((ix, _)) = self
            .question
            .options
            .iter()
            .enumerate()
            .find(|(_, opt)| opt.recommended)
        else {
            return;
        };
        self.selected.clear();
        self.selected.insert(ix);
        let custom = self.custom_field.read(cx).text().to_owned();
        let Some(answer) = format_question_answer(&self.question.options, &self.selected, &custom)
        else {
            return;
        };
        cx.notify();
        if let Some(handler) = self.on_action.clone() {
            handler(
                TranscriptAction::AnswerQuestion {
                    question_id: self.question.question_id.clone(),
                    answer: answer.into(),
                },
                window,
                cx,
            );
        }
    }
}

impl Render for QuestionCardView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p: Palette = cx.theme().palette;
        let id = self.id.clone();
        let locked = self.locked();
        let sending = self.question.state == QuestionState::Sending;
        let custom_non_empty = !self.custom_field.read(cx).text().trim().is_empty();
        let can_submit = !locked && (!self.selected.is_empty() || custom_non_empty);
        let has_recommended = !self.question.multi
            && self
                .question
                .options
                .iter()
                .any(|option| option.recommended);

        let options_list = div().flex().flex_col().gap(px(SPACE_1)).children(
            self.question
                .options
                .iter()
                .enumerate()
                .map(|(ix, option)| {
                    let checked = self.selected.contains(&ix);
                    let opt_id = id.clone();
                    let indicator = option_indicator(self.question.multi, checked, p);
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "question-opt-{id}-{ix}"
                        ))))
                        .debug_selector(move || format!("question-option-{opt_id}-{ix}"))
                        .flex()
                        .items_start()
                        .gap(px(SPACE_2))
                        .px(px(SPACE_2))
                        .py(px(SPACE_2))
                        .rounded(px(RADIUS_MD))
                        .border_1()
                        .border_color(if checked {
                            p.accent.default
                        } else {
                            p.border.subtle
                        })
                        .bg(if checked {
                            p.fill.selected_raised
                        } else {
                            p.surface.raised
                        })
                        .when(!locked, |row| {
                            row.cursor(CursorStyle::PointingHand)
                                .hover(|style| style.bg(p.fill.hover_raised))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_option(ix, cx);
                                }))
                        })
                        .child(div().pt(px(2.0)).child(indicator))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .flex_wrap()
                                        .gap(px(SPACE_2))
                                        .child(
                                            div()
                                                .text_style(if checked {
                                                    TYPE_BODY_STRONG
                                                } else {
                                                    TYPE_BODY_SM
                                                })
                                                .text_color(p.text.primary)
                                                .child(option.label.clone()),
                                        )
                                        .when(option.recommended, |row| {
                                            row.child(
                                                Badge::text("Recommended").tone(BadgeTone::Info),
                                            )
                                        }),
                                )
                                .when_some(option.description.clone(), |col, description| {
                                    col.child(
                                        div()
                                            .text_style(TYPE_CAPTION)
                                            .text_color(p.text.secondary)
                                            .child(description),
                                    )
                                }),
                        )
                }),
        );

        let view_for_rec = cx.entity().downgrade();
        let view_for_submit = cx.entity().downgrade();
        let rec_id = id.clone();
        let submit_id = id.clone();
        let actions = div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(SPACE_2))
            .when(has_recommended, |row| {
                row.child(
                    Button::new(format!("question-recommended-{rec_id}"), "Use recommended")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Compact)
                        .disabled(locked)
                        .on_click(move |window, cx| {
                            let _ = view_for_rec.update(cx, |card, cx| {
                                card.submit_recommended(window, cx);
                            });
                        }),
                )
            })
            .child(
                Button::new(
                    format!("question-submit-{submit_id}"),
                    if sending { "Sending…" } else { "Send answer" },
                )
                .variant(ButtonVariant::Primary)
                .size(ButtonSize::Compact)
                .disabled(!can_submit)
                .on_click(move |window, cx| {
                    let _ = view_for_submit.update(cx, |card, cx| {
                        card.submit_current(window, cx);
                    });
                }),
            );

        let card_id = id.clone();
        let custom_id = id.clone();
        div()
            .debug_selector(move || format!("question-card-{card_id}"))
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .p(px(SPACE_3))
            .rounded(px(RADIUS_LG))
            .bg(p.agent.waiting_bg)
            .border_1()
            .border_color(p.border.subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(
                                AgentStatus::new(AgentState::Waiting).size(AgentStatusSize::Medium),
                            )
                            .child(
                                div()
                                    .text_style(TYPE_CAPTION)
                                    .text_color(p.agent.waiting)
                                    .child("Waiting for your answer"),
                            ),
                    )
                    .when(self.question.multi, |row| {
                        row.child(Badge::text("Multi-select").tone(BadgeTone::Neutral))
                    }),
            )
            .child(
                div()
                    .text_style(TYPE_BODY_STRONG)
                    .text_color(p.text.primary)
                    .child(self.question.prompt.clone()),
            )
            .when_some(self.question.context.clone(), |card, context| {
                card.child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child(context),
                )
            })
            .when(!self.question.options.is_empty(), |card| {
                card.child(options_list)
            })
            .child(
                div()
                    .debug_selector(move || format!("question-custom-{custom_id}"))
                    .child(self.custom_field.clone()),
            )
            .when_some(self.host_unreachable.clone(), |card, host| {
                card.child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child(format!(
                            "Can't reach {host}. Your answer would not reach the agent."
                        )),
                )
            })
            .child(actions)
    }
}

fn option_indicator(multi: bool, checked: bool, p: Palette) -> AnyElement {
    if multi {
        div()
            .flex_none()
            .size(px(14.0))
            .rounded(px(RADIUS_SM))
            .border_1()
            .border_color(if checked {
                p.accent.default
            } else {
                p.border.default
            })
            .bg(if checked {
                p.accent.default
            } else {
                p.surface.canvas
            })
            .flex()
            .items_center()
            .justify_center()
            .when(checked, |box_el| {
                box_el.child(
                    Icon::new(IconName::Check)
                        .size(IconSize::XSmall)
                        .color(p.text.on_accent),
                )
            })
            .into_any_element()
    } else {
        div()
            .flex_none()
            .size(px(14.0))
            .rounded(px(RADIUS_FULL))
            .border_1()
            .border_color(if checked {
                p.accent.default
            } else {
                p.border.default
            })
            .bg(p.surface.canvas)
            .flex()
            .items_center()
            .justify_center()
            .when(checked, |ring| {
                ring.child(
                    div()
                        .size(px(6.0))
                        .rounded(px(RADIUS_FULL))
                        .bg(p.accent.default),
                )
            })
            .into_any_element()
    }
}

fn answered_card(id: &SharedString, question: &QuestionRow, p: Palette) -> AnyElement {
    let card_id = id.clone();
    div()
        .debug_selector(move || format!("question-card-answered-{card_id}"))
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .rounded(px(RADIUS_LG))
        .bg(p.surface.raised)
        .border_1()
        .border_color(p.border.subtle)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .child(
                    Icon::new(IconName::Check)
                        .size(IconSize::XSmall)
                        .color(p.status.success_fg),
                )
                .child(
                    div()
                        .flex_none()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.status.success_fg)
                        .child("Answered"),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.primary)
                        .child(question.prompt.clone()),
                ),
        )
        .when_some(question.answer_summary.clone(), |card, summary| {
            card.child(
                div()
                    .pl(px(SPACE_3))
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.secondary)
                    .child(summary),
            )
        })
        .into_any_element()
}
