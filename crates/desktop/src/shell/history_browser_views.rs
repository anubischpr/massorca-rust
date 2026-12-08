//! View rendering for the dedicated Past Sessions browser page (HIST-01, decisions 0157, 0246).

use gpui::prelude::*;
use gpui::{AnyElement, App, Entity, WeakEntity, div, px};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::banner::{Banner, BannerVariant};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::empty_state::{EmptyState, EmptyStateVariant};
use massorca_ui::components::scroll_area::ScrollArea;
use massorca_ui::components::search_field::SearchField;
use massorca_ui::components::segmented_control::{Segment, SegmentedControl, SegmentedSize};
use massorca_ui::tokens::{
    LAYOUT_PAGE_DEFAULT, RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_6, TYPE_BODY_SM,
    TYPE_CAPTION, TYPE_HEADING, TYPE_LABEL, TYPE_MONO_SM, TYPE_OVERLINE, TYPE_TITLE_SM,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};

use super::Shell;
use super::history_import_views::{conversation_row, preview_panel};
use crate::model::history_browser::{
    HistoryBrowserModel, HistoryGroupBy, HistoryScopeContext, HistorySortBy, ScopeFilter,
};
use crate::model::history_import::{
    AgentFilter, VENDOR_LOGS_READONLY_NOTE, conversation_title, format_timestamp_ago,
    kind_badge_label,
};
use crate::model::usage::now_ms;

/// Frame data passed to [`page`] to render the dedicated Past Sessions browser.
pub(super) struct HistoryBrowserFrame {
    pub(super) model: HistoryBrowserModel,
    pub(super) search: Entity<SearchField>,
    pub(super) scope_context: HistoryScopeContext,
    pub(super) connected: bool,
    pub(super) history_offered: bool,
    pub(super) history_import_offered: bool,
    pub(super) shell: WeakEntity<Shell>,
}

/// Renders the dedicated Past Sessions browser page on the Canvas.
pub(super) fn page(frame: &HistoryBrowserFrame, cx: &App) -> AnyElement {
    let theme = *cx.theme();
    let p = &theme.palette;
    let model = &frame.model;

    let refresh_shell = frame.shell.clone();
    let refresh_disabled = !frame.connected || !frame.history_offered || model.loading_list;
    let header = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(SPACE_3))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .text_style(TYPE_HEADING)
                        .text_color(p.text.primary)
                        .child("Session history"),
                )
                .child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child(VENDOR_LOGS_READONLY_NOTE),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(SPACE_2))
                .child(div().w(px(280.0)).child(frame.search.clone()))
                .child(
                    Button::new("history-browser-refresh", "Refresh")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Default)
                        .leading_icon(IconName::RefreshCw)
                        .disabled(refresh_disabled)
                        .on_click(move |_, cx| {
                            let _ = refresh_shell
                                .update(cx, |shell, cx| shell.reload_history_browser_list(cx));
                        }),
                ),
        );

    let toolbar = filter_toolbar(frame, &theme);

    let mut content = div()
        .debug_selector(|| "history-browser-page".to_owned())
        .w_full()
        .max_w(px(LAYOUT_PAGE_DEFAULT))
        .h_full()
        .flex()
        .flex_col()
        .gap(px(SPACE_4))
        .p(px(SPACE_6))
        .child(header)
        .child(toolbar);

    if !frame.connected {
        content = content.child(Banner::new(
            "history-browser-offline",
            BannerVariant::Warning,
            "Connect to MassOrca to browse local session history.",
        ));
    } else if !frame.history_offered {
        content = content.child(Banner::new(
            "history-browser-unsupported",
            BannerVariant::Info,
            "This service does not offer local session history (`history/1`) yet.",
        ));
    }

    if model.list_truncated {
        content = content.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child("Showing the newest conversations within the host read bounds."),
        );
    }

    content = content.child(
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_row()
            .gap(px(SPACE_4))
            .child(left_list_pane(frame, &theme))
            .child(right_detail_pane(frame, &theme)),
    );

    div()
        .id("history-browser-root")
        .size_full()
        .flex()
        .justify_center()
        .child(content)
        .into_any_element()
}

fn filter_toolbar(frame: &HistoryBrowserFrame, theme: &Theme) -> AnyElement {
    let p = &theme.palette;
    let model = &frame.model;
    let ctx = &frame.scope_context;

    let scope_segments: Vec<Segment> = ScopeFilter::ALL
        .into_iter()
        .map(|scope| {
            let disabled = match scope {
                ScopeFilter::All => false,
                ScopeFilter::CurrentWorkspace => !ctx.has_workspace_scope(),
                ScopeFilter::CurrentProject => !ctx.has_project_scope(),
            };
            Segment::text(scope.label()).disabled(disabled)
        })
        .collect();
    let scope_shell = frame.shell.clone();
    let scope_control =
        SegmentedControl::new("history-browser-scope", "Scope filter", scope_segments)
            .selected(model.scope.index())
            .size(SegmentedSize::Compact)
            .on_change(move |index, _, cx| {
                let _ = scope_shell.update(cx, |shell, cx| {
                    shell.set_history_browser_scope(ScopeFilter::from_index(index), cx);
                });
            });

    let agent_segments: Vec<Segment> = AgentFilter::ALL
        .into_iter()
        .map(|agent| Segment::text(agent.label()))
        .collect();
    let agent_shell = frame.shell.clone();
    let agent_control =
        SegmentedControl::new("history-browser-agent", "Agent filter", agent_segments)
            .selected(model.agent.index())
            .size(SegmentedSize::Compact)
            .on_change(move |index, _, cx| {
                let _ = agent_shell.update(cx, |shell, cx| {
                    shell.set_history_browser_agent(AgentFilter::from_index(index), cx);
                });
            });

    let group_segments: Vec<Segment> = HistoryGroupBy::ALL
        .into_iter()
        .map(|group| Segment::text(group.label()))
        .collect();
    let group_shell = frame.shell.clone();
    let group_control = SegmentedControl::new("history-browser-group", "Group by", group_segments)
        .selected(model.group_by.index())
        .size(SegmentedSize::Compact)
        .on_change(move |index, _, cx| {
            let _ = group_shell.update(cx, |shell, cx| {
                shell.set_history_browser_group(HistoryGroupBy::from_index(index), cx);
            });
        });

    let sort_segments: Vec<Segment> = HistorySortBy::ALL
        .into_iter()
        .map(|sort| Segment::text(sort.label()))
        .collect();
    let sort_shell = frame.shell.clone();
    let sort_control = SegmentedControl::new("history-browser-sort", "Sort by", sort_segments)
        .selected(model.sort_by.index())
        .size(SegmentedSize::Compact)
        .on_change(move |index, _, cx| {
            let _ = sort_shell.update(cx, |shell, cx| {
                shell.set_history_browser_sort(HistorySortBy::from_index(index), cx);
            });
        });

    let labelled = |label: &'static str, control: SegmentedControl| {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_1))
            .child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.tertiary)
                    .child(label),
            )
            .child(control)
    };

    div()
        .debug_selector(|| "history-browser-toolbar".to_owned())
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(SPACE_4))
        .child(labelled("Scope", scope_control))
        .child(labelled("Agent", agent_control))
        .child(labelled("Group", group_control))
        .child(labelled("Sort", sort_control))
        .into_any_element()
}

fn left_list_pane(frame: &HistoryBrowserFrame, theme: &Theme) -> AnyElement {
    let p = &theme.palette;
    let model = &frame.model;
    let box_frame = div()
        .flex_1()
        .min_w(px(300.0))
        .h_full()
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
                    .debug_selector(|| "history-browser-loading".to_owned())
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child("Reading local conversations…"),
            )
            .into_any_element();
    }

    if let Some(error) = &model.list_error {
        let retry = frame.shell.clone();
        return box_frame
            .p(px(SPACE_4))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(SPACE_2))
            .child(
                div()
                    .debug_selector(|| "history-browser-error".to_owned())
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.status.danger_fg)
                    .child(error.clone()),
            )
            .child(
                Button::new("history-browser-retry", "Retry")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Compact)
                    .on_click(move |_, cx| {
                        let _ = retry.update(cx, |shell, cx| shell.reload_history_browser_list(cx));
                    }),
            )
            .into_any_element();
    }

    let groups = model.grouped_conversations(&frame.scope_context);
    if groups.is_empty() {
        return box_frame
            .flex()
            .items_center()
            .justify_center()
            .p(px(SPACE_4))
            .child(
                EmptyState::new("history-browser-empty", "No past sessions")
                    .variant(EmptyStateVariant::Compact)
                    .icon(IconName::History)
                    .explanation("No local conversations match the current scope and filters."),
            )
            .into_any_element();
    }

    let now = now_ms();
    let selected = model.selected_id.as_deref();
    let mut row_index = 0usize;
    let mut column = div().flex().flex_col().p(px(SPACE_2)).gap(px(SPACE_2));

    for (group_index, group) in groups.into_iter().enumerate() {
        let count = group.conversations.len() as u32;
        let show_header = model.group_by != HistoryGroupBy::None;
        let mut section = div().flex().flex_col().gap(px(SPACE_1));
        if show_header {
            section = section.child(
                div()
                    .debug_selector(move || format!("history-browser-group-{group_index}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(SPACE_2))
                    .pt(px(SPACE_1))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_style(TYPE_OVERLINE)
                            .text_color(p.text.secondary)
                            .child(group.label),
                    )
                    .child(Badge::count(count).tone(BadgeTone::Neutral)),
            );
        }
        for conv in group.conversations {
            let is_selected = selected == Some(conv.id.as_str());
            let click_shell = frame.shell.clone();
            section = section.child(conversation_row(
                "history-browser-row",
                row_index,
                conv,
                is_selected,
                now,
                theme,
                move |id, cx| {
                    let _ = click_shell.update(cx, |shell, cx| {
                        shell.select_history_browser_conversation(id, cx);
                    });
                },
            ));
            row_index += 1;
        }
        column = column.child(section);
    }

    box_frame
        .overflow_hidden()
        .child(ScrollArea::new("history-browser-list").child(column))
        .into_any_element()
}

fn right_detail_pane(frame: &HistoryBrowserFrame, theme: &Theme) -> AnyElement {
    let p = &theme.palette;
    let model = &frame.model;
    let selected = model.selected_conversation(&frame.scope_context);
    let mut pane = div()
        .flex_1()
        .min_w(px(320.0))
        .h_full()
        .flex()
        .flex_col()
        .gap(px(SPACE_3));

    if let Some(conv) = selected {
        let workspace_name = frame
            .scope_context
            .workspace_name
            .as_deref()
            .unwrap_or("active workspace");
        let import_label = format!("Import into {workspace_name}");
        let can_import = frame.connected
            && frame.history_import_offered
            && model.can_import(
                frame.scope_context.workspace_id.as_deref(),
                &frame.scope_context,
            );
        let import_shell = frame.shell.clone();
        let badge_tone = if conv.kind == "antigravity" {
            BadgeTone::Info
        } else {
            BadgeTone::Neutral
        };
        let folder = conv
            .project
            .as_deref()
            .filter(|path| !path.trim().is_empty())
            .unwrap_or("No project folder")
            .to_owned();
        let ago = format_timestamp_ago(conv, now_ms());

        pane = pane.child(
            div()
                .p(px(SPACE_3))
                .bg(p.surface.raised)
                .border_1()
                .border_color(p.border.subtle)
                .rounded(px(RADIUS_MD))
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_style(TYPE_TITLE_SM)
                                .text_color(p.text.primary)
                                .child(conversation_title(conv).to_owned()),
                        )
                        .child(
                            Badge::tag(kind_badge_label(&conv.kind).to_owned()).tone(badge_tone),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_style(TYPE_MONO_SM)
                                .text_color(p.text.tertiary)
                                .child(folder),
                        )
                        .child(
                            div()
                                .text_style(TYPE_CAPTION)
                                .text_color(p.text.tertiary)
                                .child(format!("{} msgs · {ago}", conv.message_count)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .text_style(TYPE_LABEL)
                                .text_color(p.text.secondary)
                                .child(if frame.scope_context.workspace_id.is_none() {
                                    "Create or open a workspace to import this session.".to_owned()
                                } else if !frame.history_import_offered {
                                    "Service does not advertise history-import/1.".to_owned()
                                } else {
                                    format!("Target workspace: {workspace_name}")
                                }),
                        )
                        .child(
                            div()
                                .debug_selector(|| "history-browser-import".to_owned())
                                .child(
                                    Button::new("history-browser-import", import_label)
                                        .variant(ButtonVariant::Primary)
                                        .size(ButtonSize::Compact)
                                        .disabled(!can_import)
                                        .on_click(move |_, cx| {
                                            let _ = import_shell.update(cx, |shell, cx| {
                                                shell.import_from_history_browser(cx);
                                            });
                                        }),
                                ),
                        ),
                ),
        );
    }

    if let Some(err) = &model.import_error {
        pane = pane.child(Banner::new(
            "history-browser-import-error",
            BannerVariant::Danger,
            err.clone(),
        ));
    }

    pane = pane.child(preview_panel(
        "history-browser",
        model.preview.as_ref(),
        None,
        theme,
    ));

    pane.into_any_element()
}
