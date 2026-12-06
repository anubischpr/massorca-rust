//! The live switch of a mode in a kind without an idle state (decision 0083, amended). The run's screen is watched until the
//! kind's readiness marker shows; the switch is then typed once, as one write, and its confirm line is awaited. A screen
//! that starts working instead, or a confirm line that never shows, stops the switch with a note on the run: it is never
//! typed again. Nothing is typed while the marker is absent, so a dialog that holds the screen never receives it.

use std::thread;
use std::time::{Duration, Instant};

use crate::modes::ReadySwitch;
use crate::screen_ready::{input_is_empty, shows};

/// How long a run may take to show its readiness marker, provisioning included.
pub(crate) const READY_WAIT: Duration = Duration::from_secs(120);
/// How long the confirm line may take to show after the switch is typed.
pub(crate) const CONFIRM_WAIT: Duration = Duration::from_secs(30);
/// How often the screen is read while waiting.
pub(crate) const PACE: Duration = Duration::from_millis(250);

/// The bounds of one switch: how often the screen is read and how long each wait may last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Timing {
    pub pace: Duration,
    pub ready_wait: Duration,
    pub confirm_wait: Duration,
}

/// The bounds a live run uses.
pub(crate) const TIMING: Timing = Timing {
    pace: PACE,
    ready_wait: READY_WAIT,
    confirm_wait: CONFIRM_WAIT,
};

/// How a switch ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The confirm line showed: the mode took effect.
    Confirmed,
    /// The switch was typed, and the kind declares no confirm line to wait for.
    Typed,
    /// The switch was stopped before it could be confirmed; the text is a note for the run.
    Stopped(String),
    /// The run has no screen anymore, so nothing more is typed or read.
    Gone,
}

/// What one look at the screen decides.
enum Look {
    Done,
    Continue,
    Stop,
}

/// How a wait ended.
enum Wait {
    Done,
    Stop,
    TimedOut,
    Gone,
}

/// Polls `screen` until `look` is done with it, for at most `limit`.
fn poll(
    screen: &mut dyn FnMut() -> Option<String>,
    pace: Duration,
    limit: Duration,
    look: impl Fn(&str) -> Look,
) -> Wait {
    let started = Instant::now();
    loop {
        let Some(text) = screen() else {
            return Wait::Gone;
        };
        match look(&text) {
            Look::Done => return Wait::Done,
            Look::Stop => return Wait::Stop,
            Look::Continue => {}
        }
        if started.elapsed() >= limit {
            return Wait::TimedOut;
        }
        thread::sleep(pace);
    }
}

/// Waits for the readiness marker, types `bytes` once, then awaits the confirm line. `screen` reads the run's screen
/// (`None` once it has none) and `write` types into the run (`false` when it could not).
pub(crate) fn switch_when_ready(
    mode: &str,
    switch: &ReadySwitch,
    bytes: &[u8],
    timing: Timing,
    screen: &mut dyn FnMut() -> Option<String>,
    write: &mut dyn FnMut(&[u8]) -> bool,
) -> Outcome {
    let ready = poll(screen, timing.pace, timing.ready_wait, |text| {
        if shows(text, &switch.ready) {
            Look::Done
        } else {
            Look::Continue
        }
    });
    match ready {
        Wait::Done => {}
        Wait::TimedOut => {
            return Outcome::Stopped(format!(
                "mode {mode} was not typed: the agent showed no ready screen within {} s",
                timing.ready_wait.as_secs()
            ));
        }
        Wait::Stop | Wait::Gone => return Outcome::Gone,
    }
    // The screen is read again just before the write: the agent may have left its ready screen since, and a draft on
    // the input line would take the command into it.
    match screen() {
        None => return Outcome::Gone,
        Some(text) if !shows(&text, &switch.ready) => {
            return Outcome::Stopped(format!(
                "mode {mode} was not typed: the agent left its ready screen before the command was sent"
            ));
        }
        Some(text) if !input_is_empty(&text) => {
            return Outcome::Stopped(format!(
                "mode {mode} was not typed: the input line holds a draft, which the command would join"
            ));
        }
        Some(_) => {}
    }
    if !write(bytes) {
        return Outcome::Gone;
    }
    confirm_typed(mode, switch, timing, screen)
}

/// Waits for the confirm line of a switch that was typed. A screen that shows the readiness marker no more has started
/// working on the command as a prompt, so the switch stops there.
pub(crate) fn confirm_typed(
    mode: &str,
    switch: &ReadySwitch,
    timing: Timing,
    screen: &mut dyn FnMut() -> Option<String>,
) -> Outcome {
    let Some(confirm) = switch.confirm.as_deref() else {
        return Outcome::Typed;
    };
    let waited = poll(screen, timing.pace, timing.confirm_wait, |text| {
        if shows(text, confirm) {
            Look::Done
        } else if !shows(text, &switch.ready) {
            Look::Stop
        } else {
            Look::Continue
        }
    });
    match waited {
        Wait::Done => Outcome::Confirmed,
        Wait::Stop => Outcome::Stopped(format!(
            "mode {mode} was not confirmed: the agent started working on its command instead, and the command was not typed again"
        )),
        Wait::TimedOut => Outcome::Stopped(format!(
            "mode {mode} was typed, but its line {confirm:?} did not show within {} s; the command was not typed again",
            timing.confirm_wait.as_secs()
        )),
        Wait::Gone => Outcome::Gone,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::VecDeque;

    use super::*;

    const READY: &str = "✿ waiting for input";
    /// The marker with the empty input line under it, as the screen shows it.
    const SCREEN: &str = "✿ waiting for input\n›   type, or / for commands";
    const CONFIRM: &str = "Permissions: YOLO";

    fn switch(confirm: Option<&str>) -> ReadySwitch {
        ReadySwitch {
            text: "/gentle:mode yolo".to_owned(),
            ready: READY.to_owned(),
            confirm: confirm.map(str::to_owned),
        }
    }

    /// Timing for the tests: no pause, and short limits.
    fn quick() -> Timing {
        Timing {
            pace: Duration::ZERO,
            ready_wait: Duration::from_millis(40),
            confirm_wait: Duration::from_millis(40),
        }
    }

    /// A screen that shows `frames` in order, then keeps showing the last one.
    fn frames(frames: &[&str]) -> impl FnMut() -> Option<String> + use<> {
        let mut queue: VecDeque<String> = frames.iter().map(|frame| (*frame).to_owned()).collect();
        let mut last = String::new();
        move || {
            if let Some(next) = queue.pop_front() {
                last = next;
            }
            Some(last.clone())
        }
    }

    /// Runs one switch over `screen`, counting the writes that reached the run.
    fn run(switch: &ReadySwitch, screen: &mut dyn FnMut() -> Option<String>) -> (Outcome, usize) {
        let writes = Cell::new(0_usize);
        let outcome = switch_when_ready(
            "yolo",
            switch,
            b"/gentle:mode yolo\r",
            quick(),
            screen,
            &mut |_| {
                writes.set(writes.get() + 1);
                true
            },
        );
        (outcome, writes.get())
    }

    #[test]
    fn the_command_is_typed_once_after_the_marker_and_then_confirmed() {
        let confirmed = format!("{SCREEN}\nPermissions: YOLO");
        let mut screen = frames(&[
            "booting…",
            "update dialog: 1. Update now  > 2. Not now",
            "provisioning",
            SCREEN,
            SCREEN,
            confirmed.as_str(),
        ]);
        let (outcome, writes) = run(&switch(Some(CONFIRM)), &mut screen);
        assert_eq!(outcome, Outcome::Confirmed);
        assert_eq!(writes, 1, "typed exactly once");
    }

    #[test]
    fn nothing_is_typed_while_the_marker_never_shows() {
        let mut screen = frames(&[
            "update dialog: 1. Update now",
            "1. Update now  > 2. Not now",
        ]);
        let (outcome, writes) = run(&switch(Some(CONFIRM)), &mut screen);
        assert_eq!(
            writes, 0,
            "a dialog holds the screen: nothing typed into it"
        );
        let Outcome::Stopped(note) = outcome else {
            panic!("expected a stop, got {outcome:?}");
        };
        assert!(note.contains("no ready screen"), "{note}");
    }

    #[test]
    fn a_marker_only_in_scrollback_with_a_dialog_visible_types_nothing() {
        // The watch reads the visible rows only (core-terminal's visible_text leaves scrollback out), so the marker that
        // scrolled away is not in the screen it is given; the dialog is.
        let mut screen = frames(&["update dialog: 1. Update now  > 2. Not now"]);
        let (outcome, writes) = run(&switch(Some(CONFIRM)), &mut screen);
        assert_eq!(writes, 0, "nothing typed into a dialog");
        assert!(matches!(outcome, Outcome::Stopped(_)), "{outcome:?}");
    }

    #[test]
    fn a_screen_that_starts_working_stops_the_switch_and_is_never_retried() {
        let mut screen = frames(&[SCREEN, SCREEN, "✾ working…"]);
        let (outcome, writes) = run(&switch(Some(CONFIRM)), &mut screen);
        assert_eq!(writes, 1, "one command typed, none retried");
        let Outcome::Stopped(note) = outcome else {
            panic!("expected a stop, got {outcome:?}");
        };
        assert!(note.contains("started working"), "{note}");
    }

    #[test]
    fn a_confirm_line_that_never_shows_stops_the_switch_without_a_retry() {
        let mut screen = frames(&[SCREEN]);
        let (outcome, writes) = run(&switch(Some(CONFIRM)), &mut screen);
        assert_eq!(writes, 1);
        let Outcome::Stopped(note) = outcome else {
            panic!("expected a stop, got {outcome:?}");
        };
        assert!(note.contains("did not show"), "{note}");
    }

    #[test]
    fn a_switch_without_a_confirm_line_is_typed_and_not_awaited() {
        let mut screen = frames(&[SCREEN]);
        assert_eq!(run(&switch(None), &mut screen), (Outcome::Typed, 1));
    }

    #[test]
    fn a_run_without_a_screen_gets_nothing_typed() {
        let mut gone = || None::<String>;
        assert_eq!(run(&switch(Some(CONFIRM)), &mut gone), (Outcome::Gone, 0));
        let mut ready_then_gone = {
            let mut shown = false;
            move || {
                if shown {
                    None
                } else {
                    shown = true;
                    Some(SCREEN.to_owned())
                }
            }
        };
        let (outcome, writes) = run(&switch(Some(CONFIRM)), &mut ready_then_gone);
        assert_eq!(
            (outcome, writes),
            (Outcome::Gone, 0),
            "a screen gone before the write gets nothing typed"
        );
    }

    #[test]
    fn a_draft_on_the_input_line_stops_the_switch_without_typing() {
        let mut screen = frames(&["✿ waiting for input\n›   hello"]);
        let (outcome, writes) = run(&switch(Some(CONFIRM)), &mut screen);
        assert_eq!(writes, 0, "a draft is never joined by the command");
        let Outcome::Stopped(note) = outcome else {
            panic!("expected a stop, got {outcome:?}");
        };
        assert!(note.contains("draft"), "{note}");
    }

    #[test]
    fn a_ready_screen_gone_before_the_write_stops_the_switch_without_typing() {
        // Ready on the first read, then a dialog over the screen on the read just before the write.
        let mut screen = frames(&[SCREEN, "Gentle Shell update available\n> 2. Not now"]);
        let (outcome, writes) = run(&switch(Some(CONFIRM)), &mut screen);
        assert_eq!(writes, 0, "nothing is typed once the ready screen is gone");
        let Outcome::Stopped(note) = outcome else {
            panic!("expected a stop, got {outcome:?}");
        };
        assert!(note.contains("left its ready screen"), "{note}");
    }

    #[test]
    fn a_failed_write_ends_the_switch_as_gone() {
        let mut screen = frames(&[SCREEN]);
        let outcome = switch_when_ready(
            "yolo",
            &switch(Some(CONFIRM)),
            b"/gentle:mode yolo\r",
            quick(),
            &mut screen,
            &mut |_| false,
        );
        assert_eq!(outcome, Outcome::Gone);
    }
}
