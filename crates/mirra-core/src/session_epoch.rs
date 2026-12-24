//! Monotonic session epoch coordination and honest backend streaming capability matrix
//!.

use crate::capability::SessionMode;
use crate::video::{MediaId, TimestampProvenance};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Thread-safe monotonic session epoch coordinator.
/// Every transport hot-swap or session restart bumps the epoch so stale frames,
/// audio buffers, or queued HID input from a dead session can never commit.
#[derive(Debug, Clone)]
pub struct SessionEpochGuard {
    epoch: Arc<AtomicU64>,
}

impl Default for SessionEpochGuard {
    fn default() -> Self {
        Self::new(1)
    }
}

impl SessionEpochGuard {
    pub fn new(initial: u64) -> Self {
        Self {
            epoch: Arc::new(AtomicU64::new(initial)),
        }
    }

    pub fn current(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    /// Atomically advances to the next monotonic epoch and returns it.
    pub fn advance(&self) -> u64 {
        self.epoch.fetch_add(1, Ordering::AcqRel).saturating_add(1)
    }

    pub fn is_current(&self, candidate_epoch: u64) -> bool {
        candidate_epoch == self.current()
    }

    /// Determines whether an incoming media unit (`id`) should be accepted given
    /// the current active epoch and the previously presented `MediaId`.
    pub fn accepts_media(&self, id: MediaId, last_accepted: Option<MediaId>) -> bool {
        let active = self.current();
        if id.epoch < active {
            return false;
        }
        match last_accepted {
            Some(prev) if id.epoch < prev.epoch => false,
            Some(prev) if id == prev => false,
            _ => true,
        }
    }
}

/// Truthful level of upstream encoder/source quality control available on a backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceQualityControl {
    /// Upstream encoder cannot be safely reconfigured by host (CoreDevice, AirPlay, Mock).
    ReadOnly,
    /// Documented knobs exist (e.g. WDA MJPEG quality/scaling) but live effect requires P04 verification.
    DocumentedUnverified,
    /// Verified live source adaptation with tested rollback (only after P04 pass).
    VerifiedLive,
}

/// Truthful per-backend streaming capability descriptor.
/// High refresh (>60 FPS) and real-time audio stay explicitly false until lab PoCs
/// (P06/P07 and P08/P09/P10 + compliance) prove them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendStreamingCaps {
    pub mode: SessionMode,
    pub source_quality_control: SourceQualityControl,
    pub host_adaptation_supported: bool,
    pub verified_max_fps: u32,
    pub high_refresh_proven: bool,
    pub audio_supported: bool,
    pub timestamp_provenance: TimestampProvenance,
    pub supports_live_touch: bool,
    pub notes: String,
}

/// Returns the verified capability matrix entry for `mode`.
pub fn backend_streaming_caps(mode: SessionMode) -> BackendStreamingCaps {
    match mode {
        SessionMode::CoreDeviceUsb => BackendStreamingCaps {
            mode,
            source_quality_control: SourceQualityControl::ReadOnly,
            host_adaptation_supported: true,
            verified_max_fps: 60,
            high_refresh_proven: false,
            audio_supported: false,
            timestamp_provenance: TimestampProvenance::SourceTicks { clock_hz: 24_000 },
            supports_live_touch: true,
            notes: "USB Zero-WDA HEVC (24 kHz RTP clock, iOS AVConference capped at 60 FPS, 120Hz HID)."
                .to_string(),
        },
        SessionMode::CoreDeviceWifi => BackendStreamingCaps {
            mode,
            source_quality_control: SourceQualityControl::ReadOnly,
            host_adaptation_supported: true,
            verified_max_fps: 60,
            high_refresh_proven: false,
            audio_supported: false,
            timestamp_provenance: TimestampProvenance::SourceTicks { clock_hz: 24_000 },
            supports_live_touch: true,
            notes: "Wi-Fi Zero-WDA HEVC (24 kHz RTP clock, iOS AVConference capped at 60 FPS, 120Hz HID)."
                .to_string(),
        },
        SessionMode::AirPlayViewOnly => BackendStreamingCaps {
            mode,
            source_quality_control: SourceQualityControl::ReadOnly,
            host_adaptation_supported: true,
            verified_max_fps: 60,
            high_refresh_proven: false,
            audio_supported: false,
            timestamp_provenance: TimestampProvenance::Synthetic,
            supports_live_touch: false,
            notes: "AirPlay Mirroring view-only (synthetic PTS; audio deferred pending P08/compliance)."
                .to_string(),
        },
        SessionMode::WdaMjpegUsb | SessionMode::WdaMjpegWifi => BackendStreamingCaps {
            mode,
            source_quality_control: SourceQualityControl::DocumentedUnverified,
            host_adaptation_supported: true,
            verified_max_fps: 60,
            high_refresh_proven: false,
            audio_supported: false,
            timestamp_provenance: TimestampProvenance::HostMonotonic,
            supports_live_touch: false,
            notes: "WDA MJPEG fallback (intra-only pre-decode shedding; source knobs unverified pending P04)."
                .to_string(),
        },
        SessionMode::MockDemo => BackendStreamingCaps {
            mode,
            source_quality_control: SourceQualityControl::ReadOnly,
            host_adaptation_supported: true,
            verified_max_fps: 60,
            high_refresh_proven: false,
            audio_supported: false,
            timestamp_provenance: TimestampProvenance::Synthetic,
            supports_live_touch: false,
            notes: "Offline mock simulator (synthetic timestamps and frame generator).".to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_guard_rejects_stale_and_duplicate_media_after_generation_bump() {
        let guard = SessionEpochGuard::new(1);
        assert!(guard.is_current(1));
        assert!(guard.accepts_media(MediaId::new(1, 10), None));
        assert!(!guard.accepts_media(MediaId::new(1, 10), Some(MediaId::new(1, 10))));

        let next = guard.advance();
        assert_eq!(next, 2);
        assert!(!guard.is_current(1));
        // Stale frame from epoch 1 MUST be rejected even with a higher sequence number
        assert!(!guard.accepts_media(MediaId::new(1, 999), Some(MediaId::new(1, 10))));
        // Fresh frame from epoch 2 MUST be accepted
        assert!(guard.accepts_media(MediaId::new(2, 1), Some(MediaId::new(1, 10))));
    }

    #[test]
    fn backend_caps_are_honest_about_read_only_encoder_60fps_and_audio_deferral() {
        for mode in [
            SessionMode::CoreDeviceUsb,
            SessionMode::CoreDeviceWifi,
            SessionMode::AirPlayViewOnly,
            SessionMode::WdaMjpegUsb,
            SessionMode::WdaMjpegWifi,
            SessionMode::MockDemo,
        ] {
            let caps = backend_streaming_caps(mode);
            assert!(!caps.high_refresh_proven);
            assert!(!caps.audio_supported);
            assert_eq!(caps.verified_max_fps, 60);
            assert!(caps.host_adaptation_supported);
            assert_ne!(
                caps.source_quality_control,
                SourceQualityControl::VerifiedLive
            );
        }
        assert_eq!(
            backend_streaming_caps(SessionMode::AirPlayViewOnly).timestamp_provenance,
            TimestampProvenance::Synthetic
        );
        assert_eq!(
            backend_streaming_caps(SessionMode::CoreDeviceUsb).timestamp_provenance,
            TimestampProvenance::SourceTicks { clock_hz: 24_000 }
        );
    }
}
