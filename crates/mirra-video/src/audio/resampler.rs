//! Phase-continuous 4-point Catmull-Rom cubic streaming resampler and smooth PI audio drift
//! controller.
//!
//! Eliminates:
//! 1. Chunk-boundary phase jumps and ~860 ppm rounding drift when converting `44.1 kHz <-> 48 kHz`
//!    (or `48 kHz -> 96/192 kHz` USB DACs).
//! 2. Audible 10ms hard-drop clicks/skips during long-duration clock drift by continuously nudging
//!    resampling rate within an inaudible `±0.3%` (`±3000 ppm`, <0.05 semitone) band.

const MAX_CHANNELS: usize = 8;

/// Lightweight 2nd-order Butterworth low-pass filter used strictly when downsampling
/// (`src_rate > dst_rate`, e.g., 48 kHz -> 44.1 kHz Bluetooth/DAC) to suppress high-frequency
/// aliasing before Catmull-Rom interpolation.
#[derive(Clone, Copy)]
struct BiquadLpf {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: [f32; MAX_CHANNELS],
    z2: [f32; MAX_CHANNELS],
    active: bool,
}

impl BiquadLpf {
    fn bypass() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: [0.0; MAX_CHANNELS],
            z2: [0.0; MAX_CHANNELS],
            active: false,
        }
    }

    fn configure(src_rate: u32, dst_rate: u32) -> Self {
        if src_rate <= dst_rate || src_rate == 0 || dst_rate == 0 {
            return Self::bypass();
        }
        // Cutoff at 0.44 * dst_rate (e.g. ~19.4 kHz for 44.1 kHz target), Butterworth Q = 1/sqrt(2)
        let fc = (0.44 * dst_rate as f64).min(0.48 * src_rate as f64);
        let w0 = 2.0 * std::f64::consts::PI * fc / src_rate as f64;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / std::f64::consts::SQRT_2;
        let a0 = 1.0 + alpha;
        Self {
            b0: (((1.0 - cos_w0) * 0.5) / a0) as f32,
            b1: ((1.0 - cos_w0) / a0) as f32,
            b2: (((1.0 - cos_w0) * 0.5) / a0) as f32,
            a1: ((-2.0 * cos_w0) / a0) as f32,
            a2: ((1.0 - alpha) / a0) as f32,
            z1: [0.0; MAX_CHANNELS],
            z2: [0.0; MAX_CHANNELS],
            active: true,
        }
    }

    #[inline]
    fn process_sample(&mut self, ch: usize, x: f32) -> f32 {
        if !self.active || ch >= MAX_CHANNELS {
            return x;
        }
        // Direct Form II Transposed
        let y = self.b0 * x + self.z1[ch];
        self.z1[ch] = self.b1 * x - self.a1 * y + self.z2[ch];
        self.z2[ch] = self.b2 * x - self.a2 * y;
        if y.is_finite() {
            y
        } else {
            self.z1[ch] = 0.0;
            self.z2[ch] = 0.0;
            0.0
        }
    }
}

/// Stateful, zero-allocation (steady-state) streaming resampler with continuous fractional phase
/// across consecutive PCM chunks.
pub(crate) struct StatefulCubicResampler {
    /// Four previous channel-mapped frames `[f-4, f-3, f-2, f-1]` in destination channel layout.
    history: [[f32; MAX_CHANNELS]; 4],
    history_valid: bool,
    /// Fractional read cursor relative to the start of the current chunk (`0.0` aligns with
    /// `history[2]`, maintaining a constant 2-sample algorithmic latency across both exact-identity
    /// and cubic paths so transitions between `rate_scale == 1.0` and `!= 1.0` have ZERO clicks).
    phase: f64,
    last_src_rate: u32,
    last_src_channels: usize,
    last_dst_rate: u32,
    last_dst_channels: usize,
    /// Reusable channel-mapped (and optionally anti-alias filtered) scratch buffer.
    mapped_scratch: Vec<f32>,
    /// Anti-aliasing Butterworth low-pass filter active only when `src_rate > dst_rate`.
    lpf: BiquadLpf,
}

impl Default for StatefulCubicResampler {
    fn default() -> Self {
        Self::new()
    }
}

impl StatefulCubicResampler {
    pub(crate) fn new() -> Self {
        Self {
            history: [[0.0; MAX_CHANNELS]; 4],
            history_valid: false,
            phase: 0.0,
            last_src_rate: 0,
            last_src_channels: 0,
            last_dst_rate: 0,
            last_dst_channels: 0,
            mapped_scratch: Vec::with_capacity(2048),
            lpf: BiquadLpf::bypass(),
        }
    }

    pub(crate) fn reset(&mut self) {
        self.history = [[0.0; MAX_CHANNELS]; 4];
        self.history_valid = false;
        self.phase = 0.0;
        self.lpf.z1 = [0.0; MAX_CHANNELS];
        self.lpf.z2 = [0.0; MAX_CHANNELS];
    }

    /// Resamples and channel-maps interleaved `f32` PCM into `out` (cleared first).
    ///
    /// `rate_scale` is a fine drift-control multiplier applied to the source step:
    /// - `rate_scale > 1.0`: consumes source slightly faster (produces slightly fewer output frames,
    ///   gently draining excess buffer occupancy).
    /// - `rate_scale < 1.0`: consumes source slightly slower (produces slightly more output frames,
    ///   gently rebuilding low buffer occupancy).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn process(
        &mut self,
        src: &[f32],
        src_rate: u32,
        src_channels: usize,
        dst_rate: u32,
        dst_channels: usize,
        rate_scale: f64,
        out: &mut Vec<f32>,
    ) {
        out.clear();
        if src.is_empty()
            || src_channels == 0
            || dst_channels == 0
            || src_rate == 0
            || dst_rate == 0
        {
            return;
        }
        let src_frames = src.len() / src_channels;
        if src_frames == 0 {
            return;
        }

        if self.last_src_rate != src_rate
            || self.last_src_channels != src_channels
            || self.last_dst_rate != dst_rate
            || self.last_dst_channels != dst_channels
        {
            self.reset();
            self.last_src_rate = src_rate;
            self.last_src_channels = src_channels;
            self.last_dst_rate = dst_rate;
            self.last_dst_channels = dst_channels;
            self.lpf = BiquadLpf::configure(src_rate, dst_rate);
        }

        let eff_channels = dst_channels.min(MAX_CHANNELS);
        let step = (src_rate as f64 / dst_rate as f64) * rate_scale.clamp(0.95, 1.05);

        // Prepare sanitized, channel-mapped (and optionally anti-alias filtered) slice.
        let needs_scratch = src_channels != dst_channels || self.lpf.active;
        let mapped: &[f32] = if !needs_scratch
            && src[..src_frames * dst_channels]
                .iter()
                .all(|v| v.is_finite())
        {
            &src[..src_frames * dst_channels]
        } else {
            self.mapped_scratch.clear();
            self.mapped_scratch.reserve(src_frames * dst_channels);
            for f in 0..src_frames {
                let base = f * src_channels;
                for ch in 0..dst_channels {
                    let raw = map_channel_sample(src, base, src_channels, dst_channels, ch);
                    let clean = if raw.is_finite() { raw } else { 0.0 };
                    let filtered = self.lpf.process_sample(ch, clean);
                    self.mapped_scratch.push(filtered);
                }
            }
            &self.mapped_scratch
        };

        if !self.history_valid {
            // Seed history with the first frame so startup interpolation has zero transient ramp
            for ch in 0..eff_channels {
                let v = mapped[ch];
                self.history[0][ch] = v;
                self.history[1][ch] = v;
                self.history[2][ch] = v;
                self.history[3][ch] = v;
            }
            self.history_valid = true;
        }

        // Fast exact-identity path: maintains the EXACT SAME 2-frame algorithmic lookahead
        // (`[history[2], history[3], mapped[0..src_frames-2]]`) as the cubic path at `vpos = 2.0 + phase`,
        // eliminating the 2-sample replay click when drift control engages/disengages.
        if src_rate == dst_rate && (rate_scale - 1.0).abs() < 1e-6 && self.phase.abs() < 1e-6 {
            out.reserve(src_frames * dst_channels);
            if src_frames == 1 {
                out.extend_from_slice(&self.history[2][..eff_channels]);
                for _ in eff_channels..dst_channels {
                    out.push(0.0);
                }
            } else {
                for slot in &self.history[2..4] {
                    out.extend_from_slice(&slot[..eff_channels]);
                    for _ in eff_channels..dst_channels {
                        out.push(0.0);
                    }
                }
                let direct_frames = src_frames - 2;
                if direct_frames > 0 {
                    out.extend_from_slice(&mapped[..direct_frames * dst_channels]);
                }
            }
            update_history(
                &mut self.history,
                &mut self.history_valid,
                mapped,
                src_frames,
                dst_channels,
                eff_channels,
            );
            return;
        }

        // Virtual stream layout for this chunk:
        //   indices 0..4              -> self.history[0..4] (the 4 frames preceding this chunk)
        //   indices 4..(4+src_frames) -> mapped[0..src_frames]
        // Interpolate at `vpos = 2.0 + phase` for `phase < src_frames` so:
        //   - At `phase = 0.0`, `i1 = 2` (`history[2]`), matching identity mode's exact 2-frame delay.
        //   - At max `phase < src_frames`, `i1 <= src_frames + 1` -> `i1 + 2 <= src_frames + 3`
        //     (`mapped[src_frames - 1]`), so all 4 Catmull-Rom taps stay strictly in bounds!
        let max_phase = src_frames as f64;
        let est_out_frames = (((max_phase - self.phase).max(0.0) / step).ceil() as usize) + 2;
        out.reserve(est_out_frames * dst_channels);

        let get_sample = |vidx: isize, ch: usize| -> f32 {
            if vidx < 0 {
                self.history[0][ch]
            } else if vidx < 4 {
                self.history[vidx as usize][ch]
            } else {
                let f = ((vidx - 4) as usize).min(src_frames - 1);
                mapped[f * dst_channels + ch]
            }
        };

        let mut phase = self.phase;
        while phase < max_phase {
            let vpos = 2.0 + phase;
            let i1 = vpos.floor() as isize;
            let t = (vpos - i1 as f64) as f32;

            for ch in 0..dst_channels {
                if ch < eff_channels {
                    let y0 = get_sample(i1 - 1, ch);
                    let y1 = get_sample(i1, ch);
                    let y2 = get_sample(i1 + 1, ch);
                    let y3 = get_sample(i1 + 2, ch);
                    let s = catmull_rom(y0, y1, y2, y3, t);
                    out.push(if s.is_finite() {
                        s.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    });
                } else {
                    out.push(0.0);
                }
            }
            phase += step;
        }

        // Advance phase into next chunk's coordinate frame
        self.phase = phase - (src_frames as f64);
        update_history(
            &mut self.history,
            &mut self.history_valid,
            mapped,
            src_frames,
            dst_channels,
            eff_channels,
        );
    }
}

fn update_history(
    history: &mut [[f32; MAX_CHANNELS]; 4],
    history_valid: &mut bool,
    mapped: &[f32],
    src_frames: usize,
    dst_channels: usize,
    eff_channels: usize,
) {
    if src_frames >= 4 {
        let start = src_frames - 4;
        for (k, slot) in history.iter_mut().enumerate() {
            let base = (start + k) * dst_channels;
            slot[..eff_channels].copy_from_slice(&mapped[base..base + eff_channels]);
        }
    } else {
        // Shift existing history left by `src_frames` and append new frames
        let keep = 4 - src_frames;
        for k in 0..keep {
            history[k] = history[k + src_frames];
        }
        for f in 0..src_frames {
            let base = f * dst_channels;
            history[keep + f][..eff_channels].copy_from_slice(&mapped[base..base + eff_channels]);
        }
    }
    *history_valid = true;
}

#[inline]
fn catmull_rom(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * y1)
        + (-y0 + y2) * t
        + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t2
        + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t3)
}

#[inline]
fn map_channel_sample(
    src: &[f32],
    base: usize,
    src_channels: usize,
    dst_channels: usize,
    ch: usize,
) -> f32 {
    if src_channels == 1 {
        src[base]
    } else if dst_channels == 1 {
        let mut sum = 0.0_f32;
        for c in 0..src_channels {
            sum += src[base + c];
        }
        sum / src_channels as f32
    } else if ch < src_channels {
        src[base + ch]
    } else if ch < 2 {
        src[base]
    } else {
        0.0
    }
}

/// Smooth PI controller that continuously keeps WASAPI ring occupancy centered near `target_ms`
/// via inaudible micro-resampling (`±0.3%` / `±3000 ppm`), eliminating hard 10ms frame drops.
pub(crate) struct AudioDriftController {
    target_ms: f64,
    deadband_ms: f64,
    ewma_occ_ms: f64,
    initialized: bool,
    integral: f64,
    current_rate_scale: f64,
}

impl AudioDriftController {
    /// Maximum smooth speed adjustment: ±0.3% (±3000 ppm, < 0.05 semitone — inaudible pitch shift).
    pub(crate) const MAX_RATE_ADJUST: f64 = 0.003;

    pub(crate) fn new(target_ms: f32) -> Self {
        let target = (target_ms as f64).clamp(15.0, 220.0);
        Self {
            target_ms: target,
            deadband_ms: (target * 0.14).clamp(3.5, 8.0),
            ewma_occ_ms: target,
            initialized: false,
            integral: 0.0,
            current_rate_scale: 1.0,
        }
    }

    pub(crate) fn set_target_ms(&mut self, target_ms: f32) {
        let target = (target_ms as f64).clamp(15.0, 220.0);
        self.target_ms = target;
        self.deadband_ms = (target * 0.14).clamp(3.5, 8.0);
    }

    pub(crate) fn target_ms(&self) -> f32 {
        self.target_ms as f32
    }

    pub(crate) fn reset(&mut self) {
        self.initialized = false;
        self.integral = 0.0;
        self.current_rate_scale = 1.0;
    }

    #[inline]
    pub(crate) fn current_drift_ppm(&self) -> f32 {
        ((self.current_rate_scale - 1.0) * 1_000_000.0) as f32
    }

    /// Feeds one occupancy observation and returns the smooth resampling `rate_scale` multiplier
    /// around `1.0`. Uses `dt`-weighted EWMA so burst arrivals don't bias occupancy upward, and
    /// applies asymmetric low-occupancy recovery to prevent underruns.
    pub(crate) fn update(&mut self, occupancy_ms: f32, dt_secs: f64) -> f64 {
        let occ = occupancy_ms as f64;
        let dt = dt_secs.clamp(0.001, 0.25);
        if !self.initialized {
            self.ewma_occ_ms = occ;
            self.initialized = true;
        } else {
            // Time-constant ~180 ms weighted by real `dt`, eliminating burst-count bias.
            let alpha = 1.0 - (-dt / 0.18).exp();
            self.ewma_occ_ms += (occ - self.ewma_occ_ms) * alpha;
        }

        let err = self.ewma_occ_ms - self.target_ms;
        if err.abs() <= self.deadband_ms {
            // Gently relax integral and scale back to exact 1.0 inside deadband
            self.integral *= (-dt / 0.5).exp();
            let raw =
                (self.integral * 0.000015).clamp(-Self::MAX_RATE_ADJUST, Self::MAX_RATE_ADJUST);
            let target_scale = if raw.abs() < 2e-5 { 1.0 } else { 1.0 + raw };
            let relax = 1.0 - (-dt / 0.10).exp();
            self.current_rate_scale += (target_scale - self.current_rate_scale) * relax;
            if (self.current_rate_scale - 1.0).abs() < 1e-5 {
                self.current_rate_scale = 1.0;
            }
            return self.current_rate_scale;
        }

        let effective_err = if err > 0.0 {
            err - self.deadband_ms
        } else {
            err + self.deadband_ms
        };

        self.integral = (self.integral + effective_err * dt).clamp(-40.0, 40.0);

        // Asymmetric recovery: react faster when occupancy drops below 65% of target to avert
        // underruns, while draining excess occupancy gently.
        let kp = if effective_err < 0.0 && self.ewma_occ_ms < self.target_ms * 0.65 {
            0.00015
        } else {
            0.00006
        };
        let ki = 0.00002;
        let adjust = (kp * effective_err + ki * self.integral)
            .clamp(-Self::MAX_RATE_ADJUST, Self::MAX_RATE_ADJUST);
        let desired = 1.0 + adjust;
        // Time-weighted slew limit so frequency transition remains imperceptible
        let slew = 1.0 - (-dt / 0.12).exp();
        self.current_rate_scale += (desired - self.current_rate_scale) * slew;
        self.current_rate_scale
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cubic_resampler_preserves_phase_continuity_across_44100_to_48000_chunks() {
        let mut resampler = StatefulCubicResampler::new();
        let src_rate = 44_100u32;
        let dst_rate = 48_000u32;
        let freq = 1000.0_f64;
        let chunk_frames = 441usize; // 10 ms @ 44.1 kHz
        let num_chunks = 25usize; // 250 ms total

        let mut all_out = Vec::new();
        let mut scratch = Vec::new();
        let mut frame_idx = 0usize;
        for _ in 0..num_chunks {
            let mut chunk = Vec::with_capacity(chunk_frames * 2);
            for _ in 0..chunk_frames {
                let s = (2.0 * std::f64::consts::PI * freq * (frame_idx as f64) / src_rate as f64)
                    .sin() as f32
                    * 0.8;
                chunk.push(s);
                chunk.push(-s);
                frame_idx += 1;
            }
            resampler.process(&chunk, src_rate, 2, dst_rate, 2, 1.0, &mut scratch);
            all_out.extend_from_slice(&scratch);
        }

        let total_out_frames = all_out.len() / 2;
        // Expected: 250ms @ 48kHz = 12,000 frames (within 2 frames of lookahead)
        assert!(
            (total_out_frames as isize - 12_000).abs() <= 3,
            "expected ~12000 output frames (zero systematic drift), got {total_out_frames}"
        );

        // Verify zero clicks/jumps across all chunk boundaries after initial 8-frame warmup:
        // Max step of 1kHz 0.8-amp sine @ 48kHz is 2*pi*1000/48000 * 0.8 ~= 0.105.
        let mut max_step = 0.0_f32;
        for f in 10..total_out_frames {
            let cur = all_out[f * 2];
            let prev = all_out[(f - 1) * 2];
            max_step = max_step.max((cur - prev).abs());
            assert!(
                (all_out[f * 2] + all_out[f * 2 + 1]).abs() < 1e-4,
                "stereo channels must stay phase-locked"
            );
        }
        assert!(
            max_step < 0.13,
            "detected discontinuity/click across chunk boundary: max_step={max_step:.4}"
        );
    }

    #[test]
    fn drift_controller_converges_smoothly_within_inaudible_bounds() {
        let mut ctrl = AudioDriftController::new(40.0);

        // Inside deadband (40 +- 8ms): stays exact 1.0
        for _ in 0..30 {
            let scale = ctrl.update(44.0, 0.01);
            assert!((scale - 1.0).abs() < 1e-6);
        }

        // Simulate persistent +25ms high occupancy -> scale smoothly rises above 1.0 within +0.3%
        let mut scale = 1.0;
        for _ in 0..100 {
            scale = ctrl.update(65.0, 0.01);
            assert!((1.0..=1.0 + AudioDriftController::MAX_RATE_ADJUST + 1e-9).contains(&scale));
        }
        assert!(
            scale > 1.0005,
            "expected smooth speed-up under high occupancy, got {scale}"
        );

        // Simulate low occupancy -> scale smoothly drops below 1.0 within -0.3%
        for _ in 0..150 {
            scale = ctrl.update(18.0, 0.01);
            assert!(scale >= 1.0 - AudioDriftController::MAX_RATE_ADJUST - 1e-9);
        }
        assert!(
            scale < 0.9995,
            "expected smooth slow-down under low occupancy, got {scale}"
        );
    }

    #[test]
    fn identity_to_cubic_and_back_has_zero_replay_click() {
        let mut resampler = StatefulCubicResampler::new();
        let rate = 48_000u32;
        let freq = 1000.0_f64;
        let chunk_frames = 480usize;
        let rates = [1.0_f64, 1.0, 1.002, 1.002, 0.998, 1.0, 1.0];

        let mut all_out = Vec::new();
        let mut scratch = Vec::new();
        let mut frame_idx = 0usize;
        for &rs in &rates {
            let mut chunk = Vec::with_capacity(chunk_frames * 2);
            for _ in 0..chunk_frames {
                let s = (2.0 * std::f64::consts::PI * freq * (frame_idx as f64) / rate as f64).sin()
                    as f32
                    * 0.8;
                chunk.push(s);
                chunk.push(-s);
                frame_idx += 1;
            }
            resampler.process(&chunk, rate, 2, rate, 2, rs, &mut scratch);
            all_out.extend_from_slice(&scratch);
        }

        let total_frames = all_out.len() / 2;
        // Max step of 1kHz 0.8-amp sine @ 48kHz is ~0.105; a 2-sample replay click jumps > 0.21!
        let mut max_step = 0.0_f32;
        for f in 10..total_frames {
            let step = (all_out[f * 2] - all_out[(f - 1) * 2]).abs();
            max_step = max_step.max(step);
        }
        assert!(
            max_step < 0.13,
            "detected identity<->cubic transition click: max_step={max_step:.4}"
        );
    }

    #[test]
    fn resampler_sanitizes_nan_and_applies_downsample_lpf() {
        let mut resampler = StatefulCubicResampler::new();
        let mut chunk = vec![0.5_f32; 480 * 2];
        chunk[10] = f32::NAN;
        chunk[11] = f32::INFINITY;
        let mut out = Vec::new();
        resampler.process(&chunk, 48_000, 2, 44_100, 2, 1.0, &mut out);
        assert!(!out.is_empty());
        assert!(out.iter().all(|v| v.is_finite()));
    }
}
