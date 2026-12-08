//! Interactive shared checklist card rendered inside the chat transcript (AG-32).

use std::collections::{HashMap, HashSet};

use gpui::prelude::*;
use gpui::{AnyElement, App, Entity, SharedString, Window, div, px};

use crate::components::button::{Button, ButtonSize, ButtonVariant};
use crate::components::checkbox::Checkbox;
use crate::components::text_field::TextField;
use crate::theme::TextStyled;
use crate::tokens::{
    LAYOUT_CONVERSATION_READING, Palette, RADIUS_LG, RADIUS_MD, SPACE_1, SPACE_2, SPACE_3,
    TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION,
};

use super::{TranscriptAction, TranscriptActionHandler};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChecklistEntryRow {
    pub id: SharedString,
    pub text: SharedString,
    pub done: bool,
    pub note: Option<SharedString>,
    pub updated_by: Option<SharedString>,
    pub updated_at: Option<SharedString>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChecklistRow {
    pub title: Option<SharedString>,
    pub entries: Vec<ChecklistEntryRow>,
    pub unseen_updates: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChecklistAction {
    Toggle {
        entry_id: SharedString,
        done: bool,
    },
    SetNote {
        entry_id: SharedString,
        note: SharedString,
    },
    AddItem {
        text: SharedString,
    },
    RemoveItem {
        entry_id: SharedString,
    },
    SendUpdates,
}

struct ChecklistUiState {
    editing_notes: HashSet<SharedString>,
    note_fields: HashMap<SharedString, Entity<TextField>>,
    add_field: Entity<TextField>,
}

impl ChecklistUiState {
    fn new(cx: &mut App) -> Self {
        let add_field = cx.new(|cx| TextField::new(cx).placeholder("Add checklist item..."));
        Self {
            editing_notes: HashSet::new(),
            note_fields: HashMap::new(),
            add_field,
        }
    }

    fn note_field_for(
        &mut self,
        entry_id: &SharedString,
        initial: Option<&SharedString>,
        cx: &mut App,
    ) -> Entity<TextField> {
        if let Some(existing) = self.note_fields.get(entry_id) {
            return existing.clone();
        }
        let seed = initial.map(|text| text.as_ref()).unwrap_or("").to_owned();
        let field = cx.new(|cx| {
            TextField::new(cx)
                .placeholder("Add a note...")
                .with_text(seed)
        });
        self.note_fields.insert(entry_id.clone(), field.clone());
        field
    }
}

pub fn checklist_card(
    id: &SharedString,
    checklist: &ChecklistRow,
    host: Option<&SharedString>,
    on_action: Option<TranscriptActionHandler>,
    window: &mut Window,
    cx: &mut App,
    p: Palette,
) -> AnyElement {
    let state = window.use_keyed_state(
        SharedString::from(format!("checklist-ui-{id}")),
        cx,
        |_, cx| ChecklistUiState::new(cx),
    );
    let host_unreachable = host.is_some();
    let done_count = checklist.entries.iter().filter(|entry| entry.done).count();
    let total_count = checklist.entries.len();
    let title: SharedString = checklist
        .title
        .clone()
        .filter(|text| !text.trim().is_empty())
        .unwrap_or_else(|| "Shared checklist".into());
    let progress = SharedString::from(format!("{done_count} of {total_count}"));

    let send_button = if checklist.unseen_updates > 0 {
        let label = if checklist.unseen_updates == 1 {
            "Send 1 update"
        } else {
            "Send updates"
        };
        let row_id = id.clone();
        let handler = on_action.clone();
        Some(
            Button::new(format!("checklist-send-{id}"), label)
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .disabled(host_unreachable)
                .on_click(move |window, cx| {
                    if let Some(handler) = handler.as_ref() {
                        handler(
                            TranscriptAction::Checklist {
                                row_id: row_id.clone(),
                                action: ChecklistAction::SendUpdates,
                            },
                            window,
                            cx,
                        );
                    }
                }),
        )
    } else {
        None
    };

    let add_field = state.read(cx).add_field.clone();
    let entries: Vec<AnyElement> = checklist
        .entries
        .iter()
        .map(|entry| {
            let entry_id = entry.id.clone();
            let row_id = id.clone();
            let toggle_handler = on_action.clone();
            let checkbox = Checkbox::new(format!("checklist-check-{id}-{entry_id}"), entry.done)
                .label(entry.text.clone())
                .disabled(host_unreachable)
                .on_change(move |checked, window, cx| {
                    if let Some(handler) = toggle_handler.as_ref() {
                        handler(
                            TranscriptAction::Checklist {
                                row_id: row_id.clone(),
                                action: ChecklistAction::Toggle {
                                    entry_id: entry_id.clone(),
                                    done: checked,
                                },
                            },
                            window,
                            cx,
                        );
                    }
                });

            let editing = state.read(cx).editing_notes.contains(&entry.id);
            let note_button_label = if editing {
                "Close"
            } else if entry.note.is_some() {
                "Edit note"
            } else {
                "Add note"
            };

            let state_for_note_btn = state.clone();
            let entry_for_note_btn = entry.id.clone();
            let initial_note = entry.note.clone();
            let note_toggle_btn = Button::new(
                format!("checklist-note-toggle-{id}-{}", entry.id),
                note_button_label,
            )
            .variant(ButtonVariant::Ghost)
            .size(ButtonSize::Compact)
            .disabled(host_unreachable)
            .on_click(move |window, cx| {
                state_for_note_btn.update(cx, |ui, cx| {
                    if !ui.editing_notes.remove(&entry_for_note_btn) {
                        let field =
                            ui.note_field_for(&entry_for_note_btn, initial_note.as_ref(), cx);
                        let seed = initial_note
                            .as_ref()
                            .map(|text| text.as_ref())
                            .unwrap_or("")
                            .to_owned();
                        field.update(cx, |input, cx| input.set_text(seed, window, cx));
                        ui.editing_notes.insert(entry_for_note_btn.clone());
                    }
                });
                window.refresh();
            });

            let remove_row_id = id.clone();
            let remove_entry_id = entry.id.clone();
            let remove_handler = on_action.clone();
            let remove_btn = Button::new(format!("checklist-remove-{id}-{}", entry.id), "Remove")
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .disabled(host_unreachable)
                .on_click(move |window, cx| {
                    if let Some(handler) = remove_handler.as_ref() {
                        handler(
                            TranscriptAction::Checklist {
                                row_id: remove_row_id.clone(),
                                action: ChecklistAction::RemoveItem {
                                    entry_id: remove_entry_id.clone(),
                                },
                            },
                            window,
                            cx,
                        );
                    }
                });

            let note_display = entry
                .note
                .as_ref()
                .filter(|n| !n.trim().is_empty())
                .map(|note| {
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child(note.clone())
                });

            let meta_display = entry.updated_by.as_ref().map(|who| {
                let text = match entry.updated_at.as_ref() {
                    Some(when) if !when.trim().is_empty() => format!("Updated by {who} · {when}"),
                    _ => format!("Updated by {who}"),
                };
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.tertiary)
                    .child(text)
            });

            let note_editor = if editing {
                let field = state.update(cx, |ui, cx| {
                    ui.note_field_for(&entry.id, entry.note.as_ref(), cx)
                });
                let save_state = state.clone();
                let save_field = field.clone();
                let save_row_id = id.clone();
                let save_entry_id = entry.id.clone();
                let save_handler = on_action.clone();
                let save_btn = Button::new(
                    format!("checklist-note-save-{id}-{}", entry.id),
                    "Save note",
                )
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .disabled(host_unreachable)
                .on_click(move |window, cx| {
                    let text = save_field.read(cx).text().trim().to_owned();
                    save_state.update(cx, |ui, _| {
                        ui.editing_notes.remove(&save_entry_id);
                    });
                    if let Some(handler) = save_handler.as_ref() {
                        handler(
                            TranscriptAction::Checklist {
                                row_id: save_row_id.clone(),
                                action: ChecklistAction::SetNote {
                                    entry_id: save_entry_id.clone(),
                                    note: text.into(),
                                },
                            },
                            window,
                            cx,
                        );
                    }
                });

                Some(
                    div()
                        .pl(px(SPACE_3))
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .child(div().flex_1().min_w_0().child(field))
                        .child(save_btn),
                )
            } else {
                None
            };

            let row_sel = id.clone();
            let entry_sel = entry.id.clone();
            div()
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .py(px(SPACE_1))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .debug_selector(move || {
                                    format!("checklist-check-{row_sel}-{entry_sel}")
                                })
                                .child(checkbox),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_1))
                                .child(note_toggle_btn)
                                .child(remove_btn),
                        ),
                )
                .children(note_display)
                .children(meta_display)
                .children(note_editor)
                .into_any_element()
        })
        .collect();
    let add_field_for_click = add_field.clone();
    let add_row_id = id.clone();
    let add_handler = on_action.clone();
    let add_btn = Button::new(format!("checklist-add-{id}"), "Add item")
        .variant(ButtonVariant::Secondary)
        .size(ButtonSize::Compact)
        .disabled(host_unreachable)
        .on_click(move |window, cx| {
            let text = add_field_for_click.read(cx).text().trim().to_owned();
            if text.is_empty() {
                return;
            }
            add_field_for_click.update(cx, |field, cx| field.clear_text(window, cx));
            if let Some(handler) = add_handler.as_ref() {
                handler(
                    TranscriptAction::Checklist {
                        row_id: add_row_id.clone(),
                        action: ChecklistAction::AddItem { text: text.into() },
                    },
                    window,
                    cx,
                );
            }
        });

    let unseen_banner = (checklist.unseen_updates > 0).then(|| {
        div()
            .px(px(SPACE_2))
            .py(px(SPACE_1))
            .rounded(px(RADIUS_MD))
            .bg(p.surface.sunken)
            .text_style(TYPE_CAPTION)
            .text_color(p.text.secondary)
            .child(format!(
                "{} unsent checklist change(s) will attach to your next prompt",
                checklist.unseen_updates
            ))
    });

    let debug_id = id.clone();
    div()
        .w_full()
        .max_w(px(LAYOUT_CONVERSATION_READING))
        .child(
            div()
                .debug_selector(move || format!("transcript-checklist-{debug_id}"))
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
                                    div()
                                        .text_style(TYPE_BODY_STRONG)
                                        .text_color(p.text.primary)
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_style(TYPE_CAPTION)
                                        .tabular_figures()
                                        .text_color(p.text.secondary)
                                        .child(progress),
                                ),
                        )
                        .children(send_button),
                )
                .children(unseen_banner)
                .children(entries)
                .child(
                    div()
                        .pt(px(SPACE_1))
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .child(div().flex_1().min_w_0().child(add_field))
                        .child(add_btn),
                ),
        )
        .into_any_element()
}
