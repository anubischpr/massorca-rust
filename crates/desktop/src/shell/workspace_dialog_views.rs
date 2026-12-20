//! The add-project and remove-workspace dialogs, drawn from their flows (decision 0028).

use super::Shell;
use super::path_field::{PickKind, path_field};
use super::project_mark::project_mark;
use super::workspace_dialogs::AddProjectDialog;
use crate::model::project_add::{
    AddProjectForm, AddProjectSource, RepoListState, plain_folder_copy,
};
use crate::model::project_icon::ProjectGlyph;
use crate::model::session_delete::{SessionDeleteFlow, SessionDeleteStage};
use crate::model::workspace_flow::{DialogCopy, DialogKind, KEEP_BRANCH_LATER, RemoveFlow};
use gpui::{
    AnyElement, App, Focusable, Role, SharedString, WeakEntity, Window, div, prelude::*, px,
};
use massorca_protocol::methods::projects::ProjectIcon;
use massorca_ui::ActiveTheme;
use massorca_ui::IconName;
use massorca_ui::IconSize;
use massorca_ui::TextStyled;
use massorca_ui::components::button::{Button, ButtonVariant};
use massorca_ui::components::checkbox::Checkbox;
use massorca_ui::components::dialog::{Dialog, DialogVariant};
use massorca_ui::components::empty_state::{EmptyState, EmptyStateVariant};
use massorca_ui::components::error_state::{ErrorState, ErrorStateVariant};
use massorca_ui::components::popover::OverlayLayer;
use massorca_ui::components::progress::Spinner;
use massorca_ui::components::project_icon_popover::ProjectIconControl;
use massorca_ui::components::segmented_control::{Segment, SegmentedControl};
use massorca_ui::tokens::{RADIUS_MD, SPACE_1, SPACE_2, SPACE_3, TYPE_BODY_SM, TYPE_CAPTION};

/// "Add a project…": a source switch between a local folder and a GitHub repository (SW-10), then
/// the fields of the source. The local source is one path field; the GitHub source adds the
/// account picker and the repository search. A refusal about the path shows under it, any other
/// refusal in the dialog (A38). A folder that is not a Git repository shows the warning instead
/// (WS-31).
pub(super) fn add_project_dialog(
    dialog: &AddProjectDialog,
    shell: &WeakEntity<Shell>,
    init_git_offered: bool,
    cx: &App,
) -> Dialog {
    if dialog.form.plain_folder.is_some() {
        return plain_folder_dialog(dialog, shell, init_git_offered, cx);
    }
    let form = &dialog.form;
    let github = form.source == AddProjectSource::GitHub;
    let (on_action, on_dismiss) = (shell.clone(), shell.clone());
    let mut view = Dialog::new("add-project", "Add a project")
        .open(true)
        .variant(DialogVariant::OneField)
        .child(add_project_source_control(form, shell));
    if github {
        // The GitHub fields sit between the source and the destination (SW-10).
        for row in add_project_github_body(dialog, shell, cx) {
            view = view.child(row);
        }
    }
    view = view
        .child(path_field(
            "add-project-browse",
            "add-project-field",
            shell.clone(),
            &dialog.path,
            PickKind::Folder,
            true,
            // Browse stays off while the call is out, like the path field itself.
            !form.busy,
        ))
        .child(add_project_icon_row(form, shell))
        .field(dialog.path.read(cx).focus_handle(cx))
        .action(if github {
            "Clone and add"
        } else {
            "Add project"
        })
        .action_disabled(!form.can_submit())
        .busy(form.busy)
        .on_action(move |_, cx| {
            let _ = on_action.update(cx, |shell, cx| shell.submit_add_project(cx));
        })
        .on_dismiss(move |_, cx| {
            let _ = on_dismiss.update(cx, |shell, cx| shell.close_add_project(cx));
        });
    if let Some(error) = &form.error {
        view = view.error(error.clone());
    }
    view
}

/// The source switch of "Add a project…" (SW-10): a local folder, or a GitHub repository cloned
/// with a signed-in account.
fn add_project_source_control(
    form: &AddProjectForm,
    shell: &WeakEntity<Shell>,
) -> SegmentedControl {
    let on_change = shell.clone();
    SegmentedControl::new(
        "add-project-source",
        "Project source",
        vec![Segment::text("Local folder"), Segment::text("GitHub")],
    )
    .selected(match form.source {
        AddProjectSource::Local => 0,
        AddProjectSource::GitHub => 1,
    })
    // A running clone or add keeps its tab, so its progress and any refusal stay in view.
    .disabled(form.busy)
    .on_change(move |index, _, cx| {
        let source = match index {
            1 => AddProjectSource::GitHub,
            _ => AddProjectSource::Local,
        };
        let _ = on_change.update(cx, |shell, cx| shell.set_add_project_source(source, cx));
    })
}

/// The GitHub source's fields (SW-10): the account picker with its loading, error and no-account
/// states, the repository search with its list, and the clone progress while the clone is out.
/// The destination and the icon are shared with the local source.
fn add_project_github_body(
    dialog: &AddProjectDialog,
    shell: &WeakEntity<Shell>,
    cx: &App,
) -> Vec<AnyElement> {
    let form = &dialog.form;
    let mut rows: Vec<AnyElement> = Vec::new();
    rows.push(
        div()
            .w_full()
            .child(dialog.account.clone())
            .into_any_element(),
    );
    if form.accounts_loading {
        rows.push(quiet_line("Checking GitHub CLI accounts\u{2026}", cx));
    }
    if let Some(error) = &form.accounts_error {
        rows.push(danger_line(error.clone(), cx));
    }
    if form.accounts_loaded && form.accounts.is_empty() {
        rows.push(
            div()
                .debug_selector(|| "add-project-no-accounts".to_owned())
                .text_style(TYPE_BODY_SM)
                .text_color(cx.theme().palette.text.secondary)
                .child(
                    "No signed-in GitHub accounts yet. Sign in under Marketplace > GitHub CLI > Connection.",
                )
                .into_any_element(),
        );
    }
    rows.push(
        div()
            .w_full()
            .debug_selector(|| "add-project-repo-search".to_owned())
            .child(dialog.repo_search.clone())
            .into_any_element(),
    );
    rows.push(add_project_repo_list(dialog, shell, cx));
    if form.busy {
        rows.push(
            div()
                .debug_selector(|| "add-project-clone-progress".to_owned())
                .text_style(TYPE_BODY_SM)
                .text_color(cx.theme().palette.text.secondary)
                .child("Cloning the repository\u{2026}")
                .into_any_element(),
        );
    }
    rows
}

/// The chosen account's repositories (SW-10): distinct searching, empty, error, browse and query
/// states in a bordered, scrollable container. While a search is pending (debounce or in-flight),
/// the searching indicator appears immediately and previous results stay visible, dimmed, and
/// non-clickable.
fn add_project_repo_list(
    dialog: &AddProjectDialog,
    shell: &WeakEntity<Shell>,
    cx: &App,
) -> AnyElement {
    let form = &dialog.form;
    let p = cx.theme().palette;
    let mut container = div()
        .debug_selector(|| "add-project-repo-list".to_owned())
        .w_full()
        .rounded(px(RADIUS_MD))
        .border_1()
        .border_color(p.border.r#default)
        .bg(p.surface.raised)
        .overflow_hidden()
        .flex()
        .flex_col();

    match form.repo_list_state() {
        RepoListState::NoAccount => {
            container = container.child(
                div()
                    .debug_selector(|| "add-project-repo-no-account".to_owned())
                    .px(px(SPACE_3))
                    .py(px(SPACE_3))
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child("Choose a GitHub account to see its repositories."),
            );
        }
        RepoListState::Searching { has_previous } => {
            container = container.child(searching_repo_bar(has_previous, cx));
            if has_previous {
                container = container.child(
                    div()
                        .debug_selector(|| "add-project-repo-stale".to_owned())
                        .opacity(0.55)
                        .child(add_project_repo_rows(form, shell, false)),
                );
            }
        }
        RepoListState::Error => {
            let error = form
                .repos_error
                .clone()
                .unwrap_or_else(|| "Could not load repositories.".to_owned());
            let retry_shell = shell.clone();
            container = container.child(
                div()
                    .debug_selector(|| "add-project-repo-error".to_owned())
                    .p(px(SPACE_3))
                    .child(
                        ErrorState::new("add-project-repo-error", "Could not load repositories")
                            .variant(ErrorStateVariant::Inline)
                            .explanation(error)
                            .on_retry(move |_, cx| {
                                let _ = retry_shell
                                    .update(cx, |shell, cx| shell.retry_add_project_repos(cx));
                            }),
                    ),
            );
        }
        RepoListState::Empty => {
            let explanation = if form.repo_query.trim().is_empty() {
                "This account has no accessible repositories.".to_owned()
            } else {
                format!("No matches for \"{}\".", form.repo_query.trim())
            };
            container = container.child(
                div()
                    .debug_selector(|| "add-project-repo-empty".to_owned())
                    .p(px(SPACE_2))
                    .child(
                        EmptyState::new("add-project-repo-empty", "No repositories found")
                            .variant(EmptyStateVariant::Compact)
                            .explanation(explanation),
                    ),
            );
        }
        RepoListState::BrowseResults => {
            container = container
                .child(repo_results_header(
                    "add-project-repo-browse-header",
                    "Recent repositories",
                    repo_count_label(form.repos.len()),
                    cx,
                ))
                .child(add_project_repo_rows(form, shell, !form.busy));
        }
        RepoListState::SearchResults => {
            let heading = format!("Matching \"{}\"", form.repo_query.trim());
            container = container
                .child(repo_results_header(
                    "add-project-repo-search-header",
                    heading,
                    repo_count_label(form.repos.len()),
                    cx,
                ))
                .child(add_project_repo_rows(form, shell, !form.busy));
        }
    }

    container.into_any_element()
}

/// Immediate searching feedback shown during debounce, in-flight search, and initial account load.
fn searching_repo_bar(with_previous: bool, cx: &App) -> AnyElement {
    let p = cx.theme().palette;
    let mut bar = div()
        .id("add-project-repo-searching")
        .debug_selector(|| "add-project-repo-searching".to_owned())
        .role(Role::Status)
        .aria_label("Searching repositories\u{2026}")
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .px(px(SPACE_3))
        .py(px(if with_previous { SPACE_2 } else { SPACE_3 }))
        .text_style(TYPE_BODY_SM)
        .text_color(p.text.secondary)
        .child(
            div()
                .debug_selector(|| "add-project-repo-spinner".to_owned())
                .flex_none()
                .child(
                    Spinner::new()
                        .size(IconSize::XSmall)
                        .color(p.text.secondary),
                ),
        )
        .child("Searching repositories\u{2026}");
    if with_previous {
        bar = bar.border_b_1().border_color(p.border.subtle);
    }
    bar.into_any_element()
}

/// Header strip distinguishing initial browse results from query-filtered results.
fn repo_results_header(
    selector: &'static str,
    title: impl Into<SharedString>,
    count: String,
    cx: &App,
) -> AnyElement {
    let p = cx.theme().palette;
    div()
        .debug_selector(move || selector.to_owned())
        .flex()
        .items_center()
        .justify_between()
        .gap(px(SPACE_2))
        .px(px(SPACE_3))
        .py(px(SPACE_1))
        .border_b_1()
        .border_color(p.border.subtle)
        .text_style(TYPE_CAPTION)
        .text_color(p.text.tertiary)
        .child(div().min_w_0().truncate().child(title.into()))
        .child(div().flex_none().tabular_figures().child(count))
        .into_any_element()
}

fn repo_count_label(count: usize) -> String {
    if count == 1 {
        "1 repository".to_owned()
    } else {
        format!("{count} repositories")
    }
}

fn add_project_repo_rows(
    form: &AddProjectForm,
    shell: &WeakEntity<Shell>,
    interactive: bool,
) -> AnyElement {
    let mut rows: Vec<AnyElement> = Vec::with_capacity(form.repos.len());
    for (index, repo) in form.repos.iter().enumerate() {
        let chosen = form.repo.as_ref().is_some_and(|picked| picked == repo);
        let mut button = Button::new(format!("add-project-repo-{index}"), repo.full_name.clone())
            .variant(if chosen {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            })
            .disabled(!interactive);
        if chosen {
            button = button.leading_icon(IconName::Check);
        }
        let (shell, full_name) = (shell.clone(), repo.full_name.clone());
        rows.push(
            button
                .on_click(move |_, cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        shell.choose_add_project_repo(full_name.as_str(), cx)
                    });
                })
                .into_any_element(),
        );
    }
    div()
        .id("add-project-repo-scroll")
        .max_h(px(240.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .p(px(SPACE_2))
        .children(rows)
        .into_any_element()
}

/// A quiet line of copy inside the dialog, such as a loading or an empty state (SW-10).
fn quiet_line(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .text_style(TYPE_BODY_SM)
        .text_color(cx.theme().palette.text.secondary)
        .child(text.into())
        .into_any_element()
}

/// A line of copy in the danger colour, such as a load that failed (SW-10).
fn danger_line(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .text_style(TYPE_BODY_SM)
        .text_color(cx.theme().palette.status.danger_fg)
        .child(text.into())
        .into_any_element()
}

/// The icon row of "Add a project…": the icon button and its grid, which choose the icon the project is added with.
fn add_project_icon_row(form: &AddProjectForm, shell: &WeakEntity<Shell>) -> impl IntoElement {
    let (on_open, on_choose) = (shell.clone(), shell.clone());
    let current = match &form.icon {
        Some(ProjectIcon::Lucide { name, .. }) => Some(name.clone()),
        _ => None,
    };
    let control = ProjectIconControl::new(
        "add-project-icon",
        project_mark(&ProjectGlyph::of(form.icon.as_ref())),
        form.icon_open,
        move |open, _, cx| {
            let _ = on_open.update(cx, |shell, cx| shell.set_add_project_icon_open(open, cx));
        },
        move |choice, _, cx| {
            let _ = on_choose.update(cx, |shell, cx| shell.choose_add_project_icon(choice, cx));
        },
    )
    .current(current.as_deref())
    .refusal(form.icon_refusal.clone().map(SharedString::from))
    .reset_label("Detect from files")
    .layer(OverlayLayer::Dialog);
    div()
        .debug_selector(|| "add-project-icon".to_owned())
        .child(control)
}

/// The warning for a folder that is not a Git repository: what it loses, then Continue without Git or Cancel back
/// to the path (WS-31). Initialize Git sits under the copy when the service can run git init (`project-init-git/1`).
fn plain_folder_dialog(
    dialog: &AddProjectDialog,
    shell: &WeakEntity<Shell>,
    init_git_offered: bool,
    cx: &App,
) -> Dialog {
    let form = &dialog.form;
    let (on_continue, on_cancel) = (shell.clone(), shell.clone());
    let init_git = init_git_offered.then(|| {
        let on_init = shell.clone();
        Button::new("add-project-init-git", "Initialize Git")
            .disabled(form.busy)
            .on_click(move |_, cx| {
                let _ = on_init.update(cx, |shell, cx| shell.initialize_plain_folder_git(cx));
            })
            .into_any_element()
    });
    flow_dialog(
        "add-project-plain-folder",
        plain_folder_copy(),
        form.busy,
        form.error.as_deref().or(form.path_error.as_deref()),
        cx,
        (
            move |_: &mut Window, cx: &mut App| {
                let _ = on_continue.update(cx, |shell, cx| {
                    shell.continue_add_project_without_git(cx);
                });
            },
            move |_: &mut Window, cx: &mut App| {
                let _ = on_cancel.update(cx, |shell, cx| shell.cancel_plain_folder(cx));
            },
        ),
        init_git,
    )
}

/// The remove dialog for the flow's current stage: confirm, one waiver, or a plain refusal.
/// A destructive stage also shows the keep-branch choice, which stays off for now.
pub(super) fn remove_dialog(flow: &RemoveFlow, shell: &WeakEntity<Shell>, cx: &App) -> Dialog {
    let copy = flow.copy();
    let keep_branch = (copy.kind == DialogKind::Destructive).then(|| {
        // Shown off: the remove call has no keep flag yet (D-WS-16).
        Checkbox::new("remove-keep-branch", false)
            .label("Keep the branch")
            .helper(KEEP_BRANCH_LATER)
            .disabled(true)
            .into_any_element()
    });
    let (on_action, on_dismiss) = (shell.clone(), shell.clone());
    flow_dialog(
        "remove-workspace",
        copy,
        flow.busy(),
        flow.error(),
        cx,
        (
            move |_: &mut Window, cx: &mut App| {
                let _ = on_action.update(cx, |shell, cx| shell.confirm_remove(cx));
            },
            move |_: &mut Window, cx: &mut App| {
                let _ = on_dismiss.update(cx, |shell, cx| shell.close_remove(cx));
            },
        ),
        keep_branch,
    )
}

/// The delete-session confirm for the flow's current stage. The worktree option sits under the copy while the
/// confirm is open, and only for a worktree (a plain folder has none).
pub(super) fn session_delete_dialog(
    flow: &SessionDeleteFlow,
    shell: &WeakEntity<Shell>,
    cx: &App,
) -> Dialog {
    let copy = flow.copy();
    let confirming = flow.stage() == &SessionDeleteStage::Confirm;
    let worktree = (flow.offers_workspace() && confirming).then(|| {
        let toggle = shell.clone();
        Checkbox::new("delete-session-worktree", flow.remove_workspace())
            .label("Also remove its worktree and branch")
            .disabled(flow.busy())
            .on_change(move |checked, _: &mut Window, cx: &mut App| {
                let _ = toggle.update(cx, |shell, cx| {
                    shell.set_session_delete_remove_workspace(checked, cx);
                });
            })
            .into_any_element()
    });
    let (on_action, on_dismiss) = (shell.clone(), shell.clone());
    flow_dialog(
        "delete-session",
        copy,
        flow.busy(),
        flow.error(),
        cx,
        (
            move |_: &mut Window, cx: &mut App| {
                let _ = on_action.update(cx, |shell, cx| shell.confirm_session_delete(cx));
            },
            move |_: &mut Window, cx: &mut App| {
                let _ = on_dismiss.update(cx, |shell, cx| shell.close_session_delete(cx));
            },
        ),
        worktree,
    )
}

/// A flow's dialog: its kind picks the style, its copy names what would be lost and gives the action's
/// words, and its error, when it has one, shows under the body. `extra` sits under the copy.
pub(in crate::shell) fn flow_dialog(
    id: &'static str,
    copy: DialogCopy,
    busy: bool,
    error: Option<&str>,
    cx: &App,
    actions: (
        impl Fn(&mut Window, &mut App) + 'static,
        impl Fn(&mut Window, &mut App) + 'static,
    ),
    extra: Option<AnyElement>,
) -> Dialog {
    let theme = *cx.theme();
    let variant = match copy.kind {
        DialogKind::Destructive => DialogVariant::Destructive,
        DialogKind::Confirm => DialogVariant::Confirm,
        DialogKind::Error => DialogVariant::Error,
    };
    let (on_action, on_dismiss) = actions;
    let body = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .child(
            div()
                .text_color(theme.palette.text.secondary)
                .child(copy.body),
        )
        .children(extra);
    let mut dialog = Dialog::new(id, copy.title)
        .open(true)
        .variant(variant)
        .child(body)
        .loss(copy.loss)
        .action(copy.action)
        .busy(busy)
        .on_action(on_action)
        .on_dismiss(on_dismiss);
    if let Some(error) = error {
        dialog = dialog.error(error.to_owned());
    }
    dialog
}
