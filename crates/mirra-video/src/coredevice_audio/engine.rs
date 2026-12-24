use super::ffmpeg_discovery::{discover_ffmpeg_binary, AudioDecoderBackendPreference};
use super::ffmpeg_pipeline::ActiveAudioPipeline;
use super::jitter_buffer::{AudioJitterEvent, AudioRtpJitterBuffer};
use super::libav_pipeline::DirectLibavcodecPipeline;
use super::{
    ActiveDecoderBackend, AudioBufferPolicy, CoreDeviceAudioEngineHandle,
    CoreDeviceAudioMetricsHandle,
};
use crate::audio::{AudioOutput, AudioOutputConfig};
use crate::libavcodec_eld::is_experimental_libavcodec_available;
use crate::poc_audio::COREDEVICE_AUDIO_PT;
use mirra_core::{
    AudioControlState, AvSyncTracker, CoreDeviceAudioPacket, LiveAudioController, StreamingProfile,
    TelemetryTracker,
};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use tracing::{debug, warn};

pub(super) fn open_wasapi_for_state(
    state: &AudioControlState,
    policy: AudioBufferPolicy,
) -> std::result::Result<AudioOutput, String> {
    let out = AudioOutput::open_with_config(AudioOutputConfig {
        device_name: state.device_name.clone(),
        max_buffer_ms: policy.max_buffer_ms,
        preroll_ms: policy.preroll_ms,
        target_buffer_ms: Some(policy.target_buffer_ms),
        strict_full_reprime: policy.is_wifi,
    })
    .map_err(|e| format!("Không mở được thiết bị âm thanh Windows (WASAPI): {e}"))?;
    out.set_volume(state.volume.clamp(0.0, 1.0));
    out.set_muted(state.muted);
    Ok(out)
}

pub(super) fn compute_lat_stats(samples: &VecDeque<f32>) -> (f32, f32) {
    if samples.is_empty() {
        return (0.0, 0.0);
    }
    let mut sorted: Vec<f32> = samples.iter().copied().collect();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let avg = sorted.iter().sum::<f32>() / sorted.len() as f32;
    let idx95 = ((sorted.len() as f32 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(sorted.len() - 1);
    (avg, sorted[idx95])
}

/// Spawns the production CoreDevice Native Audio Engine for a single session epoch.
/// Automatically handles:
/// - Live enable/disable toggle, volume, mute, and Windows output device hot-switching.
/// - Clean startup backlog drainage (eliminating startup overrun bursts).
/// - Clean shutdown & WASAPI flush on USB <-> Wi-Fi hot-swap (`shutdown_rx`).
/// - Graceful degradation when external FFmpeg is absent (never impacts video/HID).
#[allow(clippy::too_many_arguments)]
pub fn spawn_coredevice_audio_engine(
    audio_rx: mpsc::Receiver<CoreDeviceAudioPacket>,
    shutdown_rx: watch::Receiver<bool>,
    audio_ctrl: LiveAudioController,
    av_sync: AvSyncTracker,
    session_epoch: u64,
    profile: StreamingProfile,
    telemetry: TelemetryTracker,
) -> CoreDeviceAudioEngineHandle {
    spawn_coredevice_audio_engine_for_transport(
        audio_rx,
        shutdown_rx,
        audio_ctrl,
        av_sync,
        session_epoch,
        profile,
        false,
        telemetry,
    )
}

/// Transport-aware variant of [`spawn_coredevice_audio_engine`] that sizes initial audio
/// pre-roll/target cushions for USB vs Wi-Fi jitter profiles.
#[allow(clippy::too_many_arguments)]
pub fn spawn_coredevice_audio_engine_for_transport(
    mut audio_rx: mpsc::Receiver<CoreDeviceAudioPacket>,
    mut shutdown_rx: watch::Receiver<bool>,
    audio_ctrl: LiveAudioController,
    av_sync: AvSyncTracker,
    session_epoch: u64,
    profile: StreamingProfile,
    is_wifi: bool,
    telemetry: TelemetryTracker,
) -> CoreDeviceAudioEngineHandle {
    let metrics = CoreDeviceAudioMetricsHandle::default();
    let metrics_task = metrics.clone();
    let policy = AudioBufferPolicy::from_profile_and_transport(profile, is_wifi);
    let adaptive_target_ms_x10 = Arc::new(AtomicU32::new(
        (policy.target_buffer_ms * 10.0).round() as u32
    ));
    let adaptive_target_task = Arc::clone(&adaptive_target_ms_x10);
    let adaptive_reorder_wait_ms = Arc::new(AtomicU32::new(if is_wifi { 20 } else { 14 }));
    let adaptive_reorder_task = Arc::clone(&adaptive_reorder_wait_ms);

    tokio::spawn(async move {
        let mut ctrl_rx = audio_ctrl.subscribe();
        let mut ctrl_state = ctrl_rx.borrow().clone();
        let mut last_seq: Option<u16> = None;
        let mut missing_ffmpeg_warned = false;
        let mut restart_count: u32 = 0;
        let mut last_restart_at: Option<Instant> = None;
        let rtp_in = AtomicU64::new(0);
        let pt101 = AtomicU64::new(0);
        let active_au = AtomicU64::new(0);
        let silence_4b = AtomicU64::new(0);
        let seq_gaps = AtomicU64::new(0);

        let sync_counters =
            |m: &CoreDeviceAudioMetricsHandle, restarts: u32, jb: &AudioRtpJitterBuffer| {
                let r_in = rtp_in.load(Ordering::Relaxed);
                let p101 = pt101.load(Ordering::Relaxed);
                let act = active_au.load(Ordering::Relaxed);
                let sil = silence_4b.load(Ordering::Relaxed);
                let _raw_gaps = seq_gaps.load(Ordering::Relaxed);
                let reordered = jb.reordered_count();
                let dups = jb.duplicates_dropped();
                let missing = jb.missing_emitted();
                m.update(|st| {
                    st.rtp_packets_in = r_in;
                    st.rtp_pt101_packets = p101;
                    st.rtp_active_packets = act;
                    st.rtp_silence_4b_packets = sil;
                    // Report post-reorder net missing slots as `rtp_seq_gaps` so harmless Wi-Fi swaps
                    // are counted in `reordered_packets` instead of false packet loss.
                    st.rtp_seq_gaps = missing;
                    st.reordered_packets = reordered;
                    st.duplicates_dropped = dups;
                    st.missing_frames = missing;
                    st.restarts = restarts;
                });
            };

        let pref = AudioDecoderBackendPreference::from_env();
        let start_if_enabled = |state: &AudioControlState,
                                warned: &mut bool,
                                metrics_ref: &CoreDeviceAudioMetricsHandle|
         -> Option<ActiveDecoderBackend> {
            if !state.enabled {
                telemetry.set_audio_status("Âm thanh đang tắt", 0, 0, 0.0, 0);
                metrics_ref.update(|m| {
                    m.active = false;
                    m.backend_label = "Đã tắt".to_string();
                });
                return None;
            }

            // 1. Try experimental direct in-process `libavcodec` first when preferred/auto
            if matches!(
                pref,
                AudioDecoderBackendPreference::Auto | AudioDecoderBackendPreference::Libavcodec
            ) && is_experimental_libavcodec_available()
            {
                match DirectLibavcodecPipeline::start(
                    state,
                    policy,
                    av_sync.clone(),
                    session_epoch,
                    telemetry.clone(),
                    metrics_ref.clone(),
                ) {
                    Ok(p) => return Some(ActiveDecoderBackend::DirectLibavcodec(Box::new(p))),
                    Err(err) => {
                        warn!(
                            "Experimental direct libavcodec start failed ({err}); falling back to external FFmpeg if available"
                        );
                        if pref == AudioDecoderBackendPreference::Libavcodec {
                            telemetry.set_audio_status("Lỗi libavcodec AAC-ELD", 0, 0, 0.0, 0);
                            metrics_ref.update(|m| {
                                m.active = false;
                                m.last_error = Some(err);
                            });
                            return None;
                        }
                    }
                }
            } else if pref == AudioDecoderBackendPreference::Libavcodec {
                let msg = "Không tìm thấy backend libavcodec AAC-ELD";
                telemetry.set_audio_status(msg, 0, 0, 0.0, 0);
                metrics_ref.update(|m| {
                    m.active = false;
                    m.backend_label = msg.to_string();
                    m.last_error = Some(msg.to_string());
                });
                return None;
            }

            // 2. Fallback to verified external `ffmpeg.exe` subprocess
            let Some(ffmpeg_bin) = discover_ffmpeg_binary() else {
                if !*warned {
                    *warned = true;
                    warn!(
                        "CoreDevice audio enabled but neither experimental libavcodec nor external `ffmpeg` found; video & HID continue normally"
                    );
                }
                let msg = "Cần FFmpeg ngoài (winget install Gyan.FFmpeg)";
                telemetry.set_audio_status(msg, 0, 0, 0.0, 0);
                metrics_ref.update(|m| {
                    m.active = false;
                    m.backend_label = msg.to_string();
                    m.last_error = Some(msg.to_string());
                });
                return None;
            };

            match ActiveAudioPipeline::start(
                &ffmpeg_bin,
                state,
                policy,
                av_sync.clone(),
                session_epoch,
                telemetry.clone(),
                metrics_ref.clone(),
            ) {
                Ok(p) => Some(ActiveDecoderBackend::ExternalFfmpeg(Box::new(p))),
                Err(err) => {
                    warn!("CoreDevice audio start failed (non-fatal): {err}");
                    telemetry.set_audio_status("Lỗi khởi tạo âm thanh", 0, 0, 0.0, 0);
                    metrics_ref.update(|m| {
                        m.active = false;
                        m.last_error = Some(err);
                    });
                    None
                }
            }
        };

        // Start pipeline first, THEN drain any RTP packets accumulated while WASAPI/decoder booted
        let mut active: Option<ActiveDecoderBackend> =
            start_if_enabled(&ctrl_state, &mut missing_ffmpeg_warned, &metrics_task);
        while audio_rx.try_recv().is_ok() {}

        let mut jitter_buf = AudioRtpJitterBuffer::new(Duration::from_millis(
            adaptive_reorder_task.load(Ordering::Acquire) as u64,
        ));
        let mut last_applied_target_x10 = adaptive_target_task.load(Ordering::Acquire);
        let mut last_applied_reorder_ms = adaptive_reorder_task.load(Ordering::Acquire);
        let mut jitter_events: Vec<AudioJitterEvent> = Vec::with_capacity(8);
        let mut jitter_tick = tokio::time::interval(Duration::from_millis(5));
        jitter_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut health_tick = tokio::time::interval(Duration::from_millis(500));
        health_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                biased;
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                ctrl_changed = ctrl_rx.changed() => {
                    if ctrl_changed.is_err() {
                        break;
                    }
                    let next_state = ctrl_rx.borrow().clone();
                    let was_enabled = ctrl_state.enabled;
                    ctrl_state = next_state;

                    if !ctrl_state.enabled {
                        jitter_buf.reset();
                        if let Some(old) = active.take() {
                            tokio::task::spawn_blocking(move || old.stop()).await.ok();
                        }
                        telemetry.set_audio_status("Âm thanh đang tắt", 0, 0, 0.0, 0);
                        metrics_task.update(|m| {
                            m.active = false;
                            m.backend_label = "Đã tắt".to_string();
                        });
                    } else if !was_enabled || active.is_none() {
                        missing_ffmpeg_warned = false;
                        jitter_buf.reset();
                        active = start_if_enabled(&ctrl_state, &mut missing_ffmpeg_warned, &metrics_task);
                        // Drain stale RTP packets accumulated while disabled or while FFmpeg booted
                        while audio_rx.try_recv().is_ok() {}
                    } else if let Some(ref mut pipe) = active {
                        pipe.apply_live_controls(&ctrl_state, policy, &telemetry, &metrics_task);
                    }
                }
                _ = jitter_tick.tick(), if jitter_buf.has_pending() => {
                    jitter_events.clear();
                    jitter_buf.poll_timeouts(Instant::now(), &mut jitter_events);
                    if ctrl_state.enabled {
                        let mut pipe_failed = false;
                        if let Some(ref mut pipe) = active {
                            for ev in jitter_events.drain(..) {
                                match ev {
                                    AudioJitterEvent::Packet(p) => {
                                        if !pipe.push_packet(&p) {
                                            pipe_failed = true;
                                            break;
                                        }
                                    }
                                    AudioJitterEvent::MissingFrame { expected_seq } => {
                                        debug!("CoreDevice audio RTP seq {expected_seq} missing after reorder window; concealing 10ms frame");
                                        pipe.push_missing_frame();
                                    }
                                    AudioJitterEvent::ResetDiscontinuity => {
                                        pipe.handle_discontinuity();
                                    }
                                }
                            }
                        }
                        if pipe_failed {
                            warn!("CoreDevice audio pipeline closed during jitter flush; attempting bounded recovery...");
                            if let Some(old) = active.take() {
                                tokio::task::spawn_blocking(move || old.stop()).await.ok();
                            }
                            jitter_buf.reset();
                            if restart_count < 3 {
                                restart_count += 1;
                                last_restart_at = Some(Instant::now());
                                tokio::time::sleep(Duration::from_millis(150)).await;
                                while audio_rx.try_recv().is_ok() {}
                                active = start_if_enabled(&ctrl_state, &mut missing_ffmpeg_warned, &metrics_task);
                            }
                        }
                    }
                }
                _ = health_tick.tick(), if ctrl_state.enabled && active.is_some() => {
                    // Reset restart counter after 60s of continuous healthy playback
                    if restart_count > 0
                        && last_restart_at
                            .map(|t| t.elapsed() >= Duration::from_secs(60))
                            .unwrap_or(false)
                    {
                        restart_count = 0;
                    }
                    let desired_target_x10 = adaptive_target_task.load(Ordering::Acquire);
                    if desired_target_x10 != last_applied_target_x10 {
                        last_applied_target_x10 = desired_target_x10;
                        if let Some(ref mut pipe) = active {
                            pipe.set_adaptive_target_ms(desired_target_x10 as f32 / 10.0);
                        }
                    }
                    let desired_reorder_ms = adaptive_reorder_task.load(Ordering::Acquire);
                    if desired_reorder_ms != last_applied_reorder_ms {
                        last_applied_reorder_ms = desired_reorder_ms;
                        jitter_buf.set_max_reorder_wait(Duration::from_millis(desired_reorder_ms as u64));
                    }
                    if let Some(ref mut pipe) = active {
                        pipe.check_and_recover_wasapi(&ctrl_state, policy, &telemetry, &metrics_task);
                    }
                }
                maybe_pkt = audio_rx.recv() => {
                    let Some(pkt) = maybe_pkt else {
                        break;
                    };
                    let n_in = rtp_in.fetch_add(1, Ordering::Relaxed) + 1;
                    if pkt.payload_type != COREDEVICE_AUDIO_PT || pkt.payload.is_empty() {
                        continue;
                    }
                    pt101.fetch_add(1, Ordering::Relaxed);
                    if pkt.payload.len() <= 4 {
                        silence_4b.fetch_add(1, Ordering::Relaxed);
                    } else {
                        active_au.fetch_add(1, Ordering::Relaxed);
                    }
                    if let Some(prev) = last_seq {
                        let expected = prev.wrapping_add(1);
                        if pkt.sequence_number != expected {
                            seq_gaps.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    last_seq = Some(pkt.sequence_number);

                    if n_in.is_multiple_of(50) {
                        sync_counters(&metrics_task, restart_count, &jitter_buf);
                    }

                    if !ctrl_state.enabled {
                        continue;
                    }

                    jitter_events.clear();
                    jitter_buf.push(pkt, Instant::now(), &mut jitter_events);
                    let mut pipe_failed = false;
                    if let Some(ref mut pipe) = active {
                        for ev in jitter_events.drain(..) {
                            match ev {
                                AudioJitterEvent::Packet(ordered_pkt) => {
                                    if !pipe.push_packet(&ordered_pkt) {
                                        pipe_failed = true;
                                        break;
                                    }
                                }
                                AudioJitterEvent::MissingFrame { .. } => {
                                    pipe.push_missing_frame();
                                }
                                AudioJitterEvent::ResetDiscontinuity => {
                                    pipe.handle_discontinuity();
                                }
                            }
                        }
                    }
                    if pipe_failed {
                        warn!("CoreDevice audio FFmpeg pipe closed unexpectedly; attempting bounded recovery...");
                        if let Some(old) = active.take() {
                            tokio::task::spawn_blocking(move || old.stop()).await.ok();
                        }
                        jitter_buf.reset();
                        if restart_count < 3 {
                            restart_count += 1;
                            last_restart_at = Some(Instant::now());
                            tokio::time::sleep(Duration::from_millis(150)).await;
                            while audio_rx.try_recv().is_ok() {}
                            active = start_if_enabled(&ctrl_state, &mut missing_ffmpeg_warned, &metrics_task);
                        } else {
                            telemetry.set_audio_status("Âm thanh tạm dừng (FFmpeg lỗi)", 0, 0, 0.0, 0);
                            metrics_task.update(|m| {
                                m.active = false;
                                m.last_error = Some("FFmpeg exited repeatedly; stopped auto-restart".into());
                            });
                        }
                    }
                }
            }
        }

        if let Some(old) = active.take() {
            tokio::task::spawn_blocking(move || old.stop()).await.ok();
        }
        sync_counters(&metrics_task, restart_count, &jitter_buf);
    });

    CoreDeviceAudioEngineHandle {
        metrics,
        adaptive_target_ms_x10,
        adaptive_reorder_wait_ms,
    }
}

// =============================================================================
// Minimal Streaming Matroska (EBML) Writer (same proven wire format as PoC)
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_policy_respects_streaming_profile_ordering() {
        let low = AudioBufferPolicy::from_profile(StreamingProfile::LowLatency);
        let bal = AudioBufferPolicy::from_profile(StreamingProfile::Balanced);
        let hq = AudioBufferPolicy::from_profile(StreamingProfile::HighQuality);
        assert!(low.preroll_ms < bal.preroll_ms && bal.preroll_ms < hq.preroll_ms);
        assert!(low.max_buffer_ms < bal.max_buffer_ms && bal.max_buffer_ms < hq.max_buffer_ms);
        let bal_wifi =
            AudioBufferPolicy::from_profile_and_transport(StreamingProfile::Balanced, true);
        assert!(bal_wifi.preroll_ms > bal.preroll_ms);
    }

    #[test]
    fn compute_lat_stats_calculates_avg_and_p95_accurately() {
        let mut q = VecDeque::new();
        for i in 1..=100 {
            q.push_back(i as f32);
        }
        let (avg, p95) = compute_lat_stats(&q);
        assert!((avg - 50.5).abs() < 0.01);
        assert!((p95 - 95.0).abs() < 0.01);
    }
}
