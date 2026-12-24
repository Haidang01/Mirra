use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

const MAX_RING_CHANNELS: usize = 8;

/// Cache-line padded wrapper (`64 B`) to prevent false sharing between the real-time audio
/// consumer callback thread and the producer thread.
#[repr(align(64))]
struct CachePadded<T>(T);

/// Consumer-side click-free smoothing state owned exclusively by the real-time audio callback.
#[derive(Debug, Clone)]
pub(crate) struct ConsumerSmoothState {
    pub(crate) current_gain: f32,
    pub(crate) channels: usize,
    pub(crate) sample_rate_hz: u32,
    pub(crate) last_output: [f32; MAX_RING_CHANNELS],
}

impl ConsumerSmoothState {
    #[cfg(test)]
    pub(crate) fn new(channels: usize) -> Self {
        Self::with_sample_rate(channels, 48_000)
    }

    pub(crate) fn with_sample_rate(channels: usize, sample_rate_hz: u32) -> Self {
        Self {
            current_gain: 0.0,
            channels: channels.clamp(1, MAX_RING_CHANNELS),
            sample_rate_hz: sample_rate_hz.max(8_000),
            last_output: [0.0; MAX_RING_CHANNELS],
        }
    }
}

/// Lock-free, wait-free single-producer single-consumer (SPSC) audio sample ring buffer.
/// Capacity is always a power of two; one slot stays empty to distinguish full from empty.
pub(crate) struct SpscAudioRing {
    buf: Box<[UnsafeCell<f32>]>,
    mask: usize,
    channels: usize,
    sample_rate_hz: u32,
    preroll_samples: AtomicUsize,
    strict_full_reprime: AtomicBool,
    flush_requested: AtomicBool,
    // Consumer-owned hot atomics isolated on their own cache line
    consumer: CachePadded<ConsumerAtomics>,
    // Producer-owned hot atomics isolated on their own cache line
    producer: CachePadded<ProducerAtomics>,
}

struct ConsumerAtomics {
    read_pos: AtomicUsize,
    primed: AtomicBool,
    underruns: AtomicU64,
    consecutive_underruns: AtomicU64,
    reprime_events: AtomicU64,
    soft_reprime_allowed: AtomicBool,
}

struct ProducerAtomics {
    write_pos: AtomicUsize,
    overruns: AtomicU64,
}

// SAFETY: Single producer writes only through `push_slice` (owning `write_pos`);
// single consumer reads only through `pop_into` (owning `read_pos`).
unsafe impl Sync for SpscAudioRing {}
unsafe impl Send for SpscAudioRing {}

impl SpscAudioRing {
    #[allow(dead_code)]
    pub(crate) fn with_min_capacity(min_samples: usize) -> Self {
        Self::with_min_capacity_and_preroll(min_samples, 0)
    }

    pub(crate) fn with_min_capacity_and_preroll(
        min_samples: usize,
        preroll_samples: usize,
    ) -> Self {
        Self::with_format(min_samples, preroll_samples, 48_000, 2)
    }

    pub(crate) fn with_format(
        min_samples: usize,
        preroll_samples: usize,
        sample_rate_hz: u32,
        channels: usize,
    ) -> Self {
        let cap = min_samples.max(1024).next_power_of_two();
        let mut vec = Vec::with_capacity(cap);
        for _ in 0..cap {
            vec.push(UnsafeCell::new(0.0));
        }
        let ch = channels.clamp(1, MAX_RING_CHANNELS);
        let clamped_preroll = (preroll_samples.min(cap / 2) / ch) * ch;
        Self {
            buf: vec.into_boxed_slice(),
            mask: cap - 1,
            channels: ch,
            sample_rate_hz: sample_rate_hz.max(8_000),
            preroll_samples: AtomicUsize::new(clamped_preroll),
            strict_full_reprime: AtomicBool::new(false),
            flush_requested: AtomicBool::new(false),
            consumer: CachePadded(ConsumerAtomics {
                read_pos: AtomicUsize::new(0),
                primed: AtomicBool::new(clamped_preroll == 0),
                underruns: AtomicU64::new(0),
                consecutive_underruns: AtomicU64::new(0),
                reprime_events: AtomicU64::new(0),
                soft_reprime_allowed: AtomicBool::new(false),
            }),
            producer: CachePadded(ProducerAtomics {
                write_pos: AtomicUsize::new(0),
                overruns: AtomicU64::new(0),
            }),
        }
    }

    /// Updates the adaptive pre-roll target (frame-aligned and clamped safely to `<= capacity / 2`).
    pub(crate) fn set_preroll_samples(&self, samples: usize) {
        let clamped = (samples.min(self.mask.div_ceil(2)) / self.channels) * self.channels;
        self.preroll_samples.store(clamped, Ordering::Release);
    }

    pub(crate) fn set_strict_full_reprime(&self, strict: bool) {
        self.strict_full_reprime.store(strict, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn is_primed(&self) -> bool {
        self.consumer.0.primed.load(Ordering::Acquire)
    }

    #[inline]
    pub(crate) fn capacity(&self) -> usize {
        self.mask
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        let w = self.producer.0.write_pos.load(Ordering::Acquire);
        let r = self.consumer.0.read_pos.load(Ordering::Acquire);
        w.wrapping_sub(r) & self.mask
    }

    /// Requests the consumer callback to discard buffered audio cleanly on its next pull.
    pub(crate) fn request_flush(&self) {
        self.flush_requested.store(true, Ordering::Release);
    }

    /// Producer-only push: writes interleaved `f32` samples without locking.
    /// Aligns writes to whole frames (`channels`) so overrun truncation never swaps channels,
    /// and sanitizes any non-finite samples to `0.0`.
    pub(crate) fn push_slice(&self, samples: &[f32], max_occupancy_samples: usize) {
        let cap = self.capacity();
        let ch = self.channels;
        let limit = (max_occupancy_samples.min(cap).max(64) / ch) * ch;
        let mut w = self.producer.0.write_pos.load(Ordering::Relaxed);
        let r = self.consumer.0.read_pos.load(Ordering::Acquire);
        let used = w.wrapping_sub(r) & self.mask;
        let free = (limit.saturating_sub(used) / ch) * ch;

        let aligned_in = (samples.len() / ch) * ch;
        let to_write = aligned_in.min(free);
        if to_write < samples.len() {
            self.producer
                .0
                .overruns
                .fetch_add((samples.len() - to_write) as u64, Ordering::Relaxed);
        }

        for &raw in &samples[..to_write] {
            let s = if raw.is_finite() { raw } else { 0.0 };
            // SAFETY: Single producer exclusively writes slots in `[w, w + to_write)` which
            // do not overlap `[r, w)` read by the consumer.
            unsafe {
                *self.buf[w & self.mask].get() = s;
            }
            w = w.wrapping_add(1);
        }
        self.producer.0.write_pos.store(w, Ordering::Release);
    }

    /// Consumer-only real-time pull: fills `out` with buffered samples, performing frame-locked
    /// click-free gain ramping, sample-rate-invariant exponential fade-out on underrun, and
    /// tiered soft/full re-priming to avoid long mute holes on isolated micro-underruns.
    /// Never locks, allocates, or logs.
    pub(crate) fn pop_with_smooth(
        &self,
        out: &mut [f32],
        target_gain: f32,
        smooth: &mut ConsumerSmoothState,
    ) -> usize {
        let preroll = self.preroll_samples.load(Ordering::Acquire);
        let ch_count = smooth.channels.clamp(1, MAX_RING_CHANNELS);
        let sr = smooth.sample_rate_hz.max(self.sample_rate_hz).max(8_000) as f32;
        // Frame-locked ~6 ms gain ramp regardless of sample rate or channel count.
        let ramp_step = 1.0_f32 / (0.006 * sr).max(1.0);
        // Sample-rate-invariant ~4 ms exponential fade-out per frame.
        let decay_per_frame = (-1.0_f32 / (0.004 * sr).max(1.0)).exp();

        if self.flush_requested.swap(false, Ordering::AcqRel) {
            let w = self.producer.0.write_pos.load(Ordering::Acquire);
            self.consumer.0.read_pos.store(w, Ordering::Release);
            self.consumer
                .0
                .primed
                .store(preroll == 0, Ordering::Release);
            self.consumer
                .0
                .soft_reprime_allowed
                .store(false, Ordering::Relaxed);
            self.consumer
                .0
                .consecutive_underruns
                .store(0, Ordering::Relaxed);
            smooth.current_gain = 0.0;
        }

        let mut r = self.consumer.0.read_pos.load(Ordering::Relaxed);
        let w = self.producer.0.write_pos.load(Ordering::Acquire);
        let avail = w.wrapping_sub(r) & self.mask;

        // Wait cleanly for initial or post-underrun pre-roll cushion without false underruns.
        if !self.consumer.0.primed.load(Ordering::Acquire) {
            // Isolated micro-underrun can resume at half-preroll (>= 12 ms) to avoid 120-140ms
            // mute holes while still restoring a safety cushion; startup/flush/repeated underruns
            // wait for full preroll.
            let min_soft = ((sr * 0.012) as usize) * ch_count;
            let strict = self.strict_full_reprime.load(Ordering::Acquire);
            let required =
                if !strict && self.consumer.0.soft_reprime_allowed.load(Ordering::Relaxed) {
                    ((preroll / 2).max(min_soft).min(preroll) / ch_count) * ch_count
                } else {
                    preroll
                };
            if avail < required {
                decay_tail_to_silence(out, smooth, ch_count, decay_per_frame);
                smooth.current_gain = 0.0;
                return 0;
            }
            self.consumer.0.primed.store(true, Ordering::Release);
            self.consumer
                .0
                .soft_reprime_allowed
                .store(false, Ordering::Relaxed);
            // Fade smoothly in from 0 after re-priming so playback resumes click-free
            smooth.current_gain = 0.0;
        }

        // Keep reads aligned to whole frames so channels stay locked even on partial availability.
        let aligned_avail = (avail / ch_count) * ch_count;
        let to_read = out.len().min(aligned_avail);

        for (i, slot) in out[..to_read].iter_mut().enumerate() {
            // SAFETY: Single consumer exclusively reads `[r, r + to_read)` published with Release.
            let raw = unsafe { *self.buf[r & self.mask].get() };
            r = r.wrapping_add(1);
            let ch = i % ch_count;
            if ch == 0 {
                smooth.current_gain = approach(smooth.current_gain, target_gain, ramp_step);
            }
            let clean = if raw.is_finite() { raw } else { 0.0 };
            let sample = (clean * smooth.current_gain).clamp(-1.0, 1.0);
            *slot = sample;
            smooth.last_output[ch] = sample;
        }
        self.consumer.0.read_pos.store(r, Ordering::Release);

        if to_read < out.len() {
            // Click-free exponential fade-out from `last_output` instead of hard jump to 0.0
            decay_tail_to_silence(&mut out[to_read..], smooth, ch_count, decay_per_frame);
            smooth.current_gain = 0.0;
            let consec = self
                .consumer
                .0
                .consecutive_underruns
                .fetch_add(1, Ordering::Relaxed)
                + 1;
            if preroll > 0 {
                self.consumer.0.primed.store(false, Ordering::Release);
                self.consumer
                    .0
                    .soft_reprime_allowed
                    .store(consec == 1, Ordering::Relaxed);
                self.consumer
                    .0
                    .reprime_events
                    .fetch_add(1, Ordering::Relaxed);
            }
            self.consumer.0.underruns.fetch_add(1, Ordering::Relaxed);
        } else {
            self.consumer
                .0
                .consecutive_underruns
                .store(0, Ordering::Relaxed);
        }
        to_read
    }

    /// Backwards-compatible wrapper used by existing tests.
    #[cfg(test)]
    pub(crate) fn pop_with_gain(
        &self,
        out: &mut [f32],
        target_gain: f32,
        current_gain: &mut f32,
    ) -> usize {
        let mut smooth = ConsumerSmoothState {
            current_gain: *current_gain,
            channels: self.channels,
            sample_rate_hz: self.sample_rate_hz,
            last_output: [0.0; MAX_RING_CHANNELS],
        };
        let n = self.pop_with_smooth(out, target_gain, &mut smooth);
        *current_gain = smooth.current_gain;
        n
    }

    pub(crate) fn underruns(&self) -> u64 {
        self.consumer.0.underruns.load(Ordering::Relaxed)
    }

    pub(crate) fn overruns(&self) -> u64 {
        self.producer.0.overruns.load(Ordering::Relaxed)
    }

    pub(crate) fn reprime_events(&self) -> u64 {
        self.consumer.0.reprime_events.load(Ordering::Relaxed)
    }
}

/// Smoothly decays the last played sample per channel down to 0.0 (~4 ms time constant,
/// invariant to sample rate) to eliminate audible pops/clicks on underrun or pre-roll transitions.
#[inline]
fn decay_tail_to_silence(
    tail: &mut [f32],
    smooth: &mut ConsumerSmoothState,
    ch_count: usize,
    decay_per_frame: f32,
) {
    let mut i = 0;
    while i < tail.len() {
        let ch = i % ch_count;
        let prev = smooth.last_output[ch];
        let v = if prev.is_finite() {
            prev * decay_per_frame
        } else {
            0.0
        };
        let clamped = if v.abs() < 1e-5 { 0.0 } else { v };
        smooth.last_output[ch] = clamped;
        tail[i] = clamped;
        i += 1;
    }
}

#[inline]
fn approach(cur: f32, target: f32, step: f32) -> f32 {
    if (target - cur).abs() <= step {
        target
    } else if target > cur {
        cur + step
    } else {
        cur - step
    }
}

/// Converts interleaved `f32` PCM (`src_rate`, `src_channels`) to the target WASAPI device's
/// `(dst_rate, dst_channels)` on the producer thread (off the real-time audio callback).
pub fn convert_and_resample_f32_interleaved(
    src: &[f32],
    src_rate: u32,
    src_channels: usize,
    dst_rate: u32,
    dst_channels: usize,
    out: &mut Vec<f32>,
) {
    out.clear();
    if src.is_empty() || src_channels == 0 || dst_channels == 0 || src_rate == 0 || dst_rate == 0 {
        return;
    }
    let src_frames = src.len() / src_channels;
    if src_frames == 0 {
        return;
    }

    let sample_at = |frame: usize, ch: usize| -> f32 {
        let f = frame.min(src_frames - 1);
        let base = f * src_channels;
        if src_channels == 1 {
            src[base]
        } else if dst_channels == 1 {
            // Stereo/multi -> mono downmix
            let mut sum = 0.0f32;
            for c in 0..src_channels {
                sum += src[base + c];
            }
            sum / src_channels as f32
        } else if ch < src_channels {
            src[base + ch]
        } else if ch < 2 {
            src[base]
        } else {
            // Silence rear/LFE channels on 5.1/7.1 endpoints when source is stereo
            0.0
        }
    };

    if src_rate == dst_rate {
        out.reserve(src_frames * dst_channels);
        for f in 0..src_frames {
            for ch in 0..dst_channels {
                out.push(sample_at(f, ch));
            }
        }
        return;
    }

    let ratio = src_rate as f64 / dst_rate as f64;
    let dst_frames = ((src_frames as f64 / ratio).round() as usize).max(1);
    out.reserve(dst_frames * dst_channels);

    for df in 0..dst_frames {
        let pos = df as f64 * ratio;
        let idx0 = (pos.floor() as usize).min(src_frames - 1);
        let idx1 = (idx0 + 1).min(src_frames - 1);
        let frac = (pos - idx0 as f64) as f32;
        for ch in 0..dst_channels {
            let s0 = sample_at(idx0, ch);
            let s1 = sample_at(idx1, ch);
            out.push(s0 + (s1 - s0) * frac);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_free_spsc_ring_handles_push_pull_overrun_underrun_and_flush() {
        let ring = SpscAudioRing::with_min_capacity(2048);
        let mut gain = 1.0_f32;

        // Push 400 samples under 512 limit
        let input = vec![0.5_f32; 400];
        ring.push_slice(&input, 512);
        assert_eq!(ring.len(), 400);
        assert_eq!(ring.overruns(), 0);

        // Overrun past 512 drops tail cleanly
        ring.push_slice(&[0.25_f32; 300], 512);
        assert_eq!(ring.len(), 512);
        assert_eq!(ring.overruns(), 188);

        // Pull 512 samples
        let mut out = vec![0.0_f32; 512];
        let read = ring.pop_with_gain(&mut out, 1.0, &mut gain);
        assert_eq!(read, 512);
        assert!((out[0] - 0.5).abs() < 1e-4);
        assert_eq!(ring.underruns(), 0);

        // Pull on empty ring fills silence and increments underruns
        let read2 = ring.pop_with_gain(&mut out[..64], 1.0, &mut gain);
        assert_eq!(read2, 0);
        assert!(out[..64].iter().all(|&v| v == 0.0));
        assert_eq!(ring.underruns(), 1);

        // Flush discards queued samples without race
        ring.push_slice(&[0.8_f32; 256], 512);
        ring.request_flush();
        let read3 = ring.pop_with_gain(&mut out[..64], 1.0, &mut gain);
        assert_eq!(read3, 0);
        assert_eq!(ring.len(), 0);
    }

    #[test]
    fn converts_sample_rate_and_channels_accurately() {
        // 441 frames stereo @ 44.1kHz -> ~480 frames stereo @ 48kHz
        let mut src = Vec::with_capacity(441 * 2);
        for _ in 0..441 {
            src.push(0.5);
            src.push(-0.5);
        }
        let mut out = Vec::new();
        convert_and_resample_f32_interleaved(&src, 44_100, 2, 48_000, 2, &mut out);
        assert_eq!(out.len(), 480 * 2);
        assert!((out[0] - 0.5).abs() < 1e-4);
        assert!((out[1] + 0.5).abs() < 1e-4);

        // Stereo -> Mono downmix cancels +0.5 and -0.5 to 0.0
        convert_and_resample_f32_interleaved(&src, 44_100, 2, 44_100, 1, &mut out);
        assert_eq!(out.len(), 441);
        assert!(out.iter().all(|&v| v.abs() < 1e-4));
    }

    #[test]
    fn underrun_fades_out_smoothly_and_triggers_automatic_reprime() {
        let ring = SpscAudioRing::with_min_capacity_and_preroll(4096, 256);
        let mut smooth = ConsumerSmoothState::new(2);
        smooth.current_gain = 1.0;

        // Fill exactly preroll (256 samples) -> primes cleanly
        ring.push_slice(&vec![0.8_f32; 256], 2048);
        let mut out = vec![0.0_f32; 384];
        let read = ring.pop_with_smooth(&mut out, 1.0, &mut smooth);
        assert_eq!(read, 256);
        assert_eq!(ring.underruns(), 1);
        // Must automatically reset primed=false to prevent cascading underruns!
        assert!(!ring.is_primed());
        // Tail immediately after `to_read` must decay smoothly from ~0.8 instead of hard-snapping to 0.0
        let last_real = out[255];
        let first_tail = out[256];
        assert!(
            (last_real - first_tail).abs() < 0.08,
            "hard click detected at underrun boundary: {last_real} -> {first_tail}"
        );
        // And tail must decay close to 0 by the end of 64 frames (128 interleaved samples)
        assert!(out[383].abs() < 0.7);
    }

    #[test]
    fn ring_buffer_sanitizes_nan_keeps_frame_locked_ramp_and_6ch_alignment() {
        let ring = SpscAudioRing::with_format(4096, 0, 48_000, 6);
        let mut smooth = ConsumerSmoothState::with_sample_rate(6, 48_000);
        // Push 6-channel frame with NaN + Inf and trailing partial frame (2 extra samples)
        let input = [
            1.0_f32,
            f32::NAN,
            -0.5,
            f32::INFINITY,
            0.25,
            -0.25,
            0.9,
            0.9,
        ];
        ring.push_slice(&input, 2048);
        assert_eq!(ring.len(), 6, "push_slice must align to 6-channel frame");

        let mut out = vec![0.0_f32; 6];
        let read = ring.pop_with_smooth(&mut out, 1.0, &mut smooth);
        assert_eq!(read, 6);
        assert!(out.iter().all(|v| v.is_finite()));
        assert_eq!(out[1], 0.0);
        assert_eq!(out[3], 0.0);
        // All channels within frame 0 must share identical gain
        assert!(
            (out[0] - (-out[2] * 2.0)).abs() < 1e-5,
            "channels in the same frame must share identical ramp gain"
        );
    }

    #[test]
    fn isolated_micro_underrun_uses_soft_half_preroll_recovery() {
        let preroll = 4800 * 2; // 100 ms stereo @ 48 kHz
        let ring = SpscAudioRing::with_format(32768, preroll, 48_000, 2);
        let mut smooth = ConsumerSmoothState::with_sample_rate(2, 48_000);
        // Prime and trigger 1 isolated underrun
        ring.push_slice(&vec![0.5_f32; preroll], 32768);
        let mut out = vec![0.0_f32; preroll + 64];
        let _ = ring.pop_with_smooth(&mut out, 1.0, &mut smooth);
        assert!(!ring.is_primed());
        assert_eq!(ring.reprime_events(), 1);

        // Push 50 ms (half preroll) -> isolated underrun should soft-recover immediately!
        ring.push_slice(&vec![0.4_f32; preroll / 2], 32768);
        let mut out2 = vec![0.0_f32; 480 * 2];
        let read = ring.pop_with_smooth(&mut out2, 1.0, &mut smooth);
        assert_eq!(read, 480 * 2);
        assert!(ring.is_primed());
    }

    #[test]
    fn strict_full_reprime_requires_full_preroll_on_wifi() {
        let preroll = 4800 * 2; // 100 ms stereo @ 48 kHz
        let ring = SpscAudioRing::with_format(32768, preroll, 48_000, 2);
        ring.set_strict_full_reprime(true);
        let mut smooth = ConsumerSmoothState::with_sample_rate(2, 48_000);
        // Prime and trigger 1 underrun
        ring.push_slice(&vec![0.5_f32; preroll], 32768);
        let mut out = vec![0.0_f32; preroll + 64];
        let _ = ring.pop_with_smooth(&mut out, 1.0, &mut smooth);
        assert!(!ring.is_primed());

        // Half preroll must NOT resume when strict_full_reprime is active (avoids Wi-Fi crackle loop)
        ring.push_slice(&vec![0.4_f32; preroll / 2], 32768);
        let mut out2 = vec![0.0_f32; 480 * 2];
        let read_half = ring.pop_with_smooth(&mut out2, 1.0, &mut smooth);
        assert_eq!(read_half, 0);
        assert!(!ring.is_primed());

        // Full preroll resumes smoothly
        ring.push_slice(&vec![0.4_f32; preroll / 2], 32768);
        let read_full = ring.pop_with_smooth(&mut out2, 1.0, &mut smooth);
        assert_eq!(read_full, 480 * 2);
        assert!(ring.is_primed());
    }
}
