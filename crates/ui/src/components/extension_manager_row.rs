//! One installed extension as a row of the Installed list (docs/design/components/ExtensionManagerRow.md): the
//! plate, the name and its byline, the status word, the Enabled switch and the More button. Desktop only.

use super::agent_icon::{AgentIcon, AgentIconSize, AgentKind};
use super::badge::{Badge, BadgeTone};
use super::button::ButtonSize;
use super::extension_card::{
    ActionHandler, ExtensionAction, ExtensionState, route, route_click, route_toggle, status_word,
};
use super::icon_button::{IconButton, IconButtonVariant};
use super::switch::Switch;
use crate::icon::{Icon, IconName, IconSize};
use crate::style::FocusRing;
use crate::theme::{ActiveTheme, TextStyled};
use crate::tokens::{Palette, RADIUS_MD, SPACE_3, SPACE_4, TYPE_BODY_SM, TYPE_BODY_STRONG};
use gpui::{
    AnyElement, App, ImageSource, InteractiveElement, IntoElement, ParentElement, RenderOnce, Role,
    SharedString, StatefulInteractiveElement, Styled, Window, div, img, px,
};
use std::rc::Rc;

/// The plate is 36 px square (teams-extensions-settings.md 7.4).
const PLATE_SIZE: f32 = 36.0;
/// The status column is 200 px wide, as the artboard's row grid has it.
const STATUS_WIDTH: f32 = 200.0;

/// One row of the Installed list. The caller keeps the state and acts on each action the row sends.
#[derive(IntoElement)]
pub struct ExtensionManagerRow {
    key: SharedString,
    name: SharedString,
    publisher: SharedString,
    version: SharedString,
    contribution: SharedString,
    icon: IconName,
    agent: Option<AgentKind>,
    logo: Option<ImageSource>,
    state: ExtensionState,
    status_word: SharedString,
    on_action: Option<ActionHandler>,
    show_switch: bool,
    show_more: bool,
    iconless: bool,
}

impl std::fmt::Debug for ExtensionManagerRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExtensionManagerRow")
            .field("key", &self.key)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl ExtensionManagerRow {
    pub fn new(
        key: impl Into<SharedString>,
        name: impl Into<SharedString>,
        state: ExtensionState,
    ) -> Self {
        Self {
            key: key.into(),
            name: name.into(),
            publisher: SharedString::default(),
            version: SharedString::default(),
            contribution: SharedString::default(),
            icon: IconName::Puzzle,
            agent: None,
            logo: None,
            state,
            status_word: SharedString::default(),
            on_action: None,
            show_switch: true,
            show_more: true,
            iconless: false,
        }
    }

    pub fn publisher(mut self, publisher: impl Into<SharedString>) -> Self {
        self.publisher = publisher.into();
        self
    }

    pub fn version(mut self, version: impl Into<SharedString>) -> Self {
        self.version = version.into();
        self
    }

    /// What the extension adds, in one line: "Rail item, Settings".
    pub fn contribution(mut self, contribution: impl Into<SharedString>) -> Self {
        self.contribution = contribution.into();
        self
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = icon;
        self
    }

    /// The agent's own mark, drawn in the plate in place of the icon.
    pub fn agent(mut self, agent: AgentKind) -> Self {
        self.agent = Some(agent);
        self
    }

    /// Leaves the plate empty when there is no logo or agent mark, instead of the icon: a provider's mark that is not
    /// listed yet draws nothing rather than a generic icon (A111).
    pub fn without_icon(mut self) -> Self {
        self.iconless = true;
        self
    }

    /// The item's own logo, drawn in the plate before the agent's mark and the icon.
    pub fn logo(mut self, logo: impl Into<ImageSource>) -> Self {
        self.logo = Some(logo.into());
        self
    }

    /// The status line's word, such as "Enabled" or "Update available 2.1.0", as the desktop model words it.
    pub fn status_word(mut self, word: impl Into<SharedString>) -> Self {
        self.status_word = word.into();
        self
    }

    /// Runs with the action a press asks for: Open, Toggle or More.
    pub fn on_action(
        mut self,
        listener: impl Fn(ExtensionAction, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_action = Some(Rc::new(listener));
        self
    }

    /// Drops the Enabled switch, for an item that has nothing to turn on or off.
    pub fn without_switch(mut self) -> Self {
        self.show_switch = false;
        self
    }

    /// Drops the More button, for an item with no action its menu could offer.
    pub fn without_more(mut self) -> Self {
        self.show_more = false;
        self
    }
}

impl RenderOnce for ExtensionManagerRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let key = self.key.clone();
        let handler = self.on_action.clone();
        let name_focus = window
            .use_keyed_state(
                SharedString::from(format!("{key}-name-focus")),
                cx,
                |_, cx| cx.focus_handle(),
            )
            .read(cx)
            .clone()
            .tab_stop(true);
        let enabled = matches!(self.state, ExtensionState::Installed { enabled: true, .. });
        let installing = matches!(self.state, ExtensionState::Installing { .. });
        let name_color = if matches!(self.state, ExtensionState::Installed { enabled: false, .. }) {
            p.text.secondary
        } else {
            p.text.primary
        };

        let plate_key = key.clone();
        let plate = div()
            .flex_none()
            .size(px(PLATE_SIZE))
            .rounded(px(RADIUS_MD))
            .bg(p.surface.sunken)
            .flex()
            .items_center()
            .justify_center()
            .child(match (self.logo, self.agent) {
                (Some(logo), _) => div()
                    .debug_selector(move || format!("row-logo:{plate_key}"))
                    .size_full()
                    .child(img(logo).size_full())
                    .into_any_element(),
                (None, Some(agent)) => div()
                    .debug_selector(move || format!("row-agent:{plate_key}"))
                    .child(AgentIcon::new(agent).size(AgentIconSize::Small))
                    .into_any_element(),
                (None, None) if self.iconless => div()
                    .debug_selector(move || format!("row-empty:{plate_key}"))
                    .into_any_element(),
                (None, None) => div()
                    .debug_selector(move || format!("row-icon:{plate_key}"))
                    .child(
                        Icon::new(self.icon)
                            .size(IconSize::Small)
                            .color(p.text.secondary),
                    )
                    .into_any_element(),
            });

        let name_selector = key.clone();
        let name = div()
            .id(SharedString::from(format!("{key}-name")))
            .debug_selector(move || format!("row-name:{name_selector}"))
            .track_focus(&name_focus)
            .focus_ring(&theme)
            .cursor_pointer()
            .min_w_0()
            .truncate()
            .text_style(TYPE_BODY_STRONG)
            .text_color(name_color)
            .on_click(route_click(&handler, ExtensionAction::Open))
            .child(self.name.clone());
        let byline = div()
            .min_w_0()
            .truncate()
            .text_style(TYPE_BODY_SM)
            .text_color(p.text.secondary)
            .child(byline_text(
                &self.publisher,
                &self.version,
                &self.contribution,
            ));
        let text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(name)
            .child(byline);

        let status = div()
            .w(px(STATUS_WIDTH))
            .flex_none()
            .min_w_0()
            .child(status_content(&self.state, self.status_word.clone(), &p));

        let switch_selector = key.clone();
        let switch = div()
            .flex_none()
            .debug_selector(move || format!("row-switch:{switch_selector}"))
            .child(
                Switch::new(SharedString::from(format!("{key}-switch")), enabled)
                    .accessible_name(format!("Enable {}", self.name))
                    .disabled(installing)
                    .on_change(route_toggle(&handler)),
            );

        let more_id = format!("{key}-more");
        let more_selector = more_id.clone();
        let more = div()
            .flex_none()
            .debug_selector(move || format!("button:{more_selector}"))
            .child(
                IconButton::new(
                    SharedString::from(more_id),
                    IconName::Ellipsis,
                    format!("More actions for {}", self.name),
                )
                .variant(IconButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .on_click(route(&handler, ExtensionAction::More)),
            );

        div()
            .id(key.clone())
            .role(Role::ListItem)
            .aria_label(self.name.clone())
            .flex()
            .items_center()
            .gap(px(SPACE_3))
            .px(px(SPACE_4))
            .py(px(SPACE_3))
            .child(plate)
            .child(text)
            .child(status)
            .children(self.show_switch.then_some(switch))
            .children(self.show_more.then_some(more))
    }
}

/// The byline under the name: publisher, version and what it adds, the parts that are known, joined by a middle dot.
fn byline_text(publisher: &str, version: &str, contribution: &str) -> String {
    [publisher, version, contribution]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The status column: the word with its glyph, or a badge for an update or a disabled row. A failed start has no link:
/// the item page shows the state, not the failure.
fn status_content(state: &ExtensionState, word: SharedString, p: &Palette) -> AnyElement {
    match state {
        ExtensionState::Installed {
            update: Some(_), ..
        } => Badge::text(word).tone(BadgeTone::Info).into_any_element(),
        ExtensionState::Installed { enabled: true, .. } => {
            status_word(IconName::CircleCheck, p.status.success_fg, &word)
        }
        ExtensionState::Installed { enabled: false, .. } => Badge::text(word)
            .tone(BadgeTone::Neutral)
            .into_any_element(),
        ExtensionState::Failed { .. } => {
            status_word(IconName::OctagonAlert, p.status.danger_fg, &word)
        }
        ExtensionState::Catalog
        | ExtensionState::Installing { .. }
        | ExtensionState::Incompatible { .. } => div()
            .min_w_0()
            .truncate()
            .text_style(TYPE_BODY_SM)
            .text_color(p.text.secondary)
            .child(word)
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Image, ImageFormat};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    struct RowHarness {
        state: ExtensionState,
        seen: Rc<RefCell<Vec<ExtensionAction>>>,
    }

    impl gpui::Render for RowHarness {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let seen = self.seen.clone();
            ExtensionManagerRow::new("row-1", "Quick notes", self.state.clone())
                .publisher("MassOrca extras")
                .version("0.4.1")
                .contribution("Project sidebar tab")
                .status_word("Enabled")
                .on_action(move |action, _, _| seen.borrow_mut().push(action))
        }
    }

    struct BareRowHarness;

    impl gpui::Render for BareRowHarness {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            ExtensionManagerRow::new(
                "row-1",
                "notes",
                ExtensionState::Installed {
                    enabled: true,
                    update: None,
                },
            )
            .without_switch()
            .without_more()
        }
    }

    #[gpui::test]
    fn a_row_without_a_switch_or_more_draws_neither(cx: &mut gpui::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| BareRowHarness);
        cx.run_until_parked();
        assert!(cx.debug_bounds("row-switch:row-1").is_none());
        assert!(cx.debug_bounds("button:row-1-more").is_none());
    }

    fn drawn(
        cx: &mut gpui::TestAppContext,
        state: ExtensionState,
    ) -> (
        Rc<RefCell<Vec<ExtensionAction>>>,
        &mut gpui::VisualTestContext,
    ) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view(|_, _| RowHarness {
            state,
            seen: seen.clone(),
        });
        cx.run_until_parked();
        (seen, cx)
    }

    #[gpui::test]
    fn the_name_the_switch_and_more_send_their_actions(cx: &mut gpui::TestAppContext) {
        let (seen, cx) = drawn(
            cx,
            ExtensionState::Installed {
                enabled: true,
                update: None,
            },
        );
        let name = cx
            .debug_bounds("row-name:row-1")
            .expect("the name is drawn");
        cx.simulate_click(name.center(), gpui::Modifiers::none());
        let switch = cx
            .debug_bounds("row-switch:row-1")
            .expect("the switch is drawn");
        cx.simulate_click(switch.center(), gpui::Modifiers::none());
        let more = cx.debug_bounds("button:row-1-more").expect("More is drawn");
        cx.simulate_click(more.center(), gpui::Modifiers::none());
        assert_eq!(
            *seen.borrow(),
            vec![
                ExtensionAction::Open,
                ExtensionAction::Toggle(false),
                ExtensionAction::More
            ]
        );
    }

    #[gpui::test]
    fn a_failed_row_has_no_view_log_link_and_its_switch_stays_usable(
        cx: &mut gpui::TestAppContext,
    ) {
        let (seen, cx) = drawn(
            cx,
            ExtensionState::Failed {
                reason: "The CLI did not start".into(),
            },
        );
        assert!(
            cx.debug_bounds("button:row-1-log").is_none(),
            "no View log link: the item page shows the state, not the failure"
        );
        let switch = cx
            .debug_bounds("row-switch:row-1")
            .expect("the switch is drawn");
        cx.simulate_click(switch.center(), gpui::Modifiers::none());
        assert_eq!(*seen.borrow(), vec![ExtensionAction::Toggle(true)]);
    }

    #[gpui::test]
    fn an_installing_row_has_a_switch_that_sends_nothing(cx: &mut gpui::TestAppContext) {
        let (seen, cx) = drawn(cx, ExtensionState::Installing { percent: 40 });
        let switch = cx
            .debug_bounds("row-switch:row-1")
            .expect("the switch is drawn");
        cx.simulate_click(switch.center(), gpui::Modifiers::none());
        assert!(seen.borrow().is_empty(), "a switch mid-install is disabled");
    }

    #[gpui::test]
    fn an_update_is_named_in_the_status_and_the_row_has_no_update_button(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_, cx) = drawn(
            cx,
            ExtensionState::Installed {
                enabled: true,
                update: Some("2.1.0".into()),
            },
        );
        assert!(
            cx.debug_bounds("row-switch:row-1").is_some(),
            "the switch stays with an update waiting"
        );
        assert!(
            cx.debug_bounds("button:row-1-update").is_none(),
            "the update is named in the status; Discover and Updates keep the Update button"
        );
    }

    /// A one-pixel SVG, enough for the plate to draw an image.
    const LOGO: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\"/>";

    /// The mark a row's plate draws.
    #[derive(Clone, Copy)]
    enum PlateSource {
        Logo,
        Agent,
        Kind,
        Empty,
    }

    /// Hosts one installed row whose plate draws `source`.
    struct PlateHarness {
        source: PlateSource,
    }

    impl gpui::Render for PlateHarness {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let row = ExtensionManagerRow::new(
                "row-1",
                "Notes",
                ExtensionState::Installed {
                    enabled: true,
                    update: None,
                },
            );
            match self.source {
                PlateSource::Logo => {
                    row.logo(Arc::new(Image::from_bytes(ImageFormat::Svg, LOGO.to_vec())))
                }
                PlateSource::Agent => row.agent(AgentKind::Claude),
                PlateSource::Kind => row.icon(IconName::Terminal),
                PlateSource::Empty => row.without_icon(),
            }
        }
    }

    /// Draws one installed row whose plate shows `source`, and returns the window for its checks.
    fn plated(cx: &mut gpui::TestAppContext, source: PlateSource) -> &mut gpui::VisualTestContext {
        let (_, cx) = cx.add_window_view(|_, _| PlateHarness { source });
        cx.run_until_parked();
        cx
    }

    #[gpui::test]
    fn a_row_with_a_logo_draws_the_logo_in_its_plate(cx: &mut gpui::TestAppContext) {
        let cx = plated(cx, PlateSource::Logo);
        assert!(
            cx.debug_bounds("row-logo:row-1").is_some(),
            "the logo is drawn"
        );
        assert!(
            cx.debug_bounds("row-agent:row-1").is_none(),
            "the agent mark makes way for the logo"
        );
        assert!(
            cx.debug_bounds("row-icon:row-1").is_none(),
            "the kind icon makes way for the logo"
        );
    }

    #[gpui::test]
    fn a_row_with_an_agent_and_no_logo_draws_the_agents_mark(cx: &mut gpui::TestAppContext) {
        let cx = plated(cx, PlateSource::Agent);
        assert!(
            cx.debug_bounds("row-agent:row-1").is_some(),
            "the agent mark is drawn"
        );
        assert!(
            cx.debug_bounds("row-logo:row-1").is_none(),
            "no logo is drawn"
        );
        assert!(
            cx.debug_bounds("row-icon:row-1").is_none(),
            "the kind icon makes way for the mark"
        );
    }

    #[gpui::test]
    fn a_row_with_neither_logo_nor_agent_draws_the_kind_icon(cx: &mut gpui::TestAppContext) {
        let cx = plated(cx, PlateSource::Kind);
        assert!(
            cx.debug_bounds("row-icon:row-1").is_some(),
            "the kind icon is drawn"
        );
        assert!(
            cx.debug_bounds("row-logo:row-1").is_none(),
            "no logo is drawn"
        );
        assert!(
            cx.debug_bounds("row-agent:row-1").is_none(),
            "no agent mark is drawn"
        );
    }

    #[gpui::test]
    fn a_row_without_an_icon_draws_an_empty_plate_not_the_generic_icon(
        cx: &mut gpui::TestAppContext,
    ) {
        let cx = plated(cx, PlateSource::Empty);
        assert!(
            cx.debug_bounds("row-empty:row-1").is_some(),
            "the plate is drawn empty"
        );
        assert!(
            cx.debug_bounds("row-icon:row-1").is_none(),
            "no generic icon is drawn in place of the missing mark"
        );
    }
}
