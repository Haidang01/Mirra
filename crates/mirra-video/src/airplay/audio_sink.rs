use crate::audio::{AudioOutput, AudioOutputConfig};
use crate::coredevice_audio::{
    build_mkv_cluster_header, build_mkv_header, build_mkv_simple_block, discover_ffmpeg_binary,
};
use crate::libavcodec_eld::{is_experimental_libavcodec_available, LibavcodecEldDecoder};
use mirra_core::{AudioControlState, LiveAudioController, TelemetryTracker};
use shairplay::{AudioCodec, AudioFormat, AudioHandler, AudioSession};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tracing::{debug, info, warn};

#[derive(Default)]
pub(super) struct SilentAudioHandler {
    pub(super) lookups: watch::Sender<Option<Instant>>,
}

impl AudioHandler for SilentAudioHandler {
    fn audio_init(&self, _format: AudioFormat) -> Box<dyn AudioSession> {
        Box::new(SilentAudioSession)
    }

    fn on_lookup(&self) {
        self.lookups.send_replace(Some(Instant::now()));
    }
}

struct SilentAudioSession;

impl AudioSession for SilentAudioSession {
    fn audio_process(&mut self, _samples: &[f32]) {}
}

/// Builds the 4-byte MPEG-4 AudioSpecificConfig (`ASC`) for AirPlay ER AAC-ELD (AOT 39,
/// 480 samples/frame, no SBR): e.g. `[0xF8, 0xE8, 0x50, 0x00]` for 44.1 kHz stereo.
pub fn airplay_aac_eld_asc(sample_rate_hz: u32, channels: u8) -> [u8; 4] {
    let sf_idx: u8 = match sample_rate_hz {
        96_000 => 0,
        88_200 => 1,
        64_000 => 2,
        48_000 => 3,
        44_100 => 4,
        32_000 => 5,
        24_000 => 6,
        22_050 => 7,
        16_000 => 8,
        _ => 4,
    };
    let ch = channels.clamp(1, 2);
    [
        0xF8,
        0xE0 | ((sf_idx & 0x0F) << 1),
        ((ch & 0x07) << 5) | 0x10,
        0x00,
    ]
}

fn airplay_db_to_linear(db: f32) -> f32 {
    if db <= -140.0 {
        0.0
    } else {
        10.0_f32.powf(db.clamp(-60.0, 0.0) / 20.0)
    }
}

pub(super) struct MirraAirPlayAudioHandler {
    pub(super) telemetry: Option<TelemetryTracker>,
    pub(super) audio_ctrl: LiveAudioController,
    pub(super) airplay_gain_bits: Arc<AtomicU32>,
    pub(super) lookups: watch::Sender<Option<Instant>>,
}

impl AudioHandler for MirraAirPlayAudioHandler {
    fn audio_init(&self, format: AudioFormat) -> Box<dyn AudioSession> {
        let state = self.audio_ctrl.snapshot();
        info!(
            "AirPlay audio session started ({}Hz, {}ch, {}bit {:?}, enabled={}, muted={}, vol={:.0}%, device={:?})",
            format.sample_rate,
            format.channels,
            format.bits,
            format.codec,
            state.enabled,
            state.muted,
            state.volume * 100.0,
            state.device_name
        );

        let mut sink = AirPlayPcmSink {
            output: None,
            active_device: state.device_name.clone(),
            ctrl_rx: self.audio_ctrl.subscribe(),
            airplay_gain_bits: Arc::clone(&self.airplay_gain_bits),
            src_rate: format.sample_rate,
            src_channels: format.channels as usize,
            telemetry: self.telemetry.clone(),
            packets: 0,
            logged_first_packet: false,
            logged_first_audible: false,
            last_recover_at: None,
        };
        sink.apply_control_state(&state);
        let shared_sink = Arc::new(Mutex::new(sink));

        let eld_decoder = if format.codec == AudioCodec::AacEld {
            open_airplay_eld_decoder(
                format.sample_rate,
                format.channels,
                Arc::clone(&shared_sink),
            )
        } else {
            None
        };

        Box::new(MirraAirPlayAudioSession {
            sink: shared_sink,
            eld_decoder: Mutex::new(eld_decoder),
            raw_packets: 0,
        })
    }

    fn on_volume(&self, volume_db: f32) {
        let gain = airplay_db_to_linear(volume_db);
        self.airplay_gain_bits
            .store(gain.to_bits(), Ordering::Relaxed);
        debug!("AirPlay sender volume updated: {volume_db:.1} dB (gain={gain:.3})");
    }

    fn on_lookup(&self) {
        self.lookups.send_replace(Some(Instant::now()));
    }

    fn on_client_connected(&self, addr: &str) {
        info!("AirPlay client connected: {addr}");
    }

    fn on_client_disconnected(&self, addr: &str) {
        info!("AirPlay client disconnected: {addr}");
    }

    fn on_error(&self, error: &shairplay::ShairplayError) {
        warn!("AirPlay protocol/audio warning: {error}");
    }
}

struct AirPlayPcmSink {
    output: Option<AudioOutput>,
    active_device: Option<String>,
    ctrl_rx: watch::Receiver<AudioControlState>,
    pub(super) airplay_gain_bits: Arc<AtomicU32>,
    src_rate: u32,
    src_channels: usize,
    pub(super) telemetry: Option<TelemetryTracker>,
    packets: u64,
    logged_first_packet: bool,
    logged_first_audible: bool,
    last_recover_at: Option<Instant>,
}

impl AirPlayPcmSink {
    fn open_output(&mut self, device_name: Option<String>) {
        // AirPlay streams over Wi-Fi (often 44.1 kHz -> 48 kHz WASAPI): give 70ms burst-safe
        // pre-roll/target with strict full-preroll recovery to eliminate Wi-Fi crackle.
        let cfg = AudioOutputConfig {
            device_name: device_name.clone(),
            max_buffer_ms: 240,
            preroll_ms: 70,
            target_buffer_ms: Some(70.0),
            strict_full_reprime: true,
        };
        match AudioOutput::open_with_config(cfg) {
            Ok(output) => {
                if let Some(tel) = &self.telemetry {
                    let st = output.stats();
                    tel.set_audio_status(
                        st.backend,
                        st.sample_rate_hz,
                        st.channels,
                        st.occupancy_ms,
                        st.underruns,
                    );
                }
                self.active_device = device_name;
                self.output = Some(output);
            }
            Err(e) => {
                warn!("AirPlay audio output unavailable ({e}); continuing video-only cleanly");
                if let Some(tel) = &self.telemetry {
                    tel.set_audio_status("degraded_video_only", 0, 0, 0.0, 0);
                }
                self.output = None;
            }
        }
    }

    fn apply_control_state(&mut self, state: &AudioControlState) {
        if !state.enabled {
            if self.output.take().is_some() {
                info!("AirPlay PC audio output paused (disabled by user)");
            }
            if let Some(tel) = &self.telemetry {
                tel.set_audio_status("disabled", 0, 0, 0.0, 0);
            }
            return;
        }

        if self.output.is_none() || self.active_device != state.device_name {
            self.output = None;
            self.open_output(state.device_name.clone());
        }

        if let Some(ref out) = self.output {
            if !out.is_healthy()
                && self
                    .last_recover_at
                    .map(|t| t.elapsed() >= Duration::from_millis(500))
                    .unwrap_or(true)
            {
                self.last_recover_at = Some(Instant::now());
                let state = self.ctrl_rx.borrow().clone();
                warn!("AirPlay WASAPI endpoint invalidated; auto-reopening audio device...");
                self.output = None;
                self.open_output(state.device_name.clone());
                if let Some(new_out) = &self.output {
                    let ap_gain = f32::from_bits(self.airplay_gain_bits.load(Ordering::Relaxed));
                    new_out.set_muted(state.muted);
                    new_out.set_volume((state.volume * ap_gain).clamp(0.0, 1.0));
                }
            }
        }

        if let Some(out) = &self.output {
            let ap_gain = f32::from_bits(self.airplay_gain_bits.load(Ordering::Relaxed));
            out.set_muted(state.muted);
            out.set_volume((state.volume * ap_gain).clamp(0.0, 1.0));
        }
    }

    fn push_pcm(&mut self, samples: &[f32], rate_hz: u32, channels: usize) {
        if self.ctrl_rx.has_changed().unwrap_or(false) {
            let state = self.ctrl_rx.borrow_and_update().clone();
            self.apply_control_state(&state);
        } else if let Some(out) = &self.output {
            let state = self.ctrl_rx.borrow();
            let ap_gain = f32::from_bits(self.airplay_gain_bits.load(Ordering::Relaxed));
            out.set_muted(state.muted);
            out.set_volume((state.volume * ap_gain).clamp(0.0, 1.0));
        }

        if !self.logged_first_packet {
            self.logged_first_packet = true;
            let peak = samples.iter().fold(0.0_f32, |acc, &s| acc.max(s.abs()));
            info!(
                "AirPlay first PCM audio packet received ({} samples, {}Hz/{}ch, peak={:.4})",
                samples.len(),
                rate_hz,
                channels,
                peak
            );
        }
        if !self.logged_first_audible {
            let peak = samples.iter().fold(0.0_f32, |acc, &s| acc.max(s.abs()));
            if peak > 0.001 {
                self.logged_first_audible = true;
                info!(
                    "AirPlay non-silent PCM audio confirmed (peak={:.4}, packets={})",
                    peak, self.packets
                );
            }
        }

        if let Some(ref out) = self.output {
            if !out.is_healthy()
                && self
                    .last_recover_at
                    .map(|t| t.elapsed() >= Duration::from_millis(500))
                    .unwrap_or(true)
            {
                self.last_recover_at = Some(Instant::now());
                let state = self.ctrl_rx.borrow().clone();
                warn!("AirPlay WASAPI endpoint invalidated; auto-reopening audio device...");
                self.output = None;
                self.open_output(state.device_name.clone());
                if let Some(new_out) = &self.output {
                    let ap_gain = f32::from_bits(self.airplay_gain_bits.load(Ordering::Relaxed));
                    new_out.set_muted(state.muted);
                    new_out.set_volume((state.volume * ap_gain).clamp(0.0, 1.0));
                }
            }
        }

        if let Some(out) = &self.output {
            out.push_pcm_f32(samples, rate_hz, channels);
            self.packets = self.packets.wrapping_add(1);
            if self.packets.is_multiple_of(64) {
                if let Some(tel) = &self.telemetry {
                    let st = out.stats();
                    tel.set_audio_status(
                        st.backend,
                        st.sample_rate_hz,
                        st.channels,
                        st.occupancy_ms,
                        st.underruns,
                    );
                    tel.set_audio_overruns(st.overruns);
                }
            }
        }
    }

    fn flush(&self) {
        if let Some(out) = &self.output {
            out.flush();
        }
    }
}

enum AirPlayEldDecoder {
    DirectLibavcodec {
        decoder: LibavcodecEldDecoder,
        pcm_buf: Vec<f32>,
    },
    ExternalFfmpeg(AirPlayFfmpegEldPipe),
}

struct AirPlayFfmpegEldPipe {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout_thread: Option<std::thread::JoinHandle<()>>,
    sample_rate_hz: u32,
    channels: u16,
    asc: [u8; 4],
    header_sent: bool,
    frame_index: u64,
    cluster_start_ms: u64,
    cluster_active: bool,
}

impl AirPlayFfmpegEldPipe {
    fn spawn(
        ffmpeg_bin: &Path,
        sample_rate_hz: u32,
        channels: u8,
        asc: [u8; 4],
        sink: Arc<Mutex<AirPlayPcmSink>>,
    ) -> std::result::Result<Self, String> {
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
            &sample_rate_hz.to_string(),
            "-ac",
            &channels.to_string(),
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn FFmpeg for AirPlay AAC-ELD: {e}"))?;
        let stdin = child.stdin.take();
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Missing FFmpeg stdout pipe".to_string())?;

        let ch_usize = channels as usize;
        let chunk_bytes = 480 * ch_usize * 4;
        let stdout_thread = std::thread::Builder::new()
            .name("mirra-airplay-eld-pcm".into())
            .spawn(move || {
                let mut raw = vec![0u8; chunk_bytes];
                let mut pcm = Vec::with_capacity(480 * ch_usize);
                let mut leftover = [0u8; 4];
                let mut leftover_len = 0usize;
                loop {
                    match stdout.read(&mut raw) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            pcm.clear();
                            let mut pos = 0usize;
                            if leftover_len > 0 {
                                let need = 4 - leftover_len;
                                if n < need {
                                    leftover[leftover_len..leftover_len + n]
                                        .copy_from_slice(&raw[..n]);
                                    leftover_len += n;
                                    continue;
                                }
                                leftover[leftover_len..4].copy_from_slice(&raw[..need]);
                                let s = f32::from_le_bytes(leftover);
                                pcm.push(if s.is_finite() {
                                    s.clamp(-1.0, 1.0)
                                } else {
                                    0.0
                                });
                                leftover_len = 0;
                                pos = need;
                            }
                            let rem = n - pos;
                            let valid = (rem / 4) * 4;
                            let (chunks, _) = raw[pos..pos + valid].as_chunks::<4>();
                            for c in chunks {
                                let s = f32::from_le_bytes(*c);
                                pcm.push(if s.is_finite() {
                                    s.clamp(-1.0, 1.0)
                                } else {
                                    0.0
                                });
                            }
                            let tail = rem - valid;
                            if tail > 0 {
                                leftover[..tail].copy_from_slice(&raw[pos + valid..n]);
                                leftover_len = tail;
                            }
                            if !pcm.is_empty() {
                                if let Ok(mut guard) = sink.lock() {
                                    guard.push_pcm(&pcm, sample_rate_hz, ch_usize);
                                }
                            }
                        }
                    }
                }
            })
            .ok();

        Ok(Self {
            child,
            stdin,
            stdout_thread,
            sample_rate_hz,
            channels: channels as u16,
            asc,
            header_sent: false,
            frame_index: 0,
            cluster_start_ms: 0,
            cluster_active: false,
        })
    }

    fn write_au(&mut self, au: &[u8]) {
        let Some(stdin) = self.stdin.as_mut() else {
            return;
        };
        if !self.header_sent {
            let hdr = build_mkv_header(self.sample_rate_hz, self.channels, &self.asc);
            if stdin.write_all(&hdr).is_err() {
                self.stdin = None;
                return;
            }
            self.header_sent = true;
        }
        let ts_ms = (self.frame_index * 480 * 1000) / self.sample_rate_hz.max(1) as u64;
        self.frame_index = self.frame_index.wrapping_add(1);
        if !self.cluster_active || ts_ms.saturating_sub(self.cluster_start_ms) >= 5_000 {
            let cluster = build_mkv_cluster_header(ts_ms);
            if stdin.write_all(&cluster).is_err() {
                self.stdin = None;
                return;
            }
            self.cluster_start_ms = ts_ms;
            self.cluster_active = true;
        }
        let rel = ts_ms.saturating_sub(self.cluster_start_ms).min(30_000) as i16;
        let block = build_mkv_simple_block(1, rel, au);
        if stdin.write_all(&block).is_err() || stdin.flush().is_err() {
            self.stdin = None;
        }
    }
}

impl Drop for AirPlayFfmpegEldPipe {
    fn drop(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(handle) = self.stdout_thread.take() {
            let _ = handle.join();
        }
    }
}

fn open_airplay_eld_decoder(
    sample_rate_hz: u32,
    channels: u8,
    sink: Arc<Mutex<AirPlayPcmSink>>,
) -> Option<AirPlayEldDecoder> {
    let asc = airplay_aac_eld_asc(sample_rate_hz, channels);
    let force_ffmpeg = std::env::var("MIRRA_AUDIO_BACKEND")
        .map(|v| v.trim().eq_ignore_ascii_case("ffmpeg"))
        .unwrap_or(false);

    if !force_ffmpeg && is_experimental_libavcodec_available() {
        match LibavcodecEldDecoder::open(&asc, sample_rate_hz, channels as u16) {
            Ok(decoder) => {
                info!(
                    "AirPlay AAC-ELD decoder active: {} ({}Hz, {}ch, ASC={:02X?})",
                    decoder.mode().short_label(),
                    sample_rate_hz,
                    channels,
                    asc
                );
                return Some(AirPlayEldDecoder::DirectLibavcodec {
                    decoder,
                    pcm_buf: Vec::with_capacity(2048),
                });
            }
            Err(e) => {
                warn!(
                    "AirPlay direct libavcodec AAC-ELD init failed ({e}); falling back to FFmpeg"
                );
            }
        }
    }

    if let Some(ffmpeg_bin) = discover_ffmpeg_binary() {
        match AirPlayFfmpegEldPipe::spawn(&ffmpeg_bin, sample_rate_hz, channels, asc, sink) {
            Ok(pipe) => {
                info!(
                    "AirPlay AAC-ELD decoder active: external FFmpeg '{}' ({}Hz, {}ch, ASC={:02X?})",
                    ffmpeg_bin.display(),
                    sample_rate_hz,
                    channels,
                    asc
                );
                return Some(AirPlayEldDecoder::ExternalFfmpeg(pipe));
            }
            Err(e) => warn!("{e}"),
        }
    } else {
        warn!(
            "AirPlay AAC-ELD audio received ({}Hz, {}ch) but neither libavcodec nor ffmpeg.exe was found; install FFmpeg for AirPlay PC audio",
            sample_rate_hz, channels
        );
    }

    None
}

struct MirraAirPlayAudioSession {
    sink: Arc<Mutex<AirPlayPcmSink>>,
    eld_decoder: Mutex<Option<AirPlayEldDecoder>>,
    raw_packets: u64,
}

impl AudioSession for MirraAirPlayAudioSession {
    fn audio_process(&mut self, samples: &[f32]) {
        if let Ok(mut sink) = self.sink.lock() {
            let rate = sink.src_rate;
            let ch = sink.src_channels;
            sink.push_pcm(samples, rate, ch);
        }
    }

    fn audio_process_raw(&mut self, au: &[u8]) {
        if self.raw_packets == 0 {
            let preview_len = au.len().min(12);
            info!(
                "AirPlay first decrypted AAC-ELD AU received ({} bytes, head={:02X?})",
                au.len(),
                &au[..preview_len]
            );
        }
        self.raw_packets = self.raw_packets.wrapping_add(1);

        let Ok(mut guard) = self.eld_decoder.lock() else {
            return;
        };
        let Some(dec) = guard.as_mut() else {
            return;
        };

        match dec {
            AirPlayEldDecoder::DirectLibavcodec { decoder, pcm_buf } => {
                match decoder.decode_au_f32(au, pcm_buf) {
                    Ok((out_rate, out_ch)) if !pcm_buf.is_empty() => {
                        if let Ok(mut sink) = self.sink.lock() {
                            sink.push_pcm(pcm_buf, out_rate, out_ch as usize);
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        if self.raw_packets <= 5 {
                            warn!(
                                "AirPlay AAC-ELD decode warning on packet #{}: {e}",
                                self.raw_packets
                            );
                        }
                    }
                }
            }
            AirPlayEldDecoder::ExternalFfmpeg(pipe) => {
                pipe.write_au(au);
            }
        }
    }

    fn audio_flush(&mut self) {
        if let Ok(sink) = self.sink.lock() {
            sink.flush();
        }
    }
}
