use crate::i18n::ResolvedLanguage;
use crate::video::{MediaId, RenderOutcome, TimestampProvenance};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const STILL_PICTURE: Duration = Duration::from_millis(250);

const STAGE_SAMPLE_WINDOW: usize = 128;

/// Explicit measurement confidence for telemetry metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricConfidence {
    /// Directly timed by host instrumentation on real pipeline boundaries.
    Measured,
    /// Derived or bounded estimate from host signals (not a direct clock measurement).
    Estimated,
    /// Produced by synthetic/local tick generation rather than upstream source timing.
    Synthetic,
    /// Requires external hardware/instrumentation (e.g., high-speed optical camera) not present.
    #[default]
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Idle,
    Discovering,
    Probing,
    Streaming,
    Recovering,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    pub state: SessionState,
    pub session_epoch: u64,
    pub active_video_backend: String,
    pub active_input_backend: String,
    pub acceleration_mode: String,
    pub pipeline_transfer_mode: String,
    pub gpu_adapter: String,
    pub monitor_refresh_hz: Option<f32>,
    pub timestamp_provenance: TimestampProvenance,
    /// User/CLI requested target FPS (e.g., 30, 60, or experimental 90).
    pub requested_fps: u32,
    /// Actual negotiated FPS reported by the source protocol (e.g. CoreDevice `streamConfig.Framerate`).
    pub negotiated_fps: Option<u32>,
    /// Explicit fallback explanation when `requested_fps` exceeds what the device/protocol negotiated.
    pub fps_fallback_reason: Option<String>,
    /// Upstream source frame rate derived strictly from real source timestamp deltas.
    pub source_fps: f32,
    /// Host AU arrival rate on monotonic host clock.
    pub received_fps: f32,
    /// Decoded throughput FPS (existing metric retained for backward compatibility).
    pub fps: f32,
    /// Unique newly decoded video frames presented to the swapchain per second.
    pub unique_presented_fps: f32,
    /// GPU swapchain render submission rate per second (includes repeated UI redraws; distinct from `unique_presented_fps`).
    pub gpu_render_fps: f32,
    /// Source-adjusted 1% Low FPS (`1000 / frame_time_p99_ms`), excluding intentional iOS idle pauses (`source_dt > 24 ms`).
    pub fps_1pct_low: f32,
    /// Unfiltered raw 1% Low FPS (`1000 / raw_frame_time_p99_ms`), including all source idle pauses.
    pub raw_fps_1pct_low: f32,
    /// Total swapchain redraw rate including repeated UI/chrome redraws.
    pub redraw_rate_hz: f32,
    pub frame_time_ms: f32,
    /// Source-adjusted (active-cadence) inter-present frame time quantiles in ms.
    pub frame_time_p50_ms: f32,
    pub frame_time_p95_ms: f32,
    pub frame_time_p99_ms: f32,
    /// Unfiltered raw inter-present frame time quantiles in ms (includes iOS idle 30/10 FPS pauses).
    pub raw_frame_time_p50_ms: f32,
    pub raw_frame_time_p95_ms: f32,
    pub raw_frame_time_p99_ms: f32,
    pub decode_ms: f32,
    pub decode_p50_ms: f32,
    pub decode_p95_ms: f32,
    pub decode_p99_ms: f32,
    pub decode_max_ms: f32,
    pub gpu_upload_ms: f32,
    pub gpu_upload_p95_ms: f32,
    pub queue_wait_ms: f32,
    pub queue_wait_p95_ms: f32,
    pub frame_age_ms: f32,
    pub frame_age_p95_ms: f32,
    pub present_ms: f32,
    pub present_p95_ms: f32,
    pub hid_queue_ms: f32,
    pub hid_queue_p95_ms: f32,
    pub input_rtt_ms: f32,
    pub bitrate_kbps: u32,
    pub frame_width: u32,
    pub frame_height: u32,
    pub frames_ingressed: u64,
    pub frames_decoded: u64,
    /// Unique video frames actually presented to the GPU swapchain (excludes surface reconfigures
    /// and duplicate UI redraws — fixes S03).
    pub unique_frames_presented: u64,
    /// Backwards-compatible alias tracking presented frames (unique presents only; surface
    /// reconfigures are never counted).
    pub frames_presented: u64,
    /// Legacy alias retained for existing UI/CLI consumers; tracks presented frames when present
    /// instrumentation runs, falling back to decoded frames in headless probes.
    pub frames_rendered: u64,
    pub duplicate_presents: u64,
    pub surface_reconfigures: u64,
    pub redraw_count: u64,
    pub compressed_drops: u64,
    pub decoded_drops: u64,
    pub discontinuities: u64,
    pub frames_dropped: u64,
    pub reconnect_count: u32,
    pub first_frame_ms: Option<u64>,
    pub last_presented_seq: u64,
    pub audio_backend: String,
    pub audio_sample_rate_hz: u32,
    pub audio_channels: u16,
    pub audio_buffer_ms: f32,
    pub audio_underruns: u64,
    pub audio_overruns: u64,
    pub audio_channel_drops: u64,
    pub audio_rtp_packets: u64,
    pub audio_rtp_payload_type: Option<u8>,
    pub av_sync_state: String,
    pub av_offset_ms: Option<f32>,
    pub av_drift_ppm: Option<f32>,
    /// RFC 3550 inter-arrival jitter measured on active RTP video/audio stream (ms).
    pub network_jitter_ms: f32,
    /// RFC 3550 interval packet loss percentage (0.0..100.0).
    pub packet_loss_pct: f32,
    /// Classified network quality (`good`, `fair`, `weak`, `critical`).
    pub network_health: String,
    /// Active Adaptive Intelligence workload (`balanced`, `gaming`, `video`, `typing`).
    pub adaptive_workload: String,
    /// Plain everyday Vietnamese status badge for Control Hub.
    pub adaptive_status_vi: String,
    /// Plain everyday English status badge for Control Hub.
    #[serde(default)]
    pub adaptive_status_en: String,
    /// Compact one-line adaptive diagnostics summary for `Ctrl+Shift+F` HUD.
    pub adaptive_hud_summary: String,
    /// Active dynamic target audio buffer occupancy (ms).
    pub adaptive_audio_target_ms: f32,
    /// Proactive freeze recovery actions triggered in this session.
    pub freeze_recoveries: u64,
    /// Automatic GPU -> CPU decoder fallbacks performed in this session.
    pub decoder_fallbacks: u32,
    /// Total active (non-silence) audio RTP packets observed.
    pub audio_active_packets: u64,
    /// Monotonic count of mouse/touch pointer events.
    pub input_pointer_events: u64,
    /// Monotonic count of keyboard/IME/clipboard typing events.
    pub input_typing_events: u64,
    /// Whether the mirrored phone display is currently landscape.
    pub is_landscape: bool,
    /// Process CPU utilization percentage (0..100 normalized across logical cores) when available.
    pub cpu_usage_pct: Option<f32>,
    /// GPU utilization percentage when directly instrumented (honest `None` otherwise).
    pub gpu_usage_pct: Option<f32>,
    /// Optical end-to-end capture-to-display latency requires a calibrated optical rig.
    pub capture_to_display_confidence: MetricConfidence,
    /// Optical end-to-end input-to-photon latency requires a calibrated optical rig.
    pub input_to_photon_confidence: MetricConfidence,
    pub last_error: Option<String>,
}

impl TelemetrySnapshot {
    pub fn adaptive_status(&self, lang: ResolvedLanguage) -> &str {
        match lang {
            ResolvedLanguage::Vi => &self.adaptive_status_vi,
            ResolvedLanguage::En => {
                if self.adaptive_status_en.is_empty() {
                    &self.adaptive_status_vi
                } else {
                    &self.adaptive_status_en
                }
            }
        }
    }
}

impl Default for TelemetrySnapshot {
    fn default() -> Self {
        Self {
            state: SessionState::Idle,
            session_epoch: 0,
            active_video_backend: "none".to_string(),
            active_input_backend: "none".to_string(),
            acceleration_mode: "unknown".to_string(),
            pipeline_transfer_mode: "unknown".to_string(),
            gpu_adapter: "unknown".to_string(),
            monitor_refresh_hz: None,
            timestamp_provenance: TimestampProvenance::Unavailable,
            requested_fps: 60,
            negotiated_fps: None,
            fps_fallback_reason: None,
            source_fps: 0.0,
            received_fps: 0.0,
            fps: 0.0,
            unique_presented_fps: 0.0,
            gpu_render_fps: 0.0,
            fps_1pct_low: 0.0,
            raw_fps_1pct_low: 0.0,
            redraw_rate_hz: 0.0,
            frame_time_ms: 0.0,
            frame_time_p50_ms: 0.0,
            frame_time_p95_ms: 0.0,
            frame_time_p99_ms: 0.0,
            raw_frame_time_p50_ms: 0.0,
            raw_frame_time_p95_ms: 0.0,
            raw_frame_time_p99_ms: 0.0,
            decode_ms: 0.0,
            decode_p50_ms: 0.0,
            decode_p95_ms: 0.0,
            decode_p99_ms: 0.0,
            decode_max_ms: 0.0,
            gpu_upload_ms: 0.0,
            gpu_upload_p95_ms: 0.0,
            queue_wait_ms: 0.0,
            queue_wait_p95_ms: 0.0,
            frame_age_ms: 0.0,
            frame_age_p95_ms: 0.0,
            present_ms: 0.0,
            present_p95_ms: 0.0,
            hid_queue_ms: 0.0,
            hid_queue_p95_ms: 0.0,
            input_rtt_ms: 0.0,
            bitrate_kbps: 0,
            frame_width: 0,
            frame_height: 0,
            frames_ingressed: 0,
            frames_decoded: 0,
            unique_frames_presented: 0,
            frames_presented: 0,
            frames_rendered: 0,
            duplicate_presents: 0,
            surface_reconfigures: 0,
            redraw_count: 0,
            compressed_drops: 0,
            decoded_drops: 0,
            discontinuities: 0,
            frames_dropped: 0,
            reconnect_count: 0,
            first_frame_ms: None,
            last_presented_seq: 0,
            audio_backend: "disabled".to_string(),
            audio_sample_rate_hz: 0,
            audio_channels: 0,
            audio_buffer_ms: 0.0,
            audio_underruns: 0,
            audio_overruns: 0,
            audio_channel_drops: 0,
            audio_rtp_packets: 0,
            audio_rtp_payload_type: None,
            av_sync_state: "independent_unverified".to_string(),
            av_offset_ms: None,
            av_drift_ppm: None,
            network_jitter_ms: 0.0,
            packet_loss_pct: 0.0,
            network_health: "good".to_string(),
            adaptive_workload: "balanced".to_string(),
            adaptive_status_vi: "Tự động · Cân bằng".to_string(),
            adaptive_status_en: "Auto · Balanced".to_string(),
            adaptive_hud_summary: String::new(),
            adaptive_audio_target_ms: 32.0,
            freeze_recoveries: 0,
            decoder_fallbacks: 0,
            audio_active_packets: 0,
            input_pointer_events: 0,
            input_typing_events: 0,
            is_landscape: false,
            cpu_usage_pct: None,
            gpu_usage_pct: None,
            capture_to_display_confidence: MetricConfidence::Unavailable,
            input_to_photon_confidence: MetricConfidence::Unavailable,
            last_error: None,
        }
    }
}

#[derive(Debug)]
struct InnerTelemetry {
    snapshot: TelemetrySnapshot,
    session_start: Instant,
    window_start: Instant,
    window_frames: u32,
    window_bytes: u64,
    present_window_start: Instant,
    present_window_unique: u32,
    present_window_redraws: u32,
    ingress_window_start: Instant,
    ingress_window_count: u32,
    last_source_ts: Option<(u32, u32)>,
    last_unique_present_at: Option<Instant>,
    last_ingress_at: Option<Instant>,
    touch_at: Option<Instant>,
    source_delta_ms_samples: VecDeque<f32>,
    frame_time_samples_ms: VecDeque<f32>,
    raw_frame_time_samples_ms: VecDeque<f32>,
    decode_samples_ms: VecDeque<f32>,
    upload_samples_ms: VecDeque<f32>,
    queue_wait_samples_ms: VecDeque<f32>,
    frame_age_samples_ms: VecDeque<f32>,
    present_samples_ms: VecDeque<f32>,
    hid_queue_samples_ms: VecDeque<f32>,
    last_cpu_sample: Option<(Instant, u64)>,
}

#[derive(Debug, Clone)]
pub struct TelemetryTracker {
    inner: Arc<Mutex<InnerTelemetry>>,
    session_epoch_atomic: Arc<AtomicU64>,
    audio_rtp_packets_atomic: Arc<AtomicU64>,
    audio_rtp_pt_atomic: Arc<std::sync::atomic::AtomicU8>,
    audio_active_packets_atomic: Arc<AtomicU64>,
    audio_channel_drops_atomic: Arc<AtomicU64>,
    discontinuities_atomic: Arc<AtomicU64>,
    input_pointer_events_atomic: Arc<AtomicU64>,
    input_typing_events_atomic: Arc<AtomicU64>,
    is_landscape_atomic: Arc<AtomicBool>,
    origin: Instant,
    last_pointer_ms_atomic: Arc<AtomicU64>,
    last_typing_ms_atomic: Arc<AtomicU64>,
    last_video_channel_rx_ms_atomic: Arc<AtomicU64>,
}

impl Default for TelemetryTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl TelemetryTracker {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            inner: Arc::new(Mutex::new(InnerTelemetry {
                snapshot: TelemetrySnapshot::default(),
                session_start: now,
                window_start: now,
                window_frames: 0,
                window_bytes: 0,
                present_window_start: now,
                present_window_unique: 0,
                present_window_redraws: 0,
                ingress_window_start: now,
                ingress_window_count: 0,
                last_source_ts: None,
                last_unique_present_at: None,
                last_ingress_at: None,
                touch_at: None,
                source_delta_ms_samples: VecDeque::with_capacity(STAGE_SAMPLE_WINDOW),
                frame_time_samples_ms: VecDeque::with_capacity(STAGE_SAMPLE_WINDOW),
                raw_frame_time_samples_ms: VecDeque::with_capacity(STAGE_SAMPLE_WINDOW),
                decode_samples_ms: VecDeque::with_capacity(STAGE_SAMPLE_WINDOW),
                upload_samples_ms: VecDeque::with_capacity(STAGE_SAMPLE_WINDOW),
                queue_wait_samples_ms: VecDeque::with_capacity(STAGE_SAMPLE_WINDOW),
                frame_age_samples_ms: VecDeque::with_capacity(STAGE_SAMPLE_WINDOW),
                present_samples_ms: VecDeque::with_capacity(STAGE_SAMPLE_WINDOW),
                hid_queue_samples_ms: VecDeque::with_capacity(STAGE_SAMPLE_WINDOW),
                last_cpu_sample: sample_process_cpu_time_100ns().map(|t| (now, t)),
            })),
            session_epoch_atomic: Arc::new(AtomicU64::new(0)),
            audio_rtp_packets_atomic: Arc::new(AtomicU64::new(0)),
            audio_rtp_pt_atomic: Arc::new(std::sync::atomic::AtomicU8::new(u8::MAX)),
            audio_active_packets_atomic: Arc::new(AtomicU64::new(0)),
            audio_channel_drops_atomic: Arc::new(AtomicU64::new(0)),
            discontinuities_atomic: Arc::new(AtomicU64::new(0)),
            input_pointer_events_atomic: Arc::new(AtomicU64::new(0)),
            input_typing_events_atomic: Arc::new(AtomicU64::new(0)),
            is_landscape_atomic: Arc::new(AtomicBool::new(false)),
            origin: now,
            last_pointer_ms_atomic: Arc::new(AtomicU64::new(0)),
            last_typing_ms_atomic: Arc::new(AtomicU64::new(0)),
            last_video_channel_rx_ms_atomic: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Lock-free hot-path getter for the current monotonic session epoch.
    #[inline]
    pub fn session_epoch(&self) -> u64 {
        self.session_epoch_atomic.load(Ordering::Relaxed)
    }

    /// Lock-free hot-path getter for total observed audio RTP packets.
    #[inline]
    pub fn audio_rtp_packets(&self) -> u64 {
        self.audio_rtp_packets_atomic.load(Ordering::Relaxed)
    }

    /// Lock-free hot-path getter for total video stream discontinuities.
    #[inline]
    pub fn discontinuities(&self) -> u64 {
        self.discontinuities_atomic.load(Ordering::Relaxed)
    }

    /// Lock-free hot-path recorder for dropped audio RTP packets when audio channel is full.
    #[inline]
    pub fn record_audio_channel_drop(&self) {
        self.audio_channel_drops_atomic
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Lock-free hot-path recorder for active (non-silence) audio packets.
    #[inline]
    pub fn record_audio_active_packet(&self) {
        self.audio_active_packets_atomic
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Lock-free hot-path recorder for mouse/touch pointer activity.
    #[inline]
    pub fn record_pointer_input(&self) {
        self.input_pointer_events_atomic
            .fetch_add(1, Ordering::Relaxed);
        let ms = self.origin.elapsed().as_millis() as u64;
        self.last_pointer_ms_atomic
            .store(ms.max(1), Ordering::Relaxed);
    }

    /// Lock-free hot-path recorder for keyboard/IME/clipboard typing activity.
    #[inline]
    pub fn record_typing_input(&self) {
        self.input_typing_events_atomic
            .fetch_add(1, Ordering::Relaxed);
        let ms = self.origin.elapsed().as_millis() as u64;
        self.last_typing_ms_atomic
            .store(ms.max(1), Ordering::Relaxed);
    }

    /// Lock-free hot-path recorder for ANY video UDP channel traffic (RTP or RTCP SR).
    #[inline]
    pub fn record_video_channel_rx(&self) {
        let ms = self.origin.elapsed().as_millis() as u64;
        self.last_video_channel_rx_ms_atomic
            .store(ms.max(1), Ordering::Relaxed);
    }

    /// Lock-free hot-path setter for mirrored display landscape state.
    #[inline]
    pub fn set_landscape(&self, landscape: bool) {
        self.is_landscape_atomic.store(landscape, Ordering::Relaxed);
    }

    /// Seconds elapsed since the last pointer/touch event (`999.0` if never observed).
    pub fn secs_since_last_pointer(&self) -> f32 {
        let last = self.last_pointer_ms_atomic.load(Ordering::Relaxed);
        if last == 0 {
            return 999.0;
        }
        let now = self.origin.elapsed().as_millis() as u64;
        now.saturating_sub(last) as f32 / 1000.0
    }

    /// Seconds elapsed since the last keyboard/typing event (`999.0` if never observed).
    pub fn secs_since_last_typing(&self) -> f32 {
        let last = self.last_typing_ms_atomic.load(Ordering::Relaxed);
        if last == 0 {
            return 999.0;
        }
        let now = self.origin.elapsed().as_millis() as u64;
        now.saturating_sub(last) as f32 / 1000.0
    }

    /// Seconds elapsed since the last video UDP channel packet (`0.0` if stream hasn't reported yet).
    pub fn secs_since_video_channel_rx(&self) -> f32 {
        let last = self.last_video_channel_rx_ms_atomic.load(Ordering::Relaxed);
        if last == 0 {
            return 0.0;
        }
        let now = self.origin.elapsed().as_millis() as u64;
        now.saturating_sub(last) as f32 / 1000.0
    }

    pub fn set_network_metrics(&self, jitter_ms: f32, packet_loss_pct: f32, health: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.network_jitter_ms = jitter_ms;
            guard.snapshot.packet_loss_pct = packet_loss_pct;
            guard.snapshot.network_health = health.to_string();
        }
    }

    pub fn set_adaptive_state(
        &self,
        workload: &str,
        status_vi: String,
        hud_summary: String,
        audio_target_ms: f32,
    ) {
        self.set_adaptive_state_bilingual(
            workload,
            status_vi,
            String::new(),
            hud_summary,
            audio_target_ms,
        );
    }

    pub fn set_adaptive_state_bilingual(
        &self,
        workload: &str,
        status_vi: String,
        status_en: String,
        hud_summary: String,
        audio_target_ms: f32,
    ) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.adaptive_workload = workload.to_string();
            guard.snapshot.adaptive_status_vi = status_vi;
            guard.snapshot.adaptive_status_en = status_en;
            guard.snapshot.adaptive_hud_summary = hud_summary;
            guard.snapshot.adaptive_audio_target_ms = audio_target_ms;
        }
    }

    pub fn record_freeze_recovery(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.freeze_recoveries = guard.snapshot.freeze_recoveries.saturating_add(1);
        }
    }

    pub fn record_decoder_fallback(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.decoder_fallbacks = guard.snapshot.decoder_fallbacks.saturating_add(1);
        }
    }

    pub fn reset_session_clock(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.session_start = Instant::now();
            guard.snapshot.first_frame_ms = None;
        }
    }

    /// Resets live streaming counters (FPS/decode/bitrate) when entering Recovering/Disconnected
    /// so UI overlays never display stale frozen USB throughput numbers during hot-swap.
    pub fn reset_live_metrics(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            let now = Instant::now();
            guard.snapshot.source_fps = 0.0;
            guard.snapshot.received_fps = 0.0;
            guard.snapshot.fps = 0.0;
            guard.snapshot.unique_presented_fps = 0.0;
            guard.snapshot.gpu_render_fps = 0.0;
            guard.snapshot.fps_1pct_low = 0.0;
            guard.snapshot.raw_fps_1pct_low = 0.0;
            guard.snapshot.redraw_rate_hz = 0.0;
            guard.snapshot.decode_ms = 0.0;
            guard.snapshot.bitrate_kbps = 0;
            guard.window_frames = 0;
            guard.window_bytes = 0;
            guard.window_start = now;
            guard.present_window_unique = 0;
            guard.present_window_redraws = 0;
            guard.present_window_start = now;
            guard.ingress_window_count = 0;
            guard.ingress_window_start = now;
            guard.last_source_ts = None;
            guard.last_unique_present_at = None;
        }
    }

    pub fn set_session_epoch(&self, epoch: u64) {
        self.session_epoch_atomic.store(epoch, Ordering::Relaxed);
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.session_epoch = epoch;
        }
    }

    pub fn set_timestamp_provenance(&self, provenance: TimestampProvenance) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.timestamp_provenance = provenance;
        }
    }

    pub fn set_state(&self, state: SessionState) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.state = state;
            if state == SessionState::Streaming {
                guard.snapshot.last_error = None;
            }
        }
    }

    pub fn set_backends(&self, video: impl Into<String>, input: impl Into<String>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.active_video_backend = video.into();
            guard.snapshot.active_input_backend = input.into();
        }
    }

    pub fn set_acceleration_mode(&self, mode: impl Into<String>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.acceleration_mode = mode.into();
        }
    }

    pub fn set_pipeline_transfer_mode(&self, mode: impl Into<String>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.pipeline_transfer_mode = mode.into();
        }
    }

    pub fn set_gpu_adapter(&self, adapter: impl Into<String>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.gpu_adapter = adapter.into();
        }
    }

    pub fn set_monitor_refresh_hz(&self, hz: Option<f32>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.monitor_refresh_hz = hz;
        }
    }

    pub fn set_requested_fps(&self, fps: u32) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.requested_fps = fps;
        }
    }

    pub fn set_negotiated_fps(&self, negotiated: Option<u32>, fallback_reason: Option<String>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.negotiated_fps = negotiated;
            guard.snapshot.fps_fallback_reason = fallback_reason;
        }
    }

    pub fn set_audio_overruns(&self, overruns: u64) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.audio_overruns = overruns;
        }
    }

    pub fn set_av_sync_full(&self, state: &str, offset_ms: Option<f32>, drift_ppm: Option<f32>) {
        if let Ok(mut guard) = self.inner.lock() {
            if guard.snapshot.av_sync_state != state {
                guard.snapshot.av_sync_state.clear();
                guard.snapshot.av_sync_state.push_str(state);
            }
            guard.snapshot.av_offset_ms = offset_ms;
            guard.snapshot.av_drift_ppm = drift_ppm;
        }
    }

    pub fn set_cpu_gpu_usage(&self, cpu_pct: Option<f32>, gpu_pct: Option<f32>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.cpu_usage_pct = cpu_pct;
            guard.snapshot.gpu_usage_pct = gpu_pct;
        }
    }

    pub fn set_audio_status(
        &self,
        backend: impl Into<String>,
        sample_rate_hz: u32,
        channels: u16,
        buffer_ms: f32,
        underruns: u64,
    ) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.audio_backend = backend.into();
            guard.snapshot.audio_sample_rate_hz = sample_rate_hz;
            guard.snapshot.audio_channels = channels;
            guard.snapshot.audio_buffer_ms = buffer_ms;
            guard.snapshot.audio_underruns = underruns;
        }
    }

    #[inline]
    pub fn record_audio_rtp_packet(&self, payload_type: u8) {
        self.audio_rtp_packets_atomic
            .fetch_add(1, Ordering::Relaxed);
        self.audio_rtp_pt_atomic
            .store(payload_type, Ordering::Relaxed);
    }

    pub fn set_av_sync(&self, state: &str, offset_ms: Option<f32>) {
        if let Ok(mut guard) = self.inner.lock() {
            if guard.snapshot.av_sync_state != state {
                guard.snapshot.av_sync_state.clear();
                guard.snapshot.av_sync_state.push_str(state);
            }
            guard.snapshot.av_offset_ms = offset_ms;
        }
    }

    /// Records a verified upstream source timestamp tick (e.g. 90 kHz RTP) for honest source FPS
    /// cadence calculation. Ignores duplicates (delta == 0) and huge gaps (>1s).
    pub fn record_source_timestamp(&self, timestamp_ticks: u32, clock_hz: u32) {
        if clock_hz == 0 {
            return;
        }
        if let Ok(mut guard) = self.inner.lock() {
            if let Some((prev_ts, prev_hz)) = guard.last_source_ts {
                if prev_hz == clock_hz {
                    let delta = timestamp_ticks.wrapping_sub(prev_ts);
                    if delta > 0 && delta < clock_hz {
                        let delta_ms = (delta as f64 / clock_hz as f64) * 1000.0;
                        push_sample(&mut guard.source_delta_ms_samples, delta_ms as f32);
                    }
                }
            }
            guard.last_source_ts = Some((timestamp_ticks, clock_hz));
        }
    }

    /// Starts timing how long the phone takes to show a touch. Only a touch on a still picture
    /// counts: iOS sends no frames then, so the next frame is the answer to the touch.
    pub fn record_touch_down(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            let is_still = guard
                .last_ingress_at
                .is_some_and(|at| at.elapsed() > STILL_PICTURE);
            guard.touch_at = is_still.then(Instant::now);
        }
    }

    /// Time from the touch to the frame that is arriving now, once per touch.
    pub fn take_touch_to_frame(&self) -> Option<Duration> {
        let touch_at = self.inner.lock().ok()?.touch_at.take()?;
        Some(touch_at.elapsed()).filter(|d| *d < Duration::from_secs(1))
    }

    pub fn record_ingress(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.last_ingress_at = Some(Instant::now());
            guard.snapshot.frames_ingressed += 1;
            guard.ingress_window_count += 1;
            let elapsed = guard.ingress_window_start.elapsed().as_secs_f32();
            if elapsed >= 0.5 {
                guard.snapshot.received_fps = guard.ingress_window_count as f32 / elapsed;
                guard.ingress_window_count = 0;
                guard.ingress_window_start = Instant::now();
            }
        }
    }

    /// Records a decoded video frame (O(1) ring append; quantiles computed off-hot-path in `snapshot()`).
    pub fn record_frame(&self, width: u32, height: u32, encoded_bytes: usize, decode_ms: f32) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.frame_width = width;
            guard.snapshot.frame_height = height;
            guard.snapshot.frames_decoded += 1;
            if guard.snapshot.frames_presented == 0 {
                guard.snapshot.frames_rendered = guard.snapshot.frames_decoded;
            }
            if guard.snapshot.first_frame_ms.is_none() {
                guard.snapshot.first_frame_ms =
                    Some(guard.session_start.elapsed().as_millis() as u64);
            }
            guard.snapshot.decode_ms = ewma(guard.snapshot.decode_ms, decode_ms, 0.2);
            push_sample(&mut guard.decode_samples_ms, decode_ms);

            guard.window_frames += 1;
            guard.window_bytes += encoded_bytes as u64;

            let elapsed = guard.window_start.elapsed().as_secs_f32();
            if elapsed >= 0.5 {
                guard.snapshot.fps = guard.window_frames as f32 / elapsed;
                guard.snapshot.bitrate_kbps =
                    ((guard.window_bytes as f32 * 8.0) / (elapsed * 1000.0)) as u32;
                guard.window_frames = 0;
                guard.window_bytes = 0;
                guard.window_start = Instant::now();
            }
        }
    }

    pub fn record_gpu_upload(&self, upload_ms: f32) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.gpu_upload_ms = ewma(guard.snapshot.gpu_upload_ms, upload_ms, 0.2);
            push_sample(&mut guard.upload_samples_ms, upload_ms);
        }
    }

    pub fn record_queue_wait(&self, wait_ms: f32) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.queue_wait_ms = ewma(guard.snapshot.queue_wait_ms, wait_ms, 0.2);
            push_sample(&mut guard.queue_wait_samples_ms, wait_ms);
        }
    }

    pub fn record_frame_age(&self, age_ms: f32) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.frame_age_ms = ewma(guard.snapshot.frame_age_ms, age_ms, 0.2);
            push_sample(&mut guard.frame_age_samples_ms, age_ms);
        }
    }

    pub fn record_hid_queue_delay(&self, delay_ms: f32) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.hid_queue_ms = ewma(guard.snapshot.hid_queue_ms, delay_ms, 0.25);
            push_sample(&mut guard.hid_queue_samples_ms, delay_ms);
        }
    }

    /// Records the exact typed GPU render pass outcome.
    /// Surface reconfigurations NEVER increment `frames_presented` or `unique_frames_presented`,
    /// and repeated UI redraws NEVER inflate `unique_frames_presented`.
    pub fn record_render_outcome(&self, outcome: RenderOutcome, present_ms: f32) {
        self.record_render_outcome_with_source_dt(outcome, present_ms, None);
    }

    /// Records a GPU render outcome along with the verified upstream source inter-frame interval
    /// (`source_dt_ms`, e.g., from CoreDevice 24 kHz RTP ticks).
    ///
    /// When `source_dt_ms > 24.0 ms`, the iOS device itself intentionally paused or throttled to
    /// <=30 FPS on a static screen; excluding those intentional source pauses from the active
    /// `frame_time_samples_ms` ring prevents idle screen moments from corrupting `1% Low` and
    /// `FT P95`, while still faithfully capturing 100% of real PC/GPU/VSync stutters during
    /// active 60 FPS motion (`source_dt_ms <= 24.0 ms` or unknown).
    pub fn record_render_outcome_with_source_dt(
        &self,
        outcome: RenderOutcome,
        present_ms: f32,
        source_dt_ms: Option<f32>,
    ) {
        if let Ok(mut guard) = self.inner.lock() {
            match outcome {
                RenderOutcome::NewFrameSubmitted(id) => {
                    let now = Instant::now();
                    let is_source_idle_pause = source_dt_ms.is_some_and(|s| s > 24.0);
                    if let Some(prev) = guard.last_unique_present_at {
                        let dt_ms = now.saturating_duration_since(prev).as_secs_f32() * 1000.0;
                        if dt_ms > 0.1 && dt_ms < 2000.0 {
                            // Always record unfiltered raw inter-present frame time for honest telemetry
                            push_sample(&mut guard.raw_frame_time_samples_ms, dt_ms);
                            // Also record source-adjusted active-cadence frame time when source is active
                            if !is_source_idle_pause {
                                guard.snapshot.frame_time_ms =
                                    ewma(guard.snapshot.frame_time_ms, dt_ms, 0.2);
                                push_sample(&mut guard.frame_time_samples_ms, dt_ms);
                            }
                        }
                    }
                    guard.last_unique_present_at = Some(now);
                    guard.snapshot.unique_frames_presented += 1;
                    guard.snapshot.frames_presented += 1;
                    guard.snapshot.frames_rendered = guard.snapshot.unique_frames_presented;
                    guard.snapshot.redraw_count += 1;
                    guard.snapshot.last_presented_seq = id.sequence;
                    guard.snapshot.present_ms = ewma(guard.snapshot.present_ms, present_ms, 0.2);
                    push_sample(&mut guard.present_samples_ms, present_ms);
                    guard.present_window_unique += 1;
                    guard.present_window_redraws += 1;
                }
                RenderOutcome::RepeatedRedraw => {
                    guard.snapshot.duplicate_presents += 1;
                    guard.snapshot.redraw_count += 1;
                    guard.snapshot.present_ms = ewma(guard.snapshot.present_ms, present_ms, 0.2);
                    push_sample(&mut guard.present_samples_ms, present_ms);
                    guard.present_window_redraws += 1;
                }
                RenderOutcome::SurfaceReconfigured => {
                    guard.snapshot.surface_reconfigures += 1;
                }
                RenderOutcome::NoFrame => {
                    guard.snapshot.redraw_count += 1;
                    guard.present_window_redraws += 1;
                }
            }

            let elapsed = guard.present_window_start.elapsed().as_secs_f32();
            if elapsed >= 0.5 {
                let unique_rate = guard.present_window_unique as f32 / elapsed;
                let redraw_rate = guard.present_window_redraws as f32 / elapsed;
                guard.snapshot.unique_presented_fps = unique_rate;
                guard.snapshot.redraw_rate_hz = redraw_rate;
                guard.snapshot.gpu_render_fps = redraw_rate;
                guard.present_window_unique = 0;
                guard.present_window_redraws = 0;
                guard.present_window_start = Instant::now();
            }
        }
    }

    /// Backwards-compatible wrapper for recording a unique GPU swapchain presentation.
    pub fn record_present(&self, present_ms: f32) {
        let next_seq = self
            .inner
            .lock()
            .map(|g| g.snapshot.last_presented_seq + 1)
            .unwrap_or(1);
        self.record_render_outcome(
            RenderOutcome::NewFrameSubmitted(MediaId::new(0, next_seq)),
            present_ms,
        );
    }

    pub fn record_input_rtt(&self, rtt_ms: f32) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.input_rtt_ms = ewma(guard.snapshot.input_rtt_ms, rtt_ms, 0.25);
        }
    }

    pub fn record_compressed_drop(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.compressed_drops += 1;
            guard.snapshot.frames_dropped += 1;
        }
    }

    pub fn record_decoded_drop(&self, count: u64) {
        if count == 0 {
            return;
        }
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.decoded_drops += count;
            guard.snapshot.frames_dropped += count;
        }
    }

    pub fn record_discontinuity(&self) {
        self.discontinuities_atomic.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.discontinuities += 1;
        }
    }

    pub fn record_drop(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.frames_dropped += 1;
        }
    }

    pub fn record_reconnect(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.reconnect_count += 1;
        }
    }

    pub fn record_error(&self, err: impl Into<String>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.snapshot.last_error = Some(err.into());
        }
    }

    /// Produces a point-in-time snapshot, computing stage quantiles off the frame hot path.
    pub fn snapshot(&self) -> TelemetrySnapshot {
        let Ok(mut guard) = self.inner.lock() else {
            return TelemetrySnapshot::default();
        };
        if let Some(cur_cpu_100ns) = sample_process_cpu_time_100ns() {
            let now = Instant::now();
            if let Some((prev_t, prev_cpu)) = guard.last_cpu_sample {
                let wall_100ns = now.saturating_duration_since(prev_t).as_nanos() / 100;
                if wall_100ns >= 2_500_000 {
                    let cpu_delta = cur_cpu_100ns.saturating_sub(prev_cpu) as f64;
                    let cores = std::thread::available_parallelism()
                        .map(|n| n.get() as f64)
                        .unwrap_or(1.0)
                        .max(1.0);
                    let pct = ((cpu_delta / (wall_100ns as f64 * cores)) * 100.0).clamp(0.0, 100.0);
                    guard.snapshot.cpu_usage_pct = Some(pct as f32);
                    guard.last_cpu_sample = Some((now, cur_cpu_100ns));
                }
            } else {
                guard.last_cpu_sample = Some((now, cur_cpu_100ns));
            }
        }
        let mut snap = guard.snapshot.clone();
        let (d50, d95, d99, dmax) = compute_quantiles(&guard.decode_samples_ms);
        snap.decode_p50_ms = d50;
        snap.decode_p95_ms = d95;
        snap.decode_p99_ms = d99;
        snap.decode_max_ms = dmax;
        snap.gpu_upload_p95_ms = compute_quantile(&guard.upload_samples_ms, 0.95);
        snap.queue_wait_p95_ms = compute_quantile(&guard.queue_wait_samples_ms, 0.95);
        snap.frame_age_p95_ms = compute_quantile(&guard.frame_age_samples_ms, 0.95);
        snap.present_p95_ms = compute_quantile(&guard.present_samples_ms, 0.95);
        snap.hid_queue_p95_ms = compute_quantile(&guard.hid_queue_samples_ms, 0.95);
        let (ft50, ft95, ft99, _) = compute_quantiles(&guard.frame_time_samples_ms);
        snap.frame_time_p50_ms = ft50;
        snap.frame_time_p95_ms = ft95;
        snap.frame_time_p99_ms = ft99;
        snap.fps_1pct_low = if ft99 > 0.1 { 1000.0 / ft99 } else { 0.0 };
        let (rft50, rft95, rft99, _) = compute_quantiles(&guard.raw_frame_time_samples_ms);
        snap.raw_frame_time_p50_ms = rft50;
        snap.raw_frame_time_p95_ms = rft95;
        snap.raw_frame_time_p99_ms = rft99;
        snap.raw_fps_1pct_low = if rft99 > 0.1 { 1000.0 / rft99 } else { 0.0 };
        if !guard.source_delta_ms_samples.is_empty() {
            let median_dt_ms = compute_quantile(&guard.source_delta_ms_samples, 0.50);
            if median_dt_ms > 0.1 {
                snap.source_fps = 1000.0 / median_dt_ms;
            }
        }
        snap.audio_rtp_packets = self.audio_rtp_packets_atomic.load(Ordering::Relaxed);
        let pt = self.audio_rtp_pt_atomic.load(Ordering::Relaxed);
        if pt != u8::MAX {
            snap.audio_rtp_payload_type = Some(pt);
        }
        snap.audio_active_packets = self.audio_active_packets_atomic.load(Ordering::Relaxed);
        snap.audio_channel_drops = self.audio_channel_drops_atomic.load(Ordering::Relaxed);
        snap.discontinuities = self
            .discontinuities_atomic
            .load(Ordering::Relaxed)
            .max(snap.discontinuities);
        snap.input_pointer_events = self.input_pointer_events_atomic.load(Ordering::Relaxed);
        snap.input_typing_events = self.input_typing_events_atomic.load(Ordering::Relaxed);
        snap.is_landscape = self.is_landscape_atomic.load(Ordering::Relaxed);
        snap
    }
}

#[cfg(target_os = "windows")]
fn sample_process_cpu_time_100ns() -> Option<u64> {
    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn GetProcessTimes(
            process: *mut std::ffi::c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }
    let mut create = FileTime::default();
    let mut exit = FileTime::default();
    let mut kernel = FileTime::default();
    let mut user = FileTime::default();
    let ok = unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut create,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return None;
    }
    let k = ((kernel.high as u64) << 32) | (kernel.low as u64);
    let u = ((user.high as u64) << 32) | (user.low as u64);
    Some(k.saturating_add(u))
}

#[cfg(not(target_os = "windows"))]
fn sample_process_cpu_time_100ns() -> Option<u64> {
    None
}

fn ewma(prev: f32, sample: f32, alpha: f32) -> f32 {
    if prev == 0.0 {
        sample
    } else {
        prev * (1.0 - alpha) + sample * alpha
    }
}

fn push_sample(ring: &mut VecDeque<f32>, value: f32) {
    if !value.is_finite() || value < 0.0 {
        return;
    }
    if ring.len() >= STAGE_SAMPLE_WINDOW {
        ring.pop_front();
    }
    ring.push_back(value);
}

fn compute_quantile(samples: &VecDeque<f32>, q: f32) -> f32 {
    let n = samples.len().min(STAGE_SAMPLE_WINDOW);
    if n == 0 {
        return 0.0;
    }
    let mut buf = [0.0_f32; STAGE_SAMPLE_WINDOW];
    for (dst, &src) in buf.iter_mut().zip(samples.iter()) {
        *dst = src;
    }
    let slice = &mut buf[..n];
    slice.sort_by(|a, b| a.total_cmp(b));
    let idx = ((n as f32 * q).ceil() as usize)
        .saturating_sub(1)
        .min(n - 1);
    slice[idx]
}

fn compute_quantiles(samples: &VecDeque<f32>) -> (f32, f32, f32, f32) {
    let n = samples.len().min(STAGE_SAMPLE_WINDOW);
    if n == 0 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let mut buf = [0.0_f32; STAGE_SAMPLE_WINDOW];
    for (dst, &src) in buf.iter_mut().zip(samples.iter()) {
        *dst = src;
    }
    let slice = &mut buf[..n];
    slice.sort_by(|a, b| a.total_cmp(b));
    let at = |q: f32| {
        let idx = ((n as f32 * q).ceil() as usize)
            .saturating_sub(1)
            .min(n - 1);
        slice[idx]
    };
    (at(0.50), at(0.95), at(0.99), slice[n - 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_decode_and_present_counters_and_computes_quantiles_off_hot_path() {
        let tel = TelemetryTracker::new();
        for i in 1..=20 {
            tel.record_ingress();
            tel.record_frame(1179, 2556, 8000, i as f32);
        }
        tel.record_compressed_drop();
        tel.record_decoded_drop(2);
        tel.record_discontinuity();
        tel.record_reconnect();

        let snap1 = tel.snapshot();
        assert_eq!(snap1.frames_ingressed, 20);
        assert_eq!(snap1.frames_decoded, 20);
        assert_eq!(snap1.frames_presented, 0);
        assert_eq!(snap1.unique_frames_presented, 0);
        assert_eq!(snap1.compressed_drops, 1);
        assert_eq!(snap1.decoded_drops, 2);
        assert_eq!(snap1.frames_dropped, 3);
        assert_eq!(snap1.discontinuities, 1);
        assert_eq!(snap1.reconnect_count, 1);
        assert!(snap1.first_frame_ms.is_some());
        assert!((snap1.decode_p50_ms - 10.0).abs() < 0.01);
        assert!((snap1.decode_p95_ms - 19.0).abs() < 0.01);
        assert!((snap1.decode_p99_ms - 20.0).abs() < 0.01);
        assert!((snap1.decode_max_ms - 20.0).abs() < 0.01);
        assert_eq!(
            snap1.capture_to_display_confidence,
            MetricConfidence::Unavailable
        );
        assert_eq!(
            snap1.input_to_photon_confidence,
            MetricConfidence::Unavailable
        );

        tel.record_present(1.8);
        tel.record_present(2.2);
        let snap2 = tel.snapshot();
        assert_eq!(snap2.frames_presented, 2);
        assert_eq!(snap2.unique_frames_presented, 2);
        assert_eq!(snap2.frames_rendered, 2);
        assert!(snap2.present_ms > 0.0);
    }

    #[test]
    fn surface_reconfigure_and_repeat_redraw_never_inflate_unique_presents() {
        let tel = TelemetryTracker::new();
        tel.record_render_outcome(RenderOutcome::NoFrame, 0.5);
        tel.record_render_outcome(RenderOutcome::SurfaceReconfigured, 1.2);
        tel.record_render_outcome(RenderOutcome::SurfaceReconfigured, 0.9);
        tel.record_render_outcome(RenderOutcome::NewFrameSubmitted(MediaId::new(1, 10)), 1.5);
        tel.record_render_outcome(RenderOutcome::RepeatedRedraw, 0.7);
        tel.record_render_outcome(RenderOutcome::RepeatedRedraw, 0.8);

        let snap = tel.snapshot();
        assert_eq!(snap.unique_frames_presented, 1);
        assert_eq!(snap.frames_presented, 1);
        assert_eq!(snap.frames_rendered, 1);
        assert_eq!(snap.duplicate_presents, 2);
        assert_eq!(snap.surface_reconfigures, 2);
        assert_eq!(snap.redraw_count, 4);
        assert_eq!(snap.last_presented_seq, 10);
    }

    #[test]
    fn tracks_stage_latencies_and_timestamp_provenance() {
        let tel = TelemetryTracker::new();
        tel.set_session_epoch(7);
        tel.set_timestamp_provenance(TimestampProvenance::Synthetic);
        tel.record_gpu_upload(0.6);
        tel.record_gpu_upload(1.4);
        tel.record_queue_wait(2.5);
        tel.record_frame_age(6.0);
        tel.record_hid_queue_delay(0.4);

        let snap = tel.snapshot();
        assert_eq!(snap.session_epoch, 7);
        assert_eq!(tel.session_epoch(), 7);
        assert_eq!(snap.timestamp_provenance, TimestampProvenance::Synthetic);
        assert!(snap.gpu_upload_p95_ms >= 1.39);
        assert!(snap.queue_wait_p95_ms >= 2.49);
        assert!(snap.frame_age_p95_ms >= 5.99);
        assert!(snap.hid_queue_p95_ms >= 0.39);

        tel.record_audio_rtp_packet(101);
        tel.record_audio_rtp_packet(101);
        assert_eq!(tel.audio_rtp_packets(), 2);
        assert_eq!(tel.snapshot().audio_rtp_packets, 2);
    }

    #[test]
    fn phase05_tracks_requested_negotiated_fallback_overruns_drift_and_p50() {
        let tel = TelemetryTracker::new();
        tel.set_requested_fps(90);
        tel.set_negotiated_fps(
            Some(60),
            Some("iOS CoreDevice capped source stream at 60 FPS".to_string()),
        );
        tel.set_audio_overruns(3);
        tel.set_av_sync_full("locked", Some(-4.5), Some(12.3));
        tel.set_monitor_refresh_hz(Some(144.0));

        let snap = tel.snapshot();
        assert_eq!(snap.requested_fps, 90);
        assert_eq!(snap.negotiated_fps, Some(60));
        assert!(snap
            .fps_fallback_reason
            .as_deref()
            .unwrap_or("")
            .contains("60 FPS"));
        assert_eq!(snap.audio_overruns, 3);
        assert_eq!(snap.av_sync_state, "locked");
        assert_eq!(snap.av_offset_ms, Some(-4.5));
        assert_eq!(snap.av_drift_ppm, Some(12.3));
        assert_eq!(snap.monitor_refresh_hz, Some(144.0));
    }

    #[test]
    fn times_a_touch_only_on_a_still_picture() {
        let tel = TelemetryTracker::new();
        tel.record_ingress();
        tel.record_touch_down();
        assert_eq!(tel.take_touch_to_frame(), None);

        std::thread::sleep(STILL_PICTURE + Duration::from_millis(20));
        tel.record_touch_down();
        assert!(tel.take_touch_to_frame().is_some());
        assert_eq!(tel.take_touch_to_frame(), None);
    }

    #[test]
    fn active_cadence_frame_time_ignores_source_idle_pauses_but_captures_real_pc_stutters() {
        let tel = TelemetryTracker::new();
        // Seed first unique frame
        tel.record_render_outcome_with_source_dt(
            RenderOutcome::NewFrameSubmitted(MediaId::new(1, 1)),
            0.8,
            Some(16.67),
        );
        // Simulate an intentional iOS idle pause (source_dt = 50 ms) -> must NOT enter frame_time ring
        std::thread::sleep(std::time::Duration::from_millis(35));
        tel.record_render_outcome_with_source_dt(
            RenderOutcome::NewFrameSubmitted(MediaId::new(1, 2)),
            0.8,
            Some(50.0),
        );
        let snap_after_idle = tel.snapshot();
        assert_eq!(
            snap_after_idle.frame_time_p95_ms, 0.0,
            "source idle pause (source_dt > 24ms) must not pollute source-adjusted frame_time_p95_ms"
        );
        assert!(
            snap_after_idle.raw_frame_time_p95_ms >= 30.0,
            "unfiltered raw_frame_time_p95_ms must still honestly record idle pause, got {} ms",
            snap_after_idle.raw_frame_time_p95_ms
        );

        // Simulate a REAL PC stall (~30 ms) while source is actively sending at 60 FPS (source_dt = 16.67 ms)
        std::thread::sleep(std::time::Duration::from_millis(30));
        tel.record_render_outcome_with_source_dt(
            RenderOutcome::NewFrameSubmitted(MediaId::new(1, 3)),
            0.8,
            Some(16.67),
        );
        let snap_after_stutter = tel.snapshot();
        assert!(
            snap_after_stutter.frame_time_p95_ms >= 25.0,
            "real PC stutter during active 60 FPS source must be recorded, got {} ms",
            snap_after_stutter.frame_time_p95_ms
        );
        assert!(snap_after_stutter.raw_fps_1pct_low > 0.0);
    }
}
