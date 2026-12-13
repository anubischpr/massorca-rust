//! Pure state model for Work Panel code editor tabs (GPUI-free for fast unit testing).

use std::collections::BTreeMap;

use massorca_protocol::methods::files::language_hint_for_path;

/// Metadata and lifecycle state of one open file tab inside the Work panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorTabModel {
    pub tab_id: String,
    pub workspace_id: String,
    pub rel_path: String,
    pub title: String,
    pub language: String,
    pub dirty: bool,
    pub loading: bool,
    pub saving: bool,
    pub binary: bool,
    pub too_large: bool,
    pub error: Option<String>,
    pub mtime: Option<i64>,
    pub autocomplete_enabled: bool,
    pub autocomplete_model: Option<String>,
    pub autocomplete_loading: bool,
    pub autocomplete_unavailable_reason: Option<String>,
    /// Generation counter for `file.read` calls so stale loads are ignored.
    pub load_gen: u64,
    /// Debounce / request generation token so stale `file.complete` replies are ignored.
    pub completion_gen: u64,
}

impl EditorTabModel {
    pub fn new(tab_id: String, workspace_id: String, rel_path: &str) -> Self {
        let normalized = normalize_rel_path(rel_path);
        let title = file_title(&normalized);
        let language = language_hint_for_path(&normalized).to_owned();
        Self {
            tab_id,
            workspace_id,
            rel_path: normalized,
            title,
            language,
            dirty: false,
            loading: true,
            saving: false,
            binary: false,
            too_large: false,
            error: None,
            mtime: None,
            autocomplete_enabled: true,
            autocomplete_model: None,
            autocomplete_loading: false,
            autocomplete_unavailable_reason: None,
            load_gen: 1,
            completion_gen: 0,
        }
    }

    /// Bumps the debounce/completion generation token and returns the new token.
    pub fn bump_completion_gen(&mut self) -> u64 {
        self.completion_gen = self.completion_gen.wrapping_add(1);
        self.completion_gen
    }

    /// Bumps the file load generation token and returns the new token.
    pub fn bump_load_gen(&mut self) -> u64 {
        self.load_gen = self.load_gen.wrapping_add(1);
        self.load_gen
    }

    /// Reason why closing this tab should be guarded, if any.
    pub fn dirty_close_reason(&self) -> Option<String> {
        if self.saving {
            Some("Saving changes — wait a moment before closing.".to_owned())
        } else if self.dirty {
            Some("Unsaved changes — press Ctrl+S to save or use Discard & Close.".to_owned())
        } else {
            None
        }
    }
}

/// Collection of open editor tabs across workspaces, deduplicating by `(workspace_id, rel_path)`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditorTabsModel {
    next_id: u64,
    pub tabs: Vec<EditorTabModel>,
    pub selected_by_workspace: BTreeMap<String, String>,
}

/// Outcome of opening a file in [`EditorTabsModel`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenEditorOutcome {
    /// Focused an already-open tab for the same `(workspace_id, rel_path)`.
    FocusedExisting(String),
    /// Created a new tab that needs its initial `file.read`.
    CreatedNew(String),
}

impl OpenEditorOutcome {
    pub fn tab_id(&self) -> &str {
        match self {
            Self::FocusedExisting(id) | Self::CreatedNew(id) => id.as_str(),
        }
    }
}

impl EditorTabsModel {
    /// Opens `rel_path` in `workspace_id`, focusing an existing tab when already open.
    pub fn open_or_focus(&mut self, workspace_id: &str, rel_path: &str) -> OpenEditorOutcome {
        let normalized = normalize_rel_path(rel_path);
        if let Some(existing) = self
            .tabs
            .iter()
            .find(|tab| tab.workspace_id == workspace_id && tab.rel_path == normalized)
        {
            let tab_id = existing.tab_id.clone();
            self.selected_by_workspace
                .insert(workspace_id.to_owned(), tab_id.clone());
            return OpenEditorOutcome::FocusedExisting(tab_id);
        }
        self.next_id = self.next_id.wrapping_add(1);
        let tab_id = format!("editor-{}", self.next_id);
        let tab = EditorTabModel::new(tab_id.clone(), workspace_id.to_owned(), &normalized);
        self.tabs.push(tab);
        self.selected_by_workspace
            .insert(workspace_id.to_owned(), tab_id.clone());
        OpenEditorOutcome::CreatedNew(tab_id)
    }

    pub fn tabs_for_workspace(&self, workspace_id: &str) -> Vec<&EditorTabModel> {
        self.tabs
            .iter()
            .filter(|tab| tab.workspace_id == workspace_id)
            .collect()
    }

    pub fn find(&self, tab_id: &str) -> Option<&EditorTabModel> {
        self.tabs.iter().find(|tab| tab.tab_id == tab_id)
    }

    pub fn find_mut(&mut self, tab_id: &str) -> Option<&mut EditorTabModel> {
        self.tabs.iter_mut().find(|tab| tab.tab_id == tab_id)
    }

    pub fn selected_for_workspace(&self, workspace_id: &str) -> Option<&EditorTabModel> {
        let selected_id = self.selected_by_workspace.get(workspace_id)?;
        self.tabs
            .iter()
            .find(|tab| tab.workspace_id == workspace_id && tab.tab_id == *selected_id)
    }

    pub fn select(&mut self, workspace_id: &str, tab_id: &str) -> bool {
        if self
            .tabs
            .iter()
            .any(|tab| tab.workspace_id == workspace_id && tab.tab_id == tab_id)
        {
            self.selected_by_workspace
                .insert(workspace_id.to_owned(), tab_id.to_owned());
            true
        } else {
            false
        }
    }

    /// Closes `tab_id` and updates workspace selection to a neighboring editor tab if any remain.
    pub fn close(&mut self, tab_id: &str) -> Option<EditorTabModel> {
        let pos = self.tabs.iter().position(|tab| tab.tab_id == tab_id)?;
        let removed = self.tabs.remove(pos);
        let ws = &removed.workspace_id;
        if self
            .selected_by_workspace
            .get(ws)
            .is_some_and(|selected| selected == tab_id)
        {
            let next = self
                .tabs
                .iter()
                .rfind(|tab| tab.workspace_id == *ws)
                .map(|tab| tab.tab_id.clone());
            match next {
                Some(next_id) => {
                    self.selected_by_workspace.insert(ws.clone(), next_id);
                }
                None => {
                    self.selected_by_workspace.remove(ws);
                }
            }
        }
        Some(removed)
    }
}

/// Normalizes slashes and leading `./` so dedup matches reliably across platforms.
pub fn normalize_rel_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    replaced
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_owned()
}

/// Extracts the display filename for a tab title.
pub fn file_title(rel_path: &str) -> String {
    let trimmed = rel_path.trim_end_matches('/');
    trimmed
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("Untitled")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_or_focus_deduplicates_by_workspace_and_normalized_path() {
        let mut model = EditorTabsModel::default();
        let first = model.open_or_focus("w1", "src\\main.rs");
        assert!(matches!(first, OpenEditorOutcome::CreatedNew(_)));
        let tab_id = first.tab_id().to_owned();

        let second = model.open_or_focus("w1", "./src/main.rs");
        assert_eq!(second, OpenEditorOutcome::FocusedExisting(tab_id.clone()));
        assert_eq!(model.tabs.len(), 1);

        // Same path in another workspace opens a distinct tab.
        let other_ws = model.open_or_focus("w2", "src/main.rs");
        assert!(matches!(other_ws, OpenEditorOutcome::CreatedNew(_)));
        assert_eq!(model.tabs.len(), 2);
        assert_eq!(model.tabs_for_workspace("w1").len(), 1);
        assert_eq!(model.tabs_for_workspace("w2").len(), 1);

        let tab = model.find(&tab_id).unwrap();
        assert_eq!(tab.title, "main.rs");
        assert_eq!(tab.language, "rust");
        assert!(tab.loading);
        assert!(tab.autocomplete_enabled);
    }

    #[test]
    fn dirty_close_reason_and_generation_tokens_work() {
        let mut model = EditorTabsModel::default();
        let id = model.open_or_focus("w1", "README.md").tab_id().to_owned();
        let tab = model.find_mut(&id).unwrap();
        assert_eq!(tab.dirty_close_reason(), None);

        tab.dirty = true;
        assert!(tab.dirty_close_reason().is_some());

        tab.saving = true;
        assert!(tab.dirty_close_reason().unwrap().contains("Saving changes"));

        let g1 = tab.bump_completion_gen();
        let g2 = tab.bump_completion_gen();
        assert_eq!(g2, g1 + 1);
    }

    #[test]
    fn closing_selected_tab_advances_workspace_selection() {
        let mut model = EditorTabsModel::default();
        let first = model.open_or_focus("w1", "a.rs").tab_id().to_owned();
        let second = model.open_or_focus("w1", "b.rs").tab_id().to_owned();
        assert_eq!(
            model
                .selected_for_workspace("w1")
                .map(|t| t.tab_id.as_str()),
            Some(second.as_str())
        );

        model.close(&second);
        assert_eq!(
            model
                .selected_for_workspace("w1")
                .map(|t| t.tab_id.as_str()),
            Some(first.as_str())
        );

        model.close(&first);
        assert_eq!(model.selected_for_workspace("w1"), None);
    }
}
