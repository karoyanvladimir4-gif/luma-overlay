//! Lightweight runtime performance metrics (no external dependencies):
//! render-frame percentiles, sustained FPS over a 1 s window, activation
//! latency and input-to-present (stroke) latency. Metrics are bounded in
//! memory (fixed ring buffers) and serialised in the runtime state/diagnostics.
//!
//! Percentiles are served from incrementally maintained sorted mirrors of the
//! ring buffers, so `snapshot()` never allocates or re-sorts on the hot path
//! (state is rebuilt on drags/sliders).

use crate::config::settings::PerformanceMode;
use serde::Serialize;
use std::collections::VecDeque;

const SAMPLE_CAP: usize = 240;
const RING_MS: f64 = 1000.0;

/// Resolved active-overlay performance profile for one settings snapshot.
/// Pure and cheap to build so the runtime and tests can derive the exact
/// cadence/quality policy from `(mode, target_fps, display refresh)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PerformanceProfile {
    pub mode: PerformanceMode,
    /// Effective redraw and animation cadence (frames per second).
    pub fps: f64,
    /// Always-on cosmetic reduction (energy saver).
    pub reduced_effects: bool,
    /// The adaptive frame-time governor is allowed to engage.
    pub adaptive_governor: bool,
    /// Frame-time governor may coalesce purely cosmetic animation frames.
    pub coalesce_cosmetic_when_slow: bool,
    /// Next frame is paced from completion instead of start (energy saver).
    pub pace_after_completion: bool,
    pub laser_max_points: usize,
    pub laser_min_step_px: f32,
    pub laser_fade_buckets: usize,
    pub idle_release_ms: f64,
}

impl PerformanceProfile {
    /// Cosmetic effects are reduced either permanently (energy saver) or while
    /// the adaptive governor is engaged (balanced / max quality trimming).
    pub fn effects_reduced(self, adaptive_reduced: bool) -> bool {
        self.reduced_effects || (self.adaptive_governor && adaptive_reduced)
    }

    /// Purely cosmetic animation frames are coalesced only in balanced mode
    /// while the adaptive governor is active.
    pub fn coalesces_cosmetic(self, adaptive_reduced: bool) -> bool {
        self.coalesce_cosmetic_when_slow && adaptive_reduced
    }
}

/// Resolve a performance profile from the user settings and the primary
/// display's current refresh rate (invalid values fall back to 60 Hz).
pub fn performance_profile(
    mode: PerformanceMode,
    target_fps: u32,
    refresh_hz: u32,
) -> PerformanceProfile {
    PerformanceProfile {
        mode,
        fps: mode
            .effective_fps(target_fps, refresh_hz)
            .clamp(15.0, 300.0),
        reduced_effects: mode.reduces_effects(),
        adaptive_governor: mode.adaptive_governor(),
        coalesce_cosmetic_when_slow: mode.coalesces_cosmetic_when_slow(),
        pace_after_completion: mode.paces_after_completion(),
        laser_max_points: mode.laser_max_points(),
        laser_min_step_px: mode.laser_min_step_px(),
        laser_fade_buckets: mode.laser_fade_buckets(),
        idle_release_ms: mode.idle_release_ms(),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Default)]
pub struct PerfSnapshot {
    pub frame_ms_ema: f32,
    /// Frames per second over the last one-second window (0 while idle).
    pub fps: f32,
    pub frame_p50_ms: f32,
    pub frame_p95_ms: f32,
    /// Time from activation request to the first presented frame.
    pub activation_ms: f32,
    /// Input event to presented frame, p50/p95 over recent samples.
    pub stroke_p50_ms: f32,
    pub stroke_p95_ms: f32,
    pub frames_total: u64,
    /// Staged frame profile (microseconds, exponential moving averages):
    /// cache-key/revision, raster/layer rebuild, dirty restore copy, dynamic
    /// overlays, RGBA->BGRA swizzle and UpdateLayeredWindowIndirect call.
    pub fingerprint_us: f32,
    pub raster_us: f32,
    pub copy_us: f32,
    pub overlay_us: f32,
    pub swizzle_us: f32,
    pub present_us: f32,
    /// Pixels swizzled/presented on the most recent frame (full frame = all).
    pub dirty_pixels: u64,
    /// Frames deliberately skipped/coalesced by the adaptive-quality governor.
    pub skipped_frames: u64,
}

#[derive(Clone, Debug, Default)]
pub struct PerfTracker {
    frame_ms: VecDeque<f32>,
    stroke_ms: VecDeque<f32>,
    /// Sorted mirrors kept in sync with the rings above (same elements).
    frame_sorted: Vec<f32>,
    stroke_sorted: Vec<f32>,
    present_times: VecDeque<f64>,
    frame_ms_ema: f32,
    activation_ms: f32,
    frames_total: u64,
    fingerprint_us: f32,
    raster_us: f32,
    copy_us: f32,
    overlay_us: f32,
    swizzle_us: f32,
    present_us: f32,
    dirty_pixels: u64,
    skipped_frames: u64,
}

fn sorted_insert(sorted: &mut Vec<f32>, value: f32) {
    let idx = sorted.partition_point(|x| x.total_cmp(&value).is_le());
    sorted.insert(idx, value);
}

fn sorted_remove(sorted: &mut Vec<f32>, value: f32) {
    if let Ok(idx) = sorted.binary_search_by(|x| x.total_cmp(&value)) {
        sorted.remove(idx);
    }
}

/// Push into a bounded ring and its sorted mirror, evicting the oldest sample.
fn push_bounded(ring: &mut VecDeque<f32>, sorted: &mut Vec<f32>, value: f32, cap: usize) {
    if ring.len() == cap {
        if let Some(old) = ring.pop_front() {
            sorted_remove(sorted, old);
        }
    }
    ring.push_back(value);
    sorted_insert(sorted, value);
}

/// Nearest-rank percentile on an already sorted slice; returns 0 when empty.
fn percentile_sorted(sorted: &[f32], p: f32) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    let p = p.clamp(0.0, 1.0);
    let rank = ((p * sorted.len() as f32).ceil() as usize).saturating_sub(1);
    sorted[rank.min(sorted.len() - 1)]
}

/// Nearest-rank percentile; returns 0 for an empty slice. Sorts a copy, so it
/// is intended for tests/diagnostics; the hot path uses the sorted mirrors.
pub fn percentile(samples: &[f32], p: f32) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    percentile_sorted(&sorted, p)
}

impl PerfTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a presented frame at `now_ms` (monotonic runtime clock).
    pub fn record_frame(&mut self, now_ms: f64, render_ms: f32) {
        if !render_ms.is_finite() || render_ms < 0.0 {
            return;
        }
        push_bounded(
            &mut self.frame_ms,
            &mut self.frame_sorted,
            render_ms,
            SAMPLE_CAP,
        );
        self.frame_ms_ema = if self.frame_ms_ema <= 0.0 {
            render_ms
        } else {
            self.frame_ms_ema * 0.85 + render_ms * 0.15
        };
        self.frames_total = self.frames_total.saturating_add(1);
        while self
            .present_times
            .front()
            .is_some_and(|t| now_ms - *t > RING_MS)
        {
            self.present_times.pop_front();
        }
        self.present_times.push_back(now_ms);
    }

    pub fn record_activation(&mut self, ms: f32) {
        if ms.is_finite() && ms >= 0.0 {
            self.activation_ms = ms;
        }
    }

    pub fn record_stroke_latency(&mut self, ms: f32) {
        if ms.is_finite() && ms >= 0.0 {
            push_bounded(&mut self.stroke_ms, &mut self.stroke_sorted, ms, SAMPLE_CAP);
        }
    }

    /// Record the per-stage profile of one presented frame (microseconds and
    /// swizzled pixel count). Values are clamped to finite non-negative
    /// numbers so corrupted timers can never poison diagnostics.
    #[allow(clippy::too_many_arguments)]
    pub fn record_stages(
        &mut self,
        fingerprint_us: f32,
        raster_us: f32,
        copy_us: f32,
        overlay_us: f32,
        swizzle_us: f32,
        present_us: f32,
        dirty_pixels: u64,
    ) {
        fn ema(current: &mut f32, sample: f32) {
            let v = if sample.is_finite() && sample >= 0.0 {
                sample.min(1_000_000.0)
            } else {
                0.0
            };
            *current = if *current <= 0.0 {
                v
            } else {
                *current * 0.85 + v * 0.15
            };
        }
        ema(&mut self.fingerprint_us, fingerprint_us);
        ema(&mut self.raster_us, raster_us);
        ema(&mut self.copy_us, copy_us);
        ema(&mut self.overlay_us, overlay_us);
        ema(&mut self.swizzle_us, swizzle_us);
        ema(&mut self.present_us, present_us);
        self.dirty_pixels = dirty_pixels;
    }

    /// Count a frame intentionally skipped/coalesced by adaptive quality.
    pub fn record_skipped_frame(&mut self) {
        self.skipped_frames = self.skipped_frames.saturating_add(1);
    }

    /// Snapshot for the runtime state at the current runtime clock. No
    /// allocation: percentiles come from the sorted mirrors and FPS is derived
    /// from a single pass over the one-second ring.
    pub fn snapshot(&self, now_ms: f64) -> PerfSnapshot {
        let mut count = 0usize;
        let mut first = 0.0f64;
        let mut last = 0.0f64;
        for t in &self.present_times {
            if now_ms - *t <= RING_MS {
                if count == 0 {
                    first = *t;
                }
                last = *t;
                count += 1;
            }
        }
        let fps = if count >= 2 {
            let span = (last - first).max(1.0);
            ((count - 1) as f64 * 1000.0 / span) as f32
        } else {
            0.0
        };
        PerfSnapshot {
            frame_ms_ema: self.frame_ms_ema,
            fps: if fps.is_finite() { fps } else { 0.0 },
            frame_p50_ms: percentile_sorted(&self.frame_sorted, 0.50),
            frame_p95_ms: percentile_sorted(&self.frame_sorted, 0.95),
            activation_ms: self.activation_ms,
            stroke_p50_ms: percentile_sorted(&self.stroke_sorted, 0.50),
            stroke_p95_ms: percentile_sorted(&self.stroke_sorted, 0.95),
            frames_total: self.frames_total,
            fingerprint_us: self.fingerprint_us,
            raster_us: self.raster_us,
            copy_us: self.copy_us,
            overlay_us: self.overlay_us,
            swizzle_us: self.swizzle_us,
            present_us: self.present_us,
            dirty_pixels: self.dirty_pixels,
            skipped_frames: self.skipped_frames,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_uses_nearest_rank() {
        assert_eq!(percentile(&[], 0.5), 0.0);
        assert_eq!(percentile(&[5.0], 0.95), 5.0);
        let samples = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0];
        assert_eq!(percentile(&samples, 0.50), 5.0);
        assert_eq!(percentile(&samples, 0.95), 10.0);
        assert_eq!(percentile(&samples, 1.0), 10.0);
        assert_eq!(percentile(&samples, 0.0), 1.0);
    }

    #[test]
    fn frame_stats_track_ema_percentiles_and_fps() {
        let mut t = PerfTracker::new();
        t.record_frame(0.0, 8.0);
        for i in 1..=10 {
            t.record_frame(i as f64 * 16.0, 16.0);
        }
        let s = t.snapshot(160.0);
        assert_eq!(s.frames_total, 11);
        assert!(s.frame_p50_ms >= 8.0 && s.frame_p50_ms <= 16.0);
        assert_eq!(s.frame_p95_ms, 16.0);
        assert!((s.fps - 62.5).abs() < 0.5, "fps={}", s.fps);
        assert!(s.frame_ms_ema > 0.0);
    }

    #[test]
    fn idle_window_decays_fps_to_zero() {
        let mut t = PerfTracker::new();
        for i in 0..10 {
            t.record_frame(i as f64 * 16.0, 16.0);
        }
        assert!(t.snapshot(150.0).fps > 0.0);
        assert_eq!(t.snapshot(5000.0).fps, 0.0);
    }

    #[test]
    fn activation_and_stroke_latencies_are_bounded() {
        let mut t = PerfTracker::new();
        t.record_activation(42.5);
        for i in 0..500 {
            t.record_stroke_latency(i as f32);
        }
        t.record_stroke_latency(f32::NAN);
        let s = t.snapshot(0.0);
        assert_eq!(s.activation_ms, 42.5);
        // The ring keeps the newest 240 samples (260..=499).
        assert_eq!(t.stroke_ms.len(), SAMPLE_CAP);
        assert_eq!(t.stroke_sorted.len(), SAMPLE_CAP);
        assert_eq!(s.stroke_p50_ms, 379.0);
        assert_eq!(s.stroke_p95_ms, 487.0);
    }

    #[test]
    fn performance_profiles_differ_in_cadence_quality_and_memory_policy() {
        use crate::config::settings::PerformanceMode::*;
        let energy = performance_profile(EnergySaver, 120, 144);
        let balanced = performance_profile(Balanced, 120, 144);
        let max = performance_profile(MaxPerformance, 120, 144);
        assert_eq!(energy.fps, 30.0);
        assert_eq!(balanced.fps, 120.0);
        assert_eq!(max.fps, 144.0, "max mode follows a faster display");
        assert!(energy.reduced_effects && !balanced.reduced_effects && !max.reduced_effects);
        assert!(!energy.adaptive_governor && balanced.adaptive_governor && max.adaptive_governor);
        assert!(balanced.coalesces_cosmetic(true));
        assert!(!energy.coalesces_cosmetic(true));
        assert!(
            !max.coalesces_cosmetic(true),
            "max never drops animation frames"
        );
        assert!(energy.pace_after_completion && !balanced.pace_after_completion);
        assert!(energy.laser_max_points < balanced.laser_max_points);
        assert!(balanced.laser_max_points < max.laser_max_points);
        assert!(energy.laser_min_step_px > balanced.laser_min_step_px);
        assert!(energy.laser_fade_buckets < balanced.laser_fade_buckets);
        assert!(balanced.laser_fade_buckets < max.laser_fade_buckets);
        assert!(energy.idle_release_ms < balanced.idle_release_ms);
        assert!(energy.effects_reduced(false));
        assert!(!balanced.effects_reduced(false));
        assert!(balanced.effects_reduced(true));
        assert!(max.effects_reduced(true));
        // Max mode lifts the default 60 fps cap to a 144 Hz display, while on a
        // 60 Hz display it never exceeds the physical refresh rate.
        assert_eq!(performance_profile(MaxPerformance, 60, 60).fps, 60.0);
        assert_eq!(performance_profile(Balanced, 60, 144).fps, 60.0);
        assert_eq!(performance_profile(EnergySaver, 300, 60).fps, 30.0);
        // Garbage refresh rates fall back to 60 Hz.
        assert_eq!(performance_profile(MaxPerformance, 60, 0).fps, 60.0);
    }

    #[test]
    fn sorted_mirrors_match_percentile_after_eviction_and_unsorted_input() {
        let mut t = PerfTracker::new();
        let values: Vec<f32> = (0..600).map(|i| ((i * 37) % 101) as f32).collect();
        for (i, v) in values.iter().enumerate() {
            t.record_stroke_latency(*v);
            t.record_frame(i as f64 * 10.0, *v);
        }
        let expected: Vec<f32> = values[values.len() - SAMPLE_CAP..].to_vec();
        for p in [0.0f32, 0.25, 0.5, 0.95, 1.0] {
            assert_eq!(
                percentile_sorted(&t.stroke_sorted, p),
                percentile(&expected, p)
            );
            assert_eq!(
                percentile_sorted(&t.frame_sorted, p),
                percentile(&expected, p)
            );
        }
        // FPS no longer counts samples older than the 1 s window.
        let s = t.snapshot(6500.0);
        assert!(s.fps > 0.0);
        assert_eq!(t.snapshot(20000.0).fps, 0.0);
    }
}
