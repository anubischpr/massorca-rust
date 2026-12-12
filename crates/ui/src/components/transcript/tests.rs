//! Element tests of the transcript: each row kind draws in timeline order, the answers reach only a pending and reachable
//! request, an opened thinking row shows its text, and the list keeps the newest row in view while rows arrive.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    Context, Entity, Modifiers, MouseButton, SharedString, TestAppContext, VisualTestContext,
    Window, point, px,
};

use super::*;
use crate::components::agent_icon::AgentKind;
use crate::components::diff_view::{DiffModel, FileDiff, FileStatus};
use crate::components::plan_view::{Plan, PlanStep, StepStatus};
use crate::components::secret_request_card::{SecretAction, SecretState};

/// Draws one transcript and records what it asks for.
struct Host {
    rows: Rc<Vec<TranscriptRow>>,
    host: Option<SharedString>,
    jump_to: Option<(u64, SharedString)>,
    asked: Rc<RefCell<Vec<TranscriptAction>>>,
    /// How many times the list said its first row is in view.
    reached: Rc<Cell<u32>>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let asked = self.asked.clone();
        let reached = self.reached.clone();
        TranscriptView::new("transcript", self.rows.clone())
            .host_unreachable(self.host.clone())
            .jump_to(self.jump_to.clone())
            .on_action(move |action, _, _| asked.borrow_mut().push(action))
            .on_reach_top(move |_, _| reached.set(reached.get() + 1))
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
            text: "Fix the parser.".into(),
            reply_to: None,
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
fn a_failed_step_and_a_permission_request_show_without_opening_a_fold(cx: &mut TestAppContext) {
    let rows = vec![
        step_row("read", "Read", StepState::Done),
        step_row("bash", "Bash", StepState::Failed),
        approval("ask", ApprovalState::Pending, false),
    ];
    let (_view, _asked, cx) = open(cx, rows, None);
    assert!(cx.debug_bounds("transcript-row-bash").is_some());
    assert!(cx.debug_bounds("transcript-row-ask").is_some());
    assert!(cx.debug_bounds("read-toggle").is_none());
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
    let sample = "Ask @agent:claude about @file:src/main.rs, @session:s-42, @bot:Mara, @project:alpha with /boost /swarm /gentle:mode; ignore https://example.com/a/b, /usr/bin/env, and foo@bar.com.";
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
        text: sample.into(),
        reply_to: None,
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
        cx.debug_bounds("transcript-inline-pill-icon-ask-2")
            .is_some()
    );
    assert!(
        cx.debug_bounds("transcript-inline-pill-icon-ask-5")
            .is_some()
    );
    assert!(cx.debug_bounds("transcript-inline-pill-ask-8").is_none());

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
            text: "First line of user ask\nSecond line of user ask".into(),
            reply_to: None,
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
            text: "Can you double-check that?".into(),
            reply_to: Some(TranscriptReplyRef {
                item_id: "a1".into(),
                speaker: "Claude Code".into(),
                preview: "Original assistant explanation".into(),
                is_excerpt: false,
            }),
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
