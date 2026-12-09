//! GPUI view and shell state for the Prototypes page, responsive viewer, and element pins (PROTO-04, PROTO-05, WS-41).

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, MouseButton, MouseDownEvent, Subscription, Task, WeakEntity,
    Window, div, px,
};
use massorca_protocol::methods::prototypes::{
    PrototypeAnnotateParams, PrototypeAnnotationAction, PrototypeGetParams, PrototypeListParams,
    PrototypePin,
};
use massorca_ui::components::agent_icon::{AgentIcon, AgentIconSize};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::banner::{Banner, BannerVariant};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::card::{Card, CardPadding, CardVariant};
use massorca_ui::components::icon_button::{IconButton, IconButtonVariant};
use massorca_ui::components::scroll_area::ScrollArea;
use massorca_ui::components::search_field::{SearchField, SearchFieldEvent};
use massorca_ui::components::text_field::{TextField, TextFieldEvent};
use massorca_ui::tokens::{
    RADIUS_LG, RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_6, TYPE_BODY_SM,
    TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_HEADING, TYPE_LABEL, TYPE_MONO_SM, TYPE_OVERLINE,
    TYPE_TITLE_SM,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::Shell;
use super::project_mark::project_mark;
use super::rail::agent_kind;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use super::webview_host::HostWindowHandle;
#[cfg(target_os = "windows")]
use super::webview_host::{EnvApplier, capture_windows_env};
use super::work_panel::sync_child_webview_geometry_and_visibility;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use super::work_panel::to_wry_rect;
use crate::model::canvas::Canvas;
use crate::model::navigation::Page;
use crate::model::prototypes::{
    PHONE_VIEWPORT_WIDTH, PrototypeAgentChip, PrototypeAgentFilter, PrototypeCatalogView,
    PrototypeDirectionCard, PrototypeElementPick, PrototypePinDraft, PrototypeProjectGroup,
    PrototypeSetKey, PrototypeSetRow, PrototypeViewerMode, PrototypeViewport, PrototypesPageModel,
    extract_html_summary, extract_interactive_elements, pick_fallback_element_at,
    prepare_prototype_document,
};
use crate::model::usage::now_ms;
use crate::model::work_panel::{
    LogicalRect, PhysicalRect, WebViewVisibility, WebViewVisibilityInput,
    resolve_webview_visibility, scale_rect_to_physical,
};

/// Synchronized state of the prototype viewer's child WebView host (ADR 0026 / 0258).
#[derive(Default)]
pub(super) struct PrototypeHostSync {
    pub(super) last_logical_bounds: Option<LogicalRect>,
    pub(super) last_physical_bounds: Option<PhysicalRect>,
    pub(super) last_scale_factor: Option<f32>,
    pub(super) visible: bool,
    pub(super) mounted: bool,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    pub(super) mounting: bool,
    pub(super) mount_error: Option<String>,
    pub(super) focus_returned_count: u32,
    pub(super) loaded_doc_hash: Option<u64>,
    pub(super) loaded_documents: u32,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    webview: Option<wry::WebView>,
}

impl std::fmt::Debug for PrototypeHostSync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrototypeHostSync")
            .field("last_logical_bounds", &self.last_logical_bounds)
            .field("last_physical_bounds", &self.last_physical_bounds)
            .field("last_scale_factor", &self.last_scale_factor)
            .field("visible", &self.visible)
            .field("mounted", &self.mounted)
            .field("mount_error", &self.mount_error)
            .field("focus_returned_count", &self.focus_returned_count)
            .field("loaded_documents", &self.loaded_documents)
            .finish_non_exhaustive()
    }
}

impl PrototypeHostSync {
    pub(super) fn hide_and_return_focus(&mut self) {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(webview) = &self.webview {
            let _ = webview.set_visible(false);
            let _ = webview.focus_parent();
        }
        if self.visible {
            self.visible = false;
            self.focus_returned_count += 1;
        }
    }

    pub(super) fn return_focus_to_parent(&mut self) {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(webview) = &self.webview {
            let _ = webview.focus_parent();
        }
        self.focus_returned_count += 1;
    }
}

/// Shell state backing the Prototypes full page (`Page::Prototypes`).
#[derive(Debug)]
pub(super) struct PrototypesPageState {
    pub(super) model: PrototypesPageModel,
    pub(super) search: Entity<SearchField>,
    pub(super) pin_selector: Entity<TextField>,
    pub(super) pin_label: Entity<TextField>,
    pub(super) pin_note: Entity<TextField>,
    pub(super) pin_edit_key: Entity<TextField>,
    pub(super) pin_edit_value: Entity<TextField>,
    synced_pin_revision: u64,
    pub(super) host_sync: Rc<RefCell<PrototypeHostSync>>,
    pub(super) page_rect: Rc<Cell<Option<LogicalRect>>>,
    ipc_tx: UnboundedSender<PrototypeElementPick>,
    _ipc_task: Task<()>,
    _subs: Vec<Subscription>,
    loaded: bool,
    on_screen: bool,
    list_seq: u64,
    get_seq: u64,
    annotate_seq: u64,
}

impl PrototypesPageState {
    pub(super) fn new(cx: &mut Context<Shell>) -> Self {
        let search =
            cx.new(|cx| SearchField::new("Filter prototypes by title, prompt, project, or id", cx));
        let pin_selector =
            cx.new(|cx| TextField::new(cx).placeholder("CSS selector (e.g. button.cta)"));
        let pin_label = cx.new(|cx| TextField::new(cx).placeholder("Element label (optional)"));
        let pin_note = cx.new(|cx| TextField::new(cx).placeholder("Annotation note..."));
        let pin_edit_key = cx.new(|cx| TextField::new(cx).placeholder("Property (e.g. fill)"));
        let pin_edit_value = cx.new(|cx| TextField::new(cx).placeholder("Value (e.g. #1d4ed8)"));

        let mut subs = Vec::new();
        subs.push(
            cx.subscribe(&search, |shell, _, event: &SearchFieldEvent, cx| {
                if let SearchFieldEvent::Search(query) = event {
                    shell.set_prototype_query(query.to_string(), cx);
                }
            }),
        );
        for field in [&pin_selector, &pin_label, &pin_note] {
            subs.push(cx.subscribe(field, |shell, _, event: &TextFieldEvent, cx| {
                if matches!(event, TextFieldEvent::Changed) {
                    shell.sync_prototype_draft_from_fields(cx);
                }
            }));
        }

        let (ipc_tx, mut ipc_rx) = unbounded_channel::<PrototypeElementPick>();
        let shell_weak = cx.entity().downgrade();
        let ipc_task = cx.spawn(async move |_, cx| {
            while let Some(pick) = ipc_rx.recv().await {
                let _ = shell_weak.update(cx, |shell, cx| {
                    shell.handle_prototype_ipc_pick(pick, cx);
                });
            }
        });

        Self {
            model: PrototypesPageModel::new(),
            search,
            pin_selector,
            pin_label,
            pin_note,
            pin_edit_key,
            pin_edit_value,
            synced_pin_revision: 0,
            host_sync: Rc::new(RefCell::new(PrototypeHostSync::default())),
            page_rect: Rc::new(Cell::new(None)),
            ipc_tx,
            _ipc_task: ipc_task,
            _subs: subs,
            loaded: false,
            on_screen: false,
            list_seq: 0,
            get_seq: 0,
            annotate_seq: 0,
        }
    }
}

/// Frame data passed to [`page`] to render the Prototypes page for one frame.
pub(super) struct PrototypesFrame {
    pub(super) model: PrototypesPageModel,
    pub(super) catalog: PrototypeCatalogView,
    pub(super) search: Entity<SearchField>,
    pub(super) pin_selector: Entity<TextField>,
    pub(super) pin_label: Entity<TextField>,
    pub(super) pin_note: Entity<TextField>,
    pub(super) pin_edit_key: Entity<TextField>,
    pub(super) pin_edit_value: Entity<TextField>,
    pub(super) host_sync: Rc<RefCell<PrototypeHostSync>>,
    pub(super) page_rect: Rc<Cell<Option<LogicalRect>>>,
    pub(super) ipc_tx: UnboundedSender<PrototypeElementPick>,
    pub(super) overlay_visibility: WebViewVisibilityInput,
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

    pub(super) fn step_prototype_direction(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(key) = self.prototypes.model.selected_set.clone() else {
            return;
        };
        let summary = self
            .store
            .read(cx)
            .state()
            .prototypes
            .sets
            .iter()
            .find(|s| s.id == key.id && s.workspace_id == key.workspace_id)
            .cloned()
            .or_else(|| {
                self.prototypes
                    .model
                    .loaded_set
                    .as_ref()
                    .map(|loaded| loaded.set.clone())
            });
        if let Some(summary) = summary {
            self.prototypes.model.step_direction(&summary, delta);
            cx.notify();
        }
    }

    pub(super) fn set_prototype_viewport(
        &mut self,
        viewport: PrototypeViewport,
        cx: &mut Context<Self>,
    ) {
        self.prototypes.model.set_viewport(viewport);
        cx.notify();
    }

    pub(super) fn set_prototype_viewer_mode(
        &mut self,
        mode: PrototypeViewerMode,
        cx: &mut Context<Self>,
    ) {
        self.prototypes.model.set_viewer_mode(mode);
        cx.notify();
    }

    pub(super) fn toggle_prototype_inspector(&mut self, cx: &mut Context<Self>) {
        self.prototypes.model.toggle_inspector();
        cx.notify();
    }

    pub(super) fn toggle_prototype_view_all(&mut self, cx: &mut Context<Self>) {
        self.prototypes.model.toggle_show_all_directions();
        cx.notify();
    }

    pub(super) fn handle_prototype_ipc_pick(
        &mut self,
        pick: PrototypeElementPick,
        cx: &mut Context<Self>,
    ) {
        if self.prototypes.model.viewer_mode != PrototypeViewerMode::Annotate {
            return;
        }
        let Some(key) = self.prototypes.model.selected_set.clone() else {
            return;
        };
        let Some(direction) = self.prototypes.model.selected_direction.clone() else {
            return;
        };
        self.prototypes.model.pick_element(&key, &direction, pick);
        cx.notify();
    }

    pub(super) fn pick_prototype_element(
        &mut self,
        pick: PrototypeElementPick,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.prototypes.model.selected_set.clone() else {
            return;
        };
        let Some(direction) = self.prototypes.model.selected_direction.clone() else {
            return;
        };
        self.prototypes.model.pick_element(&key, &direction, pick);
        Self::sync_prototype_pin_fields(&mut self.prototypes, window, cx);
        cx.notify();
    }

    pub(super) fn select_prototype_pin(
        &mut self,
        pin: PrototypePin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prototypes.model.select_pin(&pin);
        Self::sync_prototype_pin_fields(&mut self.prototypes, window, cx);
        cx.notify();
    }

    pub(super) fn start_new_prototype_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(direction) = self.prototypes.model.selected_direction.clone() else {
            return;
        };
        self.prototypes
            .model
            .start_new_pin(&direction, "body", Some(0.5), Some(0.5));
        Self::sync_prototype_pin_fields(&mut self.prototypes, window, cx);
        cx.notify();
    }

    pub(super) fn close_prototype_pin_editor(&mut self, cx: &mut Context<Self>) {
        self.prototypes.model.close_pin_editor();
        cx.notify();
    }

    pub(super) fn add_prototype_pin_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.prototypes.pin_edit_key.read(cx).text().to_owned();
        let value = self.prototypes.pin_edit_value.read(cx).text().to_owned();
        if key.trim().is_empty() || value.trim().is_empty() {
            return;
        }
        self.prototypes.model.set_draft_edit(&key, &value);
        self.prototypes
            .pin_edit_key
            .update(cx, |field, cx| field.set_text("", window, cx));
        self.prototypes
            .pin_edit_value
            .update(cx, |field, cx| field.set_text("", window, cx));
        cx.notify();
    }

    pub(super) fn remove_prototype_pin_edit(&mut self, key: String, cx: &mut Context<Self>) {
        self.prototypes.model.remove_draft_edit(&key);
        cx.notify();
    }

    fn sync_prototype_draft_from_fields(&mut self, cx: &mut Context<Self>) {
        let selector = self.prototypes.pin_selector.read(cx).text().to_owned();
        let label = self.prototypes.pin_label.read(cx).text().to_owned();
        let note = self.prototypes.pin_note.read(cx).text().to_owned();
        self.prototypes
            .model
            .update_draft_fields(&selector, &label, &note);
        cx.notify();
    }

    pub(super) fn sync_prototype_pin_fields(
        state: &mut PrototypesPageState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if state.synced_pin_revision == state.model.pin_fields_revision {
            return;
        }
        state.synced_pin_revision = state.model.pin_fields_revision;
        let (selector, label, note) = match &state.model.draft_pin {
            Some(draft) => (
                draft.selector.clone(),
                draft.label.clone(),
                draft.note.clone(),
            ),
            None => (String::new(), String::new(), String::new()),
        };
        state
            .pin_selector
            .update(cx, |field, cx| field.set_text(&selector, window, cx));
        state
            .pin_label
            .update(cx, |field, cx| field.set_text(&label, window, cx));
        state
            .pin_note
            .update(cx, |field, cx| field.set_text(&note, window, cx));
    }

    pub(super) fn save_prototype_pin(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let Some(key) = self.prototypes.model.selected_set.clone() else {
            return;
        };
        self.sync_prototype_draft_from_fields(cx);
        let Some(params) = self
            .prototypes
            .model
            .draft_pin
            .as_ref()
            .map(|draft| draft.to_upsert_params(&key))
        else {
            return;
        };
        if params
            .selector
            .as_deref()
            .is_none_or(|sel| sel.trim().is_empty())
        {
            if let Some(draft) = &mut self.prototypes.model.draft_pin {
                draft.error = Some("Selector is required.".to_owned());
            }
            cx.notify();
            return;
        }
        self.prototypes.model.begin_pin_mutation();
        self.dispatch_prototype_annotate(service, key, params, cx);
    }

    pub(super) fn delete_prototype_pin(
        &mut self,
        pin_id: Option<String>,
        direction: Option<String>,
        selector: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let Some(key) = self.prototypes.model.selected_set.clone() else {
            return;
        };
        let params = PrototypeAnnotateParams {
            id: key.id.clone(),
            workspace: Some(key.workspace_id.clone()),
            action: PrototypeAnnotationAction::Delete,
            pin_id,
            direction,
            selector,
            ..Default::default()
        };
        self.prototypes.model.begin_pin_mutation();
        self.dispatch_prototype_annotate(service, key, params, cx);
    }

    fn dispatch_prototype_annotate(
        &mut self,
        service: crate::service::ServiceHandle,
        key: PrototypeSetKey,
        params: PrototypeAnnotateParams,
        cx: &mut Context<Self>,
    ) {
        self.prototypes.annotate_seq = self.prototypes.annotate_seq.wrapping_add(1);
        let seq = self.prototypes.annotate_seq;
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let result = service.prototype_annotate(params).await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.prototypes.annotate_seq != seq {
                    return;
                }
                shell.prototypes.model.apply_annotate_result(&key, result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Whether `Page::Prototypes` currently displays an active prototype preview slot.
    pub(super) fn has_active_prototype_webview(&self) -> bool {
        if self.model.canvas() != Canvas::Page(Page::Prototypes) {
            return false;
        }
        let Some(key) = self.prototypes.model.selected_set.as_ref() else {
            return false;
        };
        let Some(direction) = self.prototypes.model.selected_direction.as_deref() else {
            return false;
        };
        self.prototypes
            .model
            .html_for_direction(key, direction)
            .is_some()
    }

    /// Synchronizes native prototype WebView visibility with overlays and active canvas (ADR 0026 / 0258).
    pub(super) fn sync_prototype_webview_visibility(
        state: &mut PrototypesPageState,
        active: bool,
        occluded: bool,
    ) {
        if !active || occluded {
            state.page_rect.set(None);
            state.host_sync.borrow_mut().hide_and_return_focus();
        }
    }

    pub(super) fn hide_prototype_webview_for_overlay(&mut self) {
        self.prototypes.page_rect.set(None);
        self.prototypes
            .host_sync
            .borrow_mut()
            .hide_and_return_focus();
    }

    pub(super) fn handle_prototype_window_mouse_down(
        &mut self,
        x: f32,
        y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.has_active_prototype_webview() {
            return;
        }
        let Some(rect) = self.prototypes.page_rect.get() else {
            return;
        };
        if rect.contains(x, y) {
            return;
        }
        let mut sync = self.prototypes.host_sync.borrow_mut();
        if sync.visible {
            sync.return_focus_to_parent();
        }
        if window.focused(cx).is_none() {
            window.focus(&self.focus, cx);
        }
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

    pub(super) fn prototypes_frame(
        &self,
        shell: &WeakEntity<Shell>,
        overlay_visibility: WebViewVisibilityInput,
        cx: &App,
    ) -> PrototypesFrame {
        let state = self.store.read(cx).state();
        let catalog =
            self.prototypes
                .model
                .build_catalog_view(&state.prototypes, &state.projects, now_ms());
        PrototypesFrame {
            model: self.prototypes.model.clone(),
            catalog,
            search: self.prototypes.search.clone(),
            pin_selector: self.prototypes.pin_selector.clone(),
            pin_label: self.prototypes.pin_label.clone(),
            pin_note: self.prototypes.pin_note.clone(),
            pin_edit_key: self.prototypes.pin_edit_key.clone(),
            pin_edit_value: self.prototypes.pin_edit_value.clone(),
            host_sync: self.prototypes.host_sync.clone(),
            page_rect: self.prototypes.page_rect.clone(),
            ipc_tx: self.prototypes.ipc_tx.clone(),
            overlay_visibility,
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
        .w(px(260.0))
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

    if let Some(letter) = selected_letter {
        let active_dir = set
            .directions
            .iter()
            .find(|dir| dir.letter.eq_ignore_ascii_case(letter));
        detail = detail.child(viewer_toolbar(
            set,
            active_dir,
            grid_directions.len(),
            model,
            &frame.shell,
            theme,
        ));
        detail = detail.child(viewer_and_inspector(
            frame,
            selected_key,
            letter,
            active_dir,
            theme,
        ));
    }

    if grid_directions.len() == 1 {
        let dir = grid_directions[0];
        detail = detail.child(
            div()
                .debug_selector(|| "prototypes-single-direction".to_owned())
                .child(direction_card(dir, true, &frame.shell, theme)),
        );
    } else if !grid_directions.is_empty() && model.show_all_directions {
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

fn viewer_toolbar(
    set: &PrototypeSetRow,
    active_dir: Option<&PrototypeDirectionCard>,
    direction_count: usize,
    model: &PrototypesPageModel,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = &theme.palette;
    let can_step = direction_count > 1;
    let prev_shell = shell.clone();
    let next_shell = shell.clone();
    let view_all_shell = shell.clone();
    let desktop_shell = shell.clone();
    let phone_shell = shell.clone();
    let browse_shell = shell.clone();
    let annotate_shell = shell.clone();
    let panel_shell = shell.clone();

    let dir_letter = active_dir.map_or_else(|| "?".to_owned(), |d| d.letter.clone());
    let dir_name = active_dir.map_or_else(|| set.title.clone(), |d| d.name.clone());

    let left = div()
        .min_w_0()
        .flex_1()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(SPACE_1))
        .child(
            div()
                .debug_selector(|| "prototypes-prev-direction".to_owned())
                .child(
                    IconButton::new(
                        "prototypes-prev-direction-btn",
                        IconName::ChevronLeft,
                        "Previous direction",
                    )
                    .variant(IconButtonVariant::Outline)
                    .size(ButtonSize::Compact)
                    .disabled(!can_step)
                    .on_click(move |_, cx| {
                        let _ = prev_shell.update(cx, |shell, cx| {
                            shell.step_prototype_direction(-1, cx);
                        });
                    }),
                ),
        )
        .child(
            div()
                .debug_selector(|| "prototypes-next-direction".to_owned())
                .child(
                    IconButton::new(
                        "prototypes-next-direction-btn",
                        IconName::ChevronRight,
                        "Next direction",
                    )
                    .variant(IconButtonVariant::Outline)
                    .size(ButtonSize::Compact)
                    .disabled(!can_step)
                    .on_click(move |_, cx| {
                        let _ = next_shell.update(cx, |shell, cx| {
                            shell.step_prototype_direction(1, cx);
                        });
                    }),
                ),
        )
        .child(Badge::text(dir_letter).tone(BadgeTone::Accent))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_style(TYPE_LABEL)
                .text_color(p.text.primary)
                .child(dir_name),
        );

    let right = div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(SPACE_1))
        .when(can_step, |row| {
            row.child(
                div()
                    .debug_selector(|| "prototypes-view-all-toggle".to_owned())
                    .child(
                        IconButton::new(
                            "prototypes-view-all-btn",
                            IconName::LayoutGrid,
                            "View all directions",
                        )
                        .variant(IconButtonVariant::Outline)
                        .size(ButtonSize::Compact)
                        .toggle(model.show_all_directions)
                        .on_click(move |_, cx| {
                            let _ = view_all_shell.update(cx, |shell, cx| {
                                shell.toggle_prototype_view_all(cx);
                            });
                        }),
                    ),
            )
        })
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .p(px(2.0))
                .rounded(px(RADIUS_MD))
                .bg(p.surface.sunken)
                .border_1()
                .border_color(p.border.subtle)
                .child(
                    div()
                        .debug_selector(|| "prototypes-viewport-desktop".to_owned())
                        .child(
                            IconButton::new(
                                "prototypes-vp-desktop-btn",
                                IconName::Globe,
                                "Desktop viewport",
                            )
                            .size(ButtonSize::Compact)
                            .toggle(model.viewport == PrototypeViewport::Desktop)
                            .on_click(move |_, cx| {
                                let _ = desktop_shell.update(cx, |shell, cx| {
                                    shell.set_prototype_viewport(PrototypeViewport::Desktop, cx);
                                });
                            }),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| "prototypes-viewport-phone".to_owned())
                        .child(
                            IconButton::new(
                                "prototypes-vp-phone-btn",
                                IconName::Smartphone,
                                "Phone viewport",
                            )
                            .size(ButtonSize::Compact)
                            .toggle(model.viewport == PrototypeViewport::Phone)
                            .on_click(move |_, cx| {
                                let _ = phone_shell.update(cx, |shell, cx| {
                                    shell.set_prototype_viewport(PrototypeViewport::Phone, cx);
                                });
                            }),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .p(px(2.0))
                .rounded(px(RADIUS_MD))
                .bg(p.surface.sunken)
                .border_1()
                .border_color(p.border.subtle)
                .child(
                    div()
                        .debug_selector(|| "prototypes-mode-browse".to_owned())
                        .child(
                            IconButton::new(
                                "prototypes-mode-browse-btn",
                                IconName::Eye,
                                "Browse prototype",
                            )
                            .size(ButtonSize::Compact)
                            .toggle(model.viewer_mode == PrototypeViewerMode::Browse)
                            .on_click(move |_, cx| {
                                let _ = browse_shell.update(cx, |shell, cx| {
                                    shell
                                        .set_prototype_viewer_mode(PrototypeViewerMode::Browse, cx);
                                });
                            }),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| "prototypes-mode-annotate".to_owned())
                        .child(
                            IconButton::new(
                                "prototypes-mode-annotate-btn",
                                IconName::Crosshair,
                                "Annotate elements",
                            )
                            .size(ButtonSize::Compact)
                            .toggle(model.viewer_mode == PrototypeViewerMode::Annotate)
                            .on_click(move |_, cx| {
                                let _ = annotate_shell.update(cx, |shell, cx| {
                                    shell.set_prototype_viewer_mode(
                                        PrototypeViewerMode::Annotate,
                                        cx,
                                    );
                                });
                            }),
                        ),
                ),
        )
        .child(
            div()
                .debug_selector(|| "prototypes-panel-toggle".to_owned())
                .child(
                    IconButton::new(
                        "prototypes-panel-btn",
                        IconName::PanelRight,
                        "Toggle annotations panel",
                    )
                    .variant(IconButtonVariant::Outline)
                    .size(ButtonSize::Compact)
                    .toggle(model.inspector_open)
                    .on_click(move |_, cx| {
                        let _ = panel_shell.update(cx, |shell, cx| {
                            shell.toggle_prototype_inspector(cx);
                        });
                    }),
                ),
        );

    div()
        .debug_selector(|| "prototypes-viewer-toolbar".to_owned())
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(SPACE_2))
        .p(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .bg(p.surface.sunken)
        .border_1()
        .border_color(p.border.subtle)
        .child(left)
        .child(right)
        .into_any_element()
}

fn viewer_and_inspector(
    frame: &PrototypesFrame,
    set_key: &PrototypeSetKey,
    direction_letter: &str,
    active_dir: Option<&PrototypeDirectionCard>,
    theme: &Theme,
) -> AnyElement {
    let model = &frame.model;
    let pins = model.pins_for_direction(set_key, direction_letter);
    let html = model.html_for_direction(set_key, direction_letter);

    let mut split = div()
        .debug_selector(|| "prototypes-viewer-split".to_owned())
        .flex()
        .flex_row()
        .items_start()
        .gap(px(SPACE_3))
        .child(viewer_stage(
            frame,
            set_key,
            direction_letter,
            active_dir,
            html,
            &pins,
            theme,
        ));

    if model.inspector_open {
        split = split.child(inspector_panel(frame, direction_letter, &pins, theme));
    }

    split.into_any_element()
}

fn viewer_stage(
    frame: &PrototypesFrame,
    set_key: &PrototypeSetKey,
    direction_letter: &str,
    active_dir: Option<&PrototypeDirectionCard>,
    html: Option<&str>,
    pins: &[&PrototypePin],
    theme: &Theme,
) -> AnyElement {
    let p = &theme.palette;
    let model = &frame.model;
    let owned_pins: Vec<PrototypePin> = pins.iter().map(|pin| (*pin).clone()).collect();

    let preview_inner = if let Some(raw_html) = html {
        let prepared =
            prepare_prototype_document(raw_html, model.viewer_mode, &owned_pins).into_owned();
        let doc_hash = hash_document(&set_key.id, direction_letter, model.viewer_mode, &prepared);
        let visibility = resolve_webview_visibility(WebViewVisibilityInput {
            work_panel_visible: true,
            browser_tab_selected: true,
            bounds_non_empty: frame
                .host_sync
                .borrow()
                .last_logical_bounds
                .is_none_or(LogicalRect::is_non_empty),
            ..frame.overlay_visibility
        });
        let should_show = visibility == WebViewVisibility::Visible;
        let host_sync = frame.host_sync.clone();
        let host_sync_click = frame.host_sync.clone();
        let page_rect = frame.page_rect.clone();
        let page_rect_click = frame.page_rect.clone();
        let ipc_tx = frame.ipc_tx.clone();
        let html_for_click = raw_html.to_owned();
        let click_shell = frame.shell.clone();
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let mount_shell = frame.shell.clone();
        let is_annotate = model.viewer_mode == PrototypeViewerMode::Annotate;

        let mut surface = div()
            .size_full()
            .bg(p.surface.sunken)
            .relative()
            .overflow_hidden();

        if visibility == WebViewVisibility::HiddenPlaceholder {
            surface = surface
                .debug_selector(|| "prototype-placeholder".to_owned())
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.tertiary)
                        .child("Prototype preview paused while overlay is open."),
                );
        } else {
            surface = surface.debug_selector(|| "prototype-webview-host".to_owned());
            if is_annotate {
                surface = surface.cursor_crosshair().on_mouse_down(
                    MouseButton::Left,
                    move |event: &MouseDownEvent, window, cx| {
                        let bounds = page_rect_click
                            .get()
                            .or_else(|| host_sync_click.borrow().last_logical_bounds);
                        let (x, y) = match bounds {
                            Some(rect) if rect.is_non_empty() => (
                                f64::from((f32::from(event.position.x) - rect.x) / rect.width)
                                    .clamp(0.0, 1.0),
                                f64::from((f32::from(event.position.y) - rect.y) / rect.height)
                                    .clamp(0.0, 1.0),
                            ),
                            _ => (0.5, 0.5),
                        };
                        let pick = pick_fallback_element_at(&html_for_click, x, y);
                        let _ = click_shell.update(cx, |shell, cx| {
                            shell.pick_prototype_element(pick, window, cx);
                        });
                    },
                );
            }
            // In headless tests or Linux (without a native mounted wry WebView), render a clean
            // static HTML preview + interactive pin markers inside the responsive frame.
            if !frame.host_sync.borrow().mounted {
                surface = surface.child(static_html_preview(
                    raw_html,
                    active_dir,
                    model.viewer_mode,
                    pins,
                    &frame.shell,
                    theme,
                ));
            }
        }

        div()
            .relative()
            .size_full()
            .child(
                gpui::canvas(
                    move |bounds, window, cx| {
                        let logical = LogicalRect {
                            x: f32::from(bounds.origin.x),
                            y: f32::from(bounds.origin.y),
                            width: f32::from(bounds.size.width),
                            height: f32::from(bounds.size.height),
                        };
                        page_rect.set(if should_show && logical.is_non_empty() {
                            Some(logical)
                        } else {
                            None
                        });
                        let scale = window.scale_factor();
                        let physical = scale_rect_to_physical(logical, scale);
                        #[cfg(any(target_os = "windows", target_os = "macos"))]
                        let mount_request = {
                            let mut sync = host_sync.borrow_mut();
                            sync_prototype_webview_in_prepaint(
                                &mut sync,
                                logical,
                                physical,
                                scale,
                                should_show,
                                &prepared,
                                doc_hash,
                                window,
                            )
                        };
                        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                        {
                            let _ = cx;
                            let mut sync = host_sync.borrow_mut();
                            sync_prototype_webview_in_prepaint(
                                &mut sync,
                                logical,
                                physical,
                                scale,
                                should_show,
                                &prepared,
                                doc_hash,
                                window,
                            );
                        }
                        #[cfg(any(target_os = "windows", target_os = "macos"))]
                        if let Some(host_window) = mount_request {
                            let window_handle_id = window.window_handle();
                            let mount_shell = mount_shell.clone();
                            let host_sync = host_sync.clone();
                            let mount_html = prepared.clone();
                            let mount_ipc_tx = ipc_tx.clone();
                            cx.spawn(async move |cx| {
                                let still_open = cx.update(|cx| {
                                    cx.windows().into_iter().any(|w| w == window_handle_id)
                                });
                                if !still_open {
                                    let _ = mount_shell.update(cx, |_, _| {
                                        host_sync.borrow_mut().mounting = false;
                                    });
                                    return;
                                }
                                #[cfg(target_os = "windows")]
                                let cached_env = mount_shell
                                    .update(cx, |shell, _| shell.browser.cached_env.clone())
                                    .ok()
                                    .flatten();
                                let built = build_prototype_child_webview(
                                    &host_window,
                                    &mount_html,
                                    physical,
                                    should_show,
                                    &mount_ipc_tx,
                                    #[cfg(target_os = "windows")]
                                    cached_env.as_ref(),
                                );
                                let _ = mount_shell.update(cx, |shell, cx| {
                                    #[cfg(target_os = "windows")]
                                    if let Ok(webview) = &built
                                        && shell.browser.cached_env.is_none()
                                    {
                                        shell.browser.cached_env =
                                            Some(capture_windows_env(webview));
                                    }
                                    let mut sync = host_sync.borrow_mut();
                                    sync.mounting = false;
                                    match built {
                                        Ok(webview) => {
                                            let _ = webview.set_visible(sync.visible);
                                            if let Some(latest_physical) = sync.last_physical_bounds
                                            {
                                                let _ = webview
                                                    .set_bounds(to_wry_rect(latest_physical));
                                            }
                                            sync.webview = Some(webview);
                                            sync.mounted = true;
                                            sync.loaded_doc_hash = Some(doc_hash);
                                            sync.loaded_documents += 1;
                                        }
                                        Err(error) => {
                                            sync.mount_error = Some(error);
                                            sync.loaded_doc_hash = Some(doc_hash);
                                            sync.loaded_documents += 1;
                                        }
                                    }
                                    let _ = shell;
                                    cx.notify();
                                });
                            })
                            .detach();
                        }
                    },
                    |_, (), _, _| (),
                )
                .absolute()
                .size_full(),
            )
            .child(surface)
            .into_any_element()
    } else {
        let text = if model.loading_set {
            "Loading prototype preview…"
        } else {
            "No HTML artifact captured for this direction."
        };
        div()
            .debug_selector(|| "prototype-static-empty".to_owned())
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(SPACE_4))
            .text_style(TYPE_BODY_SM)
            .text_color(p.text.tertiary)
            .child(text)
            .into_any_element()
    };

    let mut frame_box = div()
        .debug_selector(|| "prototypes-viewport-frame".to_owned())
        .h(px(360.0))
        .max_w_full()
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(p.border.default)
        .bg(p.surface.raised)
        .overflow_hidden()
        .child(preview_inner);
    frame_box = match model.viewport.preview_max_width() {
        Some(width) => frame_box.w(px(width)),
        None => frame_box.w_full(),
    };

    div()
        .debug_selector(|| "prototypes-viewer-stage".to_owned())
        .flex_1()
        .min_w_0()
        .p(px(SPACE_3))
        .rounded(px(RADIUS_MD))
        .bg(p.surface.sunken)
        .border_1()
        .border_color(p.border.subtle)
        .flex()
        .flex_col()
        .items_center()
        .gap(px(SPACE_2))
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child(match model.viewport {
                    PrototypeViewport::Desktop => "Desktop viewport (responsive)".to_owned(),
                    PrototypeViewport::Phone => {
                        format!("Phone viewport ({}px)", PHONE_VIEWPORT_WIDTH as u32)
                    }
                })
                .child(match model.viewer_mode {
                    PrototypeViewerMode::Browse => "Browse mode",
                    PrototypeViewerMode::Annotate => "Annotate mode · click an element to pin",
                }),
        )
        .child(frame_box)
        .into_any_element()
}

fn static_html_preview(
    html: &str,
    active_dir: Option<&PrototypeDirectionCard>,
    mode: PrototypeViewerMode,
    pins: &[&PrototypePin],
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = &theme.palette;
    let (title, snippet) = extract_html_summary(html);
    let elements = extract_interactive_elements(html);

    let mut body = div()
        .debug_selector(|| "prototype-static-preview".to_owned())
        .relative()
        .size_full()
        .p(px(SPACE_3))
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .bg(p.surface.raised);

    if let Some(title) = title.or_else(|| active_dir.map(|d| d.name.clone())) {
        body = body.child(
            div()
                .text_style(TYPE_BODY_STRONG)
                .text_color(p.text.primary)
                .child(title),
        );
    }
    if let Some(snippet) = snippet {
        body = body.child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child(snippet),
        );
    }
    if !elements.is_empty() {
        let mut elem_row = div().flex().flex_row().flex_wrap().gap(px(SPACE_1));
        for elem in elements {
            let pick = PrototypeElementPick {
                selector: elem.selector.clone(),
                element_kind: Some(elem.kind.clone()),
                label: Some(elem.label.clone()),
                ancestors: vec!["body".to_owned()],
                x: Some(0.5),
                y: Some(0.5),
            };
            let click_shell = shell.clone();
            let elem_id = format!("proto-elem-{}", elem.selector);
            if mode == PrototypeViewerMode::Annotate {
                elem_row = elem_row.child(
                    Button::new(elem_id, elem.label)
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Compact)
                        .on_click(move |window, cx| {
                            let pick = pick.clone();
                            let _ = click_shell.update(cx, |shell, cx| {
                                shell.pick_prototype_element(pick, window, cx);
                            });
                        }),
                );
            } else {
                elem_row = elem_row.child(Badge::text(elem.label).tone(BadgeTone::Neutral));
            }
        }
        body = body.child(elem_row);
    }

    for (idx, pin) in pins.iter().enumerate() {
        let x_pct = pin.x.unwrap_or(0.5).clamp(0.05, 0.92);
        let y_pct = pin.y.unwrap_or(0.5).clamp(0.08, 0.9);
        let pin_clone = (*pin).clone();
        let pin_id = pin.id.clone();
        let click_shell = shell.clone();
        body = body.child(
            div()
                .id(format!("prototype-pin-marker-{pin_id}"))
                .debug_selector(move || format!("prototype-pin-marker-{pin_id}"))
                .absolute()
                .left(gpui::relative(x_pct as f32))
                .top(gpui::relative(y_pct as f32))
                .px(px(SPACE_2))
                .py(px(2.0))
                .rounded(px(RADIUS_LG))
                .bg(p.accent.r#default)
                .text_style(TYPE_CAPTION)
                .text_color(p.text.on_accent)
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    let pin_clone = pin_clone.clone();
                    let _ = click_shell.update(cx, |shell, cx| {
                        shell.select_prototype_pin(pin_clone, window, cx);
                    });
                })
                .child(format!("#{}", idx + 1)),
        );
    }

    body.into_any_element()
}

fn inspector_panel(
    frame: &PrototypesFrame,
    direction_letter: &str,
    pins: &[&PrototypePin],
    theme: &Theme,
) -> AnyElement {
    let p = &theme.palette;
    let model = &frame.model;
    let add_shell = frame.shell.clone();

    let mut panel = div()
        .debug_selector(|| "prototypes-inspector-panel".to_owned())
        .w(px(260.0))
        .flex_none()
        .p(px(SPACE_3))
        .rounded(px(RADIUS_MD))
        .bg(p.surface.sunken)
        .border_1()
        .border_color(p.border.subtle)
        .flex()
        .flex_col()
        .gap(px(SPACE_3));

    if let Some(draft) = &model.draft_pin {
        panel = panel.child(pin_editor(frame, draft, theme));
    } else {
        panel = panel.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_style(TYPE_OVERLINE)
                        .text_color(p.text.secondary)
                        .child("ANNOTATIONS"),
                )
                .child(
                    div()
                        .debug_selector(|| "prototypes-pin-add".to_owned())
                        .child(
                            Button::new("prototypes-pin-add-btn", "Add pin")
                                .variant(ButtonVariant::Secondary)
                                .size(ButtonSize::Compact)
                                .leading_icon(IconName::Plus)
                                .on_click(move |window, cx| {
                                    let _ = add_shell.update(cx, |shell, cx| {
                                        shell.start_new_prototype_pin(window, cx);
                                    });
                                }),
                        ),
                ),
        );
    }

    let mut pin_list = div()
        .debug_selector(|| "prototypes-pins-section".to_owned())
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .child(
            div()
                .text_style(TYPE_OVERLINE)
                .text_color(p.text.secondary)
                .child(format!("PINS ON {direction_letter} ({})", pins.len())),
        );

    if pins.is_empty() {
        pin_list = pin_list.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child("Switch to Annotate and click an element, or add a pin above."),
        );
    } else {
        for pin in pins {
            let is_selected = model.selected_pin_id.as_deref() == Some(pin.id.as_str());
            let title = pin
                .label
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&pin.selector);
            let pin_id = pin.id.clone();
            let row_selector = format!("prototypes-pin-row-{pin_id}");
            let del_selector = format!("prototypes-pin-delete-row-{pin_id}");
            let select_pin = (*pin).clone();
            let select_shell = frame.shell.clone();
            let delete_shell = frame.shell.clone();
            let delete_id = pin.id.clone();
            let delete_dir = pin.direction.clone();
            let delete_sel = pin.selector.clone();

            let mut header_row = div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_style(TYPE_LABEL)
                        .text_color(p.text.primary)
                        .child(title.to_owned()),
                )
                .child(
                    div().debug_selector(move || del_selector.clone()).child(
                        IconButton::new(
                            format!("prototypes-pin-del-{pin_id}"),
                            IconName::Trash2,
                            "Delete pin",
                        )
                        .size(ButtonSize::Compact)
                        .on_click(move |_, cx| {
                            let id = delete_id.clone();
                            let dir = delete_dir.clone();
                            let sel = delete_sel.clone();
                            let _ = delete_shell.update(cx, |shell, cx| {
                                shell.delete_prototype_pin(Some(id), Some(dir), Some(sel), cx);
                            });
                        }),
                    ),
                );

            if let Some(vp) = &pin.viewport {
                header_row = header_row.child(Badge::text(vp.clone()).tone(BadgeTone::Neutral));
            }

            let mut pin_row = div()
                .id(format!("prototypes-pin-item-{pin_id}"))
                .debug_selector(move || row_selector.clone())
                .p(px(SPACE_2))
                .rounded(px(RADIUS_MD))
                .bg(if is_selected {
                    p.fill.selected_raised
                } else {
                    p.surface.raised
                })
                .border_1()
                .border_color(if is_selected {
                    p.accent.r#default
                } else {
                    p.border.subtle
                })
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    let pin = select_pin.clone();
                    let _ = select_shell.update(cx, |shell, cx| {
                        shell.select_prototype_pin(pin, window, cx);
                    });
                })
                .child(header_row)
                .child(
                    div()
                        .text_style(TYPE_MONO_SM)
                        .text_color(p.text.tertiary)
                        .child(pin.selector.clone()),
                );

            if let Some(note) = &pin.note {
                pin_row = pin_row.child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child(note.clone()),
                );
            }
            if !pin.edits.is_empty() {
                let mut edits_row = div().flex().flex_row().flex_wrap().gap(px(SPACE_1));
                for (k, v) in &pin.edits {
                    edits_row =
                        edits_row.child(Badge::text(format!("{k}: {v}")).tone(BadgeTone::Info));
                }
                pin_row = pin_row.child(edits_row);
            }
            pin_list = pin_list.child(pin_row);
        }
    }

    panel.child(pin_list).into_any_element()
}

fn pin_editor(frame: &PrototypesFrame, draft: &PrototypePinDraft, theme: &Theme) -> AnyElement {
    let p = &theme.palette;
    let save_shell = frame.shell.clone();
    let delete_shell = frame.shell.clone();
    let close_shell = frame.shell.clone();
    let add_edit_shell = frame.shell.clone();

    let mut meta = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(SPACE_1))
        .child(Badge::text(draft.viewport.label()).tone(BadgeTone::Neutral));
    if let Some(kind) = &draft.element_kind {
        meta = meta.child(Badge::text(kind.clone()).tone(BadgeTone::Neutral));
    }
    if let (Some(x), Some(y)) = (draft.x, draft.y) {
        meta = meta.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child(format!("{:.0}%, {:.0}%", x * 100.0, y * 100.0)),
        );
    }

    let mut editor = div()
        .debug_selector(|| "prototypes-pin-editor".to_owned())
        .p(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .bg(p.surface.raised)
        .border_1()
        .border_color(p.accent.r#default)
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_style(TYPE_LABEL)
                        .text_color(p.text.primary)
                        .child(if draft.persisted {
                            "Edit pin"
                        } else {
                            "New pin"
                        }),
                )
                .child(
                    div()
                        .debug_selector(|| "prototypes-pin-cancel".to_owned())
                        .child(
                            IconButton::new(
                                "prototypes-pin-cancel-btn",
                                IconName::X,
                                "Close pin editor",
                            )
                            .size(ButtonSize::Compact)
                            .on_click(move |_, cx| {
                                let _ = close_shell.update(cx, |shell, cx| {
                                    shell.close_prototype_pin_editor(cx);
                                });
                            }),
                        ),
                ),
        )
        .child(meta);

    if !draft.ancestors.is_empty() {
        editor = editor.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child(format!("Ancestors: {}", draft.ancestors.join(" > "))),
        );
    }

    editor = editor
        .child(
            div()
                .debug_selector(|| "prototypes-pin-selector-input".to_owned())
                .child(frame.pin_selector.clone()),
        )
        .child(
            div()
                .debug_selector(|| "prototypes-pin-label-input".to_owned())
                .child(frame.pin_label.clone()),
        )
        .child(
            div()
                .debug_selector(|| "prototypes-pin-note-input".to_owned())
                .child(frame.pin_note.clone()),
        );

    if !draft.edits.is_empty() {
        let mut edits = div().flex().flex_row().flex_wrap().gap(px(SPACE_1));
        for (key, value) in &draft.edits {
            let rm_key = key.clone();
            let rm_shell = frame.shell.clone();
            edits = edits.child(
                Button::new(
                    format!("prototypes-pin-edit-rm-{key}"),
                    format!("{key}: {value} ×"),
                )
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .on_click(move |_, cx| {
                    let key = rm_key.clone();
                    let _ = rm_shell.update(cx, |shell, cx| {
                        shell.remove_prototype_pin_edit(key, cx);
                    });
                }),
            );
        }
        editor = editor.child(edits);
    }

    editor = editor.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_1))
            .child(div().flex_1().min_w_0().child(frame.pin_edit_key.clone()))
            .child(div().flex_1().min_w_0().child(frame.pin_edit_value.clone()))
            .child(
                div()
                    .debug_selector(|| "prototypes-pin-edit-add".to_owned())
                    .child(
                        IconButton::new(
                            "prototypes-pin-edit-add-btn",
                            IconName::Plus,
                            "Add property edit",
                        )
                        .variant(IconButtonVariant::Outline)
                        .size(ButtonSize::Compact)
                        .on_click(move |window, cx| {
                            let _ = add_edit_shell.update(cx, |shell, cx| {
                                shell.add_prototype_pin_edit(window, cx);
                            });
                        }),
                    ),
            ),
    );

    if let Some(error) = &draft.error {
        editor = editor.child(Banner::new(
            "prototypes-pin-error",
            BannerVariant::Danger,
            error.clone(),
        ));
    }

    let mut actions = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(SPACE_2))
        .child(
            div()
                .debug_selector(|| "prototypes-pin-save".to_owned())
                .child(
                    Button::new("prototypes-pin-save-btn", "Save pin")
                        .variant(ButtonVariant::Primary)
                        .size(ButtonSize::Compact)
                        .disabled(draft.saving || draft.selector.trim().is_empty())
                        .on_click(move |_, cx| {
                            let _ = save_shell.update(cx, |shell, cx| {
                                shell.save_prototype_pin(cx);
                            });
                        }),
                ),
        );

    if draft.persisted {
        let pin_id = draft.pin_id.clone();
        let direction = Some(draft.direction.clone());
        let selector = Some(draft.selector.clone());
        actions = actions.child(
            div()
                .debug_selector(|| "prototypes-pin-delete".to_owned())
                .child(
                    Button::new("prototypes-pin-delete-btn", "Delete")
                        .variant(ButtonVariant::Danger)
                        .size(ButtonSize::Compact)
                        .disabled(draft.saving)
                        .on_click(move |_, cx| {
                            let pin_id = pin_id.clone();
                            let direction = direction.clone();
                            let selector = selector.clone();
                            let _ = delete_shell.update(cx, |shell, cx| {
                                shell.delete_prototype_pin(pin_id, direction, selector, cx);
                            });
                        }),
                ),
        );
    }

    editor.child(actions).into_any_element()
}

fn hash_document(
    set_id: &str,
    direction: &str,
    mode: PrototypeViewerMode,
    prepared_html: &str,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    set_id.hash(&mut hasher);
    direction.hash(&mut hasher);
    matches!(mode, PrototypeViewerMode::Annotate).hash(&mut hasher);
    prepared_html.hash(&mut hasher);
    hasher.finish()
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[allow(clippy::too_many_arguments)]
fn sync_prototype_webview_in_prepaint(
    sync: &mut PrototypeHostSync,
    logical: LogicalRect,
    physical: PhysicalRect,
    scale_factor: f32,
    should_show: bool,
    prepared_html: &str,
    doc_hash: u64,
    window: &Window,
) -> Option<HostWindowHandle> {
    let mut mount_request = None;
    if sync.webview.is_none()
        && !sync.mounting
        && sync.mount_error.is_none()
        && physical.width > 0
        && physical.height > 0
    {
        match HostWindowHandle::from_window(window) {
            Ok(host_window) => {
                sync.mounting = true;
                mount_request = Some(host_window);
            }
            Err(error) => {
                sync.mount_error = Some(error);
                sync.loaded_doc_hash = Some(doc_hash);
                sync.loaded_documents += 1;
            }
        }
    } else if !sync.mounting && sync.loaded_doc_hash != Some(doc_hash) {
        if let Some(webview) = &sync.webview {
            let _ = webview.load_html(prepared_html);
        }
        sync.loaded_doc_hash = Some(doc_hash);
        sync.loaded_documents += 1;
    }
    sync_child_webview_geometry_and_visibility(
        sync.webview.as_ref(),
        logical,
        physical,
        scale_factor,
        should_show,
        &mut sync.last_logical_bounds,
        &mut sync.last_physical_bounds,
        &mut sync.last_scale_factor,
        &mut sync.visible,
        &mut sync.focus_returned_count,
    );
    mount_request
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
#[allow(clippy::too_many_arguments)]
fn sync_prototype_webview_in_prepaint(
    sync: &mut PrototypeHostSync,
    logical: LogicalRect,
    physical: PhysicalRect,
    scale_factor: f32,
    should_show: bool,
    prepared_html: &str,
    doc_hash: u64,
    window: &Window,
) {
    let _ = (prepared_html, window);
    if sync.loaded_doc_hash != Some(doc_hash) {
        sync.loaded_doc_hash = Some(doc_hash);
        sync.loaded_documents += 1;
    }
    sync_child_webview_geometry_and_visibility(
        logical,
        physical,
        scale_factor,
        should_show,
        &mut sync.last_logical_bounds,
        &mut sync.last_physical_bounds,
        &mut sync.last_scale_factor,
        &mut sync.visible,
        &mut sync.focus_returned_count,
    );
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn build_prototype_child_webview(
    host_window: &HostWindowHandle,
    prepared_html: &str,
    physical: PhysicalRect,
    visible: bool,
    ipc_tx: &UnboundedSender<PrototypeElementPick>,
    #[cfg(target_os = "windows")] cached_env: Option<&EnvApplier>,
) -> Result<wry::WebView, String> {
    let tx = ipc_tx.clone();
    let mut builder = wry::WebViewBuilder::new()
        .with_bounds(to_wry_rect(physical))
        .with_visible(visible)
        .with_focused(false)
        .with_html(prepared_html)
        .with_navigation_handler(|url| url.starts_with("about:") || url.starts_with("data:"))
        .with_ipc_handler(move |req| {
            if let Ok(pick) = serde_json::from_str::<PrototypeElementPick>(req.body()) {
                let _ = tx.send(pick);
            }
        });
    #[cfg(target_os = "windows")]
    if let Some(apply_env) = cached_env {
        builder = apply_env(builder);
    }
    builder
        .build_as_child(host_window)
        .map_err(|err| err.to_string())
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
