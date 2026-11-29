//! Secret request card (docs/design/components/SecretRequestCard.md): a card in the conversation
//! that asks for a secret by its variable name. It holds no value: Add opens the Secret modal,
//! and the value never enters the card, the chat or the logs.

use crate::a11y;
use crate::components::button::{Button, ButtonSize, ButtonVariant};
use crate::icon::{Icon, IconName, IconSize};
use crate::theme::{ActiveTheme, TextStyled};
use crate::tokens::{
    Color, Palette, RADIUS_LG, RADIUS_MD, RADIUS_SM, SIZE_AVATAR_MD, SIZE_CONTROL_COMFORTABLE,
    SPACE_1, SPACE_2, SPACE_3, TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_LABEL,
    TYPE_MONO_SM,
};
use gpui::accesskit::Live;
use gpui::{
    AnyElement, App, ClickEvent, ElementId, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, Role, SharedString, StatefulInteractiveElement, Styled, Window,
    canvas, div, px,
};
use std::cell::Cell;
use std::rc::Rc;

/// The longest variable name the spec allows.
pub const MAX_NAME_LEN: usize = 64;

/// Narrower than this (pixels) a card stacks its actions, Add first, one above the other (X-CH-07).
pub const NARROW_WIDTH: f32 = 480.0;

/// Whether a name is a variable name: letters, digits and underscores, not starting with a
/// digit, and at most 64 characters.
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Where a request stands. The card keeps only this, never a value.
#[derive(Clone, Debug, PartialEq)]
pub enum SecretState {
    /// Asked, waiting for the user.
    Pending,
    /// The Secret modal is open.
    Entering,
    Stored,
    /// Points at a secret of another project.
    Linked,
    Declined,
    /// The save failed; the reason is shown.
    Failed {
        reason: SharedString,
    },
}

impl SecretState {
    /// The word beside the glyph; a failed save names its reason.
    pub fn word(&self) -> String {
        match self {
            Self::Pending => "Waiting for you".to_owned(),
            Self::Entering => "Entering secret".to_owned(),
            Self::Stored => "Stored".to_owned(),
            Self::Linked => "Linked".to_owned(),
            Self::Declined => "Declined".to_owned(),
            Self::Failed { reason } => format!("Not saved: {reason}"),
        }
    }

    /// The word in the header; a failed save names its reason in the error row instead.
    pub fn header_word(&self) -> String {
        match self {
            Self::Failed { .. } => "Not saved".to_owned(),
            _ => self.word(),
        }
    }

    fn glyph(&self) -> IconName {
        match self {
            Self::Pending | Self::Entering => IconName::CircleHelp,
            Self::Stored => IconName::CircleCheck,
            Self::Linked => IconName::Link,
            Self::Declined => IconName::Ban,
            Self::Failed { .. } => IconName::OctagonAlert,
        }
    }

    /// A settled request collapses to one compact row.
    pub fn compact(&self) -> bool {
        matches!(self, Self::Stored | Self::Linked | Self::Declined)
    }
}

/// What a press on the card asks for. The caller opens the modal or updates the state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretAction {
    Add,
    Decline,
    Retry,
    OpenVault,
}

type ActionHandler = Rc<dyn Fn(SecretAction, &mut Window, &mut App)>;

/// A press handler for a button.
fn emit(
    handler: &Option<ActionHandler>,
    action: SecretAction,
) -> impl Fn(&mut Window, &mut App) + 'static {
    let handler = handler.clone();
    move |window, cx| {
        if let Some(handler) = &handler {
            handler(action, window, cx);
        }
    }
}

/// A press handler for a plain element, whose click also carries the event.
fn emit_click(
    handler: &Option<ActionHandler>,
    action: SecretAction,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let handler = handler.clone();
    move |_, window, cx| {
        if let Some(handler) = &handler {
            handler(action, window, cx);
        }
    }
}

/// The focus handles of one card: `control` is the button that opens the Add dialog (Add, or Retry after a refusal),
/// and `card` is the card itself, which takes focus when that button is gone.
#[derive(Clone, Debug, PartialEq)]
pub struct SecretFocus {
    pub control: FocusHandle,
    pub card: FocusHandle,
}

/// A card that asks for one secret by name, with the action for its state.
#[derive(IntoElement)]
pub struct SecretRequestCard {
    id: ElementId,
    name: SharedString,
    title: SharedString,
    reason: Option<SharedString>,
    scope: SharedString,
    host: SharedString,
    state: SecretState,
    unreachable: bool,
    storable: bool,
    focus: Option<SecretFocus>,
    on_action: Option<ActionHandler>,
}

impl std::fmt::Debug for SecretRequestCard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretRequestCard")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl SecretRequestCard {
    /// `title` is "Claude needs a secret" or "Add a secret for <project>".
    pub fn new(
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        title: impl Into<SharedString>,
        state: SecretState,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            title: title.into(),
            reason: None,
            scope: SharedString::default(),
            host: "this PC".into(),
            state,
            unreachable: false,
            storable: true,
            focus: None,
            on_action: None,
        }
    }

    /// Why the agent needs the secret, as plain text; only the first 200 characters are kept.
    pub fn reason(mut self, reason: impl Into<SharedString>) -> Self {
        let reason: SharedString = reason.into();
        let reason: String = reason.chars().take(200).collect();
        self.reason = Some(reason.into());
        self
    }

    /// Where the secret belongs, such as "for project oppm".
    pub fn scope(mut self, scope: impl Into<SharedString>) -> Self {
        self.scope = scope.into();
        self
    }

    /// The host that stores the value, named in the safety line.
    pub fn host(mut self, host: impl Into<SharedString>) -> Self {
        self.host = host.into();
        self
    }

    /// The host cannot be reached: Add is disabled and nothing can be saved; Decline still works.
    pub fn unreachable(mut self, unreachable: bool) -> Self {
        self.unreachable = unreachable;
        self
    }

    /// Whether this app can store a value for the request's scope; Add is off where it cannot, as for a team's.
    pub fn storable(mut self, storable: bool) -> Self {
        self.storable = storable;
        self
    }

    /// The card's focus handles: its control (Add, or Retry) takes `control`, and the card takes `card` as its own
    /// focus stop, so focus can return to it when the control is gone.
    pub fn focus(mut self, focus: SecretFocus) -> Self {
        self.focus = Some(focus);
        self
    }

    /// Runs with the action a press asks for.
    pub fn on_action(
        mut self,
        listener: impl Fn(SecretAction, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_action = Some(Rc::new(listener));
        self
    }
}

/// The variable name in a mono chip; it stays selectable and copyable text.
fn name_chip(name: &SharedString, p: &Palette) -> AnyElement {
    div()
        .flex_none()
        .px(px(SPACE_2))
        .py(px(crate::tokens::SPACE_HALF))
        .rounded(px(RADIUS_SM))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.sunken)
        .text_style(TYPE_MONO_SM)
        .text_color(p.text.primary)
        .child(name.clone())
        .into_any_element()
}

/// The polite announcement of a request that has just arrived: an empty, absolutely placed status node that names it,
/// so an assistive technology reads "Secret requested: NAME" once, when the request appears.
pub fn announcement(id: impl Into<ElementId>, name: &str) -> impl IntoElement {
    a11y::annotate(
        div()
            .id(id)
            .role(Role::Status)
            .aria_label(format!("Secret requested: {name}"))
            .absolute()
            .size(px(0.)),
        |node| node.set_live(Live::Polite),
    )
}

/// A button wrapped so a test can find it by its selector; a stacked button fills the card's width.
fn wrapped(selector: &'static str, button: Button, full_width: bool) -> AnyElement {
    let wrapper = if full_width {
        div().flex().flex_col().w_full()
    } else {
        div()
    };
    wrapper
        .debug_selector(move || selector.into())
        .child(button)
        .into_any_element()
}

impl RenderOnce for SecretRequestCard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let id = self.id.clone();
        let word = self.state.header_word();
        let ink: Color = match self.state {
            SecretState::Pending => p.agent.waiting,
            SecretState::Failed { .. } => p.status.danger_fg,
            SecretState::Stored => p.status.success_fg,
            _ => p.text.secondary,
        };
        let state_line = div()
            .id((id.clone(), "state"))
            .role(Role::Status)
            .flex_none()
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .text_style(TYPE_CAPTION)
            .text_color(ink)
            .child(
                Icon::new(self.state.glyph())
                    .size(IconSize::XSmall)
                    .color(ink),
            )
            .child(word.clone());
        let handler = self.on_action.clone();

        if self.state.compact() {
            let mut row = div()
                .id(id.clone())
                .role(Role::Group)
                .aria_label(format!("Secret request: {}", self.name))
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .min_h(px(SIZE_CONTROL_COMFORTABLE))
                .px(px(SPACE_3))
                .rounded(px(RADIUS_LG))
                .border_1()
                .border_color(p.border.default)
                .bg(p.surface.raised)
                .child(state_line)
                .child(name_chip(&self.name, &p))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child(self.scope.clone()),
                );
            if self.state == SecretState::Stored {
                row = row.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_1))
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child(
                            Icon::new(IconName::Server)
                                .size(IconSize::XSmall)
                                .color(p.text.tertiary),
                        )
                        .child(self.host.clone()),
                );
            }
            if matches!(self.state, SecretState::Stored | SecretState::Linked) {
                let vault_link = format!("link:{id}-vault");
                row = row.child(
                    div()
                        .id((id.clone(), "vault"))
                        .debug_selector(move || vault_link)
                        .flex_none()
                        .cursor_pointer()
                        .text_style(TYPE_LABEL)
                        .text_color(p.accent.fg)
                        .on_click(emit_click(&handler, SecretAction::OpenVault))
                        .child("Open vault"),
                );
            }
            return row.into_any_element();
        }

        // The card measures its own width on one frame and lays its actions out by it on the next.
        let measured = window
            .use_keyed_state((id.clone(), "width"), cx, |_, _| {
                Rc::new(Cell::new(f32::MAX))
            })
            .read(cx)
            .clone();
        let stacked = measured.get() < NARROW_WIDTH;

        let entering = self.state == SecretState::Entering;
        let valid = is_valid_name(&self.name);
        let add_enabled = valid && self.storable && !self.unreachable && !entering;
        let pending_fill = matches!(self.state, SecretState::Pending | SecretState::Entering);
        let fill = if pending_fill {
            p.agent.waiting_bg
        } else {
            p.surface.raised
        };
        let mut actions = if stacked {
            div().flex().flex_col().gap(px(SPACE_2))
        } else {
            div().flex().justify_end().gap(px(SPACE_2))
        };
        match self.state {
            SecretState::Pending | SecretState::Entering => {
                let mut add = Button::new((id.clone(), "add"), "Add secret")
                    .variant(ButtonVariant::Primary)
                    .size(ButtonSize::Default)
                    .disabled(!add_enabled)
                    .on_click(emit(&handler, SecretAction::Add));
                if let Some(focus) = &self.focus {
                    add = add.focus_handle(focus.control.clone());
                }
                actions = actions.child(wrapped("add", add, stacked)).child(wrapped(
                    "decline",
                    Button::new((id.clone(), "decline"), "Decline")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Default)
                        .disabled(entering)
                        .on_click(emit(&handler, SecretAction::Decline)),
                    stacked,
                ));
            }
            SecretState::Failed { .. } => {
                actions = actions
                    .child(wrapped(
                        "retry",
                        Button::new((id.clone(), "retry"), "Retry")
                            .variant(ButtonVariant::Primary)
                            .size(ButtonSize::Default)
                            .disabled(self.unreachable || !valid || !self.storable)
                            .on_click(emit(&handler, SecretAction::Retry)),
                        stacked,
                    ))
                    .child(wrapped(
                        "decline",
                        Button::new((id.clone(), "decline"), "Decline")
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Default)
                            .on_click(emit(&handler, SecretAction::Decline)),
                        stacked,
                    ));
            }
            _ => {}
        }

        let header = div()
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .child(
                div()
                    .flex_none()
                    .size(px(SIZE_AVATAR_MD))
                    .rounded(px(RADIUS_MD))
                    .bg(p.surface.sunken)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(IconName::KeyRound)
                            .size(IconSize::Medium)
                            .color(p.text.secondary),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_style(TYPE_BODY_STRONG)
                    .child(self.title.clone()),
            )
            .child(state_line);
        let mut card = div()
            .id(id.clone())
            .role(Role::Group)
            .aria_label(format!("Secret request: {}", self.name))
            .relative()
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .p(px(SPACE_3))
            .rounded(px(RADIUS_LG))
            .border_1()
            .border_color(p.border.default)
            .bg(fill)
            .text_color(p.text.primary)
            .child(
                canvas(
                    {
                        let measured = measured.clone();
                        move |bounds, window, _| {
                            let width = f32::from(bounds.size.width);
                            if measured.get() != width {
                                measured.set(width);
                                window.refresh();
                            }
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        if self.state == SecretState::Pending {
            card = card.child(announcement((id.clone(), "announce"), &self.name));
        }
        let mut card = card
            .child(header)
            // A row keeps the chip as wide as its text instead of the card.
            .child(div().flex().min_w_0().child(name_chip(&self.name, &p)));
        if let Some(reason) = &self.reason {
            card = card.child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .line_clamp(3)
                    .child(reason.clone()),
            );
        }
        if let SecretState::Failed { .. } = &self.state {
            card = card.child(
                div()
                    .debug_selector(|| "error-row".into())
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .rounded(px(RADIUS_SM))
                    .bg(p.status.danger_bg)
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.status.danger_fg)
                    .child(
                        Icon::new(IconName::OctagonAlert)
                            .size(IconSize::XSmall)
                            .color(p.status.danger_fg),
                    )
                    .child(div().min_w_0().child(self.state.word())),
            );
        }
        card = card.child(actions).child(
            div()
                .flex()
                .items_center()
                .gap(px(SPACE_1))
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child(
                    Icon::new(IconName::Lock)
                        .size(IconSize::XSmall)
                        .color(p.text.tertiary),
                )
                .child(format!(
                    "The value is stored on {} and never goes into the chat.",
                    self.host
                )),
        );
        if self.unreachable {
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.agent.unreachable)
                    .child(
                        Icon::new(IconName::WifiOff)
                            .size(IconSize::XSmall)
                            .color(p.agent.unreachable),
                    )
                    .child(format!(
                        "Can't reach {}. Nothing can be saved until it is back.",
                        self.host
                    )),
            );
        }
        card.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn names_follow_the_variable_rule() {
        assert!(is_valid_name("OPENAI_API_KEY"));
        assert!(is_valid_name("_token2"));
        assert!(is_valid_name(&"A".repeat(MAX_NAME_LEN)));
        assert!(!is_valid_name("2fa"));
        assert!(!is_valid_name("API-KEY"));
        assert!(!is_valid_name(""));
        assert!(!is_valid_name(&"A".repeat(MAX_NAME_LEN + 1)));
    }

    #[test]
    fn states_carry_the_spec_words_and_settle_into_rows() {
        assert_eq!(SecretState::Pending.word(), "Waiting for you");
        assert_eq!(SecretState::Stored.word(), "Stored");
        assert_eq!(
            SecretState::Failed {
                reason: "disk full".into()
            }
            .word(),
            "Not saved: disk full"
        );
        assert_eq!(
            SecretState::Failed {
                reason: "disk full".into()
            }
            .header_word(),
            "Not saved"
        );
        assert_eq!(SecretState::Stored.header_word(), "Stored");
        assert!(SecretState::Linked.compact());
        assert!(!SecretState::Pending.compact());
        assert!(!SecretState::Entering.compact());
    }

    #[test]
    fn a_reason_keeps_its_first_two_hundred_characters() {
        let card =
            SecretRequestCard::new("c", "KEY", "Claude needs a secret", SecretState::Pending)
                .reason("x".repeat(250));
        assert_eq!(card.reason.as_ref().map(|r| r.len()), Some(200));
    }

    #[gpui::test]
    fn add_and_decline_send_their_actions(cx: &mut gpui::TestAppContext) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view(|_, _| ActionHarness {
            seen: seen.clone(),
            unreachable: false,
        });
        cx.run_until_parked();

        let add = cx.debug_bounds("add").expect("add is drawn").center();
        cx.simulate_click(add, gpui::Modifiers::none());
        let decline = cx
            .debug_bounds("decline")
            .expect("decline is drawn")
            .center();
        cx.simulate_click(decline, gpui::Modifiers::none());

        assert_eq!(
            *seen.borrow(),
            vec![SecretAction::Add, SecretAction::Decline]
        );
    }

    #[gpui::test]
    fn add_is_disabled_while_the_host_is_unreachable(cx: &mut gpui::TestAppContext) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view(|_, _| ActionHarness {
            seen: seen.clone(),
            unreachable: true,
        });
        cx.run_until_parked();

        let add = cx.debug_bounds("add").expect("add is drawn").center();
        cx.simulate_click(add, gpui::Modifiers::none());
        assert!(seen.borrow().is_empty());
    }

    #[test]
    fn a_pending_request_announces_itself_as_a_polite_status() {
        let node = crate::a11y::probe::reported(announcement("secret-r1", "OPENAI_API_KEY"))
            .expect("the announcement is reported");
        assert_eq!(node.role(), gpui::accesskit::Role::Status);
        assert_eq!(node.label(), Some("Secret requested: OPENAI_API_KEY"));
        assert_eq!(node.live(), Some(gpui::accesskit::Live::Polite));
    }

    /// Draws one pending card in a column of `width` pixels.
    struct ColumnHarness {
        width: f32,
    }

    impl gpui::Render for ColumnHarness {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div().w(px(self.width)).child(
                SecretRequestCard::new(
                    "secret-r1",
                    "OPENAI_API_KEY",
                    "Claude needs a secret",
                    SecretState::Pending,
                )
                .reason("Calls the OpenAI API for the project."),
            )
        }
    }

    /// Lays the window out twice: a card measures its width on one frame and lays out by it on the next.
    fn draw_twice(cx: &mut gpui::VisualTestContext) {
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_card_narrower_than_480_px_stacks_its_actions_with_add_first(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_, cx) = cx.add_window_view(|_, _| ColumnHarness { width: 320.0 });
        draw_twice(cx);

        let add = cx
            .debug_bounds("button:secret-r1-add")
            .expect("add is drawn");
        let decline = cx
            .debug_bounds("button:secret-r1-decline")
            .expect("decline is drawn");
        assert!(
            add.origin.y < decline.origin.y,
            "decline is not below add: add {add:?}, decline {decline:?}"
        );
    }

    #[gpui::test]
    fn a_card_480_px_or_wider_keeps_add_and_decline_in_one_row(cx: &mut gpui::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| ColumnHarness { width: 600.0 });
        draw_twice(cx);

        let add = cx
            .debug_bounds("button:secret-r1-add")
            .expect("add is drawn");
        let decline = cx
            .debug_bounds("button:secret-r1-decline")
            .expect("decline is drawn");
        assert_eq!(add.origin.y, decline.origin.y, "the actions left the row");
        assert!(add.origin.x < decline.origin.x, "add is not first");
    }

    /// Hosts one pending request, reachable or not, and records what its buttons send.
    struct ActionHarness {
        seen: Rc<RefCell<Vec<SecretAction>>>,
        unreachable: bool,
    }

    impl gpui::Render for ActionHarness {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let seen = self.seen.clone();
            div().child(
                SecretRequestCard::new(
                    "key",
                    "OPENAI_API_KEY",
                    "Claude needs a secret",
                    SecretState::Pending,
                )
                .reason("Calls the OpenAI API for the project.")
                .unreachable(self.unreachable)
                .on_action(move |action, _, _| seen.borrow_mut().push(action)),
            )
        }
    }
}
