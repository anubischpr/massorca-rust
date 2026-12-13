//! Interactive `massorca-question` card for chat transcripts: renders structured single- or
//! multi-select questions emitted by `/massorca:grill-me`, `/massorca:plan`, or any assistant
//! turn, with 16 px rounded corners, numbered pill-contoured options, inline custom answer row,
//! and Skip / Submit actions.

use std::collections::BTreeSet;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, CursorStyle, Div, ElementId, Entity, Render, SharedString,
    Subscription, Window, div, px,
};

use crate::components::badge::{Badge, BadgeTone};
use crate::components::text_field::{TextField, TextFieldEvent};
use crate::icon::{Icon, IconName, IconSize};
use crate::theme::{ActiveTheme, TextStyled};
use crate::tokens::{
    Color, Palette, RADIUS_FULL, RADIUS_SM, SPACE_1, SPACE_2, SPACE_3, TYPE_BODY_SM,
    TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_LABEL,
};

use super::{TranscriptAction, TranscriptActionHandler};

/// Corner radius of the interactive question card (`16 px`).
const CARD_RADIUS: f32 = 16.0;
/// Corner radius for multi-line option rows that include a description.
const DESCRIBED_PILL_RADIUS: f32 = 20.0;
/// Fully transparent color for unselected option pills and borders.
const TRANSPARENT: Color = Color::rgba8(0, 0, 0, 0.0);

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
    collapsed: bool,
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
                .placeholder("Other (write your answer)")
                .borderless()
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
            collapsed: false,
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

    fn submit_skip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked() {
            return;
        }
        if let Some(handler) = self.on_action.clone() {
            handler(
                TranscriptAction::AnswerQuestion {
                    question_id: self.question.question_id.clone(),
                    answer: "Skipped".into(),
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
        let other_number = self.question.options.len() + 1;

        let options_list = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .children(
                self.question
                    .options
                    .iter()
                    .enumerate()
                    .map(|(ix, option)| {
                        let checked = self.selected.contains(&ix);
                        let opt_id = id.clone();
                        let opt_label_id = id.clone();
                        let pill_radius = if option.description.is_some() {
                            DESCRIBED_PILL_RADIUS
                        } else {
                            RADIUS_FULL
                        };
                        let badge =
                            number_badge(ix + 1, self.question.multi && checked, checked, p);
                        div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "question-opt-{id}-{ix}"
                        ))))
                        .debug_selector(move || format!("question-option-{opt_id}-{ix}"))
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_start()
                        .gap(px(SPACE_2))
                        .px(px(12.0))
                        .py(px(8.0))
                        .rounded(px(pill_radius))
                        .bg(if checked {
                            p.accent.subtle_raised
                        } else {
                            TRANSPARENT
                        })
                        .when(!locked, |row| {
                            row.cursor(CursorStyle::PointingHand)
                                .hover(|style| {
                                    if checked {
                                        style.bg(p.accent.subtle_raised)
                                    } else {
                                        style.bg(p.fill.hover_raised)
                                    }
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_option(ix, cx);
                                }))
                        })
                        .child(div().pt(px(1.0)).child(badge))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .flex()
                                        .items_start()
                                        .gap(px(SPACE_2))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex_shrink(1.0)
                                                .debug_selector(move || {
                                                    format!(
                                                        "question-option-label-{opt_label_id}-{ix}"
                                                    )
                                                })
                                                .text_style(if checked {
                                                    TYPE_BODY_STRONG
                                                } else {
                                                    TYPE_BODY_SM
                                                })
                                                .text_color(if checked {
                                                    p.text.primary
                                                } else {
                                                    p.text.secondary
                                                })
                                                .child(option.label.clone()),
                                        )
                                        .when(option.recommended, |row| {
                                            row.child(div().flex_none().child(
                                                Badge::text("Recommended").tone(BadgeTone::Info),
                                            ))
                                        }),
                                )
                                .when_some(option.description.clone(), |col, description| {
                                    col.child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .text_style(TYPE_CAPTION)
                                            .text_color(p.text.secondary)
                                            .child(description),
                                    )
                                }),
                        )
                    }),
            );

        let skip_id = id.clone();
        let skip_sel = id.clone();
        let submit_id = id.clone();
        let submit_sel = id.clone();
        let custom_id = id.clone();
        let prompt_sel = id.clone();
        let toggle_id = id.clone();
        let toggle_sel = id.clone();
        let card_id = id.clone();

        let bottom_row = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .child(
                div()
                    .debug_selector(move || format!("question-custom-{custom_id}"))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .px(px(12.0))
                    .py(px(2.0))
                    .rounded(px(RADIUS_FULL))
                    .bg(if custom_non_empty {
                        p.accent.subtle_raised
                    } else {
                        TRANSPARENT
                    })
                    .child(number_badge(other_number, false, custom_non_empty, p))
                    .child(div().flex_1().min_w_0().child(self.custom_field.clone())),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "question-skip-{skip_id}"
                            ))))
                            .debug_selector(move || format!("button:question-skip-{skip_sel}"))
                            .flex()
                            .items_center()
                            .justify_center()
                            .h(px(30.0))
                            .px(px(12.0))
                            .rounded(px(RADIUS_FULL))
                            .text_style(TYPE_LABEL)
                            .text_color(if locked {
                                p.text.disabled
                            } else {
                                p.text.secondary
                            })
                            .when(!locked, |btn| {
                                btn.cursor(CursorStyle::PointingHand)
                                    .hover(|style| {
                                        style.bg(p.fill.hover_raised).text_color(p.text.primary)
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_skip(window, cx);
                                    }))
                            })
                            .child("Skip"),
                    )
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "question-submit-{submit_id}"
                            ))))
                            .debug_selector(move || format!("button:question-submit-{submit_sel}"))
                            .flex()
                            .items_center()
                            .justify_center()
                            .h(px(30.0))
                            .px(px(14.0))
                            .rounded(px(RADIUS_FULL))
                            .text_style(TYPE_LABEL)
                            .bg(if can_submit {
                                p.accent.r#default
                            } else {
                                p.fill.disabled
                            })
                            .text_color(if can_submit {
                                p.text.on_accent
                            } else {
                                p.text.disabled
                            })
                            .when(can_submit, |btn| {
                                btn.cursor(CursorStyle::PointingHand)
                                    .hover(|style| style.bg(p.accent.hover))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_current(window, cx);
                                    }))
                            })
                            .child(if sending { "Sending…" } else { "Submit ↵" }),
                    ),
            );

        let header_row = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(SPACE_2))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_start()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .pt(px(2.0))
                            .child(
                                Icon::new(IconName::CircleHelp)
                                    .size(IconSize::Small)
                                    .color(p.text.secondary),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top(px(1.0))
                                    .right(px(-1.0))
                                    .size(px(5.0))
                                    .rounded(px(RADIUS_FULL))
                                    .bg(p.accent.r#default),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_1))
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .debug_selector(move || format!("question-prompt-{prompt_sel}"))
                                    .text_style(TYPE_BODY_STRONG)
                                    .text_color(p.text.primary)
                                    .child(self.question.prompt.clone()),
                            )
                            .when(self.question.multi, |col| {
                                col.child(
                                    div().flex().child(
                                        Badge::text("Multi-select").tone(BadgeTone::Neutral),
                                    ),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "question-toggle-{toggle_id}"
                    ))))
                    .debug_selector(move || format!("question-toggle-{toggle_sel}"))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.0))
                    .rounded(px(RADIUS_FULL))
                    .cursor(CursorStyle::PointingHand)
                    .hover(|style| style.bg(p.fill.hover_raised))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.collapsed = !this.collapsed;
                        cx.notify();
                    }))
                    .child(
                        Icon::new(if self.collapsed {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size(IconSize::Small)
                        .color(p.text.secondary),
                    ),
            );

        div()
            .debug_selector(move || format!("question-card-{card_id}"))
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .px(px(16.0))
            .py(px(14.0))
            .rounded(px(CARD_RADIUS))
            .bg(p.surface.raised)
            .border_1()
            .border_color(p.border.default)
            .child(header_row)
            .when(!self.collapsed, |card| {
                card.when_some(self.question.context.clone(), |card, context| {
                    card.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .pl(px(24.0))
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.secondary)
                            .child(context),
                    )
                })
                .when(!self.question.options.is_empty(), |card| {
                    card.child(options_list)
                })
                .child(bottom_row)
                .when_some(self.host_unreachable.clone(), |card, host| {
                    card.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .pl(px(12.0))
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.secondary)
                            .child(format!(
                                "Can't reach {host}. Your answer would not reach the agent."
                            )),
                    )
                })
            })
    }
}

fn number_badge(number: usize, show_check: bool, active: bool, p: Palette) -> Div {
    let badge = div()
        .flex_none()
        .size(px(20.0))
        .rounded(px(RADIUS_SM))
        .border_1()
        .border_color(if active {
            p.accent.r#default
        } else {
            p.border.subtle
        })
        .bg(if active {
            p.accent.r#default
        } else {
            p.surface.sunken
        })
        .flex()
        .items_center()
        .justify_center()
        .text_style(TYPE_CAPTION);
    if show_check {
        badge.child(
            Icon::new(IconName::Check)
                .size(IconSize::XSmall)
                .color(p.text.on_accent),
        )
    } else {
        badge
            .text_color(if active {
                p.text.on_accent
            } else {
                p.text.secondary
            })
            .child(number.to_string())
    }
}

fn answered_card(id: &SharedString, question: &QuestionRow, p: Palette) -> AnyElement {
    let card_id = id.clone();
    div()
        .debug_selector(move || format!("question-card-answered-{card_id}"))
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .px(px(16.0))
        .py(px(10.0))
        .rounded(px(CARD_RADIUS))
        .bg(p.surface.raised)
        .border_1()
        .border_color(p.border.subtle)
        .child(
            div()
                .w_full()
                .min_w_0()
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
                        .flex_1()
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
                    .w_full()
                    .min_w_0()
                    .pl(px(SPACE_3))
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.secondary)
                    .child(summary),
            )
        })
        .into_any_element()
}
