//! The usage ring of the Activity rail and its popover (D-SH-15, A102). Hovering a ring opens its popover after the tooltip
//! delay, a click or a key pins it open, and the body draws each reported window as a bar in the states of UsageRing.md.

use std::time::Duration;

use gpui::{
    AnyElement, App, Context, Div, FocusHandle, IntoElement, KeyDownEvent, ParentElement, Role,
    SharedString, Styled, WeakEntity, div, prelude::*, px,
};
use massorca_protocol::methods::usage::UsageParams;
use massorca_ui::components::agent_icon::{AgentIcon, AgentIconSize, AgentKind};
use massorca_ui::components::button::ButtonSize;
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::components::popover::{Popover, PopoverPlacement, PopoverVariant, PopoverWidth};
use massorca_ui::components::progress::Spinner;
use massorca_ui::components::skeleton::{LineWidth, Skeleton};
use massorca_ui::components::tooltip::TooltipTrigger;
use massorca_ui::components::usage_ring::{
    UsageReading, UsageRing, UsageSlot, arc_color, gateway_usage_name, tokens_only_name, usage_bar,
    usage_level, usage_name,
};
use massorca_ui::icon::{Icon, IconSize};
use massorca_ui::style::FocusRing;
use massorca_ui::tokens::{
    DURATION_BASE, DURATION_TOOLTIP_DELAY, Palette, RADIUS_MD, SIZE_RAIL_BUTTON, SIZE_USAGE_RING,
    SPACE_1, SPACE_2, SPACE_3, TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION,
};
use massorca_ui::{IconName, TextStyled, Theme};

use super::{Shell, change};
use crate::model::settings_sections::SettingsSection;
use crate::model::shell::{UsageModel, UsageStatus, UsageWindowLine};
use crate::model::shell_state::ShellModel;

/// The most bars a popover draws; the rest are counted on one line (A102).
const MAX_BARS: usize = 4;
/// The label and reset lines of a loading window, in px (A103). Its bar fills the window's width.
const LOADING_LABEL_WIDTH: f32 = 96.0;
const LOADING_RESET_WIDTH: f32 = 120.0;
/// How far the ring's top edge sits below its item's: the 32 px ring is centred in the 36 px item (A102).
const RING_TOP_INSET: f32 = (SIZE_RAIL_BUTTON - SIZE_USAGE_RING) / 2.0;
/// The refresh button's name and tooltip (A104).
const REFRESH_LABEL: &str = "Refresh usage";
/// The footer's reading while a refresh runs over a shown reading (A104).
const CHECKING_LABEL: &str = "Checking…";
/// The refresh button's tooltip while the agent's CLI refreshes the sign-in: the button is disabled (A114).
const SIGN_IN_REFRESHING_LABEL: &str = "Refreshing sign-in";
/// The note under a list whose windows all count tokens only: their limits were not reported (A106).
const TOKENS_ONLY_NOTE: &str = "Limits were not reported, so only token counts show.";

/// Whether a ring's popover is open, and how: opened by hover (it closes when the pointer leaves both the ring and the
/// popover), or pinned by a click or a key (it stays until a second click, a click outside or Escape).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UsagePopoverState {
    Closed,
    Hover,
    Pinned,
}

/// The state of the ring's popover as the shell holds it.
pub(super) fn usage_popover_state(model: &ShellModel, position: usize) -> UsagePopoverState {
    if model.usage_popover() != Some(position) {
        UsagePopoverState::Closed
    } else if model.usage_pinned() {
        UsagePopoverState::Pinned
    } else {
        UsagePopoverState::Hover
    }
}

/// Where a ring's focus lives: the ring itself, the refresh button and the link at the foot of its popover, and whether the
/// ring holds the tab stop.
pub(super) struct RingFocus<'a> {
    pub(super) ring: &'a FocusHandle,
    pub(super) refresh: &'a FocusHandle,
    pub(super) link: &'a FocusHandle,
    pub(super) tab_stop: bool,
}

/// One provider's usage ring, in a focusable 36 px item (D-SH-15, A102). Hovering it opens its popover after the tooltip
/// delay without moving focus; a click, Enter or Space pins the popover open. Escape closes it and returns focus to the
/// ring, a click outside closes it, and Tab out of the popover closes it.
pub(super) fn usage_ring(
    usage: &UsageModel,
    position: usize,
    popover: UsagePopoverState,
    refreshing: bool,
    focus: RingFocus<'_>,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let kind = super::rail::agent_kind(usage.agent);
    let reading = usage_reading(usage.status);
    let resets = (!usage.resets_in.is_empty()).then_some(usage.resets_in.as_str());
    let name = match (
        reading,
        usage.ring_tokens.as_deref(),
        usage.ring_model.as_deref(),
    ) {
        (UsageReading::TokensOnly, Some(tokens), _) => tokens_only_name(kind.label(), tokens),
        (UsageReading::Percent(percent), _, Some(model)) => {
            gateway_usage_name(kind.label(), model, percent, usage.ring_reset.as_deref())
        }
        _ => usage_name(kind.label(), reading, resets, None),
    };
    let mut ring = UsageRing::new(kind, reading);
    if let Some(tokens) = usage.ring_tokens.as_deref() {
        ring = ring.tokens(tokens.to_owned());
    }
    if let Some(model) = usage.ring_model.as_deref() {
        ring = ring.headline(model.to_owned(), usage.ring_reset.clone());
    }
    if let Some(inner) = usage.ring_inner {
        ring = ring.inner(f32::from(inner));
    }
    if let Some(resets) = resets {
        ring = ring.resets_in(resets.to_owned());
    }
    if let Some(slot) = UsageSlot::new(usage.slot) {
        ring = ring.slot(slot);
    }
    let press = shell.clone();
    let key_press = shell.clone();
    let hover = shell.clone();
    let hover_later = shell.clone();
    let link = focus.link.clone();
    // A tracked handle ignores the element's own tab_stop, so the stop is set on the handle (main's rail does the same).
    let ring_focus = focus.ring.clone().tab_stop(focus.tab_stop);
    let mut trigger = div()
        .id(SharedString::from(format!("rail-usage-{position}")))
        .debug_selector(move || format!("rail-usage-{position}"))
        .group("rail-item")
        .track_focus(&ring_focus)
        .focus_ring(theme)
        .role(Role::Button)
        .aria_label(name)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(SIZE_RAIL_BUTTON))
        .rounded(px(RADIUS_MD))
        .cursor_pointer()
        .on_hover(move |hovered: &bool, _, cx| {
            let hovered = *hovered;
            change(&hover, cx, move |shell| {
                shell.model.hover_usage_ring(position, hovered)
            });
            let later = hover_later.clone();
            if hovered {
                after_delay(later, DURATION_TOOLTIP_DELAY, cx, move |shell| {
                    shell.model.usage_hover_opens(position)
                });
            } else {
                after_delay(later, DURATION_BASE, cx, move |shell| {
                    shell.model.usage_hover_closes(position)
                });
            }
        })
        .on_click(move |_, _, cx| {
            change(&press, cx, move |shell| {
                shell.model.toggle_usage_popover(position)
            });
        })
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                change(&key_press, cx, move |shell| {
                    shell.model.pin_usage_popover(position)
                });
                let link = link.clone();
                window.on_next_frame(move |window, cx| window.focus(&link, cx));
                cx.stop_propagation();
            }
        })
        .child(ring);
    trigger = if popover == UsagePopoverState::Pinned {
        trigger.bg(theme.palette.fill.selected_frame)
    } else {
        trigger
            .hover(|style| style.bg(theme.palette.fill.hover_frame))
            .active(|style| style.bg(theme.palette.fill.pressed_frame))
    };
    let dismiss = shell.clone();
    let panel = shell.clone();
    let panel_later = shell.clone();
    Popover::new(("usage-popover", position), trigger)
        .open(popover != UsagePopoverState::Closed)
        .variant(PopoverVariant::Info)
        .width(PopoverWidth::Small)
        .placement(PopoverPlacement::Right)
        .top_inset(RING_TOP_INSET)
        .trigger_focus(focus.ring.clone())
        .on_dismiss(move |_, cx| change(&dismiss, cx, |shell| shell.model.close_usage_popover()))
        .on_panel_hover(move |hovered, _, cx| {
            change(&panel, cx, move |shell| {
                shell.model.hover_usage_panel(hovered)
            });
            if !hovered {
                let later = panel_later.clone();
                after_delay(later, DURATION_BASE, cx, move |shell| {
                    shell.model.usage_hover_closes(position)
                });
            }
        })
        .child(usage_popover_body(
            usage,
            position,
            refreshing,
            shell,
            focus.refresh,
            focus.link,
            theme,
        ))
        .into_any_element()
}

/// Applies `apply` to the shell after `delay`, and repaints it when `apply` changed the popover (A102's open and close
/// delays).
fn after_delay(
    shell: WeakEntity<Shell>,
    delay: Duration,
    cx: &mut App,
    apply: impl FnOnce(&mut Shell) -> bool + 'static,
) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(delay).await;
        let _ = shell.update(cx, |shell, cx| {
            if apply(shell) {
                cx.notify();
            }
        });
    })
    .detach();
}

/// The popover's content, top to bottom (A102, A103): the header, the state's body, the extras, then the footer. Only what
/// the service reports is drawn.
fn usage_popover_body(
    usage: &UsageModel,
    position: usize,
    refreshing: bool,
    shell: &WeakEntity<Shell>,
    refresh_focus: &FocusHandle,
    link: &FocusHandle,
    theme: &Theme,
) -> impl IntoElement {
    let kind = super::rail::agent_kind(usage.agent);
    let palette = theme.palette;
    let body = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .child(popover_header(
            kind,
            usage.plan.as_deref(),
            usage.is_host_row(),
            theme,
        ))
        .children(status_body(usage, position, kind, &palette, theme))
        .children(extras_section(usage, &palette, theme));
    // Signed out hides the refresh (A104).
    let refresh = (usage.status != UsageStatus::SignedOut)
        .then(|| refresh_button(usage, position, refreshing, shell, refresh_focus));
    let checked = checked_text(usage.status, &usage.read_text);
    body.child(popover_footer(
        footer_reading(checked, refreshing),
        refresh,
        footer_link_label(usage.status),
        position,
        link,
        shell,
        theme,
    ))
}

/// The body under the header, by the reading's state (A102, A103): the windows, a line of text, the loading blocks or the
/// error row, where a kept error shows its windows above its row.
fn status_body(
    usage: &UsageModel,
    position: usize,
    kind: AgentKind,
    palette: &Palette,
    theme: &Theme,
) -> Vec<AnyElement> {
    match usage.status {
        UsageStatus::Loading => vec![loading_blocks()],
        UsageStatus::NotReported => {
            let text = format!(
                "Usage not reported. {} did not return any usage window for this account.",
                kind.label()
            );
            vec![usage_text(text, theme).into_any_element()]
        }
        UsageStatus::UpdateRequired => {
            vec![usage_text(update_required_text(kind.label()), theme).into_any_element()]
        }
        UsageStatus::KeyRefused => {
            let text = "The gateway refused the API key, so usage can't be read.".to_owned();
            vec![usage_text(text, theme).into_any_element()]
        }
        UsageStatus::Unavailable | UsageStatus::NeedsNewerService => {
            vec![usage_text("Usage unavailable".to_owned(), theme).into_any_element()]
        }
        UsageStatus::SignedOut => {
            let text = format!(
                "Signed out. Sign in to {} on This PC to see usage.",
                kind.label()
            );
            vec![usage_text(text, theme).into_any_element()]
        }
        UsageStatus::Failed { .. } if usage.windows.is_empty() => {
            vec![error_row(false, theme).into_any_element()]
        }
        UsageStatus::Failed { .. } => {
            let mut blocks = windows_section(usage, position, palette, theme);
            blocks.push(error_row(true, theme).into_any_element());
            blocks
        }
        UsageStatus::Refreshing { .. } if usage.windows.is_empty() => {
            vec![refreshing_row(false, theme).into_any_element()]
        }
        UsageStatus::Refreshing { .. } => {
            let mut blocks = windows_section(usage, position, palette, theme);
            blocks.push(refreshing_row(true, theme).into_any_element());
            blocks
        }
        UsageStatus::Percent(_) | UsageStatus::TokensOnly => {
            windows_section(usage, position, palette, theme)
        }
    }
}

/// The window blocks in the order A102 gives, at most `MAX_BARS` of them. The rest are counted on one line, and a list whose
/// windows all count tokens ends with its note (A106).
fn windows_section(
    usage: &UsageModel,
    position: usize,
    palette: &Palette,
    theme: &Theme,
) -> Vec<AnyElement> {
    let slot = UsageSlot::new(usage.slot).unwrap_or_default();
    let shown = &usage.windows[..usage.windows.len().min(MAX_BARS)];
    let mut blocks: Vec<AnyElement> = shown
        .iter()
        .enumerate()
        .map(|(index, line)| window_block(line, position, index, slot, palette, theme))
        .collect();
    if all_token_only(shown) {
        blocks.push(caption(TOKENS_ONLY_NOTE.to_owned(), theme).into_any_element());
    }
    let more = usage.windows.len().saturating_sub(MAX_BARS);
    if more > 0 {
        let more_caption = caption(format!("{more} more on the usage page"), theme)
            .debug_selector(|| "usage-more".to_owned());
        blocks.push(more_caption.into_any_element());
    }
    blocks
}

/// One window (A102): its label and its value at the trailing edge, the bar when a percentage is left, and the reset time.
fn window_block(
    line: &UsageWindowLine,
    position: usize,
    index: usize,
    slot: UsageSlot,
    palette: &Palette,
    theme: &Theme,
) -> AnyElement {
    let top = div()
        .h(px(20.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(SPACE_2))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_style(TYPE_BODY_SM)
                .text_color(theme.palette.text.secondary)
                .child(line.title.clone()),
        )
        .child(window_value(line, theme));
    let mut block = div()
        .id(SharedString::from(format!(
            "usage-window-{position}-{index}"
        )))
        .debug_selector(move || format!("usage-window-{position}-{index}"))
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(top);
    if let Some(left) = line.left {
        let fill = arc_color(usage_level(f32::from(left)), slot, palette);
        let border = if line.reached {
            palette.usage.ring_limit
        } else {
            palette.border.subtle
        };
        block = block.child(usage_bar(f32::from(left), fill, border, palette));
    }
    if !line.resets.is_empty() {
        block = block.child(caption(line.resets.clone(), theme));
    }
    if counts_only_tokens(line) {
        block = block.role(Role::Group).aria_label(tokens_block_name(line));
    }
    block.into_any_element()
}

/// A window's value at its trailing edge: what is left, "Limit reached" in the danger colour, or its tokens (A106).
fn window_value(line: &UsageWindowLine, theme: &Theme) -> Div {
    let colour = if line.reached {
        theme.palette.status.danger_fg
    } else {
        theme.palette.text.primary
    };
    div()
        .flex_none()
        .text_style(TYPE_BODY_STRONG)
        .tabular_figures()
        .text_color(colour)
        .child(line.value.clone())
}

/// The extras below a subtle line, after the windows (A102): the extra usage, with its bar when a spend limit is known, and
/// the reset credits. They never take the slot or the warning colours.
fn extras_section(usage: &UsageModel, palette: &Palette, theme: &Theme) -> Option<AnyElement> {
    if usage.extra.is_none() && usage.reset_credits.is_none() {
        return None;
    }
    let mut section = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .pt(px(SPACE_2))
        .border_t_1()
        .border_color(palette.border.subtle);
    if let Some(extra) = &usage.extra {
        section = section.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(theme.palette.text.secondary)
                        .child("Extra usage"),
                )
                .child(
                    div()
                        .flex_none()
                        .text_style(TYPE_CAPTION)
                        .tabular_figures()
                        .text_color(theme.palette.text.primary)
                        .child(extra.amount.clone()),
                ),
        );
        if let Some(fraction) = extra.fraction {
            section = section.child(usage_bar(
                fraction * 100.0,
                palette.text.secondary,
                palette.border.subtle,
                palette,
            ));
        }
    }
    if let Some(credits) = usage.reset_credits {
        section = section.child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(theme.palette.text.secondary)
                .child(reset_credits_text(credits)),
        );
    }
    Some(section.into_any_element())
}

/// The reset credits line: "1 reset credit available", or "2 reset credits available" (A102).
fn reset_credits_text(credits: u32) -> String {
    if credits == 1 {
        "1 reset credit available".to_owned()
    } else {
        format!("{credits} reset credits available")
    }
}

/// The footer's age of the reading: a successful read, or a kept error's last good read. Loading, unavailable, signed out
/// and an error that dropped its values show none (A103).
fn checked_text(status: UsageStatus, read_text: &str) -> Option<String> {
    let read = match status {
        UsageStatus::Percent(_)
        | UsageStatus::TokensOnly
        | UsageStatus::NotReported
        | UsageStatus::Failed { .. }
        | UsageStatus::Refreshing { .. }
        | UsageStatus::UpdateRequired
        | UsageStatus::KeyRefused => read_text,
        UsageStatus::Loading
        | UsageStatus::Unavailable
        | UsageStatus::NeedsNewerService
        | UsageStatus::SignedOut => "",
    };
    (!read.is_empty()).then(|| format!("Checked {read}"))
}

/// The error row's words: it shows the last value only when it keeps one (A103).
fn error_text(showing_last: bool) -> &'static str {
    if showing_last {
        "Could not read usage. Showing the last value."
    } else {
        "Could not read usage."
    }
}

/// Whether a window counts tokens and no percentage: its value is not "Not reported" (A106).
fn counts_only_tokens(line: &UsageWindowLine) -> bool {
    line.left.is_none() && line.value != crate::model::shell::WINDOW_NOT_REPORTED
}

/// The accessible name of a tokens-only window: its title, its counts, and that its limit is not reported (A106).
fn tokens_block_name(line: &UsageWindowLine) -> String {
    format!("{} {}, limit not reported", line.title, line.value)
}

/// Whether every window in the list counts tokens only, so the popover says that limits were not reported (A106).
fn all_token_only(lines: &[UsageWindowLine]) -> bool {
    !lines.is_empty() && lines.iter().all(counts_only_tokens)
}

/// Two skeleton windows while the reading is pending: a 96 px label line, a full-width bar and a 120 px reset line each, as a real window has (A103).
fn loading_blocks() -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .children((0..2_usize).map(|index| {
            div()
                .debug_selector(move || format!("usage-loading-{index}"))
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .debug_selector(move || format!("usage-loading-{index}-label"))
                        .w(px(LOADING_LABEL_WIDTH))
                        .child(Skeleton::line(LineWidth::Full)),
                )
                .child(
                    div()
                        .debug_selector(move || format!("usage-loading-{index}-bar"))
                        .child(Skeleton::line(LineWidth::Full)),
                )
                .child(
                    div()
                        .debug_selector(move || format!("usage-loading-{index}-reset"))
                        .w(px(LOADING_RESET_WIDTH))
                        .child(Skeleton::line(LineWidth::Full)),
                )
        }))
        .into_any_element()
}

/// The popover's title (A102): "{agent} usage", with "on This computer" after it for a host-level row (A116, A120). Keyed on
/// the reserved account id, so every kind gets the same title.
fn usage_title(label: &str, host_row: bool) -> String {
    if host_row {
        format!("{label} usage on This computer")
    } else {
        format!("{label} usage")
    }
}

/// The header, one row of 20 px: the agent's mark at 16 px, the title, and, when the provider reports one, the plan at the
/// trailing edge (A102).
fn popover_header(
    kind: AgentKind,
    plan: Option<&str>,
    host_row: bool,
    theme: &Theme,
) -> impl IntoElement {
    div()
        .h(px(20.))
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .child(AgentIcon::new(kind).size(AgentIconSize::Small))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_style(TYPE_BODY_STRONG)
                .text_color(theme.palette.text.primary)
                .child(usage_title(kind.label(), host_row)),
        )
        .children(plan.map(|plan| {
            div()
                .flex_none()
                .text_style(TYPE_CAPTION)
                .text_color(theme.palette.text.secondary)
                .child(plan.to_owned())
        }))
}

/// The error row (A102, A103): an octagon-alert glyph at 12 px and the caveat, in the danger text colour.
fn error_row(showing_last: bool, theme: &Theme) -> impl IntoElement {
    div()
        .flex()
        .items_start()
        .gap(px(SPACE_1))
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.status.danger_fg)
        .child(
            Icon::new(IconName::OctagonAlert)
                .size(IconSize::XSmall)
                .color(theme.palette.status.danger_fg),
        )
        .child(div().flex_1().min_w_0().child(error_text(showing_last)))
}

/// The update-required copy (A118): this version of the agent cannot report usage, so the person updates the agent.
fn update_required_text(agent: &str) -> String {
    format!("This version of {agent} can't report usage. Update {agent} to read it.")
}

/// The refreshing row's words: the last value is kept under them, or it is gone (A114).
fn refreshing_text(showing_last: bool) -> &'static str {
    if showing_last {
        "Refreshing sign-in. Showing the last value."
    } else {
        "Refreshing sign-in."
    }
}

/// The refreshing row (A114): a 12 px spinner arc and the words, in `body-sm` `text.secondary`.
fn refreshing_row(showing_last: bool, theme: &Theme) -> impl IntoElement {
    div()
        .flex()
        .items_start()
        .gap(px(SPACE_1))
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.text.secondary)
        .child(
            Spinner::new()
                .size(IconSize::XSmall)
                .color(theme.palette.text.secondary),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(refreshing_text(showing_last)),
        )
}

/// The footer link: the accounts when the sign-in is gone, else the usage page (A116). Both open Settings at Agents, where
/// the accounts are: no usage page exists yet (D-AC-06).
fn footer_link_label(status: UsageStatus) -> &'static str {
    if status == UsageStatus::SignedOut {
        "Open accounts"
    } else {
        "Open usage page"
    }
}

/// The footer (A102, A104): the age of the reading and the refresh button at the start, and the link at the trailing edge.
/// The link can take focus, and Tab out of it closes the popover.
fn popover_footer(
    reading: Option<String>,
    refresh: Option<impl IntoElement>,
    link_label: &'static str,
    position: usize,
    link: &FocusHandle,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> impl IntoElement {
    let leave = shell.clone();
    let accounts = shell.clone();
    let link_focus = link.clone().tab_stop(true);
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(SPACE_2))
        .pt(px(SPACE_2))
        .border_t_1()
        .border_color(theme.palette.border.subtle)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(SPACE_1))
                .min_w_0()
                .children(reading.map(|reading| {
                    div()
                        .min_w_0()
                        .truncate()
                        .text_style(TYPE_CAPTION)
                        .text_color(theme.palette.text.tertiary)
                        .child(reading)
                }))
                .children(refresh),
        )
        .child(
            div()
                .id(SharedString::from(format!("usage-link-{position}")))
                .debug_selector(|| "usage-link".to_owned())
                .track_focus(&link_focus)
                .flex_none()
                .text_style(TYPE_BODY_SM)
                .text_color(theme.palette.accent.fg)
                .cursor_pointer()
                .on_key_down(move |event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "tab" {
                        change(&leave, cx, |shell| shell.model.close_usage_popover());
                    }
                })
                .on_click(move |_, _, cx| {
                    let _ = accounts.update(cx, |shell, cx| {
                        shell.model.close_usage_popover();
                        shell.open_settings(SettingsSection::Agents, cx);
                    });
                })
                .child(link_label),
        )
}

/// The refresh button after the reading (A104): a compact icon button, loading and disabled while the first reading loads,
/// a refresh runs, or the ring names no account, with its name as the tooltip.
fn refresh_button(
    usage: &UsageModel,
    position: usize,
    refreshing: bool,
    shell: &WeakEntity<Shell>,
    focus: &FocusHandle,
) -> impl IntoElement {
    let params = usage.refresh_params();
    let state = refresh_button_state(params.as_ref(), usage.status, refreshing);
    let busy = state == RefreshButtonState::Busy;
    let disabled = state != RefreshButtonState::Enabled;
    let tooltip = match state {
        RefreshButtonState::SignInRefreshing => SIGN_IN_REFRESHING_LABEL,
        RefreshButtonState::Enabled | RefreshButtonState::Busy => REFRESH_LABEL,
    };
    let shell = shell.clone();
    let button = IconButton::new(
        SharedString::from(format!("usage-refresh-{position}")),
        IconName::RotateCw,
        REFRESH_LABEL,
    )
    .size(ButtonSize::Compact)
    .focus_handle(focus.clone())
    .loading(busy)
    .disabled(disabled)
    .on_click(move |_, cx| {
        let params = params.clone();
        let _ = shell.update(cx, |shell, cx| shell.refresh_usage(params, cx));
    });
    TooltipTrigger::new(
        SharedString::from(format!("usage-refresh-tip-{position}")),
        tooltip,
        button,
    )
}

/// Whether a ring's refresh button is busy: while its first reading loads, and while a refresh runs (A104).
fn refresh_busy(status: UsageStatus, refreshing: bool) -> bool {
    refreshing || status == UsageStatus::Loading
}

/// Whether a ring's refresh button can be pressed, or is busy and disabled (A104).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RefreshButtonState {
    Enabled,
    Busy,
    /// A sign-in the agent's CLI is refreshing: disabled with its normal icon, not the loading state (A114).
    SignInRefreshing,
}

/// A ring refreshes only the account it reads, so a ring that names none is busy: a refresh never reads every account of a kind.
fn refresh_button_state(
    params: Option<&UsageParams>,
    status: UsageStatus,
    refreshing: bool,
) -> RefreshButtonState {
    if !refreshing && matches!(status, UsageStatus::Refreshing { .. }) {
        return RefreshButtonState::SignInRefreshing;
    }
    let names_account = params.is_some_and(|params| params.account.is_some());
    if names_account && !refresh_busy(status, refreshing) {
        RefreshButtonState::Enabled
    } else {
        RefreshButtonState::Busy
    }
}

/// The footer's reading: the age, or "Checking…" in its place while a refresh runs over a shown age (A104).
fn footer_reading(checked: Option<String>, refreshing: bool) -> Option<String> {
    match checked {
        Some(_) if refreshing => Some(CHECKING_LABEL.to_owned()),
        checked => checked,
    }
}

impl Shell {
    /// Asks the service to read the params' accounts again. A ring that names nothing asks for nothing, so a refresh never
    /// reads every account. The ring stays busy until the service answers, and the store takes the readings the answer
    /// carries (A104).
    pub(super) fn refresh_usage(&mut self, params: Option<UsageParams>, cx: &mut Context<Self>) {
        let Some(params) = params else {
            return;
        };
        let Some(service) = self.service.clone() else {
            return;
        };
        self.model.start_usage_refresh(params.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let _ = service.usage_refresh(params.clone()).await;
            let _ = this.update(cx, |shell, cx| {
                shell.model.finish_usage_refresh(&params);
                cx.notify();
            });
        })
        .detach();
    }
}

/// A line of body text in `body-sm` `text.secondary`.
fn usage_text(text: String, theme: &Theme) -> impl IntoElement {
    div()
        .id("usage-headline")
        .debug_selector(|| "usage-headline".to_owned())
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.text.secondary)
        .child(text)
}

/// A caption in `caption` `text.tertiary`.
fn caption(text: String, theme: &Theme) -> Div {
    div()
        .text_style(TYPE_CAPTION)
        .text_color(theme.palette.text.tertiary)
        .child(text)
}

/// The ring's reading for the status: a percentage draws its arc; the others draw none.
fn usage_reading(status: UsageStatus) -> UsageReading {
    match status {
        UsageStatus::Percent(left) => UsageReading::Percent(f32::from(left)),
        UsageStatus::TokensOnly => UsageReading::TokensOnly,
        UsageStatus::Loading => UsageReading::Loading,
        UsageStatus::NotReported => UsageReading::NotReported,
        UsageStatus::Unavailable | UsageStatus::NeedsNewerService => UsageReading::Unavailable,
        UsageStatus::KeyRefused => UsageReading::KeyRefused,
        UsageStatus::SignedOut => UsageReading::SignedOut,
        UsageStatus::Failed { last } => UsageReading::Failed {
            last: last.map(f32::from),
        },
        UsageStatus::UpdateRequired => UsageReading::UpdateRequired,
        UsageStatus::Refreshing { last } => UsageReading::Refreshing {
            last: last.map(f32::from),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refresh_button_is_busy_while_the_first_reading_loads_or_a_refresh_runs() {
        assert!(refresh_busy(UsageStatus::Loading, false));
        assert!(refresh_busy(UsageStatus::Percent(40), true));
        assert!(!refresh_busy(UsageStatus::Percent(40), false));
        assert!(!refresh_busy(UsageStatus::Failed { last: None }, false));
    }

    #[test]
    fn a_ring_without_an_account_has_a_busy_refresh_button() {
        assert_eq!(
            refresh_button_state(None, UsageStatus::Percent(40), false),
            RefreshButtonState::Busy
        );
    }

    #[test]
    fn a_ring_with_an_account_has_an_enabled_refresh_button() {
        let account = UsageParams {
            kind: Some("claude".into()),
            account: Some("a-1".into()),
        };
        assert_eq!(
            refresh_button_state(Some(&account), UsageStatus::Percent(40), false),
            RefreshButtonState::Enabled
        );
    }

    #[test]
    fn a_loading_reading_keeps_the_refresh_button_busy() {
        let account = UsageParams {
            kind: Some("claude".into()),
            account: Some("a-1".into()),
        };
        assert_eq!(
            refresh_button_state(Some(&account), UsageStatus::Loading, false),
            RefreshButtonState::Busy
        );
    }

    #[test]
    fn a_kind_only_refresh_is_never_offered_by_a_ring() {
        let kind_only = UsageParams {
            kind: Some("codex".into()),
            account: None,
        };
        assert_eq!(
            refresh_button_state(Some(&kind_only), UsageStatus::Percent(40), false),
            RefreshButtonState::Busy
        );
    }

    #[test]
    fn the_footer_reads_checking_in_place_of_the_age_while_a_shown_reading_refreshes() {
        assert_eq!(
            footer_reading(Some("Checked 3 min ago".into()), true),
            Some("Checking…".into())
        );
        assert_eq!(
            footer_reading(Some("Checked 3 min ago".into()), false),
            Some("Checked 3 min ago".into())
        );
        assert_eq!(footer_reading(None, true), None);
    }

    #[test]
    fn the_checked_line_shows_the_age_of_the_windows_it_reads() {
        assert_eq!(
            checked_text(UsageStatus::Percent(38), "3 min ago"),
            Some("Checked 3 min ago".into())
        );
        assert_eq!(
            checked_text(UsageStatus::TokensOnly, "1 min ago"),
            Some("Checked 1 min ago".into())
        );
        assert_eq!(
            checked_text(UsageStatus::NotReported, "3 min ago"),
            Some("Checked 3 min ago".into())
        );
        assert_eq!(
            checked_text(UsageStatus::Failed { last: Some(38) }, "12 min ago"),
            Some("Checked 12 min ago".into())
        );
        assert_eq!(checked_text(UsageStatus::Failed { last: None }, ""), None);
        assert_eq!(checked_text(UsageStatus::Loading, "3 min ago"), None);
        assert_eq!(checked_text(UsageStatus::Percent(38), ""), None);
    }

    #[test]
    fn an_error_says_it_shows_the_last_value_only_when_it_keeps_one() {
        assert_eq!(
            error_text(true),
            "Could not read usage. Showing the last value."
        );
        assert_eq!(error_text(false), "Could not read usage.");
    }

    #[test]
    fn the_tokens_only_note_shows_when_every_shown_window_is_tokens_only() {
        let tokens = UsageWindowLine {
            title: "Weekly window".into(),
            value: "297k tokens".into(),
            resets: String::new(),
            left: None,
            reached: false,
        };
        let limit = UsageWindowLine {
            value: "38% left".into(),
            left: Some(38),
            ..tokens.clone()
        };
        assert!(all_token_only(std::slice::from_ref(&tokens)));
        assert!(!all_token_only(&[tokens, limit]));
        assert!(!all_token_only(&[]));
    }

    #[test]
    fn reset_credits_read_as_a_count() {
        assert_eq!(reset_credits_text(1), "1 reset credit available");
        assert_eq!(reset_credits_text(2), "2 reset credits available");
        assert_eq!(reset_credits_text(0), "0 reset credits available");
    }

    #[test]
    fn a_kept_error_draws_its_last_arc_and_a_token_only_ring_has_no_value() {
        assert_eq!(
            usage_reading(UsageStatus::Failed { last: Some(38) }),
            UsageReading::Failed { last: Some(38.0) }
        );
        assert_eq!(
            usage_reading(UsageStatus::Percent(0)),
            UsageReading::Percent(0.0)
        );
        assert_eq!(
            usage_reading(UsageStatus::TokensOnly),
            UsageReading::TokensOnly
        );
    }

    #[test]
    fn a_window_that_reports_nothing_does_not_make_the_list_token_only() {
        let nothing = UsageWindowLine {
            title: "Weekly window".into(),
            value: "Not reported".into(),
            resets: String::new(),
            left: None,
            reached: false,
        };
        assert!(!all_token_only(&[nothing]));
    }

    #[test]
    fn a_tokens_only_block_is_named_with_its_counts_and_that_its_limit_is_not_reported() {
        let weekly = UsageWindowLine {
            title: "Weekly window".into(),
            value: "297k tokens".into(),
            resets: String::new(),
            left: None,
            reached: false,
        };
        assert_eq!(
            tokens_block_name(&weekly),
            "Weekly window 297k tokens, limit not reported"
        );
    }

    #[test]
    fn the_refresh_button_is_disabled_with_its_normal_icon_while_the_sign_in_refreshes() {
        let account = UsageParams {
            kind: Some("claude".into()),
            account: Some("a-1".into()),
        };
        let refreshing = UsageStatus::Refreshing { last: Some(38) };
        assert_eq!(
            refresh_button_state(Some(&account), refreshing, false),
            RefreshButtonState::SignInRefreshing
        );
        assert_eq!(
            refresh_button_state(Some(&account), refreshing, true),
            RefreshButtonState::Busy,
            "a refresh the person started shows the loading state"
        );
    }

    #[test]
    fn a_refreshing_sign_in_reads_its_row_with_or_without_the_last_value() {
        assert_eq!(
            refreshing_text(true),
            "Refreshing sign-in. Showing the last value."
        );
        assert_eq!(refreshing_text(false), "Refreshing sign-in.");
    }

    #[test]
    fn the_checked_line_of_a_refreshing_sign_in_shows_only_while_values_are_kept() {
        assert_eq!(
            checked_text(UsageStatus::Refreshing { last: Some(38) }, "12 min ago"),
            Some("Checked 12 min ago".into())
        );
        assert_eq!(
            checked_text(UsageStatus::Refreshing { last: None }, ""),
            None
        );
    }

    #[test]
    fn a_refreshing_sign_in_is_drawn_with_the_last_value_it_keeps() {
        assert_eq!(
            usage_reading(UsageStatus::Refreshing { last: Some(38) }),
            UsageReading::Refreshing { last: Some(38.0) }
        );
        assert_eq!(
            usage_reading(UsageStatus::Refreshing { last: None }),
            UsageReading::Refreshing { last: None }
        );
    }

    #[test]
    fn an_agent_too_old_to_report_usage_says_to_update_it_and_shows_when_it_was_checked() {
        assert_eq!(
            update_required_text("Antigravity"),
            "This version of Antigravity can't report usage. Update Antigravity to read it."
        );
        assert_eq!(
            checked_text(UsageStatus::UpdateRequired, "1 min ago"),
            Some("Checked 1 min ago".into())
        );
    }

    #[test]
    fn a_host_row_of_any_kind_is_titled_on_this_computer_and_draws_its_own_mark() {
        use crate::model::usage::rings;
        use massorca_protocol::methods::usage::{
            AccountUsage, HOST_ACCOUNT, UsageList, UsageState, UsageWindow, WindowKind,
        };
        let mut gentle = AccountUsage::pending("gentle-shell", HOST_ACCOUNT, "");
        gentle.state = UsageState::Ok;
        gentle.windows = vec![UsageWindow {
            name: Some("GLM-4.6".into()),
            used_percent: Some(82.0),
            ..UsageWindow::new(WindowKind::Monthly)
        }];
        let ring = &rings(true, true, Some(&UsageList::on(vec![gentle])), 1_000_000)[0];
        let kind = super::super::rail::agent_kind(ring.agent);
        assert_eq!(
            usage_title(kind.label(), ring.is_host_row()),
            "Gentle Shell usage on This computer"
        );
        assert!(
            matches!(kind, AgentKind::GentleShell),
            "the host row draws the agent's own mark"
        );
        assert!(kind.asset().is_some(), "Gentle Shell has its own asset");
        assert_eq!(usage_title("Claude", false), "Claude usage");
    }

    #[test]
    fn gateway_refused_key_reads_as_its_own_state_with_a_checked_line() {
        assert_eq!(
            usage_reading(UsageStatus::KeyRefused),
            UsageReading::KeyRefused
        );
        assert_eq!(
            checked_text(UsageStatus::KeyRefused, "1 min ago"),
            Some("Checked 1 min ago".to_owned())
        );
    }

    #[test]
    fn gateway_refused_key_keeps_the_usage_page_link() {
        assert_eq!(
            footer_link_label(UsageStatus::KeyRefused),
            "Open usage page"
        );
        assert_eq!(footer_link_label(UsageStatus::SignedOut), "Open accounts");
    }

    #[test]
    fn gateway_refused_key_keeps_the_host_row_refresh_enabled() {
        let host = UsageParams {
            kind: Some("gentle-shell".into()),
            account: Some(massorca_protocol::methods::usage::HOST_ACCOUNT.into()),
        };
        assert_eq!(
            refresh_button_state(Some(&host), UsageStatus::KeyRefused, false),
            RefreshButtonState::Enabled
        );
    }

    #[test]
    fn a_host_row_names_its_agent_with_no_host_suffix() {
        assert_eq!(usage_title("Gentle Shell", true), "Gentle Shell usage");
        assert_eq!(usage_title("Antigravity", true), "Antigravity usage");
    }
}

#[cfg(test)]
mod link_tests;
