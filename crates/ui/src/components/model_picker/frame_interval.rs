//! The effort bar's frame cadence while its top effects animate: the gaps between frames, summarised
//! every `REPORT_EVERY` gaps for the app's sink. Off unless `MASSORCA_DEBUG_FRAME_INTERVAL=1` is set.

use std::fmt;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::Global;

/// The switch, read when a picker is created. Only the value `1` turns the report on.
pub const ENV: &str = "MASSORCA_DEBUG_FRAME_INTERVAL";
/// The gaps summarised in one report.
pub const REPORT_EVERY: usize = 60;
/// A gap longer than this is a pause in the animation, not a frame interval, so it is not counted.
const PAUSE: Duration = Duration::from_millis(250);

/// The smallest, average and largest gap between frames over one report, in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameIntervalSummary {
    pub gaps: usize,
    pub min_ms: f64,
    pub avg_ms: f64,
    pub max_ms: f64,
}

/// Receives each finished summary. The app installs one that writes to its log; without one nothing is reported.
#[derive(Clone)]
pub struct FrameIntervalSink(pub Rc<dyn Fn(FrameIntervalSummary)>);

impl Global for FrameIntervalSink {}

impl fmt::Debug for FrameIntervalSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FrameIntervalSink")
    }
}

/// Whether the switch's value turns the report on.
pub fn enabled_by(value: Option<&str>) -> bool {
    value == Some("1")
}

/// The gaps of the report being collected.
#[derive(Debug, Default)]
struct Window {
    gaps: usize,
    sum_ms: f64,
    min_ms: f64,
    max_ms: f64,
}

impl Window {
    fn add(&mut self, gap_ms: f64) {
        if self.gaps == 0 {
            self.min_ms = gap_ms;
            self.max_ms = gap_ms;
        } else {
            self.min_ms = self.min_ms.min(gap_ms);
            self.max_ms = self.max_ms.max(gap_ms);
        }
        self.gaps += 1;
        self.sum_ms += gap_ms;
    }

    fn summary(&self) -> FrameIntervalSummary {
        FrameIntervalSummary {
            gaps: self.gaps,
            min_ms: self.min_ms,
            avg_ms: self.sum_ms / self.gaps as f64,
            max_ms: self.max_ms,
        }
    }
}

/// Measures the gaps between animation frames and summarises every `REPORT_EVERY` of them.
#[derive(Debug, Default)]
pub struct FrameIntervals {
    enabled: bool,
    last: Option<Instant>,
    window: Window,
}

impl FrameIntervals {
    /// Reads the switch from the environment. A picker does this once, when it is created.
    pub fn from_env() -> Self {
        Self::new(enabled_by(std::env::var(ENV).ok().as_deref()))
    }

    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            ..Self::default()
        }
    }

    /// Notes a frame drawn at `now`, and returns the summary when a report completes.
    pub fn record(&mut self, now: Instant) -> Option<FrameIntervalSummary> {
        if !self.enabled {
            return None;
        }
        let previous = self.last.replace(now)?;
        let gap = now.duration_since(previous);
        if gap > PAUSE {
            self.window = Window::default();
            return None;
        }
        self.window.add(gap.as_secs_f64() * 1000.0);
        if self.window.gaps < REPORT_EVERY {
            return None;
        }
        let summary = self.window.summary();
        self.window = Window::default();
        Some(summary)
    }

    /// Forgets the last frame, so the next gap starts a fresh run because the effect has stopped.
    pub fn reset(&mut self) {
        self.last = None;
        self.window = Window::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_turns_the_report_on_only_for_one() {
        assert!(enabled_by(Some("1")));
        assert!(!enabled_by(Some("0")));
        assert!(!enabled_by(Some("true")));
        assert!(!enabled_by(None));
    }

    #[test]
    fn a_disabled_picker_records_nothing() {
        let mut intervals = FrameIntervals::new(false);
        let start = Instant::now();
        let reports = (0..200u32)
            .filter_map(|index| intervals.record(start + Duration::from_millis(16) * index))
            .count();
        assert_eq!(reports, 0);
    }

    #[test]
    fn a_report_has_the_smallest_average_and_largest_of_sixty_gaps() {
        let mut intervals = FrameIntervals::new(true);
        let mut now = Instant::now();
        assert_eq!(
            intervals.record(now),
            None,
            "the first frame starts the run"
        );
        let mut reports = Vec::new();
        for index in 0..REPORT_EVERY {
            now += Duration::from_millis(if index % 2 == 0 { 10 } else { 20 });
            reports.extend(intervals.record(now));
        }
        assert_eq!(reports.len(), 1);
        let report = reports[0];
        assert_eq!(report.gaps, REPORT_EVERY);
        assert!((report.min_ms - 10.0).abs() < 1e-6, "min {}", report.min_ms);
        assert!((report.max_ms - 20.0).abs() < 1e-6, "max {}", report.max_ms);
        assert!((report.avg_ms - 15.0).abs() < 1e-6, "avg {}", report.avg_ms);
    }

    #[test]
    fn a_pause_is_not_counted_and_restarts_the_window() {
        let mut intervals = FrameIntervals::new(true);
        let mut now = Instant::now();
        intervals.record(now);
        for _ in 0..30 {
            now += Duration::from_millis(16);
            assert_eq!(intervals.record(now), None);
        }
        now += Duration::from_millis(400);
        assert_eq!(intervals.record(now), None, "the pause is not a gap");
        let mut reports = Vec::new();
        for _ in 0..REPORT_EVERY {
            now += Duration::from_millis(16);
            reports.extend(intervals.record(now));
        }
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].gaps, REPORT_EVERY);
        assert!((reports[0].max_ms - 16.0).abs() < 1e-6, "the pause is gone");
    }

    #[test]
    fn a_reset_does_not_count_the_gap_back_to_the_last_frame() {
        let mut intervals = FrameIntervals::new(true);
        let start = Instant::now();
        intervals.record(start);
        intervals.reset();
        let mut now = start + Duration::from_secs(10);
        assert_eq!(intervals.record(now), None);
        let mut reports = Vec::new();
        for _ in 0..REPORT_EVERY {
            now += Duration::from_millis(16);
            reports.extend(intervals.record(now));
        }
        assert_eq!(reports.len(), 1);
        assert!((reports[0].min_ms - 16.0).abs() < 1e-6, "no 10 s gap");
    }
}
