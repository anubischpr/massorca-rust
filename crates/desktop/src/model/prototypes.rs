//! Pure Rust view model for the Prototypes list & direction-set page (PROTO-04, WS-41).
//!
//! Free of GPUI types so grouping, agent filtering, set rows, direction cards, and selection
//! transitions test directly as plain Rust (decision 0028).

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use massorca_protocol::methods::projects::Project;
use massorca_protocol::methods::prototypes::{
    PrototypeAnnotateParams, PrototypeAnnotateResult, PrototypeAnnotationAction,
    PrototypeDirectionSummary, PrototypeList, PrototypePin, PrototypeSet, PrototypeSetSummary,
};
use serde::{Deserialize, Serialize};

use super::agent_sessions::{agent_of_kind, built_in_agent_name};
use super::project_icon::ProjectGlyph;
use super::shell::Agent;
use super::usage::ago_text;
use super::workspace_flow::NO_PROJECT_LABEL;
use crate::service::Refusal;

/// Unique key of a prototype set across workspaces.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PrototypeSetKey {
    pub workspace_id: String,
    pub id: String,
}

impl PrototypeSetKey {
    pub fn from_summary(summary: &PrototypeSetSummary) -> Self {
        Self {
            workspace_id: summary.workspace_id.clone(),
            id: summary.id.clone(),
        }
    }
}

/// Active agent filter chip in the Prototypes page toolbar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PrototypeAgentFilter {
    #[default]
    All,
    Agent(String),
}

impl PrototypeAgentFilter {
    pub fn matches(&self, agent: Option<&str>) -> bool {
        match self {
            Self::All => true,
            Self::Agent(wanted) => agent.is_some_and(|actual| actual.eq_ignore_ascii_case(wanted)),
        }
    }

    pub fn selector_slug(&self) -> String {
        match self {
            Self::All => "all".to_owned(),
            Self::Agent(kind) => kind.to_ascii_lowercase(),
        }
    }
}

/// One filter chip in the Prototypes agent filter bar (`All`, plus one per agent present).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrototypeAgentChip {
    pub filter: PrototypeAgentFilter,
    pub label: String,
    pub count: u32,
    pub selected: bool,
    pub slug: String,
}

/// One direction/variant card shown in the set detail grid and sibling strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrototypeDirectionCard {
    pub letter: String,
    pub name: String,
    pub tradeoff: Option<String>,
    pub file: String,
    pub latest_version: u32,
    pub version_count: usize,
    pub starred: bool,
    pub is_main: bool,
    pub pin_count: usize,
    pub html_title: Option<String>,
    pub html_snippet: Option<String>,
    pub html_bytes: Option<usize>,
}

/// One prototype set row inside a project group (or the Archived group).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrototypeSetRow {
    pub id: String,
    pub workspace_id: String,
    pub workspace_name: Option<String>,
    pub project_id: Option<String>,
    pub project_name: String,
    pub title: String,
    pub prompt: Option<String>,
    pub age_text: String,
    pub agent: Agent,
    pub agent_label: String,
    pub session_id: Option<String>,
    pub design_system_badge: Option<String>,
    pub direction_count: u32,
    pub pin_count: u32,
    pub file_count: u32,
    pub archived: bool,
    pub folder: String,
    pub main_direction: Option<String>,
    pub directions: Vec<PrototypeDirectionCard>,
}

impl PrototypeSetRow {
    pub fn key(&self) -> PrototypeSetKey {
        PrototypeSetKey {
            workspace_id: self.workspace_id.clone(),
            id: self.id.clone(),
        }
    }

    /// Directions ordered with the main direction first for the sibling strip (PROTO-04).
    pub fn strip_directions(&self) -> Vec<&PrototypeDirectionCard> {
        let mut ordered: Vec<&PrototypeDirectionCard> = self.directions.iter().collect();
        ordered.sort_by(|a, b| {
            b.is_main
                .cmp(&a.is_main)
                .then_with(|| a.letter.cmp(&b.letter))
        });
        ordered
    }

    /// Directions ordered ascending by letter for the variants grid.
    pub fn grid_directions(&self) -> Vec<&PrototypeDirectionCard> {
        let mut ordered: Vec<&PrototypeDirectionCard> = self.directions.iter().collect();
        ordered.sort_by(|a, b| a.letter.cmp(&b.letter));
        ordered
    }
}

/// Active prototype sets grouped under one project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrototypeProjectGroup {
    pub id: String,
    pub name: String,
    pub icon: ProjectGlyph,
    pub sets: Vec<PrototypeSetRow>,
}

/// Derived catalog view for one render frame of the Prototypes page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrototypeCatalogView {
    pub project_groups: Vec<PrototypeProjectGroup>,
    pub archived_sets: Vec<PrototypeSetRow>,
    pub agent_chips: Vec<PrototypeAgentChip>,
    pub total_active: u32,
    pub has_any_sets: bool,
}

impl PrototypeCatalogView {
    /// Finds a visible set row by key across active project groups and archived sets.
    pub fn find_set(&self, key: &PrototypeSetKey) -> Option<&PrototypeSetRow> {
        self.project_groups
            .iter()
            .flat_map(|group| group.sets.iter())
            .chain(self.archived_sets.iter())
            .find(|row| row.workspace_id == key.workspace_id && row.id == key.id)
    }

    /// First visible set row (preferring active project groups before archived sets).
    pub fn first_set(&self) -> Option<&PrototypeSetRow> {
        self.project_groups
            .iter()
            .flat_map(|group| group.sets.iter())
            .chain(self.archived_sets.iter())
            .next()
    }
}

/// Logical width in pixels used when previewing a prototype at phone size (PROTO-05).
pub const PHONE_VIEWPORT_WIDTH: f32 = 390.0;

/// Responsive viewport preset for the prototype viewer (PROTO-05).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrototypeViewport {
    #[default]
    Desktop,
    Phone,
}

impl PrototypeViewport {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Phone => "phone",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Desktop => "Desktop",
            Self::Phone => "Phone",
        }
    }

    /// Fixed logical width in pixels for constrained preview containers, or `None` for full width.
    pub fn preview_max_width(self) -> Option<f32> {
        match self {
            Self::Desktop => None,
            Self::Phone => Some(PHONE_VIEWPORT_WIDTH),
        }
    }

    pub fn from_slug(slug: Option<&str>) -> Option<Self> {
        match slug?.trim().to_ascii_lowercase().as_str() {
            "desktop" => Some(Self::Desktop),
            "phone" | "mobile" => Some(Self::Phone),
            _ => None,
        }
    }
}

/// Interaction mode inside the prototype viewer (PROTO-05).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrototypeViewerMode {
    #[default]
    Browse,
    Annotate,
}

/// Element pick emitted by the annotate bridge or static fallback preview (PROTO-05).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrototypeElementPick {
    pub selector: String,
    #[serde(default)]
    pub element_kind: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub ancestors: Vec<String>,
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
}

/// In-memory annotation pin draft open in the inspector panel (PROTO-05).
#[derive(Clone, Debug, PartialEq)]
pub struct PrototypePinDraft {
    pub pin_id: Option<String>,
    pub direction: String,
    pub version: Option<u32>,
    pub selector: String,
    pub element_kind: Option<String>,
    pub label: String,
    pub note: String,
    pub edits: BTreeMap<String, String>,
    pub ancestors: Vec<String>,
    pub viewport: PrototypeViewport,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub persisted: bool,
    pub saving: bool,
    pub error: Option<String>,
}

impl PrototypePinDraft {
    /// Creates an editor draft from an already-persisted pin.
    pub fn from_pin(pin: &PrototypePin) -> Self {
        Self {
            pin_id: Some(pin.id.clone()),
            direction: pin.direction.clone(),
            version: pin.version,
            selector: pin.selector.clone(),
            element_kind: pin.element_kind.clone(),
            label: pin.label.clone().unwrap_or_default(),
            note: pin.note.clone().unwrap_or_default(),
            edits: pin.edits.clone(),
            ancestors: Vec::new(),
            viewport: PrototypeViewport::from_slug(pin.viewport.as_deref()).unwrap_or_default(),
            x: pin.x.map(clamp_unit),
            y: pin.y.map(clamp_unit),
            persisted: true,
            saving: false,
            error: None,
        }
    }

    /// Creates an untouched draft from a live element pick.
    pub fn from_pick(
        direction: &str,
        version: Option<u32>,
        viewport: PrototypeViewport,
        pick: PrototypeElementPick,
    ) -> Self {
        Self {
            pin_id: None,
            direction: direction.to_owned(),
            version,
            selector: pick.selector,
            element_kind: pick.element_kind,
            label: pick.label.unwrap_or_default(),
            note: String::new(),
            edits: BTreeMap::new(),
            ancestors: pick.ancestors,
            viewport,
            x: pick.x.map(clamp_unit),
            y: pick.y.map(clamp_unit),
            persisted: false,
            saving: false,
            error: None,
        }
    }

    /// PROTO-05: untouched drafts are dropped when selection moves or closes.
    pub fn is_untouched(&self) -> bool {
        !self.persisted && self.note.trim().is_empty() && self.edits.is_empty()
    }

    /// Sets or removes a style/token edit key on this draft; empty values drop the key.
    pub fn set_edit(&mut self, key: &str, value: &str) {
        let key = key.trim();
        let value = value.trim();
        if key.is_empty() {
            return;
        }
        if value.is_empty() {
            self.edits.remove(key);
        } else {
            self.edits.insert(key.to_owned(), value.to_owned());
        }
    }

    pub fn remove_edit(&mut self, key: &str) {
        self.edits.remove(key);
    }

    /// Builds `prototype.annotate` upsert params, sending `replace_edits: true` so cleared edits drop.
    pub fn to_upsert_params(&self, set_key: &PrototypeSetKey) -> PrototypeAnnotateParams {
        PrototypeAnnotateParams {
            id: set_key.id.clone(),
            workspace: Some(set_key.workspace_id.clone()),
            action: PrototypeAnnotationAction::Upsert,
            pin_id: self.pin_id.clone(),
            direction: Some(self.direction.clone()),
            version: self.version,
            selector: Some(self.selector.trim().to_owned()),
            element_kind: self.element_kind.clone(),
            label: Some(self.label.trim().to_owned()),
            note: Some(self.note.trim().to_owned()),
            edits: self.edits.clone(),
            replace_edits: true,
            viewport: Some(self.viewport.slug().to_owned()),
            x: self.x.map(clamp_unit),
            y: self.y.map(clamp_unit),
            attachment: None,
        }
    }

    /// Builds `prototype.annotate` delete params when the pin exists on disk.
    pub fn to_delete_params(&self, set_key: &PrototypeSetKey) -> Option<PrototypeAnnotateParams> {
        if !self.persisted && self.pin_id.is_none() {
            return None;
        }
        Some(PrototypeAnnotateParams {
            id: set_key.id.clone(),
            workspace: Some(set_key.workspace_id.clone()),
            action: PrototypeAnnotationAction::Delete,
            pin_id: self.pin_id.clone(),
            direction: Some(self.direction.clone()),
            version: self.version,
            selector: Some(self.selector.clone()),
            ..Default::default()
        })
    }
}

/// State backing the Prototypes full page (`Page::Prototypes`).
#[derive(Clone, Debug, PartialEq)]
pub struct PrototypesPageModel {
    pub agent_filter: PrototypeAgentFilter,
    pub query: String,
    pub selected_set: Option<PrototypeSetKey>,
    pub selected_direction: Option<String>,
    pub loaded_set: Option<PrototypeSet>,
    pub loading_list: bool,
    pub list_error: Option<String>,
    pub loading_set: bool,
    pub set_error: Option<String>,
    pub viewport: PrototypeViewport,
    pub viewer_mode: PrototypeViewerMode,
    pub inspector_open: bool,
    pub show_all_directions: bool,
    pub draft_pin: Option<PrototypePinDraft>,
    pub selected_pin_id: Option<String>,
    pub pin_fields_revision: u64,
}

impl Default for PrototypesPageModel {
    fn default() -> Self {
        Self {
            agent_filter: PrototypeAgentFilter::default(),
            query: String::new(),
            selected_set: None,
            selected_direction: None,
            loaded_set: None,
            loading_list: false,
            list_error: None,
            loading_set: false,
            set_error: None,
            viewport: PrototypeViewport::default(),
            viewer_mode: PrototypeViewerMode::default(),
            inspector_open: true,
            show_all_directions: true,
            draft_pin: None,
            selected_pin_id: None,
            pin_fields_revision: 0,
        }
    }
}

impl PrototypesPageModel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds the grouped and filtered catalog view from `PrototypeList` and `Project` metadata.
    pub fn build_catalog_view(
        &self,
        list: &PrototypeList,
        projects: &[Project],
        now_ms: i64,
    ) -> PrototypeCatalogView {
        let has_any_sets = !list.sets.is_empty();
        let active_total =
            u32::try_from(list.sets.iter().filter(|s| !s.archived).count()).unwrap_or(u32::MAX);
        let total_active = if list.active_count > 0 || active_total == 0 {
            list.active_count
        } else {
            active_total
        };
        let agent_chips = build_agent_chips(&list.sets, &self.agent_filter);
        let query = self.query.trim().to_ascii_lowercase();

        let filtered: Vec<&PrototypeSetSummary> = list
            .sets
            .iter()
            .filter(|set| self.agent_filter.matches(set.agent.as_deref()))
            .filter(|set| matches_query(set, &query))
            .collect();

        let mut grouped: BTreeMap<String, (String, ProjectGlyph, Vec<PrototypeSetRow>)> =
            BTreeMap::new();
        let mut archived_sets = Vec::new();

        for summary in filtered {
            let loaded_for_set = self.loaded_set.as_ref().filter(|loaded| {
                loaded.set.id == summary.id && loaded.set.workspace_id == summary.workspace_id
            });
            let row = build_set_row(summary, projects, loaded_for_set, now_ms);
            if row.archived {
                archived_sets.push(row);
                continue;
            }
            let (group_key, group_name, icon) = resolve_project_group(summary, projects);
            grouped
                .entry(group_key)
                .or_insert_with(|| (group_name, icon, Vec::new()))
                .2
                .push(row);
        }

        // Order project groups by `projects` order first, then any unlisted/No-project groups by name.
        let mut project_groups = Vec::with_capacity(grouped.len());
        for project in projects {
            if let Some((name, icon, sets)) = grouped.remove(&project.id) {
                project_groups.push(PrototypeProjectGroup {
                    id: project.id.clone(),
                    name,
                    icon,
                    sets,
                });
            }
        }
        let mut remaining: Vec<PrototypeProjectGroup> = grouped
            .into_iter()
            .map(|(id, (name, icon, sets))| PrototypeProjectGroup {
                id,
                name,
                icon,
                sets,
            })
            .collect();
        remaining.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        project_groups.extend(remaining);

        PrototypeCatalogView {
            project_groups,
            archived_sets,
            agent_chips,
            total_active,
            has_any_sets,
        }
    }

    /// Selects a set and returns `Some(key)` if its detail (`prototype.get`) should be loaded.
    pub fn select_set(
        &mut self,
        key: PrototypeSetKey,
        summary: Option<&PrototypeSetSummary>,
    ) -> Option<PrototypeSetKey> {
        let already_selected = self.selected_set.as_ref() == Some(&key);
        if !already_selected {
            self.clear_pin_selection();
        }
        self.selected_set = Some(key.clone());
        self.set_error = None;
        if let Some(summary) = summary {
            self.selected_direction =
                pick_default_direction(summary, self.selected_direction.as_deref());
        } else if !already_selected {
            self.selected_direction = None;
        }
        let already_loaded = self.loaded_set.as_ref().is_some_and(|loaded| {
            loaded.set.id == key.id && loaded.set.workspace_id == key.workspace_id
        });
        if already_loaded && already_selected {
            None
        } else {
            if !already_loaded {
                self.loaded_set = None;
            }
            self.loading_set = true;
            Some(key)
        }
    }

    /// Selects a direction letter inside the active set.
    pub fn select_direction(&mut self, letter: impl Into<String>) {
        let next = letter.into();
        let changed = self
            .selected_direction
            .as_deref()
            .is_none_or(|cur| !cur.eq_ignore_ascii_case(&next));
        if changed {
            self.clear_pin_selection();
        }
        self.selected_direction = Some(next);
    }

    /// Cycles to the next (`delta > 0`) or previous (`delta < 0`) direction in the active set.
    pub fn step_direction(
        &mut self,
        summary: &PrototypeSetSummary,
        delta: isize,
    ) -> Option<String> {
        if summary.directions.is_empty() {
            return None;
        }
        let mut ordered: Vec<&str> = summary
            .directions
            .iter()
            .map(|dir| dir.letter.as_str())
            .collect();
        ordered.sort();
        let current_idx = self
            .selected_direction
            .as_deref()
            .and_then(|cur| {
                ordered
                    .iter()
                    .position(|letter| letter.eq_ignore_ascii_case(cur))
            })
            .unwrap_or(0);
        let len = ordered.len() as isize;
        let next_idx = (current_idx as isize + delta).rem_euclid(len) as usize;
        let next = ordered[next_idx].to_owned();
        self.select_direction(next.clone());
        Some(next)
    }

    pub fn set_viewport(&mut self, viewport: PrototypeViewport) {
        self.viewport = viewport;
        if let Some(draft) = &mut self.draft_pin
            && !draft.persisted
        {
            draft.viewport = viewport;
        }
    }

    pub fn set_viewer_mode(&mut self, mode: PrototypeViewerMode) {
        self.viewer_mode = mode;
        if mode == PrototypeViewerMode::Browse {
            self.drop_untouched_draft();
        }
    }

    pub fn toggle_inspector(&mut self) {
        self.inspector_open = !self.inspector_open;
    }

    pub fn toggle_show_all_directions(&mut self) {
        self.show_all_directions = !self.show_all_directions;
    }

    /// Updates the agent filter and returns a set key to fetch if the visible selection changed.
    pub fn set_agent_filter(
        &mut self,
        filter: PrototypeAgentFilter,
        list: &PrototypeList,
        projects: &[Project],
        now_ms: i64,
    ) -> Option<PrototypeSetKey> {
        self.agent_filter = filter;
        self.reconcile_selection(list, projects, now_ms)
    }

    /// Updates the text search query and returns a set key to fetch if the visible selection changed.
    pub fn set_query(
        &mut self,
        query: impl Into<String>,
        list: &PrototypeList,
        projects: &[Project],
        now_ms: i64,
    ) -> Option<PrototypeSetKey> {
        self.query = query.into();
        self.reconcile_selection(list, projects, now_ms)
    }

    /// Records the result of a `prototype.list` call and reconciles the active selection.
    pub fn set_list_result(
        &mut self,
        result: Result<&PrototypeList, Refusal>,
        projects: &[Project],
        now_ms: i64,
    ) -> Option<PrototypeSetKey> {
        self.loading_list = false;
        match result {
            Ok(list) => {
                self.list_error = None;
                self.reconcile_selection(list, projects, now_ms)
            }
            Err(refusal) => {
                self.list_error = Some(refusal.message());
                None
            }
        }
    }

    /// Keeps `selected_set` pointing at a visible set when the list or filters change.
    pub fn reconcile_selection(
        &mut self,
        list: &PrototypeList,
        projects: &[Project],
        now_ms: i64,
    ) -> Option<PrototypeSetKey> {
        let view = self.build_catalog_view(list, projects, now_ms);
        if let Some(current) = &self.selected_set
            && let Some(row) = view.find_set(current)
        {
            let summary = list
                .sets
                .iter()
                .find(|s| s.id == row.id && s.workspace_id == row.workspace_id);
            if let Some(summary) = summary {
                self.selected_direction =
                    pick_default_direction(summary, self.selected_direction.as_deref());
            }
            let needs_load = self.loaded_set.as_ref().is_none_or(|loaded| {
                loaded.set.id != current.id || loaded.set.workspace_id != current.workspace_id
            });
            return if needs_load && !self.loading_set {
                self.loading_set = true;
                Some(current.clone())
            } else {
                None
            };
        }

        if let Some(first) = view.first_set() {
            let key = first.key();
            let summary = list
                .sets
                .iter()
                .find(|s| s.id == key.id && s.workspace_id == key.workspace_id);
            return self.select_set(key, summary);
        }

        self.selected_set = None;
        self.selected_direction = None;
        self.loaded_set = None;
        self.loading_set = false;
        self.set_error = None;
        None
    }

    /// Stores the result of a `prototype.get` call if it still matches `selected_set`.
    pub fn set_detail_result(
        &mut self,
        key: &PrototypeSetKey,
        result: Result<PrototypeSet, Refusal>,
    ) {
        if self.selected_set.as_ref() != Some(key) {
            return;
        }
        self.loading_set = false;
        match result {
            Ok(detail) => {
                self.set_error = None;
                self.selected_direction =
                    pick_default_direction(&detail.set, self.selected_direction.as_deref());
                self.loaded_set = Some(detail);
            }
            Err(refusal) => {
                self.loaded_set = None;
                self.set_error = Some(refusal.message());
            }
        }
    }

    /// Pins belonging to `direction` in `loaded_set` (if loaded for the active set).
    pub fn pins_for_direction(&self, key: &PrototypeSetKey, direction: &str) -> Vec<&PrototypePin> {
        let Some(loaded) = &self.loaded_set else {
            return Vec::new();
        };
        if loaded.set.id != key.id || loaded.set.workspace_id != key.workspace_id {
            return Vec::new();
        }
        loaded
            .pins
            .iter()
            .filter(|pin| pin.direction.eq_ignore_ascii_case(direction))
            .collect()
    }

    /// Returns the bounded HTML source for `(key, direction)` if loaded.
    pub fn html_for_direction(&self, key: &PrototypeSetKey, direction: &str) -> Option<&str> {
        let loaded = self.loaded_set.as_ref()?;
        if loaded.set.id != key.id || loaded.set.workspace_id != key.workspace_id {
            return None;
        }
        loaded
            .direction_html
            .get(direction)
            .or_else(|| {
                loaded
                    .direction_html
                    .iter()
                    .find(|(letter, _)| letter.eq_ignore_ascii_case(direction))
                    .map(|(_, html)| html)
            })
            .map(String::as_str)
    }

    /// Latest direction version number from `loaded_set` if available.
    pub fn latest_version_for_direction(&self, direction: &str) -> Option<u32> {
        self.loaded_set
            .as_ref()?
            .set
            .directions
            .iter()
            .find(|dir| dir.letter.eq_ignore_ascii_case(direction))
            .map(|dir| dir.latest_version)
    }

    /// Handles picking an element inside the viewer: drops untouched drafts, brings back the
    /// side panel, and reuses an existing pin on `(direction, selector)` when one exists (PROTO-05).
    pub fn pick_element(
        &mut self,
        set_key: &PrototypeSetKey,
        direction: &str,
        pick: PrototypeElementPick,
    ) {
        self.drop_untouched_draft();
        self.inspector_open = true;

        let existing = self
            .pins_for_direction(set_key, direction)
            .into_iter()
            .find(|pin| pin.selector == pick.selector)
            .cloned();

        if let Some(pin) = existing {
            self.selected_pin_id = Some(pin.id.clone());
            let mut draft = PrototypePinDraft::from_pin(&pin);
            draft.ancestors = pick.ancestors;
            self.draft_pin = Some(draft);
        } else {
            self.selected_pin_id = None;
            let version = self.latest_version_for_direction(direction);
            self.draft_pin = Some(PrototypePinDraft::from_pick(
                direction,
                version,
                self.viewport,
                pick,
            ));
        }
        self.pin_fields_revision = self.pin_fields_revision.wrapping_add(1);
    }

    /// Opens an existing persisted pin in the inspector panel and reveals the panel (PROTO-05).
    pub fn select_pin(&mut self, pin: &PrototypePin) {
        self.drop_untouched_draft();
        self.inspector_open = true;
        self.selected_pin_id = Some(pin.id.clone());
        self.draft_pin = Some(PrototypePinDraft::from_pin(pin));
        self.pin_fields_revision = self.pin_fields_revision.wrapping_add(1);
    }

    /// Starts a new manual pin draft on `direction` at optional coordinates.
    pub fn start_new_pin(
        &mut self,
        direction: &str,
        selector: impl Into<String>,
        x: Option<f64>,
        y: Option<f64>,
    ) {
        self.drop_untouched_draft();
        self.inspector_open = true;
        self.selected_pin_id = None;
        let version = self.latest_version_for_direction(direction);
        self.draft_pin = Some(PrototypePinDraft::from_pick(
            direction,
            version,
            self.viewport,
            PrototypeElementPick {
                selector: selector.into(),
                element_kind: Some("box".to_owned()),
                label: None,
                ancestors: Vec::new(),
                x,
                y,
            },
        ));
        self.pin_fields_revision = self.pin_fields_revision.wrapping_add(1);
    }

    /// Updates editable text fields on the active draft pin.
    pub fn update_draft_fields(&mut self, selector: &str, label: &str, note: &str) {
        if let Some(draft) = &mut self.draft_pin {
            draft.selector = selector.to_owned();
            draft.label = label.to_owned();
            draft.note = note.to_owned();
        }
    }

    /// Sets or removes a style/token override on the active draft pin.
    pub fn set_draft_edit(&mut self, key: &str, value: &str) {
        if let Some(draft) = &mut self.draft_pin {
            draft.set_edit(key, value);
        }
    }

    pub fn remove_draft_edit(&mut self, key: &str) {
        if let Some(draft) = &mut self.draft_pin {
            draft.remove_edit(key);
        }
    }

    /// Closes the pin editor, dropping any untouched draft (PROTO-05).
    pub fn close_pin_editor(&mut self) {
        self.clear_pin_selection();
    }

    /// Marks the active draft pin as saving before dispatching `prototype.annotate`.
    pub fn begin_pin_mutation(&mut self) {
        if let Some(draft) = &mut self.draft_pin {
            draft.saving = true;
            draft.error = None;
        }
    }

    /// Applies the server's `prototype.annotate` response to `loaded_set` and the active draft.
    pub fn apply_annotate_result(
        &mut self,
        key: &PrototypeSetKey,
        result: Result<PrototypeAnnotateResult, Refusal>,
    ) {
        match result {
            Ok(outcome) => {
                if let Some(loaded) = &mut self.loaded_set
                    && loaded.set.id == key.id
                    && loaded.set.workspace_id == key.workspace_id
                {
                    loaded.pins = outcome.pins;
                    loaded.set.pin_count = u32::try_from(loaded.pins.len()).unwrap_or(u32::MAX);
                }
                match outcome.action {
                    PrototypeAnnotationAction::Delete => {
                        self.clear_pin_selection();
                    }
                    _ => {
                        if let Some(saved) = outcome.pin {
                            self.selected_pin_id = Some(saved.id.clone());
                            let ancestors = self
                                .draft_pin
                                .as_ref()
                                .map(|d| d.ancestors.clone())
                                .unwrap_or_default();
                            let mut draft = PrototypePinDraft::from_pin(&saved);
                            draft.ancestors = ancestors;
                            self.draft_pin = Some(draft);
                            self.pin_fields_revision = self.pin_fields_revision.wrapping_add(1);
                        } else if let Some(draft) = &mut self.draft_pin {
                            draft.saving = false;
                            draft.persisted = true;
                        }
                    }
                }
            }
            Err(refusal) => {
                if let Some(draft) = &mut self.draft_pin {
                    draft.saving = false;
                    draft.error = Some(refusal.message());
                }
            }
        }
    }

    fn drop_untouched_draft(&mut self) {
        if self
            .draft_pin
            .as_ref()
            .is_some_and(PrototypePinDraft::is_untouched)
        {
            self.draft_pin = None;
            self.selected_pin_id = None;
        }
    }

    fn clear_pin_selection(&mut self) {
        self.draft_pin = None;
        self.selected_pin_id = None;
        self.pin_fields_revision = self.pin_fields_revision.wrapping_add(1);
    }
}

fn clamp_unit(value: f64) -> f64 {
    if !value.is_finite() {
        0.5
    } else {
        value.clamp(0.0, 1.0)
    }
}

fn pick_default_direction(summary: &PrototypeSetSummary, current: Option<&str>) -> Option<String> {
    if let Some(letter) = current
        && summary
            .directions
            .iter()
            .any(|dir| dir.letter.eq_ignore_ascii_case(letter))
    {
        return Some(letter.to_owned());
    }
    summary
        .main_direction
        .clone()
        .filter(|main| {
            summary
                .directions
                .iter()
                .any(|dir| dir.letter.eq_ignore_ascii_case(main))
        })
        .or_else(|| {
            summary
                .directions
                .iter()
                .find(|dir| dir.is_main)
                .map(|dir| dir.letter.clone())
        })
        .or_else(|| summary.directions.first().map(|dir| dir.letter.clone()))
}

fn build_agent_chips(
    sets: &[PrototypeSetSummary],
    active: &PrototypeAgentFilter,
) -> Vec<PrototypeAgentChip> {
    let active_sets: Vec<&PrototypeSetSummary> = sets.iter().filter(|s| !s.archived).collect();
    let total_active = u32::try_from(active_sets.len()).unwrap_or(u32::MAX);

    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    for set in sets {
        let Some(raw) = set
            .agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let normalized = raw.to_ascii_lowercase();
        let entry = counts.entry(normalized).or_insert(0);
        if !set.archived {
            *entry = entry.saturating_add(1);
        }
    }

    let mut agents: Vec<(String, u32)> = counts.into_iter().collect();
    agents.sort_by(|(a, _), (b, _)| {
        agent_sort_key(a)
            .cmp(&agent_sort_key(b))
            .then_with(|| a.cmp(b))
    });

    let mut chips = Vec::with_capacity(1 + agents.len());
    chips.push(PrototypeAgentChip {
        filter: PrototypeAgentFilter::All,
        label: "All".to_owned(),
        count: total_active,
        selected: *active == PrototypeAgentFilter::All,
        slug: "all".to_owned(),
    });
    for (kind, count) in agents {
        let filter = PrototypeAgentFilter::Agent(kind.clone());
        chips.push(PrototypeAgentChip {
            label: agent_display_label(Some(&kind)),
            count,
            selected: *active == filter,
            slug: filter.selector_slug(),
            filter,
        });
    }
    chips
}

fn agent_sort_key(kind: &str) -> usize {
    match kind {
        "claude" => 0,
        "codex" => 1,
        "antigravity" => 2,
        "gentle-shell" | "gentle_shell" => 3,
        "gemini" => 4,
        "opencode" => 5,
        "cursor" => 6,
        _ => 7,
    }
}

fn agent_display_label(kind: Option<&str>) -> String {
    let Some(raw) = kind.map(str::trim).filter(|s| !s.is_empty()) else {
        return "Agent".to_owned();
    };
    match agent_of_kind(raw) {
        Agent::Unknown => capitalize_kind(raw),
        known => built_in_agent_name(&known).to_owned(),
    }
}

fn capitalize_kind(raw: &str) -> String {
    let mut chars = raw.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => "Agent".to_owned(),
    }
}

fn resolve_project_group(
    summary: &PrototypeSetSummary,
    projects: &[Project],
) -> (String, String, ProjectGlyph) {
    if let Some(project_id) = summary.project_id.as_deref()
        && let Some(project) = projects.iter().find(|p| p.id == project_id)
    {
        return (
            project.id.clone(),
            project.name.clone(),
            ProjectGlyph::of(project.icon.as_ref()),
        );
    }
    if let Some(project_id) = summary.project_id.as_deref().filter(|s| !s.is_empty()) {
        let name = summary
            .project_name
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| project_id.to_owned());
        return (project_id.to_owned(), name, ProjectGlyph::Folder);
    }
    if let Some(project_name) = summary.project_name.as_deref().filter(|s| !s.is_empty()) {
        return (
            format!("name:{project_name}"),
            project_name.to_owned(),
            ProjectGlyph::Folder,
        );
    }
    (
        NO_PROJECT_LABEL.to_owned(),
        NO_PROJECT_LABEL.to_owned(),
        ProjectGlyph::Folder,
    )
}

fn build_set_row(
    summary: &PrototypeSetSummary,
    projects: &[Project],
    loaded: Option<&PrototypeSet>,
    now_ms: i64,
) -> PrototypeSetRow {
    let (_, project_name, _) = resolve_project_group(summary, projects);
    let title = if !summary.title.trim().is_empty() {
        summary.title.clone()
    } else if let Some(prompt) = summary
        .prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        prompt.to_owned()
    } else {
        summary.id.clone()
    };
    let timestamp = summary.updated_at_ms.max(summary.created_at_ms);
    let age_text = if timestamp > 0 && now_ms >= timestamp {
        ago_text(now_ms.saturating_sub(timestamp))
    } else {
        "just now".to_owned()
    };
    let agent = summary
        .agent
        .as_deref()
        .map(agent_of_kind)
        .unwrap_or(Agent::Unknown);
    let agent_label = agent_display_label(summary.agent.as_deref());
    let design_system_badge = summary
        .design_system_version
        .map(|version| format!("built on v{version}"));
    let directions = summary
        .directions
        .iter()
        .map(|dir| build_direction_card(dir, loaded))
        .collect();

    PrototypeSetRow {
        id: summary.id.clone(),
        workspace_id: summary.workspace_id.clone(),
        workspace_name: summary.workspace_name.clone(),
        project_id: summary.project_id.clone(),
        project_name,
        title,
        prompt: summary.prompt.clone(),
        age_text,
        agent,
        agent_label,
        session_id: summary.session_id.clone(),
        design_system_badge,
        direction_count: summary.direction_count,
        pin_count: summary.pin_count,
        file_count: summary.file_count,
        archived: summary.archived,
        folder: summary.folder.clone(),
        main_direction: summary.main_direction.clone(),
        directions,
    }
}

fn build_direction_card(
    dir: &PrototypeDirectionSummary,
    loaded: Option<&PrototypeSet>,
) -> PrototypeDirectionCard {
    let pin_count = loaded.map_or(0, |set| {
        set.pins
            .iter()
            .filter(|pin| pin.direction.eq_ignore_ascii_case(&dir.letter))
            .count()
    });
    let html = loaded.and_then(|set| set.direction_html.get(&dir.letter));
    let (html_title, html_snippet) = html.map_or((None, None), |src| extract_html_summary(src));
    let html_bytes = html.map(String::len);
    PrototypeDirectionCard {
        letter: dir.letter.clone(),
        name: dir
            .name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("Direction {}", dir.letter)),
        tradeoff: dir.tradeoff.clone().filter(|s| !s.trim().is_empty()),
        file: dir.file.clone(),
        latest_version: dir.latest_version,
        version_count: dir.versions.len().max(1),
        starred: dir.starred,
        is_main: dir.is_main,
        pin_count,
        html_title,
        html_snippet,
        html_bytes,
    }
}

fn matches_query(summary: &PrototypeSetSummary, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let haystacks = [
        Some(summary.id.as_str()),
        Some(summary.title.as_str()),
        summary.prompt.as_deref(),
        summary.project_name.as_deref(),
        summary.workspace_name.as_deref(),
        summary.agent.as_deref(),
    ];
    haystacks
        .into_iter()
        .flatten()
        .any(|text| text.to_ascii_lowercase().contains(query))
}

/// Extracts a plain-text `<title>` and compact visible text snippet from bounded prototype HTML.
pub fn extract_html_summary(html: &str) -> (Option<String>, Option<String>) {
    let lower = html.to_ascii_lowercase();
    let title = find_tag_inner(html, &lower, "title")
        .map(collapse_whitespace)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(&s, 64));

    let body_src = find_tag_inner(html, &lower, "body").unwrap_or(html);
    let stripped = strip_html_text(body_src);
    let collapsed = collapse_whitespace(&stripped);
    let snippet = (!collapsed.is_empty()).then(|| truncate_chars(&collapsed, 160));
    (title, snippet)
}

fn find_tag_inner<'a>(original: &'a str, lower: &str, tag: &str) -> Option<&'a str> {
    let open_pat = format!("<{tag}");
    let start_open = lower.find(&open_pat)?;
    let after_open = lower[start_open..].find('>')? + start_open + 1;
    let close_pat = format!("</{tag}>");
    let end = lower[after_open..].find(&close_pat)? + after_open;
    original.get(after_open..end)
}

fn strip_html_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len().min(512));
    let mut chars = input.char_indices().peekable();
    let lower = input.to_ascii_lowercase();
    while let Some((idx, ch)) = chars.next() {
        if ch == '<' {
            let rest_lower = &lower[idx..];
            let skip_block = if rest_lower.starts_with("<style") {
                Some("</style>")
            } else if rest_lower.starts_with("<script") {
                Some("</script>")
            } else {
                None
            };
            if let Some(close) = skip_block
                && let Some(rel_end) = rest_lower.find(close)
            {
                let target = idx + rel_end + close.len();
                while let Some(&(next_idx, _)) = chars.peek() {
                    if next_idx >= target {
                        break;
                    }
                    chars.next();
                }
                out.push(' ');
                continue;
            }
            for (_, inner) in chars.by_ref() {
                if inner == '>' {
                    break;
                }
            }
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in text.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// Distinct normalized agent identifiers present across `sets`, useful for tests and diagnostics.
pub fn distinct_agents(sets: &[PrototypeSetSummary]) -> BTreeSet<String> {
    sets.iter()
        .filter_map(|s| s.agent.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

/// Prepares prototype HTML for rendering in the viewer.
///
/// PROTO-05: In [`PrototypeViewerMode::Browse`], the HTML document is returned byte-identical
/// (`Cow::Borrowed`) with zero injected script. In [`PrototypeViewerMode::Annotate`], an
/// inspection/pick script and persisted pin highlights/overrides are injected.
pub fn prepare_prototype_document<'a>(
    html: &'a str,
    mode: PrototypeViewerMode,
    pins: &[PrototypePin],
) -> Cow<'a, str> {
    if mode == PrototypeViewerMode::Browse {
        return Cow::Borrowed(html);
    }
    let pins_json = serde_json::to_string(pins).unwrap_or_else(|_| "[]".to_owned());
    let injection = build_annotate_injection(&pins_json);
    let lower = html.to_ascii_lowercase();
    if let Some(idx) = lower.rfind("</body>").or_else(|| lower.rfind("</html>")) {
        let mut out = String::with_capacity(html.len() + injection.len());
        out.push_str(&html[..idx]);
        out.push_str(&injection);
        out.push_str(&html[idx..]);
        Cow::Owned(out)
    } else {
        Cow::Owned(format!("{html}{injection}"))
    }
}

fn build_annotate_injection(pins_json: &str) -> String {
    let script_body = ANNOTATE_SCRIPT_TEMPLATE.replace("__MASSORCA_PINS__", pins_json);
    format!(
        "\n<style data-massorca-annotate=\"1\">\
         [data-massorca-pinned=\"1\"] {{ outline: 2px solid #f59e0b !important; outline-offset: 2px; }}\
         </style>\n<script data-massorca-annotate=\"1\">{script_body}</script>\n"
    )
}

const ANNOTATE_SCRIPT_TEMPLATE: &str = r##"(function(){
  var pins = __MASSORCA_PINS__;
  function applyPins(){
    for (var i = 0; i < pins.length; i++) {
      var p = pins[i];
      try {
        var el = document.querySelector(p.selector);
        if (!el) continue;
        el.setAttribute("data-massorca-pinned", "1");
        if (p.edits) {
          if (p.edits.fill) el.style.backgroundColor = p.edits.fill;
          if (p.edits.color) el.style.color = p.edits.color;
          if (p.edits.border) el.style.border = p.edits.border;
          if (p.edits.radius) el.style.borderRadius = p.edits.radius;
          if (p.edits.font_size) el.style.fontSize = p.edits.font_size;
          if (p.edits.padding) el.style.padding = p.edits.padding;
        }
      } catch (_) {}
    }
  }
  function climbControl(node){
    var inlineTags = {SPAN:1,STRONG:1,EM:1,B:1,I:1,SMALL:1,SVG:1,PATH:1,CODE:1,IMG:1};
    var cur = node;
    if (cur && inlineTags[cur.tagName]) {
      var control = cur.closest("button,label,a[href],[role='button'],input,select,textarea");
      if (control) return control;
    }
    return cur;
  }
  function selectorFor(el){
    if (!el || !el.tagName) return "body";
    if (el.id) return "#" + el.id;
    var tag = el.tagName.toLowerCase();
    var cls = (typeof el.className === "string") ? el.className.trim().split(/\s+/).filter(Boolean).slice(0,2) : [];
    if (cls.length) return tag + "." + cls.join(".");
    return tag;
  }
  function kindFor(el){
    var tag = (el && el.tagName) ? el.tagName.toLowerCase() : "box";
    if (tag === "button" || (el.getAttribute && el.getAttribute("role") === "button")) return "button";
    if (tag === "h1" || tag === "h2" || tag === "h3" || tag === "p" || tag === "span" || tag === "label") return "text";
    return "box";
  }
  function ancestorsFor(el){
    var out = [];
    var cur = el ? el.parentElement : null;
    while (cur && cur.tagName && cur.tagName !== "HTML" && out.length < 5) {
      out.push(selectorFor(cur));
      cur = cur.parentElement;
    }
    return out;
  }
  document.addEventListener("click", function(ev){
    ev.preventDefault();
    ev.stopPropagation();
    var target = climbControl(ev.target);
    if (!target) return;
    var w = Math.max(window.innerWidth || 1, 1);
    var h = Math.max(window.innerHeight || 1, 1);
    var payload = {
      selector: selectorFor(target),
      element_kind: kindFor(target),
      label: (target.innerText || target.getAttribute("aria-label") || "").trim().slice(0, 48) || null,
      ancestors: ancestorsFor(target),
      x: Math.min(1, Math.max(0, ev.clientX / w)),
      y: Math.min(1, Math.max(0, ev.clientY / h))
    };
    if (window.ipc && typeof window.ipc.postMessage === "function") {
      window.ipc.postMessage(JSON.stringify(payload));
    }
  }, true);
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", applyPins);
  } else {
    applyPins();
  }
})();"##;

/// Interactive/structural element extracted from prototype HTML for static/headless fallback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaticHtmlElement {
    pub selector: String,
    pub kind: String,
    pub label: String,
}

/// Extracts a bounded list of interactive or heading elements from HTML for static preview &
/// coordinate picking when native `wry` WebView is unavailable (headless tests / Linux).
pub fn extract_interactive_elements(html: &str) -> Vec<StaticHtmlElement> {
    let lower = html.to_ascii_lowercase();
    let mut elements = Vec::new();
    for (tag, kind) in [
        ("button", "button"),
        ("a", "button"),
        ("h1", "text"),
        ("h2", "text"),
        ("label", "text"),
    ] {
        let open = format!("<{tag}");
        let close = format!("</{tag}>");
        let mut cursor = 0usize;
        while let Some(rel_start) = lower[cursor..].find(&open) {
            let start = cursor + rel_start;
            let after_tag = start + open.len();
            if let Some(next_char) = lower[after_tag..].chars().next()
                && !next_char.is_whitespace()
                && next_char != '>'
            {
                cursor = after_tag;
                continue;
            }
            let Some(rel_open_end) = lower[start..].find('>') else {
                break;
            };
            let inner_start = start + rel_open_end + 1;
            let Some(rel_close) = lower[inner_start..].find(&close) else {
                break;
            };
            let open_tag = &html[start..inner_start];
            let inner = collapse_whitespace(&strip_html_text(
                &html[inner_start..inner_start + rel_close],
            ));
            let selector = selector_from_open_tag(tag, open_tag);
            let label = if inner.is_empty() {
                selector.clone()
            } else {
                truncate_chars(&inner, 48)
            };
            if !elements
                .iter()
                .any(|item: &StaticHtmlElement| item.selector == selector && item.label == label)
            {
                elements.push(StaticHtmlElement {
                    selector,
                    kind: kind.to_owned(),
                    label,
                });
            }
            if elements.len() >= 8 {
                return elements;
            }
            cursor = inner_start + rel_close + close.len();
        }
    }
    elements
}

fn selector_from_open_tag(tag: &str, open_tag: &str) -> String {
    if let Some(id) = extract_attr(open_tag, "id") {
        return format!("#{id}");
    }
    if let Some(class_attr) = extract_attr(open_tag, "class")
        && let Some(first_class) = class_attr.split_whitespace().next()
    {
        return format!("{tag}.{first_class}");
    }
    tag.to_owned()
}

fn extract_attr<'a>(open_tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = open_tag.to_ascii_lowercase();
    for quote in ['"', '\''] {
        let pat = format!("{name}={quote}");
        if let Some(idx) = lower.find(&pat) {
            let start = idx + pat.len();
            if let Some(end) = open_tag[start..].find(quote) {
                let val = open_tag[start..start + end].trim();
                if !val.is_empty() {
                    return Some(val);
                }
            }
        }
    }
    None
}

/// Resolves a static/headless click at normalized `(x, y)` into an element pick.
pub fn pick_fallback_element_at(html: &str, x: f64, y: f64) -> PrototypeElementPick {
    let x = clamp_unit(x);
    let y = clamp_unit(y);
    let elements = extract_interactive_elements(html);
    if !elements.is_empty() {
        let idx = ((y * elements.len() as f64).floor() as usize).min(elements.len() - 1);
        let picked = &elements[idx];
        return PrototypeElementPick {
            selector: picked.selector.clone(),
            element_kind: Some(picked.kind.clone()),
            label: Some(picked.label.clone()),
            ancestors: vec!["body".to_owned()],
            x: Some(x),
            y: Some(y),
        };
    }
    let px_pct = (x * 100.0).round() as u32;
    let py_pct = (y * 100.0).round() as u32;
    PrototypeElementPick {
        selector: format!("body[data-pin=\"{px_pct},{py_pct}\"]"),
        element_kind: Some("box".to_owned()),
        label: Some(format!("Element ({px_pct}%, {py_pct}%)")),
        ancestors: vec!["html".to_owned()],
        x: Some(x),
        y: Some(y),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::fixtures::project;
    use massorca_protocol::methods::prototypes::PrototypeDirectionVersion;

    fn direction(
        letter: &str,
        name: &str,
        is_main: bool,
        starred: bool,
    ) -> PrototypeDirectionSummary {
        PrototypeDirectionSummary {
            letter: letter.to_owned(),
            name: Some(name.to_owned()),
            tradeoff: Some(format!("Tradeoff for {letter}")),
            file: format!("{letter}.html"),
            latest_version: 1,
            versions: vec![PrototypeDirectionVersion {
                version: 1,
                file: format!("{letter}.html"),
                size_bytes: 120,
            }],
            starred,
            is_main,
        }
    }

    fn summary(
        id: &str,
        ws_id: &str,
        project_id: Option<&str>,
        agent: Option<&str>,
        archived: bool,
    ) -> PrototypeSetSummary {
        PrototypeSetSummary {
            id: id.to_owned(),
            workspace_id: ws_id.to_owned(),
            workspace_name: Some(format!("ws-{ws_id}")),
            project_id: project_id.map(str::to_owned),
            project_name: project_id.map(|p| format!("Project {p}")),
            title: format!("Set {id}"),
            prompt: Some(format!("Design {id}")),
            agent: agent.map(str::to_owned),
            main_direction: Some("B".to_owned()),
            direction_count: 2,
            directions: vec![
                direction("A", "Minimal", false, true),
                direction("B", "Dense", true, false),
            ],
            pin_count: 1,
            file_count: 3,
            archived,
            design_system_version: Some(4),
            folder: format!("prototypes/{id}"),
            created_at_ms: 100_000,
            updated_at_ms: 160_000,
            ..Default::default()
        }
    }

    #[test]
    fn catalog_groups_active_sets_by_project_and_separates_archived() {
        let projects = vec![project("p1", "Alpha"), project("p2", "Beta")];
        let mut s_archived = summary("set-arch", "w2", Some("p2"), Some("codex"), true);
        s_archived.design_system_version = None;
        let list = PrototypeList {
            sets: vec![
                summary("set-1", "w1", Some("p1"), Some("claude"), false),
                summary("set-2", "w2", Some("p2"), Some("codex"), false),
                s_archived,
            ],
            active_count: 2,
            truncated: false,
        };

        let model = PrototypesPageModel::new();
        let view = model.build_catalog_view(&list, &projects, 220_000);
        assert_eq!(view.total_active, 2);
        assert_eq!(view.project_groups.len(), 2);
        assert_eq!(view.project_groups[0].name, "Alpha");
        assert_eq!(view.project_groups[0].sets.len(), 1);
        assert_eq!(
            view.project_groups[0].sets[0]
                .design_system_badge
                .as_deref(),
            Some("built on v4")
        );
        assert_eq!(view.project_groups[0].sets[0].age_text, "1 min ago");
        assert_eq!(view.project_groups[1].name, "Beta");
        assert_eq!(view.project_groups[1].sets.len(), 1);
        assert_eq!(view.archived_sets.len(), 1);
        assert_eq!(view.archived_sets[0].id, "set-arch");
        assert_eq!(view.archived_sets[0].design_system_badge, None);

        // Agent chips list All (2), Claude (1), Codex (1).
        let chip_labels: Vec<(&str, u32)> = view
            .agent_chips
            .iter()
            .map(|c| (c.label.as_str(), c.count))
            .collect();
        assert_eq!(chip_labels, vec![("All", 2), ("Claude", 1), ("Codex", 1)]);
    }

    #[test]
    fn agent_filter_and_query_filter_sets_and_reconcile_selection() {
        let projects = vec![project("p1", "Alpha")];
        let list = PrototypeList {
            sets: vec![
                summary("set-1", "w1", Some("p1"), Some("claude"), false),
                summary("set-2", "w1", Some("p1"), Some("codex"), false),
            ],
            active_count: 2,
            truncated: false,
        };
        let mut model = PrototypesPageModel::new();
        let first = model.reconcile_selection(&list, &projects, 200_000);
        assert_eq!(
            first,
            Some(PrototypeSetKey {
                workspace_id: "w1".into(),
                id: "set-1".into()
            })
        );
        assert_eq!(model.selected_direction.as_deref(), Some("B"));

        let next = model.set_agent_filter(
            PrototypeAgentFilter::Agent("codex".into()),
            &list,
            &projects,
            200_000,
        );
        assert_eq!(
            next,
            Some(PrototypeSetKey {
                workspace_id: "w1".into(),
                id: "set-2".into()
            })
        );

        let view = model.build_catalog_view(&list, &projects, 200_000);
        assert_eq!(view.project_groups.len(), 1);
        assert_eq!(view.project_groups[0].sets.len(), 1);
        assert_eq!(view.project_groups[0].sets[0].id, "set-2");
        assert_eq!(
            view.project_groups[0].sets[0]
                .strip_directions()
                .iter()
                .map(|d| d.letter.as_str())
                .collect::<Vec<_>>(),
            vec!["B", "A"]
        );
    }

    #[test]
    fn html_summary_strips_scripts_and_styles_and_extracts_title_and_body() {
        let html = "<html><head><title>Billing   Card</title><style>.btn{color:red}</style></head>\
                    <body><script>alert(1)</script><h1>Upgrade plan</h1><p>Monthly or annual</p></body></html>";
        let (title, snippet) = extract_html_summary(html);
        assert_eq!(title.as_deref(), Some("Billing Card"));
        assert_eq!(snippet.as_deref(), Some("Upgrade plan Monthly or annual"));
    }

    #[test]
    fn browse_mode_keeps_html_byte_identical_and_annotate_mode_injects_script() {
        let html = "<!doctype html><html><body><button class=\"cta\">Pay</button></body></html>";
        let browse = prepare_prototype_document(html, PrototypeViewerMode::Browse, &[]);
        assert!(matches!(browse, Cow::Borrowed(_)));
        assert_eq!(browse.as_ref(), html);

        let annotate = prepare_prototype_document(html, PrototypeViewerMode::Annotate, &[]);
        assert!(matches!(annotate, Cow::Owned(_)));
        assert!(annotate.contains("data-massorca-annotate=\"1\""));
        assert!(annotate.contains("window.ipc.postMessage"));
        assert!(annotate.contains("climbControl"));
    }

    #[test]
    fn viewport_preserves_phone_width_and_direction_navigation_cycles() {
        assert_eq!(PrototypeViewport::Desktop.preview_max_width(), None);
        assert_eq!(PrototypeViewport::Phone.preview_max_width(), Some(390.0));
        assert_eq!(
            PrototypeViewport::from_slug(Some("phone")),
            Some(PrototypeViewport::Phone)
        );

        let set = summary("set-1", "w1", Some("p1"), Some("claude"), false);
        let mut model = PrototypesPageModel::new();
        model.select_direction("A");
        assert_eq!(model.step_direction(&set, 1).as_deref(), Some("B"));
        assert_eq!(model.step_direction(&set, 1).as_deref(), Some("A"));
        assert_eq!(model.step_direction(&set, -1).as_deref(), Some("B"));
    }

    #[test]
    fn element_pick_reuses_existing_pin_drops_untouched_drafts_and_applies_round_trip() {
        let set_sum = summary("set-1", "w1", Some("p1"), Some("claude"), false);
        let key = PrototypeSetKey::from_summary(&set_sum);
        let existing_pin = PrototypePin {
            id: "pin-1".into(),
            direction: "B".into(),
            version: Some(1),
            selector: "button.pay".into(),
            element_kind: Some("button".into()),
            label: Some("Pay".into()),
            note: Some("Primary".into()),
            edits: BTreeMap::from([("fill".into(), "#1d4ed8".into())]),
            viewport: Some("desktop".into()),
            x: Some(0.4),
            y: Some(0.6),
            ..Default::default()
        };
        let mut model = PrototypesPageModel::new();
        model.select_set(key.clone(), Some(&set_sum));
        model.set_detail_result(
            &key,
            Ok(PrototypeSet {
                set: set_sum.clone(),
                captured_files: Vec::new(),
                pins: vec![existing_pin.clone()],
                has_merge_plan: false,
                direction_html: BTreeMap::from([(
                    "B".to_owned(),
                    "<html><body><button class=\"pay\">Pay</button></body></html>".to_owned(),
                )]),
            }),
        );
        model.toggle_inspector();
        assert!(!model.inspector_open);

        // Picking a new element brings back the inspector and opens an untouched draft.
        model.pick_element(
            &key,
            "B",
            PrototypeElementPick {
                selector: "h1.hero".into(),
                element_kind: Some("text".into()),
                label: Some("Hero".into()),
                ancestors: vec!["body".into()],
                x: Some(0.2),
                y: Some(0.1),
            },
        );
        assert!(model.inspector_open);
        assert!(
            model
                .draft_pin
                .as_ref()
                .is_some_and(PrototypePinDraft::is_untouched)
        );

        // Moving to Browse drops the untouched draft.
        model.set_viewer_mode(PrototypeViewerMode::Browse);
        assert!(model.draft_pin.is_none());

        // Picking the existing element reuses pin-1 instead of creating a duplicate.
        model.set_viewer_mode(PrototypeViewerMode::Annotate);
        model.pick_element(
            &key,
            "B",
            PrototypeElementPick {
                selector: "button.pay".into(),
                element_kind: Some("button".into()),
                label: Some("Pay".into()),
                ancestors: vec!["form".into()],
                x: Some(0.4),
                y: Some(0.6),
            },
        );
        let draft = model.draft_pin.as_ref().expect("existing pin loaded");
        assert_eq!(draft.pin_id.as_deref(), Some("pin-1"));
        assert!(draft.persisted);
        assert_eq!(draft.note, "Primary");

        // Apply upsert result and delete result.
        let mut updated_pin = existing_pin;
        updated_pin.note = Some("Updated".into());
        model.apply_annotate_result(
            &key,
            Ok(PrototypeAnnotateResult {
                id: key.id.clone(),
                workspace_id: key.workspace_id.clone(),
                action: PrototypeAnnotationAction::Upsert,
                pin: Some(updated_pin.clone()),
                pins: vec![updated_pin],
            }),
        );
        assert_eq!(
            model.draft_pin.as_ref().map(|d| d.note.as_str()),
            Some("Updated")
        );

        model.apply_annotate_result(
            &key,
            Ok(PrototypeAnnotateResult {
                id: key.id.clone(),
                workspace_id: key.workspace_id.clone(),
                action: PrototypeAnnotationAction::Delete,
                pin: None,
                pins: Vec::new(),
            }),
        );
        assert!(model.draft_pin.is_none());
        assert_eq!(model.loaded_set.as_ref().unwrap().set.pin_count, 0);
    }
}
