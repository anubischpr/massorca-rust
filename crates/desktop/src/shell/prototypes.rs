//! GPUI view and shell state for the Prototypes list and direction-set page (PROTO-04, WS-41).

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Entity, Subscription, WeakEntity, div, px};
use massorca_protocol::methods::prototypes::{PrototypeGetParams, PrototypeListParams};
use massorca_ui::components::agent_icon::{AgentIcon, AgentIconSize};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::banner::{Banner, BannerVariant};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::card::{Card, CardPadding, CardVariant};
use massorca_ui::components::scroll_area::ScrollArea;
use massorca_ui::components::search_field::{SearchField, SearchFieldEvent};
use massorca_ui::tokens::{
    LAYOUT_PAGE_DEFAULT, RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_6, TYPE_BODY_SM,
    TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_HEADING, TYPE_LABEL, TYPE_MONO_SM, TYPE_OVERLINE,
    TYPE_TITLE_SM,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};

use super::Shell;
use super::project_mark::project_mark;
use super::rail::agent_kind;
use crate::model::canvas::Canvas;
use crate::model::navigation::Page;
use crate::model::prototypes::{
    PrototypeAgentChip, PrototypeAgentFilter, PrototypeCatalogView, PrototypeDirectionCard,
    PrototypeProjectGroup, PrototypeSetKey, PrototypeSetRow, PrototypesPageModel,
};
use crate::model::usage::now_ms;

/// Shell state backing the Prototypes full page (`Page::Prototypes`).
#[derive(Debug)]
pub(super) struct PrototypesPageState {
    pub(super) model: PrototypesPageModel,
    pub(super) search: Entity<SearchField>,
    _search_sub: Subscription,
    loaded: bool,
    on_screen: bool,
    list_seq: u64,
    get_seq: u64,
}

impl PrototypesPageState {
    pub(super) fn new(cx: &mut Context<Shell>) -> Self {
        let search =
            cx.new(|cx| SearchField::new("Filter prototypes by title, prompt, project, or id", cx));
        let _search_sub = cx.subscribe(&search, |shell, _, event: &SearchFieldEvent, cx| {
            if let SearchFieldEvent::Search(query) = event {
                shell.set_prototype_query(query.to_string(), cx);
            }
        });
        Self {
            model: PrototypesPageModel::new(),
            search,
            _search_sub,
            loaded: false,
            on_screen: false,
            list_seq: 0,
            get_seq: 0,
        }
    }
}

/// Frame data passed to [`page`] to render the Prototypes page for one frame.
pub(super) struct PrototypesFrame {
    pub(super) model: PrototypesPageModel,
    pub(super) catalog: PrototypeCatalogView,
    pub(super) search: Entity<SearchField>,
    pub(super) connected: bool,
    pub(super) prototypes_offered: bool,
    pub(super) truncated: bool,
    pub(super) shell: WeakEntity<Shell>,
}

impl Shell {
    /// Loads or reconciles prototypes automatically when `Page::Prototypes` enters view.
    pub(super) fn ensure_prototypes_loaded(&mut self, cx: &mut Context<Self>) {
        let visible = self.model.canvas() == Canvas::Page(Page::Prototypes);
        let entered = visible && !self.prototypes.on_screen;
        self.prototypes.on_screen = visible;
        if !visible {
            return;
        }
        let (connected, offered) = {
            let state = self.store.read(cx).state();
            (state.connection.is_connected(), state.prototypes_offered)
        };
        if (entered || !self.prototypes.loaded)
            && connected
            && offered
            && self.service.is_some()
            && !self.prototypes.model.loading_list
        {
            self.reload_prototypes(cx);
        } else if entered {
            self.sync_prototypes_from_store(cx);
        }
    }

    /// Reconciles the Prototypes page selection with the latest store catalog.
    pub(super) fn sync_prototypes_from_store(&mut self, cx: &mut Context<Self>) {
        if self.model.canvas() != Canvas::Page(Page::Prototypes) {
            return;
        }
        let (fetch_key, can_fetch) = {
            let state = self.store.read(cx).state();
            let key = self.prototypes.model.reconcile_selection(
                &state.prototypes,
                &state.projects,
                now_ms(),
            );
            let can_fetch = state.connection.is_connected() && state.prototypes_offered;
            (key, can_fetch)
        };
        if let Some(key) = fetch_key
            && can_fetch
        {
            self.fetch_prototype_set(&key, cx);
        }
    }

    /// Refreshes `prototype.list` from the connected service.
    pub(super) fn reload_prototypes(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let offered = {
            let state = self.store.read(cx).state();
            state.connection.is_connected() && state.prototypes_offered
        };
        if !offered {
            return;
        }
        self.prototypes.list_seq = self.prototypes.list_seq.wrapping_add(1);
        let seq = self.prototypes.list_seq;
        self.prototypes.model.loading_list = true;
        self.prototypes.model.list_error = None;
        self.prototypes.loaded = true;
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let result = service
                .prototype_list(PrototypeListParams {
                    include_archived: true,
                    ..Default::default()
                })
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.prototypes.list_seq != seq {
                    return;
                }
                let fetch_key = {
                    let state = shell.store.read(cx).state();
                    let list_ref = result.as_ref().map_err(Clone::clone);
                    shell
                        .prototypes
                        .model
                        .set_list_result(list_ref, &state.projects, now_ms())
                };
                if let Some(key) = fetch_key {
                    shell.fetch_prototype_set(&key, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn select_prototype_set(&mut self, key: PrototypeSetKey, cx: &mut Context<Self>) {
        let fetch_key = {
            let state = self.store.read(cx).state();
            let summary = state
                .prototypes
                .sets
                .iter()
                .find(|s| s.id == key.id && s.workspace_id == key.workspace_id);
            self.prototypes.model.select_set(key, summary)
        };
        if let Some(key) = fetch_key {
            self.fetch_prototype_set(&key, cx);
        }
        cx.notify();
    }

    pub(super) fn select_prototype_direction(&mut self, letter: String, cx: &mut Context<Self>) {
        self.prototypes.model.select_direction(letter);
        cx.notify();
    }

    pub(super) fn set_prototype_agent_filter(
        &mut self,
        filter: PrototypeAgentFilter,
        cx: &mut Context<Self>,
    ) {
        let fetch_key = {
            let state = self.store.read(cx).state();
            self.prototypes.model.set_agent_filter(
                filter,
                &state.prototypes,
                &state.projects,
                now_ms(),
            )
        };
        if let Some(key) = fetch_key {
            self.fetch_prototype_set(&key, cx);
        }
        cx.notify();
    }

    pub(super) fn set_prototype_query(&mut self, query: String, cx: &mut Context<Self>) {
        let fetch_key = {
            let state = self.store.read(cx).state();
            self.prototypes
                .model
                .set_query(query, &state.prototypes, &state.projects, now_ms())
        };
        if let Some(key) = fetch_key {
            self.fetch_prototype_set(&key, cx);
        }
        cx.notify();
    }

    fn fetch_prototype_set(&mut self, key: &PrototypeSetKey, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            self.prototypes.model.loading_set = false;
            return;
        };
        let offered = {
            let state = self.store.read(cx).state();
            state.connection.is_connected() && state.prototypes_offered
        };
        if !offered {
            self.prototypes.model.loading_set = false;
            return;
        }
        self.prototypes.get_seq = self.prototypes.get_seq.wrapping_add(1);
        let seq = self.prototypes.get_seq;
        let key = key.clone();
        let params = PrototypeGetParams {
            id: key.id.clone(),
            workspace: Some(key.workspace_id.clone()),
            include_html: true,
        };
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let result = service.prototype_get(params).await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.prototypes.get_seq != seq {
                    return;
                }
                shell.prototypes.model.set_detail_result(&key, result);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn prototypes_frame(&self, shell: &WeakEntity<Shell>, cx: &App) -> PrototypesFrame {
        let state = self.store.read(cx).state();
        let catalog =
            self.prototypes
                .model
                .build_catalog_view(&state.prototypes, &state.projects, now_ms());
        PrototypesFrame {
            model: self.prototypes.model.clone(),
            catalog,
            search: self.prototypes.search.clone(),
            connected: state.connection.is_connected(),
            prototypes_offered: state.prototypes_offered,
            truncated: state.prototypes.truncated,
            shell: shell.clone(),
        }
    }
}

/// Renders the Prototypes page on the Canvas (PROTO-04).
pub(super) fn page(frame: &PrototypesFrame, cx: &App) -> AnyElement {
    let theme = *cx.theme();
    let p = &theme.palette;
    let model = &frame.model;
    let catalog = &frame.catalog;

    let refresh_shell = frame.shell.clone();
    let refresh_disabled = !frame.connected || !frame.prototypes_offered || model.loading_list;

    let mut title_row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(SPACE_2))
        .child(
            div()
                .text_style(TYPE_HEADING)
                .text_color(p.text.primary)
                .child("Prototypes"),
        );
    if catalog.total_active > 0 {
        title_row = title_row.child(Badge::count(catalog.total_active).tone(BadgeTone::Neutral));
    }

    let header = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(SPACE_3))
        .child(title_row)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(SPACE_2))
                .child(div().w(px(280.0)).child(frame.search.clone()))
                .child(
                    Button::new("prototypes-refresh", "Refresh")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Default)
                        .leading_icon(IconName::RefreshCw)
                        .disabled(refresh_disabled)
                        .on_click(move |_, cx| {
                            let _ =
                                refresh_shell.update(cx, |shell, cx| shell.reload_prototypes(cx));
                        }),
                ),
        );

    let filters = agent_filter_bar(&catalog.agent_chips, &frame.shell, &theme);

    let mut content = div()
        .debug_selector(|| "prototypes-page".to_owned())
        .w_full()
        .max_w(px(LAYOUT_PAGE_DEFAULT))
        .h_full()
        .flex()
        .flex_col()
        .gap(px(SPACE_4))
        .p(px(SPACE_6))
        .child(header)
        .child(filters);

    if !frame.connected {
        content = content.child(Banner::new(
            "prototypes-offline",
            BannerVariant::Warning,
            "Connect to MassOrca to browse captured prototypes.",
        ));
    } else if !frame.prototypes_offered {
        content = content.child(Banner::new(
            "prototypes-unsupported",
            BannerVariant::Info,
            "This service does not offer prototypes (`prototypes/1`) yet.",
        ));
    } else if let Some(error) = &model.list_error {
        content = content.child(Banner::new(
            "prototypes-list-error",
            BannerVariant::Danger,
            error.clone(),
        ));
    }

    if frame.truncated {
        content = content.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child(
                    "Showing the newest prototype sets within workspace and catalog scan limits.",
                ),
        );
    }

    // Loading with no cached sets stays blank with no spinner, and an unfiltered empty list keeps
    // only the title and filters with no placeholder text (PROTO-04).
    let has_visible = !catalog.project_groups.is_empty() || !catalog.archived_sets.is_empty();
    if model.loading_list && !catalog.has_any_sets {
        content = content.child(
            div()
                .debug_selector(|| "prototypes-loading-blank".to_owned())
                .flex_1()
                .min_h_0(),
        );
    } else if !has_visible {
        content = content.child(
            div()
                .debug_selector(|| "prototypes-empty-blank".to_owned())
                .flex_1()
                .min_h_0(),
        );
    } else {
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
    }

    div()
        .id("prototypes-root")
        .size_full()
        .flex()
        .justify_center()
        .child(content)
        .into_any_element()
}

fn agent_filter_bar(
    chips: &[PrototypeAgentChip],
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = &theme.palette;
    let mut row = div()
        .debug_selector(|| "prototypes-agent-filters".to_owned())
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(SPACE_2))
        .child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child("Agent"),
        );

    for chip in chips {
        let slug = chip.slug.clone();
        let selector = format!("prototypes-agent-{slug}");
        let label = if chip.count > 0 {
            format!("{} ({})", chip.label, chip.count)
        } else {
            chip.label.clone()
        };
        let variant = if chip.selected {
            ButtonVariant::Secondary
        } else {
            ButtonVariant::Ghost
        };
        let click_shell = shell.clone();
        let filter = chip.filter.clone();
        row = row.child(
            div().debug_selector(move || selector.clone()).child(
                Button::new(format!("prototypes-chip-{slug}"), label)
                    .variant(variant)
                    .size(ButtonSize::Compact)
                    .on_click(move |_, cx| {
                        let filter = filter.clone();
                        let _ = click_shell.update(cx, |shell, cx| {
                            shell.set_prototype_agent_filter(filter, cx);
                        });
                    }),
            ),
        );
    }
    row.into_any_element()
}

fn left_list_pane(frame: &PrototypesFrame, theme: &Theme) -> AnyElement {
    let p = &theme.palette;
    let catalog = &frame.catalog;
    let selected = frame.model.selected_set.as_ref();
    let mut column = div().flex().flex_col().p(px(SPACE_2)).gap(px(SPACE_3));

    for group in &catalog.project_groups {
        column = column.child(project_group_section(group, selected, &frame.shell, theme));
    }

    if !catalog.archived_sets.is_empty() {
        let mut archived_section = div()
            .debug_selector(|| "prototypes-archived-group".to_owned())
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(SPACE_2))
                    .pt(px(SPACE_1))
                    .child(
                        div()
                            .text_style(TYPE_OVERLINE)
                            .text_color(p.text.tertiary)
                            .child("ARCHIVED"),
                    )
                    .child(
                        Badge::count(
                            u32::try_from(catalog.archived_sets.len()).unwrap_or(u32::MAX),
                        )
                        .tone(BadgeTone::Neutral),
                    ),
            );
        for set in &catalog.archived_sets {
            let is_selected = selected.is_some_and(|key| *key == set.key());
            archived_section =
                archived_section.child(set_row(set, is_selected, &frame.shell, theme));
        }
        column = column.child(archived_section);
    }

    div()
        .debug_selector(|| "prototypes-list-pane".to_owned())
        .w(px(340.0))
        .flex_none()
        .h_full()
        .bg(p.surface.raised)
        .border_1()
        .border_color(p.border.subtle)
        .rounded(px(RADIUS_MD))
        .overflow_hidden()
        .child(ScrollArea::new("prototypes-list").child(column))
        .into_any_element()
}

fn project_group_section(
    group: &PrototypeProjectGroup,
    selected: Option<&PrototypeSetKey>,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = &theme.palette;
    let group_id = group.id.clone();
    let mut section = div()
        .debug_selector(move || format!("prototypes-project-group-{group_id}"))
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .px(px(SPACE_2))
                .pt(px(SPACE_1))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(SPACE_1))
                        .child(project_mark(&group.icon))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_style(TYPE_OVERLINE)
                                .text_color(p.text.secondary)
                                .child(group.name.clone()),
                        ),
                )
                .child(
                    Badge::count(u32::try_from(group.sets.len()).unwrap_or(u32::MAX))
                        .tone(BadgeTone::Neutral),
                ),
        );

    for set in &group.sets {
        let is_selected = selected.is_some_and(|key| *key == set.key());
        section = section.child(set_row(set, is_selected, shell, theme));
    }
    section.into_any_element()
}

fn set_row(
    set: &PrototypeSetRow,
    selected: bool,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = &theme.palette;
    let key = set.key();
    let selector = format!("prototypes-set-row-{}", set.id);
    let bg = if selected {
        p.fill.selected_raised
    } else {
        p.surface.raised
    };
    let border = if selected {
        p.accent.r#default
    } else {
        p.border.subtle
    };

    let mut meta = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(SPACE_1))
        .child(AgentIcon::new(agent_kind(set.agent)).size(AgentIconSize::Small))
        .child(Badge::text(set.agent_label.clone()).tone(BadgeTone::Neutral))
        .child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child(set.age_text.clone()),
        );
    if let Some(ds) = &set.design_system_badge {
        meta = meta.child(Badge::text(ds.clone()).tone(BadgeTone::Info));
    }
    if set.archived {
        meta = meta.child(Badge::text("Archived").tone(BadgeTone::Neutral));
    }

    let mut footer_meta = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(SPACE_2))
        .text_style(TYPE_CAPTION)
        .text_color(p.text.tertiary)
        .child(format!(
            "{} {}",
            set.direction_count,
            if set.direction_count == 1 {
                "direction"
            } else {
                "directions"
            }
        ));
    if set.pin_count > 0 {
        footer_meta = footer_meta.child(format!(
            "{} {}",
            set.pin_count,
            if set.pin_count == 1 { "pin" } else { "pins" }
        ));
    }
    if let Some(ws) = &set.workspace_name {
        footer_meta = footer_meta.child(ws.clone());
    }

    let click_shell = shell.clone();
    div()
        .id(format!("prototypes-row-{}-{}", set.workspace_id, set.id))
        .debug_selector(move || selector.clone())
        .p(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .cursor_pointer()
        .hover(|style| style.bg(p.fill.hover_raised))
        .on_click(move |_, _, cx| {
            let key = key.clone();
            let _ = click_shell.update(cx, |shell, cx| shell.select_prototype_set(key, cx));
        })
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_style(TYPE_BODY_STRONG)
                .text_color(p.text.primary)
                .child(set.title.clone()),
        )
        .child(meta)
        .child(footer_meta)
        .into_any_element()
}

fn right_detail_pane(frame: &PrototypesFrame, theme: &Theme) -> AnyElement {
    let p = &theme.palette;
    let model = &frame.model;
    let Some(selected_key) = model.selected_set.as_ref() else {
        return div()
            .debug_selector(|| "prototypes-detail-pane".to_owned())
            .flex_1()
            .min_w(px(360.0))
            .h_full()
            .into_any_element();
    };
    let Some(set) = frame.catalog.find_set(selected_key) else {
        return div()
            .debug_selector(|| "prototypes-detail-pane".to_owned())
            .flex_1()
            .min_w(px(360.0))
            .h_full()
            .into_any_element();
    };

    let mut header_badges = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(SPACE_2))
        .child(AgentIcon::new(agent_kind(set.agent)).size(AgentIconSize::Small))
        .child(Badge::text(set.agent_label.clone()).tone(BadgeTone::Neutral))
        .child(Badge::text(set.project_name.clone()).tone(BadgeTone::Neutral));
    if let Some(ws) = &set.workspace_name {
        header_badges = header_badges.child(Badge::text(ws.clone()).tone(BadgeTone::Neutral));
    }
    if let Some(ds) = &set.design_system_badge {
        header_badges = header_badges.child(Badge::text(ds.clone()).tone(BadgeTone::Info));
    }
    header_badges = header_badges.child(
        div()
            .text_style(TYPE_CAPTION)
            .text_color(p.text.tertiary)
            .child(set.age_text.clone()),
    );

    let mut detail = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_4))
        .p(px(SPACE_4))
        .child(
            div()
                .debug_selector(|| "prototypes-set-header".to_owned())
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .text_style(TYPE_TITLE_SM)
                        .text_color(p.text.primary)
                        .child(set.title.clone()),
                )
                .child(header_badges)
                .child(
                    div()
                        .text_style(TYPE_MONO_SM)
                        .text_color(p.text.tertiary)
                        .child(set.folder.clone()),
                ),
        );

    if let Some(prompt) = set.prompt.as_deref().filter(|text| !text.trim().is_empty()) {
        detail = detail.child(
            div()
                .p(px(SPACE_3))
                .rounded(px(RADIUS_MD))
                .bg(p.surface.sunken)
                .border_1()
                .border_color(p.border.subtle)
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child(prompt.to_owned()),
        );
    }

    if model.set_error.is_some() {
        detail = detail.child(Banner::new(
            "prototypes-set-error",
            BannerVariant::Danger,
            "Couldn't open this prototype",
        ));
    }

    let grid_directions = set.grid_directions();
    let strip_directions = set.strip_directions();
    let selected_letter = model
        .selected_direction
        .as_deref()
        .or_else(|| strip_directions.first().map(|d| d.letter.as_str()));

    if grid_directions.len() == 1 {
        let dir = grid_directions[0];
        detail = detail.child(
            div()
                .debug_selector(|| "prototypes-single-direction".to_owned())
                .child(direction_card(dir, true, &frame.shell, theme)),
        );
    } else if !grid_directions.is_empty() {
        let mut strip = div()
            .debug_selector(|| "prototypes-sibling-strip".to_owned())
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(SPACE_2));
        for dir in &strip_directions {
            let is_selected = selected_letter.is_some_and(|l| l.eq_ignore_ascii_case(&dir.letter));
            let letter = dir.letter.clone();
            let selector = format!("prototypes-strip-{letter}");
            let mut label = format!("{}: {}", dir.letter, dir.name);
            if dir.is_main {
                label.push_str(" (Main)");
            }
            let click_shell = frame.shell.clone();
            let click_letter = dir.letter.clone();
            strip = strip.child(
                div().debug_selector(move || selector.clone()).child(
                    Button::new(format!("prototypes-strip-btn-{letter}"), label)
                        .variant(if is_selected {
                            ButtonVariant::Secondary
                        } else {
                            ButtonVariant::Ghost
                        })
                        .size(ButtonSize::Compact)
                        .on_click(move |_, cx| {
                            let letter = click_letter.clone();
                            let _ = click_shell.update(cx, |shell, cx| {
                                shell.select_prototype_direction(letter, cx);
                            });
                        }),
                ),
            );
        }

        let mut grid = div()
            .debug_selector(|| "prototypes-directions-grid".to_owned())
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(SPACE_3));
        for dir in &grid_directions {
            let is_selected = selected_letter.is_some_and(|l| l.eq_ignore_ascii_case(&dir.letter));
            grid = grid.child(direction_card(dir, is_selected, &frame.shell, theme));
        }

        detail = detail
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .text_style(TYPE_OVERLINE)
                            .text_color(p.text.secondary)
                            .child("DIRECTIONS"),
                    )
                    .child(strip),
            )
            .child(grid);
    }

    if let Some(letter) = selected_letter {
        let pins = model.pins_for_direction(selected_key, letter);
        if !pins.is_empty() {
            let mut pin_list = div()
                .debug_selector(|| "prototypes-pins-section".to_owned())
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .text_style(TYPE_OVERLINE)
                        .text_color(p.text.secondary)
                        .child(format!("ANNOTATIONS ON {letter} ({})", pins.len())),
                );
            for pin in pins {
                let title = pin
                    .label
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&pin.selector);
                let mut pin_row = div()
                    .p(px(SPACE_2))
                    .rounded(px(RADIUS_MD))
                    .bg(p.surface.sunken)
                    .border_1()
                    .border_color(p.border.subtle)
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .text_style(TYPE_LABEL)
                                    .text_color(p.text.primary)
                                    .child(title.to_owned()),
                            )
                            .child(
                                div()
                                    .text_style(TYPE_MONO_SM)
                                    .text_color(p.text.tertiary)
                                    .child(pin.selector.clone()),
                            ),
                    );
                if let Some(note) = &pin.note {
                    pin_row = pin_row.child(
                        div()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.secondary)
                            .child(note.clone()),
                    );
                }
                pin_list = pin_list.child(pin_row);
            }
            detail = detail.child(pin_list);
        }
    }

    div()
        .debug_selector(|| "prototypes-detail-pane".to_owned())
        .flex_1()
        .min_w(px(360.0))
        .h_full()
        .bg(p.surface.raised)
        .border_1()
        .border_color(p.border.subtle)
        .rounded(px(RADIUS_MD))
        .overflow_hidden()
        .child(ScrollArea::new("prototypes-detail").child(detail))
        .into_any_element()
}

fn direction_card(
    dir: &PrototypeDirectionCard,
    selected: bool,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = &theme.palette;
    let letter = dir.letter.clone();
    let selector = format!("prototypes-direction-card-{letter}");
    let click_shell = shell.clone();
    let click_letter = letter.clone();

    let mut badges = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(SPACE_1))
        .child(Badge::text(dir.letter.clone()).tone(BadgeTone::Neutral))
        .child(Badge::text(format!("v{}", dir.latest_version)).tone(BadgeTone::Neutral));
    if dir.is_main {
        badges = badges.child(Badge::text("Main").tone(BadgeTone::Accent));
    }
    if dir.starred {
        badges = badges.child(Badge::text("Starred").tone(BadgeTone::Warning));
    }
    if dir.pin_count > 0 {
        badges = badges.child(Badge::text(format!("{} pins", dir.pin_count)).tone(BadgeTone::Info));
    }

    let mut card = Card::new(format!("prototypes-card-{letter}"))
        .variant(CardVariant::Interactive)
        .padding(CardPadding::Comfortable)
        .title(dir.name.clone())
        .value(dir.file.clone())
        .selected(selected)
        .on_click(move |_, cx| {
            let letter = click_letter.clone();
            let _ = click_shell.update(cx, |shell, cx| {
                shell.select_prototype_direction(letter, cx);
            });
        })
        .child(badges);

    if let Some(tradeoff) = &dir.tradeoff {
        card = card.child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child(tradeoff.clone()),
        );
    }

    if dir.html_snippet.is_some() || dir.html_title.is_some() {
        let mut preview_box = div()
            .p(px(SPACE_2))
            .rounded(px(RADIUS_MD))
            .bg(p.surface.sunken)
            .border_1()
            .border_color(p.border.subtle)
            .flex()
            .flex_col()
            .gap(px(SPACE_1));
        if let Some(title) = &dir.html_title {
            preview_box = preview_box.child(
                div()
                    .text_style(TYPE_LABEL)
                    .text_color(p.text.primary)
                    .child(title.clone()),
            );
        }
        if let Some(snippet) = &dir.html_snippet {
            preview_box = preview_box.child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.tertiary)
                    .child(snippet.clone()),
            );
        }
        card = card.child(preview_box);
    }

    if let Some(bytes) = dir.html_bytes {
        card = card.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child(format!("{bytes} bytes · {} version(s)", dir.version_count)),
        );
    }

    div()
        .debug_selector(move || selector.clone())
        .w(px(300.0))
        .child(card)
        .into_any_element()
}
