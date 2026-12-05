//! The Settings rows backed by one core setting (SET-01). Each control shows the value the store holds, writes a
//! change through `config.set` and offers a reset through `config.reset` while the value differs from its default.
//! The control follows only what the store reports back; a refusal shows the service's sentence on the row.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, Role, SharedString, Toggled, WeakEntity, Window, div, px};
use massorca_protocol::methods::config::{ConfigKey, ConfigSet, ConfigValue, DEFAULT_OWNER};
use massorca_ui::a11y;
use massorca_ui::accent::{AccentPreset, AccentSeed, derive_accent, format_hex, parse_hex};
use massorca_ui::components::button::{Button, ButtonVariant};
use massorca_ui::components::checkbox::Checkbox;
use massorca_ui::components::icon_button::{IconButton, IconButtonVariant};
use massorca_ui::components::segmented_control::{Segment, SegmentedControl};
use massorca_ui::components::settings_row::{self, RowStatus, SettingsRow};
use massorca_ui::components::switch::Switch;
use massorca_ui::components::text_field::TextField;
use massorca_ui::tokens::{RADIUS_FULL, SIZE_ICON_MD, SPACE_1, SPACE_2, SPACE_3, TYPE_CAPTION};
use massorca_ui::{ActiveTheme, Icon, IconName, IconSize, TextStyled, Theme};
use serde_json::Value;

use super::Shell;
use super::settings::value_box;
use crate::model::app_theme::APPEARANCE_ACCENT_KEY;
use crate::model::setting_rows::{
    Live, checked, choice_index, colour_seed, normalise_custom_hex, number, stepped, switch_on,
    with_option,
};
use crate::model::settings::{LOADING, NOT_CONNECTED};

/// The width of a sound dropdown beside a notification switch.
const SOUND_SELECT_WIDTH: f32 = 120.0;
/// The width of the custom `#rrggbb` hex field in the Accent row.
const ACCENT_HEX_WIDTH: f32 = 112.0;

/// What a live row needs from the page: the store's values, the connection and the last refusal.
pub(super) struct LiveFrame<'a> {
    pub config: &'a [ConfigValue],
    pub connected: bool,
    /// The last refused write, as `(key, sentence)`.
    pub notice: Option<&'a (String, String)>,
    pub shell: &'a WeakEntity<Shell>,
    pub accent_field: &'a Entity<TextField>,
    pub accent_custom_open: bool,
    pub accent_custom_text: &'a str,
    pub accent_error: Option<&'a str>,
}

/// Adds the state of a live setting to its row and returns its control: off with the reason until the service is
/// connected and has listed the setting, with a reset while the value is not the default.
pub(super) fn live_row(
    row: SettingsRow,
    live: Live,
    id: &SharedString,
    label: &'static str,
    frame: &LiveFrame<'_>,
    theme: &Theme,
) -> (SettingsRow, Option<AnyElement>) {
    let key = live.key();
    let held = frame
        .config
        .iter()
        .find(|value| value.owner == DEFAULT_OWNER && value.key == key);
    let mut row = row;
    let reason = match (frame.connected, held) {
        (false, _) => Some(NOT_CONNECTED),
        (true, None) => Some(LOADING),
        (true, Some(_)) => None,
    };
    if let Some(reason) = reason {
        row = row.disabled_reason(reason);
    }
    if let Some((_, sentence)) = frame.notice.filter(|(refused, _)| refused == key) {
        row = row.status(RowStatus::Error(sentence.clone().into()));
    } else if matches!(live, Live::Colour(_))
        && let Some(err) = frame.accent_error
    {
        row = row.status(RowStatus::Error(err.to_owned().into()));
    }
    if held.is_some_and(|value| !value.is_default) && reason.is_none() {
        let shell = frame.shell.clone();
        row = row.reset(move |_, cx| {
            let _ = shell.update(cx, |shell, cx| shell.reset_setting(key, cx));
        });
    }
    let enabled = reason.is_none();
    let control = match live {
        Live::Switch(_) => switch(id, label, key, held, enabled, frame.shell),
        Live::SwitchSound(_) => {
            let sound = settings_row::unavailable_select(
                SharedString::from(format!("{id}-sound")),
                SharedString::from(format!("Sound for {label}")),
                theme,
                None,
            );
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(SPACE_3))
                .w_full()
                .child(switch(id, label, key, held, enabled, frame.shell))
                .child(div().w(px(SOUND_SELECT_WIDTH)).child(sound))
                .into_any_element()
        }
        Live::Choice {
            options, action, ..
        } => {
            let choice = choice(id, label, key, options, held, enabled, frame.shell);
            match action {
                Some(action) => div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(SPACE_2))
                    .w_full()
                    .child(choice)
                    .child(
                        Button::new(SharedString::from(format!("{id}-action")), action)
                            .variant(ButtonVariant::Ghost)
                            .disabled(true),
                    )
                    .into_any_element(),
                None => choice,
            }
        }
        Live::Number { unit, step, .. } => Stepper {
            id,
            label,
            key,
            step,
            unit,
            enabled,
        }
        .element(held, frame.shell, theme),
        Live::Checkboxes { options, .. } => {
            row = row.stacked(true);
            checkboxes(id, key, options, held, enabled, frame.shell)
        }
        Live::Colour(_) => accent_control(id, held, enabled, frame, theme),
    };
    (row, Some(control))
}

fn switch(
    id: &SharedString,
    label: &'static str,
    key: &'static str,
    held: Option<&ConfigValue>,
    enabled: bool,
    shell: &WeakEntity<Shell>,
) -> AnyElement {
    let shell = shell.clone();
    let switch = Switch::new(id.clone(), held.and_then(switch_on).unwrap_or(false))
        .label(label)
        .disabled(!enabled)
        .on_change(move |on, _, cx| {
            let _ = shell.update(cx, |shell, cx| {
                shell.write_setting(key, Value::from(on), cx)
            });
        });
    found(format!("{id}-switch"), switch)
}

/// The control inside a box a test finds by `selector`.
fn found(selector: String, control: impl IntoElement) -> AnyElement {
    div()
        .debug_selector(move || selector)
        .child(control)
        .into_any_element()
}

fn choice(
    id: &SharedString,
    label: &'static str,
    key: &'static str,
    options: &'static [(&'static str, &'static str)],
    held: Option<&ConfigValue>,
    enabled: bool,
    shell: &WeakEntity<Shell>,
) -> AnyElement {
    let shell = shell.clone();
    SegmentedControl::new(
        id.clone(),
        label,
        options
            .iter()
            .map(|(_, text)| Segment::text(*text))
            .collect(),
    )
    .selected(
        held.and_then(|value| choice_index(options, value))
            .unwrap_or(0),
    )
    .disabled(!enabled)
    .on_change(move |index, _, cx| {
        if let Some((word, _)) = options.get(index) {
            let _ = shell.update(cx, |shell, cx| {
                shell.write_setting(key, Value::from(*word), cx);
            });
        }
    })
    .into_any_element()
}

/// One checkbox per option; a press writes the whole set with that option turned on or off.
fn checkboxes(
    id: &SharedString,
    key: &'static str,
    options: &'static [(&'static str, &'static str)],
    held: Option<&ConfigValue>,
    enabled: bool,
    shell: &WeakEntity<Shell>,
) -> AnyElement {
    let marks = held
        .map(|value| checked(options, value))
        .unwrap_or_default();
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .w_full()
        .children(options.iter().enumerate().map(|(index, (_, text))| {
            let shell = shell.clone();
            let value = held.cloned();
            let mark = SharedString::from(format!("{id}-{index}"));
            let checkbox = Checkbox::new(mark.clone(), marks.get(index).copied().unwrap_or(false))
                .label(*text)
                .disabled(!enabled)
                .on_change(move |on, _, cx| {
                    if let Some(value) = &value {
                        let next = with_option(options, value, index, on);
                        let _ = shell.update(cx, |shell, cx| shell.write_setting(key, next, cx));
                    }
                });
            found(mark.to_string(), checkbox)
        }))
        .into_any_element()
}

/// Six accent preset swatches, an optional custom `#rrggbb` swatch and input, and the
/// contrast-checked status line.
fn accent_control(
    id: &SharedString,
    held: Option<&ConfigValue>,
    enabled: bool,
    frame: &LiveFrame<'_>,
    theme: &Theme,
) -> AnyElement {
    let active_seed = held.and_then(colour_seed);
    let mut swatches = div()
        .id(SharedString::from(format!("{id}-swatches")))
        .role(Role::RadioGroup)
        .aria_label("Accent")
        .flex()
        .items_center()
        .gap(px(SPACE_1));

    for preset in AccentPreset::ALL {
        let derived = derive_accent(AccentSeed::Preset(preset), &theme.palette, theme.appearance);
        let selected = active_seed == Some(AccentSeed::Preset(preset));
        let swatch_id = SharedString::from(format!("{id}-{}", preset.word()));
        let selector = swatch_id.to_string();
        let mut swatch = div()
            .id(swatch_id)
            .role(Role::RadioButton)
            .aria_label(preset.label())
            .aria_toggled(Toggled::from(selected))
            .size(px(SIZE_ICON_MD))
            .rounded(px(RADIUS_FULL))
            .bg(if enabled {
                derived.accent.r#default
            } else {
                theme.palette.fill.disabled
            })
            .border_2()
            .border_color(if selected && enabled {
                theme.palette.text.primary
            } else {
                theme.palette.border.strong
            });
        if enabled {
            let shell = frame.shell.clone();
            swatch = swatch.cursor_pointer().on_click(move |_, _, cx| {
                let _ = shell.update(cx, |shell, cx| shell.select_accent_preset(preset, cx));
            });
        }
        swatches = swatches.child(
            div()
                .debug_selector(move || selector)
                .child(a11y::disabled(swatch, !enabled)),
        );
    }

    if let Some(AccentSeed::Custom(custom_color)) = active_seed {
        let derived = derive_accent(
            AccentSeed::Custom(custom_color),
            &theme.palette,
            theme.appearance,
        );
        let swatch_id = SharedString::from(format!("{id}-custom-swatch"));
        let selector = swatch_id.to_string();
        let mut swatch = div()
            .id(swatch_id)
            .role(Role::RadioButton)
            .aria_label(format!("Custom {}", format_hex(custom_color)))
            .aria_toggled(Toggled::from(true))
            .size(px(SIZE_ICON_MD))
            .rounded(px(RADIUS_FULL))
            .bg(if enabled {
                derived.accent.r#default
            } else {
                theme.palette.fill.disabled
            })
            .border_2()
            .border_color(if enabled {
                theme.palette.text.primary
            } else {
                theme.palette.border.strong
            });
        if enabled {
            let shell = frame.shell.clone();
            swatch = swatch.cursor_pointer().on_click(move |_, window, cx| {
                let _ = shell.update(cx, |shell, cx| shell.toggle_custom_accent(window, cx));
            });
        }
        swatches = swatches.child(
            div()
                .debug_selector(move || selector)
                .child(a11y::disabled(swatch, !enabled)),
        );
    }

    let custom_button = {
        let shell = frame.shell.clone();
        Button::new(SharedString::from(format!("{id}-custom")), "Custom colour")
            .variant(ButtonVariant::Ghost)
            .disabled(!enabled)
            .on_click(move |window, cx| {
                let _ = shell.update(cx, |shell, cx| shell.toggle_custom_accent(window, cx));
            })
    };

    let mut column = div()
        .flex()
        .flex_col()
        .items_end()
        .min_w_0()
        .gap(px(SPACE_2))
        .child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(SPACE_2))
                .child(swatches)
                .child(custom_button),
        );

    if frame.accent_custom_open {
        let preview_color = parse_hex(frame.accent_custom_text.trim())
            .map(|c| {
                derive_accent(AccentSeed::Custom(c), &theme.palette, theme.appearance)
                    .accent
                    .r#default
            })
            .unwrap_or(theme.palette.fill.disabled);
        let apply_shell = frame.shell.clone();
        let hex_selector = format!("{id}-hex");
        column = column.child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .size(px(SIZE_ICON_MD))
                        .rounded(px(RADIUS_FULL))
                        .bg(preview_color)
                        .border_1()
                        .border_color(theme.palette.border.strong),
                )
                .child(
                    div()
                        .w(px(ACCENT_HEX_WIDTH))
                        .debug_selector(move || hex_selector)
                        .child(frame.accent_field.clone()),
                )
                .child(
                    Button::new(SharedString::from(format!("{id}-apply")), "Apply")
                        .variant(ButtonVariant::Secondary)
                        .disabled(!enabled)
                        .on_click(move |_, cx| {
                            let _ =
                                apply_shell.update(cx, |shell, cx| shell.save_custom_accent(cx));
                        }),
                ),
        );
    }

    let status_line = if enabled {
        let contrast_selector = format!("{id}-contrast");
        div()
            .debug_selector(move || contrast_selector)
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .child(
                Icon::new(IconName::CircleCheck)
                    .size(IconSize::XSmall)
                    .color(theme.palette.status.success_fg),
            )
            .child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(theme.palette.text.secondary)
                    .child("Contrast checked for text on accent, focus ring and links"),
            )
    } else {
        div()
            .text_style(TYPE_CAPTION)
            .text_color(theme.palette.text.tertiary)
            .child("Contrast check appears when you choose a colour.")
    };

    column.child(status_line).into_any_element()
}

/// A number setting: its value with a decrease and an increase button, and its unit.
struct Stepper<'a> {
    id: &'a SharedString,
    label: &'static str,
    key: &'static str,
    step: i64,
    unit: &'static str,
    enabled: bool,
}

impl Stepper<'_> {
    /// A button is off at its end of the range, and both are off while the row is.
    fn element(
        self,
        held: Option<&ConfigValue>,
        shell: &WeakEntity<Shell>,
        theme: &Theme,
    ) -> AnyElement {
        let Self {
            id,
            label,
            key,
            step,
            unit,
            enabled,
        } = self;
        let button = |up: bool| {
            let next = held.and_then(|value| stepped(value, step, up));
            let shell = shell.clone();
            let (icon, direction, word) = if up {
                (IconName::Plus, "Increase", "increase")
            } else {
                (IconName::Minus, "Decrease", "decrease")
            };
            IconButton::new(
                SharedString::from(format!("{id}-{word}")),
                icon,
                format!("{direction} {label}"),
            )
            .variant(IconButtonVariant::Ghost)
            .disabled(!enabled || next.is_none())
            .on_click(move |_, cx| {
                if let Some(next) = next {
                    let _ = shell.update(cx, |shell, cx| {
                        shell.write_setting(key, Value::from(next), cx);
                    });
                }
            })
        };
        let text = held
            .and_then(number)
            .map(|value| value.to_string())
            .unwrap_or_default();
        let selector = format!("{id}-value");
        div()
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .child(button(false))
            .child(
                div()
                    .debug_selector(move || selector)
                    .child(value_box(text, theme)),
            )
            .child(button(true))
            .child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(theme.palette.text.tertiary)
                    .child(unit),
            )
            .into_any_element()
    }
}

impl Shell {
    /// Writes `value` for the core setting `key`. The store takes the service's answer; a refusal shows on the row.
    pub(super) fn write_setting(
        &mut self,
        key: &'static str,
        value: Value,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = service
                .config_set(ConfigSet {
                    owner: None,
                    key: key.to_owned(),
                    value,
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                shell.follow_setting_answer(key, result.err().map(|refusal| refusal.sentence()));
                cx.notify();
            });
        })
        .detach();
    }

    /// Puts the core setting `key` back to its default through `config.reset`.
    pub(super) fn reset_setting(&mut self, key: &'static str, cx: &mut Context<Self>) {
        if key == APPEARANCE_ACCENT_KEY {
            self.accent_custom_open = false;
            self.accent_input_error = None;
        }
        let Some(service) = self.service.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = service
                .config_reset(ConfigKey {
                    owner: None,
                    key: key.to_owned(),
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                shell.follow_setting_answer(key, result.err().map(|refusal| refusal.sentence()));
                cx.notify();
            });
        })
        .detach();
    }

    /// Picks one of the six documented accent presets and writes `appearance.accent`.
    pub(super) fn select_accent_preset(&mut self, preset: AccentPreset, cx: &mut Context<Self>) {
        self.accent_custom_open = false;
        self.accent_input_error = None;
        self.write_setting(APPEARANCE_ACCENT_KEY, Value::from(preset.word()), cx);
    }

    /// Toggles the custom `#rrggbb` input open or closed, seeding and focusing it when opened.
    pub(super) fn toggle_custom_accent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.accent_custom_open = !self.accent_custom_open;
        self.accent_input_error = None;
        if self.accent_custom_open {
            let initial = match self.stored_app_accent(cx) {
                AccentSeed::Custom(color) => format_hex(color),
                AccentSeed::Preset(_) => format_hex(cx.theme().palette.accent.r#default),
            };
            let field = self.accent_field.clone();
            field.update(cx, |field, cx| {
                field.set_text(&initial, window, cx);
                field.focus(window, cx);
            });
        }
        cx.notify();
    }

    /// Validates the custom `#rrggbb` input and writes `appearance.accent` when valid.
    pub(super) fn save_custom_accent(&mut self, cx: &mut Context<Self>) {
        let text = self.accent_field.read(cx).text().to_owned();
        match normalise_custom_hex(&text) {
            Ok(hex) => {
                self.accent_input_error = None;
                self.accent_custom_open = false;
                self.write_setting(APPEARANCE_ACCENT_KEY, Value::from(hex), cx);
            }
            Err(message) => {
                self.accent_input_error = Some(message.to_owned());
                cx.notify();
            }
        }
    }

    /// Keeps the refusal of the last write to `key`, or clears it once a write to `key` is stored.
    fn follow_setting_answer(&mut self, key: &'static str, refusal: Option<String>) {
        match refusal {
            Some(sentence) => self.setting_notice = Some((key.to_owned(), sentence)),
            None => {
                if self
                    .setting_notice
                    .as_ref()
                    .is_some_and(|(held, _)| held == key)
                {
                    self.setting_notice = None;
                }
            }
        }
    }
}
