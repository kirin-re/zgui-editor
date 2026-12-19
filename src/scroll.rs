//! Where the view sits over the document, and how it gets somewhere else.
//!
//! The scroll position is the editor's own, held as a fractional line in an `f64` — a
//! ten-million-line file scrolls to pixel precision, which is the reason the framework's own
//! scroll container (whose offsets are `f32` device pixels) is not used. Everything here is
//! arithmetic: the animation timer and the repaint belong to the view.

use std::time::Duration;

/// Where the view sits.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollPos {
    /// The line at the top of the view, fractionally: 2.5 is half-way down line two.
    pub line: f64,
    /// How far the text is scrolled left, in device pixels.
    pub x_px: f64,
}

/// Velocity and sampling state for touchpad momentum scrolling.
#[derive(Clone, Copy, Debug, Default)]
struct TouchMomentum {
    /// Running coast velocity, in device pixels per second.
    velocity_x: f64,
    velocity_y: f64,
    /// Whether a fling is currently coasting.
    coasting: bool,
    /// Smoothed gesture velocity while fingers are down, in device pixels per second.
    sample_vx: f64,
    sample_vy: f64,
    /// Accumulated deltas from coalesced events arriving within `SAMPLE_COALESCED`.
    pending_dx: f64,
    pending_dy: f64,
    /// Timestamp of the last non-zero gesture sample.
    last_sample: Option<Duration>,
    /// Whether `sample_vx`/`sample_vy` hold a measured sample.
    sampled: bool,
}

/// The scroll state the view drives: where it is, and where it is going.
#[derive(Clone, Copy, Debug, Default)]
pub struct ScrollState {
    /// Where the view is.
    pub pos: ScrollPos,
    /// The line the glide is heading for; equal to `pos.line` at rest.
    pub target_line: f64,
    /// Touchpad gesture sampling and coasting state.
    momentum: TouchMomentum,
}

/// How quickly the glide closes on its target: the time constant, in seconds.
///
/// After one constant about two thirds of the distance is gone; the glide reads as done in
/// roughly three. Small enough to feel immediate, large enough to read as motion.
const GLIDE_TAU: f64 = 0.075;

/// How close to the target counts as arrived, in lines.
const GLIDE_DONE: f64 = 0.002;

/// How much of a fling's speed survives one second, matching `zgui-scroll`.
const MOMENTUM_REMAINING_PER_SECOND: f64 = 0.002;

/// Speed below which a fling stops, in device pixels per second, matching `zgui-scroll`.
const MOMENTUM_STOP_SPEED: f64 = 1.0;

/// Gap between gesture samples after which the previous velocity is stale, in seconds.
const SAMPLE_STALE: f64 = 0.1;

/// Gap shorter than this is treated as coalesced and skipped when measuring speed, in seconds.
const SAMPLE_COALESCED: f64 = 0.001;

/// Delta smaller than this is ignored when sampling gesture velocity, in device pixels.
const SAMPLE_NEGLIGIBLE: f64 = 0.01;

fn stopped(vx: f64, vy: f64) -> bool {
    vx.abs() < MOMENTUM_STOP_SPEED && vy.abs() < MOMENTUM_STOP_SPEED
}

impl ScrollState {
    /// The greatest top line a document of `total` lines allows a view of `viewport` lines.
    pub fn max_top(total: usize, viewport: f64) -> f64 {
        (total as f64 - viewport).max(0.0)
    }

    /// Aims the glide `lines` further, clamped to the document.
    pub fn scroll_by(&mut self, lines: f64, total: usize, viewport: f64) {
        self.stop_coast();
        self.target_line = (self.target_line + lines).clamp(0.0, Self::max_top(total, viewport));
    }

    /// Moves the view immediately, target and all, as a trackpad's pixel deltas want.
    pub fn scroll_to(&mut self, line: f64, total: usize, viewport: f64) {
        self.stop_coast();
        let line = line.clamp(0.0, Self::max_top(total, viewport));
        self.pos.line = line;
        self.target_line = line;
    }

    /// Stops any active momentum coast.
    pub fn stop_coast(&mut self) {
        self.momentum.coasting = false;
        self.momentum.velocity_x = 0.0;
        self.momentum.velocity_y = 0.0;
    }

    /// Begins a new touchpad gesture, cancelling any running coast and clearing prior samples.
    pub fn begin_gesture(&mut self) {
        self.stop_coast();
        self.target_line = self.pos.line;
        self.reset_samples();
    }

    /// Clears touchpad velocity samples without cancelling a coast.
    pub fn reset_samples(&mut self) {
        self.momentum.sample_vx = 0.0;
        self.momentum.sample_vy = 0.0;
        self.momentum.pending_dx = 0.0;
        self.momentum.pending_dy = 0.0;
        self.momentum.last_sample = None;
        self.momentum.sampled = false;
    }

    /// Records a touchpad pixel delta `(dx, dy)` in device pixels arriving at `at`.
    pub fn record_gesture_delta(&mut self, dx: f64, dy: f64, at: Duration) {
        // A lift or idle report carries no movement; averaging it in would halve the release speed.
        if dx.abs() < SAMPLE_NEGLIGIBLE && dy.abs() < SAMPLE_NEGLIGIBLE {
            return;
        }
        let Some(last) = self.momentum.last_sample.replace(at) else {
            return;
        };
        let gap = at.saturating_sub(last).as_secs_f64();
        if gap > SAMPLE_STALE {
            self.momentum.sample_vx = 0.0;
            self.momentum.sample_vy = 0.0;
            self.momentum.pending_dx = 0.0;
            self.momentum.pending_dy = 0.0;
            self.momentum.sampled = false;
            return;
        }
        if gap < SAMPLE_COALESCED {
            self.momentum.pending_dx += dx;
            self.momentum.pending_dy += dy;
            self.momentum.last_sample = Some(last);
            return;
        }
        let total_dx = self.momentum.pending_dx + dx;
        let total_dy = self.momentum.pending_dy + dy;
        self.momentum.pending_dx = 0.0;
        self.momentum.pending_dy = 0.0;
        let weight = if self.momentum.sampled { 0.5 } else { 0.0 };
        self.momentum.sampled = true;
        self.momentum.sample_vx = weight * self.momentum.sample_vx + (1.0 - weight) * total_dx / gap;
        self.momentum.sample_vy = weight * self.momentum.sample_vy + (1.0 - weight) * total_dy / gap;
    }

    /// Ends the current touchpad gesture and starts coasting if the release velocity is fresh.
    ///
    /// Returns `true` if a coast was started.
    pub fn end_gesture(&mut self, at: Duration, coast: bool) -> bool {
        let fresh = self
            .momentum
            .last_sample
            .is_some_and(|last| at.saturating_sub(last).as_secs_f64() <= SAMPLE_STALE);
        let vx = self.momentum.sample_vx;
        let vy = self.momentum.sample_vy;
        let sampled = self.momentum.sampled;
        self.reset_samples();
        if !coast || !sampled || !fresh || stopped(vx, vy) {
            return false;
        }
        self.momentum.velocity_x = vx;
        self.momentum.velocity_y = vy;
        self.momentum.coasting = true;
        true
    }

    /// One step of the glide after `dt` seconds. Answers whether the glide still runs.
    pub fn step(&mut self, dt: f64) -> bool {
        let distance = self.target_line - self.pos.line;
        if distance.abs() < GLIDE_DONE {
            self.pos.line = self.target_line;
            return false;
        }
        let closed = 1.0 - (-dt / GLIDE_TAU).exp();
        self.pos.line += distance * closed;
        true
    }

    /// One frame step for either a wheel glide or a touchpad momentum coast.
    ///
    /// Returns `true` while either animation still needs another frame.
    pub fn step_frame(
        &mut self,
        dt: f64,
        total: usize,
        viewport: f64,
        line_height: f64,
        max_x: f64,
    ) -> bool {
        if !self.momentum.coasting {
            return self.step(dt);
        }
        let factor = MOMENTUM_REMAINING_PER_SECOND.powf(dt);
        let travelled = if dt > 0.0 {
            (1.0 - factor) / -MOMENTUM_REMAINING_PER_SECOND.ln()
        } else {
            0.0
        };
        let dy = self.momentum.velocity_y * travelled;
        let dx = self.momentum.velocity_x * travelled;

        let max_top = Self::max_top(total, viewport);
        let prev_line = self.pos.line;
        let next_line = (prev_line + dy / line_height.max(1.0)).clamp(0.0, max_top);
        self.pos.line = next_line;
        self.target_line = next_line;

        let prev_x = self.pos.x_px;
        let next_x = (prev_x + dx).clamp(0.0, max_x.max(0.0));
        self.pos.x_px = next_x;

        self.momentum.velocity_y *= factor;
        self.momentum.velocity_x *= factor;
        if (next_line - prev_line).abs() == 0.0 {
            self.momentum.velocity_y = 0.0;
        }
        if (next_x - prev_x).abs() == 0.0 {
            self.momentum.velocity_x = 0.0;
        }
        if stopped(self.momentum.velocity_x, self.momentum.velocity_y) {
            self.stop_coast();
            return false;
        }
        true
    }

    /// Whether the glide or a momentum coast has somewhere left to go.
    pub fn gliding(&self) -> bool {
        self.momentum.coasting || (self.target_line - self.pos.line).abs() >= GLIDE_DONE
    }

    /// Moves the view so line `line` is visible with `margin` lines around it, immediately.
    ///
    /// Immediately, because this follows the caret, and a caret that outruns its view while
    /// typing is worse than a jump. Answers whether anything moved.
    pub fn ensure_visible(
        &mut self,
        line: usize,
        margin: usize,
        total: usize,
        viewport: f64,
    ) -> bool {
        let line = line as f64;
        let margin = (margin as f64).min(((viewport - 1.0) / 2.0).max(0.0));
        let top = self.pos.line;
        let bottom = top + viewport - 1.0;
        let new_top = if line - margin < top {
            line - margin
        } else if line + margin > bottom {
            line + margin - viewport + 1.0
        } else {
            return false;
        };
        self.scroll_to(new_top, total, viewport);
        true
    }

    /// Scrolls horizontally so a caret at `x` device pixels is visible in a text area
    /// `width` wide, with `slack` pixels of lead. Answers whether anything moved.
    pub fn ensure_visible_x(&mut self, x: f64, width: f64, slack: f64) -> bool {
        let left = self.pos.x_px;
        let right = left + width;
        if x < left + slack {
            self.pos.x_px = (x - slack).max(0.0);
            true
        } else if x > right - slack {
            self.pos.x_px = x + slack - width;
            true
        } else {
            false
        }
    }
}

/// The vertical scrollbar's geometry, as pure arithmetic over the document and the view.
#[derive(Clone, Copy, Debug)]
pub struct Scrollbar {
    /// How tall the track is, in device pixels.
    pub track: f64,
    /// How many lines the document has.
    pub total: usize,
    /// How many lines the view shows.
    pub viewport: f64,
}

/// The least a thumb is drawn as, so a long document still leaves something to grab.
pub const MIN_THUMB: f64 = 30.0;

impl Scrollbar {
    /// Where the thumb sits for `top`, as a top offset and a height, when one is worth drawing.
    pub fn thumb(&self, top: f64) -> Option<(f64, f64)> {
        let max_top = ScrollState::max_top(self.total, self.viewport);
        if max_top <= 0.0 || self.track <= 0.0 {
            return None;
        }
        let span = (self.viewport / self.total as f64).clamp(0.0, 1.0);
        let height = (self.track * span).max(MIN_THUMB).min(self.track);
        let position = (top / max_top).clamp(0.0, 1.0);
        Some(((self.track - height) * position, height))
    }

    /// The top line a thumb dragged so its own top sits at `y` asks for.
    pub fn line_at(&self, y: f64) -> f64 {
        let Some((_, height)) = self.thumb(0.0) else {
            return 0.0;
        };
        let travel = (self.track - height).max(1.0);
        let position = (y / travel).clamp(0.0, 1.0);
        position * ScrollState::max_top(self.total, self.viewport)
    }
}

/// Lines per second an out-of-view drag scrolls, growing with how far outside the pointer is.
pub fn autoscroll_rate(overshoot_px: f64, line_height: f64) -> f64 {
    let lines_out = overshoot_px / line_height.max(1.0);
    (lines_out * 10.0).clamp(6.0, 150.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_glide_converges_and_stops() {
        let mut scroll = ScrollState::default();
        scroll.scroll_by(100.0, 1000, 40.0);
        let mut steps = 0;
        while scroll.step(0.008) {
            steps += 1;
            assert!(steps < 1000, "the glide must settle");
        }
        assert!((scroll.pos.line - 100.0).abs() < 0.01);
        assert!(!scroll.gliding());
    }

    #[test]
    fn scrolling_clamps_to_the_document() {
        let mut scroll = ScrollState::default();
        scroll.scroll_by(-10.0, 100, 40.0);
        assert_eq!(scroll.target_line, 0.0);
        scroll.scroll_by(1000.0, 100, 40.0);
        assert_eq!(scroll.target_line, 60.0);
    }

    #[test]
    fn a_short_document_does_not_scroll() {
        let mut scroll = ScrollState::default();
        scroll.scroll_by(10.0, 5, 40.0);
        assert_eq!(scroll.target_line, 0.0);
    }

    #[test]
    fn ensure_visible_moves_only_when_needed() {
        let mut scroll = ScrollState::default();
        assert!(!scroll.ensure_visible(10, 0, 1000, 40.0), "already visible");
        assert!(scroll.ensure_visible(50, 0, 1000, 40.0));
        assert_eq!(scroll.pos.line, 11.0, "the line sits at the bottom edge");
        assert!(scroll.ensure_visible(5, 0, 1000, 40.0));
        assert_eq!(scroll.pos.line, 5.0, "the line sits at the top edge");
    }

    #[test]
    fn ensure_visible_honours_the_margin() {
        let mut scroll = ScrollState::default();
        assert!(scroll.ensure_visible(39, 3, 1000, 40.0));
        assert_eq!(scroll.pos.line, 3.0);
    }

    #[test]
    fn the_thumb_travels_the_whole_track() {
        let bar = Scrollbar {
            track: 800.0,
            total: 10_000,
            viewport: 40.0,
        };
        let (top, height) = bar.thumb(0.0).expect("a thumb");
        assert_eq!(top, 0.0);
        assert!(height >= MIN_THUMB);
        let max = ScrollState::max_top(10_000, 40.0);
        let (top, height) = bar.thumb(max).expect("a thumb");
        assert!((top + height - 800.0).abs() < 0.5);
    }

    #[test]
    fn dragging_maps_back_to_lines() {
        let bar = Scrollbar {
            track: 800.0,
            total: 10_000,
            viewport: 40.0,
        };
        assert_eq!(bar.line_at(0.0), 0.0);
        let max = ScrollState::max_top(10_000, 40.0);
        assert!((bar.line_at(800.0) - max).abs() < 0.01);
    }

    #[test]
    fn a_full_view_shows_no_thumb() {
        let bar = Scrollbar {
            track: 800.0,
            total: 10,
            viewport: 40.0,
        };
        assert!(bar.thumb(0.0).is_none());
    }

    #[test]
    fn horizontal_following_scrolls_both_ways() {
        let mut scroll = ScrollState::default();
        assert!(scroll.ensure_visible_x(500.0, 400.0, 16.0));
        assert!(scroll.pos.x_px > 0.0);
        assert!(scroll.ensure_visible_x(0.0, 400.0, 16.0));
        assert_eq!(scroll.pos.x_px, 0.0);
    }

    #[test]
    fn touchpad_flick_coasts_and_stops() {
        let mut scroll = ScrollState::default();
        let t0 = Duration::ZERO;
        scroll.begin_gesture();
        scroll.record_gesture_delta(0.0, 20.0, t0);
        scroll.record_gesture_delta(0.0, 20.0, t0 + Duration::from_millis(16));
        assert!(scroll.end_gesture(t0 + Duration::from_millis(24), true));
        assert!(scroll.gliding());

        let mut steps = 0;
        while scroll.step_frame(0.016, 1000, 40.0, 20.0, 0.0) {
            steps += 1;
            assert!(steps < 200, "the fling must settle");
        }
        assert!(scroll.pos.line > 5.0, "moved only {}", scroll.pos.line);
        assert!(!scroll.gliding());
    }

    #[test]
    fn coalesced_deltas_accumulate_into_velocity() {
        let mut scroll = ScrollState::default();
        let t0 = Duration::ZERO;
        scroll.begin_gesture();
        scroll.record_gesture_delta(0.0, 10.0, t0);
        scroll.record_gesture_delta(0.0, 10.0, t0 + Duration::from_micros(200));
        scroll.record_gesture_delta(0.0, 10.0, t0 + Duration::from_millis(10));
        assert!(scroll.end_gesture(t0 + Duration::from_millis(16), true));
        assert!((scroll.momentum.velocity_y - 2000.0).abs() < 1.0);
    }

    #[test]
    fn resting_before_lift_does_not_coast() {
        let mut scroll = ScrollState::default();
        let t0 = Duration::ZERO;
        scroll.begin_gesture();
        scroll.record_gesture_delta(0.0, 20.0, t0);
        scroll.record_gesture_delta(0.0, 20.0, t0 + Duration::from_millis(16));
        assert!(!scroll.end_gesture(t0 + Duration::from_millis(200), true));
        assert!(!scroll.gliding());
    }

    #[test]
    fn platform_momentum_disables_editor_coast() {
        let mut scroll = ScrollState::default();
        let t0 = Duration::ZERO;
        scroll.begin_gesture();
        scroll.record_gesture_delta(0.0, 20.0, t0);
        scroll.record_gesture_delta(0.0, 20.0, t0 + Duration::from_millis(16));
        assert!(!scroll.end_gesture(t0 + Duration::from_millis(24), false));
        assert!(!scroll.gliding());
    }

    #[test]
    fn fling_stops_at_document_edge() {
        let mut scroll = ScrollState::default();
        scroll.scroll_to(59.5, 100, 40.0);
        let t0 = Duration::ZERO;
        scroll.begin_gesture();
        scroll.record_gesture_delta(0.0, 40.0, t0);
        scroll.record_gesture_delta(0.0, 40.0, t0 + Duration::from_millis(16));
        assert!(scroll.end_gesture(t0 + Duration::from_millis(24), true));

        let mut steps = 0;
        while scroll.step_frame(0.016, 100, 40.0, 20.0, 0.0) {
            steps += 1;
            assert!(steps < 5, "should stop immediately at bottom edge");
        }
        assert_eq!(scroll.pos.line, 60.0);
    }
}
