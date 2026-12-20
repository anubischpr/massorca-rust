//! The composer's chrome: the attachment chips, the access and attach menus, the primary and
//! access buttons, the status lines, and the layout that holds them (Composer.md, the session
//! body: placeholder, bottom row, primary button, status lines).

use std::collections::HashMap;

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, AnyElement, App, AppContext, ClickEvent, Context, Div, Entity, ExternalPaths,
    ImageSource, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ObjectFit,
    ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled, StyledImage,
    Window, anchored, deferred, div, img, point, px, relative, transparent_black,
};

use super::policy::{
    ElementAnnotation, MentionItem, MentionKind, PrimaryAction, primary_action, truncate_name,
    visible_attachments,
};
use super::{
    AccessMode, Attachment, AttachmentPreview, Composer, ComposerEvent, KEY_CONTEXT,
    LIVE_INPUT_HINT, OpenModelPicker,
};
use crate::components::agent_icon::{AgentIcon, AgentIconSize};
use crate::components::badge::{Badge, BadgeTone};
use crate::components::button::{Button, ButtonSize, ButtonVariant};
use crate::components::file_icon;
use crate::components::icon_button::IconButton;
use crate::components::menu::{MenuEntry, MenuEvent, MenuItem, MenuOrigin, MenuView, menu_overlay};
use crate::components::popover::{
    OVERLAY_PANEL_RADIUS, OverlayLayer, nested_overlay_radius, overlay_surface,
};
use crate::components::team_character::TeamCharacterMark;
use crate::components::tooltip::{Tooltip, TooltipTrigger, tooltip_view};
use crate::icon::{Icon, IconName, IconSize};
use crate::style::{FocusRing, Surface};
use crate::theme::{ActiveTheme, TextStyled, Theme, box_shadows};
use crate::tokens::{
    DURATION_TOOLTIP_DELAY, LAYOUT_CONVERSATION_READING, Palette, RADIUS_2XL, RADIUS_FULL,
    RADIUS_LG, RADIUS_MD, SIZE_CONTROL_COMPACT, SIZE_CONTROL_DEFAULT, SIZE_ICON_SM, SIZE_ICON_XS,
    SPACE_1, SPACE_2, SPACE_3, SPACE_4, TYPE_BODY_SM, TYPE_CAPTION, TYPE_CHAT, TYPE_LABEL,
};

const CHIP_NAME_MAX: usize = 24;
const TOOLTIP_PREVIEW_MAX_W: f32 = 264.0;
const TOOLTIP_PREVIEW_MAX_H: f32 = 132.0;
const EDITOR_PREVIEW_MAX_W: f32 = 240.0;
const EDITOR_PREVIEW_MAX_H: f32 = 104.0;
const MENTION_MENU_MAX_H: f32 = 240.0;

/// Concentric radius for rows inside the mention / slash command menu (`space.1` padding).
pub(super) fn mention_menu_row_radius() -> f32 {
    nested_overlay_radius(OVERLAY_PANEL_RADIUS, SPACE_1)
}

/// Outer overlay surface for the `@` / `/` mention menu: 16 px corners, `shadow.e2`,
/// `space.1` padding, and clipped overflow so scrolled rows stay inside the rounded corners.
pub(super) fn mention_menu_surface(theme: &Theme) -> Div {
    overlay_surface(theme, OVERLAY_PANEL_RADIUS, theme.shadows.e2)
        .flex()
        .flex_col()
        .w(px(360.0))
        .max_h(px(MENTION_MENU_MAX_H))
        .p(px(SPACE_1))
        .overflow_hidden()
}

/// The composer's main surface: `surface.raised`, 16 px corners, `shadow.e1`, and a
/// transparent 1 px border at rest so no resting border is drawn while reserving 1 px
/// for state borders (such as file drag-over) without shifting layout.
pub(super) fn composer_surface(theme: &Theme) -> Div {
    let p = theme.palette;
    div()
        .debug_selector(|| "composer-column".to_owned())
        .w_full()
        .min_w_0()
        .max_w(px(LAYOUT_CONVERSATION_READING))
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .p(px(SPACE_3))
        .rounded(px(RADIUS_2XL))
        .bg(p.surface.raised)
        .border_1()
        .border_color(transparent_black())
        .shadow(box_shadows(theme.shadows.e1))
        .text_style(TYPE_CHAT)
        .text_color(p.text.primary)
}

/// Renders either the captured visual thumbnail of a picked web element or a clean visual preview
/// card (never raw CSS selector code).
fn annotation_visual_preview(
    annotation: &ElementAnnotation,
    theme: &Theme,
    selector: &'static str,
    max_w: f32,
    max_h: f32,
) -> AnyElement {
    let p = theme.palette;
    if let Some(preview) = &annotation.preview {
        let (draw_w, draw_h) = fit_preview_size(preview.width, preview.height, max_w, max_h);
        return div()
            .debug_selector(move || selector.to_owned())
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(SPACE_2))
            .rounded(px(RADIUS_MD))
            .bg(p.surface.canvas)
            .border_1()
            .border_color(p.border.subtle)
            .child(
                img(preview.image_source())
                    .w(px(draw_w))
                    .h(px(draw_h))
                    .max_w(px(max_w))
                    .max_h(px(max_h))
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element();
    }

    let friendly = annotation.friendly_label();
    let snippet = annotation.text_snippet.trim().to_owned();
    let show_snippet = !snippet.is_empty() && snippet != friendly;
    let dimensions = (annotation.bounds.width > 0 && annotation.bounds.height > 0)
        .then(|| format!("{}×{}", annotation.bounds.width, annotation.bounds.height));

    div()
        .debug_selector(move || selector.to_owned())
        .w_full()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .p(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .bg(p.surface.canvas)
        .border_1()
        .border_color(p.border.subtle)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_1))
                        .min_w_0()
                        .child(
                            Icon::new(IconName::Crosshair)
                                .size(IconSize::XSmall)
                                .color(p.accent.fg),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_style(TYPE_LABEL)
                                .text_color(p.text.primary)
                                .child(friendly),
                        ),
                )
                .when_some(dimensions, |row, dims| {
                    row.child(
                        div()
                            .flex_none()
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.tertiary)
                            .child(dims),
                    )
                }),
        )
        .when(show_snippet, |card| {
            card.child(
                div()
                    .line_clamp(2)
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.secondary)
                    .child(format!("\"{snippet}\"")),
            )
        })
        .into_any_element()
}

fn fit_preview_size(width: u32, height: u32, max_w: f32, max_h: f32) -> (f32, f32) {
    let w = width.max(1) as f32;
    let h = height.max(1) as f32;
    let scale = (max_w / w).min(max_h / h).min(1.0);
    ((w * scale).max(24.0), (h * scale).max(20.0))
}

/// Rich visual hover tooltip for an attached web element chip.
struct ElementAnnotationTooltip {
    annotation: ElementAnnotation,
}

impl Render for ElementAnnotationTooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let friendly = self.annotation.friendly_label();
        let page = self.annotation.page_display_label();
        let comment = self.annotation.comment.trim().to_owned();
        let accessible = SharedString::from(self.annotation.tooltip_text());

        overlay_surface(&theme, RADIUS_LG, theme.shadows.e2)
            .id("composer-annotation-tooltip")
            .debug_selector(|| "composer-annotation-tooltip".to_owned())
            .role(Role::Tooltip)
            .aria_label(accessible)
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .w(px(292.0))
            .max_w(px(292.0))
            .p(px(SPACE_2))
            .child(annotation_visual_preview(
                &self.annotation,
                &theme,
                "composer-annotation-tooltip-preview",
                TOOLTIP_PREVIEW_MAX_W,
                TOOLTIP_PREVIEW_MAX_H,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .min_w_0()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_style(TYPE_LABEL)
                                    .text_color(p.text.primary)
                                    .child(friendly),
                            )
                            .when_some(page, |row, page| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .max_w(px(140.0))
                                        .truncate()
                                        .text_style(TYPE_CAPTION)
                                        .text_color(p.text.tertiary)
                                        .child(page),
                                )
                            }),
                    )
                    .when(!comment.is_empty(), |col| {
                        col.child(
                            div()
                                .line_clamp(3)
                                .text_style(TYPE_BODY_SM)
                                .text_color(p.text.secondary)
                                .child(comment),
                        )
                    })
                    .child(
                        div()
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.tertiary)
                            .child("Click to edit comment"),
                    ),
            )
    }
}

/// Rich visual hover tooltip for an attached image chip.
struct AttachmentImageTooltip {
    name: SharedString,
    source: ImageSource,
    width: u32,
    height: u32,
    detail: Option<SharedString>,
}

impl Render for AttachmentImageTooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let (draw_w, draw_h) = if self.width > 0 && self.height > 0 {
            fit_preview_size(
                self.width,
                self.height,
                TOOLTIP_PREVIEW_MAX_W,
                TOOLTIP_PREVIEW_MAX_H,
            )
        } else {
            (180.0, TOOLTIP_PREVIEW_MAX_H)
        };
        let meta = match (self.width > 0 && self.height > 0, self.detail.as_ref()) {
            (true, Some(detail)) => Some(format!("{}×{} · {detail}", self.width, self.height)),
            (true, None) => Some(format!("{}×{}", self.width, self.height)),
            (false, Some(detail)) => Some(detail.to_string()),
            (false, None) => None,
        };
        overlay_surface(&theme, RADIUS_LG, theme.shadows.e2)
            .id("composer-attachment-tooltip")
            .debug_selector(|| "composer-attachment-tooltip".to_owned())
            .role(Role::Tooltip)
            .aria_label(self.name.clone())
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .w(px(280.0))
            .max_w(px(280.0))
            .p(px(SPACE_2))
            .child(
                div()
                    .debug_selector(|| "composer-attachment-tooltip-preview".to_owned())
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(SPACE_1))
                    .rounded(px(RADIUS_MD))
                    .bg(p.surface.canvas)
                    .border_1()
                    .border_color(p.border.subtle)
                    .child(
                        img(self.source.clone())
                            .w(px(draw_w))
                            .h(px(draw_h))
                            .max_w(px(TOOLTIP_PREVIEW_MAX_W))
                            .max_h(px(TOOLTIP_PREVIEW_MAX_H))
                            .object_fit(ObjectFit::Contain),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .min_w_0()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_style(TYPE_LABEL)
                            .text_color(p.text.primary)
                            .child(self.name.clone()),
                    )
                    .when_some(meta, |row, meta| {
                        row.child(
                            div()
                                .flex_none()
                                .text_style(TYPE_CAPTION)
                                .text_color(p.text.tertiary)
                                .child(meta),
                        )
                    }),
            )
    }
}

struct ChipSpec {
    key: (&'static str, usize),
    group_name: SharedString,
    remove_selector: String,
    face: Div,
    remove_label: &'static str,
}

/// The look of an attachment chip wherever one shows: the image's 18 px thumbnail or the file's glyph, then the name
/// cut to fit. The composer puts its remove button after it; a sent message's chip in the transcript draws it as is.
pub fn attachment_chip_face(
    name: &str,
    thumbnail: Option<ImageSource>,
    thumb_selector: impl FnOnce() -> String + 'static,
    p: &Palette,
) -> Div {
    let leading = match thumbnail {
        Some(source) => div()
            .debug_selector(thumb_selector)
            .flex_none()
            .size(px(18.0))
            .rounded(px(4.0))
            .overflow_hidden()
            .border_1()
            .border_color(p.border.subtle)
            .child(img(source).size(px(18.0)).object_fit(ObjectFit::Cover))
            .into_any_element(),
        None => file_icon::file_glyph(name, p),
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(SPACE_1))
        .h(px(SIZE_CONTROL_COMPACT))
        .px(px(SPACE_2))
        .rounded(px(RADIUS_FULL))
        .bg(p.surface.sunken)
        .border_1()
        .border_color(p.border.subtle)
        .text_style(TYPE_LABEL)
        .text_color(p.text.primary)
        .child(leading)
        .child(div().min_w_0().child(truncate_name(name, CHIP_NAME_MAX)))
}

impl Composer {
    /// The agent's name, used for the accessible label of the text ("Message to Claude").
    pub fn agent_name(mut self, name: impl Into<SharedString>) -> Self {
        self.agent_name = name.into();
        self
    }

    /// Sets the placeholder text shown when the draft is empty.
    pub fn placeholder(self, text: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        let text = text.into();
        self.text
            .update(cx, |area, cx| area.set_placeholder(text, cx));
        self
    }

    /// Sets the accessible label of the text input.
    pub fn label(self, text: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        let text = text.into();
        self.text.update(cx, |area, cx| area.set_label(text, cx));
        self
    }

    /// Customizes the accessible label and loading/empty copy of the `@` mentions popover.
    pub fn mention_labels(
        mut self,
        aria: impl Into<SharedString>,
        loading: impl Into<SharedString>,
        empty: impl Into<SharedString>,
    ) -> Self {
        self.mention_aria_label = aria.into();
        self.mention_loading_label = loading.into();
        self.mention_empty_label = empty.into();
        self
    }

    /// Whether the microphone button is offered.
    pub fn voice(mut self, voice: bool) -> Self {
        self.voice = voice;
        self
    }

    /// Whether the attach button, its menu and dropped files are offered.
    pub fn attach(mut self, offered: bool) -> Self {
        self.attach_offered = offered;
        self
    }

    /// Whether the model picker chip is offered.
    pub fn model_picker(mut self, offered: bool) -> Self {
        self.model_picker_offered = offered;
        self
    }

    /// Whether a message sent while the agent runs queues behind its turn; otherwise the button stops the run.
    pub fn queueing(mut self, offered: bool) -> Self {
        self.queueing_offered = offered;
        self
    }

    /// Whether typing `/` opens slash command autocomplete in this composer.
    pub fn slash_commands(mut self, offered: bool) -> Self {
        self.slash_commands_offered = offered;
        self
    }

    /// A control shown in the bottom row after the access chip, before the flexible gap; `build`
    /// runs on each render.
    pub fn leading_control(
        mut self,
        build: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        self.leading = Some(Box::new(build));
        self
    }

    /// Why sending is not possible yet: the primary button stays disabled with this as its
    /// tooltip, Enter does not send, and the draft stays in the composer.
    pub fn send_unavailable(mut self, reason: impl Into<SharedString>) -> Self {
        self.send_unavailable = Some(reason.into());
        self
    }

    /// Why voice input is not possible yet: the microphone stays disabled with this as its reason.
    pub fn voice_unavailable(mut self, reason: impl Into<SharedString>) -> Self {
        self.voice_unavailable = Some(reason.into());
        self
    }

    /// The reason voice input is unavailable, or `None` when the microphone works.
    pub fn voice_unavailable_reason(&self) -> Option<&SharedString> {
        self.voice_unavailable.as_ref()
    }

    /// Returns the pending attachment chips currently shown by the composer.
    pub fn attachments(&self) -> &[Attachment] {
        &self.attachments
    }

    pub fn set_attachments(&mut self, attachments: Vec<Attachment>, cx: &mut Context<Self>) {
        self.attachments = attachments;
        self.attachment_previews
            .retain(|id, _| self.attachments.iter().any(|item| item.id == *id));
        cx.notify();
    }

    /// Updates optional visual thumbnails and metadata keyed by attachment id.
    pub fn set_attachment_previews(
        &mut self,
        previews: HashMap<u64, AttachmentPreview>,
        cx: &mut Context<Self>,
    ) {
        self.attachment_previews = previews;
        cx.notify();
    }

    /// Returns the registered preview for attachment `id`, if any.
    pub fn attachment_preview(&self, id: u64) -> Option<&AttachmentPreview> {
        self.attachment_previews.get(&id)
    }

    /// Replaces the access modes and selects `selected`, or the first mode when it is out of range. An empty list
    /// hides the chip.
    pub fn set_access_modes(
        &mut self,
        modes: Vec<AccessMode>,
        selected: usize,
        cx: &mut Context<Self>,
    ) {
        let next_index = if selected < modes.len() { selected } else { 0 };
        let changed = self.access_index != next_index || self.access != modes;
        self.access_index = next_index;
        if self.access != modes {
            self.access = modes;
            self.access_details.clear();
            self.access_tags.clear();
            self.access_menu = None;
        }
        if changed {
            cx.notify();
        }
    }

    /// The access modes the chip offers.
    pub fn access_modes(&self) -> &[AccessMode] {
        &self.access
    }

    /// Sets each access mode's secondary text by index (`None` for none): the second line of its menu row and,
    /// while it is selected, the chip's tooltip. Call it after `set_access_modes`, which clears it when the modes change.
    pub fn set_access_details(
        &mut self,
        details: Vec<Option<SharedString>>,
        cx: &mut Context<Self>,
    ) {
        if self.access_details != details {
            self.access_details = details;
            self.access_menu = None;
            cx.notify();
        }
    }

    /// The secondary text of access mode `index`, if it has one.
    pub fn access_detail(&self, index: usize) -> Option<&SharedString> {
        self.access_details.get(index).and_then(Option::as_ref)
    }

    /// Sets each access mode's tag by index (`None` for none), such as "Default", shown after its menu row's name.
    /// Call it after `set_access_modes`, which clears it when the modes change.
    pub fn set_access_tags(&mut self, tags: Vec<Option<SharedString>>, cx: &mut Context<Self>) {
        if self.access_tags != tags {
            self.access_tags = tags;
            self.access_menu = None;
            cx.notify();
        }
    }

    /// The tag of access mode `index`, if it has one.
    pub fn access_tag(&self, index: usize) -> Option<&SharedString> {
        self.access_tags.get(index).and_then(Option::as_ref)
    }

    /// The selected access mode's index.
    pub fn access_index(&self) -> usize {
        self.access_index
    }

    /// Sets the caption after the access chip.
    pub fn set_access_note(&mut self, note: Option<SharedString>, cx: &mut Context<Self>) {
        if self.access_note != note {
            self.access_note = note;
            cx.notify();
        }
    }

    /// Selects an access mode by index; out-of-range indexes are ignored.
    pub fn set_access(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.access.len() {
            self.access_index = index;
            cx.notify();
        }
    }

    /// The reason a send failed; the draft stays in the composer. A new reason drops the action of the one before.
    pub fn set_error(&mut self, reason: Option<SharedString>, cx: &mut Context<Self>) {
        if self.error == reason && self.error_action.is_none() {
            return;
        }
        self.error = reason;
        self.error_action = None;
        cx.notify();
    }

    /// The action beside the send error's Retry, such as opening the setting that caused it. Pressing it emits
    /// `ComposerEvent::ErrorAction`; set it after `set_error`, which clears it.
    pub fn set_error_action(&mut self, label: Option<SharedString>, cx: &mut Context<Self>) {
        self.error_action = label;
        cx.notify();
    }

    fn primary_clicked(&mut self, action: PrimaryAction, cx: &mut Context<Self>) {
        match action {
            PrimaryAction::Send => self.submit(false, cx),
            PrimaryAction::Queue => self.submit(true, cx),
            PrimaryAction::Stop => self.stop(cx),
            PrimaryAction::Disabled => {}
        }
    }

    fn open_access_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.access_menu.is_some() {
            self.access_menu = None;
            cx.notify();
            return;
        }
        self.attach_menu = None;
        let entries: Vec<MenuEntry> = self
            .access
            .iter()
            .enumerate()
            .map(|(index, mode)| {
                let mut item = MenuItem::new(mode.name.clone())
                    .icon(mode.icon)
                    .checked(index == self.access_index);
                if mode.bypass {
                    item = item.warning();
                }
                if let Some(tag) = self.access_tag(index) {
                    item = item.tag(tag.clone());
                }
                match self.access_detail(index) {
                    Some(detail) => item.secondary(detail.clone()).into(),
                    None => item.into(),
                }
            })
            .collect();
        let menu = cx.new(|cx| MenuView::new(entries, window, cx));
        let events = cx.subscribe(&menu, |this, _, event: &MenuEvent, cx| {
            if let MenuEvent::Chosen(choice) = event {
                this.choose_access(choice.row, cx);
            }
            this.access_menu = None;
            cx.notify();
        });
        self.access_menu = Some((menu, events));
        cx.notify();
    }

    fn choose_access(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.access.len() {
            self.access_index = index;
            cx.emit(ComposerEvent::AccessChanged(index));
        }
    }

    fn open_attach_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.attach_menu.is_some() {
            self.attach_menu = None;
            cx.notify();
            return;
        }
        self.access_menu = None;
        let entries: Vec<MenuEntry> = vec![
            MenuItem::new("Attach files")
                .icon(IconName::Paperclip)
                .into(),
            MenuItem::new("Add from clipboard")
                .icon(IconName::Clipboard)
                .into(),
        ];
        let menu = cx.new(|cx| MenuView::new(entries, window, cx));
        let events = cx.subscribe(&menu, |this, _, event: &MenuEvent, cx| {
            if let MenuEvent::Chosen(choice) = event {
                cx.emit(match choice.row {
                    0 => ComposerEvent::AttachFiles,
                    _ => ComposerEvent::PasteFromClipboard,
                });
            }
            this.attach_menu = None;
            cx.notify();
        });
        self.attach_menu = Some((menu, events));
        cx.notify();
    }

    fn removable_chip(
        &self,
        spec: ChipSpec,
        on_remove: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let composer = cx.entity();
        let remove_focus = window
            .use_keyed_state(spec.key, cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let remove_focused = remove_focus.is_focused(window);
        let group_name = spec.group_name;
        let remove_selector = spec.remove_selector;
        // The remove button brings its own inset, so the chip's end padding is the tighter one.
        let chip = spec.face.group(group_name.clone()).pr(px(SPACE_1));
        let remove_slot = div()
            .debug_selector(move || remove_selector.clone())
            .when(!remove_focused, |slot| {
                slot.opacity(0.)
                    .group_hover(group_name.clone(), |slot| slot.opacity(1.))
            })
            .child(
                IconButton::new(spec.key, IconName::X, spec.remove_label)
                    .size(ButtonSize::Compact)
                    .focus_handle(remove_focus)
                    .on_click(move |window, cx| {
                        composer.update(cx, |this, cx| {
                            on_remove(this, cx);
                            this.focus(window, cx);
                        });
                    }),
            );
        chip.child(remove_slot).into_any_element()
    }

    fn attachment_chip(
        &self,
        attachment: &Attachment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.theme().palette;
        let id = attachment.id;
        let preview = self.attachment_preview(id).cloned();
        let face = attachment_chip_face(
            &attachment.name,
            preview.as_ref().and_then(AttachmentPreview::image_source),
            move || format!("composer-attachment-thumb-{id}"),
            &p,
        );
        let chip = self.removable_chip(
            ChipSpec {
                key: ("composer-chip-focus", id as usize),
                group_name: format!("composer-chip-{id}").into(),
                remove_selector: format!("chip-remove-{id}"),
                face,
                remove_label: "Remove attachment",
            },
            move |_, cx| cx.emit(ComposerEvent::RemoveAttachment(id)),
            window,
            cx,
        );
        let full_name = attachment.name.clone();
        let detail = preview.as_ref().and_then(|item| item.detail.clone());
        let wrapped = div()
            .id(("composer-attachment-chip", id as usize))
            .debug_selector(move || format!("composer-attachment-chip-{id}"))
            .tooltip_show_delay(DURATION_TOOLTIP_DELAY);
        if let Some(preview) = preview
            && let Some(source) = preview.image_source()
        {
            wrapped
                .tooltip(move |_, cx| {
                    let name = full_name.clone();
                    let source = source.clone();
                    let detail = detail.clone();
                    cx.new(|_| AttachmentImageTooltip {
                        name,
                        source,
                        width: preview.width,
                        height: preview.height,
                        detail,
                    })
                    .into()
                })
                .child(chip)
                .into_any_element()
        } else {
            let tip = match detail {
                Some(detail) => format!("{full_name} ({detail})"),
                None => full_name.to_string(),
            };
            wrapped
                .tooltip(tooltip_view(Tooltip::new(tip)))
                .child(chip)
                .into_any_element()
        }
    }

    fn annotation_chip(
        &self,
        annotation: &ElementAnnotation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.theme().palette;
        let id = annotation.id;
        let editing = self
            .editing_annotation
            .as_ref()
            .is_some_and(|(edit_id, _, _)| *edit_id == id);
        let label = annotation.chip_label();
        let tooltip_annotation = annotation.clone();
        let composer = cx.entity();
        let edit_composer = composer.clone();
        let remove_focus = window
            .use_keyed_state(("composer-annotation-remove", id as usize), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        let border_color = if editing {
            p.accent.default
        } else {
            p.border.subtle
        };
        let fill_color = if editing {
            p.accent.subtle_canvas
        } else {
            p.surface.sunken
        };
        div()
            .id(("composer-annotation-chip", id as usize))
            .debug_selector(move || format!("composer-annotation-chip-{id}"))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(SPACE_1))
            .h(px(SIZE_CONTROL_COMPACT))
            .pl(px(SPACE_2))
            .pr(px(SPACE_1))
            .rounded(px(RADIUS_FULL))
            .bg(fill_color)
            .border_1()
            .border_color(border_color)
            .text_style(TYPE_LABEL)
            .text_color(p.text.primary)
            .cursor_pointer()
            .hover(move |style| style.bg(p.fill.hover_raised))
            .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
            .tooltip(move |_, cx| {
                let annotation = tooltip_annotation.clone();
                cx.new(|_| ElementAnnotationTooltip { annotation }).into()
            })
            .on_click(move |_, window, cx| {
                edit_composer.update(cx, |this, cx| {
                    this.start_editing_annotation(id, window, cx);
                });
            })
            .child(
                Icon::new(IconName::Crosshair)
                    .size(IconSize::XSmall)
                    .color(p.accent.fg),
            )
            .child(div().min_w_0().child(label))
            .child(
                div()
                    .id(("composer-annotation-remove-wrap", id as usize))
                    .debug_selector(move || format!("annotation-remove-{id}"))
                    .flex_none()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        IconButton::new(
                            ("composer-annotation-remove", id as usize),
                            IconName::X,
                            "Remove annotation",
                        )
                        .size(ButtonSize::Compact)
                        .focus_handle(remove_focus)
                        .on_click(move |window, cx| {
                            composer.update(cx, |this, cx| {
                                this.remove_element_annotation(id, cx);
                                this.focus(window, cx);
                            });
                        }),
                    ),
            )
            .into_any_element()
    }

    /// Inline comment editor opened when the user clicks an element annotation chip.
    fn annotation_editor(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (edit_id, field, _) = self.editing_annotation.as_ref()?;
        let annotation = self.annotations.iter().find(|ann| ann.id == *edit_id)?;
        let theme = *cx.theme();
        let p = theme.palette;
        let save_composer = cx.entity();
        let cancel_composer = cx.entity();
        let key_composer = cx.entity();
        let friendly = annotation.friendly_label();
        let page = annotation.page_display_label();

        Some(
            div()
                .debug_selector(|| "composer-annotation-editor".to_owned())
                .w_full()
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .p(px(SPACE_2))
                .rounded(px(RADIUS_MD))
                .bg(p.surface.sunken)
                .border_1()
                .border_color(p.border.default)
                .on_key_down(move |event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        key_composer.update(cx, |this, cx| {
                            this.cancel_editing_annotation(window, cx);
                        });
                    }
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .min_w_0()
                        .child(
                            Icon::new(IconName::Crosshair)
                                .size(IconSize::XSmall)
                                .color(p.accent.fg),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_style(TYPE_LABEL)
                                .text_color(p.text.primary)
                                .child(friendly),
                        )
                        .when_some(page, |row, page| {
                            row.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_style(TYPE_CAPTION)
                                    .text_color(p.text.tertiary)
                                    .child(page),
                            )
                        }),
                )
                .child(annotation_visual_preview(
                    annotation,
                    &theme,
                    "composer-annotation-editor-preview",
                    EDITOR_PREVIEW_MAX_W,
                    EDITOR_PREVIEW_MAX_H,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .debug_selector(|| "composer-annotation-edit-input".to_owned())
                                .flex_1()
                                .min_w_0()
                                .child(field.clone()),
                        )
                        .child(
                            div()
                                .debug_selector(|| "composer-annotation-edit-cancel".to_owned())
                                .child(
                                    Button::new("composer-annotation-cancel", "Cancel")
                                        .variant(ButtonVariant::Ghost)
                                        .size(ButtonSize::Compact)
                                        .on_click(move |window, cx| {
                                            cancel_composer.update(cx, |this, cx| {
                                                this.cancel_editing_annotation(window, cx);
                                            });
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .debug_selector(|| "composer-annotation-edit-save".to_owned())
                                .child(
                                    Button::new("composer-annotation-save", "Save")
                                        .variant(ButtonVariant::Primary)
                                        .size(ButtonSize::Compact)
                                        .on_click(move |window, cx| {
                                            save_composer.update(cx, |this, cx| {
                                                this.save_editing_annotation(window, cx);
                                            });
                                        }),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The scrollable attachment and browser-annotation chip row, capped at three chip rows.
    /// Inline `@` mentions render directly inside `TextArea`.
    fn chips(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        if self.attachments.is_empty() && self.annotations.is_empty() {
            return None;
        }
        let mut row = div()
            .id("composer-chips")
            .debug_selector(|| "composer-chips".to_owned())
            .w_full()
            .max_h(px(SIZE_CONTROL_COMPACT * 3.0 + SPACE_1 * 2.0))
            .overflow_y_scroll()
            .flex()
            .flex_wrap()
            .gap(px(SPACE_1));
        for annotation in &self.annotations {
            row = row.child(self.annotation_chip(annotation, window, cx));
        }
        let (shown, _) = visible_attachments(self.attachments.len());
        for attachment in self.attachments.iter().take(shown) {
            row = row.child(self.attachment_chip(attachment, window, cx));
        }
        Some(row)
    }

    fn mention_menu_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.mention_menu_open() {
            return None;
        }
        let is_slash_query = self
            .mention_query
            .as_ref()
            .is_some_and(|(_, query)| query.starts_with('/'));
        if is_slash_query && self.mention_suggestions.is_empty() && !self.mention_loading {
            return None;
        }
        let bounds = self.mention_trigger.get()?;
        let theme = *cx.theme();
        let p = theme.palette;
        let composer = cx.entity();

        let mut list = div()
            .id("composer-mention-menu-list")
            .flex()
            .flex_col()
            .max_h(px(MENTION_MENU_MAX_H - SPACE_1 * 2.0))
            .overflow_y_scroll();

        if self.mention_suggestions.is_empty() {
            let empty_text = if self.mention_loading {
                self.mention_loading_label.clone()
            } else {
                self.mention_empty_label.clone()
            };
            list = list.child(
                div()
                    .debug_selector(|| "composer-mention-empty".to_owned())
                    .px(px(SPACE_2))
                    .py(px(SPACE_2))
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.secondary)
                    .child(empty_text),
            );
        } else {
            for (index, item) in self.mention_suggestions.iter().enumerate() {
                let active = index == self.mention_active;
                list = list.child(mention_menu_row(index, item, active, &composer, &theme));
            }
        }

        let panel = mention_menu_surface(&theme)
            .id("composer-mention-menu")
            .debug_selector(|| "composer-mention-menu".to_owned())
            .role(Role::ListBox)
            .aria_label(self.mention_aria_label.clone())
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(list);

        let layer = anchored()
            .attach(bounds, Anchor::TopLeft)
            .anchor(Anchor::BottomLeft)
            .offset(point(px(0.), px(-SPACE_1)))
            .snap_to_window_with_margin(px(SPACE_2))
            .child(panel);
        Some(
            deferred(layer)
                .priority(OverlayLayer::Page.priority())
                .into_any_element(),
        )
    }

    /// The circle at the end of the bottom row: arrow-up to send, with a clock to queue, a
    /// square to stop, and a disabled grey circle when there is nothing to send.
    fn primary_button(
        &self,
        action: PrimaryAction,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = *cx.theme();
        let p = theme.palette;
        let unavailable = self.send_unavailable.clone().or_else(|| {
            self.no_agents_installed(cx)
                .then(|| SharedString::from("No agents installed"))
        });
        let (icon, label, enabled, fill, ink) = match action {
            PrimaryAction::Send => (
                IconName::ArrowUp,
                "Send message",
                true,
                p.accent.default,
                p.text.on_accent,
            ),
            PrimaryAction::Queue => (
                IconName::ArrowUp,
                "Queue message",
                true,
                p.accent.default,
                p.text.on_accent,
            ),
            PrimaryAction::Stop => (
                IconName::Square,
                "Stop",
                true,
                p.surface.raised,
                p.text.primary,
            ),
            PrimaryAction::Disabled => (
                IconName::ArrowUp,
                "Send message",
                false,
                p.fill.disabled,
                p.text.disabled,
            ),
        };
        let queueing = action == PrimaryAction::Queue;
        div()
            .id("composer-primary")
            .debug_selector(|| "composer-primary".to_owned())
            .role(Role::Button)
            .aria_label(label)
            .track_focus(&self.primary_focus)
            .focus_ring(&theme)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(SIZE_CONTROL_DEFAULT))
            .rounded(px(RADIUS_FULL))
            .bg(fill)
            .text_color(ink)
            .when_some(
                unavailable.filter(|_| action == PrimaryAction::Disabled),
                |button, reason| button.tooltip(tooltip_view(Tooltip::new(reason))),
            )
            .when(action == PrimaryAction::Stop, |button| {
                button.border_1().border_color(p.border.strong)
            })
            .when(enabled, |button| {
                button
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.primary_clicked(action, cx);
                    }))
            })
            .child(Icon::new(icon).size(IconSize::Small).color(ink))
            .when(queueing, |button| {
                button.child(
                    div()
                        .absolute()
                        .top(px(-SPACE_1))
                        .right(px(-SPACE_1))
                        .child(
                            Icon::new(IconName::Clock)
                                .size(IconSize::XSmall)
                                .color(p.text.secondary),
                        ),
                )
            })
    }

    /// The access chip: shield, the mode's name and a chevron; it opens the access menu. A bypass mode shows a
    /// warning glyph in place of the shield.
    fn access_chip(&self, cx: &mut Context<Self>) -> gpui::Div {
        let theme = *cx.theme();
        let p = theme.palette;
        let selected = self.access.get(self.access_index);
        let name = selected.map(|mode| mode.name.clone()).unwrap_or_default();
        let (glyph, glyph_color) = if selected.is_some_and(|mode| mode.bypass) {
            (IconName::TriangleAlert, p.status.warning_fg)
        } else {
            (IconName::Shield, p.text.secondary)
        };
        let detail = self.access_detail(self.access_index).cloned();
        let composer = cx.entity();
        let chip = div()
            .id("composer-access")
            .debug_selector(|| "composer-access".to_owned())
            .role(Role::Button)
            .aria_label(format!("Access: {name}"))
            .when_some(detail.clone(), |chip, detail| chip.aria_description(detail))
            .track_focus(&self.access_focus)
            .focus_ring(&theme)
            .flex()
            .min_w_0()
            .max_w_full()
            .items_center()
            .gap(px(SPACE_1))
            .h(px(SIZE_CONTROL_DEFAULT))
            .px(px(SPACE_2))
            .rounded(px(RADIUS_FULL))
            .text_style(TYPE_LABEL)
            .text_color(p.text.primary)
            .cursor_pointer()
            .hover(move |s| s.bg(p.fill.hover_raised))
            .when(self.access_menu.is_some(), |chip| {
                chip.bg(p.fill.selected_raised)
            })
            .on_click(move |_, window, cx| {
                composer.update(cx, |this, cx| this.open_access_menu(window, cx));
            })
            .child(
                div()
                    .flex_none()
                    .child(Icon::new(glyph).size(IconSize::Small).color(glyph_color)),
            )
            .child(div().min_w_0().truncate().child(name))
            .child(
                div().flex_none().child(
                    Icon::new(IconName::ChevronDown)
                        .size(IconSize::XSmall)
                        .color(p.text.tertiary),
                ),
            );
        // The tooltip shows on hover and, through the focus handle, on keyboard focus.
        let chip = match detail {
            Some(text) => TooltipTrigger::new("composer-access-tip", text, chip)
                .focus_handle(self.access_focus.clone())
                .into_any_element(),
            None => chip.into_any_element(),
        };
        div()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .child(
                self.access_trigger
                    .track(div().min_w_0().overflow_hidden().child(chip)),
            )
            .when_some(self.access_note.clone(), |row, note| {
                row.child(
                    div()
                        .debug_selector(|| "composer-access-note".to_owned())
                        .min_w_0()
                        .truncate()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.secondary)
                        .child(note),
                )
            })
    }

    /// Status lines above the bottom row: the disabled reason, host state, a failed send with
    /// Retry, and the escape hint.
    fn status_lines(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let p = cx.theme().palette;
        let mut lines = Vec::new();
        if let Some(reason) = &self.disabled_reason {
            let mut line = div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child(reason.clone());
            let action = if self.sign_in {
                Some(("composer-sign-in", "Sign in", ComposerEvent::SignIn))
            } else if self.resume {
                Some(("composer-resume", "Resume", ComposerEvent::Resume))
            } else {
                None
            };
            if let Some((id, label, event)) = action {
                let composer = cx.entity();
                line = line.child(
                    div().debug_selector(move || id.into()).child(
                        Button::new(id, label)
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Compact)
                            .on_click(move |_, cx| {
                                composer.update(cx, |_, cx| cx.emit(event.clone()));
                            }),
                    ),
                );
            }
            lines.push(line.into_any_element());
        }
        if !self.host_confirmed {
            lines.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.tertiary)
                    .child(
                        Icon::new(IconName::CloudOff)
                            .size(IconSize::XSmall)
                            .color(p.agent.unreachable),
                    )
                    .child("VPS can't be reached. Your message stays in the composer.")
                    .into_any_element(),
            );
        }
        lines
    }

    /// The send-failed line, drawn above the text (Composer.md States, error; A117). See [`error_row`].
    fn error_line(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let composer = cx.entity();
        let action = self.error_action.clone();
        self.error
            .as_ref()
            .map(|reason| error_row(&composer, reason, action.as_ref(), cx).into_any_element())
    }

    /// The hint under the text: while Escape is armed, how to stop; else, while the agent runs and takes messages
    /// live, that a message sent now reaches it without stopping it (decision 0263).
    fn hint_line(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let p = cx.theme().palette;
        let text = if self.hint_shown {
            "Press Escape again to stop"
        } else if self.agent_busy && self.live_input {
            LIVE_INPUT_HINT
        } else {
            return None;
        };
        Some(
            div()
                .debug_selector(|| "composer-hint".to_owned())
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child(text)
                .into_any_element(),
        )
    }
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_requested) {
            let text = self.text.clone();
            window.on_next_frame(move |window, cx| {
                text.update(cx, |area, cx| area.focus(window, cx));
            });
        }
        let theme = *cx.theme();
        let p = theme.palette;
        let situation = self.situation(cx);
        let action = primary_action(situation);
        let composer = cx.entity();
        let attach_entity = composer.clone();
        let attach = self.attach_offered.then(|| {
            let button = IconButton::new("composer-attach", IconName::Plus, "Attach")
                .size(ButtonSize::Default)
                .on_click(move |window, cx| {
                    attach_entity.update(cx, |this, cx| this.open_attach_menu(window, cx));
                });
            self.attach_trigger.track(
                div()
                    .debug_selector(|| "composer-attach".to_owned())
                    .child(button),
            )
        });
        let leading = self.leading.as_ref().map(|build| build(window, cx));
        // No modes means the host declares none: no chip rather than an empty menu.
        let access = (!self.access.is_empty()).then(|| self.access_chip(cx));
        let mut bottom = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .h(px(SIZE_CONTROL_DEFAULT))
            .when_some(attach, |row, attach| row.child(attach))
            .when_some(access, |row, chip| row.child(chip))
            .when_some(leading, |row, leading| row.child(leading))
            .child(div().flex_1().min_w_0())
            .when(self.model_picker_offered, |row| {
                row.when_some(self.model_note.clone(), |row, note| {
                    row.child(
                        div()
                            .debug_selector(|| "composer-model-note".to_owned())
                            .min_w_0()
                            .truncate()
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.secondary)
                            .child(note),
                    )
                })
                .child(self.picker.clone())
            });
        if self.voice {
            let dictate = move |_: &mut Window, cx: &mut App| {
                composer.update(cx, |_, cx| cx.emit(ComposerEvent::Dictate));
            };
            bottom = bottom.child(microphone(self.voice_unavailable.clone(), dictate));
        }
        bottom = bottom.child(self.primary_button(action, cx));

        let mut column = composer_surface(&theme);
        if self.attach_offered {
            column = column
                .drag_over::<ExternalPaths>(move |style, _, _, _| style.border_color(p.accent.fg))
                .on_drop(cx.listener(|_, paths: &ExternalPaths, _, cx| {
                    cx.emit(ComposerEvent::DroppedFiles(paths.0.to_vec()));
                }));
        }
        if let Some(chips) = self.chips(window, cx) {
            column = column.child(chips);
        }
        if let Some(editor) = self.annotation_editor(cx) {
            column = column.child(editor);
        }
        if let Some(error) = self.error_line(cx) {
            column = column.child(error);
        }
        column = column.child(self.text.clone());
        for line in self.status_lines(cx) {
            column = column.child(line);
        }
        if let Some(hint) = self.hint_line(cx) {
            column = column.child(hint);
        }
        column = column.child(bottom);

        let mention_menu = self.mention_menu_overlay(cx);
        let menus = [
            self.access_menu.as_ref().and_then(|(menu, _)| {
                self.access_trigger
                    .get()
                    .map(|bounds| (menu.clone(), bounds))
            }),
            self.attach_menu.as_ref().and_then(|(menu, _)| {
                self.attach_trigger
                    .get()
                    .map(|bounds| (menu.clone(), bounds))
            }),
        ];
        let mut root = div()
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &OpenModelPicker, window, cx| {
                if this.model_picker_offered {
                    this.picker.update(cx, |picker, cx| picker.open(window, cx));
                }
            }))
            .w_full()
            .flex()
            .justify_center()
            .when(!self.joined_top, |root| root.px(px(SPACE_4)))
            .child(self.mention_trigger.track(column));
        for (menu, bounds) in menus.into_iter().flatten() {
            root = root.child(menu_overlay(&menu, MenuOrigin::Below(bounds), cx));
        }
        if let Some(overlay) = mention_menu {
            root = root.child(overlay);
        }
        root
    }
}

fn mention_kind_icon(
    kind: MentionKind,
    palette: &crate::tokens::Palette,
) -> (IconName, gpui::Hsla) {
    match kind {
        MentionKind::Agent | MentionKind::Bot(_) => (IconName::Bot, palette.accent.fg.into()),
        MentionKind::File => (IconName::File, palette.text.secondary.into()),
        MentionKind::Folder => (IconName::Folder, palette.text.secondary.into()),
        MentionKind::Session => (IconName::MessageSquare, palette.status.info_fg.into()),
        MentionKind::Team => (IconName::Users, palette.status.info_fg.into()),
        MentionKind::Project => (IconName::Folder, palette.text.secondary.into()),
        MentionKind::Command => (IconName::Command, palette.status.info_fg.into()),
    }
}

fn mention_kind_tone(kind: MentionKind) -> BadgeTone {
    match kind {
        MentionKind::Agent | MentionKind::Bot(_) => BadgeTone::Accent,
        MentionKind::File | MentionKind::Folder | MentionKind::Project => BadgeTone::Neutral,
        MentionKind::Session | MentionKind::Team | MentionKind::Command => BadgeTone::Info,
    }
}

fn mention_menu_row(
    index: usize,
    item: &MentionItem,
    active: bool,
    composer: &Entity<Composer>,
    theme: &Theme,
) -> AnyElement {
    let p = &theme.palette;
    let fills = Surface::Overlay.fills(theme);
    let leading: AnyElement = if let Some(agent) = item.agent {
        div()
            .debug_selector(move || format!("composer-mention-agent-icon-{index}"))
            .flex_none()
            .child(AgentIcon::new(agent).size(AgentIconSize::Small))
            .into_any_element()
    } else if let MentionKind::Bot(Some(character)) = item.kind {
        div()
            .debug_selector(move || format!("composer-mention-bot-char-{index}"))
            .flex_none()
            .child(
                TeamCharacterMark::new(character.shape, item.label.clone())
                    .id(format!("composer-mention-bot-char-{index}"))
                    .size(SIZE_ICON_SM)
                    .state(character.state),
            )
            .into_any_element()
    } else if item.kind == MentionKind::File {
        div()
            .debug_selector(move || format!("composer-mention-file-icon-{index}"))
            .flex_none()
            .child(file_icon::file_glyph(&item.label, p))
            .into_any_element()
    } else if item.kind == MentionKind::Folder {
        div()
            .debug_selector(move || format!("composer-mention-folder-icon-{index}"))
            .flex_none()
            .child(
                Icon::new(IconName::Folder)
                    .size(IconSize::Small)
                    .color(p.text.secondary),
            )
            .into_any_element()
    } else {
        let (icon, icon_color) = mention_kind_icon(item.kind, p);
        Icon::new(icon)
            .size(IconSize::Small)
            .color(icon_color)
            .into_any_element()
    };
    let pick = composer.clone();
    let hover_bg = fills.hover;
    let mut row = div()
        .id(("composer-mention-row", index))
        .debug_selector(move || format!("composer-mention-row-{index}"))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(SPACE_2))
        .px(px(SPACE_2))
        .py(px(SPACE_1))
        .rounded(px(mention_menu_row_radius()))
        .cursor_pointer()
        .on_click(move |_, window, cx| {
            pick.update(cx, |this, cx| {
                this.pick_mention(index, cx);
                this.focus(window, cx);
            });
        });
    row = if active {
        row.bg(fills.selected)
    } else {
        row.hover(move |style| style.bg(hover_bg))
    };
    row.child(leading)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_style(TYPE_LABEL)
                        .text_color(p.text.primary)
                        .child(item.label.clone()),
                )
                .when_some(item.detail.clone(), |col, detail| {
                    col.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.tertiary)
                            .child(detail),
                    )
                }),
        )
        .child(Badge::tag(item.kind.label()).tone(mention_kind_tone(item.kind)))
        .into_any_element()
}

/// The send-failed row (A117): the message clamps at three lines with an ellipsis, as Banner clamps its message. Its full
/// text is in a tooltip and in the row's label. Retry stays at the trailing edge of the first line; when the row is too
/// narrow, the actions drop under the message, aligned after the icon, and the message keeps at least half the row.
pub(super) fn error_row(
    composer: &Entity<Composer>,
    reason: &SharedString,
    action: Option<&SharedString>,
    cx: &App,
) -> impl IntoElement {
    let p = cx.theme().palette;
    let full = SharedString::from(format!("Message not sent: {reason}"));
    let action_composer = composer.clone();
    let retry_composer = composer.clone();
    div()
        .id("composer-error")
        .debug_selector(|| "composer-error".into())
        .role(Role::Alert)
        .aria_label(full.clone())
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(SPACE_2))
        .text_style(TYPE_BODY_SM)
        .text_color(p.status.danger_fg)
        .child(
            div()
                .flex()
                .flex_1()
                .min_w(relative(0.5))
                .items_start()
                .gap(px(SPACE_1))
                .child(
                    div().flex_none().child(
                        Icon::new(IconName::OctagonAlert)
                            .size(IconSize::XSmall)
                            .color(p.status.danger_fg),
                    ),
                )
                .child(
                    div()
                        .id("composer-error-message")
                        .flex_1()
                        .min_w_0()
                        .debug_selector(|| "composer-error-text".into())
                        .line_clamp(3)
                        // line_clamp alone cuts the text with no ellipsis.
                        .text_ellipsis()
                        .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
                        .tooltip(tooltip_view(Tooltip::new(full.clone())))
                        .child(full.clone()),
                ),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(SPACE_2))
                .pl(px(SIZE_ICON_XS + SPACE_1))
                .when_some(action.cloned(), |row, label| {
                    let action = action_composer.clone();
                    row.child(
                        div()
                            .debug_selector(|| "composer-error-action".into())
                            .child(
                                Button::new("composer-error-action", label)
                                    .variant(ButtonVariant::Secondary)
                                    .size(ButtonSize::Compact)
                                    .on_click(move |_, cx| {
                                        action.update(cx, |_, cx| {
                                            cx.emit(ComposerEvent::ErrorAction)
                                        });
                                    }),
                            ),
                    )
                })
                .child(
                    Button::new("composer-retry", "Retry")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Compact)
                        .on_click(move |_, cx| {
                            retry_composer.update(cx, |_, cx| cx.emit(ComposerEvent::RetrySend));
                        }),
                ),
        )
}

/// The composer's top corner radius: square under a placement card that joins its top edge.
/// The microphone of the bottom row: disabled with its reason while voice input is not there yet.
fn microphone(
    reason: Option<SharedString>,
    on_dictate: impl Fn(&mut Window, &mut App) + 'static,
) -> IconButton {
    let mic =
        IconButton::new("composer-dictate", IconName::Mic, "Dictate").size(ButtonSize::Default);
    match reason {
        Some(reason) => mic.disabled(true).disabled_reason(reason),
        None => mic.on_click(on_dictate),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::a11y::probe::{reported, root};
    use gpui::{RenderOnce, TestAppContext};

    #[gpui::test]
    fn a_microphone_without_voice_input_is_disabled_and_gives_its_reason(cx: &mut TestAppContext) {
        let node = root(cx, |window, cx| {
            let mic = microphone(Some("Voice input comes later.".into()), |_, _| {});
            reported(mic.render(window, cx))
        })
        .expect("reported");
        assert!(node.is_disabled());
        assert_eq!(node.description(), Some("Voice input comes later."));
    }
}
