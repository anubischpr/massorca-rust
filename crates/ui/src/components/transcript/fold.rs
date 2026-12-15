//! The working steps of an agent turn, grouped into folds: each stretch of thinking, tool calls and file changes between two
//! visible rows is one fold, collapsed by default ("4 steps", MessageBlocks.md).

use gpui::SharedString;

use super::{StepState, TranscriptRow, TurnState};

/// One row of the list: a transcript row as it is, or the fold of the steps between two visible rows.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Entry {
    Row(Box<TranscriptRow>),
    Fold(Fold),
}

impl Entry {
    /// The id the list keys the entry by, and its open state is held under.
    pub fn id(&self) -> &SharedString {
        match self {
            Entry::Row(row) => row.id(),
            Entry::Fold(fold) => &fold.id,
        }
    }
}

/// The steps of one stretch of work, in order.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Fold {
    /// Named by its first step, so it keeps its id and its open state while more steps arrive.
    pub id: SharedString,
    pub steps: Vec<TranscriptRow>,
}

impl Fold {
    /// "1 step", or "4 steps".
    pub fn count_text(&self) -> String {
        match self.steps.len() {
            1 => "1 step".to_owned(),
            count => format!("{count} steps"),
        }
    }

    /// The name of the last step: a tool's name, "Thinking", or the changed file.
    pub fn last_name(&self) -> SharedString {
        self.steps.last().map(name_of).unwrap_or_default()
    }

    /// Whether a step is still running, so the fold shows its live glyph.
    pub fn running(&self) -> bool {
        self.steps.iter().any(|step| match step {
            TranscriptRow::Thinking { streaming, .. } => *streaming,
            TranscriptRow::Step { step, .. } => step.state == StepState::Running,
            _ => false,
        })
    }

    /// Number of failed tool/subagent steps collapsed inside this fold.
    pub fn failed_count(&self) -> usize {
        self.steps
            .iter()
            .filter(|step| {
                matches!(
                    step,
                    TranscriptRow::Step { step, .. } if step.state == StepState::Failed
                )
            })
            .count()
    }
}

/// Groups `rows` into entries. A step joins the fold of the stretch it sits in, and any other row ends that stretch and
/// draws as it is. Thinking without text is not drawn, so it neither shows nor ends a stretch.
pub(super) fn entries(rows: &[TranscriptRow]) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut steps = Vec::new();
    for row in rows {
        if is_empty_thinking(row) {
            continue;
        }
        if is_step(row) {
            steps.push(row.clone());
            continue;
        }
        close(&mut steps, &mut entries);
        entries.push(Entry::Row(Box::new(row.clone())));
    }
    close(&mut steps, &mut entries);
    settle_historical_folds(&mut entries);
    entries
}

/// Settles running steps and streaming thinking in any fold that precedes later prose, a user message,
/// or a completed/later turn so historical folds never render live spinners.
fn settle_historical_folds(entries: &mut [Entry]) {
    let mut later_prose_or_turn = false;
    let mut has_later_row = false;
    for entry in entries.iter_mut().rev() {
        match entry {
            Entry::Row(row) => {
                match row.as_ref() {
                    TranscriptRow::Prose { .. }
                    | TranscriptRow::Question { .. }
                    | TranscriptRow::UserMessage { .. } => {
                        later_prose_or_turn = true;
                    }
                    TranscriptRow::Turn { state, .. }
                        if *state != TurnState::Running || has_later_row =>
                    {
                        later_prose_or_turn = true;
                    }
                    _ => {}
                }
                has_later_row = true;
            }
            Entry::Fold(fold) => {
                if later_prose_or_turn {
                    for step in &mut fold.steps {
                        match step {
                            TranscriptRow::Thinking { streaming, .. } => *streaming = false,
                            TranscriptRow::Step { step, .. }
                                if step.state == StepState::Running =>
                            {
                                step.state = StepState::Done;
                            }
                            _ => {}
                        }
                    }
                }
                has_later_row = true;
            }
        }
    }
}

fn close(steps: &mut Vec<TranscriptRow>, entries: &mut Vec<Entry>) {
    let Some(first) = steps.first() else {
        return;
    };
    let id = SharedString::from(format!("{}-fold", first.id()));
    entries.push(Entry::Fold(Fold {
        id,
        steps: std::mem::take(steps),
    }));
}

/// Thinking with text, a tool or subagent step (running, done, failed, or interrupted), and a file change.
fn is_step(row: &TranscriptRow) -> bool {
    match row {
        TranscriptRow::Thinking { text, .. } => !text.is_empty(),
        TranscriptRow::Step { step, .. } => matches!(
            step.state,
            StepState::Running | StepState::Done | StepState::Failed | StepState::Interrupted
        ),
        TranscriptRow::Diff { .. } => true,
        _ => false,
    }
}

fn is_empty_thinking(row: &TranscriptRow) -> bool {
    matches!(row, TranscriptRow::Thinking { text, .. } if text.is_empty())
}

fn name_of(row: &TranscriptRow) -> SharedString {
    match row {
        TranscriptRow::Step { step, .. } => step.title.clone(),
        TranscriptRow::Diff { diff, .. } => diff.file().path.clone(),
        _ => SharedString::from("Thinking"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::transcript::{ApprovalRow, ApprovalState, StepRow};

    fn step(id: &str, title: &str, state: StepState) -> TranscriptRow {
        TranscriptRow::Step {
            id: id.into(),
            step: StepRow {
                title: title.into(),
                detail: SharedString::default(),
                state,
                output: None,
                truncated: false,
            },
        }
    }

    fn thinking(id: &str, text: &str) -> TranscriptRow {
        TranscriptRow::Thinking {
            id: id.into(),
            text: text.into(),
            streaming: false,
        }
    }

    fn prose(id: &str) -> TranscriptRow {
        TranscriptRow::Prose {
            id: id.into(),
            text: "answer".into(),
        }
    }

    fn approval(id: &str) -> TranscriptRow {
        TranscriptRow::Approval {
            id: id.into(),
            approval: ApprovalRow {
                request_id: id.into(),
                title: "Run command?".into(),
                input: "cargo test".into(),
                truncated: false,
                state: ApprovalState::Pending,
                can_always: false,
                suggestions: Vec::new(),
            },
        }
    }

    fn shape(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                Entry::Row(row) => format!("row {}", row.id()),
                Entry::Fold(fold) => format!("fold {}", fold.steps.len()),
            })
            .collect()
    }

    #[test]
    fn steps_between_two_messages_fold_into_one_entry() {
        let rows = [
            prose("question"),
            thinking("t", "plan"),
            step("r", "Read", StepState::Done),
            step("b", "Bash", StepState::Done),
            prose("answer"),
        ];
        assert_eq!(
            shape(&entries(&rows)),
            ["row question", "fold 3", "row answer"]
        );
    }

    #[test]
    fn failed_and_interrupted_steps_fold_while_permission_requests_stay_outside() {
        let rows = [
            step("a", "Read", StepState::Done),
            step("b", "Bash", StepState::Failed),
            step("c", "Edit", StepState::Interrupted),
            approval("x"),
            step("d", "Read", StepState::Running),
        ];
        let result = entries(&rows);
        assert_eq!(shape(&result), ["fold 3", "row x", "fold 1"]);
        let Entry::Fold(first_fold) = &result[0] else {
            panic!("expected fold");
        };
        assert_eq!(first_fold.failed_count(), 1);
    }

    #[test]
    fn thinking_without_text_is_not_drawn_and_does_not_split_a_fold() {
        let rows = [
            step("r", "Read", StepState::Done),
            thinking("t", ""),
            step("b", "Bash", StepState::Done),
            prose("p"),
        ];
        assert_eq!(shape(&entries(&rows)), ["fold 2", "row p"]);
    }

    #[test]
    fn a_fold_names_its_step_count_and_its_last_step() {
        let rows = [
            step("r", "Read", StepState::Done),
            step("b", "Bash", StepState::Done),
        ];
        let entries = entries(&rows);
        let Entry::Fold(fold) = &entries[0] else {
            panic!("the steps make one fold");
        };
        assert_eq!(fold.count_text(), "2 steps");
        assert_eq!(fold.last_name().as_ref(), "Bash");
        assert!(!fold.running());
    }

    #[test]
    fn a_fold_keeps_its_id_as_its_steps_arrive() {
        let first = entries(&[step("r", "Read", StepState::Running)]);
        let later = entries(&[
            step("r", "Read", StepState::Done),
            step("b", "Bash", StepState::Running),
        ]);
        assert_eq!(first[0].id(), later[0].id());
        let Entry::Fold(fold) = &later[0] else {
            panic!("the steps make one fold");
        };
        assert!(fold.running());
    }

    #[test]
    fn historical_folds_before_prose_user_or_completed_turn_stop_running() {
        let rows = [
            TranscriptRow::Thinking {
                id: "think-old".into(),
                text: "planning".into(),
                streaming: true,
            },
            step("ps-old", "PowerShell", StepState::Running),
            prose("answer-1"),
            step("ps-mid", "PowerShell", StepState::Running),
            TranscriptRow::Turn {
                id: "turn-done".into(),
                state: TurnState::Completed,
                usage: None,
            },
            step("ps-live", "PowerShell", StepState::Running),
            TranscriptRow::Turn {
                id: "turn-live".into(),
                state: TurnState::Running,
                usage: None,
            },
        ];

        let entries = entries(&rows);
        let Entry::Fold(first_fold) = &entries[0] else {
            panic!("expected first fold, got {entries:?}");
        };
        assert!(!first_fold.running());
        assert!(matches!(
            &first_fold.steps[..],
            [
                TranscriptRow::Thinking {
                    streaming: false,
                    ..
                },
                TranscriptRow::Step {
                    step: StepRow {
                        state: StepState::Done,
                        ..
                    },
                    ..
                }
            ]
        ));

        let Entry::Fold(mid_fold) = &entries[2] else {
            panic!("expected mid fold, got {entries:?}");
        };
        assert!(!mid_fold.running());

        let Entry::Fold(live_fold) = &entries[4] else {
            panic!("expected live fold, got {entries:?}");
        };
        assert!(live_fold.running());
    }

    #[test]
    fn fold_before_a_question_only_assistant_row_stops_running() {
        use crate::components::transcript::{QuestionRow, QuestionState};

        let rows = [
            TranscriptRow::Thinking {
                id: "think-q".into(),
                text: "analyzing".into(),
                streaming: true,
            },
            step("read-q", "Read", StepState::Running),
            TranscriptRow::Question {
                id: "q-0".into(),
                question: QuestionRow {
                    question_id: "q-0".into(),
                    prompt: "Which strategy?".into(),
                    context: None,
                    multi: false,
                    options: Vec::new(),
                    state: QuestionState::Pending,
                    answer_summary: None,
                },
            },
        ];

        let entries = entries(&rows);
        assert_eq!(shape(&entries), ["fold 2", "row q-0"]);
        let Entry::Fold(fold) = &entries[0] else {
            panic!("expected fold before question");
        };
        assert!(!fold.running());
    }

    #[test]
    fn task_list_rows_stay_unfolded_and_split_surrounding_folds() {
        use std::rc::Rc;

        use crate::components::task_list::{TaskItem, TaskListData, TaskStatus};

        let list = Rc::new(TaskListData::new(vec![TaskItem::new(
            "Verify",
            TaskStatus::InProgress,
        )]));
        let rows = [
            step("r1", "Read", StepState::Done),
            TranscriptRow::TaskList {
                id: "tl-1".into(),
                list,
                previous: None,
            },
            step("r2", "Bash", StepState::Done),
        ];
        assert_eq!(shape(&entries(&rows)), ["fold 1", "row tl-1", "fold 1"]);
    }
}
