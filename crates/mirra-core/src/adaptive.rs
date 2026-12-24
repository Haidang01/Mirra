//! Deterministic host-only adaptive streaming controller and capability-aware profile planner
//!.
//!
//! Design invariant: When a backend's `SourceQualityControl` is `ReadOnly` or `DocumentedUnverified`,
//! the controller strictly restricts itself to `AdaptationScope::ReceiverSideOnly` and NEVER emits
//! undocumented source encoder commands or restarts streams.

use crate::capability::SessionMode;
use crate::i18n::ResolvedLanguage;
use crate::network_stats::{classify_network_health, NetworkHealthClass};
use crate::session_epoch::{backend_streaming_caps, BackendStreamingCaps, SourceQualityControl};
use crate::telemetry::TelemetrySnapshot;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// User-selected streaming profile persisted in `config.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamingProfile {
    /// Adaptive Intelligence Engine: automatically adapts to network health, GPU load, and
    /// active workload (Gaming / Video / Typing). Default for new installs.
    #[default]
    Auto,
    /// Minimizes display queue latency (Mailbox when supported, frame latency 1).
    LowLatency,
    /// Balanced latency and smoothness (Mailbox/Fifo safe fallback).
    Balanced,
    /// Prioritizes steady audio cushion and smooth triple-buffered DWM presentation (latency 2).
    HighQuality,
}

impl StreamingProfile {
    pub const fn label(self, lang: ResolvedLanguage) -> &'static str {
        match (self, lang) {
            (Self::Auto, ResolvedLanguage::Vi) => "Tự động",
            (Self::Auto, ResolvedLanguage::En) => "Auto",
            (Self::LowLatency, ResolvedLanguage::Vi) => "Nhanh",
            (Self::LowLatency, ResolvedLanguage::En) => "Low Latency",
            (Self::Balanced, ResolvedLanguage::Vi) => "Cân bằng",
            (Self::Balanced, ResolvedLanguage::En) => "Balanced",
            (Self::HighQuality, ResolvedLanguage::Vi) => "Êm",
            (Self::HighQuality, ResolvedLanguage::En) => "Smooth",
        }
    }

    pub fn label_vi(self) -> &'static str {
        self.label(ResolvedLanguage::Vi)
    }

    /// Whether this profile prefers `Mailbox` over `Fifo` when the surface supports both.
    /// On Windows DWM transparent desktop windows, `Mailbox` is always VSync-composited (tear-free)
    /// while avoiding the 60->30 FPS stall cliff when integrated GPUs briefly exceed 16.67 ms.
    pub const fn prefers_mailbox_present(self) -> bool {
        matches!(
            self,
            Self::Auto | Self::LowLatency | Self::Balanced | Self::HighQuality
        )
    }
}

/// Truthful scope of adaptation active for a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdaptationScope {
    None,
    /// Only receiver-side presentation/queue shedding and diagnostics; upstream encoder untouched.
    ReceiverSideOnly,
}

/// Resolved capability-aware plan mapping `RequestedProfile -> EffectiveProfile`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveStreamingPlan {
    pub requested: StreamingProfile,
    pub effective: StreamingProfile,
    pub mode: SessionMode,
    pub prefer_mailbox_present: bool,
    pub requested_fps: u32,
    pub effective_max_fps: u32,
    pub adaptation_scope: AdaptationScope,
    pub source_quality_control: SourceQualityControl,
    pub constraint_reason: Option<String>,
}

/// Resolves a user-requested profile against the honest capability matrix for `mode`.
pub fn resolve_effective_profile(
    requested: StreamingProfile,
    requested_fps: u32,
    mode: SessionMode,
) -> EffectiveStreamingPlan {
    let caps: BackendStreamingCaps = backend_streaming_caps(mode);
    let effective_max_fps = requested_fps.clamp(15, caps.verified_max_fps);
    let adaptation_scope = if requested == StreamingProfile::Auto && caps.host_adaptation_supported
    {
        AdaptationScope::ReceiverSideOnly
    } else {
        AdaptationScope::None
    };

    let mut reasons = Vec::new();
    if requested_fps > caps.verified_max_fps {
        reasons.push(format!(
            "Fallback {} -> {} FPS: iOS khóa nguồn ở {} FPS trên {:?}",
            requested_fps, caps.verified_max_fps, caps.verified_max_fps, mode
        ));
    }
    if requested == StreamingProfile::Auto
        && caps.source_quality_control != SourceQualityControl::VerifiedLive
    {
        reasons.push("Chỉ điều chỉnh phía PC (nguồn iOS chỉ đọc)".to_string());
    }

    let constraint_reason = if reasons.is_empty() {
        None
    } else {
        Some(reasons.join(" · "))
    };

    EffectiveStreamingPlan {
        requested,
        effective: requested,
        mode,
        prefer_mailbox_present: requested.prefers_mailbox_present(),
        requested_fps,
        effective_max_fps,
        adaptation_scope,
        source_quality_control: caps.source_quality_control,
        constraint_reason,
    }
}

/// Classified receiver-side pipeline pressure level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PressureClass {
    #[default]
    Healthy,
    Elevated,
    High,
    Critical,
}

impl PressureClass {
    pub const fn label(self, lang: ResolvedLanguage) -> &'static str {
        match (self, lang) {
            (Self::Healthy, ResolvedLanguage::Vi) => "Ổn định",
            (Self::Healthy, ResolvedLanguage::En) => "Healthy",
            (Self::Elevated, ResolvedLanguage::Vi) => "Tải tăng",
            (Self::Elevated, ResolvedLanguage::En) => "Elevated",
            (Self::High, ResolvedLanguage::Vi) => "Tải cao",
            (Self::High, ResolvedLanguage::En) => "High load",
            (Self::Critical, ResolvedLanguage::Vi) => "Quá tải",
            (Self::Critical, ResolvedLanguage::En) => "Overloaded",
        }
    }

    pub fn label_vi(self) -> &'static str {
        self.label(ResolvedLanguage::Vi)
    }
}

/// Bounded receiver-side action selected by `HostAdaptiveController`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostAdaptationAction {
    Hold,
    DropStaleDecoded,
    ShedPreDecodeIntraOnly,
    DiagnosticsAdvisory,
}

/// Rolling host-side telemetry signals evaluated at each controller tick.
#[derive(Debug, Clone, Copy, Default)]
pub struct RollingPressureSignals {
    pub decode_p95_ms: f32,
    pub queue_wait_p95_ms: f32,
    pub frame_age_p95_ms: f32,
    pub compressed_drops_delta: u64,
    pub decoded_drops_delta: u64,
    pub fps: f32,
}

impl RollingPressureSignals {
    pub fn from_snapshot(snap: &TelemetrySnapshot, prev_c_drops: u64, prev_d_drops: u64) -> Self {
        Self {
            decode_p95_ms: snap.decode_p95_ms,
            queue_wait_p95_ms: snap.queue_wait_p95_ms,
            frame_age_p95_ms: snap.frame_age_p95_ms,
            compressed_drops_delta: snap.compressed_drops.saturating_sub(prev_c_drops),
            decoded_drops_delta: snap.decoded_drops.saturating_sub(prev_d_drops),
            fps: snap.fps,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdaptiveDecision {
    pub epoch: u64,
    pub pressure: PressureClass,
    pub scope: AdaptationScope,
    pub action: HostAdaptationAction,
    pub changed: bool,
}

/// Pure, deterministic, hysteresis + dwell-protected host-only adaptive controller.
#[derive(Debug, Clone)]
pub struct HostAdaptiveController {
    epoch: u64,
    mode: SessionMode,
    current_pressure: PressureClass,
    escalate_streak: u32,
    recover_streak: u32,
    escalate_threshold: u32,
    recover_threshold: u32,
    min_dwell: Duration,
    time_since_change: Duration,
}

impl HostAdaptiveController {
    pub fn new(mode: SessionMode, epoch: u64) -> Self {
        Self {
            epoch,
            mode,
            current_pressure: PressureClass::Healthy,
            escalate_streak: 0,
            recover_streak: 0,
            escalate_threshold: 3,
            recover_threshold: 5,
            min_dwell: Duration::from_secs(4),
            time_since_change: Duration::from_secs(4),
        }
    }

    pub fn current_pressure(&self) -> PressureClass {
        self.current_pressure
    }

    pub fn reset_for_epoch(&mut self, epoch: u64, mode: SessionMode) {
        self.epoch = epoch;
        self.mode = mode;
        self.current_pressure = PressureClass::Healthy;
        self.escalate_streak = 0;
        self.recover_streak = 0;
        self.time_since_change = self.min_dwell;
    }

    /// Evaluates one deterministic sampling interval (`dt`) and returns a bounded host-only decision.
    pub fn evaluate(&mut self, signals: RollingPressureSignals, dt: Duration) -> AdaptiveDecision {
        self.time_since_change = self.time_since_change.saturating_add(dt);
        let instant_level = classify_instant_pressure(signals);
        let mut changed = false;

        if instant_level > self.current_pressure {
            self.recover_streak = 0;
            self.escalate_streak = self.escalate_streak.saturating_add(1);
            if self.escalate_streak >= self.escalate_threshold
                && self.time_since_change >= self.min_dwell
            {
                self.current_pressure = step_up(self.current_pressure);
                self.escalate_streak = 0;
                self.time_since_change = Duration::ZERO;
                changed = true;
            }
        } else if instant_level < self.current_pressure {
            self.escalate_streak = 0;
            self.recover_streak = self.recover_streak.saturating_add(1);
            if self.recover_streak >= self.recover_threshold
                && self.time_since_change >= self.min_dwell
            {
                self.current_pressure = step_down(self.current_pressure);
                self.recover_streak = 0;
                self.time_since_change = Duration::ZERO;
                changed = true;
            }
        } else {
            self.escalate_streak = 0;
            self.recover_streak = 0;
        }

        let is_intra_only = matches!(
            self.mode,
            SessionMode::WdaMjpegUsb | SessionMode::WdaMjpegWifi
        );
        let action = match self.current_pressure {
            PressureClass::Healthy => HostAdaptationAction::Hold,
            PressureClass::Elevated => HostAdaptationAction::DropStaleDecoded,
            PressureClass::High => {
                if is_intra_only {
                    HostAdaptationAction::ShedPreDecodeIntraOnly
                } else {
                    HostAdaptationAction::DropStaleDecoded
                }
            }
            PressureClass::Critical => HostAdaptationAction::DiagnosticsAdvisory,
        };

        AdaptiveDecision {
            epoch: self.epoch,
            pressure: self.current_pressure,
            scope: AdaptationScope::ReceiverSideOnly,
            action,
            changed,
        }
    }
}

/// Pure instant pressure classifier used both by the controller and Control Hub live diagnostics.
pub fn classify_instant_pressure(s: RollingPressureSignals) -> PressureClass {
    if s.compressed_drops_delta >= 5 || s.frame_age_p95_ms >= 120.0 || s.decode_p95_ms >= 30.0 {
        PressureClass::Critical
    } else if s.compressed_drops_delta >= 2
        || s.decoded_drops_delta >= 4
        || s.frame_age_p95_ms >= 55.0
        || s.decode_p95_ms >= 18.0
    {
        PressureClass::High
    } else if s.decoded_drops_delta >= 1
        || s.queue_wait_p95_ms >= 16.0
        || s.frame_age_p95_ms >= 32.0
        || s.decode_p95_ms >= 12.0
    {
        PressureClass::Elevated
    } else {
        PressureClass::Healthy
    }
}

fn step_up(p: PressureClass) -> PressureClass {
    match p {
        PressureClass::Healthy => PressureClass::Elevated,
        PressureClass::Elevated => PressureClass::High,
        PressureClass::High | PressureClass::Critical => PressureClass::Critical,
    }
}

fn step_down(p: PressureClass) -> PressureClass {
    match p {
        PressureClass::Critical => PressureClass::High,
        PressureClass::High => PressureClass::Elevated,
        PressureClass::Elevated | PressureClass::Healthy => PressureClass::Healthy,
    }
}

/// Detected real-time user activity / workload mode inferred purely from local host signals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadMode {
    #[default]
    Balanced,
    Gaming,
    Video,
    Typing,
}

impl WorkloadMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Balanced => "balanced",
            Self::Gaming => "gaming",
            Self::Video => "video",
            Self::Typing => "typing",
        }
    }

    pub const fn label(self, lang: ResolvedLanguage) -> &'static str {
        match (self, lang) {
            (Self::Balanced, ResolvedLanguage::Vi) => "Cân bằng",
            (Self::Balanced, ResolvedLanguage::En) => "Balanced",
            (Self::Gaming, ResolvedLanguage::Vi) => "Chơi game",
            (Self::Gaming, ResolvedLanguage::En) => "Gaming",
            (Self::Video, ResolvedLanguage::Vi) => "Xem phim",
            (Self::Video, ResolvedLanguage::En) => "Video",
            (Self::Typing, ResolvedLanguage::Vi) => "Nhập văn bản",
            (Self::Typing, ResolvedLanguage::En) => "Typing",
        }
    }

    pub const fn label_vi(self) -> &'static str {
        self.label(ResolvedLanguage::Vi)
    }

    pub const fn hud_tag(self) -> &'static str {
        match self {
            Self::Balanced => "Bal",
            Self::Gaming => "Game",
            Self::Video => "Video",
            Self::Typing => "Type",
        }
    }
}

/// Local zero-overhead activity signals sampled on each adaptive engine tick.
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkloadSignals {
    pub pointer_events_delta: u64,
    pub typing_events_delta: u64,
    pub audio_active_packets_delta: u64,
    pub fps: f32,
    pub bitrate_kbps: u32,
    pub is_landscape: bool,
    pub secs_since_last_typing: f32,
    pub secs_since_last_pointer: f32,
}

/// Hysteresis- and dwell-protected workload classifier (Gaming / Video / Typing / Balanced).
#[derive(Debug, Clone)]
pub struct WorkloadClassifier {
    current: WorkloadMode,
    candidate: WorkloadMode,
    candidate_streak: u32,
    time_since_change: Duration,
    min_dwell: Duration,
}

impl Default for WorkloadClassifier {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkloadClassifier {
    pub fn new() -> Self {
        Self {
            current: WorkloadMode::Balanced,
            candidate: WorkloadMode::Balanced,
            candidate_streak: 0,
            time_since_change: Duration::from_secs(10),
            min_dwell: Duration::from_secs(3),
        }
    }

    pub fn current(&self) -> WorkloadMode {
        self.current
    }

    pub fn reset(&mut self) {
        self.current = WorkloadMode::Balanced;
        self.candidate = WorkloadMode::Balanced;
        self.candidate_streak = 0;
        self.time_since_change = self.min_dwell;
    }

    pub fn evaluate(&mut self, sig: WorkloadSignals, dt: Duration) -> WorkloadMode {
        self.time_since_change = self.time_since_change.saturating_add(dt);
        let instant = classify_instant_workload(sig);

        if instant == self.current {
            self.candidate = instant;
            self.candidate_streak = 0;
            return self.current;
        }

        if instant == self.candidate {
            self.candidate_streak = self.candidate_streak.saturating_add(1);
        } else {
            self.candidate = instant;
            self.candidate_streak = 1;
        }

        // Typing & Gaming respond faster (2 ticks) so input feels instant; Video requires 3 calm ticks.
        let required_ticks = match instant {
            WorkloadMode::Typing | WorkloadMode::Gaming => 2,
            WorkloadMode::Video => 3,
            WorkloadMode::Balanced => 4,
        };

        if self.candidate_streak >= required_ticks && self.time_since_change >= self.min_dwell {
            self.current = instant;
            self.candidate_streak = 0;
            self.time_since_change = Duration::ZERO;
        }

        self.current
    }
}

/// Pure instant workload classifier from local signals.
pub fn classify_instant_workload(s: WorkloadSignals) -> WorkloadMode {
    // 1. Active keyboard / Vietnamese IME typing takes top priority for crisp text & zero input lag.
    if s.typing_events_delta >= 1 || s.secs_since_last_typing < 2.5 {
        return WorkloadMode::Typing;
    }

    // 2. Gaming: rapid pointer/touch interaction combined with active motion, OR landscape + active input.
    let rapid_input = s.pointer_events_delta >= 4;
    let active_landscape_play = s.is_landscape && s.secs_since_last_pointer < 3.0 && s.fps >= 20.0;
    let high_motion_play = s.pointer_events_delta >= 2 && s.fps >= 35.0 && s.bitrate_kbps >= 2_500;
    if rapid_input || active_landscape_play || high_motion_play {
        return WorkloadMode::Gaming;
    }

    // 3. Video / Movie watching: continuous audio playback + steady video + hands off mouse/keyboard.
    if s.audio_active_packets_delta >= 15
        && s.fps >= 18.0
        && s.secs_since_last_pointer >= 3.0
        && s.secs_since_last_typing >= 3.0
    {
        return WorkloadMode::Video;
    }

    WorkloadMode::Balanced
}

/// Escalating recovery action emitted by [`VfrFreezeDetector`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FreezeAction {
    #[default]
    None,
    /// Level 1: Request an immediate IDR keyframe burst (`FIR`) — zero interruption.
    SendFirBurst,
    /// Level 2: Flush and recreate the local HEVC decoder in place — keeps window open.
    FlushAndResetDecoder,
    /// Level 3: Seamlessly re-establish the CoreDevice session (and step down mode if congested).
    EscalateSessionRecovery,
}

/// Signals observed by [`VfrFreezeDetector`] on each tick (typically every 500 ms–1000 ms).
#[derive(Debug, Clone, Copy, Default)]
pub struct FreezeSignals {
    pub awaiting_keyframe: bool,
    pub video_rtp_frames_delta: u64,
    pub decoded_frames_delta: u64,
    pub audio_active_packets_delta: u64,
    pub recent_input_active: bool,
    pub channel_silent_secs: f32,
    pub has_received_first_frame: bool,
}

/// VFR-safe proactive video freeze detector.
///
/// Crucially distinguishes a genuine stall from an intentional static iPhone VFR screen:
/// when the iPhone screen is idle, iOS stops sending video RTP frames while RTCP stays alive
/// (`awaiting_keyframe == false && video_rtp_frames_delta == 0 && channel_silent_secs < 4.5`),
/// which MUST NEVER trigger a false recovery.
#[derive(Debug, Clone)]
pub struct VfrFreezeDetector {
    frozen_duration: Duration,
    level1_fired: bool,
    level2_fired: bool,
    level3_fired: bool,
    recovery_count: u64,
}

impl Default for VfrFreezeDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl VfrFreezeDetector {
    pub fn new() -> Self {
        Self {
            frozen_duration: Duration::ZERO,
            level1_fired: false,
            level2_fired: false,
            level3_fired: false,
            recovery_count: 0,
        }
    }

    pub fn recovery_count(&self) -> u64 {
        self.recovery_count
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen_duration >= Duration::from_millis(1500)
    }

    pub fn reset(&mut self) {
        self.frozen_duration = Duration::ZERO;
        self.level1_fired = false;
        self.level2_fired = false;
        self.level3_fired = false;
    }

    pub fn evaluate(&mut self, sig: FreezeSignals, dt: Duration) -> FreezeAction {
        // Fresh decoded frame proves pipeline is healthy -> clear freeze state immediately.
        if sig.decoded_frames_delta > 0 && !sig.awaiting_keyframe {
            self.reset();
            return FreezeAction::None;
        }

        // Complete UDP channel silence (neither RTP nor RTCP SR) after stream started = dead link.
        if sig.has_received_first_frame && sig.channel_silent_secs >= 4.5 {
            self.frozen_duration = self.frozen_duration.saturating_add(dt);
            if !self.level3_fired {
                self.level3_fired = true;
                self.recovery_count = self.recovery_count.saturating_add(1);
                return FreezeAction::EscalateSessionRecovery;
            }
            return FreezeAction::None;
        }

        // Genuine freeze conditions (VFR-safe):
        // A) Decoder is stuck awaiting an IDR keyframe.
        // B) Video RTP packets are actively arriving, yet zero frames are coming out of the decoder.
        // C) Audio is actively playing AND user interacted, yet zero frames decoded despite incoming RTP.
        let genuine_stall = sig.awaiting_keyframe
            || (sig.video_rtp_frames_delta > 0 && sig.decoded_frames_delta == 0)
            || (sig.recent_input_active
                && sig.audio_active_packets_delta >= 15
                && sig.video_rtp_frames_delta > 0
                && sig.decoded_frames_delta == 0);

        if !genuine_stall {
            self.reset();
            return FreezeAction::None;
        }

        self.frozen_duration = self.frozen_duration.saturating_add(dt);

        if self.frozen_duration >= Duration::from_millis(6500) && !self.level3_fired {
            self.level3_fired = true;
            self.recovery_count = self.recovery_count.saturating_add(1);
            FreezeAction::EscalateSessionRecovery
        } else if self.frozen_duration >= Duration::from_millis(3500) && !self.level2_fired {
            self.level2_fired = true;
            self.recovery_count = self.recovery_count.saturating_add(1);
            FreezeAction::FlushAndResetDecoder
        } else if self.frozen_duration >= Duration::from_millis(1500) && !self.level1_fired {
            self.level1_fired = true;
            self.recovery_count = self.recovery_count.saturating_add(1);
            FreezeAction::SendFirBurst
        } else {
            FreezeAction::None
        }
    }
}

/// Complete real-time inputs fed to [`AdaptiveStreamingEngine`] on each evaluation tick.
#[derive(Debug, Clone, Copy, Default)]
pub struct AdaptiveTickInput {
    pub pressure: RollingPressureSignals,
    pub workload: WorkloadSignals,
    pub freeze: FreezeSignals,
    pub network_jitter_ms: f32,
    pub packet_loss_pct: f32,
    pub discontinuities_delta: u64,
    pub audio_underruns_delta: u64,
    pub is_wifi: bool,
    pub is_high_bitrate_mode: bool,
}

/// Concrete live tuning targets emitted by [`AdaptiveStreamingEngine`].
#[derive(Debug, Clone, PartialEq)]
pub struct AdaptiveTargets {
    pub epoch: u64,
    pub profile: StreamingProfile,
    pub workload: WorkloadMode,
    pub network: NetworkHealthClass,
    pub pressure: PressureClass,
    /// Dynamic target WASAPI buffer occupancy (ms) applied smoothly via PI micro-resampling.
    pub audio_target_buffer_ms: f32,
    /// Dynamic RTP audio reorder window (ms) for `AudioRtpJitterBuffer`.
    pub audio_reorder_wait_ms: u32,
    /// Dynamic GPU swapchain latency (`1` = lowest latency, `2` = triple-buffered smoothness).
    pub video_max_frame_latency: u32,
    /// Requests hot-fallback from DXVA to WMF Sync/CPU NV12 if GPU decode stalls persistently.
    pub prefer_software_decode: bool,
    /// Requests stepping down CoreDevice mode (e.g., Mode 9 -> Mode 5) ONLY after sustained
    /// severe congestion/loss (> 8s) with cooldown protection.
    pub request_mode_stepdown: bool,
    /// Proactive VFR-safe freeze recovery action.
    pub freeze_action: FreezeAction,
    /// Plain, everyday Vietnamese status text for the main UI badge.
    pub status_label_vi: String,
    /// Plain, everyday English status text for the main UI badge.
    pub status_label_en: String,
    /// Compact one-line technical summary for the `Ctrl+Shift+F` HUD.
    pub hud_summary: String,
}

impl AdaptiveTargets {
    pub fn status_label(&self, lang: ResolvedLanguage) -> &str {
        match lang {
            ResolvedLanguage::Vi => &self.status_label_vi,
            ResolvedLanguage::En => &self.status_label_en,
        }
    }
}

/// Unified real-time Adaptive Intelligence Streaming Engine coordinating:
/// - Network health analysis (RFC 3550 jitter + packet loss + discontinuities)
/// - Host decode/render pressure hysteresis (`HostAdaptiveController`)
/// - Workload intent classification (`Gaming` / `Video` / `Typing` / `Balanced`)
/// - Dynamic audio & video buffer sizing
/// - Proactive VFR-safe video freeze detection & escalation
/// - Guarded GPU->CPU decoder fallback & sustained-congestion mode step-down
#[derive(Debug, Clone)]
pub struct AdaptiveStreamingEngine {
    epoch: u64,
    profile: StreamingProfile,
    host_ctrl: HostAdaptiveController,
    workload_clf: WorkloadClassifier,
    freeze_det: VfrFreezeDetector,
    severe_congestion_duration: Duration,
    mode_stepdown_cooldown: Duration,
    gpu_stall_duration: Duration,
    prefer_software_decode: bool,
    underrun_cushion_bonus_ms: f32,
}

impl AdaptiveStreamingEngine {
    pub fn new(mode: SessionMode, profile: StreamingProfile, epoch: u64) -> Self {
        Self {
            epoch,
            profile,
            host_ctrl: HostAdaptiveController::new(mode, epoch),
            workload_clf: WorkloadClassifier::new(),
            freeze_det: VfrFreezeDetector::new(),
            severe_congestion_duration: Duration::ZERO,
            mode_stepdown_cooldown: Duration::from_secs(20),
            gpu_stall_duration: Duration::ZERO,
            prefer_software_decode: false,
            underrun_cushion_bonus_ms: 0.0,
        }
    }

    pub fn set_profile(&mut self, profile: StreamingProfile) {
        self.profile = profile;
    }

    pub fn reset_for_epoch(&mut self, epoch: u64, mode: SessionMode) {
        self.epoch = epoch;
        self.host_ctrl.reset_for_epoch(epoch, mode);
        self.workload_clf.reset();
        self.freeze_det.reset();
        self.severe_congestion_duration = Duration::ZERO;
        self.mode_stepdown_cooldown = Duration::from_secs(20);
        self.gpu_stall_duration = Duration::ZERO;
        self.prefer_software_decode = false;
        self.underrun_cushion_bonus_ms = 0.0;
    }

    pub fn evaluate(&mut self, input: AdaptiveTickInput, dt: Duration) -> AdaptiveTargets {
        let host_dec = self.host_ctrl.evaluate(input.pressure, dt);
        let network = classify_network_health(
            input.network_jitter_ms,
            input.packet_loss_pct,
            input.discontinuities_delta,
        );
        let workload = if self.profile == StreamingProfile::Auto {
            self.workload_clf.evaluate(input.workload, dt)
        } else {
            WorkloadMode::Balanced
        };
        let freeze_action = self.freeze_det.evaluate(input.freeze, dt);

        // Smooth underrun cushion bonus: bump +12ms on underrun, decay -1ms/sec when clean.
        if input.audio_underruns_delta > 0 {
            self.underrun_cushion_bonus_ms = (self.underrun_cushion_bonus_ms
                + 12.0 * input.audio_underruns_delta as f32)
                .min(45.0);
        } else {
            self.underrun_cushion_bonus_ms =
                (self.underrun_cushion_bonus_ms - 1.0 * dt.as_secs_f32()).max(0.0);
        }

        // Guarded GPU -> CPU decoder fallback: require >= 6s of sustained severe decode stall (>= 35ms P95).
        if input.pressure.decode_p95_ms >= 35.0 {
            self.gpu_stall_duration = self.gpu_stall_duration.saturating_add(dt);
            if self.gpu_stall_duration >= Duration::from_secs(6) {
                self.prefer_software_decode = true;
            }
        } else {
            self.gpu_stall_duration = Duration::ZERO;
        }

        // Guarded coredevice mode step-down: ONLY if severe congestion persists >= 8s on high-bitrate mode.
        self.mode_stepdown_cooldown = self.mode_stepdown_cooldown.saturating_add(dt);
        let severe_net = matches!(
            network,
            NetworkHealthClass::Weak | NetworkHealthClass::Critical
        ) || host_dec.pressure == PressureClass::Critical;
        let mut request_mode_stepdown = false;
        if self.profile == StreamingProfile::Auto && input.is_high_bitrate_mode && severe_net {
            self.severe_congestion_duration = self.severe_congestion_duration.saturating_add(dt);
            if self.severe_congestion_duration >= Duration::from_secs(8)
                && self.mode_stepdown_cooldown >= Duration::from_secs(20)
            {
                request_mode_stepdown = true;
                self.severe_congestion_duration = Duration::ZERO;
                self.mode_stepdown_cooldown = Duration::ZERO;
            }
        } else {
            self.severe_congestion_duration = Duration::ZERO;
        }

        // Compute dynamic audio target buffer (ms) & RTP reorder wait (ms)
        let base_audio_ms: f32 = match self.profile {
            StreamingProfile::LowLatency => {
                if input.is_wifi {
                    60.0
                } else {
                    22.0
                }
            }
            StreamingProfile::HighQuality => {
                // Match empirically validated AudioBufferPolicy burst-safe floors
                // (absorbs iOS AVConference 50-100.4 ms USB coalescing & Wi-Fi CdTunnel bursts).
                if input.is_wifi {
                    140.0
                } else {
                    110.0
                }
            }
            StreamingProfile::Balanced => {
                if input.is_wifi {
                    85.0
                } else {
                    32.0
                }
            }
            StreamingProfile::Auto => match workload {
                WorkloadMode::Gaming => {
                    if input.is_wifi {
                        65.0
                    } else {
                        22.0
                    }
                }
                WorkloadMode::Typing => {
                    if input.is_wifi {
                        75.0
                    } else {
                        28.0
                    }
                }
                WorkloadMode::Video => {
                    if input.is_wifi {
                        105.0
                    } else {
                        55.0
                    }
                }
                WorkloadMode::Balanced => {
                    if input.is_wifi {
                        85.0
                    } else {
                        32.0
                    }
                }
            },
        };

        let network_audio_add_ms: f32 = match network {
            NetworkHealthClass::Good => 0.0,
            NetworkHealthClass::Fair => 12.0,
            NetworkHealthClass::Weak => 30.0,
            NetworkHealthClass::Critical => 55.0,
        };
        let audio_target_buffer_ms =
            (base_audio_ms + network_audio_add_ms + self.underrun_cushion_bonus_ms)
                .clamp(20.0, if input.is_wifi { 220.0 } else { 160.0 });

        let audio_reorder_wait_ms: u32 = match (input.is_wifi, network, workload) {
            (_, NetworkHealthClass::Critical, _) => 45,
            (_, NetworkHealthClass::Weak, _) => 35,
            (_, NetworkHealthClass::Fair, _) => 24,
            (false, NetworkHealthClass::Good, WorkloadMode::Gaming) => 10,
            (false, NetworkHealthClass::Good, _) => 14,
            (true, NetworkHealthClass::Good, WorkloadMode::Gaming) => 16,
            (true, NetworkHealthClass::Good, _) => 20,
        };

        let video_max_frame_latency: u32 = match self.profile {
            StreamingProfile::LowLatency => 1,
            StreamingProfile::HighQuality => 2,
            StreamingProfile::Balanced => 2,
            StreamingProfile::Auto => {
                if matches!(
                    network,
                    NetworkHealthClass::Weak | NetworkHealthClass::Critical
                ) {
                    2
                } else {
                    match workload {
                        WorkloadMode::Gaming | WorkloadMode::Typing => 1,
                        WorkloadMode::Video | WorkloadMode::Balanced => 2,
                    }
                }
            }
        };

        let (status_label_vi, status_label_en) =
            if self.freeze_det.is_frozen() || freeze_action != FreezeAction::None {
                (
                    "Đang tự khôi phục hình ảnh".to_string(),
                    "Recovering video stream".to_string(),
                )
            } else if matches!(
                network,
                NetworkHealthClass::Weak | NetworkHealthClass::Critical
            ) {
                (
                    "Mạng yếu · Đang tự tối ưu".to_string(),
                    "Weak network · Auto-optimizing".to_string(),
                )
            } else if self.profile == StreamingProfile::Auto {
                (
                    format!("Tự động · {}", workload.label(ResolvedLanguage::Vi)),
                    format!("Auto · {}", workload.label(ResolvedLanguage::En)),
                )
            } else {
                (
                    self.profile.label(ResolvedLanguage::Vi).to_string(),
                    self.profile.label(ResolvedLanguage::En).to_string(),
                )
            };

        let hud_summary = format!(
            "ADP {}/{} | net {:.1}ms {:.1}% ({}) | abuf {:.0}ms r{}ms | rec {}",
            match self.profile {
                StreamingProfile::Auto => "Auto",
                StreamingProfile::LowLatency => "LowLat",
                StreamingProfile::Balanced => "Bal",
                StreamingProfile::HighQuality => "HQ",
            },
            workload.hud_tag(),
            input.network_jitter_ms,
            input.packet_loss_pct,
            network.as_str(),
            audio_target_buffer_ms,
            audio_reorder_wait_ms,
            self.freeze_det.recovery_count(),
        );

        AdaptiveTargets {
            epoch: self.epoch,
            profile: self.profile,
            workload,
            network,
            pressure: host_dec.pressure,
            audio_target_buffer_ms,
            audio_reorder_wait_ms,
            video_max_frame_latency,
            prefer_software_decode: self.prefer_software_decode,
            request_mode_stepdown,
            freeze_action,
            status_label_vi,
            status_label_en,
            hud_summary,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hysteresis_prevents_oscillation_on_transient_jitter_spikes() {
        let mut ctrl = HostAdaptiveController::new(SessionMode::CoreDeviceWifi, 1);
        let spike = RollingPressureSignals {
            decode_p95_ms: 25.0,
            frame_age_p95_ms: 70.0,
            compressed_drops_delta: 2,
            ..Default::default()
        };
        let calm = RollingPressureSignals {
            decode_p95_ms: 4.5,
            frame_age_p95_ms: 12.0,
            fps: 60.0,
            ..Default::default()
        };

        // Alternating 1-tick spikes and calm ticks MUST NOT escalate
        for _ in 0..10 {
            let d1 = ctrl.evaluate(spike, Duration::from_secs(1));
            let d2 = ctrl.evaluate(calm, Duration::from_secs(1));
            assert_eq!(d1.pressure, PressureClass::Healthy);
            assert_eq!(d2.pressure, PressureClass::Healthy);
            assert_eq!(d1.scope, AdaptationScope::ReceiverSideOnly);
        }
    }

    #[test]
    fn escalates_under_sustained_pressure_respects_dwell_and_recovers_cleanly() {
        let mut ctrl = HostAdaptiveController::new(SessionMode::CoreDeviceWifi, 1);
        let high = RollingPressureSignals {
            decode_p95_ms: 22.0,
            frame_age_p95_ms: 65.0,
            decoded_drops_delta: 5,
            ..Default::default()
        };
        let calm = RollingPressureSignals {
            decode_p95_ms: 4.0,
            frame_age_p95_ms: 10.0,
            fps: 60.0,
            ..Default::default()
        };

        // 3 consecutive ticks -> Healthy -> Elevated
        assert_eq!(
            ctrl.evaluate(high, Duration::from_secs(1)).pressure,
            PressureClass::Healthy
        );
        assert_eq!(
            ctrl.evaluate(high, Duration::from_secs(1)).pressure,
            PressureClass::Healthy
        );
        let d3 = ctrl.evaluate(high, Duration::from_secs(1));
        assert_eq!(d3.pressure, PressureClass::Elevated);
        assert!(d3.changed);

        // Within 4s dwell, even sustained high ticks do not step up immediately
        for _ in 0..3 {
            assert_eq!(
                ctrl.evaluate(high, Duration::from_secs(1)).pressure,
                PressureClass::Elevated
            );
        }
        // Once dwell (>=4s) elapsed, steps up to High
        let d_hi = ctrl.evaluate(high, Duration::from_secs(1));
        assert_eq!(d_hi.pressure, PressureClass::High);
        assert!(d_hi.changed);
        assert_eq!(d_hi.action, HostAdaptationAction::DropStaleDecoded);

        // Recovery requires 5 calm ticks + dwell
        for _ in 0..4 {
            assert_eq!(
                ctrl.evaluate(calm, Duration::from_secs(1)).pressure,
                PressureClass::High
            );
        }
        let d_rec = ctrl.evaluate(calm, Duration::from_secs(1));
        assert_eq!(d_rec.pressure, PressureClass::Elevated);
        assert!(d_rec.changed);

        // Epoch reset immediately restores Healthy
        ctrl.reset_for_epoch(2, SessionMode::CoreDeviceUsb);
        assert_eq!(ctrl.current_pressure(), PressureClass::Healthy);
    }

    #[test]
    fn effective_profile_clamps_unproven_fps_and_marks_receiver_side_only() {
        let plan =
            resolve_effective_profile(StreamingProfile::Auto, 120, SessionMode::CoreDeviceWifi);
        assert_eq!(plan.effective_max_fps, 60);
        assert_eq!(plan.adaptation_scope, AdaptationScope::ReceiverSideOnly);
        assert_eq!(plan.source_quality_control, SourceQualityControl::ReadOnly);
        assert!(plan.constraint_reason.is_some());

        let hq = resolve_effective_profile(
            StreamingProfile::HighQuality,
            60,
            SessionMode::CoreDeviceUsb,
        );
        assert!(hq.prefer_mailbox_present);
        assert!(hq.constraint_reason.is_none());
    }

    #[test]
    fn workload_classifier_distinguishes_typing_gaming_and_video_with_hysteresis() {
        let mut clf = WorkloadClassifier::new();
        let dt = Duration::from_secs(1);

        // Typing burst -> switches after 2 ticks
        let typing = WorkloadSignals {
            typing_events_delta: 3,
            secs_since_last_typing: 0.2,
            secs_since_last_pointer: 5.0,
            ..Default::default()
        };
        assert_eq!(clf.evaluate(typing, dt), WorkloadMode::Balanced);
        assert_eq!(clf.evaluate(typing, dt), WorkloadMode::Typing);

        // Wait dwell (3s) then switch to Gaming (landscape + active touch/pointer)
        let gaming = WorkloadSignals {
            pointer_events_delta: 6,
            fps: 58.0,
            bitrate_kbps: 15_000,
            is_landscape: true,
            secs_since_last_typing: 5.0,
            secs_since_last_pointer: 0.1,
            ..Default::default()
        };
        clf.evaluate(gaming, dt);
        clf.evaluate(gaming, dt);
        assert_eq!(clf.evaluate(gaming, dt), WorkloadMode::Gaming);

        // Wait dwell then switch to Video (active audio + steady FPS + hands off input)
        let video = WorkloadSignals {
            audio_active_packets_delta: 40,
            fps: 30.0,
            bitrate_kbps: 4_000,
            secs_since_last_typing: 10.0,
            secs_since_last_pointer: 10.0,
            ..Default::default()
        };
        clf.evaluate(video, dt);
        clf.evaluate(video, dt);
        assert_eq!(clf.evaluate(video, dt), WorkloadMode::Video);
    }

    #[test]
    fn freeze_detector_ignores_static_vfr_screen_but_escalates_on_genuine_stall() {
        let mut det = VfrFreezeDetector::new();
        let dt = Duration::from_secs(1);

        // Static iPhone VFR screen: 0 RTP frames, not awaiting keyframe, RTCP alive -> MUST NOT fire!
        let static_vfr = FreezeSignals {
            awaiting_keyframe: false,
            video_rtp_frames_delta: 0,
            decoded_frames_delta: 0,
            channel_silent_secs: 0.2,
            has_received_first_frame: true,
            ..Default::default()
        };
        for _ in 0..10 {
            assert_eq!(det.evaluate(static_vfr, dt), FreezeAction::None);
        }
        assert_eq!(det.recovery_count(), 0);

        // Genuine stall: video RTP arriving but 0 decoded frames
        let stalled = FreezeSignals {
            awaiting_keyframe: true,
            video_rtp_frames_delta: 30,
            decoded_frames_delta: 0,
            channel_silent_secs: 0.1,
            has_received_first_frame: true,
            ..Default::default()
        };
        assert_eq!(det.evaluate(stalled, dt), FreezeAction::None); // 1s
        assert_eq!(det.evaluate(stalled, dt), FreezeAction::SendFirBurst); // 2s >= 1.5s
        assert_eq!(det.evaluate(stalled, dt), FreezeAction::None); // 3s
        assert_eq!(
            det.evaluate(stalled, dt),
            FreezeAction::FlushAndResetDecoder
        ); // 4s >= 3.5s
        assert_eq!(det.evaluate(stalled, dt), FreezeAction::None); // 5s
        assert_eq!(det.evaluate(stalled, dt), FreezeAction::None); // 6s
        assert_eq!(
            det.evaluate(stalled, dt),
            FreezeAction::EscalateSessionRecovery
        ); // 7s >= 6.5s

        // Decoded frame arrives -> clean reset
        let healthy = FreezeSignals {
            awaiting_keyframe: false,
            video_rtp_frames_delta: 60,
            decoded_frames_delta: 60,
            has_received_first_frame: true,
            ..Default::default()
        };
        assert_eq!(det.evaluate(healthy, dt), FreezeAction::None);
        assert!(!det.is_frozen());
    }

    #[test]
    fn adaptive_engine_expands_audio_buffer_on_weak_wifi_and_guards_mode_stepdown() {
        let mut engine =
            AdaptiveStreamingEngine::new(SessionMode::CoreDeviceUsb, StreamingProfile::Auto, 1);
        let dt = Duration::from_secs(1);

        // Weak Wi-Fi -> expands audio buffer & reorder wait immediately without stepping down on 1 tick
        let weak_wifi = AdaptiveTickInput {
            network_jitter_ms: 25.0,
            packet_loss_pct: 4.0,
            is_wifi: true,
            is_high_bitrate_mode: false,
            ..Default::default()
        };
        let t1 = engine.evaluate(weak_wifi, dt);
        assert_eq!(t1.network, NetworkHealthClass::Weak);
        assert!(t1.audio_target_buffer_ms >= 70.0);
        assert!(t1.audio_reorder_wait_ms >= 30);
        assert!(!t1.request_mode_stepdown);
        assert!(t1.status_label_vi.contains("Mạng yếu"));

        // Sustained severe congestion on USB high-bitrate mode -> requests step-down ONLY at >= 8s
        let congested_usb = AdaptiveTickInput {
            network_jitter_ms: 45.0,
            packet_loss_pct: 10.0,
            is_wifi: false,
            is_high_bitrate_mode: true,
            ..Default::default()
        };
        for _ in 0..7 {
            assert!(!engine.evaluate(congested_usb, dt).request_mode_stepdown);
        }
        assert!(engine.evaluate(congested_usb, dt).request_mode_stepdown);
        // Cooldown prevents immediate re-trigger
        assert!(!engine.evaluate(congested_usb, dt).request_mode_stepdown);
    }

    #[test]
    fn high_quality_preserves_burst_safe_audio_cushion() {
        let dt = Duration::from_secs(1);
        let mut usb_engine = AdaptiveStreamingEngine::new(
            SessionMode::CoreDeviceUsb,
            StreamingProfile::HighQuality,
            1,
        );
        let usb_targets = usb_engine.evaluate(
            AdaptiveTickInput {
                is_wifi: false,
                ..Default::default()
            },
            dt,
        );
        assert!(
            usb_targets.audio_target_buffer_ms >= 110.0,
            "USB HighQuality cushion must stay >= 110ms (got {})",
            usb_targets.audio_target_buffer_ms
        );

        let mut wifi_engine = AdaptiveStreamingEngine::new(
            SessionMode::CoreDeviceWifi,
            StreamingProfile::HighQuality,
            1,
        );
        let wifi_targets = wifi_engine.evaluate(
            AdaptiveTickInput {
                is_wifi: true,
                ..Default::default()
            },
            dt,
        );
        assert!(
            wifi_targets.audio_target_buffer_ms >= 130.0,
            "Wi-Fi HighQuality cushion must stay >= 130ms (got {})",
            wifi_targets.audio_target_buffer_ms
        );
    }
}
