//! The Skills chips of the Add and Edit bot forms (D-AG-33): the skills the bot keeps, each removable, and a
//! searchable, bounded `+ Add skill` popover of the skills this computer's service discovered (`skills.discover`).

use super::super::Shell;
use super::dialogs::TeamDialog;
use crate::model::teams::{
    NO_SKILLS_FOUND, SKILLS_FULL, SkillOption, available_skill_options, discovered_skill_options,
    filter_skill_options, with_skill, without_skill,
};
use crate::service::SkillsListing;
use gpui::{
    App, AppContext, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, Role, ScrollHandle,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window, div, px,
};
use massorca_protocol::methods::teams::MAX_BOT_SKILLS;
use massorca_ui::components::button::ButtonSize;
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::components::list_row::{ListMove, move_index};
use massorca_ui::components::popover::{
    OverlayLayer, Popover, PopoverPlacement, PopoverVariant, PopoverWidth,
};
use massorca_ui::components::text_field::{TextField, TextFieldEvent};
use massorca_ui::components::tooltip::{Tooltip, tooltip_view};
use massorca_ui::style::{FocusRing, Surface};
use massorca_ui::tokens::{
    Color, RADIUS_FULL, RADIUS_MD, SIZE_TAG_HEIGHT, SPACE_1, SPACE_2, SPACE_3, SPACE_HALF,
    TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_LABEL,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled};

/// Maximum popover height (~260-300 px) for the `+ Add skill` picker.
pub(super) const SKILL_POPOVER_MAX_HEIGHT: f32 = 280.0;
/// Maximum height of the inner scrollable skill rows region inside the popover.
const SKILL_LIST_MAX_HEIGHT: f32 = 204.0;
const CLEAR: Color = Color::rgba8(0, 0, 0, 0.0);

/// Emitted when the user chooses a skill from [`SkillPicker`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SkillPickerEvent {
    Picked(String),
}

/// Searchable bounded popover trigger for `+ Add skill` inside the Add/Edit Bot dialog.
pub(super) struct SkillPicker {
    options: Vec<SkillOption>,
    chosen_count: usize,
    open: bool,
    query: String,
    active: usize,
    trigger_focus: FocusHandle,
    search: Entity<TextField>,
    scroll: ScrollHandle,
    _search_events: Subscription,
}

impl EventEmitter<SkillPickerEvent> for SkillPicker {}

impl std::fmt::Debug for SkillPicker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SkillPicker")
            .field("options", &self.options.len())
            .field("chosen_count", &self.chosen_count)
            .field("open", &self.open)
            .field("query", &self.query)
            .finish_non_exhaustive()
    }
}

impl SkillPicker {
    pub(super) fn new(
        options: Vec<SkillOption>,
        chosen_count: usize,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            TextField::new(cx)
                .placeholder("Search skills")
                .leading_icon(IconName::Search)
                .clearable()
                .clear_when_filled()
                .search()
        });
        let search_events =
            cx.subscribe(&search, |this, _, event: &TextFieldEvent, cx| match event {
                TextFieldEvent::Changed => {
                    let next = this.search.read(cx).text().to_owned();
                    if this.query != next {
                        this.query = next;
                        this.active = 0;
                        cx.notify();
                    }
                }
                TextFieldEvent::Submitted => {
                    if let Some(skill) = this.active_skill_name() {
                        this.pending_pick(skill, cx);
                    }
                }
            });
        Self {
            options,
            chosen_count,
            open: false,
            query: String::new(),
            active: 0,
            trigger_focus: cx.focus_handle(),
            search,
            scroll: ScrollHandle::new(),
            _search_events: search_events,
        }
    }

    pub(super) fn set_options(
        &mut self,
        options: Vec<SkillOption>,
        chosen_count: usize,
        cx: &mut Context<Self>,
    ) {
        self.options = options;
        self.chosen_count = chosen_count;
        let filtered_len = self.filtered().len();
        self.active = self.active.min(filtered_len.saturating_sub(1));
        if self.is_disabled() {
            self.open = false;
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn is_disabled(&self) -> bool {
        self.chosen_count >= MAX_BOT_SKILLS || self.options.is_empty()
    }

    pub(super) fn filtered(&self) -> Vec<&SkillOption> {
        filter_skill_options(&self.options, &self.query)
    }

    #[cfg(test)]
    pub(super) fn active_index(&self) -> usize {
        self.active
    }

    fn disabled_reason(&self) -> Option<&'static str> {
        if self.chosen_count >= MAX_BOT_SKILLS {
            Some(SKILLS_FULL)
        } else if self.options.is_empty() {
            Some(NO_SKILLS_FOUND)
        } else {
            None
        }
    }

    fn active_skill_name(&self) -> Option<String> {
        self.filtered()
            .get(self.active)
            .map(|option| option.name.clone())
    }

    fn open_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled() || self.open {
            return;
        }
        self.open = true;
        self.active = 0;
        self.query.clear();
        self.search
            .update(cx, |field, cx| field.set_text("", window, cx));
        let search_focus = self.search.read(cx).focus_handle(cx);
        window.focus(&search_focus, cx);
        cx.notify();
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
            cx.notify();
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(cx);
        window.focus(&self.trigger_focus, cx);
    }

    fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.close(window, cx);
        } else {
            self.open_popover(window, cx);
        }
    }

    fn pending_pick(&mut self, skill: String, cx: &mut Context<Self>) {
        self.open = false;
        cx.emit(SkillPickerEvent::Picked(skill));
        cx.notify();
    }

    fn choose_skill(&mut self, skill: String, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(SkillPickerEvent::Picked(skill));
        self.close(window, cx);
    }

    fn on_trigger_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disabled() || self.open {
            return;
        }
        if matches!(event.keystroke.key.as_str(), "down" | "enter" | "space") {
            self.open_popover(window, cx);
            cx.stop_propagation();
        }
    }

    fn on_panel_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.filtered().len();
        let handled = match event.keystroke.key.as_str() {
            "down" => {
                if let Some(next) = move_index(self.active, count, ListMove::Next) {
                    self.active = next;
                    self.scroll.scroll_to_item(next);
                }
                true
            }
            "up" => {
                if let Some(prev) = move_index(self.active, count, ListMove::Previous) {
                    self.active = prev;
                    self.scroll.scroll_to_item(prev);
                }
                true
            }
            "enter" => {
                if let Some(name) = self.active_skill_name() {
                    self.choose_skill(name, window, cx);
                }
                true
            }
            "escape" => {
                self.close(window, cx);
                true
            }
            _ => false,
        };
        if handled {
            cx.stop_propagation();
            cx.notify();
        }
    }
}

impl Render for SkillPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let disabled = self.is_disabled();
        let open = self.open;
        let trigger_focus = self.trigger_focus.clone().tab_stop(!disabled);
        let chip_bg = if open {
            p.fill.selected_canvas
        } else {
            p.surface.sunken
        };
        let chip_border = if open {
            p.border.focus
        } else {
            p.border.subtle
        };
        let mut trigger = div()
            .id("bot-skill-add-trigger")
            .debug_selector(|| "bot-skill-add-trigger".to_owned())
            .track_focus(&trigger_focus)
            .focus_ring(&theme)
            .role(Role::ComboBox)
            .aria_label("Add skill")
            .aria_expanded(open)
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .h(px(SIZE_TAG_HEIGHT.max(24.0)))
            .px(px(SPACE_2))
            .rounded(px(RADIUS_FULL))
            .border_1()
            .border_color(chip_border)
            .bg(chip_bg)
            .text_style(TYPE_LABEL)
            .text_color(if disabled {
                p.text.disabled
            } else {
                p.text.primary
            })
            .child("+ Add skill");

        if let Some(reason) = self.disabled_reason() {
            trigger = trigger.tooltip(tooltip_view(Tooltip::new(reason)));
        }
        if !disabled {
            let hover_bg = p.fill.hover_canvas;
            trigger = trigger
                .cursor_pointer()
                .hover(move |style| style.bg(hover_bg))
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.toggle(window, cx);
                }))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    this.on_trigger_key(event, window, cx);
                }));
        }

        let search_bar = div()
            .id("bot-skill-search-wrap")
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.on_panel_key(event, window, cx);
            }))
            .child(self.search.clone());

        let filtered: Vec<SkillOption> = self.filtered().into_iter().cloned().collect();
        let fills = Surface::Overlay.fills(&theme);
        let body = if filtered.is_empty() {
            div()
                .id("bot-skill-empty")
                .debug_selector(|| "bot-skill-empty".to_owned())
                .px(px(SPACE_2))
                .py(px(SPACE_3))
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child("No matching skills")
                .into_any_element()
        } else {
            let mut list = div()
                .id("bot-skill-list")
                .debug_selector(|| "bot-skill-list".to_owned())
                .role(Role::ListBox)
                .aria_label("Available skills")
                .max_h(px(SKILL_LIST_MAX_HEIGHT))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .flex()
                .flex_col()
                .gap(px(SPACE_HALF));

            for (index, option) in filtered.into_iter().enumerate() {
                let active = index == self.active;
                let skill_name = option.name.clone();
                let secondary = match (option.source.as_deref(), option.description.as_deref()) {
                    (Some(source), Some(desc)) => Some(format!("{source} · {desc}")),
                    (Some(source), None) => Some(source.to_owned()),
                    (None, Some(desc)) => Some(desc.to_owned()),
                    (None, None) => None,
                };
                let row = div()
                    .id(("bot-skill-option", index))
                    .debug_selector(move || format!("bot-skill-option-{index}"))
                    .role(Role::ListBoxOption)
                    .aria_label(option.name.clone())
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .rounded(px(RADIUS_MD))
                    .border_1()
                    .border_color(if active { p.border.focus } else { CLEAR })
                    .bg(if active { fills.hover } else { CLEAR })
                    .hover(move |style| style.bg(fills.hover))
                    .active(move |style| style.bg(fills.pressed))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.choose_skill(skill_name.clone(), window, cx);
                    }))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_style(TYPE_BODY_STRONG)
                            .text_color(p.text.primary)
                            .child(option.name),
                    )
                    .children(secondary.map(|caption| {
                        div()
                            .min_w_0()
                            .truncate()
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.tertiary)
                            .child(caption)
                    }));
                list = list.child(row);
            }
            list.into_any_element()
        };

        let dismiss = cx.entity().clone();
        Popover::new("bot-skill-popover", trigger)
            .open(open)
            .variant(PopoverVariant::Picker)
            .width(PopoverWidth::Medium)
            .max_height(SKILL_POPOVER_MAX_HEIGHT)
            .placement(PopoverPlacement::Below)
            .layer(OverlayLayer::Dialog)
            .trigger_focus(self.trigger_focus.clone())
            .initial_focus(self.search.read(cx).focus_handle(cx))
            .on_dismiss(move |_, cx| dismiss.update(cx, |this, cx| this.dismiss(cx)))
            .pinned(search_bar)
            .child(body)
    }
}

/// The Skills field of a bot form: the chosen names and the searchable picker that offers the discovered ones not yet chosen.
#[derive(Debug)]
pub(super) struct SkillChips {
    pub(super) chosen: Vec<String>,
    /// The discovered skills; `None` until the service answers.
    discovered: Option<Vec<SkillOption>>,
    pub(super) picker: Entity<SkillPicker>,
    _events: Subscription,
}

impl SkillChips {
    pub(super) fn new(
        chosen: Vec<String>,
        discovered: Option<Vec<SkillOption>>,
        cx: &mut Context<Shell>,
    ) -> Self {
        let offered = available_skill_options(discovered.as_deref().unwrap_or_default(), &chosen);
        let picker = cx.new(|cx| SkillPicker::new(offered, chosen.len(), cx));
        Self {
            _events: on_pick(&picker, cx),
            chosen,
            discovered,
            picker,
        }
    }

    /// Adds the picked skill and refreshes the remaining offered choices.
    fn pick(&mut self, skill: &str, cx: &mut Context<Shell>) {
        self.chosen = with_skill(&self.chosen, skill);
        self.reoffer(cx);
    }

    fn remove(&mut self, skill: &str, cx: &mut Context<Shell>) {
        self.chosen = without_skill(&self.chosen, skill);
        self.reoffer(cx);
    }

    /// Takes a newer discovery, so a form opened before the service answered offers its skills.
    fn follow(&mut self, discovered: Option<Vec<SkillOption>>, cx: &mut Context<Shell>) {
        if discovered.is_some() && discovered != self.discovered {
            self.discovered = discovered;
            self.reoffer(cx);
        }
    }

    fn reoffer(&mut self, cx: &mut Context<Shell>) {
        let offered =
            available_skill_options(self.discovered.as_deref().unwrap_or_default(), &self.chosen);
        let chosen_count = self.chosen.len();
        self.picker.update(cx, |picker, cx| {
            picker.set_options(offered, chosen_count, cx)
        });
    }
}

impl Shell {
    /// The skill options this computer's service discovered, when it has answered with them.
    pub(super) fn discovered_skills(&self, cx: &App) -> Option<Vec<SkillOption>> {
        match &self.store.read(cx).state().skills.get(&None)?.listing {
            SkillsListing::Found(discovery) => Some(discovered_skill_options(discovery)),
            SkillsListing::UpdateNeeded | SkillsListing::Refused(_) => None,
        }
    }

    /// Asks this computer's service for its skills when none are held, under the Marketplace's current request so its
    /// own read is not disturbed.
    pub(super) fn ask_skills_once(&self, cx: &App) {
        if self.store.read(cx).state().skills.contains_key(&None) {
            return;
        }
        if let Some(service) = &self.service {
            service.read_skills(self.marketplace_skills_request, false);
        }
    }

    /// Offers the newest discovery to an open bot form.
    pub(in crate::shell) fn follow_bot_skills(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.team_dialog, Some(TeamDialog::AddBot(_))) {
            return;
        }
        let discovered = self.discovered_skills(cx);
        if let Some(TeamDialog::AddBot(dialog)) = &mut self.team_dialog {
            dialog.skills.follow(discovered, cx);
        }
    }

    fn pick_bot_skill(&mut self, skill: &str, cx: &mut Context<Self>) {
        if let Some(TeamDialog::AddBot(dialog)) = &mut self.team_dialog {
            dialog.skills.pick(skill, cx);
        }
        cx.notify();
    }

    fn remove_bot_skill(&mut self, skill: &str, cx: &mut Context<Self>) {
        if let Some(TeamDialog::AddBot(dialog)) = &mut self.team_dialog {
            dialog.skills.remove(skill, cx);
        }
        cx.notify();
    }
}

/// "Skills": removable chips for chosen skills with a searchable `+ Add skill` popover picker.
pub(super) fn skills_view(
    skills: &SkillChips,
    shell: &WeakEntity<Shell>,
    cx: &App,
) -> impl IntoElement {
    let theme = *cx.theme();
    let p = theme.palette;
    let label = div()
        .text_style(TYPE_LABEL)
        .text_color(p.text.secondary)
        .child("Skills");
    let chips = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(SPACE_1 + SPACE_HALF))
        .debug_selector(|| "bot-skill-chips".to_owned())
        .children(skills.chosen.iter().enumerate().map(|(index, skill)| {
            let (shell, name) = (shell.clone(), skill.clone());
            div()
                .flex()
                .items_center()
                .gap(px(SPACE_1))
                .h(px(24.0))
                .pl(px(SPACE_2))
                .pr(px(SPACE_HALF))
                .rounded(px(RADIUS_FULL))
                .border_1()
                .border_color(p.border.subtle)
                .bg(p.surface.sunken)
                .child(
                    div()
                        .text_style(TYPE_LABEL)
                        .text_color(p.text.primary)
                        .child(skill.clone()),
                )
                .child(
                    IconButton::new(
                        format!("bot-skill-remove-{index}"),
                        IconName::X,
                        format!("Remove {skill}"),
                    )
                    .size(ButtonSize::Compact)
                    .on_click(move |_, cx| {
                        let _ = shell.update(cx, |shell, cx| shell.remove_bot_skill(&name, cx));
                    }),
                )
        }))
        .child(skills.picker.clone());
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(label)
        .child(chips)
}

fn on_pick(picker: &Entity<SkillPicker>, cx: &mut Context<Shell>) -> Subscription {
    cx.subscribe(
        picker,
        |shell, _, event: &SkillPickerEvent, cx| match event {
            SkillPickerEvent::Picked(skill) => shell.pick_bot_skill(skill, cx),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::teams::TeamId;
    use crate::service::fixtures::team;
    use crate::service::{SkillsRead, StoreUpdate, TeamsRead};
    use crate::shell::service_tests::{click, draw, rig};
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use massorca_protocol::methods::skills::{DiscoveredSkill, SkillDiscovery, SkillSourceKind};

    fn skill_entry(name: &str, description: Option<&str>, source: &str) -> DiscoveredSkill {
        DiscoveredSkill {
            id: name.to_owned(),
            name: name.to_owned(),
            description: description.map(str::to_owned),
            providers: Vec::new(),
            source_kind: SkillSourceKind::Home,
            source_label: source.to_owned(),
            root_path: None,
            root_paths: Vec::new(),
            directory_path: None,
            skill_file_path: None,
            installed: true,
            updated_at: None,
            disable_slash_command: false,
        }
    }

    fn send_skills(
        rig: &crate::shell::service_tests::Rig,
        skills: Vec<DiscoveredSkill>,
        cx: &mut VisualTestContext,
    ) {
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![team("t1", "Desarrollo")]),
            }))
            .expect("store listens");
        rig.updates
            .send(StoreUpdate::Skills(SkillsRead {
                host: None,
                request: 0,
                listing: SkillsListing::Found(SkillDiscovery {
                    skills,
                    sources: Vec::new(),
                    scanned_at: 0,
                }),
            }))
            .expect("store listens");
        cx.run_until_parked();
    }

    fn skill_picker(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Entity<SkillPicker> {
        shell.read_with(cx, |shell, _| match &shell.team_dialog {
            Some(TeamDialog::AddBot(form)) => form.skills.picker.clone(),
            other => panic!("expected AddBot dialog, found {other:?}"),
        })
    }

    #[gpui::test]
    fn add_skill_popover_filters_selects_bounds_height_and_excludes_chosen_and_shared(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        let mut entries = vec![
            skill_entry("_shared", Some("Internal helper"), "Shared"),
            skill_entry("review", Some("Audit PR diffs"), "Claude home"),
            skill_entry("deploy", Some("Ship release"), "Workspace"),
        ];
        for idx in 0..30 {
            entries.push(skill_entry(&format!("extra-skill-{idx:02}"), None, "Home"));
        }
        send_skills(&rig, entries, cx);

        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_add_bot(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);

        let picker = skill_picker(&rig.shell, cx);
        // `_shared` must be excluded from offered options.
        picker.read_with(cx, |picker, _| {
            assert!(
                picker.options.iter().all(|opt| !opt.name.starts_with('_')),
                "internal helper folders starting with `_` must be excluded"
            );
        });

        // Clicking `+ Add skill` opens popover, auto-focuses search, and bounds height <= 300 px.
        click(cx, "bot-skill-add-trigger");
        draw(cx);
        let panel_bounds = cx
            .debug_bounds("popover-panel")
            .expect("skill popover panel must render");
        assert!(
            f32::from(panel_bounds.size.height) <= 300.0,
            "popover height {:?} must stay bounded (~260-300 px)",
            panel_bounds.size.height
        );
        let search_handle = picker.read_with(cx, |picker, app| {
            assert!(picker.is_open());
            picker.search.read(app).focus_handle(app)
        });
        assert!(
            cx.update(|window, _| search_handle.is_focused(window)),
            "search field must be auto-focused on open"
        );

        // Instant case-insensitive filtering by name/description/source.
        let search = picker.read_with(cx, |picker, _| picker.search.clone());
        search.update_in(cx, |field, window, cx| {
            field.set_text("AUDIT PR", window, cx)
        });
        draw(cx);
        picker.read_with(cx, |picker, _| {
            let names: Vec<&str> = picker
                .filtered()
                .iter()
                .map(|opt| opt.name.as_str())
                .collect();
            assert_eq!(names, vec!["review"]);
        });

        // Empty state "No matching skills".
        search.update_in(cx, |field, window, cx| {
            field.set_text("nonexistent", window, cx)
        });
        draw(cx);
        assert!(
            cx.debug_bounds("bot-skill-empty").is_some(),
            "empty state must render when no skills match"
        );

        // Clear filter and use keyboard navigation (Down -> Enter) to pick the second item (`deploy` -> `extra-skill-00` -> `review`).
        search.update_in(cx, |field, window, cx| field.set_text("", window, cx));
        draw(cx);
        cx.simulate_keystrokes("down");
        draw(cx);
        picker.read_with(cx, |picker, _| assert_eq!(picker.active_index(), 1));
        cx.simulate_keystrokes("up");
        draw(cx);
        picker.read_with(cx, |picker, _| assert_eq!(picker.active_index(), 0));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        draw(cx);

        // Chosen skill is added and excluded from future offerings; popover closed.
        rig.shell
            .read_with(cx, |shell, _| match &shell.team_dialog {
                Some(TeamDialog::AddBot(form)) => {
                    assert_eq!(form.skills.chosen, vec!["deploy".to_owned()]);
                }
                other => panic!("expected AddBot dialog, found {other:?}"),
            });
        picker.read_with(cx, |picker, _| {
            assert!(!picker.is_open());
            assert!(picker.options.iter().all(|opt| opt.name != "deploy"));
        });

        // Reopen and press Escape: closes only the skill popover, keeping the AddBot dialog open.
        click(cx, "bot-skill-add-trigger");
        draw(cx);
        assert!(picker.read_with(cx, |picker, _| picker.is_open()));
        let trigger = cx.debug_bounds("bot-skill-add-trigger").unwrap();
        let _ = (trigger, Modifiers::default());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        draw(cx);
        assert!(!picker.read_with(cx, |picker, _| picker.is_open()));
        rig.shell.read_with(cx, |shell, _| {
            assert!(
                matches!(shell.team_dialog, Some(TeamDialog::AddBot(_))),
                "Escape on skill popover must not close the parent AddBot dialog"
            );
        });
    }
}
