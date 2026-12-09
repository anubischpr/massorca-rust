//! The Skills chips of the Add and Edit bot forms (D-AG-33): the skills the bot keeps, each removable, and a
//! searchable, bounded `+ Add skill` picker of the skills this computer's service discovered (`skills.discover`).

use super::super::Shell;
use super::dialogs::TeamDialog;
use crate::model::teams::{
    NO_SKILLS_FOUND, SKILLS_FULL, SkillOption, available_skill_options, discovered_skill_options,
    with_skill, without_skill,
};
use crate::service::SkillsListing;
use gpui::{
    App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, Subscription, WeakEntity, div, px,
};
use massorca_protocol::methods::teams::MAX_BOT_SKILLS;
use massorca_ui::components::button::ButtonSize;
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::components::picker::{PickerEvent, PickerItem, PickerState, PickerView};
use massorca_ui::components::popover::{OverlayLayer, PopoverWidth};
use massorca_ui::tokens::{RADIUS_FULL, SPACE_1, SPACE_2, SPACE_HALF, TYPE_LABEL};
use massorca_ui::{ActiveTheme, IconName, TextStyled};

/// Maximum popover height (~260-300 px) for the `+ Add skill` picker.
pub(super) const SKILL_POPOVER_MAX_HEIGHT: f32 = 280.0;

fn skill_detail(option: &SkillOption) -> Option<String> {
    match (option.source.as_deref(), option.description.as_deref()) {
        (Some(source), Some(desc)) => Some(format!("{source} · {desc}")),
        (Some(source), None) => Some(source.to_owned()),
        (None, Some(desc)) => Some(desc.to_owned()),
        (None, None) => None,
    }
}

fn skill_picker_items(options: &[SkillOption]) -> Vec<PickerItem> {
    options
        .iter()
        .map(|option| {
            let mut item = PickerItem::new(option.name.clone(), option.name.clone());
            if let Some(detail) = skill_detail(option) {
                item = item.detail(detail);
            }
            item
        })
        .collect()
}

fn skill_disabled_reason(chosen_count: usize, offered_empty: bool) -> Option<&'static str> {
    if chosen_count >= MAX_BOT_SKILLS {
        Some(SKILLS_FULL)
    } else if offered_empty {
        Some(NO_SKILLS_FOUND)
    } else {
        None
    }
}

/// The Skills field of a bot form: the chosen names and the searchable `PickerView` that offers discovered skills not yet chosen.
#[derive(Debug)]
pub(super) struct SkillChips {
    pub(super) chosen: Vec<String>,
    /// The discovered skills; `None` until the service answers.
    discovered: Option<Vec<SkillOption>>,
    pub(super) picker: Entity<PickerView>,
    _events: Subscription,
}

impl SkillChips {
    pub(super) fn new(
        chosen: Vec<String>,
        discovered: Option<Vec<SkillOption>>,
        cx: &mut Context<Shell>,
    ) -> Self {
        let offered = available_skill_options(discovered.as_deref().unwrap_or_default(), &chosen);
        let disabled = chosen.len() >= MAX_BOT_SKILLS || offered.is_empty();
        let reason =
            skill_disabled_reason(chosen.len(), offered.is_empty()).map(SharedString::from);
        let state = PickerState::new("skills", skill_picker_items(&offered))
            .empty_match_title("No matching skills");
        let picker = cx.new(|cx| {
            PickerView::new("bot-skill-add", "Add skill", "+ Add skill", state, cx)
                .layer(OverlayLayer::Dialog)
                .chip_trigger()
                .clear_on_open()
                .max_height(SKILL_POPOVER_MAX_HEIGHT)
                .width(PopoverWidth::Medium)
                .disabled(disabled)
                .disabled_reason(reason)
                .trigger_selector("bot-skill-add-trigger")
        });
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
        let disabled = self.chosen.len() >= MAX_BOT_SKILLS || offered.is_empty();
        let reason =
            skill_disabled_reason(self.chosen.len(), offered.is_empty()).map(SharedString::from);
        let items = skill_picker_items(&offered);
        self.picker.update(cx, |picker, cx| {
            picker.set_items(items, cx);
            picker.set_selected(None, cx);
            picker.set_disabled(disabled, reason, cx);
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

/// "Skills": removable chips for chosen skills with a searchable `+ Add skill` picker.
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

fn on_pick(picker: &Entity<PickerView>, cx: &mut Context<Shell>) -> Subscription {
    cx.subscribe(picker, |shell, _, event: &PickerEvent, cx| match event {
        PickerEvent::Chosen(skill) => shell.pick_bot_skill(skill.as_ref(), cx),
        PickerEvent::Created(_)
        | PickerEvent::Navigate(_)
        | PickerEvent::Query(_)
        | PickerEvent::Footer
        | PickerEvent::Retry => {}
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::teams::TeamId;
    use crate::service::fixtures::team;
    use crate::service::{SkillsRead, StoreUpdate, TeamsRead};
    use crate::shell::service_tests::{click, draw, rig};
    use gpui::{TestAppContext, VisualTestContext};
    use massorca_protocol::methods::skills::{DiscoveredSkill, SkillDiscovery, SkillSourceKind};
    use massorca_ui::components::picker::PickerEntry;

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

    fn skill_picker(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Entity<PickerView> {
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
            assert_eq!(picker.overlay_layer(), OverlayLayer::Dialog);
            assert!(
                picker.state().entries().iter().all(|entry| match entry {
                    PickerEntry::Item(idx) => {
                        let label = &picker.state().rows()[*idx];
                        !matches!(label, massorca_ui::components::picker::PickerRow::Entry { label, .. } if label.starts_with('_'))
                    }
                    _ => true,
                }),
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
            picker.search_field().read(app).focus_handle(app)
        });
        assert!(
            cx.update(|window, _| search_handle.is_focused(window)),
            "search field must be auto-focused on open"
        );

        // Instant case-insensitive filtering by name/description/source.
        let search = picker.read_with(cx, |picker, _| picker.search_field().clone());
        search.update_in(cx, |field, window, cx| {
            field.set_query("AUDIT PR", window, cx)
        });
        draw(cx);
        picker.read_with(cx, |picker, _| {
            let labels: Vec<String> = picker
                .state()
                .rows()
                .iter()
                .filter_map(|row| match row {
                    massorca_ui::components::picker::PickerRow::Entry { label, .. } => {
                        Some(label.to_string())
                    }
                    massorca_ui::components::picker::PickerRow::Group(_) => None,
                })
                .collect();
            assert_eq!(labels, vec!["review".to_owned()]);
        });

        // Empty state "No matching skills".
        search.update_in(cx, |field, window, cx| {
            field.set_query("nonexistent", window, cx)
        });
        draw(cx);
        assert!(
            cx.debug_bounds("picker-empty").is_some(),
            "empty state must render when no skills match"
        );
        picker.read_with(cx, |picker, _| {
            assert_eq!(picker.state().empty_title(), "No matching skills");
        });

        // Clear filter and use keyboard navigation (Down -> Up -> Enter) to pick `deploy`.
        search.update_in(cx, |field, window, cx| field.set_query("", window, cx));
        draw(cx);
        cx.simulate_keystrokes("down");
        draw(cx);
        picker.read_with(cx, |picker, _| assert_eq!(picker.state().active(), 1));
        cx.simulate_keystrokes("up");
        draw(cx);
        picker.read_with(cx, |picker, _| assert_eq!(picker.state().active(), 0));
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
            assert!(picker.state().selected_key().is_none());
            assert!(picker.state().rows().iter().all(|row| !matches!(
                row,
                massorca_ui::components::picker::PickerRow::Entry { label, .. } if label == "deploy"
            )));
        });

        // Reopen and press Escape: closes only the skill popover, keeping the AddBot dialog open.
        click(cx, "bot-skill-add-trigger");
        draw(cx);
        assert!(picker.read_with(cx, |picker, _| picker.is_open()));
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
