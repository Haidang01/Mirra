use super::engine::{compute_lat_stats, open_wasapi_for_state};
use super::mkv_mux::{build_mkv_cluster_header, build_mkv_header, build_mkv_simple_block};
use super::{AudioBufferPolicy, CoreDeviceAudioMetricsHandle};
use crate::audio::AudioOutput;
use crate::poc_audio::{
    COREDEVICE_AAC_ELD_48K_ASC, COREDEVICE_AUDIO_CHANNELS, COREDEVICE_AUDIO_RATE_HZ,
};
use mirra_core::{
    AudioControlState, AvSyncTracker, ClockAnchor, CoreDeviceAudioPacket, TelemetryTracker,
    TimestampProvenance,
};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tracing::{info, warn};

#[derive(Debug, Clone, Copy)]
struct PacketTimingAnchor {
    received_at: Instant,
    ntp_media_time_us: Option<i64>,
}

pub(super) struct ActiveAudioPipeline {
    child: Child,
    stdin: Option<std::process::ChildStdin>,
    wasapi_slot: Arc<RwLock<Option<Arc<AudioOutput>>>>,
    current_device_pref: Option<String>,
    timing_queue: Arc<Mutex<VecDeque<PacketTimingAnchor>>>,
    reader_alive: Arc<AtomicBool>,
    stdout_thread: Option<std::thread::JoinHandle<()>>,
    stderr_thread: Option<std::thread::JoinHandle<()>>,
    mkv_header_sent: bool,
    base_rtp_ts: Option<u32>,
    last_cluster_ms: i64,
    cluster_active: bool,
    wasapi_recover_attempts: u32,
    last_wasapi_recover_at: Option<Instant>,
}

impl ActiveAudioPipeline {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start(
        ffmpeg_bin: &PathBuf,
        ctrl_state: &AudioControlState,
        policy: AudioBufferPolicy,
        av_sync: AvSyncTracker,
        session_epoch: u64,
        telemetry: TelemetryTracker,
        metrics: CoreDeviceAudioMetricsHandle,
    ) -> std::result::Result<Self, String> {
        let wasapi = open_wasapi_for_state(ctrl_state, policy)?;
        let st = wasapi.stats();
        let backend_label = format!("AAC-ELD (FFmpeg) -> {}", st.device_name);
        telemetry.set_audio_status(
            backend_label.clone(),
            st.sample_rate_hz,
            st.channels,
            st.occupancy_ms,
            st.underruns,
        );
        metrics.update(|m| {
            m.active = true;
            m.backend_label = backend_label;
            m.device_name = st.device_name.clone();
            m.sample_rate_hz = st.sample_rate_hz;
            m.channels = st.channels;
            m.last_error = None;
        });

        let mut cmd = Command::new(ffmpeg_bin);
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-probesize",
            "32",
            "-analyzeduration",
            "0",
            "-fflags",
            "+nobuffer",
            "-flags",
            "low_delay",
            "-f",
            "matroska",
            "-i",
            "pipe:0",
            "-f",
            "f32le",
            "-ar",
            "48000",
            "-ac",
            "2",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "Không khởi chạy được FFmpeg ({}): {e}",
                ffmpeg_bin.display()
            )
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "FFmpeg stdin pipe unavailable".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "FFmpeg stdout pipe unavailable".to_string())?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "FFmpeg stderr pipe unavailable".to_string())?;

        let wasapi_slot = Arc::new(RwLock::new(Some(Arc::new(wasapi))));
        let timing_queue = Arc::new(Mutex::new(VecDeque::<PacketTimingAnchor>::with_capacity(
            64,
        )));
        let reader_alive = Arc::new(AtomicBool::new(true));

        let stderr_metrics = metrics.clone();
        let stderr_thread = std::thread::Builder::new()
            .name("mirra-audio-ffmpeg-err".to_string())
            .spawn(move || {
                let mut reader = stderr;
                let mut text = String::new();
                let _ = reader.read_to_string(&mut text);
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    warn!("CoreDevice audio FFmpeg stderr: {trimmed}");
                    stderr_metrics.update(|m| {
                        m.last_error = Some(trimmed.chars().take(240).collect());
                    });
                }
            })
            .ok();

        let slot_r = Arc::clone(&wasapi_slot);
        let q_r = Arc::clone(&timing_queue);
        let alive_r = Arc::clone(&reader_alive);
        let metrics_r = metrics.clone();
        let tel_r = telemetry.clone();
        let sync_r = av_sync;
        let stdout_thread = std::thread::Builder::new()
            .name("mirra-audio-pcm-out".to_string())
            .spawn(move || {
                let mut reader = stdout;
                // 480 stereo f32 frames = 960 floats = 3,840 bytes = exact 10 ms frame cadence
                let mut raw_buf = [0u8; 3840];
                let mut leftover = Vec::<u8>::with_capacity(8);
                let mut samples = Vec::<f32>::with_capacity(1024);
                let mut latencies_ms = VecDeque::<f32>::with_capacity(256);
                let mut sum_sq: f64 = 0.0;
                let mut total_samples: u64 = 0;
                let mut peak_abs: f32 = 0.0;
                let mut clipping: u64 = 0;
                let mut pcm_frames: u64 = 0;
                let mut drift_trims: u64 = 0;
                let mut high_occ_streak: u32 = 0;
                let mut chunks_seen: u64 = 0;
                let mut startup_settled = false;
                let mut startup_shed_chunks: u64 = 0;

                loop {
                    match reader.read(&mut raw_buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            samples.clear();
                            let mut body_start = 0usize;
                            if !leftover.is_empty() {
                                let need = 4 - leftover.len();
                                if n >= need {
                                    leftover.extend_from_slice(&raw_buf[..need]);
                                    let f = f32::from_le_bytes([
                                        leftover[0],
                                        leftover[1],
                                        leftover[2],
                                        leftover[3],
                                    ]);
                                    samples.push(if f.is_finite() { f } else { 0.0 });
                                    leftover.clear();
                                    body_start = need;
                                } else {
                                    leftover.extend_from_slice(&raw_buf[..n]);
                                    continue;
                                }
                            }
                            let body = &raw_buf[body_start..n];
                            let (chunks, rem) = body.as_chunks::<4>();
                            for c in chunks {
                                let f = f32::from_le_bytes(*c);
                                samples.push(if f.is_finite() { f } else { 0.0 });
                            }
                            if !rem.is_empty() {
                                leftover.extend_from_slice(rem);
                            }
                            if samples.is_empty() {
                                continue;
                            }

                            let mut chunk_peak = 0.0_f32;
                            for &s in &samples {
                                let a = s.abs();
                                if a > chunk_peak {
                                    chunk_peak = a;
                                }
                                if a > peak_abs {
                                    peak_abs = a;
                                }
                                if a >= 0.999 {
                                    clipping += 1;
                                }
                                sum_sq += (s as f64) * (s as f64);
                                total_samples += 1;
                            }
                            pcm_frames +=
                                (samples.len() / COREDEVICE_AUDIO_CHANNELS as usize) as u64;

                            let anchor = q_r.lock().ok().and_then(|mut q| q.pop_front());
                            if let Some(ref a) = anchor {
                                let lat_ms = a.received_at.elapsed().as_secs_f32() * 1000.0;
                                if latencies_ms.len() >= 256 {
                                    latencies_ms.pop_front();
                                }
                                latencies_ms.push_back(lat_ms);
                            }

                            let out_opt = slot_r.read().ok().and_then(|g| g.clone());
                            if let Some(out) = out_opt {
                                let pre_stats = out.stats();
                                // Steady-state drift is compensated smoothly via PI micro-resampling
                                // inside `AudioOutput::push_pcm_f32`; keep emergency ceiling trim
                                // only if severe network bursts approach `max_buffer_ms`.
                                let mut trimmed = false;
                                // One-time contiguous startup backlog trim before steady playback
                                // settles onto `target_buffer_ms`. Once `startup_settled` flips to
                                // true, normal playback NEVER drops chunks unless hitting emergency
                                // ceiling (`drift_trim_threshold_ms`), avoiding mid-audio clicks/pops.
                                if !startup_settled {
                                    if chunks_seen < 60
                                        && pre_stats.occupancy_ms > policy.target_buffer_ms + 15.0
                                    {
                                        trimmed = true;
                                        startup_shed_chunks = startup_shed_chunks.saturating_add(1);
                                    } else if chunks_seen >= 5 {
                                        startup_settled = true;
                                        if startup_shed_chunks > 0 {
                                            tracing::debug!(
                                                "CoreDevice audio startup settled onto target={:.0}ms (shed {} stale startup chunks, occ={:.1}ms)",
                                                policy.target_buffer_ms,
                                                startup_shed_chunks,
                                                pre_stats.occupancy_ms
                                            );
                                        }
                                    }
                                } else if pre_stats.occupancy_ms > policy.drift_trim_threshold_ms {
                                    high_occ_streak = high_occ_streak.saturating_add(1);
                                    if high_occ_streak >= 10
                                        && (chunk_peak < 0.02 || high_occ_streak >= 30)
                                    {
                                        drift_trims += 1;
                                        high_occ_streak = 0;
                                        trimmed = true;
                                    }
                                } else {
                                    high_occ_streak = 0;
                                }

                                if !trimmed {
                                    out.push_pcm_f32(
                                        &samples,
                                        COREDEVICE_AUDIO_RATE_HZ,
                                        COREDEVICE_AUDIO_CHANNELS as usize,
                                    );
                                }

                                let st = out.stats();
                                if let Some(a) = anchor {
                                    if let Some(a_ntp_us) = a.ntp_media_time_us {
                                        let playback_host_us = sync_r
                                            .now_host_time_us()
                                            .saturating_add((st.occupancy_ms * 1000.0) as i64);
                                        let dec = sync_r.update_audio(ClockAnchor {
                                            epoch: session_epoch,
                                            provenance: TimestampProvenance::SourceTicks {
                                                clock_hz: COREDEVICE_AUDIO_RATE_HZ,
                                            },
                                            media_time_us: a_ntp_us,
                                            host_time_us: playback_host_us,
                                        });
                                        tel_r.set_av_sync_full(
                                            dec.state.as_str(),
                                            dec.offset_ms,
                                            Some(dec.drift_ppm),
                                        );
                                    }
                                }

                                chunks_seen += 1;
                                if chunks_seen.is_multiple_of(20) {
                                    let rms_dbfs = if total_samples > 0 {
                                        let rms = (sum_sq / total_samples as f64).sqrt();
                                        if rms > 1e-9 {
                                            (20.0 * rms.log10()) as f32
                                        } else {
                                            -120.0
                                        }
                                    } else {
                                        -120.0
                                    };
                                    let (lat_avg, lat_p95) = compute_lat_stats(&latencies_ms);
                                    let sync_dec = sync_r.decision();
                                    let backend_label =
                                        format!("AAC-ELD (FFmpeg) -> {}", st.device_name);
                                    tel_r.set_audio_status(
                                        backend_label.clone(),
                                        st.sample_rate_hz,
                                        st.channels,
                                        st.occupancy_ms,
                                        st.underruns,
                                    );
                                    tel_r.set_audio_overruns(st.overruns);
                                    metrics_r.update(|m| {
                                        m.backend_label = backend_label;
                                        m.device_name = st.device_name.clone();
                                        m.sample_rate_hz = st.sample_rate_hz;
                                        m.channels = st.channels;
                                        m.pcm_frames_decoded = pcm_frames;
                                        m.drift_trims = drift_trims;
                                        m.peak_abs = peak_abs;
                                        m.rms_dbfs = rms_dbfs;
                                        m.clipping_samples = clipping;
                                        m.occupancy_ms = st.occupancy_ms;
                                        m.underruns = st.underruns;
                                        m.overruns = st.overruns;
                                        m.pipeline_latency_ms_avg = lat_avg;
                                        m.pipeline_latency_ms_p95 = lat_p95;
                                        m.av_sync_state = sync_dec.state.as_str().to_string();
                                        m.av_sync_offset_ms = sync_dec.offset_ms;
                                        m.av_sync_drift_ppm = sync_dec.drift_ppm;
                                    });
                                }
                            }
                        }
                        Err(_) => break,
                    }
                }

                // Final stats flush on teardown
                let rms_dbfs = if total_samples > 0 {
                    let rms = (sum_sq / total_samples as f64).sqrt();
                    if rms > 1e-9 {
                        (20.0 * rms.log10()) as f32
                    } else {
                        -120.0
                    }
                } else {
                    -120.0
                };
                let (lat_avg, lat_p95) = compute_lat_stats(&latencies_ms);
                let out_stats = slot_r
                    .read()
                    .ok()
                    .and_then(|g| g.clone())
                    .map(|o| o.stats());
                let sync_dec = sync_r.decision();
                metrics_r.update(|m| {
                    m.pcm_frames_decoded = pcm_frames;
                    m.drift_trims = drift_trims;
                    m.peak_abs = peak_abs;
                    m.rms_dbfs = rms_dbfs;
                    m.clipping_samples = clipping;
                    m.pipeline_latency_ms_avg = lat_avg;
                    m.pipeline_latency_ms_p95 = lat_p95;
                    m.av_sync_state = sync_dec.state.as_str().to_string();
                    m.av_sync_offset_ms = sync_dec.offset_ms;
                    m.av_sync_drift_ppm = sync_dec.drift_ppm;
                    if let Some(st) = out_stats {
                        m.occupancy_ms = st.occupancy_ms;
                        m.underruns = st.underruns;
                        m.overruns = st.overruns;
                    }
                });
                alive_r.store(false, Ordering::Release);
            })
            .ok();

        Ok(Self {
            child,
            stdin: Some(stdin),
            wasapi_slot,
            current_device_pref: ctrl_state.device_name.clone(),
            timing_queue,
            reader_alive,
            stdout_thread,
            stderr_thread,
            mkv_header_sent: false,
            base_rtp_ts: None,
            last_cluster_ms: 0,
            cluster_active: false,
            wasapi_recover_attempts: 0,
            last_wasapi_recover_at: None,
        })
    }

    pub(super) fn push_missing_frame(&mut self) {
        if let Ok(guard) = self.wasapi_slot.read() {
            if let Some(ref out) = *guard {
                let silence = [0.0_f32; 480 * 2];
                out.push_pcm_f32(
                    &silence,
                    COREDEVICE_AUDIO_RATE_HZ,
                    COREDEVICE_AUDIO_CHANNELS as usize,
                );
            }
        }
    }

    pub(super) fn handle_discontinuity(&mut self) {
        if let Ok(guard) = self.wasapi_slot.read() {
            if let Some(ref out) = *guard {
                out.flush();
            }
        }
    }

    pub(super) fn check_and_recover_wasapi(
        &mut self,
        state: &AudioControlState,
        policy: AudioBufferPolicy,
        telemetry: &TelemetryTracker,
        metrics: &CoreDeviceAudioMetricsHandle,
    ) {
        let healthy = self
            .wasapi_slot
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|o| o.is_healthy()))
            .unwrap_or(true);
        if healthy {
            self.wasapi_recover_attempts = 0;
            return;
        }
        let backoff_ms = (250u64 << self.wasapi_recover_attempts.min(4)).min(5_000);
        if let Some(last) = self.last_wasapi_recover_at {
            if last.elapsed() < Duration::from_millis(backoff_ms) {
                return;
            }
        }
        self.last_wasapi_recover_at = Some(Instant::now());
        self.wasapi_recover_attempts = self.wasapi_recover_attempts.saturating_add(1);
        warn!(
            "WASAPI audio endpoint unhealthy/changed (FFmpeg); auto-recovering (attempt #{}, next backoff {}ms)...",
            self.wasapi_recover_attempts, backoff_ms
        );
        match open_wasapi_for_state(state, policy) {
            Ok(new_out) => {
                let st = new_out.stats();
                if let Ok(mut guard) = self.wasapi_slot.write() {
                    *guard = Some(Arc::new(new_out));
                }
                self.wasapi_recover_attempts = 0;
                info!(
                    "WASAPI audio endpoint auto-recovered on '{}'",
                    st.device_name
                );
                let label = format!("AAC-ELD (FFmpeg) -> {}", st.device_name);
                telemetry.set_audio_status(
                    label.clone(),
                    st.sample_rate_hz,
                    st.channels,
                    st.occupancy_ms,
                    st.underruns,
                );
                metrics.update(|m| {
                    m.backend_label = label;
                    m.device_name = st.device_name;
                    m.sample_rate_hz = st.sample_rate_hz;
                    m.channels = st.channels;
                    m.wasapi_reopens = m.wasapi_reopens.saturating_add(1);
                });
            }
            Err(e) => {
                warn!("WASAPI auto-recovery failed: {e}");
                metrics.update(|m| m.last_error = Some(e));
            }
        }
    }

    pub(super) fn set_adaptive_target_ms(&mut self, target_ms: f32) {
        if let Ok(guard) = self.wasapi_slot.read() {
            if let Some(ref out) = *guard {
                out.set_adaptive_target_ms(target_ms);
            }
        }
    }

    pub(super) fn apply_live_controls(
        &mut self,
        state: &AudioControlState,
        policy: AudioBufferPolicy,
        telemetry: &TelemetryTracker,
        metrics: &CoreDeviceAudioMetricsHandle,
    ) {
        if self.current_device_pref != state.device_name {
            info!(
                "Switching CoreDevice audio output device: {:?} -> {:?}",
                self.current_device_pref, state.device_name
            );
            match open_wasapi_for_state(state, policy) {
                Ok(new_out) => {
                    let st = new_out.stats();
                    if let Ok(mut guard) = self.wasapi_slot.write() {
                        *guard = Some(Arc::new(new_out));
                    }
                    self.current_device_pref = state.device_name.clone();
                    let label = format!("AAC-ELD (FFmpeg) -> {}", st.device_name);
                    telemetry.set_audio_status(
                        label.clone(),
                        st.sample_rate_hz,
                        st.channels,
                        st.occupancy_ms,
                        st.underruns,
                    );
                    metrics.update(|m| {
                        m.backend_label = label;
                        m.device_name = st.device_name;
                        m.sample_rate_hz = st.sample_rate_hz;
                        m.channels = st.channels;
                    });
                }
                Err(e) => {
                    warn!("Failed to switch Windows audio device: {e}");
                    metrics.update(|m| m.last_error = Some(e));
                }
            }
            return;
        }

        if let Ok(guard) = self.wasapi_slot.read() {
            if let Some(ref out) = *guard {
                out.set_volume(state.volume.clamp(0.0, 1.0));
                out.set_muted(state.muted);
            }
        }
    }

    pub(super) fn push_packet(&mut self, pkt: &CoreDeviceAudioPacket) -> bool {
        if !self.reader_alive.load(Ordering::Acquire) {
            return false;
        }
        let Some(ref mut stdin) = self.stdin else {
            return false;
        };

        if !self.mkv_header_sent {
            // Drop any stale RTP packets queued during handshake/FFmpeg launch so we never
            // burst hundreds of milliseconds of old audio into the WASAPI ring on startup.
            if pkt.received_at.elapsed() > Duration::from_millis(60) {
                return true;
            }
            let hdr = build_mkv_header(
                COREDEVICE_AUDIO_RATE_HZ,
                COREDEVICE_AUDIO_CHANNELS,
                &COREDEVICE_AAC_ELD_48K_ASC,
            );
            if stdin.write_all(&hdr).is_err() {
                return false;
            }
            self.mkv_header_sent = true;
        }

        let base = *self.base_rtp_ts.get_or_insert(pkt.timestamp);
        let rel_ticks = pkt.timestamp.wrapping_sub(base) as u64;
        let ts_ms = (rel_ticks * 1000 / COREDEVICE_AUDIO_RATE_HZ as u64) as i64;

        if !self.cluster_active
            || (ts_ms - self.last_cluster_ms) >= 1000
            || ts_ms < self.last_cluster_ms
        {
            self.last_cluster_ms = ts_ms.max(0);
            let cluster = build_mkv_cluster_header(self.last_cluster_ms as u64);
            if stdin.write_all(&cluster).is_err() {
                return false;
            }
            self.cluster_active = true;
        }

        let rel_ms = (ts_ms - self.last_cluster_ms).clamp(-32768, 32767) as i16;
        let block = build_mkv_simple_block(1, rel_ms, &pkt.payload);
        if stdin.write_all(&block).is_err() || stdin.flush().is_err() {
            return false;
        }

        if let Ok(mut q) = self.timing_queue.lock() {
            if q.len() >= 64 {
                q.pop_front();
            }
            q.push_back(PacketTimingAnchor {
                received_at: pkt.received_at,
                ntp_media_time_us: pkt.ntp_media_time_us,
            });
        }
        true
    }

    pub(super) fn stop(mut self) {
        // Drop stdin first so FFmpeg exits cleanly on EOF
        drop(self.stdin.take());
        // Flush WASAPI ring immediately so no tail sound lingers on stop/hot-swap
        if let Ok(guard) = self.wasapi_slot.read() {
            if let Some(ref out) = *guard {
                out.flush();
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(t) = self.stdout_thread.take() {
            let _ = t.join();
        }
        if let Some(t) = self.stderr_thread.take() {
            let _ = t.join();
        }
        if let Ok(mut guard) = self.wasapi_slot.write() {
            *guard = None;
        }
    }
}
