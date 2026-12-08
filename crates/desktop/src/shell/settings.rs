//! The Settings page (D-ST-01 to D-ST-12, section 6): a navigation column of twelve sections, a
//! search over every row, and the rows of the section chosen. A row with a backing is live; the
//! others are drawn off with the reason, and nothing claims a change the service has not confirmed.

use gpui::prelude::*;
use std::time::Duration;

use gpui::{
    AnyElement, App, Context, Entity, Focusable, KeyDownEvent, SharedString, WeakEntity, Window,
    div, px,
};
use massorca_ui::components::button::{Button, ButtonVariant};
use massorca_ui::components::empty_state::EmptyState;
use massorca_ui::components::kbd::Kbd;
use massorca_ui::components::list_row::{ListRow, RowLeading};
use massorca_ui::components::search_field::SearchField;
use massorca_ui::components::segmented_control::{Segment, SegmentedControl};
use massorca_ui::components::settings_row::RowStatus;
use massorca_ui::components::settings_row::{SettingsRow, SettingsSection as SettingsGroup};
use massorca_ui::components::text_field::TextField;
use massorca_ui::key_table::KeyGroup;
use massorca_ui::tokens::{
    LAYOUT_PAGE_SETTINGS, LAYOUT_SETTINGS_CONTROL_MIN, RADIUS_MD, SPACE_1, SPACE_2, SPACE_3,
    SPACE_4, SPACE_6, SPACE_8, TYPE_BODY_SM, TYPE_CAPTION,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};

use super::Shell;
use super::key_table::all_entries;
use super::path_field::{PickKind, path_field};
use super::setting_rows::{LiveFrame, live_row};
use crate::model::app_theme::ThemeChoice;
use crate::model::git_availability::GitRow;
use crate::model::hosts::HostState;
use crate::model::marketplace::AgentLink;
use crate::model::navigation::{MarketplacePage, Page};
use crate::model::secret_requests::RequestRow;
use crate::model::secret_vault::VaultPage;
use crate::model::settings::{
    FolderSetting, FolderStatus, FolderValue, LOADING, NOT_CONNECTED, SettingsModel, folder_reason,
    folder_refusal_text, folder_request,
};
use crate::model::settings_sections::{
    CONVERSATIONS_FOLDER, Hit, NOT_AVAILABLE, RowBody, RowSpec, SettingsSection,
    WORKSPACE_FOLDER_KEY, hidden, hit_line, rows, search,
};
use crate::model::shortcut_list::kbd_spelling;
use crate::service::{ConnectionState, StoreState};
use massorca_protocol::methods::config::{ConfigSet, ConfigValue};

#[path = "settings_planned.rs"]
mod settings_planned;
use settings_planned::planned_row;

#[path = "settings_vault.rs"]
mod settings_vault;
use settings_vault::vault_page;

/// The setting that shows developer tools (D-ST-10).
const ADVANCED_KEY: &str = "advanced.enabled";

/// The navigation column's width (`layout.settings.nav`, 232 px, owner 2026-11-13).
const NAV_WIDTH: f32 = 232.0;

/// What the Settings page draws in one frame, read from the shell.
pub(super) struct SettingsFrame<'a> {
    pub model: &'a SettingsModel,
    pub search: &'a Entity<SearchField>,
    /// The vault page's search over names; the text it settles on becomes `model.vault_query`.
    pub vault_search: &'a Entity<SearchField>,
    /// The state of This PC's service, for the Hosts section.
    pub connection: ConnectionState,
    /// Each paired remote host by name, with the state its last check left (D-HO-07).
    pub hosts: Vec<(String, HostState)>,
    /// This computer's Git as its service reported it on connect, for the Git row of Sources (GIT-01).
    pub git: GitRow,
    pub shell: WeakEntity<Shell>,
    pub folder: &'a FolderSetting,
    pub folder_field: &'a Entity<TextField>,
    /// The app theme the store holds, or `None` until a read has listed it.
    pub app_theme: Option<ThemeChoice>,
    /// The installed agents, each linking to its Marketplace page (decision 0059).
    pub agents: Vec<AgentLink>,
    /// The secret vault as the store holds it: its key, and the names by scope (decision 0071).
    pub vault: VaultPage,
    /// The requests waiting for an answer, each with the scopes that could be linked to it.
    pub requests: Vec<RequestRow>,
    /// The last refused answer to a request, by request id, with the words to show.
    pub request_notice: Option<(String, String)>,
    /// Every setting the store holds, for the rows backed by one (SET-01).
    pub config: Vec<ConfigValue>,
    /// The last refused write of such a row, as `(key, sentence)`.
    pub setting_notice: Option<(String, String)>,
    /// Custom `#rrggbb` accent input state (SET-01).
    pub accent_field: &'a Entity<TextField>,
    pub accent_custom_open: bool,
    pub accent_custom_text: String,
    pub accent_error: Option<String>,
}

/// The Settings page: navigation, search and the rows of the chosen section.
pub(super) fn settings_page(
    frame: SettingsFrame<'_>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = *cx.theme();
    let p = &theme.palette;
    let hits = search(&frame.model.query);
    let searching = !frame.model.query.trim().is_empty();

    let mut nav = div()
        .w(px(NAV_WIDTH))
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .p(px(SPACE_3))
        .border_r_1()
        .border_color(p.border.subtle);
    for section in SettingsSection::ALL {
        nav = nav.child(nav_item(
            section,
            frame.model.section,
            &frame.shell,
            window,
            cx,
        ));
    }

    let content = div()
        .id("settings-content")
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_y_scroll()
        .bg(p.surface.canvas)
        .child(
            div()
                .max_w(px(LAYOUT_PAGE_SETTINGS))
                .w_full()
                .p(px(SPACE_6))
                .flex()
                .flex_col()
                .gap(px(SPACE_8))
                .child(frame.search.clone())
                .when(searching, |el| {
                    el.child(hit_summary(&hits, frame.model.section, &theme))
                })
                .children(sections(&frame, &hits, cx)),
        );

    div()
        .flex()
        .flex_row()
        .size_full()
        .min_h_0()
        .child(nav)
        .child(content)
        .into_any_element()
}

/// One section of the navigation. Selecting it shows its rows here.
fn nav_item(
    section: SettingsSection,
    selected: SettingsSection,
    shell: &WeakEntity<Shell>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let id = SharedString::from(format!("settings-nav-{section:?}"));
    let focus = window
        .use_keyed_state(id.clone(), cx, |_, cx| cx.focus_handle())
        .read(cx)
        .clone();
    let item = ListRow::new(id, section.label())
        .leading(RowLeading::Icon(nav_icon(section)))
        .selected(section == selected)
        .focus_handle(focus)
        .tab_stop(true);
    let shell = shell.clone();
    div()
        .debug_selector(move || format!("settings-nav-{section:?}"))
        .child(item.on_click(move |_, _, cx| {
            let _ = shell.update(cx, |shell, cx| {
                shell.settings.section = section;
                cx.notify();
            });
        }))
}

/// The Lucide icon of each navigation item (A69): person, bot, palette and so on.
fn nav_icon(section: SettingsSection) -> IconName {
    match section {
        SettingsSection::General => IconName::User,
        SettingsSection::Agents => IconName::Bot,
        SettingsSection::Appearance => IconName::Palette,
        SettingsSection::Input => IconName::Keyboard,
        SettingsSection::Terminal => IconName::Terminal,
        SettingsSection::Sources => IconName::Plug,
        SettingsSection::Hosts => IconName::Server,
        SettingsSection::Notifications => IconName::Bell,
        SettingsSection::Vault => IconName::Lock,
        SettingsSection::Privacy => IconName::Shield,
        SettingsSection::Routing => IconName::Route,
    }
}

/// The count under the search field, shown only while the field has text.
fn hit_summary(hits: &[Hit], selected: SettingsSection, theme: &Theme) -> impl IntoElement {
    div()
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.text.tertiary)
        .child(hit_line(hits, selected))
}

impl Shell {
    /// Opens Settings at `section`: the page, and the section its navigation shows.
    pub(super) fn open_settings(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        self.model.open_page(Page::Settings);
        self.settings.section = section;
        cx.notify();
    }
}

/// The groups on the page: the chosen section, or every section with a hit while searching.
fn sections(frame: &SettingsFrame<'_>, hits: &[Hit], cx: &mut App) -> Vec<AnyElement> {
    if frame.model.query.trim().is_empty() {
        let section = frame.model.section;
        if section == SettingsSection::Vault {
            return vault_page(frame, cx);
        }
        let listed: Vec<(usize, &'static RowSpec)> = rows(section).iter().enumerate().collect();
        let mut groups = vec![group(section, &listed, frame, cx)];
        if section == SettingsSection::Agents {
            groups.push(installed_agents(frame));
        }
        return groups;
    }
    if hits.is_empty() {
        return vec![
            EmptyState::new(
                "settings-no-match",
                format!("No setting matches \"{}\".", frame.model.query.trim()),
            )
            .note("Try a word from the label, such as theme or shortcut.")
            .into_any_element(),
        ];
    }
    let mut groups: Vec<(SettingsSection, Vec<(usize, &'static RowSpec)>)> = Vec::new();
    for hit in hits {
        match groups.last_mut() {
            Some((section, listed)) if *section == hit.section => {
                listed.push((hit.index, hit.row()));
            }
            _ => groups.push((hit.section, vec![(hit.index, hit.row())])),
        }
    }
    groups
        .into_iter()
        .map(|(section, listed)| group(section, &listed, frame, cx))
        .collect()
}

/// One section's group: its title and the rows, each with its control.
fn group(
    section: SettingsSection,
    listed: &[(usize, &'static RowSpec)],
    frame: &SettingsFrame<'_>,
    cx: &mut App,
) -> AnyElement {
    let mut group = SettingsGroup::new(
        SharedString::from(format!("settings-group-{section:?}")),
        section.label(),
    );
    if let Some(note) = section.note() {
        group = group.description(note);
    }
    let advanced = frame
        .config
        .iter()
        .any(|value| value.key == ADVANCED_KEY && value.value.as_bool() == Some(true));
    for (index, spec) in listed {
        if hidden(spec, advanced) {
            continue;
        }
        if spec.body == RowBody::PairedHosts {
            let theme = *cx.theme();
            for (name, state) in &frame.hosts {
                group = group.row(host_row(name, state, &theme, frame));
            }
            continue;
        }
        group = group.row(row(section, *index, spec, frame, cx));
    }
    group.into_any_element()
}

/// One paired host: its name, the line its state and Git status leave under it, the state word and Remove (D-HO-03).
fn host_row(name: &str, state: &HostState, theme: &Theme, frame: &SettingsFrame<'_>) -> AnyElement {
    let selector = format!("settings-host-{name}");
    let row = SettingsRow::new(SharedString::from(selector.clone()), name.to_owned());
    let row = match state.settings_helper() {
        Some(detail) => row.helper(detail),
        None => row,
    };
    let mut control = div()
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .child(value_box(state.word, theme));
    if state.offers_retry() {
        control = control.child(retry_button(name, &frame.shell));
    }
    let row = row.control(control.child(super::host_remove::remove_button(name, &frame.shell)));
    let body = match &state.git {
        Some(git) => {
            let git_selector = format!("settings-host-git-{name}-{}", git.state.key());
            div()
                .debug_selector(move || git_selector.clone())
                .child(row)
                .into_any_element()
        }
        None => row.into_any_element(),
    };
    div()
        .debug_selector(move || selector.clone())
        .child(body)
        .into_any_element()
}

/// "Retry now" on a host out of reach (X-CN-01): tries that host at once, and no other.
fn retry_button(name: &str, shell: &WeakEntity<Shell>) -> AnyElement {
    let shell = shell.clone();
    let selector = format!("settings-host-retry-{name}");
    let owned = name.to_owned();
    let button = Button::new(
        SharedString::from(format!("settings-host-retry-button-{name}")),
        "Retry now",
    )
    .variant(ButtonVariant::Ghost)
    .on_click(move |_, cx| {
        let name = owned.clone();
        let _ = shell.update(cx, |shell, _| {
            if let Some(service) = &shell.service {
                service.reconnect_host(name);
            }
        });
    });
    div()
        .debug_selector(move || selector.clone())
        .child(button)
        .into_any_element()
}

/// The installed agents, each with a button to its Marketplace page. Settings lists what is
/// installed and never installs anything (decision 0059).
fn installed_agents(frame: &SettingsFrame<'_>) -> AnyElement {
    let mut group = SettingsGroup::new(
        SharedString::from("settings-installed-agents"),
        "Installed agents",
    )
    .description(
        "Installed from the Marketplace. Sign-in, accounts and settings are on each agent's page.",
    );
    if frame.agents.is_empty() {
        group = group.row(
            SettingsRow::new("settings-agents-none", "No agents installed")
                .helper("Install an agent from the Marketplace. Settings never installs anything."),
        );
    }
    for agent in &frame.agents {
        let item = agent.item;
        let shell = frame.shell.clone();
        let open = Button::new(
            SharedString::from(format!("settings-agent-open-{}", item.0)),
            "Open",
        )
        .variant(ButtonVariant::Ghost)
        .on_click(move |_, cx| {
            let _ = shell.update(cx, |shell, cx| {
                shell.open_marketplace(MarketplacePage::Item(item), cx);
            });
        });
        group = group.row(
            SettingsRow::new(
                SharedString::from(format!("settings-agent-{}", item.0)),
                agent.name.clone(),
            )
            .helper(agent.state)
            .control(open),
        );
    }
    group.into_any_element()
}

/// One row: the spec's name and helper, and the control its body calls for. Planned settings keep
/// the spec's control, drawn off with its status; the rows with a backing show their value.
fn row(
    section: SettingsSection,
    index: usize,
    spec: &RowSpec,
    frame: &SettingsFrame<'_>,
    cx: &mut App,
) -> AnyElement {
    let theme = *cx.theme();
    let id = SharedString::from(format!("settings-{section:?}-{index}"));
    let row = SettingsRow::new(id.clone(), spec.label).helper(spec.helper);
    let (row, control) = match spec.body {
        RowBody::Planned(planned) => planned_row(row, planned, &id, spec.label, &theme),
        RowBody::Setting(live) => {
            let live_frame = LiveFrame {
                config: &frame.config,
                connected: frame.connection.is_connected(),
                notice: frame.setting_notice.as_ref(),
                shell: &frame.shell,
                accent_field: frame.accent_field,
                accent_custom_open: frame.accent_custom_open,
                accent_custom_text: &frame.accent_custom_text,
                accent_error: frame.accent_error.as_deref(),
            };
            live_row(row, live, &id, spec.label, &live_frame, &theme)
        }
        RowBody::ConversationsFolder => (
            row.status(RowStatus::Unavailable(NOT_AVAILABLE.into())),
            Some(value_box(CONVERSATIONS_FOLDER, &theme)),
        ),
        RowBody::WorkspaceFolder => {
            let (row, control) = folder_row(row, frame);
            (row, Some(control))
        }
        RowBody::AppTheme => {
            let (row, control) = app_theme_row(row, frame);
            (row, Some(control))
        }
        RowBody::ThisPc => (row, Some(value_box(host_word(&frame.connection), &theme))),
        // group() draws one row per paired host in place of this marker.
        RowBody::PairedHosts => (row, None),
        RowBody::SetupChecklist => (
            row,
            Some(page_link(
                id.clone(),
                Page::Setup,
                "settings-setup-open",
                frame,
            )),
        ),
        RowBody::AddHost => (row, Some(add_host_button(id.clone(), frame))),
        RowBody::GitAvailability => {
            let key = frame.git.state.key();
            let mut control = div()
                .debug_selector(move || format!("settings-git-{key}"))
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .child(value_box(frame.git.word.clone(), &theme));
            if frame.git.install {
                control = control.child(git_install_button(frame));
            }
            (
                row.helper(frame.git.detail.clone()),
                Some(control.into_any_element()),
            )
        }
        RowBody::PairingLink => (
            row,
            Some(page_link(
                id.clone(),
                Page::Pairing,
                "settings-pairing-open",
                frame,
            )),
        ),
        RowBody::KeyboardShortcuts => (row.stacked(true), Some(keyboard_shortcuts_table(&theme))),
    };
    match control {
        Some(control) => row.control(control).into_any_element(),
        None => row.into_any_element(),
    }
}

/// The "Add host" button of its row: it opens the dialog on this page (D-HO-02).
/// Install for this computer's Git, offered while the Git tool is missing or too old (GIT-31).
fn git_install_button(frame: &SettingsFrame<'_>) -> AnyElement {
    let shell = frame.shell.clone();
    let button = Button::new(SharedString::from("settings-git-install-button"), "Install")
        .variant(ButtonVariant::Secondary)
        .on_click(move |_, cx| {
            let _ = shell.update(cx, |shell, cx| shell.open_git_install(cx));
        });
    div()
        .debug_selector(|| "settings-git-install".to_owned())
        .child(button)
        .into_any_element()
}

fn add_host_button(id: SharedString, frame: &SettingsFrame<'_>) -> AnyElement {
    let shell = frame.shell.clone();
    let button = Button::new(id, "Add host")
        .variant(ButtonVariant::Secondary)
        .on_click(move |_, cx| {
            let _ = shell.update(cx, |shell, cx| shell.open_add_host(cx));
        });
    div()
        .debug_selector(|| "settings-add-host".to_owned())
        .child(button)
        .into_any_element()
}

/// A row that opens a full page (the setup checklist, D-OB-12, or Pairing, D-PR-01) with an "Open" button.
fn page_link(
    id: SharedString,
    page: Page,
    selector: &'static str,
    frame: &SettingsFrame<'_>,
) -> AnyElement {
    let shell = frame.shell.clone();
    let button = Button::new(id, "Open")
        .variant(ButtonVariant::Ghost)
        .trailing_icon(IconName::ChevronRight)
        .on_click(move |_, cx| {
            let _ = shell.update(cx, |shell, cx| {
                shell.model.open_page(page);
                cx.notify();
            });
        });
    div()
        .debug_selector(move || selector.to_owned())
        .child(button)
        .into_any_element()
}

/// A read-only value in a sunken box, as a row shows what it holds.
pub(super) fn value_box(text: impl Into<SharedString>, theme: &Theme) -> AnyElement {
    div()
        .px(px(SPACE_2))
        .py(px(SPACE_1))
        .rounded(px(RADIUS_MD))
        .bg(theme.palette.surface.sunken)
        .text_body()
        .text_color(theme.palette.text.secondary)
        .child(text.into())
        .into_any_element()
}

/// This PC's service in words, in the Hosts section (D-ST-07, honest state). It reads the store's
/// connection, the same state the status bar reports.
pub(super) fn host_word(connection: &ConnectionState) -> &'static str {
    match connection {
        ConnectionState::Connecting => "Connecting",
        ConnectionState::Connected { .. } => "Connected",
        ConnectionState::Reconnecting { .. } => "Reconnecting",
        ConnectionState::Unreachable { .. } => "Unreachable",
    }
}

/// The workspace folder: the field the service's value fills, with the row's reason, status and reset.
fn folder_row(row: SettingsRow, frame: &SettingsFrame<'_>) -> (SettingsRow, AnyElement) {
    let mut row = row;
    let reason = folder_reason(frame.connection.is_connected(), frame.folder);
    let enabled = reason.is_none();
    if let Some(reason) = reason {
        row = row.disabled_reason(reason);
    }
    if let Some(status) = folder_status(frame.folder) {
        row = row.status(status);
    }
    if frame.folder.modified() {
        let shell = frame.shell.clone();
        row = row.reset(move |_, cx| {
            let _ = shell.update(cx, |shell, cx| shell.reset_folder(cx));
        });
    }
    // Escape puts the typed text back to the stored folder; the key reaches here from the field.
    let shell = frame.shell.clone();
    let control = div()
        .w_full()
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                let _ = shell.update(cx, |shell, cx| shell.revert_folder(window, cx));
            }
        })
        .child(path_field(
            "settings-folder-browse",
            "settings-folder",
            frame.shell.clone(),
            frame.folder_field,
            PickKind::Folder,
            true,
            enabled,
        ))
        .into_any_element();
    (row, control)
}

/// The status line the row shows for the folder's last change.
fn folder_status(folder: &FolderSetting) -> Option<RowStatus> {
    match folder.status.as_ref()? {
        FolderStatus::Saving => Some(RowStatus::Saving),
        FolderStatus::Saved => Some(RowStatus::Saved),
        FolderStatus::Failed(message) => Some(RowStatus::Error(message.clone().into())),
    }
}

/// The app theme: System, Dark and Light as one choice, which writes `appearance.theme` on change.
/// It is off until the service is connected and has listed the setting.
fn app_theme_row(row: SettingsRow, frame: &SettingsFrame<'_>) -> (SettingsRow, AnyElement) {
    let mut row = row;
    let connected = frame.connection.is_connected();
    if !connected {
        row = row.disabled_reason(NOT_CONNECTED);
    } else if frame.app_theme.is_none() {
        row = row.disabled_reason(LOADING);
    }
    let segments: Vec<Segment> = ThemeChoice::ALL
        .iter()
        .map(|choice| Segment::text(choice.label()))
        .collect();
    let shell = frame.shell.clone();
    let control = SegmentedControl::new("settings-app-theme", "Theme", segments)
        .selected(frame.app_theme.map_or(0, ThemeChoice::index))
        .disabled(!connected || frame.app_theme.is_none())
        .on_change(move |index, _, cx| {
            let Some(choice) = ThemeChoice::ALL.get(index).copied() else {
                return;
            };
            let _ = shell.update(cx, |shell, cx| shell.save_app_theme(choice, cx));
        })
        .into_any_element();
    (row, control)
}

/// Active v1 keyboard shortcuts for this platform from the single key table (SET-11).
fn keyboard_shortcuts_table(theme: &Theme) -> AnyElement {
    let p = &theme.palette;
    let mac = cfg!(target_os = "macos");
    let entries: Vec<_> = all_entries()
        .into_iter()
        .filter_map(|entry| {
            let keys = entry.keys.form(mac)?;
            Some((
                entry.label,
                key_group_label(entry.group),
                kbd_spelling(keys),
            ))
        })
        .collect();
    let header = div()
        .flex()
        .items_center()
        .gap(px(SPACE_4))
        .w_full()
        .pb(px(SPACE_1))
        .border_b_1()
        .border_color(p.border.subtle)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child("Action"),
        )
        .child(
            div()
                .w(px(LAYOUT_SETTINGS_CONTROL_MIN))
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child("From"),
        )
        .child(
            div()
                .w(px(LAYOUT_SETTINGS_CONTROL_MIN))
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child("Shortcut"),
        );

    div()
        .debug_selector(|| "settings-keyboard-shortcuts".to_owned())
        .flex()
        .flex_col()
        .w_full()
        .child(header)
        .children(
            entries
                .into_iter()
                .enumerate()
                .map(|(index, (label, from, keys))| {
                    let mut row = div()
                        .debug_selector(move || format!("settings-keyboard-shortcut-{index}"))
                        .flex()
                        .items_center()
                        .gap(px(SPACE_4))
                        .w_full()
                        .py(px(SPACE_1))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_style(TYPE_BODY_SM)
                                .text_color(p.text.primary)
                                .child(label),
                        )
                        .child(
                            div()
                                .w(px(LAYOUT_SETTINGS_CONTROL_MIN))
                                .truncate()
                                .text_style(TYPE_CAPTION)
                                .text_color(p.text.secondary)
                                .child(from),
                        )
                        .child(
                            div()
                                .w(px(LAYOUT_SETTINGS_CONTROL_MIN))
                                .flex()
                                .items_center()
                                .child(Kbd::new(keys)),
                        );
                    if index > 0 {
                        row = row.border_t_1().border_color(p.border.subtle);
                    }
                    row
                }),
        )
        .into_any_element()
}

fn key_group_label(group: KeyGroup) -> &'static str {
    match group {
        KeyGroup::TextArea
        | KeyGroup::Composer
        | KeyGroup::ModelPicker
        | KeyGroup::ReasoningSlider => "Composer",
        KeyGroup::Shell => "General",
        KeyGroup::TextField => "Text fields",
        KeyGroup::Rail => "Navigation",
        KeyGroup::Palette => "Command palette",
    }
}

/// How long "Saved" stays on the row (SettingsRow.md: about two seconds).
const SAVED_FOR: Duration = Duration::from_secs(2);

impl Shell {
    /// Asks for the paired hosts each time the Settings page is shown, and again after the service
    /// reconnects. The answer reaches the rows through the store, not through this call.
    pub(super) fn refresh_settings_hosts(&mut self) {
        if self.model.navigation().page != Page::Settings {
            self.settings_hosts_asked = false;
            return;
        }
        if self.settings_hosts_asked {
            return;
        }
        if let Some(service) = &self.service {
            self.settings_hosts_asked = true;
            service.refresh_hosts();
        }
    }

    /// The folder the store holds becomes the one the row shows, so a change made elsewhere shows here.
    pub(super) fn follow_service_folder(&mut self, state: &StoreState) {
        if let Some(value) = state.config_value(WORKSPACE_FOLDER_KEY) {
            self.settings.folder.follow(FolderValue::from_config(value));
        }
    }

    /// Reads the workspace folder once the service is connected and the value is not known yet.
    pub(super) fn refresh_folder(&mut self, cx: &mut Context<Self>) {
        // The value is read when the page is on screen, not on every connection.
        if self.model.navigation().page != Page::Settings {
            return;
        }
        let connected = self.store.read(cx).state().connection.is_connected();
        if !connected || self.settings.folder.stored.is_some() || self.settings.folder.loading {
            return;
        }
        if matches!(self.settings.folder.status, Some(FolderStatus::Failed(_))) {
            return;
        }
        let Some(service) = self.service.clone() else {
            return;
        };
        self.settings.folder.loading = true;
        cx.spawn(async move |this, cx| {
            let result = service.config_list().await;
            let _ = this.update(cx, |shell, cx| {
                shell.settings.folder.loading = false;
                match result {
                    Ok(list) => match list
                        .values
                        .iter()
                        .find(|value| value.key == WORKSPACE_FOLDER_KEY)
                    {
                        Some(value) => shell
                            .settings
                            .folder
                            .loaded(FolderValue::from_config(value)),
                        None => shell
                            .settings
                            .folder
                            .refused("This setting is not available in this version."),
                    },
                    Err(refusal) => shell.settings.folder.refused(folder_refusal_text(&refusal)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Enter in the field: check the typed folder, then ask the service to store it.
    pub(super) fn save_folder(&mut self, cx: &mut Context<Self>) {
        match folder_request(&self.settings.folder.draft) {
            Ok(path) => self.send_folder(path, cx),
            Err(message) => {
                self.settings.folder.refused(message);
                cx.notify();
            }
        }
    }

    /// Leaving the field applies what was typed, as the Settings apply model says.
    pub(super) fn save_folder_on_blur(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.folder.dirty() {
            self.save_folder(cx);
        }
    }

    /// Reset to default: the service stores the default folder it reported.
    pub(super) fn reset_folder(&mut self, cx: &mut Context<Self>) {
        if let Some(default) = self
            .settings
            .folder
            .stored
            .as_ref()
            .map(|value| value.default.clone())
        {
            self.send_folder(default, cx);
        }
    }

    /// Escape: the field shows the stored folder again and the row forgets its last refusal.
    pub(super) fn revert_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.folder.revert();
        let draft = self.settings.folder.draft.clone();
        let field = self.settings_folder.clone();
        field.update(cx, |field, cx| field.set_text(&draft, window, cx));
        cx.notify();
    }

    /// Keeps the field in step with the model: off while the setting cannot change, and showing the
    /// stored folder when the user is not typing in it.
    pub(super) fn sync_folder_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let connected = self.store.read(cx).state().connection.is_connected();
        let reason = folder_reason(connected, &self.settings.folder);
        let draft = self.settings.folder.draft.clone();
        let field = self.settings_folder.clone();
        // set_disabled notifies the field, so it is called only when the state changes.
        let disabled = reason.is_some();
        let changed = disabled != self.settings_folder_disabled;
        self.settings_folder_disabled = disabled;
        field.update(cx, |field, cx| {
            if changed {
                field.set_disabled(disabled, cx);
            }
            if !field.focus_handle(cx).is_focused(window) && field.text() != draft {
                field.set_text(&draft, window, cx);
            }
        });
    }

    /// Stores the folder with the service. The row says "Saved" only once the service answers so.
    fn send_folder(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            self.settings
                .folder
                .refused("The service is not connected. Nothing was saved.");
            cx.notify();
            return;
        };
        self.settings.folder.begin_save();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = service
                .config_set(ConfigSet {
                    owner: None,
                    key: WORKSPACE_FOLDER_KEY.to_owned(),
                    value: path.into(),
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                match result {
                    Ok(value) => {
                        shell
                            .settings
                            .folder
                            .saved(FolderValue::from_config(&value));
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(SAVED_FOR).await;
                            let _ = this.update(cx, |shell, cx| {
                                if shell.settings.folder.status == Some(FolderStatus::Saved) {
                                    shell.settings.folder.status = None;
                                    cx.notify();
                                }
                            });
                        })
                        .detach();
                    }
                    Err(refusal) => shell.settings.folder.refused(folder_refusal_text(&refusal)),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
