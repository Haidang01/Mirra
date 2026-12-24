//! Provenance-gated Audio/Video Synchronization & Drift Engine.
//!
//! Non-negotiable invariant:
//! - Cross-clock subtraction is FORBIDDEN when either stream uses `Synthetic` or `Unavailable`
//!   timestamps (`A01` / `A11`).
//! - Only enters `AvSyncState::Locked` when BOTH video and audio supply verified `SourceTicks`
//!   anchors within the same monotonic `SessionEpoch`.
//! - Video hold delay is strictly capped (`MAX_VIDEO_HOLD_MS = 33.0 ms`) so interactive
//!   desktop mirroring never stalls behind audio buffering.

use crate::video::TimestampProvenance;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Maximum delay (ms) the sync engine may recommend holding a video frame to align with audio.
pub const MAX_VIDEO_HOLD_MS: f32 = 33.0;
/// Discontinuity step threshold (ms) that forces an immediate filter reset.
pub const SYNC_DISCONTINUITY_MS: f32 = 150.0;
/// Maximum drift rate (parts per million) clamped for resampler stability.
pub const MAX_DRIFT_PPM: f32 = 500.0;
/// Minimum spacing between OLS drift regression samples (500 ms).
const DRIFT_SAMPLE_INTERVAL_US: i64 = 500_000;
/// Minimum time span required before reporting an OLS clock-drift estimate (8.0 s).
const DRIFT_MIN_SPAN_US: i64 = 8_000_000;
/// Rolling window capacity for OLS clock-drift regression (40 samples @ 500 ms = 20 s).
const DRIFT_WINDOW_CAPACITY: usize = 40;
/// Number of initial EWMA offset updates to skip before seeding the OLS drift window
/// so a single noisy startup anchor cannot create a false transient drift slope.
const DRIFT_WARMUP_UPDATES: u32 = 25;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvSyncState {
    /// One or both clocks are `Synthetic` or `Unavailable`; streams run independently without fake sync.
    #[default]
    IndependentUnverified,
    /// Verified source clocks present; accumulating initial anchor pair.
    Acquiring,
    /// Verified shared clock lock active with bounded offset and drift tracking.
    Locked,
    /// A large timestamp step (>150ms) reset the filter; re-acquiring cleanly.
    DiscontinuityReset,
}

impl AvSyncState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IndependentUnverified => "independent_unverified",
            Self::Acquiring => "acquiring",
            Self::Locked => "locked",
            Self::DiscontinuityReset => "discontinuity_reset",
        }
    }

    pub fn label_vi(self) -> &'static str {
        match self {
            Self::IndependentUnverified => "Độc lập (Chưa có clock chung)",
            Self::Acquiring => "Đang đồng bộ clock...",
            Self::Locked => "Đã đồng bộ A/V",
            Self::DiscontinuityReset => "Đang tái đồng bộ A/V",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClockAnchor {
    pub epoch: u64,
    pub provenance: TimestampProvenance,
    /// Media timestamp converted to microseconds in the source clock domain.
    pub media_time_us: i64,
    /// Host monotonic timestamp in microseconds when this sample reached the playback boundary.
    pub host_time_us: i64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AvSyncDecision {
    pub state: AvSyncState,
    /// Signed offset `video_media_time - audio_media_time` in milliseconds (positive = video ahead).
    pub offset_ms: Option<f32>,
    /// Estimated relative clock drift in PPM (clamped to `±500 ppm`).
    pub drift_ppm: f32,
    /// Bounded delay (0..=33ms) to hold video presentation if video is slightly ahead of audio.
    pub recommended_video_hold_ms: f32,
}

/// Pure, deterministic A/V clock synchronization state machine.
#[derive(Debug, Clone)]
pub struct AvSyncEngine {
    epoch: u64,
    state: AvSyncState,
    last_audio: Option<ClockAnchor>,
    last_video: Option<ClockAnchor>,
    smoothed_offset_ms: Option<f32>,
    /// Heavy low-pass filtered offset dedicated to clock-drift OLS regression so WASAPI's
    /// 10 ms shared-mode quantum sawtooth doesn't create false ±300 ppm transient slopes.
    drift_lpf_offset_ms: Option<f64>,
    /// Rolling long-baseline `(host_time_us, drift_lpf_offset_ms)` window for OLS drift estimation.
    drift_window: VecDeque<(i64, f64)>,
    warmup_updates: u32,
    drift_ppm: f32,
    discontinuities: u64,
}

impl Default for AvSyncEngine {
    fn default() -> Self {
        Self::new(0)
    }
}

impl AvSyncEngine {
    pub fn new(epoch: u64) -> Self {
        Self {
            epoch,
            state: AvSyncState::IndependentUnverified,
            last_audio: None,
            last_video: None,
            smoothed_offset_ms: None,
            drift_lpf_offset_ms: None,
            drift_window: VecDeque::with_capacity(DRIFT_WINDOW_CAPACITY),
            warmup_updates: 0,
            drift_ppm: 0.0,
            discontinuities: 0,
        }
    }

    pub fn reset_for_epoch(&mut self, epoch: u64) {
        self.epoch = epoch;
        self.state = AvSyncState::IndependentUnverified;
        self.last_audio = None;
        self.last_video = None;
        self.smoothed_offset_ms = None;
        self.drift_lpf_offset_ms = None;
        self.drift_window.clear();
        self.warmup_updates = 0;
        self.drift_ppm = 0.0;
    }

    pub fn state(&self) -> AvSyncState {
        self.state
    }

    pub fn discontinuities(&self) -> u64 {
        self.discontinuities
    }

    pub fn update_audio(&mut self, anchor: ClockAnchor) -> AvSyncDecision {
        if anchor.epoch < self.epoch {
            return self.current_decision();
        }
        if anchor.epoch > self.epoch {
            self.reset_for_epoch(anchor.epoch);
        }
        self.last_audio = Some(anchor);
        self.recompute()
    }

    pub fn update_video(&mut self, anchor: ClockAnchor) -> AvSyncDecision {
        if anchor.epoch < self.epoch {
            return self.current_decision();
        }
        if anchor.epoch > self.epoch {
            self.reset_for_epoch(anchor.epoch);
        }
        self.last_video = Some(anchor);
        self.recompute()
    }

    fn recompute(&mut self) -> AvSyncDecision {
        let (Some(a), Some(v)) = (self.last_audio, self.last_video) else {
            let any_verified = self
                .last_audio
                .map(|x| is_verified_clock(x.provenance))
                .unwrap_or(false)
                || self
                    .last_video
                    .map(|x| is_verified_clock(x.provenance))
                    .unwrap_or(false);
            self.state = if any_verified {
                AvSyncState::Acquiring
            } else {
                AvSyncState::IndependentUnverified
            };
            return self.current_decision();
        };

        // Strict A01/A11 gate: NEVER compute A/V sync offset from Synthetic or Unavailable clocks!
        if !is_verified_clock(a.provenance)
            || !is_verified_clock(v.provenance)
            || a.epoch != v.epoch
        {
            self.state = AvSyncState::IndependentUnverified;
            self.smoothed_offset_ms = None;
            self.drift_ppm = 0.0;
            return self.current_decision();
        }

        // Compare relative media positions adjusted to the same host instant:
        // extrapolated_audio_media_at_v = a.media_time_us + (v.host_time_us - a.host_time_us)
        let host_delta_us = v.host_time_us.saturating_sub(a.host_time_us);
        let expected_audio_at_v = a.media_time_us.saturating_add(host_delta_us);
        let raw_offset_ms = (v.media_time_us.saturating_sub(expected_audio_at_v)) as f32 / 1000.0;

        if let Some(prev) = self.smoothed_offset_ms {
            if (raw_offset_ms - prev).abs() > SYNC_DISCONTINUITY_MS {
                self.discontinuities = self.discontinuities.saturating_add(1);
                self.smoothed_offset_ms = Some(raw_offset_ms);
                self.drift_lpf_offset_ms = Some(raw_offset_ms as f64);
                self.drift_window.clear();
                self.warmup_updates = 0;
                self.drift_ppm = 0.0;
                self.state = AvSyncState::DiscontinuityReset;
                return self.current_decision();
            }

            let next_smoothed = prev * 0.85 + raw_offset_ms * 0.15;
            self.smoothed_offset_ms = Some(next_smoothed);
            let next_lpf = self
                .drift_lpf_offset_ms
                .map(|p| p * 0.96 + (raw_offset_ms as f64) * 0.04)
                .unwrap_or(raw_offset_ms as f64);
            self.drift_lpf_offset_ms = Some(next_lpf);
            self.warmup_updates = self.warmup_updates.saturating_add(1);
            if self.warmup_updates >= DRIFT_WARMUP_UPDATES {
                self.record_drift_sample(v.host_time_us, next_lpf);
            }
            self.state = AvSyncState::Locked;
        } else {
            self.smoothed_offset_ms = Some(raw_offset_ms);
            self.drift_lpf_offset_ms = Some(raw_offset_ms as f64);
            self.drift_window.clear();
            self.warmup_updates = 0;
            self.state = AvSyncState::Locked;
        }

        self.current_decision()
    }

    /// Updates the long-baseline (3–15 s) Ordinary Least Squares slope estimator for clock drift.
    fn record_drift_sample(&mut self, host_time_us: i64, smoothed_offset_ms: f64) {
        if let Some(&(last_t, _)) = self.drift_window.back() {
            if host_time_us <= last_t {
                return;
            }
            if host_time_us.saturating_sub(last_t) < DRIFT_SAMPLE_INTERVAL_US {
                return;
            }
        }
        if self.drift_window.len() >= DRIFT_WINDOW_CAPACITY {
            self.drift_window.pop_front();
        }
        self.drift_window
            .push_back((host_time_us, smoothed_offset_ms));

        if self.drift_window.len() < 6 {
            return;
        }
        let (t0, _) = self.drift_window[0];
        let (t_end, _) = *self.drift_window.back().unwrap();
        if t_end.saturating_sub(t0) < DRIFT_MIN_SPAN_US {
            return;
        }

        let n = self.drift_window.len() as f64;
        let mut sum_x = 0.0f64;
        let mut sum_y = 0.0f64;
        for &(t, y) in &self.drift_window {
            let x = (t - t0) as f64 / 1_000_000.0;
            sum_x += x;
            sum_y += y;
        }
        let mean_x = sum_x / n;
        let mean_y = sum_y / n;

        let mut s_xx = 0.0f64;
        let mut s_xy = 0.0f64;
        for &(t, y) in &self.drift_window {
            let dx = ((t - t0) as f64 / 1_000_000.0) - mean_x;
            let dy = y - mean_y;
            s_xx += dx * dx;
            s_xy += dx * dy;
        }
        if s_xx > 1e-6 {
            // slope is in ms/s; 1 ms/s == 1000 us/s == 1000 ppm
            let inst_ppm = ((s_xy / s_xx) * 1000.0) as f32;
            let clamped = inst_ppm.clamp(-MAX_DRIFT_PPM, MAX_DRIFT_PPM);
            self.drift_ppm = self.drift_ppm * 0.85 + clamped * 0.15;
        }
    }

    pub fn current_decision(&self) -> AvSyncDecision {
        let hold = match (self.state, self.smoothed_offset_ms) {
            (AvSyncState::Locked, Some(off)) if off > 4.0 => off.clamp(0.0, MAX_VIDEO_HOLD_MS),
            _ => 0.0,
        };
        AvSyncDecision {
            state: self.state,
            offset_ms: if matches!(
                self.state,
                AvSyncState::Locked | AvSyncState::DiscontinuityReset
            ) {
                self.smoothed_offset_ms
            } else {
                None
            },
            drift_ppm: self.drift_ppm,
            recommended_video_hold_ms: hold,
        }
    }
}

fn is_verified_clock(prov: TimestampProvenance) -> bool {
    matches!(prov, TimestampProvenance::SourceTicks { .. })
}

/// Parses the first RFC 3550 RTCP Sender Report (`PT = 200`) from a (possibly compound) RTCP
/// datagram, returning `(ntp_time_us, rtp_timestamp)` when a non-zero NTP timestamp is present.
pub fn parse_rtcp_sr_ntp_rtp(buf: &[u8]) -> Option<(i64, u32)> {
    let mut off = 0usize;
    while off + 4 <= buf.len() {
        let pt = buf[off + 1];
        let len_words = u16::from_be_bytes([buf[off + 2], buf[off + 3]]) as usize;
        let pkt_len = (len_words + 1) * 4;
        if pkt_len == 0 || off + pkt_len > buf.len() {
            break;
        }
        // RFC 3550 §6.4.1 SR: header(4) | SSRC(4) | NTP MSW(4) | NTP LSW(4) | RTP TS(4)
        if pt == 200 && pkt_len >= 20 {
            let ntp_msw =
                u32::from_be_bytes([buf[off + 8], buf[off + 9], buf[off + 10], buf[off + 11]]);
            let ntp_lsw =
                u32::from_be_bytes([buf[off + 12], buf[off + 13], buf[off + 14], buf[off + 15]]);
            let rtp_ts =
                u32::from_be_bytes([buf[off + 16], buf[off + 17], buf[off + 18], buf[off + 19]]);
            if ntp_msw == 0 && ntp_lsw == 0 {
                return None;
            }
            let frac_us = ((ntp_lsw as u64) * 1_000_000) >> 32;
            let ntp_us = (ntp_msw as i64)
                .saturating_mul(1_000_000)
                .saturating_add(frac_us as i64);
            return Some((ntp_us, rtp_ts));
        }
        off += pkt_len;
    }
    None
}

/// Maps 32-bit RTP timestamps from a single stream into the sender's shared 64-bit NTP
/// microsecond clock domain once anchored by a real RFC 3550 RTCP Sender Report.
#[derive(Debug, Clone, Copy)]
pub struct RtcpSrClockMapper {
    clock_hz: u32,
    anchor: Option<(i64, u32)>,
}

impl RtcpSrClockMapper {
    pub const fn new(clock_hz: u32) -> Self {
        Self {
            clock_hz,
            anchor: None,
        }
    }

    pub fn update_from_rtcp(&mut self, rtcp_bytes: &[u8]) -> bool {
        if let Some(pair) = parse_rtcp_sr_ntp_rtp(rtcp_bytes) {
            self.anchor = Some(pair);
            true
        } else {
            false
        }
    }

    pub fn has_anchor(&self) -> bool {
        self.anchor.is_some()
    }

    /// Converts an RTP timestamp into the anchored NTP microsecond timeline, handling 32-bit
    /// wraparound via signed tick difference. Returns `None` until a verified SR arrives.
    pub fn rtp_to_ntp_us(&self, rtp_ts: u32) -> Option<i64> {
        let (sr_ntp_us, sr_rtp_ts) = self.anchor?;
        if self.clock_hz == 0 {
            return None;
        }
        let delta_ticks = rtp_ts.wrapping_sub(sr_rtp_ts) as i32 as i128;
        let delta_us = (delta_ticks * 1_000_000i128) / (self.clock_hz as i128);
        Some(sr_ntp_us.saturating_add(delta_us as i64))
    }
}

/// Thread-safe, shared A/V synchronization tracker bridging CoreDevice video RTP ingress
/// and WASAPI audio playback boundaries under a single monotonic host clock origin.
#[derive(Clone, Debug)]
pub struct AvSyncTracker {
    origin: Instant,
    inner: Arc<Mutex<AvSyncEngine>>,
    present_video_clock_active: Arc<AtomicBool>,
}

impl Default for AvSyncTracker {
    fn default() -> Self {
        Self::new(0)
    }
}

impl AvSyncTracker {
    pub fn new(epoch: u64) -> Self {
        Self {
            origin: Instant::now(),
            inner: Arc::new(Mutex::new(AvSyncEngine::new(epoch))),
            present_video_clock_active: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Marks whether a live window renderer is driving `update_video()` at the actual GPU
    /// present boundary, suppressing redundant RTP-ingress video clock updates.
    pub fn set_present_video_clock_active(&self, active: bool) {
        self.present_video_clock_active
            .store(active, Ordering::Release);
    }

    #[inline]
    pub fn is_present_video_clock_active(&self) -> bool {
        self.present_video_clock_active.load(Ordering::Acquire)
    }

    pub fn host_time_us_at(&self, at: Instant) -> i64 {
        at.saturating_duration_since(self.origin).as_micros() as i64
    }

    pub fn now_host_time_us(&self) -> i64 {
        self.origin.elapsed().as_micros() as i64
    }

    pub fn reset_for_epoch(&self, epoch: u64) {
        if let Ok(mut g) = self.inner.lock() {
            g.reset_for_epoch(epoch);
        }
    }

    pub fn update_video(&self, anchor: ClockAnchor) -> AvSyncDecision {
        self.inner
            .lock()
            .map(|mut g| g.update_video(anchor))
            .unwrap_or(AvSyncDecision {
                state: AvSyncState::IndependentUnverified,
                offset_ms: None,
                drift_ppm: 0.0,
                recommended_video_hold_ms: 0.0,
            })
    }

    pub fn update_audio(&self, anchor: ClockAnchor) -> AvSyncDecision {
        self.inner
            .lock()
            .map(|mut g| g.update_audio(anchor))
            .unwrap_or(AvSyncDecision {
                state: AvSyncState::IndependentUnverified,
                offset_ms: None,
                drift_ppm: 0.0,
                recommended_video_hold_ms: 0.0,
            })
    }

    pub fn decision(&self) -> AvSyncDecision {
        self.inner
            .lock()
            .map(|g| g.current_decision())
            .unwrap_or(AvSyncDecision {
                state: AvSyncState::IndependentUnverified,
                offset_ms: None,
                drift_ppm: 0.0,
                recommended_video_hold_ms: 0.0,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rtcp_sr_and_maps_audio_and_video_rtp_to_shared_ntp_domain() {
        // Construct an RFC 3550 Sender Report: V=2, RC=0, PT=200, len=6 words (28 bytes)
        let mut sr = vec![0u8; 28];
        sr[0] = 0x80;
        sr[1] = 200;
        sr[2..4].copy_from_slice(&6u16.to_be_bytes());
        sr[4..8].copy_from_slice(&0x1234_5678u32.to_be_bytes()); // SSRC
        sr[8..12].copy_from_slice(&1000u32.to_be_bytes()); // NTP MSW = 1000s
        sr[12..16].copy_from_slice(&0x8000_0000u32.to_be_bytes()); // NTP LSW = 0.5s
        sr[16..20].copy_from_slice(&48_000u32.to_be_bytes()); // RTP TS

        let mut mapper = RtcpSrClockMapper::new(48_000);
        assert!(!mapper.has_anchor());
        assert_eq!(mapper.rtp_to_ntp_us(48_480), None);
        assert!(mapper.update_from_rtcp(&sr));
        assert!(mapper.has_anchor());

        // +480 ticks @ 48 kHz = +10,000 us -> 1000.510s
        let mapped = mapper.rtp_to_ntp_us(48_480).unwrap();
        assert_eq!(mapped, 1_000_510_000);
    }

    #[test]
    fn refuses_sync_lock_when_either_clock_is_synthetic_or_unavailable() {
        let mut sync = AvSyncEngine::new(1);
        sync.update_audio(ClockAnchor {
            epoch: 1,
            provenance: TimestampProvenance::SourceTicks { clock_hz: 44_100 },
            media_time_us: 1_000_000,
            host_time_us: 1_000_000,
        });
        let dec = sync.update_video(ClockAnchor {
            epoch: 1,
            provenance: TimestampProvenance::Synthetic,
            media_time_us: 1_020_000,
            host_time_us: 1_000_000,
        });
        assert_eq!(dec.state, AvSyncState::IndependentUnverified);
        assert_eq!(dec.offset_ms, None);
        assert_eq!(dec.recommended_video_hold_ms, 0.0);
    }

    #[test]
    fn locks_verified_clocks_caps_video_hold_and_resets_on_discontinuity_or_epoch() {
        let mut sync = AvSyncEngine::new(1);
        let src_v = TimestampProvenance::SourceTicks { clock_hz: 90_000 };
        let src_a = TimestampProvenance::SourceTicks { clock_hz: 48_000 };

        // Video 15ms ahead of audio -> recommends ~15ms hold
        sync.update_audio(ClockAnchor {
            epoch: 1,
            provenance: src_a,
            media_time_us: 1_000_000,
            host_time_us: 10_000_000,
        });
        let d1 = sync.update_video(ClockAnchor {
            epoch: 1,
            provenance: src_v,
            media_time_us: 1_015_000,
            host_time_us: 10_000_000,
        });
        assert_eq!(d1.state, AvSyncState::Locked);
        assert!((d1.offset_ms.unwrap() - 15.0).abs() < 0.01);
        assert!((d1.recommended_video_hold_ms - 15.0).abs() < 0.01);

        // Video 90ms ahead (within discontinuity limit) -> hold MUST stay capped at 33ms
        sync.update_audio(ClockAnchor {
            epoch: 1,
            provenance: src_a,
            media_time_us: 1_500_000,
            host_time_us: 10_500_000,
        });
        let mut d_cap = d1;
        for step in 1..=20 {
            d_cap = sync.update_video(ClockAnchor {
                epoch: 1,
                provenance: src_v,
                media_time_us: 1_590_000 + step * 16_000,
                host_time_us: 10_500_000 + step * 16_000,
            });
        }
        assert!(d_cap.recommended_video_hold_ms <= MAX_VIDEO_HOLD_MS);

        // 500ms discontinuity step -> DiscontinuityReset
        let d_jump = sync.update_video(ClockAnchor {
            epoch: 1,
            provenance: src_v,
            media_time_us: 2_500_000,
            host_time_us: 10_850_000,
        });
        assert_eq!(d_jump.state, AvSyncState::DiscontinuityReset);
        assert_eq!(sync.discontinuities(), 1);

        // Epoch bump resets cleanly
        sync.reset_for_epoch(2);
        assert_eq!(sync.state(), AvSyncState::IndependentUnverified);
    }

    #[test]
    fn ols_drift_estimator_rejects_short_term_jitter_and_tracks_true_crystal_drift() {
        let src_v = TimestampProvenance::SourceTicks { clock_hz: 24_000 };
        let src_a = TimestampProvenance::SourceTicks { clock_hz: 48_000 };

        // Case 1: 0 ppm true drift with ±2.0 ms alternating frame/packet jitter over 12s
        // Previously a 200ms raw differentiator amplified this to ±250..500 ppm; OLS must stay calm.
        let mut sync_zero = AvSyncEngine::new(1);
        for step in 0..=240i64 {
            let host_us = step * 50_000; // 50 ms step -> 12 s total
            let jitter_us = if step % 2 == 0 { 2_000 } else { -2_000 };
            sync_zero.update_audio(ClockAnchor {
                epoch: 1,
                provenance: src_a,
                media_time_us: host_us,
                host_time_us: host_us,
            });
            sync_zero.update_video(ClockAnchor {
                epoch: 1,
                provenance: src_v,
                media_time_us: host_us + 25_000 + jitter_us,
                host_time_us: host_us,
            });
        }
        let d_zero = sync_zero.current_decision();
        assert!(
            d_zero.drift_ppm.abs() < 25.0,
            "expected <25 ppm under 0 ppm + ±2ms jitter, got {} ppm",
            d_zero.drift_ppm
        );

        // Case 2: True +40 ppm relative clock drift over 20s -> converges cleanly near +40 ppm
        let mut sync_40 = AvSyncEngine::new(1);
        for step in 0..=400i64 {
            let host_us = step * 50_000; // 20 s total
            let drift_us = (host_us * 40) / 1_000_000; // +40 ppm
            sync_40.update_audio(ClockAnchor {
                epoch: 1,
                provenance: src_a,
                media_time_us: host_us,
                host_time_us: host_us,
            });
            sync_40.update_video(ClockAnchor {
                epoch: 1,
                provenance: src_v,
                media_time_us: host_us + 25_000 + drift_us,
                host_time_us: host_us,
            });
        }
        let d_40 = sync_40.current_decision();
        assert!(
            (d_40.drift_ppm - 40.0).abs() < 10.0,
            "expected ~+40 ppm drift convergence, got {} ppm",
            d_40.drift_ppm
        );
    }
}
