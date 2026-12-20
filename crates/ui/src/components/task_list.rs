//! TaskList: renders agent checklist / todo updates inline in the transcript and as a
//! collapsible bar above the composer.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, FontWeight, MouseButton, SharedString, Transformation, Window, div,
    px, radians, svg,
};

use crate::components::button::spinner;
use crate::icon::{Icon, IconName, IconSize};
use crate::theme::{ActiveTheme, TextStyled};
use crate::tokens::{
    Palette, RADIUS_2XL, SIZE_ICON_XS, SPACE_1, SPACE_2, SPACE_3, SPACE_HALF, TYPE_BODY_SM,
    TYPE_CAPTION, TYPE_LABEL,
};

const COMPOSER_LIST_MAX_HEIGHT: f32 = 160.0;

/// Execution status of a task item reported by `todowrite` or `update_plan`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TaskStatus {
    Pending,
    InProgress,
    Completed,
}

/// One item in an agent's task list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskItem {
    pub content: String,
    pub status: TaskStatus,
    pub active_form: Option<String>,
}

impl TaskItem {
    pub fn new(content: impl Into<String>, status: TaskStatus) -> Self {
        Self {
            content: content.into(),
            status,
            active_form: None,
        }
    }

    pub fn with_active_form(mut self, active_form: impl Into<String>) -> Self {
        self.active_form = Some(active_form.into());
        self
    }

    /// Display text for this item: `active_form` while `InProgress` when present, else `content`.
    pub fn label(&self) -> &str {
        match (self.status, self.active_form.as_deref()) {
            (TaskStatus::InProgress, Some(active)) if !active.is_empty() => active,
            _ => &self.content,
        }
    }

    /// Accessible status description for screen readers or summaries.
    pub fn status_label(&self) -> &'static str {
        match self.status {
            TaskStatus::Completed => "Completed",
            TaskStatus::InProgress => "In progress",
            TaskStatus::Pending => "Pending",
        }
    }
}

/// Normalized task list snapshot and optional plan explanation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskListData {
    pub tasks: Vec<TaskItem>,
    pub explanation: Option<String>,
}

impl TaskListData {
    pub fn new(tasks: Vec<TaskItem>) -> Self {
        Self {
            tasks,
            explanation: None,
        }
    }

    pub fn with_explanation(mut self, explanation: impl Into<String>) -> Self {
        self.explanation = Some(explanation.into());
        self
    }

    /// Number of tasks in `Completed` state.
    pub fn completed_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|task| task.status == TaskStatus::Completed)
            .count()
    }
}

/// Kind of transition detected between a previous task list and the current one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TaskChangeKind {
    Added,
    Removed,
    Started,
    Completed,
    Pending,
    Updated,
}

/// One item-level change produced by [`diff_task_lists`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskChange {
    pub kind: TaskChangeKind,
    pub task: TaskItem,
}

impl TaskChange {
    /// Human-readable label matching the inline diff view.
    pub fn label(&self) -> String {
        match self.kind {
            TaskChangeKind::Added => format!("Added {}", self.task.content),
            TaskChangeKind::Removed => format!("Removed {}", self.task.content),
            TaskChangeKind::Started => format!("Started {}", self.task.content),
            TaskChangeKind::Completed => format!("Completed {}", self.task.content),
            TaskChangeKind::Pending => format!("Marked pending: {}", self.task.content),
            TaskChangeKind::Updated => format!("Updated {}", self.task.label()),
        }
    }
}

/// Computes item-level transitions between `previous` and `current`, matching tasks by
/// `(content, occurrence)` since providers do not supply stable item IDs.
pub fn diff_task_lists(previous: &TaskListData, current: &TaskListData) -> Vec<TaskChange> {
    let mut by_content: HashMap<&str, Vec<(usize, &TaskItem)>> = HashMap::new();
    for (idx, task) in previous.tasks.iter().enumerate() {
        by_content
            .entry(task.content.as_str())
            .or_default()
            .push((idx, task));
    }

    let mut occurrences: HashMap<&str, usize> = HashMap::new();
    let mut consumed = vec![false; previous.tasks.len()];
    let mut changes = Vec::new();

    for task in &current.tasks {
        let occurrence = occurrences.entry(task.content.as_str()).or_insert(0);
        let match_idx = *occurrence;
        *occurrence += 1;

        let Some(&(prev_idx, before)) = by_content
            .get(task.content.as_str())
            .and_then(|matches| matches.get(match_idx))
        else {
            changes.push(TaskChange {
                kind: TaskChangeKind::Added,
                task: task.clone(),
            });
            continue;
        };

        consumed[prev_idx] = true;
        if before.status != task.status {
            let kind = match task.status {
                TaskStatus::Completed => TaskChangeKind::Completed,
                TaskStatus::InProgress => TaskChangeKind::Started,
                TaskStatus::Pending => TaskChangeKind::Pending,
            };
            changes.push(TaskChange {
                kind,
                task: task.clone(),
            });
        } else if before.active_form != task.active_form {
            changes.push(TaskChange {
                kind: TaskChangeKind::Updated,
                task: task.clone(),
            });
        }
    }

    for (idx, task) in previous.tasks.iter().enumerate() {
        if !consumed[idx] {
            changes.push(TaskChange {
                kind: TaskChangeKind::Removed,
                task: task.clone(),
            });
        }
    }

    changes
}

/// Visual layout mode for [`TaskList`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskListPresentation {
    #[default]
    Inline,
    Composer,
}

/// Renders a task list either inline inside a transcript turn or as a collapsible composer bar.
#[derive(Debug, IntoElement)]
pub struct TaskList {
    id: ElementId,
    list: Rc<TaskListData>,
    previous: Option<Rc<TaskListData>>,
    presentation: TaskListPresentation,
    default_expanded: bool,
    working: bool,
}

impl TaskList {
    pub fn new(id: impl Into<ElementId>, list: impl Into<Rc<TaskListData>>) -> Self {
        Self {
            id: id.into(),
            list: list.into(),
            previous: None,
            presentation: TaskListPresentation::Inline,
            default_expanded: false,
            working: false,
        }
    }

    pub fn previous(mut self, previous: impl Into<Rc<TaskListData>>) -> Self {
        self.previous = Some(previous.into());
        self
    }

    pub fn with_previous(mut self, previous: Option<Rc<TaskListData>>) -> Self {
        self.previous = previous;
        self
    }

    /// Whether the agent is at work now. While it is, a task in progress draws a turning spinner in place of its
    /// dot, so the list shows where the work is; the list of a settled session keeps the still dot.
    pub fn working(mut self, working: bool) -> Self {
        self.working = working;
        self
    }

    pub fn presentation(mut self, presentation: TaskListPresentation) -> Self {
        self.presentation = presentation;
        self
    }

    pub fn default_expanded(mut self, expanded: bool) -> Self {
        self.default_expanded = expanded;
        self
    }
}

impl RenderOnce for TaskList {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = cx.theme().palette;
        let key: SharedString = match &self.id {
            ElementId::Name(name) => name.clone(),
            other => format!("{other:?}").into(),
        };
        let default_expanded = self.default_expanded;
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| default_expanded);
        let expanded = *state.read(cx);

        match self.presentation {
            TaskListPresentation::Composer => {
                render_composer(&key, &self.list, expanded, state, self.working, p)
            }
            TaskListPresentation::Inline => render_inline(
                &key,
                &self.list,
                self.previous.as_deref(),
                expanded,
                state,
                p,
            ),
        }
    }
}

fn rotating_chevron(expanded: bool, color: crate::tokens::Color) -> AnyElement {
    let angle = if expanded {
        std::f32::consts::FRAC_PI_2
    } else {
        0.0
    };
    svg()
        .path(IconName::ChevronRight.path())
        .size(px(SIZE_ICON_XS))
        .flex_none()
        .text_color(color)
        .with_transformation(Transformation::rotate(radians(angle)))
        .into_any_element()
}

fn task_row(
    row_key: String,
    task: &TaskItem,
    override_label: Option<String>,
    working: bool,
    p: Palette,
) -> AnyElement {
    let (icon, icon_color) = match task.status {
        TaskStatus::Completed => (IconName::CircleCheck, p.status.success_fg),
        TaskStatus::InProgress => (IconName::CircleDot, p.accent.fg),
        TaskStatus::Pending => (IconName::Circle, p.text.tertiary),
    };
    let spinner_key = format!("{row_key}-working");
    let is_diff = override_label.is_some();
    let label = override_label.unwrap_or_else(|| task.label().to_owned());
    let text_color = if task.status == TaskStatus::InProgress {
        p.text.primary
    } else {
        p.text.secondary
    };

    let mut text = div()
        .flex_1()
        .min_w_0()
        .text_style(TYPE_BODY_SM)
        .text_color(text_color)
        .child(label);
    if task.status == TaskStatus::InProgress {
        text = text.font_weight(FontWeight::MEDIUM);
    } else if !is_diff && task.status == TaskStatus::Completed {
        text = text.line_through();
    }

    div()
        .debug_selector(move || row_key.clone())
        .flex()
        .items_start()
        .gap(px(SPACE_1 + SPACE_HALF))
        .child(div().pt(px(SPACE_HALF)).flex_none().child(
            if working && task.status == TaskStatus::InProgress {
                div()
                    .debug_selector(move || spinner_key.clone())
                    .child(spinner(SIZE_ICON_XS, p.accent.fg))
                    .into_any_element()
            } else {
                Icon::new(icon)
                    .size(IconSize::XSmall)
                    .color(icon_color)
                    .into_any_element()
            },
        ))
        .child(text)
        .into_any_element()
}

fn checklist(key: &str, list: &TaskListData, working: bool, p: Palette) -> AnyElement {
    if list.tasks.is_empty() {
        let empty_key = format!("{key}-empty");
        return div()
            .debug_selector(move || empty_key.clone())
            .text_style(TYPE_CAPTION)
            .text_color(p.text.tertiary)
            .child("No tasks")
            .into_any_element();
    }
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .py(px(SPACE_1))
        .children(
            list.tasks.iter().enumerate().map(|(index, task)| {
                task_row(format!("{key}-row-{index}"), task, None, working, p)
            }),
        )
        .into_any_element()
}

fn explanation_block(key: &str, explanation: Option<&str>, p: Palette) -> Option<AnyElement> {
    let text = explanation?.trim();
    if text.is_empty() {
        return None;
    }
    let exp_key = format!("{key}-explanation");
    Some(
        div()
            .debug_selector(move || exp_key.clone())
            .text_style(TYPE_CAPTION)
            .text_color(p.text.tertiary)
            .child(text.to_owned())
            .into_any_element(),
    )
}

fn render_composer(
    key: &str,
    list: &TaskListData,
    expanded: bool,
    state: gpui::Entity<bool>,
    working: bool,
    p: Palette,
) -> AnyElement {
    let completed = list.completed_count();
    let total = list.tasks.len();
    let root_key = key.to_owned();
    let toggle_key = format!("{key}-toggle");
    let counter_key = format!("{key}-counter");
    let scroll_key = format!("{key}-scroll");

    let trigger = div()
        .id(SharedString::from(toggle_key.clone()))
        .debug_selector(move || toggle_key.clone())
        .flex()
        .w_full()
        .items_center()
        .gap(px(SPACE_1 + SPACE_HALF))
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        // Inset by the card's 1 px border; square at the bottom while the list is open below it.
        .rounded_t(px(RADIUS_2XL - 1.0))
        .when(!expanded, |el| el.rounded_b(px(RADIUS_2XL - 1.0)))
        .cursor_pointer()
        .hover(move |style| style.bg(p.fill.hover_raised))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            state.update(cx, |open, cx| {
                *open = !*open;
                cx.notify();
            });
        })
        .child(
            Icon::new(IconName::ListChecks)
                .size(IconSize::Small)
                .color(p.text.secondary),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_style(TYPE_LABEL)
                .text_color(p.text.secondary)
                .child("Tasks"),
        )
        .child(
            div()
                .debug_selector(move || counter_key.clone())
                .text_style(TYPE_CAPTION)
                .tabular_figures()
                .text_color(p.text.secondary)
                .child(format!("{completed}/{total}")),
        )
        .child(rotating_chevron(expanded, p.text.tertiary));

    let body = expanded.then(|| {
        div()
            .id(SharedString::from(scroll_key.clone()))
            .debug_selector(move || scroll_key.clone())
            .max_h(px(COMPOSER_LIST_MAX_HEIGHT))
            .overflow_y_scroll()
            .px(px(SPACE_3))
            .pb(px(SPACE_2))
            .child(checklist(key, list, working, p))
            .children(explanation_block(key, list.explanation.as_deref(), p))
    });

    div()
        .debug_selector(move || root_key.clone())
        .w_full()
        .rounded(px(RADIUS_2XL))
        .border_1()
        .border_color(p.border.r#default)
        .bg(p.surface.raised)
        .child(trigger)
        .children(body)
        .into_any_element()
}

fn render_inline(
    key: &str,
    list: &TaskListData,
    previous: Option<&TaskListData>,
    expanded: bool,
    state: gpui::Entity<bool>,
    p: Palette,
) -> AnyElement {
    let completed = list.completed_count();
    let total = list.tasks.len();
    let root_key = key.to_owned();
    let counter_key = format!("{key}-counter");

    let header = div()
        .flex()
        .items_center()
        .gap(px(SPACE_1 + SPACE_HALF))
        .child(
            Icon::new(IconName::ListChecks)
                .size(IconSize::Small)
                .color(p.text.tertiary),
        )
        .child(
            div()
                .text_style(TYPE_LABEL)
                .text_color(p.text.tertiary)
                .child("Tasks"),
        )
        .child(
            div()
                .debug_selector(move || counter_key.clone())
                .text_style(TYPE_CAPTION)
                .tabular_figures()
                .text_color(p.text.tertiary)
                .child(format!("{completed}/{total}")),
        );

    let body: AnyElement = if let Some(prev) = previous {
        let changes = diff_task_lists(prev, list);
        let diff_section = if changes.is_empty() {
            let unchanged_key = format!("{key}-unchanged");
            div()
                .debug_selector(move || unchanged_key.clone())
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child("Tasks unchanged")
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .py(px(SPACE_1))
                .children(changes.iter().enumerate().map(|(index, change)| {
                    task_row(
                        format!("{key}-change-{index}"),
                        &change.task,
                        Some(change.label()),
                        false,
                        p,
                    )
                }))
                .into_any_element()
        };

        let full_toggle_key = format!("{key}-full-toggle");
        let full_list_key = format!("{key}-full-list");
        let full_toggle = div()
            .id(SharedString::from(full_toggle_key.clone()))
            .debug_selector(move || full_toggle_key.clone())
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .py(px(SPACE_HALF))
            .cursor_pointer()
            .text_style(TYPE_CAPTION)
            .text_color(p.text.tertiary)
            .hover(move |style| style.text_color(p.text.primary))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                state.update(cx, |open, cx| {
                    *open = !*open;
                    cx.notify();
                });
            })
            .child(rotating_chevron(expanded, p.text.tertiary))
            .child("Full task list");

        div()
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .child(diff_section)
            .child(full_toggle)
            .when(expanded, |col| {
                col.child(
                    div()
                        .debug_selector(move || full_list_key.clone())
                        .child(checklist(key, list, false, p)),
                )
            })
            .into_any_element()
    } else {
        checklist(key, list, false, p)
    };

    div()
        .debug_selector(move || root_key.clone())
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .py(px(SPACE_1))
        .child(header)
        .child(body)
        .children(explanation_block(key, list.explanation.as_deref(), p))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use crate::tokens::Appearance;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    fn task(content: &str, status: TaskStatus) -> TaskItem {
        TaskItem::new(content, status)
    }

    #[test]
    fn task_item_label_uses_active_form_only_when_in_progress() {
        let pending = TaskItem::new("Write tests", TaskStatus::Pending).with_active_form("Writing");
        assert_eq!(pending.label(), "Write tests");

        let running =
            TaskItem::new("Write tests", TaskStatus::InProgress).with_active_form("Writing tests");
        assert_eq!(running.label(), "Writing tests");

        let empty_active =
            TaskItem::new("Write tests", TaskStatus::InProgress).with_active_form("");
        assert_eq!(empty_active.label(), "Write tests");

        let done = TaskItem::new("Write tests", TaskStatus::Completed).with_active_form("Writing");
        assert_eq!(done.label(), "Write tests");
    }

    #[test]
    fn diff_task_lists_reports_all_change_kinds_and_matches_by_occurrence() {
        let prev = TaskListData::new(vec![
            task("Setup", TaskStatus::InProgress),
            task("Duplicate", TaskStatus::Pending),
            task("Duplicate", TaskStatus::Pending),
            TaskItem::new("Build", TaskStatus::InProgress).with_active_form("Building"),
            task("Reset", TaskStatus::InProgress),
            task("Drop me", TaskStatus::Pending),
        ]);
        let curr = TaskListData::new(vec![
            task("Setup", TaskStatus::Completed),
            task("Duplicate", TaskStatus::Completed),
            task("Duplicate", TaskStatus::InProgress),
            TaskItem::new("Build", TaskStatus::InProgress).with_active_form("Compiling crate"),
            task("Reset", TaskStatus::Pending),
            task("New item", TaskStatus::Pending),
        ]);

        let changes = diff_task_lists(&prev, &curr);
        let labels: Vec<(TaskChangeKind, String)> = changes
            .iter()
            .map(|change| (change.kind, change.label()))
            .collect();
        assert_eq!(
            labels,
            vec![
                (TaskChangeKind::Completed, "Completed Setup".to_owned()),
                (TaskChangeKind::Completed, "Completed Duplicate".to_owned()),
                (TaskChangeKind::Started, "Started Duplicate".to_owned()),
                (
                    TaskChangeKind::Updated,
                    "Updated Compiling crate".to_owned()
                ),
                (TaskChangeKind::Pending, "Marked pending: Reset".to_owned()),
                (TaskChangeKind::Added, "Added New item".to_owned()),
                (TaskChangeKind::Removed, "Removed Drop me".to_owned()),
            ]
        );
    }

    #[test]
    fn diff_task_lists_is_empty_when_identical() {
        let list = TaskListData::new(vec![
            task("One", TaskStatus::Completed),
            task("Two", TaskStatus::Pending),
        ]);
        assert!(diff_task_lists(&list, &list).is_empty());
    }

    struct Host {
        list: Rc<TaskListData>,
        previous: Option<Rc<TaskListData>>,
        presentation: TaskListPresentation,
        working: bool,
    }

    impl gpui::Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div().size_full().child(
                TaskList::new("tl", self.list.clone())
                    .with_previous(self.previous.clone())
                    .working(self.working)
                    .presentation(self.presentation),
            )
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        draw(cx);
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("no element with selector {selector}"));
        cx.simulate_click(bounds.center(), Modifiers::default());
        draw(cx);
    }

    fn mount(
        cx: &mut TestAppContext,
        list: TaskListData,
        previous: Option<TaskListData>,
        presentation: TaskListPresentation,
    ) -> (gpui::Entity<Host>, &mut VisualTestContext) {
        cx.update(|cx| Theme::set(Appearance::Dark, cx));
        let (view, cx) = cx.add_window_view(|_, _| Host {
            list: Rc::new(list),
            previous: previous.map(Rc::new),
            presentation,
            working: false,
        });
        draw(cx);
        (view, cx)
    }

    #[gpui::test]
    fn composer_presentation_collapses_by_default_and_expands_on_click(cx: &mut TestAppContext) {
        let list = TaskListData::new(vec![
            task("First task", TaskStatus::Completed),
            TaskItem::new("Second task", TaskStatus::InProgress)
                .with_active_form("Working on second task"),
            task("Third task", TaskStatus::Pending),
        ])
        .with_explanation("Step plan updated");

        let (_view, cx) = mount(cx, list, None, TaskListPresentation::Composer);
        assert!(cx.debug_bounds("tl").is_some());
        assert!(cx.debug_bounds("tl-toggle").is_some());
        assert!(cx.debug_bounds("tl-counter").is_some());
        assert!(cx.debug_bounds("tl-scroll").is_none());

        click(cx, "tl-toggle");
        assert!(cx.debug_bounds("tl-scroll").is_some());
        assert!(cx.debug_bounds("tl-row-0").is_some());
        assert!(cx.debug_bounds("tl-row-1").is_some());
        assert!(cx.debug_bounds("tl-row-2").is_some());
        assert!(cx.debug_bounds("tl-explanation").is_some());

        click(cx, "tl-toggle");
        assert!(cx.debug_bounds("tl-scroll").is_none());
    }

    #[gpui::test]
    fn a_task_in_progress_turns_a_spinner_only_while_the_agent_works(cx: &mut TestAppContext) {
        let list = TaskListData::new(vec![
            task("Done", TaskStatus::Completed),
            task("Doing", TaskStatus::InProgress),
            task("Later", TaskStatus::Pending),
        ]);
        let (view, cx) = mount(cx, list, None, TaskListPresentation::Composer);
        click(cx, "tl-toggle");
        assert!(
            cx.debug_bounds("tl-row-1-working").is_none(),
            "a settled list keeps the still dot"
        );

        view.update(cx, |host, cx| {
            host.working = true;
            cx.notify();
        });
        draw(cx);
        assert!(cx.debug_bounds("tl-row-1-working").is_some());
        assert!(
            cx.debug_bounds("tl-row-0-working").is_none(),
            "a done task has no spinner"
        );
        assert!(
            cx.debug_bounds("tl-row-2-working").is_none(),
            "a pending task has no spinner"
        );
    }

    #[gpui::test]
    fn inline_first_occurrence_renders_full_checklist_without_full_toggle(cx: &mut TestAppContext) {
        let list = TaskListData::new(vec![
            task("Explore", TaskStatus::Completed),
            task("Patch", TaskStatus::InProgress),
        ]);
        let (_view, cx) = mount(cx, list, None, TaskListPresentation::Inline);
        assert!(cx.debug_bounds("tl-row-0").is_some());
        assert!(cx.debug_bounds("tl-row-1").is_some());
        assert!(cx.debug_bounds("tl-full-toggle").is_none());
    }

    #[gpui::test]
    fn inline_subsequent_update_renders_diff_and_toggles_full_list(cx: &mut TestAppContext) {
        let prev = TaskListData::new(vec![
            task("Explore", TaskStatus::InProgress),
            task("Patch", TaskStatus::Pending),
        ]);
        let curr = TaskListData::new(vec![
            task("Explore", TaskStatus::Completed),
            task("Patch", TaskStatus::InProgress),
        ]);
        let (_view, cx) = mount(cx, curr, Some(prev), TaskListPresentation::Inline);
        assert!(cx.debug_bounds("tl-change-0").is_some());
        assert!(cx.debug_bounds("tl-change-1").is_some());
        assert!(cx.debug_bounds("tl-full-toggle").is_some());
        assert!(cx.debug_bounds("tl-full-list").is_none());

        click(cx, "tl-full-toggle");
        assert!(cx.debug_bounds("tl-full-list").is_some());
        assert!(cx.debug_bounds("tl-row-0").is_some());
        assert!(cx.debug_bounds("tl-row-1").is_some());
    }

    #[gpui::test]
    fn inline_unchanged_update_renders_unchanged_message(cx: &mut TestAppContext) {
        let list = TaskListData::new(vec![task("Explore", TaskStatus::Completed)]);
        let (_view, cx) = mount(cx, list.clone(), Some(list), TaskListPresentation::Inline);
        assert!(cx.debug_bounds("tl-unchanged").is_some());
        assert!(cx.debug_bounds("tl-full-toggle").is_some());
    }
}
