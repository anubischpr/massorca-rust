//! The effort bar's frame diagnostic, off unless `MASSORCA_DEBUG_FRAME_INTERVAL=1` is set. Every `REPORT_EVERY`
//! gaps between animation frames it reports one summary: the cadence, how long each frame took to produce from our
//! side, how many frames the animation requested, whether GPUI saw the window active and the platform in battery
//! saver, and the display refresh rate.

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{Global, IntoElement, PowerMode, Styled, ThermalState, Window, canvas, px};

/// The switch, read when a picker is created. Only the value `1` turns the report on.
pub const ENV: &str = "MASSORCA_DEBUG_FRAME_INTERVAL";
/// The gaps between animation frames summarised in one report.
pub const REPORT_EVERY: usize = 60;
/// A gap longer than this is a pause in the animation, not a frame interval, so it is not counted.
const PAUSE: Duration = Duration::from_millis(250);

/// The smallest, average and largest of one measurement over a report, in milliseconds. `count` is how many were taken.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    pub count: usize,
    pub min_ms: f64,
    pub avg_ms: f64,
    pub max_ms: f64,
}

/// One report. `gaps` is the cadence. `produce` runs from the start of an animation frame, which is its first
/// callback, just before GPUI draws it, to the end of the picker's paint in that frame. It covers the window's
/// render, layout and paint up to the picker, and not what paints after the picker or the present.
/// `render` is the picker's own render function. The counts are over the frames in the report. The platform
/// values are the last sampled ones.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameIntervalSummary {
    pub gaps: Stats,
    pub produce: Stats,
    pub render: Stats,
    /// Frames the picker's animation requested and GPUI drew.
    pub animation_frames: usize,
    /// Picker renders in the report that no animation request caused: input, a notify or a parent's re-render.
    pub other_renders: usize,
    /// Animation frames in which GPUI reported the window active.
    pub active_frames: usize,
    /// Animation frames in which the platform reported battery saver (`PowerMode::LowPower`).
    pub low_power_frames: usize,
    pub power: Option<PowerMode>,
    pub thermal: Option<ThermalState>,
    /// The display refresh rate the platform reports for the window, in hertz.
    pub refresh_hz: Option<f64>,
}

impl fmt::Display for FrameIntervalSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "effort bar frame interval gaps={} min_ms={:.2} avg_ms={:.2} max_ms={:.2} \
             produce_frames={} produce_min_ms={:.2} produce_avg_ms={:.2} produce_max_ms={:.2} \
             render_avg_ms={:.2} animation_frames={} other_renders={} active_frames={} \
             low_power_frames={} power={} thermal={} refresh_hz={}",
            self.gaps.count,
            self.gaps.min_ms,
            self.gaps.avg_ms,
            self.gaps.max_ms,
            self.produce.count,
            self.produce.min_ms,
            self.produce.avg_ms,
            self.produce.max_ms,
            self.render.avg_ms,
            self.animation_frames,
            self.other_renders,
            self.active_frames,
            self.low_power_frames,
            self.power
                .map_or_else(|| "unknown".to_owned(), |power| format!("{power:?}")),
            self.thermal
                .map_or_else(|| "unknown".to_owned(), |thermal| format!("{thermal:?}")),
            self.refresh_hz
                .map_or_else(|| "unknown".to_owned(), |hz| format!("{hz:.2}")),
        )
    }
}

/// Receives each finished report. The app installs one that writes to its log; without one nothing is reported.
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

/// What GPUI reports about the window and the platform at the start of an animation frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowSample {
    pub active: bool,
    pub power: PowerMode,
    pub thermal: ThermalState,
    pub refresh_hz: Option<f64>,
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

#[derive(Clone, Copy, Debug, Default)]
struct Accumulator {
    count: usize,
    sum_ms: f64,
    min_ms: f64,
    max_ms: f64,
}

impl Accumulator {
    fn add(&mut self, value_ms: f64) {
        if self.count == 0 {
            self.min_ms = value_ms;
            self.max_ms = value_ms;
        } else {
            self.min_ms = self.min_ms.min(value_ms);
            self.max_ms = self.max_ms.max(value_ms);
        }
        self.count += 1;
        self.sum_ms += value_ms;
    }

    fn stats(&self) -> Stats {
        if self.count == 0 {
            return Stats::default();
        }
        Stats {
            count: self.count,
            min_ms: self.min_ms,
            avg_ms: self.sum_ms / self.count as f64,
            max_ms: self.max_ms,
        }
    }
}

/// What the picker's frame callbacks, its paint and its render record, shared between them.
#[derive(Debug, Default)]
pub struct FrameSamples {
    started: Option<Instant>,
    produce: Accumulator,
    render: Accumulator,
    animation_frames: usize,
    other_renders: usize,
    active_frames: usize,
    low_power_frames: usize,
    power: Option<PowerMode>,
    thermal: Option<ThermalState>,
    refresh_hz: Option<f64>,
}

impl FrameSamples {
    /// The first callback of an animation frame. GPUI runs it just before it draws the frame.
    pub fn begin_frame(&mut self, at: Instant, sample: WindowSample) {
        self.started = Some(at);
        self.animation_frames += 1;
        if sample.active {
            self.active_frames += 1;
        }
        if sample.power == PowerMode::LowPower {
            self.low_power_frames += 1;
        }
        self.power = Some(sample.power);
        self.thermal = Some(sample.thermal);
        self.refresh_hz = sample.refresh_hz;
    }

    /// The picker's paint in the frame, which closes the production sample of an animation frame.
    pub fn end_frame(&mut self, at: Instant) {
        if let Some(started) = self.started.take() {
            self.produce.add(ms(at.saturating_duration_since(started)));
        }
    }

    /// Whether the frame being rendered began with an animation request.
    pub fn in_animation_frame(&self) -> bool {
        self.started.is_some()
    }

    /// One render of the picker, and whether an animation request caused it.
    pub fn note_render(&mut self, took: Duration, animated: bool) {
        self.render.add(ms(took));
        if !animated {
            self.other_renders += 1;
        }
    }

    /// Ends the report: the counts so far, with the gap statistics given. The counts start again from zero.
    fn take(&mut self, gaps: Stats) -> FrameIntervalSummary {
        let summary = FrameIntervalSummary {
            gaps,
            produce: self.produce.stats(),
            render: self.render.stats(),
            animation_frames: self.animation_frames,
            other_renders: self.other_renders,
            active_frames: self.active_frames,
            low_power_frames: self.low_power_frames,
            power: self.power,
            thermal: self.thermal,
            refresh_hz: self.refresh_hz,
        };
        self.produce = Accumulator::default();
        self.render = Accumulator::default();
        self.animation_frames = 0;
        self.other_renders = 0;
        self.active_frames = 0;
        self.low_power_frames = 0;
        summary
    }

    /// Forgets the counts and the frame in progress, because the effect has stopped.
    fn clear(&mut self) {
        self.started = None;
        let _ = self.take(Stats::default());
    }
}

/// The samples the picker's frame callbacks and paint share with it.
pub type SharedSamples = Rc<RefCell<FrameSamples>>;

/// A zero-size canvas at the end of the picker's overlay. Its paint closes the frame's production sample. The
/// picker adds it only while the switch is on.
pub fn frame_end_marker(samples: SharedSamples) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, _, _, _| samples.borrow_mut().end_frame(Instant::now()),
    )
    .absolute()
    .w(px(0.))
    .h(px(0.))
}

/// Collects the gaps between animation frames and reports every `REPORT_EVERY` of them.
#[derive(Debug, Default)]
pub struct FrameIntervals {
    enabled: bool,
    last: Option<Instant>,
    gaps: Accumulator,
    samples: SharedSamples,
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

    /// The shared samples while the switch is on, which the picker's overlay and frame callbacks use.
    pub fn samples(&self) -> Option<SharedSamples> {
        self.enabled.then(|| self.samples.clone())
    }

    /// Whether the frame being rendered began with an animation request.
    pub fn in_animation_frame(&self) -> bool {
        self.samples.borrow().in_animation_frame()
    }

    /// Schedules the frame's start sample. It runs in the frame GPUI draws for the picker's animation request.
    pub fn request_frame_start(&self, window: &Window) {
        if !self.enabled {
            return;
        }
        let samples = self.samples.clone();
        window.on_next_frame(move |window, cx| {
            let sample = WindowSample {
                active: window.is_window_active(),
                power: cx.power_mode(),
                thermal: cx.thermal_state(),
                refresh_hz: window
                    .refresh_interval(cx)
                    .map(|interval| 1.0 / interval.as_secs_f64()),
            };
            samples.borrow_mut().begin_frame(Instant::now(), sample);
        });
    }

    /// One animation render of the picker: where it started, how long it took, and whether an animation request
    /// caused it. Returns the report when this render completes one.
    pub fn rendered(
        &mut self,
        started: Instant,
        took: Duration,
        animated: bool,
    ) -> Option<FrameIntervalSummary> {
        if !self.enabled {
            return None;
        }
        self.samples.borrow_mut().note_render(took, animated);
        let complete = self.record_gap(started);
        complete.then(|| self.summary())
    }

    /// Forgets the last frame and the counts, because the effect has stopped.
    pub fn reset(&mut self) {
        self.last = None;
        self.gaps = Accumulator::default();
        self.samples.borrow_mut().clear();
    }

    /// Notes a gap to the previous animation frame. Returns whether the report's gaps are complete.
    fn record_gap(&mut self, now: Instant) -> bool {
        let Some(previous) = self.last.replace(now) else {
            return false;
        };
        let gap = now.duration_since(previous);
        if gap > PAUSE {
            self.gaps = Accumulator::default();
            return false;
        }
        self.gaps.add(ms(gap));
        self.gaps.count >= REPORT_EVERY
    }

    fn summary(&mut self) -> FrameIntervalSummary {
        let gaps = self.gaps.stats();
        self.gaps = Accumulator::default();
        self.samples.borrow_mut().take(gaps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(active: bool, power: PowerMode) -> WindowSample {
        WindowSample {
            active,
            power,
            thermal: ThermalState::Nominal,
            refresh_hz: Some(60.0),
        }
    }

    /// Runs `count` animation renders, `step` apart, and returns the reports they complete.
    fn animate(
        intervals: &mut FrameIntervals,
        start: Instant,
        step: Duration,
        count: usize,
    ) -> Vec<FrameIntervalSummary> {
        (0..count)
            .filter_map(|index| {
                let started = start + step * index as u32;
                intervals.rendered(started, Duration::from_millis(3), true)
            })
            .collect()
    }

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
        let reports = animate(
            &mut intervals,
            Instant::now(),
            Duration::from_millis(16),
            200,
        );
        assert!(reports.is_empty());
        assert!(intervals.samples().is_none());
    }

    #[test]
    fn a_report_has_the_smallest_average_and_largest_of_sixty_gaps() {
        let mut intervals = FrameIntervals::new(true);
        let mut now = Instant::now();
        assert_eq!(
            intervals.rendered(now, Duration::ZERO, true),
            None,
            "the first frame starts the run"
        );
        let mut reports = Vec::new();
        for index in 0..REPORT_EVERY {
            now += Duration::from_millis(if index % 2 == 0 { 10 } else { 20 });
            reports.extend(intervals.rendered(now, Duration::ZERO, true));
        }
        assert_eq!(reports.len(), 1);
        let gaps = reports[0].gaps;
        assert_eq!(gaps.count, REPORT_EVERY);
        assert!((gaps.min_ms - 10.0).abs() < 1e-6, "min {}", gaps.min_ms);
        assert!((gaps.max_ms - 20.0).abs() < 1e-6, "max {}", gaps.max_ms);
        assert!((gaps.avg_ms - 15.0).abs() < 1e-6, "avg {}", gaps.avg_ms);
    }

    #[test]
    fn a_pause_is_not_counted_and_restarts_the_window() {
        let mut intervals = FrameIntervals::new(true);
        let mut now = Instant::now();
        intervals.rendered(now, Duration::ZERO, true);
        for _ in 0..30 {
            now += Duration::from_millis(16);
            assert_eq!(intervals.rendered(now, Duration::ZERO, true), None);
        }
        now += Duration::from_millis(400);
        assert_eq!(
            intervals.rendered(now, Duration::ZERO, true),
            None,
            "the pause is not a gap"
        );
        let mut reports = Vec::new();
        for _ in 0..REPORT_EVERY {
            now += Duration::from_millis(16);
            reports.extend(intervals.rendered(now, Duration::ZERO, true));
        }
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].gaps.count, REPORT_EVERY);
        assert!(
            (reports[0].gaps.max_ms - 16.0).abs() < 1e-6,
            "the pause is gone"
        );
    }

    #[test]
    fn a_reset_does_not_count_the_gap_back_to_the_last_frame() {
        let mut intervals = FrameIntervals::new(true);
        let start = Instant::now();
        intervals.rendered(start, Duration::ZERO, true);
        intervals.reset();
        let mut now = start + Duration::from_secs(10);
        assert_eq!(intervals.rendered(now, Duration::ZERO, true), None);
        let mut reports = Vec::new();
        for _ in 0..REPORT_EVERY {
            now += Duration::from_millis(16);
            reports.extend(intervals.rendered(now, Duration::ZERO, true));
        }
        assert_eq!(reports.len(), 1);
        assert!((reports[0].gaps.min_ms - 16.0).abs() < 1e-6, "no 10 s gap");
    }

    #[test]
    fn production_runs_from_the_frame_start_to_the_picker_paint() {
        let mut samples = FrameSamples::default();
        let start = Instant::now();
        samples.begin_frame(start, sample(true, PowerMode::HighPower));
        samples.end_frame(start + Duration::from_millis(7));
        let summary = samples.take(Stats::default());
        assert_eq!(summary.produce.count, 1);
        assert!((summary.produce.avg_ms - 7.0).abs() < 1e-6);
        assert!(samples.started.is_none(), "the paint closes the frame");
    }

    #[test]
    fn a_paint_without_a_frame_start_is_not_a_sample() {
        let mut samples = FrameSamples::default();
        samples.end_frame(Instant::now());
        assert_eq!(samples.take(Stats::default()).produce.count, 0);
    }

    #[test]
    fn renders_are_split_by_whether_an_animation_request_caused_them() {
        let mut samples = FrameSamples::default();
        samples.begin_frame(Instant::now(), sample(true, PowerMode::HighPower));
        samples.note_render(Duration::from_millis(2), true);
        samples.note_render(Duration::from_millis(4), false);
        let summary = samples.take(Stats::default());
        assert_eq!(summary.animation_frames, 1);
        assert_eq!(summary.other_renders, 1);
        assert_eq!(summary.render.count, 2);
    }

    #[test]
    fn the_report_counts_active_and_battery_saver_frames_and_keeps_the_last_platform_values() {
        let mut samples = FrameSamples::default();
        let now = Instant::now();
        samples.begin_frame(now, sample(false, PowerMode::LowPower));
        samples.begin_frame(now, sample(true, PowerMode::HighPower));
        let summary = samples.take(Stats::default());
        assert_eq!(summary.animation_frames, 2);
        assert_eq!(summary.active_frames, 1);
        assert_eq!(summary.low_power_frames, 1);
        assert_eq!(summary.power, Some(PowerMode::HighPower));
        assert_eq!(summary.refresh_hz, Some(60.0));
        let next = samples.take(Stats::default());
        assert_eq!(next.animation_frames, 0, "the counts start again");
        assert_eq!(
            next.power,
            Some(PowerMode::HighPower),
            "the platform value stays"
        );
    }

    #[test]
    fn the_line_names_the_cadence_the_production_and_the_platform_state() {
        let mut intervals = FrameIntervals::new(true);
        let samples = intervals.samples().expect("enabled");
        let start = Instant::now();
        let mut report = None;
        for index in 0..=REPORT_EVERY {
            let frame_start = start + Duration::from_millis(16) * index as u32;
            samples
                .borrow_mut()
                .begin_frame(frame_start, sample(false, PowerMode::HighPower));
            samples
                .borrow_mut()
                .end_frame(frame_start + Duration::from_millis(5));
            report = report.or(intervals.rendered(frame_start, Duration::from_millis(2), true));
        }
        let line = report.expect("sixty gaps complete a report").to_string();
        assert!(
            line.starts_with("effort bar frame interval gaps=60 "),
            "{line}"
        );
        assert!(line.contains("produce_avg_ms=5.00"), "{line}");
        assert!(line.contains("active_frames=0"), "{line}");
        assert!(line.contains("power=HighPower"), "{line}");
        assert!(line.contains("refresh_hz=60.00"), "{line}");
    }
}
