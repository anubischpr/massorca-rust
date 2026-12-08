//! The delegate form under a running session (X-CH-06): a prompt, the agent the child starts on, an optional
//! workspace name and title, read only, and the line that says where a writing child runs, stated before the person
//! types. Sending calls `agent.delegate` with this submit's id, so a retry sends the same id and the service answers
//! with the child it already made. A refusal keeps the form and its input, shows its reason, and leaves Delegate on.

use gpui::{
    AnyElement, App, Context, Entity, Focusable, SharedString, Subscription, WeakEntity, Window,
    div, prelude::*, px,
};
use massorca_protocol::methods::agents::AgentDelegated;
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::dialog::{Dialog, DialogWidth};
use massorca_ui::components::kbd::Kbd;
use massorca_ui::components::model_picker::{
    AgentAvailability, AgentOption, Choice, ModelList, ModelPicker, ModelPickerAction,
    ModelPickerEvent, PickerState as AgentPickerState,
};
use massorca_ui::components::picker::{PickerEvent, PickerItem, PickerState, PickerView};
use massorca_ui::components::popover::OverlayLayer;
use massorca_ui::components::switch::Switch;
use massorca_ui::components::text_editing::text_area::{TextArea, TextAreaEvent, TextAreaKey};
use massorca_ui::components::text_field::{TextField, TextFieldEvent};
use massorca_ui::tokens::{
    RADIUS_MD, SIZE_COMPOSER_MAX_HEIGHT, SPACE_1, SPACE_2, SPACE_3, TYPE_BODY_SM, TYPE_CAPTION,
    TYPE_LABEL,
};
use massorca_ui::{ActiveTheme, TextStyled};

use super::Shell;
use crate::model::agent_delegate::{
    AUTO_ROUTE_HELPER, AutoRouteSummary, DelegateDraft, PlacementNotice, SessionDelegation,
    auto_route_summary, delegate_params, delegate_refusal, delegation_of, form_notice,
    new_request_id, same_workspace_offered, starting_kind,
};
use crate::model::agent_kinds::{KindChoice, session_kind_choices};
use crate::model::agent_sessions::agent_of_kind;
use crate::model::marketplace::ItemKind;
use crate::model::navigation::MarketplacePage;
use crate::service::Refusal;
use crate::shell::rail::agent_kind;

/// The unset choice the Agent field offers: the child runs on the agent's default model, which the form sends.
const DEFAULT_MODEL: &str = "Default model";
/// The Agent field's tooltip: the agent the child starts on.
const FIELD_TOOLTIP: &str = "The agent the child starts on";

/// The delegate form on screen: its fields, the agents it offers, and what its last submit got.
#[derive(Debug)]
pub(super) struct DelegateForm {
    pub(super) parent: String,
    /// A brief usually runs several lines: Enter adds one and the primary modifier with Enter sends.
    pub(super) prompt: Entity<TextArea>,
    pub(super) name: Entity<TextField>,
    pub(super) title: Entity<TextField>,
    /// The agents the form offers: the ones turned on and detected here, in the order the service lists them.
    pub(super) kinds: Vec<KindChoice>,
    /// The Agent field: the shared model picker, which names the agent alone (see [`agent_picker`]).
    pub(super) picker: Entity<ModelPicker>,
    /// The index into `kinds` of the agent the child starts on: the parent's, or the one the person picked.
    pub(super) kind: Option<usize>,
    /// Whether the connected service offers `auto-route/1` on `agent.delegate`.
    pub(super) auto_route_offered: bool,
    /// Whether the form lets the service pick the child's agent from cached `usage/1` headroom.
    pub(super) auto: bool,
    /// The delegation the session declares, or `None` while no session declares one.
    pub(super) delegation: Option<SessionDelegation>,
    pub(super) read_only: bool,
    /// Where the writing child runs, as the placement Picker shows it. Shown only where the session allows the pick.
    pub(super) placement: Entity<PickerView>,
    /// The person picked the current worktree for the writing child. Offered only where the session allows it.
    pub(super) same_workspace: bool,
    /// The id of the last submit sent. It stays while the answer or its refusal shows, so the next submit sends it.
    pub(super) request: Option<String>,
    pub(super) sending: bool,
    pub(super) error: Option<String>,
    /// The child the service started, once it did; the form then offers to open it.
    pub(super) started: Option<StartedChild>,
    _subscriptions: Vec<Subscription>,
}

/// The child a delegate call started: its id, its title, the note the service attached, and any auto-routing decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StartedChild {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) note: Option<String>,
    pub(super) routing: Option<AutoRouteSummary>,
}

impl DelegateForm {
    /// The line the form states before the person types, from the session's delegation and the read-only choice.
    fn notice(&self) -> Option<PlacementNotice> {
        self.delegation
            .as_ref()
            .and_then(|delegation| form_notice(delegation, self.read_only, self.same_workspace))
    }

    /// Whether the session's delegation keeps Delegate off for the choice the form holds.
    fn blocked(&self) -> bool {
        self.notice().is_some_and(|notice| notice.blocks_send)
    }
}

/// The dialog on screen, if any: the form until its call is answered, then the child it started.
pub(in crate::shell) fn dialog(
    shell: &Shell,
    weak: &WeakEntity<Shell>,
    cx: &App,
) -> Option<AnyElement> {
    let form = shell.delegate.as_ref()?;
    Some(match &form.started {
        Some(started) => started_view(started, weak, cx),
        None => form_view(form, weak, cx),
    })
}

/// Room for about three lines of brief before the prompt grows.
const PROMPT_MIN_HEIGHT: f32 = 72.0;

/// The placement Picker's two choices: the child's own worktree (the default), or this session's worktree.
const OWN_WORKTREE_KEY: &str = "own-worktree";
const CURRENT_WORKTREE_KEY: &str = "current-worktree";

/// A text field of the form. Its edits clear the last refusal, and Enter sends the form.
fn form_field(
    label: &'static str,
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<Shell>,
) -> (Entity<TextField>, Subscription) {
    let field = cx.new(|cx| TextField::new(cx).label(label).placeholder(placeholder));
    let subscription = cx.subscribe_in(
        &field,
        window,
        |shell, _, event: &TextFieldEvent, _, cx| match event {
            TextFieldEvent::Changed => shell.delegate_edited(cx),
            TextFieldEvent::Submitted => shell.submit_delegate(cx),
        },
    );
    (field, subscription)
}

impl Shell {
    /// Opens the delegate form under a session the store holds, offering the agents this host runs. Nothing opens
    /// without a service to send to.
    pub(in crate::shell) fn open_delegate(
        &mut self,
        session: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.service.is_none() {
            return;
        }
        let (parent_kind, delegation, kinds, auto_route_offered) = {
            let state = self.store.read(cx).state();
            let Some(parent) = state.agents.iter().find(|parent| parent.id == session) else {
                return;
            };
            (
                parent.kind.clone(),
                delegation_of(parent),
                session_kind_choices(&state.agent_kinds),
                state.auto_route_offered,
            )
        };
        let prompt = cx.new(|cx| {
            TextArea::new(cx)
                .id("delegate-prompt")
                .label("Prompt")
                .placeholder("What should the child do?")
                .heights(PROMPT_MIN_HEIGHT, SIZE_COMPOSER_MAX_HEIGHT)
        });
        let prompt_events = cx.subscribe_in(
            &prompt,
            window,
            |shell, area, event: &TextAreaEvent, _, cx| match event {
                TextAreaEvent::Changed => shell.delegate_edited(cx),
                TextAreaEvent::Key(TextAreaKey::Enter) => {
                    area.update(cx, |area, cx| area.insert_newline(cx));
                }
                TextAreaEvent::Key(TextAreaKey::ModifiedEnter) => shell.submit_delegate(cx),
                _ => {}
            },
        );
        let (name, name_events) =
            form_field("Name", "Optional: the child's workspace name", window, cx);
        let (title, title_events) = form_field(
            "Title",
            "Optional: the first line of the prompt",
            window,
            cx,
        );
        let starting = starting_kind(&kinds, &parent_kind);
        let picker_state = agent_picker(&kinds, starting);
        let picker = cx.new(|cx| {
            ModelPicker::new(picker_state, cx)
                .field_style()
                .layer(OverlayLayer::Dialog)
        });
        let picker_events = cx.subscribe_in(
            &picker,
            window,
            |shell, picker, event: &ModelPickerEvent, _, cx| {
                let ModelPickerEvent::Changed(_) = event;
                let index = picker.read(cx).state().current_agent();
                if let Some(index) = index {
                    shell.set_delegate_kind(index, cx);
                }
            },
        );
        // The zero-agent state's link opens the agents' Marketplace, as the start page's composer does.
        let marketplace_events = cx.subscribe_in(
            &picker,
            window,
            |shell, _, action: &ModelPickerAction, _, cx| match action {
                ModelPickerAction::OpenMarketplace => {
                    shell.open_marketplace(MarketplacePage::Category(ItemKind::Agent), cx)
                }
                ModelPickerAction::RefreshModels(_) | ModelPickerAction::ListingOpened(_) => {}
            },
        );
        let placement = cx.new(|cx| {
            PickerView::new(
                "delegate-placement",
                "Runs in",
                "Choose where the child runs",
                PickerState::new(
                    "places",
                    vec![
                        PickerItem::new(OWN_WORKTREE_KEY, "A new worktree"),
                        PickerItem::new(CURRENT_WORKTREE_KEY, "This session's worktree"),
                    ],
                )
                .selected(OWN_WORKTREE_KEY),
                cx,
            )
        });
        let placement_events = cx.subscribe_in(
            &placement,
            window,
            |shell, _, event: &PickerEvent, _, cx| {
                if let PickerEvent::Chosen(key) = event {
                    shell.set_delegate_same_workspace(&**key == CURRENT_WORKTREE_KEY, cx);
                }
            },
        );
        self.delegate = Some(DelegateForm {
            parent: session.to_owned(),
            prompt,
            name,
            title,
            kinds,
            picker,
            kind: starting,
            auto_route_offered,
            auto: false,
            delegation,
            read_only: false,
            placement,
            same_workspace: false,
            request: None,
            sending: false,
            error: None,
            started: None,
            _subscriptions: vec![
                prompt_events,
                name_events,
                title_events,
                picker_events,
                marketplace_events,
                placement_events,
            ],
        });
        cx.notify();
    }

    /// Closes the form, whatever it shows.
    pub(super) fn close_delegate(&mut self, cx: &mut Context<Self>) {
        self.delegate = None;
        cx.notify();
    }

    /// Sends the form. A submit that follows no refusal gets a new id; a retry after a refusal sends the id it had.
    pub(super) fn submit_delegate(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let Some(form) = self.delegate.as_mut() else {
            return;
        };
        if form.sending || form.started.is_some() || form.blocked() {
            return;
        }
        let draft = DelegateDraft {
            parent: form.parent.clone(),
            prompt: form.prompt.read(cx).text().to_owned(),
            kind: form
                .kind
                .and_then(|index| form.kinds.get(index))
                .map(|kind| kind.id.clone()),
            name: form.name.read(cx).text().to_owned(),
            title: form.title.read(cx).text().to_owned(),
            read_only: form.read_only,
            same_workspace: form.same_workspace,
            auto: form.auto,
        };
        let request = form.request.clone().unwrap_or_else(new_request_id);
        let params = match delegate_params(&draft, &request) {
            Ok(params) => params,
            Err(message) => {
                form.error = Some(message.to_owned());
                cx.notify();
                return;
            }
        };
        form.request = Some(request.clone());
        form.sending = true;
        form.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let answer = service.agent_delegate(params).await;
            let _ = this.update(cx, |shell, cx| shell.finish_delegate(&request, answer, cx));
        })
        .detach();
    }

    /// Shows what the service answered to the submit that holds `request`; an answer for a form that has moved on
    /// is dropped.
    fn finish_delegate(
        &mut self,
        request: &str,
        answer: Result<AgentDelegated, Refusal>,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.delegate.as_mut() else {
            return;
        };
        if form.request.as_deref() != Some(request) {
            return;
        }
        form.sending = false;
        match answer {
            Ok(delegated) => {
                let routing = delegated
                    .routing
                    .as_ref()
                    .map(|decision| auto_route_summary(decision, &form.kinds));
                form.started = Some(StartedChild {
                    id: delegated.session.id,
                    title: delegated.session.title.unwrap_or_default(),
                    note: delegated.note,
                    routing,
                });
            }
            Err(refusal) => form.error = Some(delegate_refusal(&refusal)),
        }
        cx.notify();
    }

    /// An edit clears the last refusal, so the next submit is a new call with a new id.
    fn delegate_edited(&mut self, cx: &mut Context<Self>) {
        if let Some(form) = self.delegate.as_mut()
            && !form.sending
        {
            form.error = None;
            form.request = None;
            cx.notify();
        }
    }

    /// Picks the agent the child starts on.
    pub(super) fn set_delegate_kind(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(form) = self.delegate.as_mut() {
            form.kind = Some(index);
        }
        self.delegate_edited(cx);
    }

    /// Turns automatic quota-headroom routing on or off when the service offers `auto-route/1`.
    pub(super) fn set_delegate_auto(&mut self, on: bool, cx: &mut Context<Self>) {
        let Some(form) = self.delegate.as_mut() else {
            return;
        };
        form.auto = on && form.auto_route_offered;
        self.delegate_edited(cx);
    }

    /// Turns read only on or off. A read-only child runs in this worktree, so it takes no name of its own. The
    /// placement choice is kept while read only is on, so it shows the same choice when read only goes off again.
    pub(super) fn set_delegate_read_only(&mut self, on: bool, cx: &mut Context<Self>) {
        let Some(form) = self.delegate.as_mut() else {
            return;
        };
        form.read_only = on;
        let no_name = form.read_only || form.same_workspace;
        form.name
            .update(cx, |field, cx| field.set_disabled(no_name, cx));
        self.delegate_edited(cx);
    }

    /// Turns the current-worktree pick on or off, where the session offers it. A writing child that runs in the current
    /// worktree takes no name of its own.
    pub(super) fn set_delegate_same_workspace(&mut self, on: bool, cx: &mut Context<Self>) {
        let Some(form) = self.delegate.as_mut() else {
            return;
        };
        form.same_workspace = on
            && form
                .delegation
                .as_ref()
                .is_some_and(|delegation| same_workspace_offered(delegation, form.read_only));
        let no_name = form.read_only || form.same_workspace;
        form.name
            .update(cx, |field, cx| field.set_disabled(no_name, cx));
        self.delegate_edited(cx);
    }

    /// Opens the child the form started in the session view, and closes the form.
    fn open_delegated_child(&mut self, child: &str, cx: &mut Context<Self>) {
        self.delegate = None;
        self.model.open_session(child);
        cx.notify();
    }
}

/// The form's dialog: the line about its child, its fields, the read-only choice, and its submit. After a refusal the
/// submit stays Delegate, and the refusal's reason shows in the status line above the footer.
fn form_view(form: &DelegateForm, weak: &WeakEntity<Shell>, cx: &App) -> AnyElement {
    let can_send = !form.prompt.read(cx).text().trim().is_empty()
        && (form.auto || form.kind.is_some())
        && !form.sending
        && !form.blocked();
    let read_only_weak = weak.clone();
    let read_only = Switch::new("delegate-read-only", form.read_only)
        .label("Read only")
        .helper("The child only reads and runs in this session's worktree.")
        .on_change(move |on, _, cx| {
            let _ = read_only_weak.update(cx, |shell, cx| shell.set_delegate_read_only(on, cx));
        });
    let offered = form
        .delegation
        .as_ref()
        .is_some_and(|delegation| same_workspace_offered(delegation, form.read_only));
    let placement = offered.then(|| form.placement.clone());
    let body = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .children(form.notice().map(|notice| notice_view(&notice, cx)))
        .child(prompt_view(form, cx))
        .child(agent_field(form, weak, cx))
        .child(form.name.clone())
        .child(form.title.clone())
        .children(placement)
        .child(read_only);
    let (on_action, on_dismiss) = (weak.clone(), weak.clone());
    let mut dialog = Dialog::new("delegate", "Delegate a subtask")
        .open(true)
        .width(DialogWidth::Large)
        .busy(form.sending)
        .child(body)
        .field(form.prompt.read(cx).focus_handle(cx))
        .action("Delegate")
        .action_disabled(!can_send)
        .on_action(move |_, cx| {
            let _ = on_action.update(cx, |shell, cx| shell.submit_delegate(cx));
        })
        .on_dismiss(move |_, cx| {
            let _ = on_dismiss.update(cx, |shell, cx| shell.close_delegate(cx));
        });
    if let Some(error) = &form.error {
        dialog = dialog.error(error.clone());
    }
    dialog.into_any_element()
}

/// The dialog once the service started the child: its title, the service's note, and the way to open the child.
fn started_view(started: &StartedChild, weak: &WeakEntity<Shell>, cx: &App) -> AnyElement {
    let theme = *cx.theme();
    let title = if started.title.is_empty() {
        "The child session".to_owned()
    } else {
        started.title.clone()
    };
    let mut body = div().flex().flex_col().gap(px(SPACE_1)).child(
        div()
            .text_style(TYPE_BODY_SM)
            .text_color(theme.palette.text.primary)
            .child(title),
    );
    if let Some(note) = &started.note {
        body = body.child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(theme.palette.text.secondary)
                .child(note.clone()),
        );
    }
    if let Some(routing) = &started.routing {
        let mut badges = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(SPACE_1))
            .child(Badge::tag(routing.chosen_agent.clone()).tone(BadgeTone::Accent))
            .child(Badge::tag(routing.quota_label.clone()));
        if routing.stale_fallback {
            badges = badges.child(
                div()
                    .debug_selector(|| "delegate-routing-fallback".to_owned())
                    .child(Badge::text("Stale fallback").tone(BadgeTone::Warning)),
            );
        }
        body = body.child(
            div()
                .debug_selector(|| "delegate-routing-summary".to_owned())
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .p(px(SPACE_2))
                .rounded(px(RADIUS_MD))
                .bg(theme.palette.surface.sunken)
                .child(badges)
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(theme.palette.text.secondary)
                        .child(routing.reason.clone()),
                ),
        );
    }
    let (open, done) = (weak.clone(), weak.clone());
    let child = started.id.clone();
    Dialog::new("delegate", "Delegated")
        .open(true)
        .child(body)
        .action("Open child")
        .cancel_label("Done")
        .on_action(move |_, cx| {
            let _ = open.update(cx, |shell, cx| shell.open_delegated_child(&child, cx));
        })
        .on_dismiss(move |_, cx| {
            let _ = done.update(cx, |shell, cx| shell.close_delegate(cx));
        })
        .into_any_element()
}

/// The line about where the child runs. It sits above the prompt, so the person reads it before typing.
fn notice_view(notice: &PlacementNotice, cx: &App) -> AnyElement {
    let p = cx.theme().palette;
    div()
        .debug_selector(|| "delegate-placement-notice".to_owned())
        .text_style(TYPE_BODY_SM)
        .text_color(p.text.secondary)
        .child(notice.text.clone())
        .into_any_element()
}

/// The Agent field: optional automatic quota-headroom routing switch and the shared model picker.
fn agent_field(form: &DelegateForm, weak: &WeakEntity<Shell>, cx: &App) -> AnyElement {
    let p = cx.theme().palette;
    let mut column = div().flex().flex_col().gap(px(SPACE_1)).child(
        div()
            .text_style(TYPE_LABEL)
            .text_color(p.text.secondary)
            .child("Agent"),
    );
    if form.auto_route_offered {
        let auto_weak = weak.clone();
        column = column.child(
            div()
                .debug_selector(|| "delegate-auto-route".to_owned())
                .child(
                    Switch::new("delegate-auto-route", form.auto)
                        .label("Automatic (by usage quota)")
                        .on_change(move |on, _, cx| {
                            let _ = auto_weak.update(cx, |shell, cx| {
                                shell.set_delegate_auto(on, cx);
                            });
                        }),
                ),
        );
    }
    if form.auto {
        column = column.child(
            div()
                .debug_selector(|| "delegate-auto-helper".to_owned())
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child(AUTO_ROUTE_HELPER),
        );
    } else {
        column = column.child(
            div()
                .debug_selector(|| "delegate-agent-picker".to_owned())
                .child(form.picker.clone()),
        );
    }
    column.into_any_element()
}

/// The picker the Agent field opens. It names the agent alone, since `agent.delegate` takes no model yet: each agent
/// offers its default model, and the chosen agent is what the form sends. The form starts on the parent's agent.
fn agent_picker(kinds: &[KindChoice], starting: Option<usize>) -> AgentPickerState {
    let agents: Vec<AgentOption> = kinds
        .iter()
        .map(|choice| AgentOption {
            kind: agent_kind(agent_of_kind(&choice.id)),
            availability: AgentAvailability::Ready,
            list: ModelList::Loaded,
            models: Vec::new(),
            brand: None,
            listing_reason: None,
            featured_rows: None,
        })
        .collect();
    let mut state = AgentPickerState::new(
        agents,
        Choice {
            model: SharedString::default(),
            effort: None,
            fast: false,
        },
    )
    .with_unset(DEFAULT_MODEL.into())
    .without_fast()
    .with_tooltip(FIELD_TOOLTIP.into());
    if kinds.is_empty() {
        state.set_no_agents_installed(true);
    }
    if let Some(index) = starting {
        state.choose_unset(index);
    }
    state
}

/// The prompt: its label, the multi-line editor in a field outline, and how to add a line and send.
fn prompt_view(form: &DelegateForm, cx: &App) -> AnyElement {
    let p = cx.theme().palette;
    let caption = |text: &'static str| {
        div()
            .text_style(TYPE_CAPTION)
            .text_color(p.text.tertiary)
            .child(text)
    };
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(
            div()
                .text_style(TYPE_LABEL)
                .text_color(p.text.secondary)
                .child("Prompt"),
        )
        .child(
            div()
                .px(px(SPACE_2))
                .py(px(SPACE_1))
                .rounded(px(RADIUS_MD))
                .border_1()
                .border_color(p.border.strong)
                .child(form.prompt.clone()),
        )
        .child(
            div()
                .debug_selector(|| "delegate-prompt-hint".to_owned())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(SPACE_1))
                .child(caption("Enter adds a line."))
                .child(Kbd::new("Mod+Enter"))
                .child(caption("delegates.")),
        )
        .into_any_element()
}
