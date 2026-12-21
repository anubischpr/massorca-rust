//! Work panel tabs (docs/design/components/WorkPanelTabs.md): the tab strip of the Work panel,
//! one tab per terminal, browser page, Markdown or file and mobile emulator. The strip scrolls
//! sideways when tabs overflow and tabs reorder by dragging. With no tabs it offers the four kinds.

use crate::components::agent_icon::NameTooltip;
use crate::components::badge::Badge;
use crate::components::button::{Button, ButtonSize, ButtonVariant};
use crate::components::icon_button::{IconButton, IconButtonVariant};
use crate::components::segmented_control::{segment_key, tab_segment};
use crate::icon::{Icon, IconName, IconSize};
use crate::style::FocusRing;
use crate::theme::{ActiveTheme, TextStyled};
use crate::tokens::{
    DURATION_TOOLTIP_DELAY, LAYOUT_TAB_MAX_WIDTH, RADIUS_2XL, RADIUS_FULL, RADIUS_LG,
    SIZE_CONTROL_DEFAULT, SIZE_INDICATOR_DOT, SIZE_TOOLBAR, SPACE_1, SPACE_2, SPACE_3, TYPE_LABEL,
};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, ElementId, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, RenderOnce, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use std::rc::Rc;
use std::sync::Arc;

/// The kinds of tab, in the order the empty state and the "+" menu list them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkTabKind {
    Terminal,
    Browser,
    Markdown,
    MobileEmulator,
    SideQuestion,
    Swarm,
    Teamwork,
    File,
}

impl WorkTabKind {
    /// User-creatable tab kinds offered by the empty state and the "+" menu.
    pub const ALL: [WorkTabKind; 5] = [
        WorkTabKind::Terminal,
        WorkTabKind::Browser,
        WorkTabKind::SideQuestion,
        WorkTabKind::Markdown,
        WorkTabKind::MobileEmulator,
    ];

    /// The copy of the empty state and the menu.
    pub fn label(self) -> &'static str {
        match self {
            Self::Terminal => "New terminal",
            Self::Browser => "New browser tab",
            Self::Markdown => "New Markdown",
            Self::MobileEmulator => "New mobile emulator",
            Self::SideQuestion => "New side question",
            Self::Swarm => "Swarm",
            Self::Teamwork => "Teamwork",
            Self::File => "File",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Self::Terminal => IconName::SquareTerminal,
            Self::Browser => IconName::Globe,
            Self::Markdown => IconName::FileText,
            Self::MobileEmulator => IconName::Smartphone,
            Self::SideQuestion => IconName::MessageSquare,
            Self::Swarm => IconName::Sparkles,
            Self::Teamwork => IconName::Workflow,
            Self::File => IconName::File,
        }
    }
}

/// One tab: its kind, its title, and whether it has unsaved changes or is still loading.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkTab {
    kind: WorkTabKind,
    title: SharedString,
    dirty: bool,
    loading: bool,
    ephemeral: bool,
    path: Option<SharedString>,
    badge_count: Option<u32>,
    pub close_disabled_reason: Option<SharedString>,
}

impl WorkTab {
    pub fn new(kind: WorkTabKind, title: impl Into<SharedString>) -> Self {
        Self {
            kind,
            title: title.into(),
            dirty: false,
            loading: false,
            ephemeral: false,
            path: None,
            badge_count: None,
            close_disabled_reason: None,
        }
    }

    /// Unsaved changes: a dot, and "unsaved changes" joins the accessible name.
    pub fn dirty(mut self, dirty: bool) -> Self {
        self.dirty = dirty;
        self
    }

    /// The label shows at once while the body loads.
    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    /// Preview tab: renders its title in italic until pinned.
    pub fn ephemeral(mut self, ephemeral: bool) -> Self {
        self.ephemeral = ephemeral;
        self
    }

    /// The full path of a file tab, shown as its tooltip.
    pub fn path(mut self, path: impl Into<SharedString>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// Disables the tab's close button with `reason` as its tooltip.
    pub fn close_disabled_reason(mut self, reason: impl Into<SharedString>) -> Self {
        self.close_disabled_reason = Some(reason.into());
        self
    }

    /// Displays a compact count badge (for example pending Teamwork gates); zero omits the badge.
    pub fn badge_count(mut self, count: u32) -> Self {
        self.badge_count = (count > 0).then_some(count);
        self
    }

    fn accessible_name(&self) -> String {
        if self.dirty {
            format!("{}, unsaved changes", self.title)
        } else {
            self.title.to_string()
        }
    }
}

/// What a press on the strip asks for. The caller acts on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkTabsAction {
    Select(usize),
    /// Double-clicking an ephemeral preview tab pins it.
    Pin(usize),
    Close(usize),
    /// The "+" button: the caller opens its menu of kinds.
    Add,
    /// A kind chosen from the empty state.
    New(WorkTabKind),
    /// A tab dropped at another position.
    Move {
        from: usize,
        to: usize,
    },
}

type ActionHandler = Rc<dyn Fn(WorkTabsAction, &mut Window, &mut App)>;

/// The payload of a tab drag: where it came from and what it is called.
#[derive(Clone, Debug)]
struct DraggedTab {
    from: usize,
    title: SharedString,
}

/// The floating label that follows the pointer during a drag.
struct DragPreview(SharedString);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.theme().palette;
        div()
            .flex()
            .items_center()
            .h(px(SIZE_CONTROL_DEFAULT))
            .px(px(SPACE_2))
            .rounded(px(RADIUS_LG))
            .border_1()
            .border_color(p.border.default)
            .bg(p.surface.overlay)
            .text_style(TYPE_LABEL)
            .text_color(p.text.primary)
            .child(self.0.clone())
    }
}

/// The Work panel's tab strip, or its empty state when there are no tabs.
#[derive(IntoElement)]
pub struct WorkPanelTabs {
    id: ElementId,
    tabs: Vec<WorkTab>,
    selected: usize,
    /// Kinds the empty state offers as disabled, each with the reason it is off.
    unavailable: Vec<(WorkTabKind, SharedString)>,
    on_action: Option<ActionHandler>,
}

impl std::fmt::Debug for WorkPanelTabs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkPanelTabs")
            .field("id", &self.id)
            .field("tabs", &self.tabs.len())
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

impl WorkPanelTabs {
    pub fn new(id: impl Into<ElementId>, tabs: Vec<WorkTab>) -> Self {
        Self {
            id: id.into(),
            tabs,
            selected: 0,
            unavailable: Vec::new(),
            on_action: None,
        }
    }

    pub fn selected(mut self, index: usize) -> Self {
        self.selected = index;
        self
    }

    /// Runs with the action a press asks for; the caller keeps the tabs and updates them.
    pub fn on_action(
        mut self,
        listener: impl Fn(WorkTabsAction, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_action = Some(Rc::new(listener));
        self
    }

    /// Offers `kind` in the empty state as disabled, with `reason` as its tooltip: its layer does
    /// not exist or is not ready, so the action waits (A43).
    pub fn unavailable(mut self, kind: WorkTabKind, reason: impl Into<SharedString>) -> Self {
        self.unavailable.push((kind, reason.into()));
        self
    }
}

/// A press handler for a button or a plain element.
fn emit(
    handler: &Option<ActionHandler>,
    action: WorkTabsAction,
) -> impl Fn(&mut Window, &mut App) + 'static {
    let handler = handler.clone();
    move |window, cx| {
        if let Some(handler) = &handler {
            handler(action, window, cx);
        }
    }
}

/// The element id of tab `index`; its focus handle is keyed by the same id.
fn tab_key(strip: &ElementId, index: usize) -> ElementId {
    ElementId::NamedChild(Arc::new(strip.clone()), format!("tab-{index}").into())
}

/// The empty state: a centred column of four buttons, each with its icon, and no title. A kind
/// that is unavailable is drawn disabled, with its reason as the tooltip.
fn empty_state(
    id: &ElementId,
    handler: &Option<ActionHandler>,
    unavailable: &[(WorkTabKind, SharedString)],
) -> AnyElement {
    let mut column = div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(SPACE_2))
        .size_full();
    for kind in WorkTabKind::ALL {
        let button = Button::new((id.clone(), kind.label()), kind.label())
            .variant(ButtonVariant::Secondary)
            .size(ButtonSize::Default)
            .leading_icon(kind.icon());
        let button = match unavailable.iter().find(|(offered, _)| *offered == kind) {
            Some((_, reason)) => button.disabled(true).tooltip(reason.clone()),
            None => button.on_click(emit(handler, WorkTabsAction::New(kind))),
        };
        column = column.child(
            div()
                .debug_selector(move || kind.label().into())
                .child(button),
        );
    }
    column.into_any_element()
}

/// One tab: icon, title, a dirty dot, a close mark, and the drop indicator while a tab hovers.
fn tab_element(
    id: &ElementId,
    index: usize,
    tab: WorkTab,
    selected: bool,
    handle: &FocusHandle,
    handler: &Option<ActionHandler>,
    theme: &crate::theme::Theme,
) -> AnyElement {
    let p = theme.palette;
    let ink = if selected {
        p.text.primary
    } else if tab.loading {
        p.text.tertiary
    } else {
        p.text.secondary
    };
    let name = tab.accessible_name();
    let tip = tab.path.clone().unwrap_or_else(|| tab.title.clone());
    let dragged = DraggedTab {
        from: index,
        title: tab.title.clone(),
    };
    let mut close_button = IconButton::new((tab_key(id, index), "close"), IconName::X, "Close tab")
        .variant(IconButtonVariant::Ghost)
        .size(ButtonSize::Compact);
    if let Some(reason) = tab.close_disabled_reason {
        close_button = close_button.disabled(true).disabled_reason(reason);
    } else {
        close_button = close_button.on_click(emit(handler, WorkTabsAction::Close(index)));
    }
    let close = div()
        .id((tab_key(id, index), "close-wrap"))
        .debug_selector(move || format!("close-{index}"))
        .flex_none()
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(close_button);
    let drop_target = handler.clone();
    let mut element = div()
        .id(tab_key(id, index))
        .debug_selector(move || format!("work-tab-{index}"))
        .role(Role::Tab)
        .aria_label(name)
        .aria_selected(selected)
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(SPACE_1))
        .h(px(SIZE_CONTROL_DEFAULT))
        .pl(px(SPACE_3))
        .pr(px(SPACE_2))
        .max_w(px(LAYOUT_TAB_MAX_WIDTH))
        .rounded(px(RADIUS_2XL))
        .border_1()
        .track_focus(handle)
        .focus_ring(theme)
        .cursor_pointer()
        .text_style(TYPE_LABEL)
        .text_color(ink)
        .when(selected, |el| {
            el.bg(p.surface.raised).border_color(p.border.default)
        })
        .when(!selected, |el| {
            el.border_color(gpui::transparent_black())
                .hover(move |s| s.bg(p.fill.hover_canvas))
        })
        .active(move |s| s.bg(p.fill.pressed_canvas))
        .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
        .tooltip(move |_, cx| cx.new(|_| NameTooltip(tip.clone())).into())
        .on_drag(dragged, |tab: &DraggedTab, _, _, cx| {
            cx.new(|_| DragPreview(tab.title.clone()))
        })
        .drag_over::<DraggedTab>(move |style, _, _, _| {
            style.border_l_2().border_color(p.accent.default)
        })
        .on_drop::<DraggedTab>(move |drag, window, cx| {
            if let Some(handler) = &drop_target {
                handler(
                    WorkTabsAction::Move {
                        from: drag.from,
                        to: index,
                    },
                    window,
                    cx,
                );
            }
        })
        .child(Icon::new(tab.kind.icon()).size(IconSize::Small).color(ink))
        .child(
            div()
                .min_w_0()
                .truncate()
                .when(tab.ephemeral, |el| el.italic())
                .child(tab.title.clone()),
        )
        .when(tab.dirty, |el| {
            el.child(
                div()
                    .flex_none()
                    .size(px(SIZE_INDICATOR_DOT))
                    .rounded(px(RADIUS_FULL))
                    .bg(p.text.secondary),
            )
        })
        .when_some(tab.badge_count.filter(|&count| count > 0), |el, count| {
            el.child(
                div()
                    .debug_selector(move || format!("work-tab-badge-{index}"))
                    .flex_none()
                    .child(Badge::count(count)),
            )
        })
        .child(close);
    if let Some(handler) = handler.clone() {
        element = element.on_click(move |event, window, cx| {
            if event.click_count() >= 2 {
                handler(WorkTabsAction::Pin(index), window, cx);
            } else {
                handler(WorkTabsAction::Select(index), window, cx);
            }
        });
    }
    element.into_any_element()
}

impl RenderOnce for WorkPanelTabs {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let id = self.id.clone();
        let handler = self.on_action.clone();
        if self.tabs.is_empty() {
            return empty_state(&id, &handler, &self.unavailable);
        }
        let count = self.tabs.len();
        let selected = self.selected.min(count - 1);
        let enabled = vec![true; count];
        let stop = tab_segment(selected, &enabled);
        let handles: Vec<FocusHandle> = (0..count)
            .map(|index| {
                window
                    .use_keyed_state(tab_key(&id, index), cx, |_, cx| cx.focus_handle())
                    .read(cx)
                    .clone()
                    .tab_stop(stop == Some(index))
            })
            .collect();

        let arrow_handles = handles.clone();
        let mut row = div()
            .id((id.clone(), "tabs"))
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(SPACE_1))
            .px(px(SPACE_2))
            .overflow_x_scroll()
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                let current = arrow_handles
                    .iter()
                    .position(|handle| handle.is_focused(window))
                    .unwrap_or(selected);
                let Some(next) = segment_key(current, &enabled, &event.keystroke.key) else {
                    return;
                };
                cx.stop_propagation();
                arrow_handles[next].focus(window, cx);
            });
        for (index, (tab, handle)) in self.tabs.into_iter().zip(&handles).enumerate() {
            row = row.child(tab_element(
                &id,
                index,
                tab,
                index == selected,
                handle,
                &handler,
                &theme,
            ));
        }
        let browser_button = match self
            .unavailable
            .iter()
            .find(|(kind, _)| *kind == WorkTabKind::Browser)
        {
            Some((_, reason)) => {
                IconButton::new((id.clone(), "new-browser"), IconName::Globe, reason.clone())
                    .variant(IconButtonVariant::Ghost)
                    .size(ButtonSize::Default)
                    .disabled(true)
            }
            None => IconButton::new(
                (id.clone(), "new-browser"),
                IconName::Globe,
                "New browser tab",
            )
            .variant(IconButtonVariant::Ghost)
            .size(ButtonSize::Default)
            .on_click(emit(&handler, WorkTabsAction::New(WorkTabKind::Browser))),
        };
        let add = IconButton::new((id.clone(), "add"), IconName::Plus, "New tab")
            .variant(IconButtonVariant::Ghost)
            .size(ButtonSize::Default)
            .on_click(emit(&handler, WorkTabsAction::Add));

        div()
            .id(id.clone())
            .role(Role::TabList)
            .aria_label("Work panel")
            .flex()
            .items_center()
            .h(px(SIZE_TOOLBAR))
            .pr(px(SPACE_1))
            .border_b_1()
            .border_color(p.border.subtle)
            .bg(p.surface.canvas)
            .child(row)
            .child(
                div()
                    .debug_selector(|| "work-new-browser".into())
                    .child(browser_button),
            )
            .child(add)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn kinds_list_the_spec_copy_in_order() {
        let labels: Vec<&str> = WorkTabKind::ALL.iter().map(|kind| kind.label()).collect();
        assert_eq!(
            labels,
            [
                "New terminal",
                "New browser tab",
                "New side question",
                "New Markdown",
                "New mobile emulator"
            ]
        );
    }

    #[test]
    fn a_dirty_tab_says_so_in_its_name() {
        let plain = WorkTab::new(WorkTabKind::Markdown, "notes.md");
        let dirty = plain.clone().dirty(true);
        assert_eq!(plain.accessible_name(), "notes.md");
        assert_eq!(dirty.accessible_name(), "notes.md, unsaved changes");
    }

    #[gpui::test]
    fn select_close_and_add_send_their_actions_without_crossing(cx: &mut gpui::TestAppContext) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view(|_, _| StripHarness {
            seen: seen.clone(),
            tabs: 3,
            unavailable: Vec::new(),
        });
        cx.run_until_parked();

        let tab = cx
            .debug_bounds("work-tab-1")
            .expect("tab is drawn")
            .center();
        cx.simulate_click(tab, gpui::Modifiers::none());
        let close = cx.debug_bounds("close-1").expect("close is drawn").center();
        cx.simulate_click(close, gpui::Modifiers::none());

        assert_eq!(
            *seen.borrow(),
            vec![WorkTabsAction::Select(1), WorkTabsAction::Close(1)],
            "closing a tab does not also select it"
        );
    }

    #[gpui::test]
    fn the_empty_state_offers_the_four_kinds(cx: &mut gpui::TestAppContext) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view(|_, _| StripHarness {
            seen: seen.clone(),
            tabs: 0,
            unavailable: Vec::new(),
        });
        cx.run_until_parked();

        let browser = cx
            .debug_bounds("New browser tab")
            .expect("browser action is drawn")
            .center();
        cx.simulate_click(browser, gpui::Modifiers::none());
        assert_eq!(
            *seen.borrow(),
            vec![WorkTabsAction::New(WorkTabKind::Browser)]
        );
    }

    #[gpui::test]
    fn an_unavailable_kind_is_disabled_and_sends_nothing(cx: &mut gpui::TestAppContext) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view(|_, _| StripHarness {
            seen: seen.clone(),
            tabs: 0,
            unavailable: vec![(WorkTabKind::Browser, "Browser tabs come later.")],
        });
        cx.run_until_parked();

        let browser = cx
            .debug_bounds("New browser tab")
            .expect("browser action is drawn")
            .center();
        cx.simulate_click(browser, gpui::Modifiers::none());
        let terminal = cx
            .debug_bounds("New terminal")
            .expect("terminal action is drawn")
            .center();
        cx.simulate_click(terminal, gpui::Modifiers::none());

        assert_eq!(
            *seen.borrow(),
            vec![WorkTabsAction::New(WorkTabKind::Terminal)],
            "the disabled kind sends nothing; the enabled one still does"
        );
    }

    #[test]
    fn side_question_has_clean_metadata_and_is_included_in_all() {
        assert!(
            WorkTabKind::ALL.contains(&WorkTabKind::SideQuestion),
            "SideQuestion must appear in WorkTabKind::ALL and the '+' menu"
        );
        assert_eq!(WorkTabKind::SideQuestion.label(), "New side question");
        assert_eq!(WorkTabKind::SideQuestion.icon(), IconName::MessageSquare);
    }

    #[test]
    fn file_tab_kind_is_excluded_from_all_and_supports_dirty_ephemeral_and_path() {
        assert!(
            !WorkTabKind::ALL.contains(&WorkTabKind::File),
            "File tabs open from clicking a file, not the '+' menu"
        );
        assert_eq!(WorkTabKind::File.label(), "File");
        assert_eq!(WorkTabKind::File.icon(), IconName::File);
        let tab = WorkTab::new(WorkTabKind::File, "main.rs")
            .path("src/main.rs")
            .ephemeral(true)
            .dirty(true);
        assert!(tab.ephemeral);
        assert_eq!(tab.accessible_name(), "main.rs, unsaved changes");
    }

    #[test]
    fn teamwork_tab_kind_is_excluded_from_all_and_uses_workflow_icon() {
        assert!(!WorkTabKind::ALL.contains(&WorkTabKind::Teamwork));
        assert_eq!(WorkTabKind::Teamwork.label(), "Teamwork");
        assert_eq!(WorkTabKind::Teamwork.icon(), IconName::Workflow);
    }

    #[test]
    fn badge_count_omits_zero_and_stores_positive_counts() {
        let zero = WorkTab::new(WorkTabKind::Teamwork, "Teamwork").badge_count(0);
        assert_eq!(zero.badge_count, None);
        let pending = WorkTab::new(WorkTabKind::Teamwork, "Teamwork").badge_count(3);
        assert_eq!(pending.badge_count, Some(3));
    }

    #[gpui::test]
    fn badge_count_renders_only_when_positive(cx: &mut gpui::TestAppContext) {
        struct BadgeHarness;

        impl Render for BadgeHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().child(
                    WorkPanelTabs::new(
                        "work-badge",
                        vec![
                            WorkTab::new(WorkTabKind::Teamwork, "Clean").badge_count(0),
                            WorkTab::new(WorkTabKind::Teamwork, "Pending").badge_count(2),
                        ],
                    )
                    .selected(0),
                )
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| BadgeHarness);
        cx.run_until_parked();

        assert!(
            cx.debug_bounds("work-tab-badge-0").is_none(),
            "zero count must omit the badge"
        );
        assert!(
            cx.debug_bounds("work-tab-badge-1").is_some(),
            "positive count must render the badge"
        );
    }

    #[gpui::test]
    fn double_clicking_a_tab_emits_pin_action(cx: &mut gpui::TestAppContext) {
        let seen = Rc::new(RefCell::new(Vec::new()));

        struct EphemeralHarness {
            seen: Rc<RefCell<Vec<WorkTabsAction>>>,
        }

        impl Render for EphemeralHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let seen = self.seen.clone();
                div().child(
                    WorkPanelTabs::new(
                        "work-ephemeral",
                        vec![
                            WorkTab::new(WorkTabKind::File, "README.md")
                                .path("README.md")
                                .ephemeral(true),
                        ],
                    )
                    .selected(0)
                    .on_action(move |action, _, _| seen.borrow_mut().push(action)),
                )
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| EphemeralHarness { seen: seen.clone() });
        cx.run_until_parked();

        let tab = cx
            .debug_bounds("work-tab-0")
            .expect("ephemeral tab is drawn")
            .center();
        cx.simulate_event(gpui::MouseDownEvent {
            position: tab,
            modifiers: gpui::Modifiers::none(),
            button: gpui::MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            position: tab,
            modifiers: gpui::Modifiers::none(),
            button: gpui::MouseButton::Left,
            click_count: 2,
        });
        assert_eq!(*seen.borrow(), vec![WorkTabsAction::Pin(0)]);
    }

    #[gpui::test]
    fn side_question_is_offered_in_empty_state_and_renders_as_a_tab(cx: &mut gpui::TestAppContext) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let (_, empty_cx) = cx.add_window_view(|_, _| StripHarness {
            seen: seen.clone(),
            tabs: 0,
            unavailable: Vec::new(),
        });
        empty_cx.run_until_parked();
        let side_question_btn = empty_cx
            .debug_bounds("New side question")
            .expect("empty state lists New side question")
            .center();
        empty_cx.simulate_click(side_question_btn, gpui::Modifiers::none());
        assert_eq!(
            *seen.borrow(),
            vec![WorkTabsAction::New(WorkTabKind::SideQuestion)]
        );
        seen.borrow_mut().clear();

        struct SideQuestionHarness {
            seen: Rc<RefCell<Vec<WorkTabsAction>>>,
        }

        impl Render for SideQuestionHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let seen = self.seen.clone();
                div().child(
                    WorkPanelTabs::new(
                        "work-side-question",
                        vec![WorkTab::new(WorkTabKind::SideQuestion, "Side question")],
                    )
                    .selected(0)
                    .on_action(move |action, _, _| seen.borrow_mut().push(action)),
                )
            }
        }

        let (_, tab_cx) = cx.add_window_view(|_, _| SideQuestionHarness { seen: seen.clone() });
        tab_cx.run_until_parked();

        let tab = tab_cx
            .debug_bounds("work-tab-0")
            .expect("SideQuestion tab is drawn")
            .center();
        tab_cx.simulate_click(tab, gpui::Modifiers::none());
        let close = tab_cx
            .debug_bounds("close-0")
            .expect("SideQuestion close button is drawn")
            .center();
        tab_cx.simulate_click(close, gpui::Modifiers::none());

        assert_eq!(
            *seen.borrow(),
            vec![WorkTabsAction::Select(0), WorkTabsAction::Close(0)]
        );
    }

    #[gpui::test]
    fn strip_browser_button_requests_new_browser_tab_when_available(cx: &mut gpui::TestAppContext) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view(|_, _| StripHarness {
            seen: seen.clone(),
            tabs: 1,
            unavailable: Vec::new(),
        });
        cx.run_until_parked();

        let new_browser = cx
            .debug_bounds("work-new-browser")
            .expect("browser button is drawn in strip")
            .center();
        cx.simulate_click(new_browser, gpui::Modifiers::none());
        assert_eq!(
            *seen.borrow(),
            vec![WorkTabsAction::New(WorkTabKind::Browser)]
        );
    }

    #[gpui::test]
    fn close_disabled_reason_disables_close_button_and_blocks_action(
        cx: &mut gpui::TestAppContext,
    ) {
        let seen = Rc::new(RefCell::new(Vec::new()));

        struct GuardedHarness {
            seen: Rc<RefCell<Vec<WorkTabsAction>>>,
        }

        impl Render for GuardedHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let seen = self.seen.clone();
                div().child(
                    WorkPanelTabs::new(
                        "work-guarded",
                        vec![
                            WorkTab::new(WorkTabKind::Swarm, "Swarm")
                                .close_disabled_reason("Active mission running"),
                        ],
                    )
                    .selected(0)
                    .on_action(move |action, _, _| seen.borrow_mut().push(action)),
                )
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| GuardedHarness { seen: seen.clone() });
        cx.run_until_parked();

        let close = cx
            .debug_bounds("close-0")
            .expect("guarded close button is drawn")
            .center();
        cx.simulate_click(close, gpui::Modifiers::none());
        assert!(
            seen.borrow().is_empty(),
            "close button with close_disabled_reason must not fire Close action"
        );
    }

    /// Hosts a strip of `tabs` terminals, or the empty state, and records its actions.
    struct StripHarness {
        seen: Rc<RefCell<Vec<WorkTabsAction>>>,
        tabs: usize,
        unavailable: Vec<(WorkTabKind, &'static str)>,
    }

    impl Render for StripHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let seen = self.seen.clone();
            let tabs = (0..self.tabs)
                .map(|index| WorkTab::new(WorkTabKind::Terminal, format!("shell {index}")))
                .collect();
            let strip = self.unavailable.iter().fold(
                WorkPanelTabs::new("work", tabs)
                    .selected(0)
                    .on_action(move |action, _, _| seen.borrow_mut().push(action)),
                |strip, (kind, reason)| strip.unavailable(*kind, *reason),
            );
            div().child(strip)
        }
    }
}
