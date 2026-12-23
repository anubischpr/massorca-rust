//! Element tests of the transcript: each row kind draws in timeline order, the answers reach only a pending and reachable
//! request, an opened thinking row shows its text, and the list keeps the newest row in view while rows arrive.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    Context, Entity, Modifiers, MouseButton, ScrollDelta, ScrollEvent, SharedString,
    TestAppContext, VisualTestContext, Window, div, point, px,
};

use super::*;
use crate::components::agent_icon::AgentKind;
use crate::components::diff_view::{DiffModel, FileDiff, FileStatus};
use crate::components::plan_view::{Plan, PlanStep, StepStatus};
use crate::components::secret_request_card::{SecretAction, SecretState};
use crate::components::task_list::{TaskItem, TaskListData, TaskStatus};
use crate::theme::Theme;
use crate::tokens::Appearance;

/// Draws one transcript and records what it asks for.
struct Host {
    rows: Rc<Vec<TranscriptRow>>,
    host: Option<SharedString>,
    jump_to: Option<(u64, SharedString)>,
    agent_descriptions: Vec<(String, String)>,
    max_width: Option<f32>,
    asked: Rc<RefCell<Vec<TranscriptAction>>>,
    /// How many times the list said its first row is in view.
    reached: Rc<Cell<u32>>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let asked = self.asked.clone();
        let reached = self.reached.clone();
        let view = TranscriptView::new("transcript", self.rows.clone())
            .host_unreachable(self.host.clone())
            .agent_descriptions(self.agent_descriptions.clone())
            .jump_to(self.jump_to.clone())
            .on_action(move |action, _, _| asked.borrow_mut().push(action))
            .on_reach_top(move |_, _| reached.set(reached.get() + 1));
        if let Some(width) = self.max_width {
            div().w(px(width)).h_full().child(view).into_any_element()
        } else {
            view.into_any_element()
        }
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

type Asked = Rc<RefCell<Vec<TranscriptAction>>>;

fn open(
    cx: &mut TestAppContext,
    rows: Vec<TranscriptRow>,
    host: Option<SharedString>,
) -> (Entity<Host>, Asked, &mut VisualTestContext) {
    let asked: Asked = Rc::default();
    let sink = asked.clone();
    let (view, cx) = cx.add_window_view(|_, _| Host {
        rows: Rc::new(rows),
        host,
        jump_to: None,
        agent_descriptions: Vec::new(),
        max_width: None,
        asked: sink,
        reached: Rc::default(),
    });
    draw(cx);
    (view, asked, cx)
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not drawn"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
    draw(cx);
}

fn prose(id: &str, text: &str) -> TranscriptRow {
    TranscriptRow::Prose {
        id: id.into(),
        text: text.into(),
    }
}

fn approval(id: &str, state: ApprovalState, can_always: bool) -> TranscriptRow {
    TranscriptRow::Approval {
        id: id.into(),
        approval: ApprovalRow {
            request_id: format!("req-{id}").into(),
            title: "Run command?".into(),
            input: "cargo test".into(),
            truncated: false,
            state,
            can_always,
            suggestions: if can_always {
                vec!["Bash(cargo test) for this session".into()]
            } else {
                Vec::new()
            },
        },
    }
}

#[gpui::test]
fn text_rows_draw_in_timeline_order(cx: &mut TestAppContext) {
    let rows = vec![
        TranscriptRow::UserMessage {
            id: "ask".into(),
            attachments: Vec::new(),
            text: "Fix the parser.".into(),
            reply_to: None,
            annotations: Vec::new(),
        },
        prose("answer", "Reading the parser now."),
        TranscriptRow::Thinking {
            id: "think".into(),
            text: "The cursor is stale.".into(),
            streaming: false,
        },
        TranscriptRow::Step {
            id: "tool".into(),
            step: StepRow {
                title: "Read".into(),
                detail: "src/parser.rs".into(),
                state: StepState::Done,
                output: None,
                truncated: false,
            },
        },
        TranscriptRow::Notice {
            id: "note".into(),
            level: NoticeLevel::Warning,
            text: "Retrying the prompt.".into(),
        },
        TranscriptRow::Turn {
            id: "turn".into(),
            state: TurnState::Running,
            usage: None,
        },
    ];
    let (_view, _asked, cx) = open(cx, rows, None);

    let tops: Vec<gpui::Pixels> = [
        "transcript-row-ask",
        "transcript-row-answer",
        "transcript-row-think-fold",
        "transcript-row-note",
        "transcript-row-turn",
    ]
    .iter()
    .map(|selector| {
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is not drawn"))
            .origin
            .y
    })
    .collect();
    assert!(
        tops.windows(2).all(|pair| pair[0] < pair[1]),
        "rows out of order: {tops:?}"
    );
}

#[gpui::test]
fn a_plan_draws_in_its_row_and_a_file_change_in_its_fold(cx: &mut TestAppContext) {
    let plan = Rc::new(Plan {
        steps: vec![
            PlanStep::new("Read the spec", StepStatus::Done),
            PlanStep::new("Write the view", StepStatus::InProgress),
        ],
        document: None,
    });
    let diff = Rc::new(DiffModel::new(FileDiff {
        path: "src/parser.rs".into(),
        status: FileStatus::Modified,
        hunks: Vec::new(),
        hidden_after: Vec::new(),
    }));
    let rows = vec![
        TranscriptRow::Plan {
            id: "plan".into(),
            plan,
        },
        TranscriptRow::Diff {
            id: "diff".into(),
            diff,
            truncated: true,
        },
    ];
    let (_view, _asked, cx) = open(cx, rows, None);

    assert!(cx.debug_bounds("transcript-row-plan").is_some());
    assert!(cx.debug_bounds("transcript-row-diff-fold").is_some());
    click(cx, "diff-fold-toggle");
    assert!(cx.debug_bounds("diff-toggle").is_some());
}

#[gpui::test]
fn a_pending_approval_offers_deny_and_approve_and_always_only_when_it_can(cx: &mut TestAppContext) {
    let rows = vec![
        approval("plain", ApprovalState::Pending, false),
        approval("offered", ApprovalState::Pending, true),
    ];
    let (_view, _asked, cx) = open(cx, rows, None);

    assert!(cx.debug_bounds("button:plain-Deny").is_some());
    assert!(cx.debug_bounds("button:plain-Approve").is_some());
    assert!(cx.debug_bounds("button:plain-Always").is_none());
    assert!(cx.debug_bounds("button:offered-Always").is_some());
}

#[gpui::test]
fn choosing_approve_asks_for_the_allow_answer_to_that_request(cx: &mut TestAppContext) {
    let (_view, asked, cx) = open(
        cx,
        vec![approval("plain", ApprovalState::Pending, false)],
        None,
    );

    click(cx, "button:plain-Approve");

    assert_eq!(
        *asked.borrow(),
        vec![TranscriptAction::Answer {
            request_id: "req-plain".into(),
            answer: ApprovalAnswer::Allow,
        }]
    );
}

#[gpui::test]
fn choosing_always_asks_for_the_always_answer_when_it_is_offered(cx: &mut TestAppContext) {
    let (_view, asked, cx) = open(
        cx,
        vec![approval("offered", ApprovalState::Pending, true)],
        None,
    );

    click(cx, "button:offered-Always");

    assert_eq!(
        *asked.borrow(),
        vec![TranscriptAction::Answer {
            request_id: "req-offered".into(),
            answer: ApprovalAnswer::Always,
        }]
    );
}

fn secret(id: &str, state: SecretState, storable: bool) -> TranscriptRow {
    TranscriptRow::Secret {
        id: format!("secret-{id}").into(),
        secret: SecretRow {
            request_id: id.into(),
            name: "OPENAI_API_KEY".into(),
            title: "Claude needs a secret".into(),
            reason: Some("Calls the OpenAI API.".into()),
            scope: "for project alpha".into(),
            state,
            storable,
            host: "this PC".into(),
            focus: None,
        },
    }
}

#[gpui::test]
fn a_pending_secret_request_sends_add_and_decline_for_its_request(cx: &mut TestAppContext) {
    let (_view, asked, cx) = open(cx, vec![secret("r1", SecretState::Pending, true)], None);

    click(cx, "button:secret-r1-add");
    click(cx, "button:secret-r1-decline");

    assert_eq!(
        *asked.borrow(),
        vec![
            TranscriptAction::Secret {
                request_id: "r1".into(),
                action: SecretAction::Add,
            },
            TranscriptAction::Secret {
                request_id: "r1".into(),
                action: SecretAction::Decline,
            },
        ]
    );
}

#[gpui::test]
fn add_is_not_offered_for_a_team_scope_or_while_the_host_is_unreachable(cx: &mut TestAppContext) {
    let (_view, asked, cx) = open(cx, vec![secret("r1", SecretState::Pending, false)], None);
    click(cx, "button:secret-r1-add");
    assert!(
        asked.borrow().is_empty(),
        "a team's request cannot be stored here"
    );

    let (_view, asked, cx) = open(
        cx,
        vec![secret("r2", SecretState::Pending, true)],
        Some("the host".into()),
    );
    click(cx, "button:secret-r2-add");
    click(cx, "button:secret-r2-decline");
    assert_eq!(
        *asked.borrow(),
        vec![TranscriptAction::Secret {
            request_id: "r2".into(),
            action: SecretAction::Decline,
        }],
        "Decline still works while the host is unreachable"
    );
}

#[gpui::test]
fn a_settled_secret_request_is_a_row_whose_vault_link_asks_for_the_vault(cx: &mut TestAppContext) {
    let (_view, asked, cx) = open(cx, vec![secret("r1", SecretState::Stored, true)], None);

    assert!(cx.debug_bounds("button:secret-r1-add").is_none());
    click(cx, "link:secret-r1-vault");

    assert_eq!(
        *asked.borrow(),
        vec![TranscriptAction::Secret {
            request_id: "r1".into(),
            action: SecretAction::OpenVault,
        }]
    );
}

#[gpui::test]
fn an_unreachable_host_disables_the_answers(cx: &mut TestAppContext) {
    let (_view, asked, cx) = open(
        cx,
        vec![approval("plain", ApprovalState::Pending, true)],
        Some("VPS".into()),
    );

    click(cx, "button:plain-Approve");

    assert!(asked.borrow().is_empty());
}

#[gpui::test]
fn a_settled_approval_is_one_line_and_offers_no_answer(cx: &mut TestAppContext) {
    let rows = vec![
        approval("done", ApprovalState::Allowed, true),
        approval("cut", ApprovalState::Cancelled, true),
    ];
    let (_view, _asked, cx) = open(cx, rows, None);

    assert!(cx.debug_bounds("transcript-row-done").is_some());
    assert!(cx.debug_bounds("transcript-row-cut").is_some());
    assert!(cx.debug_bounds("button:done-Approve").is_none());
    assert!(cx.debug_bounds("button:cut-Deny").is_none());
}

#[gpui::test]
fn opening_a_thinking_row_shows_its_text(cx: &mut TestAppContext) {
    let rows = vec![TranscriptRow::Thinking {
        id: "think".into(),
        text: "The cursor is stale.".into(),
        streaming: false,
    }];
    let (_view, _asked, cx) = open(cx, rows, None);
    assert!(cx.debug_bounds("think-thinking-text").is_none());

    click(cx, "think-fold-toggle");
    click(cx, "think-thinking-toggle");
    assert!(cx.debug_bounds("think-thinking-text").is_some());

    click(cx, "think-thinking-toggle");
    assert!(cx.debug_bounds("think-thinking-text").is_none());
}

#[gpui::test]
fn the_list_keeps_the_newest_row_in_view_while_rows_arrive(cx: &mut TestAppContext) {
    let mut rows: Vec<TranscriptRow> = (0..40)
        .map(|i| prose(&format!("p{i}"), &format!("Paragraph {i}.")))
        .collect();
    let (view, _asked, cx) = open(cx, rows.clone(), None);
    assert_newest_in_view(cx, "transcript-row-p39");

    rows.push(prose("p40", "Paragraph 40."));
    view.update(cx, |host, cx| {
        host.rows = Rc::new(rows);
        cx.notify();
    });
    draw(cx);
    assert_newest_in_view(cx, "transcript-row-p40");
}

fn assert_newest_in_view(cx: &mut VisualTestContext, row: &'static str) {
    let viewport = cx
        .debug_bounds("transcript-list")
        .expect("the list is drawn");
    let newest = cx
        .debug_bounds(row)
        .unwrap_or_else(|| panic!("{row} is not drawn"));
    assert!(
        newest.bottom() <= viewport.bottom() + px(1.0),
        "{row} is below the viewport: {newest:?} in {viewport:?}"
    );
}

#[gpui::test]
fn an_always_approval_lists_what_it_would_write_and_a_plain_one_lists_nothing(
    cx: &mut TestAppContext,
) {
    let rows = vec![
        approval("plain", ApprovalState::Pending, false),
        approval("offered", ApprovalState::Pending, true),
    ];
    let (_view, _asked, cx) = open(cx, rows, None);

    assert!(cx.debug_bounds("approval-always-offered").is_some());
    assert!(cx.debug_bounds("approval-always-plain").is_none());
}

fn numbered(range: std::ops::Range<u32>) -> Vec<TranscriptRow> {
    range
        .map(|i| prose(&format!("p{i}"), &format!("Paragraph {i}.")))
        .collect()
}

#[gpui::test]
fn rows_added_above_keep_the_newest_in_view_and_ask_for_nothing(cx: &mut TestAppContext) {
    let (view, _asked, cx) = open(cx, numbered(40..80), None);
    assert_newest_in_view(cx, "transcript-row-p79");

    view.update(cx, |host, cx| {
        host.rows = Rc::new(numbered(0..80));
        cx.notify();
    });
    draw(cx);

    assert_newest_in_view(cx, "transcript-row-p79");
    assert_eq!(
        view.read_with(cx, |host, _| host.reached.get()),
        0,
        "drawing rows never asks for older ones; only a scroll to the first row does"
    );
}

#[gpui::test]
fn a_markdown_answer_draws_each_of_its_blocks(cx: &mut TestAppContext) {
    let answer = "## Archivos principales\n\n**Sentipensantes** with `code` and a [link](https://example.com).\n\n- one\n  - nested\n\n> quoted\n\n| Name | Size |\n|---|---|\n| a.html | 42 KB |\n\n```rust\nfn main() {}\n```";
    let _ = open(cx, vec![prose("answer", answer)], None);
}

#[gpui::test]
fn an_unchanged_answer_is_parsed_once_across_frames(cx: &mut TestAppContext) {
    let before = super::markdown::parses_on_this_thread();
    let (_view, _asked, cx) = open(
        cx,
        vec![prose("answer", "## Plan\n\nRead **two** files.")],
        None,
    );
    draw(cx);
    draw(cx);
    assert_eq!(super::markdown::parses_on_this_thread() - before, 1);
}

fn step_row(id: &str, title: &str, state: StepState) -> TranscriptRow {
    TranscriptRow::Step {
        id: id.into(),
        step: StepRow {
            title: title.into(),
            detail: "src/parser.rs".into(),
            state,
            output: Some("ok".into()),
            truncated: false,
        },
    }
}

#[gpui::test]
fn a_fold_of_steps_is_collapsed_until_it_is_opened(cx: &mut TestAppContext) {
    let rows = vec![
        step_row("read", "Read", StepState::Done),
        step_row("bash", "Bash", StepState::Done),
        prose("answer", "Done."),
    ];
    let (_view, _asked, cx) = open(cx, rows, None);
    assert!(cx.debug_bounds("transcript-row-read-fold").is_some());
    assert!(cx.debug_bounds("read-toggle").is_none());

    click(cx, "read-fold-toggle");
    assert!(cx.debug_bounds("read-toggle").is_some());
    assert!(cx.debug_bounds("bash-toggle").is_some());
    assert!(cx.debug_bounds("read-body").is_none());

    click(cx, "read-toggle");
    assert!(cx.debug_bounds("read-body").is_some());
}

#[gpui::test]
fn failed_and_interrupted_steps_collapse_into_fold_while_approval_stays_outside(
    cx: &mut TestAppContext,
) {
    let rows = vec![
        step_row("read", "Read", StepState::Done),
        step_row("bash", "Bash", StepState::Failed),
        step_row("lint", "Lint", StepState::Interrupted),
        approval("ask", ApprovalState::Pending, false),
    ];
    let (_view, _asked, cx) = open(cx, rows, None);
    assert!(cx.debug_bounds("transcript-row-read-fold").is_some());
    assert!(cx.debug_bounds("read-fold-failed-indicator").is_none());
    assert!(cx.debug_bounds("transcript-row-bash").is_none());
    assert!(cx.debug_bounds("transcript-row-lint").is_none());
    assert!(cx.debug_bounds("transcript-row-ask").is_some());
    assert!(cx.debug_bounds("read-toggle").is_none());

    click(cx, "read-fold-toggle");
    assert!(cx.debug_bounds("read-toggle").is_some());
    assert!(cx.debug_bounds("bash-toggle").is_some());
    assert!(cx.debug_bounds("lint-toggle").is_some());
}

#[gpui::test]
fn a_file_change_in_a_fold_opens_to_its_diff(cx: &mut TestAppContext) {
    let file = FileDiff {
        path: "src/main.rs".into(),
        status: FileStatus::Modified,
        hunks: Vec::new(),
        hidden_after: Vec::new(),
    };
    let rows = vec![TranscriptRow::Diff {
        id: "edit".into(),
        diff: Rc::new(DiffModel::new(file)),
        truncated: false,
    }];
    let (_view, _asked, cx) = open(cx, rows, None);
    click(cx, "edit-fold-toggle");
    click(cx, "edit-toggle");
    assert!(cx.debug_bounds("edit-toggle").is_some());
}

#[gpui::test]
fn user_message_parses_inline_mention_and_command_pills_with_clean_plain_text(
    cx: &mut TestAppContext,
) {
    let sample = "Ask @agent:claude about @file:src/main.rs, @folder:docs/identia, @session:s-42, @bot:Mara, @project:alpha with /boost /swarm /gentle:mode; ignore https://example.com/a/b, /usr/bin/env, and foo@bar.com.";
    let tokens = cards::parse_user_inline_tokens(sample);
    let summary: Vec<(cards::UserInlineTokenKind, &str, &str)> = tokens
        .iter()
        .map(|t| (t.kind.clone(), t.display.as_str(), &sample[t.range.clone()]))
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                cards::UserInlineTokenKind::Agent(AgentKind::Claude),
                "Claude",
                "@agent:claude"
            ),
            (
                cards::UserInlineTokenKind::File,
                "src/main.rs",
                "@file:src/main.rs"
            ),
            (
                cards::UserInlineTokenKind::Folder,
                "docs/identia",
                "@folder:docs/identia"
            ),
            (cards::UserInlineTokenKind::Session, "s-42", "@session:s-42"),
            (cards::UserInlineTokenKind::Bot, "Mara", "@bot:Mara"),
            (
                cards::UserInlineTokenKind::Project,
                "alpha",
                "@project:alpha"
            ),
            (cards::UserInlineTokenKind::Command, "/boost", "/boost"),
            (cards::UserInlineTokenKind::Command, "/swarm", "/swarm"),
            (
                cards::UserInlineTokenKind::Command,
                "/gentle:mode",
                "/gentle:mode"
            ),
        ]
    );

    let rows = vec![TranscriptRow::UserMessage {
        id: "ask".into(),
        attachments: Vec::new(),
        text: sample.into(),
        reply_to: None,
        annotations: Vec::new(),
    }];
    let (_view, _asked, cx) = open(cx, rows, None);

    for selector in [
        "transcript-inline-pill-ask-0",
        "transcript-inline-pill-ask-1",
        "transcript-inline-pill-ask-2",
        "transcript-inline-pill-ask-3",
        "transcript-inline-pill-ask-4",
        "transcript-inline-pill-ask-5",
        "transcript-inline-pill-ask-6",
        "transcript-inline-pill-ask-7",
        "transcript-inline-pill-ask-8",
    ] {
        assert!(cx.debug_bounds(selector).is_some(), "missing {selector}");
    }
    assert!(
        cx.debug_bounds("transcript-inline-pill-agent-ask-0")
            .is_some()
    );
    assert!(
        cx.debug_bounds("transcript-inline-pill-file-icon-ask-1")
            .is_some()
    );
    assert!(
        cx.debug_bounds("transcript-inline-pill-folder-icon-ask-2")
            .is_some()
    );
    assert!(
        cx.debug_bounds("transcript-inline-pill-icon-ask-3")
            .is_some()
    );
    assert!(
        cx.debug_bounds("transcript-inline-pill-icon-ask-6")
            .is_some()
    );
    assert!(cx.debug_bounds("transcript-inline-pill-ask-9").is_none());

    // Selecting across inline pills and pressing Ctrl+C copies clean original text.
    let bounds = cx
        .debug_bounds("transcript-message-text-ask")
        .expect("user message bounds");
    let start = point(bounds.left() + px(1.0), bounds.top() + px(4.0));
    let end = point(bounds.right() + px(24.0), bounds.bottom() + px(16.0));
    cx.simulate_mouse_move(start, None, Modifiers::none());
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    draw(cx);
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    let copied = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("Ctrl+C copies user message plain text");
    assert!(copied.contains("@agent:claude"));
    assert!(copied.contains("@file:src/main.rs"));
    assert!(copied.contains("/gentle:mode"));
}

#[gpui::test]
fn user_and_assistant_messages_support_copy_reply_and_floating_selection_pill_actions(
    cx: &mut TestAppContext,
) {
    let rows = vec![
        TranscriptRow::UserMessage {
            id: "u1".into(),
            attachments: Vec::new(),
            text: "First line of user ask\nSecond line of user ask".into(),
            reply_to: None,
            annotations: Vec::new(),
        },
        prose("a1", "Alpha paragraph line one\nBeta paragraph line two"),
    ];
    let (_view, asked, cx) = open(cx, rows, None);

    assert!(cx.debug_bounds("icon-button:transcript-copy-u1").is_some());
    assert!(cx.debug_bounds("icon-button:transcript-reply-u1").is_some());
    assert!(cx.debug_bounds("icon-button:transcript-copy-a1").is_some());
    assert!(cx.debug_bounds("icon-button:transcript-reply-a1").is_some());

    // Always-visible Copy copies full message when nothing is selected.
    click(cx, "icon-button:transcript-copy-a1");
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("Alpha paragraph line one\nBeta paragraph line two".to_owned())
    );

    // Always-visible Reply emits TranscriptAction::Reply for user and assistant messages.
    click(cx, "icon-button:transcript-reply-u1");
    click(cx, "icon-button:transcript-reply-a1");
    {
        let actions = asked.borrow();
        assert_eq!(actions.len(), 2);
        assert!(matches!(
            &actions[0],
            TranscriptAction::Reply {
                message_id,
                speaker,
                is_excerpt: false,
                ..
            } if message_id == "u1" && speaker == "You"
        ));
        assert!(matches!(
            &actions[1],
            TranscriptAction::Reply {
                message_id,
                is_excerpt: false,
                ..
            } if message_id == "a1"
        ));
    }
    asked.borrow_mut().clear();

    let select_assistant = |cx: &mut VisualTestContext| {
        let bounds = cx
            .debug_bounds("transcript-message-text-a1")
            .expect("assistant message bounds");
        let start = point(bounds.left() + px(1.0), bounds.top() + px(4.0));
        let end = point(bounds.right() + px(16.0), bounds.bottom() + px(8.0));
        cx.simulate_mouse_move(start, None, Modifiers::none());
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        draw(cx);
    };

    // Multiline drag selection copies via Ctrl+C, shows floating pill, and Escape dismisses it.
    select_assistant(cx);
    assert!(cx.debug_bounds("transcript-selection-pill").is_some());
    assert!(
        cx.debug_bounds("button:transcript-selection-quote")
            .is_some()
    );
    assert!(
        cx.debug_bounds("button:transcript-selection-side-question")
            .is_some()
    );
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    let copied = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("Ctrl+C copies multiline selection");
    assert!(copied.contains("Alpha paragraph"));
    assert!(copied.contains("Beta paragraph"));

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("transcript-selection-pill").is_none());

    // Quote button emits Reply with is_excerpt = true and clears pill.
    select_assistant(cx);
    click(cx, "button:transcript-selection-quote");
    assert!(cx.debug_bounds("transcript-selection-pill").is_none());

    // Side question button emits SideQuestion and clears pill.
    select_assistant(cx);
    click(cx, "button:transcript-selection-side-question");
    assert!(cx.debug_bounds("transcript-selection-pill").is_none());

    let actions = asked.borrow();
    assert_eq!(actions.len(), 2);
    assert!(matches!(
        &actions[0],
        TranscriptAction::Reply {
            message_id,
            is_excerpt: true,
            ..
        } if message_id == "a1"
    ));
    assert!(matches!(
        &actions[1],
        TranscriptAction::SideQuestion { message_id, .. } if message_id == "a1"
    ));
}

#[test]
fn jump_highlight_alpha_holds_for_500ms_then_eases_out_over_1000ms() {
    assert_eq!(highlight_alpha(Duration::ZERO, false), 1.0);
    assert_eq!(highlight_alpha(Duration::from_millis(499), false), 1.0);
    let mid = highlight_alpha(Duration::from_millis(1000), false);
    assert!(
        (mid - 0.25).abs() < 1e-4,
        "quadratic ease-out halfway through fade is 0.25, got {mid}"
    );
    assert_eq!(highlight_alpha(Duration::from_millis(1500), false), 0.0);
    assert_eq!(highlight_alpha(Duration::from_millis(2000), false), 0.0);

    // Reduced motion holds full opacity until duration expires without fade animation.
    assert_eq!(highlight_alpha(Duration::from_millis(1000), true), 1.0);
    assert_eq!(highlight_alpha(Duration::from_millis(1500), true), 0.0);
}

#[gpui::test]
fn referential_quote_card_clicks_and_external_jump_highlight_target_row(cx: &mut TestAppContext) {
    let rows = vec![
        prose("a1", "Original assistant explanation"),
        TranscriptRow::UserMessage {
            id: "u2".into(),
            attachments: Vec::new(),
            text: "Can you double-check that?".into(),
            reply_to: Some(TranscriptReplyRef {
                item_id: "a1".into(),
                speaker: "Claude Code".into(),
                preview: "Original assistant explanation".into(),
                is_excerpt: false,
            }),
            annotations: Vec::new(),
        },
    ];
    let (view, _asked, cx) = open(cx, rows, None);

    assert!(cx.debug_bounds("transcript-quote-u2").is_some());
    assert!(cx.debug_bounds("transcript-quote-bar-u2").is_some());
    assert!(cx.debug_bounds("transcript-quote-author-u2").is_some());
    assert!(cx.debug_bounds("transcript-quote-jump-u2").is_some());
    assert!(cx.debug_bounds("transcript-row-highlighted-a1").is_none());

    // Clicking the referential quote card inside the user bubble jumps to and highlights `a1`.
    click(cx, "transcript-quote-jump-u2");
    assert!(
        cx.debug_bounds("transcript-row-highlighted-a1").is_some(),
        "clicking quote card highlights referenced assistant row"
    );

    // External jump_to request highlights `u2`.
    view.update(cx, |host, cx| {
        host.jump_to = Some((1, "u2".into()));
        cx.notify();
    });
    draw(cx);
    assert!(
        cx.debug_bounds("transcript-row-highlighted-u2").is_some(),
        "external jump_to highlights target row"
    );
}

#[test]
fn prose_mention_parser_parses_prefixed_and_bare_agents_and_skips_code_and_paths() {
    let sample = concat!(
        "1. **@gentle-shell** runs `@claude` and ``@agent:codex``.\n",
        "2. Ask @CODEX, (@Claude), @antigravity:, @Gemini., @opencode!, and @cursor?\n",
        "3. Also @agent:claude @file:src/main.rs @session:s-42 @bot:Mara @project:alpha.\n",
        "4. Ignore /usr/bin/bash /boost foo@claude.com @claude.dev @claude-extra.\n",
        "```bash\n/usr/bin/bash\n@claude @gentle-shell\n```\n",
        "~~~\n@codex\n~~~"
    );
    let parsed = cards::parse_prose_inline_mentions(sample);
    let summary: Vec<(cards::UserInlineTokenKind, &str, &str)> = parsed
        .iter()
        .map(|m| (m.kind.clone(), m.display.as_str(), &sample[m.range.clone()]))
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                cards::UserInlineTokenKind::Agent(AgentKind::GentleShell),
                "Gentle Shell",
                "@gentle-shell"
            ),
            (
                cards::UserInlineTokenKind::Agent(AgentKind::Codex),
                "Codex",
                "@CODEX"
            ),
            (
                cards::UserInlineTokenKind::Agent(AgentKind::Claude),
                "Claude",
                "@Claude"
            ),
            (
                cards::UserInlineTokenKind::Agent(AgentKind::Antigravity),
                "Antigravity",
                "@antigravity"
            ),
            (
                cards::UserInlineTokenKind::Agent(AgentKind::Gemini),
                "Gemini",
                "@Gemini"
            ),
            (
                cards::UserInlineTokenKind::Agent(AgentKind::OpenCode),
                "OpenCode",
                "@opencode"
            ),
            (
                cards::UserInlineTokenKind::Agent(AgentKind::Cursor),
                "Cursor",
                "@cursor"
            ),
            (
                cards::UserInlineTokenKind::Agent(AgentKind::Claude),
                "Claude",
                "@agent:claude"
            ),
            (
                cards::UserInlineTokenKind::File,
                "src/main.rs",
                "@file:src/main.rs"
            ),
            (cards::UserInlineTokenKind::Session, "s-42", "@session:s-42"),
            (cards::UserInlineTokenKind::Bot, "Mara", "@bot:Mara"),
            (
                cards::UserInlineTokenKind::Project,
                "alpha",
                "@project:alpha"
            ),
        ]
    );
}

#[gpui::test]
fn adjacent_explicit_at_file_mentions_render_pills_in_user_and_prose_while_ignoring_emails_and_urls(
    cx: &mut TestAppContext,
) {
    let sample = "implementa el plan descrito en el archivo@file:docs/plans/2026-12-15-observaciones-ui-teamwork-swarm.md , ignore foo@bar.com and https://user@file:8080/a.";
    let user_tokens = cards::parse_user_inline_tokens(sample);
    assert_eq!(user_tokens.len(), 1);
    assert_eq!(user_tokens[0].kind, cards::UserInlineTokenKind::File);
    assert_eq!(
        user_tokens[0].display,
        "docs/plans/2026-12-15-observaciones-ui-teamwork-swarm.md"
    );
    assert_eq!(
        &sample[user_tokens[0].range.clone()],
        "@file:docs/plans/2026-12-15-observaciones-ui-teamwork-swarm.md"
    );

    let prose_sample =
        "Lee el archivo@file:docs/plan.md y revisa foo@claude.com y https://user@file:8080/a.";
    let prose_tokens = cards::parse_prose_inline_mentions(prose_sample);
    assert_eq!(prose_tokens.len(), 1);
    assert_eq!(prose_tokens[0].kind, cards::UserInlineTokenKind::File);
    assert_eq!(prose_tokens[0].display, "docs/plan.md");
    assert_eq!(
        &prose_sample[prose_tokens[0].range.clone()],
        "@file:docs/plan.md"
    );

    let rows = vec![TranscriptRow::UserMessage {
        id: "glued".into(),
        text: sample.into(),
        reply_to: None,
        annotations: Vec::new(),
        attachments: Vec::new(),
    }];
    let (_view, _asked, cx) = open(cx, rows, None);
    assert!(
        cx.debug_bounds("transcript-inline-pill-glued-0").is_some(),
        "adjacent @file pill must render in user bubble"
    );
    assert!(
        cx.debug_bounds("transcript-inline-pill-glued-1").is_none(),
        "email/url must not render extra pills"
    );
}

#[gpui::test]
fn prose_renders_agent_pills_with_icons_and_descriptions_while_preserving_inline_code(
    cx: &mut TestAppContext,
) {
    let sample = "1. **@gentle-shell** and @codex ran `/usr/bin/bash` and `@claude`.";
    let descriptions = std::collections::BTreeMap::from([(
        "gentle-shell".to_owned(),
        SharedString::from("Custom Gentle Shell catalog description."),
    )]);
    let parser = cards::ProseMentionParser {
        msg_id: "p1",
        descriptions: Some(&descriptions),
    };
    let parsed = parse_markdown(sample, &parser);
    assert_eq!(parsed.pills.len(), 2);
    assert_eq!(
        parsed.pills[0].description.as_deref(),
        Some("Custom Gentle Shell catalog description.")
    );
    assert_eq!(
        parsed.pills[1].description.as_deref(),
        cards::fallback_agent_description(AgentKind::Codex)
    );
    assert!(parsed.plain_text.contains("/usr/bin/bash"));
    assert!(parsed.plain_text.contains("@claude"));

    let asked: Asked = Rc::default();
    let (_view, cx) = cx.add_window_view(|_, _| Host {
        rows: Rc::new(vec![prose("p1", sample)]),
        host: None,
        jump_to: None,
        agent_descriptions: vec![(
            "gentle-shell".to_owned(),
            "Custom Gentle Shell catalog description.".to_owned(),
        )],
        max_width: None,
        asked: asked.clone(),
        reached: Rc::default(),
    });
    draw(cx);

    assert!(cx.debug_bounds("transcript-inline-pill-p1-0").is_some());
    assert!(
        cx.debug_bounds("transcript-inline-pill-agent-p1-0")
            .is_some()
    );
    assert!(cx.debug_bounds("transcript-inline-pill-p1-1").is_some());
    assert!(
        cx.debug_bounds("transcript-inline-pill-agent-p1-1")
            .is_some()
    );
    assert!(cx.debug_bounds("transcript-inline-pill-p1-2").is_none());
}

#[gpui::test]
fn transcript_scroll_to_latest_appears_centered_when_scrolled_up_and_resumes_tail(
    cx: &mut TestAppContext,
) {
    let rows: Vec<TranscriptRow> = (0..50)
        .map(|i| {
            prose(
                &format!("p{i}"),
                &format!("Paragraph {i} with enough text."),
            )
        })
        .collect();
    let (view, _asked, cx) = open(cx, rows.clone(), None);
    assert_newest_in_view(cx, "transcript-row-p49");
    assert!(
        cx.debug_bounds("transcript-scroll-to-latest").is_none(),
        "hidden when at bottom"
    );

    let list_bounds = cx
        .debug_bounds("transcript-list")
        .expect("transcript-list bounds");
    cx.simulate_event(ScrollEvent {
        position: list_bounds.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(400.))),
        ..Default::default()
    });
    draw(cx);

    let pill_bounds = cx
        .debug_bounds("transcript-scroll-to-latest")
        .expect("scroll-to-latest pill visible when scrolled up > 80px");
    let pill_center_x = f32::from(pill_bounds.center().x);
    let list_center_x = f32::from(list_bounds.center().x);
    assert!(
        (pill_center_x - list_center_x).abs() <= 4.0,
        "expected centered pill: pill_center_x={pill_center_x}, list_center_x={list_center_x}"
    );

    click(cx, "transcript-scroll-to-latest");
    assert!(
        cx.debug_bounds("transcript-scroll-to-latest").is_none(),
        "hidden after scrolling back to latest"
    );
    assert_newest_in_view(cx, "transcript-row-p49");

    // FollowMode::Tail stays re-engaged for newly arriving rows.
    let mut with_new = rows;
    with_new.push(prose("p50", "Paragraph 50."));
    view.update(cx, |host, cx| {
        host.rows = Rc::new(with_new);
        cx.notify();
    });
    draw(cx);
    assert_newest_in_view(cx, "transcript-row-p50");
}

#[test]
fn bubble_colors_provides_high_contrast_bold_text_and_inline_code_bg_in_both_themes() {
    for appearance in [Appearance::Dark, Appearance::Light] {
        let p = Theme::new(appearance).palette;
        let colors = bubble_colors(MessageBubbleTone::Bot, &p);
        assert_eq!(colors.inline_code_bg, p.fill.selected_raised);
        assert_ne!(colors.inline_code_bg, p.surface.canvas);
        assert!(
            colors.bold_text.contrast(p.surface.canvas) > colors.text.contrast(p.surface.canvas),
            "{appearance:?}: bold_text contrast should exceed normal text contrast"
        );
    }
}

#[test]
fn format_question_answer_handles_single_multi_and_custom_notes() {
    let options = vec![
        QuestionOption {
            label: "Fallback OTP".into(),
            description: Some("Keeps conversion".into()),
            recommended: true,
        },
        QuestionOption {
            label: "Strict block".into(),
            description: None,
            recommended: false,
        },
    ];
    let empty = std::collections::BTreeSet::new();
    assert_eq!(format_question_answer(&options, &empty, "   "), None);
    assert_eq!(
        format_question_answer(&options, &empty, "  Custom path  ").as_deref(),
        Some("Custom path")
    );
    let single = std::collections::BTreeSet::from([0]);
    assert_eq!(
        format_question_answer(&options, &single, "").as_deref(),
        Some("Fallback OTP")
    );
    assert_eq!(
        format_question_answer(&options, &single, "only after 5s").as_deref(),
        Some("Fallback OTP\n\nNote: only after 5s")
    );
    let multi = std::collections::BTreeSet::from([0, 1]);
    assert_eq!(
        format_question_answer(&options, &multi, "").as_deref(),
        Some("- Fallback OTP\n- Strict block")
    );
    assert_eq!(
        format_question_answer(&options, &multi, "with telemetry").as_deref(),
        Some("- Fallback OTP\n- Strict block\n\nNote: with telemetry")
    );
}

#[gpui::test]
fn question_card_supports_single_select_recommended_and_answered_states(cx: &mut TestAppContext) {
    let row = TranscriptRow::Question {
        id: "q1".into(),
        question: QuestionRow {
            question_id: "q1".into(),
            prompt: "How should biometric fallback behave?".into(),
            context: Some("RENIEC can spike above 8s.".into()),
            multi: false,
            options: vec![
                QuestionOption {
                    label: "Fallback to OTP".into(),
                    description: Some("Keeps onboarding flowing".into()),
                    recommended: true,
                },
                QuestionOption {
                    label: "Block signup".into(),
                    description: Some("Zero fraud risk".into()),
                    recommended: false,
                },
            ],
            state: QuestionState::Pending,
            answer_summary: None,
        },
    };
    let (view, asked, cx) = open(cx, vec![row], None);
    assert!(cx.debug_bounds("question-card-q1").is_some());
    assert!(cx.debug_bounds("question-option-q1-0").is_some());
    assert!(cx.debug_bounds("question-option-q1-1").is_some());

    // Submit without selection does nothing.
    click(cx, "button:question-submit-q1");
    assert!(asked.borrow().is_empty());

    // Select second option and submit.
    click(cx, "question-option-q1-1");
    click(cx, "button:question-submit-q1");
    assert_eq!(
        asked.borrow().as_slice(),
        &[TranscriptAction::AnswerQuestion {
            question_id: "q1".into(),
            answer: "Block signup".into(),
        }]
    );

    // One-click Skip button submits `"Skipped"`.
    asked.borrow_mut().clear();
    click(cx, "button:question-skip-q1");
    assert_eq!(
        asked.borrow().as_slice(),
        &[TranscriptAction::AnswerQuestion {
            question_id: "q1".into(),
            answer: "Skipped".into(),
        }]
    );

    // Collapse toggle hides and restores the options list cleanly.
    click(cx, "question-toggle-q1");
    assert!(cx.debug_bounds("question-option-q1-0").is_none());
    click(cx, "question-toggle-q1");
    assert!(cx.debug_bounds("question-option-q1-0").is_some());

    // Settling the row renders the compact answered card.
    view.update(cx, |host, cx| {
        host.rows = Rc::new(vec![TranscriptRow::Question {
            id: "q1".into(),
            question: QuestionRow {
                question_id: "q1".into(),
                prompt: "How should biometric fallback behave?".into(),
                context: None,
                multi: false,
                options: Vec::new(),
                state: QuestionState::Answered,
                answer_summary: Some("Fallback to OTP".into()),
            },
        }]);
        cx.notify();
    });
    draw(cx);
    assert!(cx.debug_bounds("question-card-answered-q1").is_some());
    assert!(cx.debug_bounds("question-card-q1").is_none());
}

#[gpui::test]
fn question_card_multi_select_combines_checked_options_and_respects_unreachable_host(
    cx: &mut TestAppContext,
) {
    let make_row = || TranscriptRow::Question {
        id: "q2".into(),
        question: QuestionRow {
            question_id: "q2".into(),
            prompt: "Which channels should receive alerts?".into(),
            context: None,
            multi: true,
            options: vec![
                QuestionOption {
                    label: "Email".into(),
                    description: None,
                    recommended: false,
                },
                QuestionOption {
                    label: "SMS".into(),
                    description: None,
                    recommended: false,
                },
            ],
            state: QuestionState::Pending,
            answer_summary: None,
        },
    };
    let (_view, asked, cx) = open(cx, vec![make_row()], None);
    click(cx, "question-option-q2-0");
    click(cx, "question-option-q2-1");
    click(cx, "button:question-submit-q2");
    assert_eq!(
        asked.borrow().as_slice(),
        &[TranscriptAction::AnswerQuestion {
            question_id: "q2".into(),
            answer: "- Email\n- SMS".into(),
        }]
    );

    // When host is unreachable, options, custom input, and submit are locked.
    let (_view2, asked2, cx2) = open(cx, vec![make_row()], Some("remote-box".into()));
    click(cx2, "question-option-q2-0");
    click(cx2, "question-custom-q2");
    cx2.simulate_input("blocked note");
    cx2.simulate_keystrokes("enter");
    draw(cx2);
    click(cx2, "button:question-submit-q2");
    assert!(asked2.borrow().is_empty());
}

#[gpui::test]
fn question_card_custom_field_submits_on_enter_preserves_note_on_recommended_and_locks_when_sending(
    cx: &mut TestAppContext,
) {
    cx.update(crate::components::text_field::bind_keys);
    let make_row = |state: QuestionState| TranscriptRow::Question {
        id: "q3".into(),
        question: QuestionRow {
            question_id: "q3".into(),
            prompt: "How should we handle retries?".into(),
            context: None,
            multi: false,
            options: vec![
                QuestionOption {
                    label: "Exponential backoff".into(),
                    description: Some("Reduces thundering herd".into()),
                    recommended: true,
                },
                QuestionOption {
                    label: "Fixed interval".into(),
                    description: None,
                    recommended: false,
                },
            ],
            state,
            answer_summary: None,
        },
    };
    let (view, asked, cx) = open(cx, vec![make_row(QuestionState::Pending)], None);

    // Focus the custom TextField, type a custom answer, and press Enter.
    click(cx, "question-custom-q3");
    cx.simulate_input("Jittered backoff capped at 30s");
    draw(cx);
    cx.simulate_keystrokes("enter");
    draw(cx);
    assert_eq!(
        asked.borrow().as_slice(),
        &[TranscriptAction::AnswerQuestion {
            question_id: "q3".into(),
            answer: "Jittered backoff capped at 30s".into(),
        }]
    );

    // Selecting the recommended option while a note is present and clicking Submit keeps the note attached.
    asked.borrow_mut().clear();
    click(cx, "question-option-q3-0");
    click(cx, "button:question-submit-q3");
    assert_eq!(
        asked.borrow().as_slice(),
        &[TranscriptAction::AnswerQuestion {
            question_id: "q3".into(),
            answer: "Exponential backoff\n\nNote: Jittered backoff capped at 30s".into(),
        }]
    );

    // Transitioning to `Sending` locks the custom field and blocks Enter/click submissions.
    asked.borrow_mut().clear();
    view.update(cx, |host, cx| {
        host.rows = Rc::new(vec![make_row(QuestionState::Sending)]);
        cx.notify();
    });
    draw(cx);
    click(cx, "question-custom-q3");
    cx.simulate_input(" extra");
    cx.simulate_keystrokes("enter");
    draw(cx);
    click(cx, "button:question-submit-q3");
    click(cx, "button:question-skip-q3");
    assert!(asked.borrow().is_empty());
}

#[gpui::test]
fn question_card_wraps_long_prompt_and_option_labels_inside_bounds(cx: &mut TestAppContext) {
    let row = TranscriptRow::Question {
        id: "qwrap".into(),
        question: QuestionRow {
            question_id: "qwrap".into(),
            prompt: "¿Qué debe ocurrir cuando un socio ya ha completado una validación biométrica en otra empresa de PeruLaunch?".into(),
            context: Some("El sistema actual identifica las validaciones por documento y permite compartir evidencia entre expedientes sujetos a aceptación de Camerfirma.".into()),
            multi: false,
            options: vec![
                QuestionOption {
                    label: "Reutilizar la validación biométrica existente mientras siga vigente para todos los expedientes asociados".into(),
                    description: Some("Evita capturas repetidas y costes adicionales, siempre que el documento coincida.".into()),
                    recommended: true,
                },
                QuestionOption {
                    label: "Exigir una nueva validación por cada constitución".into(),
                    description: None,
                    recommended: false,
                },
            ],
            state: QuestionState::Pending,
            answer_summary: None,
        },
    };
    let asked: Asked = Rc::default();
    let sink = asked.clone();
    let (_view, cx) = cx.add_window_view(|_, _| Host {
        rows: Rc::new(vec![row]),
        host: None,
        jump_to: None,
        agent_descriptions: Vec::new(),
        max_width: Some(420.0),
        asked: sink,
        reached: Rc::default(),
    });
    draw(cx);

    let card_bounds = cx
        .debug_bounds("question-card-qwrap")
        .expect("question card bounds");
    let toggle_bounds = cx
        .debug_bounds("question-toggle-qwrap")
        .expect("question toggle bounds");
    let prompt_bounds = cx
        .debug_bounds("question-prompt-qwrap")
        .expect("question prompt bounds");
    let option_label_bounds = cx
        .debug_bounds("question-option-label-qwrap-0")
        .expect("question option label bounds");

    assert!(
        prompt_bounds.right() <= toggle_bounds.left(),
        "prompt {prompt_bounds:?} overlaps toggle {toggle_bounds:?}"
    );
    assert!(
        prompt_bounds.right() <= card_bounds.right(),
        "prompt {prompt_bounds:?} overflows card {card_bounds:?}"
    );
    assert!(
        option_label_bounds.right() <= card_bounds.right(),
        "option label {option_label_bounds:?} overflows card {card_bounds:?}"
    );
}

#[test]
fn prose_mention_parser_detects_backticked_links_and_safe_relative_file_paths() {
    use crate::components::text_editing::layout::InlinePillTarget;

    let sample = concat!(
        "Check `src/foo.rs` and `foo.rs:42` and [`handler`](crates/ui/src/cards.rs#L88) ",
        "and docs/guide.md:10.\n",
        "Skip `/usr/bin/bash`, `cx.notify`, `v1.2.3`, https://example.com/src/main.rs, ",
        "[web](https://example.com/a.rs), and ![img](assets/logo.png).\n",
        "```\nsrc/inside_fence.rs\n```"
    );
    let parser = cards::ProseMentionParser {
        msg_id: "f1",
        descriptions: None,
    };
    let parsed = parse_markdown(sample, &parser);
    let file_pills: Vec<(&str, &str, Option<InlinePillTarget>)> = parsed
        .pills
        .iter()
        .map(|p| (p.name.as_ref(), p.kind.as_ref(), p.click_target.clone()))
        .collect();
    assert_eq!(
        file_pills,
        vec![
            (
                "src/foo.rs",
                "",
                Some(InlinePillTarget::File {
                    path: "src/foo.rs".to_owned(),
                    line: None,
                }),
            ),
            (
                "foo.rs:42",
                "",
                Some(InlinePillTarget::File {
                    path: "foo.rs".to_owned(),
                    line: Some(42),
                }),
            ),
            (
                "handler",
                "",
                Some(InlinePillTarget::File {
                    path: "crates/ui/src/cards.rs".to_owned(),
                    line: Some(88),
                }),
            ),
            (
                "docs/guide.md:10",
                "",
                Some(InlinePillTarget::File {
                    path: "docs/guide.md".to_owned(),
                    line: Some(10),
                }),
            ),
        ]
    );
}

#[gpui::test]
fn clicking_file_pills_in_prose_and_user_messages_emits_open_file_without_kind_badge(
    cx: &mut TestAppContext,
) {
    let rows = vec![
        TranscriptRow::UserMessage {
            id: "u-file".into(),
            attachments: Vec::new(),
            text: "Inspect @file:src/lib.rs:15".into(),
            reply_to: None,
            annotations: Vec::new(),
        },
        prose(
            "p-file",
            "See `src/main.rs:42` and [the router](crates/app/router.rs#L108) and docs/readme.md.",
        ),
    ];
    let (_view, asked, cx) = open(cx, rows, None);

    // Compact file pills omit the trailing kind badge.
    assert!(cx.debug_bounds("transcript-inline-pill-p-file-0").is_some());
    assert!(
        cx.debug_bounds("transcript-inline-pill-kind-p-file-0")
            .is_none()
    );
    assert!(cx.debug_bounds("transcript-inline-pill-p-file-1").is_some());
    assert!(cx.debug_bounds("transcript-inline-pill-p-file-2").is_some());

    // Hovering a clickable file pill updates SelectableMessage hover target (PointingHand cursor).
    let pill0 = cx
        .debug_bounds("transcript-inline-pill-p-file-0")
        .expect("backticked file pill bounds");
    cx.simulate_mouse_move(pill0.center(), None, Modifiers::none());
    cx.run_until_parked();
    draw(cx);

    click(cx, "transcript-inline-pill-p-file-0");
    click(cx, "transcript-inline-pill-p-file-1");
    click(cx, "transcript-inline-pill-p-file-2");
    click(cx, "transcript-inline-pill-u-file-0");

    assert_eq!(
        asked.borrow().as_slice(),
        &[
            TranscriptAction::OpenFile {
                path: "src/main.rs".into(),
                line: Some(42),
            },
            TranscriptAction::OpenFile {
                path: "crates/app/router.rs".into(),
                line: Some(108),
            },
            TranscriptAction::OpenFile {
                path: "docs/readme.md".into(),
                line: None,
            },
            TranscriptAction::OpenFile {
                path: "src/lib.rs".into(),
                line: Some(15),
            },
        ]
    );
}

#[gpui::test]
fn annotated_user_message_renders_comments_pill_and_floating_popover_with_dismiss(
    cx: &mut TestAppContext,
) {
    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8,
        0xCF, 0xC0, 0x50, 0x0F, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xA9, 0x8C, 0x21, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let preview = ElementPreview::from_png(TINY_PNG.to_vec(), 120, 40).expect("valid png");
    let rows = vec![
        prose("a0", "Make any visual comments you want."),
        TranscriptRow::UserMessage {
            id: "u-ann".into(),
            attachments: Vec::new(),
            text: "".into(),
            reply_to: None,
            annotations: vec![
                TranscriptAnnotationComment {
                    label: "Buscar".into(),
                    page_url: "http://localhost:3000/search".into(),
                    page_title: Some("Search".into()),
                    comment: "Remove the search button".into(),
                    preview: Some(preview),
                },
                TranscriptAnnotationComment {
                    label: "Input".into(),
                    page_url: "http://localhost:3000/search".into(),
                    page_title: Some("Search".into()),
                    comment: "Add search icon inside input".into(),
                    preview: None,
                },
            ],
        },
    ];
    let (_view, _asked, cx) = open(cx, rows, None);

    assert!(
        cx.debug_bounds("transcript-annotations-pill-u-ann")
            .is_some()
    );
    assert!(
        cx.debug_bounds("transcript-annotations-trigger-u-ann")
            .is_some()
    );
    assert!(cx.debug_bounds("transcript-comments-popover").is_none());

    // Clicking the trigger opens the floating Comments window with host, accordion, cards, and preview.
    click(cx, "transcript-annotations-trigger-u-ann");
    assert!(cx.debug_bounds("transcript-comments-popover").is_some());
    assert!(cx.debug_bounds("transcript-comments-host-0").is_some());
    assert!(cx.debug_bounds("transcript-comments-accordion-0").is_some());
    assert!(cx.debug_bounds("transcript-comments-card-0").is_some());
    assert!(cx.debug_bounds("transcript-comments-preview-0").is_some());
    assert!(cx.debug_bounds("transcript-comments-card-1").is_some());

    // Accordion collapses and re-expands cards.
    click(cx, "transcript-comments-accordion-0");
    assert!(cx.debug_bounds("transcript-comments-card-0").is_none());
    click(cx, "transcript-comments-accordion-0");
    assert!(cx.debug_bounds("transcript-comments-card-0").is_some());

    // Close button dismisses.
    click(cx, "transcript-comments-close");
    assert!(cx.debug_bounds("transcript-comments-popover").is_none());

    // Re-open and dismiss with Escape.
    click(cx, "transcript-annotations-trigger-u-ann");
    assert!(cx.debug_bounds("transcript-comments-popover").is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("transcript-comments-popover").is_none());

    // Re-open and dismiss by clicking outside.
    click(cx, "transcript-annotations-trigger-u-ann");
    assert!(cx.debug_bounds("transcript-comments-popover").is_some());
    let list_bounds = cx
        .debug_bounds("transcript-list")
        .expect("transcript-list bounds");
    cx.simulate_click(
        point(list_bounds.left() + px(8.0), list_bounds.top() + px(8.0)),
        Modifiers::none(),
    );
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("transcript-comments-popover").is_none());
}

#[test]
fn code_block_supports_preview_matches_markdown_text_and_untagged_only() {
    for lang in [
        None,
        Some(""),
        Some("   "),
        Some("md"),
        Some("MD"),
        Some("markdown"),
        Some("mdx"),
        Some("txt"),
        Some("text"),
        Some("plain"),
        Some("plaintext"),
        Some("prompt"),
        Some("markdown title=\"Prompt\""),
    ] {
        assert!(
            selectable::code_block_supports_preview(lang),
            "expected {lang:?} to support preview"
        );
    }

    for lang in [
        Some("rust"),
        Some("json"),
        Some("bash"),
        Some("python"),
        Some("toml"),
        Some("sql"),
    ] {
        assert!(
            !selectable::code_block_supports_preview(lang),
            "expected {lang:?} NOT to support preview"
        );
    }
}

#[test]
fn rebuild_doc_for_previews_remaps_plain_text_and_subsequent_pills() {
    let parser = ProseMentionParser {
        msg_id: "m-remap",
        descriptions: None,
    };
    let source = concat!(
        "Intro paragraph.\n\n",
        "```markdown\n",
        "# Prompt Title\n\n",
        "**Bold** and `inline`\n",
        "```\n\n",
        "Then inspect `src/lib.rs:12` now.",
    );
    let base = parse_markdown(source, &parser);
    assert_eq!(base.pills.len(), 1);
    let old_pill_text = &base.plain_text[base.pills[0].range.clone()];
    assert_eq!(old_pill_text, "`src/lib.rs:12`");

    let preview_set = std::collections::HashSet::from([0]);
    let (rebuilt, trees) = selectable::rebuild_doc_for_previews(&base, &preview_set);

    assert!(trees.contains_key(&0));
    assert_eq!(rebuilt.pills.len(), 1);
    assert_eq!(
        &rebuilt.plain_text[rebuilt.pills[0].range.clone()],
        "`src/lib.rs:12`"
    );
    assert!(rebuilt.plain_text.contains("Prompt Title"));
    assert!(rebuilt.plain_text.contains("Bold and inline"));
    assert!(!rebuilt.plain_text.contains("# Prompt Title"));
    assert!(!rebuilt.plain_text.contains("**Bold**"));
}

#[gpui::test]
fn code_block_copy_and_markdown_preview_toggle(cx: &mut TestAppContext) {
    let active_selection = Rc::new(RefCell::new(None));
    let raw_md = "# Heading\n\n**Bold** item\n\n- Bullet one";
    let raw_rust = "fn main() {\n    println!(\"hi\");\n}";
    let body = format!("```markdown\n{raw_md}\n```\n\n```rust\n{raw_rust}\n```");

    let (msg_entity, cx) = cx.add_window_view(|_, cx| {
        SelectableMessage::new(
            SelectableMessageConfig {
                id: "code-test-msg".into(),
                selector: "code-test-msg".to_owned(),
                message_id: "code-test-msg".to_owned(),
                speaker_name: "Assistant".to_owned(),
                content_fingerprint: 1,
                tone: MessageBubbleTone::Bot,
                body_token: crate::tokens::TYPE_CHAT,
                fill_width: true,
                link_feedback_prefix: "link-fb-".to_owned(),
                active_selection: active_selection.clone(),
                on_selection_change: Rc::new(|_| {}),
                on_shape: None,
            },
            &body,
            ParseMode::Markdown,
            &NoPills,
            None,
            cx,
        )
    });
    draw(cx);

    msg_entity.read_with(cx, |msg, _| {
        assert_eq!(msg.code_block_count(), 2);
        assert_eq!(msg.code_block_raw_text(0), Some(raw_md));
        assert_eq!(msg.code_block_raw_text(1), Some(raw_rust));
        assert!(!msg.is_code_block_preview(0));
        assert!(!msg.is_code_block_preview(1));
    });
    assert!(cx.debug_bounds("code-block-header-0").is_some());
    assert!(cx.debug_bounds("code-block-header-1").is_some());
    assert!(cx.debug_bounds("code-copy-0").is_some());
    assert!(cx.debug_bounds("code-copy-1").is_some());
    assert!(cx.debug_bounds("segment-label-0").is_some());
    assert!(cx.debug_bounds("segment-label-1").is_some());

    // Copy button on block 0 copies raw Markdown source in Raw mode.
    click(cx, "code-copy-0");
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some(raw_md.to_owned())
    );

    // Click "Preview" pill segment on block 0 -> toggles to Preview mode and renders formatted text.
    click(cx, "segment-label-0");
    msg_entity.read_with(cx, |msg, _| {
        assert!(msg.is_code_block_preview(0));
    });

    // Even in Preview mode, clicking Copy on block 0 copies the exact raw Markdown source verbatim.
    click(cx, "code-copy-0");
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some(raw_md.to_owned())
    );

    // Click "Raw" pill segment on block 0 -> restores Raw mode.
    click(cx, "segment-label-1");
    msg_entity.read_with(cx, |msg, _| {
        assert!(!msg.is_code_block_preview(0));
    });

    // Rust block rejects preview mode and still copies verbatim Rust code.
    msg_entity.update(cx, |msg, cx| {
        msg.set_code_block_preview(1, true, cx);
    });
    draw(cx);
    msg_entity.read_with(cx, |msg, _| {
        assert!(!msg.is_code_block_preview(1));
    });
    click(cx, "code-copy-1");
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some(raw_rust.to_owned())
    );
}

#[test]
fn plan_list_sync_detects_boundary_fold_merge_and_tail_appends() {
    let initial = vec![
        step_row("s40", "Read", StepState::Done),
        step_row("s41", "Bash", StepState::Done),
        prose("p42", "Answer 42."),
    ];
    let merged = vec![
        prose("p37", "Older 37."),
        step_row("s38", "Grep", StepState::Done),
        step_row("s39", "Glob", StepState::Done),
        step_row("s40", "Read", StepState::Done),
        step_row("s41", "Bash", StepState::Done),
        prose("p42", "Answer 42."),
    ];
    let prev_entries = fold::entries(&initial);
    let merged_entries = fold::entries(&merged);
    assert_eq!(
        plan_list_sync(&prev_entries, &merged_entries),
        ListSync::PrependAbove {
            above: 1,
            boundary_merged: true,
        }
    );

    let mut appended = initial;
    appended.push(prose("p43", "Answer 43."));
    let appended_entries = fold::entries(&appended);
    assert_eq!(
        plan_list_sync(&prev_entries, &appended_entries),
        ListSync::AppendTail { held: 2, delta: 1 }
    );
}

#[gpui::test]
fn older_batch_merging_into_first_fold_preserves_scroll_without_cascading(cx: &mut TestAppContext) {
    let mut initial = vec![
        step_row("s40", "Read", StepState::Done),
        step_row("s41", "Bash", StepState::Done),
    ];
    initial.extend(numbered(42..68));
    let (view, _asked, cx) = open(cx, initial, None);
    assert_newest_in_view(cx, "transcript-row-p67");

    let list_bounds = cx
        .debug_bounds("transcript-list")
        .expect("transcript-list bounds");
    for _ in 0..30 {
        cx.simulate_event(ScrollEvent {
            position: list_bounds.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(600.))),
            ..Default::default()
        });
        draw(cx);
        if cx.debug_bounds("transcript-row-s40-fold").is_some()
            && view.read_with(cx, |host, _| host.reached.get() > 0)
        {
            break;
        }
    }
    assert!(
        cx.debug_bounds("transcript-row-s40-fold").is_some(),
        "scrolled to first fold before loading older page"
    );
    let reached_before = view.read_with(cx, |host, _| host.reached.get());
    assert!(reached_before >= 1);

    let mut older_and_current = numbered(0..38);
    older_and_current.push(step_row("s38", "Grep", StepState::Done));
    older_and_current.push(step_row("s39", "Glob", StepState::Done));
    older_and_current.push(step_row("s40", "Read", StepState::Done));
    older_and_current.push(step_row("s41", "Bash", StepState::Done));
    older_and_current.extend(numbered(42..68));

    view.update(cx, |host, cx| {
        host.rows = Rc::new(older_and_current);
        cx.notify();
    });
    draw(cx);

    assert!(
        cx.debug_bounds("transcript-row-s38-fold").is_some(),
        "merged fold stays anchored in view"
    );
    assert!(
        cx.debug_bounds("transcript-row-p42").is_some(),
        "row right below merged fold stays in view"
    );
    assert!(
        cx.debug_bounds("transcript-row-p0").is_none(),
        "older page rows above stay off-screen instead of cascading to top"
    );
    assert!(
        cx.debug_bounds("transcript-row-p67").is_none(),
        "viewport must not jump to bottom"
    );
    assert_eq!(
        view.read_with(cx, |host, _| host.reached.get()),
        reached_before,
        "boundary fold merge must not cascade on_reach_top"
    );
}

#[gpui::test]
fn tail_appends_while_scrolled_up_preserve_scroll_position(cx: &mut TestAppContext) {
    let rows = numbered(0..50);
    let (view, _asked, cx) = open(cx, rows.clone(), None);
    assert_newest_in_view(cx, "transcript-row-p49");

    let list_bounds = cx
        .debug_bounds("transcript-list")
        .expect("transcript-list bounds");
    cx.simulate_event(ScrollEvent {
        position: list_bounds.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(600.))),
        ..Default::default()
    });
    draw(cx);

    assert!(cx.debug_bounds("transcript-scroll-to-latest").is_some());
    assert!(cx.debug_bounds("transcript-row-p49").is_none());

    let anchor_id = [
        "transcript-row-p45",
        "transcript-row-p40",
        "transcript-row-p35",
        "transcript-row-p30",
        "transcript-row-p25",
        "transcript-row-p20",
        "transcript-row-p15",
        "transcript-row-p10",
    ]
    .into_iter()
    .find_map(|selector| cx.debug_bounds(selector).map(|bounds| (selector, bounds)))
    .expect("at least one older row visible while scrolled up");

    let mut with_new = rows;
    with_new.push(prose("p50", "Paragraph 50."));
    with_new.push(prose("p51", "Paragraph 51."));
    view.update(cx, |host, cx| {
        host.rows = Rc::new(with_new);
        cx.notify();
    });
    draw(cx);

    assert!(
        cx.debug_bounds("transcript-row-p51").is_none(),
        "appending tail rows while scrolled up must not jump to bottom"
    );
    assert!(
        cx.debug_bounds("transcript-scroll-to-latest").is_some(),
        "scroll-to-latest pill remains visible"
    );
    let after_bounds = cx
        .debug_bounds(anchor_id.0)
        .expect("anchored row remains visible after tail append");
    assert_eq!(after_bounds.origin.y, anchor_id.1.origin.y);
}

#[gpui::test]
fn task_list_rows_draw_unfolded_with_inline_first_occurrence_diff_and_unchanged_states(
    cx: &mut TestAppContext,
) {
    let first = Rc::new(TaskListData::new(vec![
        TaskItem::new("Read spec", TaskStatus::InProgress).with_active_form("Reading spec"),
        TaskItem::new("Write tests", TaskStatus::Pending),
    ]));
    let second = Rc::new(TaskListData::new(vec![
        TaskItem::new("Read spec", TaskStatus::Completed),
        TaskItem::new("Write tests", TaskStatus::InProgress).with_active_form("Writing tests"),
    ]));
    let rows = vec![
        step_row("s1", "Read", StepState::Done),
        TranscriptRow::TaskList {
            id: "tl-1".into(),
            list: first.clone(),
            previous: None,
        },
        TranscriptRow::TaskList {
            id: "tl-2".into(),
            list: second.clone(),
            previous: Some(first),
        },
        TranscriptRow::TaskList {
            id: "tl-3".into(),
            list: second.clone(),
            previous: Some(second),
        },
        step_row("s2", "Bash", StepState::Done),
    ];
    let (_view, _asked, cx) = open(cx, rows, None);

    // Unfolded top-level rows sit between separate step folds.
    assert!(cx.debug_bounds("transcript-row-s1-fold").is_some());
    assert!(cx.debug_bounds("transcript-row-tl-1").is_some());
    assert!(cx.debug_bounds("transcript-row-tl-2").is_some());
    assert!(cx.debug_bounds("transcript-row-tl-3").is_some());
    assert!(cx.debug_bounds("transcript-row-s2-fold").is_some());

    // First occurrence renders full checklist without full-list toggle.
    assert!(cx.debug_bounds("tl-1-task-list-row-0").is_some());
    assert!(cx.debug_bounds("tl-1-task-list-row-1").is_some());
    assert!(cx.debug_bounds("tl-1-task-list-full-toggle").is_none());

    // Subsequent update renders diffs and collapsible "Full task list".
    assert!(cx.debug_bounds("tl-2-task-list-change-0").is_some());
    assert!(cx.debug_bounds("tl-2-task-list-change-1").is_some());
    assert!(cx.debug_bounds("tl-2-task-list-full-toggle").is_some());
    assert!(cx.debug_bounds("tl-2-task-list-full-list").is_none());

    click(cx, "tl-2-task-list-full-toggle");
    assert!(cx.debug_bounds("tl-2-task-list-full-list").is_some());

    // Identical update renders "Tasks unchanged".
    assert!(cx.debug_bounds("tl-3-task-list-unchanged").is_some());
}

#[test]
fn selectable_markdown_and_prose_mentions_respect_outer_fence_length() {
    let md = concat!(
        "````markdown\n",
        "Keep updating:\n\n",
        "```massorca-checklist\n",
        "- [ ] Item\n",
        "```\n\n",
        "Keep running after checklist `src/inside.rs`.\n",
        "````\n\n",
        "Outside `src/outside.rs`."
    );
    let parsed = parse_markdown(md, &NoPills);
    assert_eq!(parsed.blocks.len(), 2);
    assert!(matches!(
        &parsed.blocks[0],
        MdBlock::Code { language: Some(lang), text, .. }
            if lang == "markdown" && text.contains("Keep running after checklist")
    ));
    let mentions = crate::components::transcript::cards::parse_prose_inline_mentions(md);
    assert!(
        mentions.iter().all(|m| !m.display.contains("inside.rs")),
        "inner file mention must stay skipped inside 4-backtick container: {mentions:?}"
    );
    assert!(mentions.iter().any(|m| m.display == "src/outside.rs"));
}

#[test]
fn plan_list_sync_returns_unchanged_and_remeasure_range_for_same_length_diffs() {
    let initial = vec![
        prose("p1", "Paragraph 1."),
        step_row("s1", "Read", StepState::Done),
        prose("p2", "Paragraph 2."),
        prose("p3", "Paragraph 3."),
    ];
    let prev = fold::entries(&initial);
    assert_eq!(plan_list_sync(&prev, &prev), ListSync::Unchanged);

    let mut one_changed = initial.clone();
    one_changed[2] = prose("p2", "Paragraph 2 updated.");
    let next_one = fold::entries(&one_changed);
    assert_eq!(
        plan_list_sync(&prev, &next_one),
        ListSync::RemeasureRange(2..3)
    );

    let mut span_changed = initial;
    span_changed[1] = step_row("s1", "Read", StepState::Failed);
    span_changed[3] = prose("p3", "Paragraph 3 updated.");
    let next_span = fold::entries(&span_changed);
    assert_eq!(
        plan_list_sync(&prev, &next_span),
        ListSync::RemeasureRange(1..4)
    );

    let plan_a = TranscriptRow::Plan {
        id: "plan".into(),
        plan: Rc::new(Plan {
            steps: vec![PlanStep::new("Step", StepStatus::Pending)],
            document: None,
        }),
    };
    let plan_b = TranscriptRow::Plan {
        id: "plan".into(),
        plan: Rc::new(Plan {
            steps: vec![PlanStep::new("Step", StepStatus::Done)],
            document: None,
        }),
    };
    let plan_prev = fold::entries(&[plan_a]);
    let plan_next = fold::entries(&[plan_b]);
    assert_eq!(
        plan_list_sync(&plan_prev, &plan_next),
        ListSync::RemeasureRange(0..1)
    );
}

#[gpui::test]
fn prepending_older_rows_keeps_selectable_message_keys_and_skips_reparse(cx: &mut TestAppContext) {
    let before = super::markdown::parses_on_this_thread();
    let tail_rows = vec![
        TranscriptRow::UserMessage {
            id: "u2".into(),
            attachments: Vec::new(),
            text: "Follow-up question".into(),
            reply_to: None,
            annotations: Vec::new(),
        },
        prose("p2", "## Later\n\nExisting **answer**."),
    ];
    let (view, _asked, cx) = open(cx, tail_rows.clone(), None);
    assert_eq!(super::markdown::parses_on_this_thread() - before, 1);

    let mut prepended = vec![
        TranscriptRow::UserMessage {
            id: "u1".into(),
            attachments: Vec::new(),
            text: "First question".into(),
            reply_to: None,
            annotations: Vec::new(),
        },
        prose("p1", "## Earlier\n\nOlder **answer**."),
    ];
    prepended.extend(tail_rows);
    view.update(cx, |host, cx| {
        host.rows = Rc::new(prepended);
        cx.notify();
    });
    draw(cx);
    assert_eq!(
        super::markdown::parses_on_this_thread() - before,
        2,
        "only newly prepended prose row should parse Markdown when existing rows shift indices"
    );
}

#[gpui::test]
fn scroll_handler_notifies_only_on_scrolled_up_edge_transitions(cx: &mut TestAppContext) {
    let rows = numbered(0..50);
    let (_view, _asked, cx) = open(cx, rows, None);
    let list_bounds = cx
        .debug_bounds("transcript-list")
        .expect("transcript-list bounds");

    let base_notifies = scroll_edge_notifies_on_this_thread();
    // Scroll up > 80px from tail: transitions scrolled_up false -> true once.
    cx.simulate_event(ScrollEvent {
        position: list_bounds.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(200.))),
        ..Default::default()
    });
    draw(cx);
    assert!(cx.debug_bounds("transcript-scroll-to-latest").is_some());
    let after_first_scroll = scroll_edge_notifies_on_this_thread();
    assert_eq!(after_first_scroll - base_notifies, 1);

    // Additional scroll events while already scrolled up must not trigger cx.notify().
    for _ in 0..3 {
        cx.simulate_event(ScrollEvent {
            position: list_bounds.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(120.))),
            ..Default::default()
        });
        draw(cx);
    }
    assert_eq!(scroll_edge_notifies_on_this_thread(), after_first_scroll);

    // Return to latest, then scroll up again -> fires one more edge transition.
    click(cx, "transcript-scroll-to-latest");
    assert!(cx.debug_bounds("transcript-scroll-to-latest").is_none());
    cx.simulate_event(ScrollEvent {
        position: list_bounds.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(200.))),
        ..Default::default()
    });
    draw(cx);
    assert_eq!(
        scroll_edge_notifies_on_this_thread() - after_first_scroll,
        1
    );
}

#[gpui::test]
fn underfilled_viewport_auto_backfills_once_per_batch_and_stops_when_full_or_exhausted(
    cx: &mut TestAppContext,
) {
    let (view, _asked, cx) = open(cx, numbered(10..12), None);
    cx.update(|window, cx| window.simulate_next_frame(cx));
    assert_eq!(view.read_with(cx, |host, _| host.reached.get()), 1);

    // Drawing the same batch again (simulating !has_older) does not loop on_reach_top.
    draw(cx);
    cx.update(|window, cx| window.simulate_next_frame(cx));
    assert_eq!(view.read_with(cx, |host, _| host.reached.get()), 1);

    // Prepending another still-underfilled batch triggers on_reach_top once more.
    view.update(cx, |host, cx| {
        host.rows = Rc::new(numbered(8..12));
        cx.notify();
    });
    draw(cx);
    cx.update(|window, cx| window.simulate_next_frame(cx));
    assert_eq!(view.read_with(cx, |host, _| host.reached.get()), 2);

    // Filling the viewport stops auto-backfill.
    view.update(cx, |host, cx| {
        host.rows = Rc::new(numbered(0..40));
        cx.notify();
    });
    draw(cx);
    cx.update(|window, cx| window.simulate_next_frame(cx));
    assert_eq!(view.read_with(cx, |host, _| host.reached.get()), 2);
}

fn sent_attachment(path: &str, name: &str) -> TranscriptAttachment {
    TranscriptAttachment {
        path: path.into(),
        name: name.into(),
        thumbnail: None,
    }
}

#[gpui::test]
fn a_user_messages_attachments_draw_as_chips_that_ask_to_open_their_file(cx: &mut TestAppContext) {
    let rows = vec![
        TranscriptRow::UserMessage {
            id: "u-att".into(),
            text: "What is wrong here?".into(),
            reply_to: None,
            annotations: Vec::new(),
            attachments: vec![
                sent_attachment(".massorca/attachments/17-0-screen.png", "screen.png"),
                sent_attachment(".massorca/attachments/17-1-notes.txt", "notes.txt"),
            ],
        },
        TranscriptRow::UserMessage {
            id: "u-only".into(),
            text: "".into(),
            reply_to: None,
            annotations: Vec::new(),
            attachments: vec![sent_attachment(
                ".massorca/attachments/18-0-log.txt",
                "log.txt",
            )],
        },
    ];
    let (_view, asked, cx) = open(cx, rows, None);

    assert!(cx.debug_bounds("transcript-attachment-u-att-0").is_some());
    assert!(cx.debug_bounds("transcript-attachment-u-att-1").is_some());
    assert!(cx.debug_bounds("transcript-attachment-u-att-2").is_none());
    // A message sent with only a file still shows its chip, without a text body.
    assert!(cx.debug_bounds("transcript-attachment-u-only-0").is_some());
    assert!(cx.debug_bounds("transcript-message-text-u-only").is_none());
    // The text keeps its own body: the chips are not drawn as inline pills.
    assert!(cx.debug_bounds("transcript-inline-pill-u-att-0").is_none());

    click(cx, "transcript-attachment-u-att-1");
    click(cx, "transcript-attachment-u-att-0");
    assert_eq!(
        asked.borrow().as_slice(),
        &[
            TranscriptAction::OpenAttachment {
                message_id: "u-att".into(),
                path: ".massorca/attachments/17-1-notes.txt".into(),
            },
            TranscriptAction::OpenAttachment {
                message_id: "u-att".into(),
                path: ".massorca/attachments/17-0-screen.png".into(),
            },
        ]
    );

    // The keyboard reaches a chip: Tab moves onto it and Enter opens it as a click does.
    asked.borrow_mut().clear();
    for _ in 0..12 {
        cx.update(|window, cx| window.focus_next(cx));
        draw(cx);
        crate::components::button::test_support::press_key(cx, "enter");
        draw(cx);
        if asked
            .borrow()
            .iter()
            .any(|action| matches!(action, TranscriptAction::OpenAttachment { .. }))
        {
            break;
        }
    }
    let opened: Vec<_> = asked
        .borrow()
        .iter()
        .filter(|action| matches!(action, TranscriptAction::OpenAttachment { .. }))
        .cloned()
        .collect();
    assert_eq!(
        opened,
        vec![TranscriptAction::OpenAttachment {
            message_id: "u-att".into(),
            path: ".massorca/attachments/17-0-screen.png".into(),
        }],
        "the first chip is the first Tab stop of the message"
    );
}

#[test]
fn prose_mention_parser_detects_backticked_and_bare_windows_absolute_paths_in_prose_and_tables() {
    use crate::components::text_editing::layout::InlinePillTarget;

    let sample = concat!(
        "Built binary at D:\\projects\\massorca-rust\\target\\debug\\massorca-desktop.exe ",
        "and backticked `D:\\projects\\massorca-rust\\target\\debug\\massorca-desktop.exe`.\n\n",
        "| Deliverable | Path |\n",
        "| --- | --- |\n",
        "| Bare in table | D:\\projects\\massorca-rust\\target\\release\\app.exe |\n",
        "| Tight pipes |D:\\projects\\massorca-rust\\src\\main.rs:42|\n",
        "| Backticked in table | `C:\\Users\\dev\\report.pdf` |\n",
    );
    let parser = cards::ProseMentionParser {
        msg_id: "win-1",
        descriptions: None,
    };
    let parsed = parse_markdown(sample, &parser);
    let targets: Vec<Option<InlinePillTarget>> = parsed
        .pills
        .iter()
        .map(|p| p.click_target.clone())
        .collect();
    assert_eq!(
        targets,
        vec![
            Some(InlinePillTarget::File {
                path: r"D:\projects\massorca-rust\target\debug\massorca-desktop.exe".to_owned(),
                line: None,
            }),
            Some(InlinePillTarget::File {
                path: r"D:\projects\massorca-rust\target\debug\massorca-desktop.exe".to_owned(),
                line: None,
            }),
            Some(InlinePillTarget::File {
                path: r"D:\projects\massorca-rust\target\release\app.exe".to_owned(),
                line: None,
            }),
            Some(InlinePillTarget::File {
                path: r"D:\projects\massorca-rust\src\main.rs".to_owned(),
                line: Some(42),
            }),
            Some(InlinePillTarget::File {
                path: r"C:\Users\dev\report.pdf".to_owned(),
                line: None,
            }),
        ]
    );
}
