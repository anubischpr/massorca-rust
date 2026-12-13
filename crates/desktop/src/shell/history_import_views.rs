//! View rendering for the project-level local conversation history import modal (HIST-18,
//! decisions 0157, 0246).

use gpui::prelude::*;
use gpui::{AnyElement, App, WeakEntity, div, px};
use massorca_protocol::methods::history::{Conversation, Role};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::checkbox::Checkbox;
use massorca_ui::components::dialog::{Dialog, DialogWidth};
use massorca_ui::components::scroll_area::ScrollArea;
use massorca_ui::components::segmented_control::{Segment, SegmentedControl, SegmentedSize};
use massorca_ui::tokens::{
    RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, TYPE_BODY, TYPE_BODY_SM, TYPE_CAPTION, TYPE_LABEL,
    TYPE_MONO_SM,
};
use massorca_ui::{ActiveTheme, Icon, IconName, IconSize, TextStyled, Theme};

use super::Shell;
use super::history_import::HistoryImportDialog;
use super::workspace_dialog_views::flow_dialog;
use crate::model::history_import::{
    AgentFilter, HistoryImportModel, PreviewState, ScopeFilter, VENDOR_LOGS_READONLY_NOTE,
    antigravity_reference_note, conversation_title, format_timestamp_ago, is_antigravity,
    kind_badge_label,
};
use crate::model::usage::now_ms;
use crate::model::workspace_flow::{DialogCopy, DialogKind};

const LIST_HEIGHT: f32 = 180.0;
const PREVIEW_HEIGHT: f32 = 136.0;
const PREVIEW_TEXT_LIMIT: usize = 600;

/// Renders the History Import dialog when open.
pub(in crate::shell) fn dialog(
    shell: &Shell,
    weak: &WeakEntity<Shell>,
    cx: &App,
) -> Option<Dialog> {
    let dialog = shell.history_import.as_ref()?;
    let model = &dialog.model;
    let (on_import, on_dismiss) = (weak.clone(), weak.clone());
    let copy = DialogCopy {
        kind: DialogKind::Confirm,
        title: format!("Import local conversations into {}", model.project_name),
        body: VENDOR_LOGS_READONLY_NOTE.to_owned(),
        loss: Vec::new(),
        action: "Import",
    };
    let action_label = model.import_action_label();
    let content = dialog_body(dialog, weak, cx);
    Some(
        flow_dialog(
            "history-import",
            copy,
            model.importing,
            model.import_error.as_deref(),
            cx,
            (
                move |_, cx| {
                    let _ = on_import.update(cx, |shell, cx| shell.submit_history_import(cx));
                },
                move |_, cx| {
                    let _ = on_dismiss.update(cx, |shell, cx| shell.close_history_import(cx));
                },
            ),
            Some(content),
        )
        .action(action_label)
        .width(DialogWidth::Large)
        .closable()
        .action_disabled(!model.can_import()),
    )
}

fn dialog_body(dialog: &HistoryImportDialog, shell: &WeakEntity<Shell>, cx: &App) -> AnyElement {
    let theme = *cx.theme();
    let p = &theme.palette;
    let model = &dialog.model;
    let (project_count, all_count) = model.scope_counts();
    let scope_segments = vec![
        Segment::text(format!("This project ({project_count})")),
        Segment::text(format!("All ({all_count})")),
    ];
    let scope_shell = shell.clone();
    let scope_control = SegmentedControl::new(
        "history-import-scope",
        "history-import-scope-group",
        scope_segments,
    )
    .selected(model.scope.index())
    .size(SegmentedSize::Compact)
    .on_change(move |index, _, cx| {
        let _ = scope_shell.update(cx, |shell, cx| {
            shell.set_history_import_scope(ScopeFilter::from_index(index), cx);
        });
    });

    let agent_segments: Vec<Segment> = AgentFilter::ALL
        .into_iter()
        .map(|filter| Segment::text(filter.label()))
        .collect();
    let filter_shell = shell.clone();
    let filter = SegmentedControl::new(
        "history-import-filter",
        "history-import-filter-group",
        agent_segments,
    )
    .selected(model.filter.index())
    .size(SegmentedSize::Compact)
    .on_change(move |index, _, cx| {
        let _ = filter_shell.update(cx, |shell, cx| {
            shell.set_history_import_filter(AgentFilter::from_index(index), cx);
        });
    });

    let title_section: AnyElement = if model.allows_custom_title() {
        dialog.title.clone().into_any_element()
    } else {
        div()
            .debug_selector(|| "history-import-multi-title-note".to_owned())
            .text_style(TYPE_CAPTION)
            .text_color(p.text.secondary)
            .child("Multiple conversations selected: each imported session keeps its own title.")
            .into_any_element()
    };

    div()
        .debug_selector(|| "history-import-body".to_owned())
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .child(scope_control)
                .child(filter),
        )
        .child(div().w_full().child(dialog.search.clone()))
        .child(list_box(model, shell, &theme))
        .when(model.list_truncated, |col| {
            col.child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.tertiary)
                    .child("Showing the newest conversations within the host read bounds."),
            )
        })
        .child(preview_box(model, &theme))
        .child(title_section)
        .into_any_element()
}

fn list_box(model: &HistoryImportModel, shell: &WeakEntity<Shell>, theme: &Theme) -> AnyElement {
    let p = &theme.palette;
    let box_frame = div()
        .h(px(LIST_HEIGHT))
        .w_full()
        .bg(p.surface.raised)
        .border_1()
        .border_color(p.border.subtle)
        .rounded(px(RADIUS_MD));

    if model.loading_list {
        return box_frame
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .debug_selector(|| "history-import-loading".to_owned())
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child("Reading local conversations…"),
            )
            .into_any_element();
    }

    if let Some(error) = &model.list_error {
        let retry = shell.clone();
        return box_frame
            .p(px(SPACE_3))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(SPACE_2))
            .child(
                div()
                    .debug_selector(|| "history-import-list-error".to_owned())
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.status.danger_fg)
                    .child(error.clone()),
            )
            .child(
                Button::new("history-import-retry", "Retry")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Compact)
                    .on_click(move |_, cx| {
                        let _ = retry.update(cx, |shell, cx| shell.reload_history_list(cx));
                    }),
            )
            .into_any_element();
    }

    let visible = model.filtered_conversations();
    if visible.is_empty() {
        let (_, all_count) = model.scope_counts();
        if model.scope == ScopeFilter::Project && all_count > 0 {
            let show_all = shell.clone();
            return box_frame
                .p(px(SPACE_3))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .debug_selector(|| "history-import-empty".to_owned())
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child(format!(
                            "No local conversations matched {}.",
                            model.project_name
                        )),
                )
                .child(
                    div()
                        .debug_selector(|| "history-import-show-all".to_owned())
                        .child(
                            Button::new(
                                "history-import-show-all-btn",
                                format!("Show all conversations ({all_count})"),
                            )
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Compact)
                            .on_click(move |_, cx| {
                                let _ = show_all.update(cx, |shell, cx| {
                                    shell.set_history_import_scope(ScopeFilter::All, cx);
                                });
                            }),
                        ),
                )
                .into_any_element();
        }
        return box_frame
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .debug_selector(|| "history-import-empty".to_owned())
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child("No matching local conversations found."),
            )
            .into_any_element();
    }

    let summary = model.selection_summary();
    let toggle_all_shell = shell.clone();
    let clear_shell = shell.clone();
    let select_all_label = format!("Select all ({})", summary.visible_total);
    let list_header = div()
        .px(px(SPACE_2))
        .py(px(SPACE_1))
        .border_b_1()
        .border_color(p.border.subtle)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(SPACE_2))
        .child(
            div()
                .debug_selector(|| "history-import-select-all".to_owned())
                .child(
                    Checkbox::new(
                        "history-import-select-all-box",
                        summary.all_visible_checked(),
                    )
                    .indeterminate(summary.some_visible_checked())
                    .label(select_all_label)
                    .disabled(model.importing)
                    .on_change(move |_, _, cx| {
                        let _ = toggle_all_shell.update(cx, |shell, cx| {
                            shell.toggle_select_all_history_conversations(cx);
                        });
                    }),
                ),
        )
        .when(summary.total_checked > 0, |row| {
            row.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .debug_selector(|| "history-import-selected-count".to_owned())
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.secondary)
                            .child(format!("{} selected", summary.total_checked)),
                    )
                    .child(
                        Button::new("history-import-clear-selection", "Clear")
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::Compact)
                            .disabled(model.importing)
                            .on_click(move |_, cx| {
                                let _ = clear_shell
                                    .update(cx, |shell, cx| shell.clear_history_selection(cx));
                            }),
                    ),
            )
        });

    let now = now_ms();
    let selected = model.selected_id.as_deref();
    let show_project_badge = model.scope == ScopeFilter::All;
    let rows = visible.into_iter().enumerate().fold(
        div().flex().flex_col().p(px(SPACE_1)).gap(px(SPACE_1)),
        |col, (index, conv)| {
            let is_selected = selected == Some(conv.id.as_str());
            let is_checked = model.is_checked(&conv.id);
            let matches_project = show_project_badge && model.conversation_matches_project(conv);
            col.child(conversation_row(
                index,
                conv,
                is_selected,
                is_checked,
                matches_project,
                model.importing,
                now,
                shell,
                theme,
            ))
        },
    );

    box_frame
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(list_header)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .child(ScrollArea::new("history-import-list").child(rows)),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn conversation_row(
    index: usize,
    conv: &Conversation,
    selected: bool,
    checked: bool,
    show_project_badge: bool,
    disabled: bool,
    now: i64,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = &theme.palette;
    let select_id = conv.id.clone();
    let check_id = conv.id.clone();
    let select_shell = shell.clone();
    let check_shell = shell.clone();
    let folder = conv
        .project
        .as_deref()
        .filter(|path| !path.trim().is_empty())
        .unwrap_or("No project folder")
        .to_owned();
    let ago = format_timestamp_ago(conv, now);
    let badge_tone = if conv.kind == "antigravity" {
        BadgeTone::Info
    } else {
        BadgeTone::Neutral
    };

    let mut wrapper = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(SPACE_1))
        .px(px(SPACE_2))
        .py(px(SPACE_1))
        .rounded(px(RADIUS_MD));
    wrapper = if selected {
        wrapper.bg(p.fill.selected_raised)
    } else {
        let hover_bg = p.fill.hover_raised;
        wrapper.hover(move |style| style.bg(hover_bg))
    };

    let checkbox = div()
        .flex_none()
        .debug_selector(move || format!("history-import-check-{index}"))
        .child(
            Checkbox::new(("history-import-check-box", index), checked)
                .disabled(disabled)
                .on_change(move |_, _, cx| {
                    let id = check_id.clone();
                    let _ = check_shell.update(cx, |shell, cx| {
                        shell.toggle_history_conversation_checked(id, cx);
                    });
                }),
        );

    let body = div()
        .id(("history-import-row", index))
        .debug_selector(move || format!("history-import-row-{index}"))
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            let id = select_id.clone();
            let _ = select_shell.update(cx, |shell, cx| shell.select_history_conversation(id, cx));
        })
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(SPACE_2))
                .min_w_0()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_style(TYPE_BODY)
                        .text_color(p.text.primary)
                        .child(conversation_title(conv).to_owned()),
                )
                .when(show_project_badge, |row| {
                    row.child(Badge::tag("Project").tone(BadgeTone::Success))
                })
                .child(Badge::tag(kind_badge_label(&conv.kind).to_owned()).tone(badge_tone))
                .child(
                    div()
                        .flex_none()
                        .tabular_figures()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child(ago),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(SPACE_2))
                .min_w_0()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_style(TYPE_MONO_SM)
                        .text_color(p.text.tertiary)
                        .child(folder),
                )
                .child(
                    div()
                        .flex_none()
                        .tabular_figures()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child(format!("{} msgs", conv.message_count)),
                ),
        );

    wrapper.child(checkbox).child(body).into_any_element()
}

fn preview_box(model: &HistoryImportModel, theme: &Theme) -> AnyElement {
    let p = &theme.palette;
    let frame = div()
        .h(px(PREVIEW_HEIGHT))
        .w_full()
        .bg(p.surface.raised)
        .border_1()
        .border_color(p.border.subtle)
        .rounded(px(RADIUS_MD));

    let Some(preview) = &model.preview else {
        return frame
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.tertiary)
                    .child("Select a conversation to preview."),
            )
            .into_any_element();
    };

    match preview {
        PreviewState::Loading(_) => frame
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .debug_selector(|| "history-import-preview-loading".to_owned())
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child("Loading message preview…"),
            )
            .into_any_element(),
        PreviewState::Error { message, .. } => frame
            .p(px(SPACE_3))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .debug_selector(|| "history-import-preview-error".to_owned())
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.status.danger_fg)
                    .child(message.clone()),
            )
            .into_any_element(),
        PreviewState::AntigravityReference(conv) => frame
            .p(px(SPACE_3))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(SPACE_2))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        Icon::new(IconName::Link)
                            .size(IconSize::Small)
                            .color(p.text.secondary),
                    )
                    .child(
                        div()
                            .debug_selector(|| "history-import-antigravity-ref".to_owned())
                            .text_style(TYPE_LABEL)
                            .text_color(p.text.primary)
                            .child(antigravity_reference_note(conv)),
                    ),
            )
            .child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child("Zero copied turns: MassOrca stores a terminal reference to this Antigravity conversation and launches `agy --conversation` when resumed."),
            )
            .into_any_element(),
        PreviewState::Loaded(shown) => {
            let mut header_note = format!("{} messages", shown.total_messages);
            if shown.next_offset.is_some() || !shown.complete {
                header_note.push_str(&format!(" (showing first {})", shown.messages.len()));
            }
            let agy_banner = is_antigravity(&shown.conversation).then(|| {
                div()
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .border_b_1()
                    .border_color(p.border.subtle)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(SPACE_1))
                    .child(
                        Icon::new(IconName::Link)
                            .size(IconSize::Small)
                            .color(p.text.secondary),
                    )
                    .child(
                        div()
                            .debug_selector(|| "history-import-antigravity-ref".to_owned())
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.secondary)
                            .child(antigravity_reference_note(&shown.conversation)),
                    )
            });
            let messages = shown.messages.iter().fold(
                div()
                    .debug_selector(|| "history-import-preview-messages".to_owned())
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .p(px(SPACE_2)),
                |col, msg| {
                    let role = match msg.role {
                        Role::User => "User",
                        Role::Assistant => "Assistant",
                        Role::Unknown => "Other",
                    };
                    let snippet = preview_snippet(&msg.text);
                    col.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_style(TYPE_CAPTION)
                                    .text_color(p.text.tertiary)
                                    .child(role),
                            )
                            .child(
                                div()
                                    .text_style(TYPE_BODY_SM)
                                    .text_color(p.text.primary)
                                    .child(snippet),
                            ),
                    )
                },
            );
            frame
                .overflow_hidden()
                .flex()
                .flex_col()
                .when_some(agy_banner, |col, banner| col.child(banner))
                .child(
                    div()
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .border_b_1()
                        .border_color(p.border.subtle)
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child(header_note),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(ScrollArea::new("history-import-preview").child(messages)),
                )
                .into_any_element()
        }
    }
}

fn preview_snippet(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= PREVIEW_TEXT_LIMIT {
        return trimmed.to_owned();
    }
    let mut clipped: String = trimmed.chars().take(PREVIEW_TEXT_LIMIT).collect();
    clipped.push('…');
    clipped
}
