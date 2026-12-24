use super::engine::{compute_lat_stats, open_wasapi_for_state};
use super::{AudioBufferPolicy, CoreDeviceAudioMetricsHandle};
use crate::audio::AudioOutput;
use crate::libavcodec_eld::LibavcodecEldDecoder;
use crate::poc_audio::{
    COREDEVICE_AAC_ELD_48K_ASC, COREDEVICE_AUDIO_CHANNELS, COREDEVICE_AUDIO_RATE_HZ,
};
use mirra_core::{
    AudioControlState, AvSyncTracker, ClockAnchor, CoreDeviceAudioPacket, TelemetryTracker,
    TimestampProvenance,
};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// Direct in-process FFmpeg LGPL `libavcodec` AAC-ELD -> lock-free WASAPI pipeline
/// (ZERO Matroska muxer, ZERO external `ffmpeg.exe` subprocess).
pub(super) struct DirectLibavcodecPipeline {
    decoder: LibavcodecEldDecoder,
    wasapi: AudioOutput,
    current_device_pref: Option<String>,
    policy: AudioBufferPolicy,
    av_sync: AvSyncTracker,
    session_epoch: u64,
    telemetry: TelemetryTracker,
    metrics: CoreDeviceAudioMetricsHandle,
    pcm_buf: Vec<f32>,
    plc_scratch: Vec<f32>,
    last_tail_sample: [f32; 8],
    plc_active: bool,
    latencies_ms: VecDeque<f32>,
    sum_sq: f64,
    total_samples: u64,
    peak_abs: f32,
    clipping: u64,
    pcm_frames: u64,
    drift_trims: u64,
    plc_frames: u64,
    decode_errors: u64,
    consecutive_decode_errors: u32,
    wasapi_reopens: u64,
    high_occ_streak: u32,
    chunks_seen: u64,
    started_stream: bool,
    wasapi_recover_attempts: u32,
    last_wasapi_recover_at: Option<Instant>,
}

impl DirectLibavcodecPipeline {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start(
        ctrl_state: &AudioControlState,
        policy: AudioBufferPolicy,
        av_sync: AvSyncTracker,
        session_epoch: u64,
        telemetry: TelemetryTracker,
        metrics: CoreDeviceAudioMetricsHandle,
    ) -> std::result::Result<Self, String> {
        let decoder = LibavcodecEldDecoder::open(
            &COREDEVICE_AAC_ELD_48K_ASC,
            COREDEVICE_AUDIO_RATE_HZ,
            COREDEVICE_AUDIO_CHANNELS,
        )
        .map_err(|e| e.to_string())?;
        let wasapi = open_wasapi_for_state(ctrl_state, policy)?;
        let st = wasapi.stats();
        let backend_label = format!(
            "AAC-ELD ({}) -> {}",
            decoder.mode().short_label(),
            st.device_name
        );
        info!(
            "Experimental direct in-process AAC-ELD pipeline active: {} (zero Matroska, zero subprocess)",
            backend_label
        );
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

        Ok(Self {
            decoder,
            wasapi,
            current_device_pref: ctrl_state.device_name.clone(),
            policy,
            av_sync,
            session_epoch,
            telemetry,
            metrics,
            pcm_buf: Vec::with_capacity(2048),
            plc_scratch: Vec::with_capacity(960),
            last_tail_sample: [0.0; 8],
            plc_active: false,
            latencies_ms: VecDeque::with_capacity(256),
            sum_sq: 0.0,
            total_samples: 0,
            peak_abs: 0.0,
            clipping: 0,
            pcm_frames: 0,
            drift_trims: 0,
            plc_frames: 0,
            decode_errors: 0,
            consecutive_decode_errors: 0,
            wasapi_reopens: 0,
            high_occ_streak: 0,
            chunks_seen: 0,
            started_stream: false,
            wasapi_recover_attempts: 0,
            last_wasapi_recover_at: None,
        })
    }

    /// Automatically reopens WASAPI if the output endpoint was unplugged, invalidated, or the
    /// Windows default output device changed. Uses bounded exponential backoff (up to 5s) with
    /// NO permanent retry cap so Bluetooth/USB DAC reconnects after >6s always recover.
    pub(super) fn check_and_recover_wasapi(&mut self, state: &AudioControlState) {
        if self.wasapi.is_healthy() {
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
            "WASAPI audio endpoint unhealthy/changed (direct libavcodec); auto-recovering (attempt #{}, next backoff {}ms)...",
            self.wasapi_recover_attempts, backoff_ms
        );
        match open_wasapi_for_state(state, self.policy) {
            Ok(new_out) => {
                let st = new_out.stats();
                self.wasapi = new_out;
                self.wasapi_recover_attempts = 0;
                self.wasapi_reopens = self.wasapi_reopens.saturating_add(1);
                info!(
                    "WASAPI audio endpoint auto-recovered on '{}'",
                    st.device_name
                );
                self.flush_metrics(&st);
            }
            Err(e) => {
                warn!("WASAPI auto-recovery failed: {e}");
                self.metrics.update(|m| m.last_error = Some(e));
            }
        }
    }

    /// Flushes AAC-ELD MDCT state and WASAPI ring cleanly after a large RTP discontinuity.
    pub(super) fn handle_discontinuity(&mut self) {
        self.decoder.flush();
        self.wasapi.flush();
        self.last_tail_sample = [0.0; 8];
        self.plc_active = false;
        self.consecutive_decode_errors = 0;
    }

    /// Conceals a confirmed missing 10ms RTP packet with a zero-allocation, step-free exponential
    /// decay starting directly from `last_tail_sample` (eliminating boundary clicks).
    pub(super) fn push_missing_frame(&mut self) {
        let ch = (COREDEVICE_AUDIO_CHANNELS as usize).clamp(1, 8);
        let frames = 480usize;
        let total = frames * ch;
        self.plc_scratch.clear();
        self.plc_scratch.resize(total, 0.0);
        // Smooth exponential decay from last emitted sample per channel (~3 ms time constant)
        let decay = (-1.0_f32 / (0.003 * COREDEVICE_AUDIO_RATE_HZ as f32)).exp();
        for f in 0..frames {
            for c in 0..ch {
                let next = self.last_tail_sample[c] * decay;
                let clean = if next.is_finite() && next.abs() >= 1e-5 {
                    next
                } else {
                    0.0
                };
                self.last_tail_sample[c] = clean;
                self.plc_scratch[f * ch + c] = clean;
            }
        }
        self.plc_active = true;
        self.plc_frames = self.plc_frames.saturating_add(1);
        self.wasapi
            .push_pcm_f32(&self.plc_scratch, COREDEVICE_AUDIO_RATE_HZ, ch);
    }

    pub(super) fn set_adaptive_target_ms(&mut self, target_ms: f32) {
        self.policy.target_buffer_ms = target_ms;
        // Keep emergency trim threshold dynamically above adaptive target so HQ/Wi-Fi cushions
        // never prematurely trigger hard trims.
        let max_buf = self.policy.max_buffer_ms as f32;
        self.policy.drift_trim_threshold_ms =
            (target_ms * 1.9).clamp(90.0, (max_buf - 25.0).max(95.0));
        self.wasapi.set_adaptive_target_ms(target_ms);
    }

    pub(super) fn apply_live_controls(&mut self, state: &AudioControlState) {
        if self.current_device_pref != state.device_name {
            info!(
                "Switching CoreDevice audio output device (direct libavcodec): {:?} -> {:?}",
                self.current_device_pref, state.device_name
            );
            match open_wasapi_for_state(state, self.policy) {
                Ok(new_out) => {
                    let st = new_out.stats();
                    self.wasapi = new_out;
                    self.current_device_pref = state.device_name.clone();
                    let label = format!(
                        "AAC-ELD ({}) -> {}",
                        self.decoder.mode().short_label(),
                        st.device_name
                    );
                    self.telemetry.set_audio_status(
                        label.clone(),
                        st.sample_rate_hz,
                        st.channels,
                        st.occupancy_ms,
                        st.underruns,
                    );
                    self.metrics.update(|m| {
                        m.backend_label = label;
                        m.device_name = st.device_name;
                        m.sample_rate_hz = st.sample_rate_hz;
                        m.channels = st.channels;
                    });
                }
                Err(e) => {
                    warn!("Failed to switch Windows audio device: {e}");
                    self.metrics.update(|m| m.last_error = Some(e));
                }
            }
            return;
        }
        self.wasapi.set_volume(state.volume.clamp(0.0, 1.0));
        self.wasapi.set_muted(state.muted);
    }

    pub(super) fn push_packet(&mut self, pkt: &CoreDeviceAudioPacket) -> bool {
        if !self.started_stream {
            if pkt.received_at.elapsed() > Duration::from_millis(60) {
                return true;
            }
            self.started_stream = true;
        }

        let (sr, ch) = match self.decoder.decode_au_f32(&pkt.payload, &mut self.pcm_buf) {
            Ok(v) => {
                self.consecutive_decode_errors = 0;
                v
            }
            Err(e) => {
                self.decode_errors = self.decode_errors.saturating_add(1);
                self.consecutive_decode_errors = self.consecutive_decode_errors.saturating_add(1);
                if self.decode_errors <= 5 || self.decode_errors.is_multiple_of(50) {
                    warn!(
                        "Direct libavcodec AAC-ELD frame decode error #{}: {e}",
                        self.decode_errors
                    );
                }
                if self.consecutive_decode_errors >= 5 {
                    self.decoder.flush();
                    self.consecutive_decode_errors = 0;
                }
                self.metrics.update(|m| m.last_error = Some(e.to_string()));
                self.push_missing_frame();
                return true;
            }
        };
        if self.pcm_buf.is_empty() || ch == 0 {
            return true;
        }

        let mut chunk_peak = 0.0_f32;
        for s in &mut self.pcm_buf {
            if !s.is_finite() {
                *s = 0.0;
            }
            let a = s.abs();
            if a > chunk_peak {
                chunk_peak = a;
            }
            if a > self.peak_abs {
                self.peak_abs = a;
            }
            if a >= 0.999 {
                self.clipping += 1;
            }
            self.sum_sq += (*s as f64) * (*s as f64);
            self.total_samples += 1;
        }
        let ch_usize = (ch as usize).clamp(1, 8);
        // Smooth 2 ms crossfade when resuming real audio right after a PLC concealment frame
        // so missing-packet recovery never introduces a waveform step crackle!
        if self.plc_active {
            self.plc_active = false;
            let total_frames = self.pcm_buf.len() / ch_usize;
            let fade_frames = ((sr as usize) / 500).clamp(16, 128).min(total_frames);
            for f in 0..fade_frames {
                let alpha = (f as f32 + 1.0) / fade_frames as f32;
                let inv = 1.0 - alpha;
                for c in 0..ch_usize {
                    let idx = f * ch_usize + c;
                    self.pcm_buf[idx] = self.last_tail_sample[c] * inv + self.pcm_buf[idx] * alpha;
                }
            }
        }
        if self.pcm_buf.len() >= ch_usize {
            let tail = self.pcm_buf.len() - ch_usize;
            self.last_tail_sample[..ch_usize].copy_from_slice(&self.pcm_buf[tail..tail + ch_usize]);
        }
        self.pcm_frames += (self.pcm_buf.len() / ch as usize) as u64;

        let lat_ms = pkt.received_at.elapsed().as_secs_f32() * 1000.0;
        if self.latencies_ms.len() >= 256 {
            self.latencies_ms.pop_front();
        }
        self.latencies_ms.push_back(lat_ms);

        let pre_stats = self.wasapi.stats();
        // Smooth PI drift compensation inside `AudioOutput::push_pcm_f32` handles steady-state
        // clock drift with zero hard drops; only trigger emergency ceiling trim under extreme bursts.
        let mut trimmed = false;
        if pre_stats.occupancy_ms > self.policy.drift_trim_threshold_ms {
            self.high_occ_streak = self.high_occ_streak.saturating_add(1);
            if self.high_occ_streak >= 10 && (chunk_peak < 0.02 || self.high_occ_streak >= 30) {
                self.drift_trims += 1;
                self.high_occ_streak = 0;
                trimmed = true;
            }
        } else {
            self.high_occ_streak = 0;
        }

        if !trimmed {
            self.wasapi.push_pcm_f32(&self.pcm_buf, sr, ch as usize);
        } else if chunk_peak >= 0.02 {
            // Micro-crossfade splice (2 ms fade-out from last tail to silence) so emergency
            // ceiling trim doesn't create an audible waveform step click.
            let fade_frames = ((sr as usize) / 500).clamp(16, 128);
            self.plc_scratch.clear();
            self.plc_scratch.resize(fade_frames * ch_usize, 0.0);
            for f in 0..fade_frames {
                let gain = 1.0 - (f as f32 / fade_frames as f32);
                for c in 0..ch_usize {
                    self.plc_scratch[f * ch_usize + c] = self.last_tail_sample[c] * gain;
                }
            }
            self.last_tail_sample = [0.0; 8];
            self.wasapi.push_pcm_f32(&self.plc_scratch, sr, ch_usize);
        }

        let st = self.wasapi.stats();
        if let Some(a_ntp_us) = pkt.ntp_media_time_us {
            let playback_host_us = self
                .av_sync
                .now_host_time_us()
                .saturating_add((st.occupancy_ms * 1000.0) as i64);
            let dec = self.av_sync.update_audio(ClockAnchor {
                epoch: self.session_epoch,
                provenance: TimestampProvenance::SourceTicks {
                    clock_hz: COREDEVICE_AUDIO_RATE_HZ,
                },
                media_time_us: a_ntp_us,
                host_time_us: playback_host_us,
            });
            self.telemetry
                .set_av_sync_full(dec.state.as_str(), dec.offset_ms, Some(dec.drift_ppm));
        }

        self.chunks_seen += 1;
        if self.chunks_seen.is_multiple_of(20) {
            self.flush_metrics(&st);
        }
        true
    }

    fn flush_metrics(&self, st: &crate::audio::AudioStats) {
        let rms_dbfs = if self.total_samples > 0 {
            let rms = (self.sum_sq / self.total_samples as f64).sqrt();
            if rms > 1e-9 {
                (20.0 * rms.log10()) as f32
            } else {
                -120.0
            }
        } else {
            -120.0
        };
        let (lat_avg, lat_p95) = compute_lat_stats(&self.latencies_ms);
        let sync_dec = self.av_sync.decision();
        let label = format!(
            "AAC-ELD ({}) -> {}",
            self.decoder.mode().short_label(),
            st.device_name
        );
        self.telemetry.set_audio_status(
            label.clone(),
            st.sample_rate_hz,
            st.channels,
            st.occupancy_ms,
            st.underruns,
        );
        self.telemetry.set_audio_overruns(st.overruns);
        self.metrics.update(|m| {
            m.backend_label = label;
            m.device_name = st.device_name.clone();
            m.sample_rate_hz = st.sample_rate_hz;
            m.channels = st.channels;
            m.pcm_frames_decoded = self.pcm_frames;
            m.drift_trims = self.drift_trims;
            m.peak_abs = self.peak_abs;
            m.rms_dbfs = rms_dbfs;
            m.clipping_samples = self.clipping;
            m.occupancy_ms = st.occupancy_ms;
            m.underruns = st.underruns;
            m.overruns = st.overruns;
            m.pipeline_latency_ms_avg = lat_avg;
            m.pipeline_latency_ms_p95 = lat_p95;
            m.av_sync_state = sync_dec.state.as_str().to_string();
            m.av_sync_offset_ms = sync_dec.offset_ms;
            m.av_sync_drift_ppm = sync_dec.drift_ppm;
            m.drift_rate_ppm = self.wasapi.drift_rate_ppm();
            m.plc_frames_inserted = self.plc_frames;
            m.decode_errors = self.decode_errors;
            m.wasapi_reopens = self.wasapi_reopens;
            m.reprime_events = self.wasapi.reprime_events();
        });
    }

    pub(super) fn stop(self) {
        let st = self.wasapi.stats();
        self.flush_metrics(&st);
        self.wasapi.flush();
    }
}
