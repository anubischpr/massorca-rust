//! Interactive question card rendered inside the chat transcript (AG-34).

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{AnyElement, App, Entity, SharedString, Window, div, px};

use crate::components::button::{Button, ButtonSize, ButtonVariant};
use crate::components::checkbox::Checkbox;
use crate::components::radio::{RadioGroup, RadioOption};
use crate::components::text_field::TextField;
use crate::theme::TextStyled;
use crate::tokens::{
    LAYOUT_CONVERSATION_READING, Palette, RADIUS_LG, SPACE_1, SPACE_2, SPACE_3, TYPE_BODY_SM,
    TYPE_BODY_STRONG, TYPE_CAPTION,
};

use super::{TranscriptAction, TranscriptActionHandler};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionOptionRow {
    pub label: SharedString,
    pub description: Option<SharedString>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuestionRowState {
    Pending,
    Answered,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionRow {
    pub request_id: SharedString,
    pub question: SharedString,
    pub options: Vec<QuestionOptionRow>,
    pub multi_select: bool,
    pub allow_free_text: bool,
    pub state: QuestionRowState,
    pub answer_summary: Option<SharedString>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionAnswer {
    pub selected: Vec<SharedString>,
    pub free_text: Option<SharedString>,
}

struct QuestionUiState {
    selected_single: Option<usize>,
    selected_multi: HashSet<usize>,
    free_text: Entity<TextField>,
}

impl QuestionUiState {
    fn new(cx: &mut App) -> Self {
        let free_text = cx.new(|cx| TextField::new(cx).placeholder("Type your answer..."));
        Self {
            selected_single: None,
            selected_multi: HashSet::new(),
            free_text,
        }
    }
}

pub fn question_card(
    id: &SharedString,
    question: &QuestionRow,
    host: Option<&SharedString>,
    on_action: Option<TranscriptActionHandler>,
    window: &mut Window,
    cx: &mut App,
    p: Palette,
) -> AnyElement {
    let debug_id = question.request_id.clone();
    if question.state != QuestionRowState::Pending {
        let badge = match question.state {
            QuestionRowState::Answered => "Answered",
            QuestionRowState::Cancelled => "Cancelled",
            QuestionRowState::Pending => "",
        };
        let summary = question.answer_summary.clone().map(|text| {
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child(text)
        });
        return div()
            .w_full()
            .max_w(px(LAYOUT_CONVERSATION_READING))
            .child(
                div()
                    .debug_selector(move || format!("transcript-question-{debug_id}"))
                    .w_full()
                    .rounded(px(RADIUS_LG))
                    .bg(p.surface.raised)
                    .border_1()
                    .border_color(p.border.subtle)
                    .p(px(SPACE_3))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .text_style(TYPE_BODY_STRONG)
                                    .text_color(p.text.primary)
                                    .child(question.question.clone()),
                            )
                            .child(
                                div()
                                    .text_style(TYPE_CAPTION)
                                    .text_color(p.text.tertiary)
                                    .child(badge),
                            ),
                    )
                    .children(summary),
            )
            .into_any_element();
    }

    let state = window.use_keyed_state(
        SharedString::from(format!("question-ui-{id}")),
        cx,
        |_, cx| QuestionUiState::new(cx),
    );
    let host_unreachable = host.is_some();

    let selection_ui: Option<AnyElement> = if question.options.is_empty() {
        None
    } else if question.multi_select {
        let selected_multi = state.read(cx).selected_multi.clone();
        let boxes = question.options.iter().enumerate().map(|(index, opt)| {
            let state_ref = state.clone();
            let mut cb = Checkbox::new(
                format!("question-opt-{}-{}", question.request_id, index),
                selected_multi.contains(&index),
            )
            .label(opt.label.clone())
            .disabled(host_unreachable)
            .on_change(move |checked, window, cx| {
                state_ref.update(cx, |ui, _| {
                    if checked {
                        ui.selected_multi.insert(index);
                    } else {
                        ui.selected_multi.remove(&index);
                    }
                });
                window.refresh();
            });
            if let Some(desc) = opt.description.as_ref() {
                cb = cb.helper(desc.clone());
            }
            let req_sel = question.request_id.clone();
            div()
                .debug_selector(move || format!("question-opt-{req_sel}-{index}"))
                .child(cb)
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .children(boxes)
                .into_any_element(),
        )
    } else {
        let selected_single = state.read(cx).selected_single;
        let options = question
            .options
            .iter()
            .map(|opt| {
                let mut item = RadioOption::new(opt.label.clone());
                if let Some(desc) = opt.description.as_ref() {
                    item = item.helper(desc.clone());
                }
                item
            })
            .collect();
        let state_ref = state.clone();
        let req_sel = question.request_id.clone();
        Some(
            div()
                .debug_selector(move || format!("question-radio-{req_sel}"))
                .child(
                    RadioGroup::new(format!("question-radio-{}", question.request_id), options)
                        .selected(selected_single)
                        .disabled(host_unreachable)
                        .on_change(move |index, window, cx| {
                            state_ref.update(cx, |ui, _| ui.selected_single = Some(index));
                            window.refresh();
                        }),
                )
                .into_any_element(),
        )
    };

    let show_free_text = question.allow_free_text || question.options.is_empty();
    let free_text_entity = state.read(cx).free_text.clone();
    let free_text_row = show_free_text.then(|| free_text_entity.clone());

    let has_selection = if question.multi_select {
        !state.read(cx).selected_multi.is_empty()
    } else {
        state.read(cx).selected_single.is_some()
    };
    let has_text = show_free_text && !free_text_entity.read(cx).text().trim().is_empty();
    let can_submit = !host_unreachable && (has_selection || has_text);

    let req_id = question.request_id.clone();
    let multi_select = question.multi_select;
    let options_for_submit = question.options.clone();
    let state_for_submit = state.clone();
    let free_text_for_submit = free_text_entity;
    let submit_btn = Button::new(
        format!("question-submit-{}", question.request_id),
        "Send answer",
    )
    .variant(ButtonVariant::Primary)
    .size(ButtonSize::Compact)
    .disabled(!can_submit)
    .on_click(move |window, cx| {
        let ui = state_for_submit.read(cx);
        let mut selected = Vec::new();
        if multi_select {
            for (index, opt) in options_for_submit.iter().enumerate() {
                if ui.selected_multi.contains(&index) {
                    selected.push(opt.label.clone());
                }
            }
        } else if let Some(index) = ui.selected_single
            && let Some(opt) = options_for_submit.get(index)
        {
            selected.push(opt.label.clone());
        }
        let free_text = show_free_text
            .then(|| free_text_for_submit.read(cx).text().trim().to_owned())
            .filter(|text| !text.is_empty())
            .map(SharedString::from);
        if selected.is_empty() && free_text.is_none() {
            return;
        }
        if let Some(handler) = on_action.as_ref() {
            handler(
                TranscriptAction::Question {
                    request_id: req_id.clone(),
                    answer: QuestionAnswer {
                        selected,
                        free_text,
                    },
                },
                window,
                cx,
            );
        }
    });

    div()
        .w_full()
        .max_w(px(LAYOUT_CONVERSATION_READING))
        .child(
            div()
                .debug_selector(move || format!("transcript-question-{debug_id}"))
                .w_full()
                .rounded(px(RADIUS_LG))
                .bg(p.surface.raised)
                .border_1()
                .border_color(p.border.r#default)
                .p(px(SPACE_3))
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .text_style(TYPE_BODY_STRONG)
                        .text_color(p.text.primary)
                        .child(question.question.clone()),
                )
                .children(selection_ui)
                .children(free_text_row)
                .child(div().flex().justify_end().child(submit_btn)),
        )
        .into_any_element()
}
