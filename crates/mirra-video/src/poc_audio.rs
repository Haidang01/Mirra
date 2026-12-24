//! Isolated First-Audible-Sound PoC for CoreDevice PT 101 AAC-ELD (48 kHz, 480 samples/frame).
//!
//! Architecture (strictly isolated PoC — zero new crates, zero license change to Mirra MIT):
//! - Accepts raw CoreDevice RTP audio packets (`CoreDeviceAudioPacket`, PT 101, 1 raw AU per packet).
//! - Wraps raw AUs into a minimal streaming Matroska (EBML) stream with `CodecID = "A_AAC"`,
//!   `SamplingFrequency = 48000`, `Channels = 2`, and `CodecPrivate = [0xF8, 0xE6, 0x50, 0x00]`
//!   (MPEG-4 AudioSpecificConfig: AOT 39 ER AAC-ELD, 48 kHz index 3, 2 channels, `frameLengthFlag=1`
//!   -> 480 samples/frame, matching upstream `Dinip/yard` & `pymobiledevice3` libav adapter).
//! - Pipes the Matroska stream into an out-of-process `ffmpeg` subprocess decoding to `f32le` 48 kHz
//!   stereo PCM (zero linking into `mirra.exe`).
//! - Pushes decoded PCM straight into Mirra's existing lock-free WASAPI Shared [`AudioOutput`]
//!   and collects verifiable PCM signal metrics (peak, RMS dBFS, non-silent chunks, clipping)
//!   plus optional `.wav` / `.mkv` artifact capture for independent inspection.

use crate::audio::{AudioOutput, AudioOutputConfig};
use mirra_core::{CoreDeviceAudioPacket, MirraError, Result, TelemetryTracker};
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, watch};
use tracing::{info, warn};

/// MPEG-4 AudioSpecificConfig for CoreDevice PT 101 AAC-ELD:
/// - 5 bits AOT = 31 (escape), 6 bits AOT_ext = 7 -> AOT 39 (ER AAC-ELD)
/// - 4 bits samplingFrequencyIndex = 3 (48,000 Hz)
/// - 4 bits channelConfiguration = 2 (stereo)
/// - ELDSpecificConfig: `frameLengthFlag = 1` (480 samples/frame), no SBR (`0x50, 0x00`)
pub const COREDEVICE_AAC_ELD_48K_ASC: [u8; 4] = [0xF8, 0xE6, 0x50, 0x00];
pub const COREDEVICE_AUDIO_PT: u8 = 101;
pub const COREDEVICE_AUDIO_RATE_HZ: u32 = 48_000;
pub const COREDEVICE_AUDIO_CHANNELS: u16 = 2;

#[derive(Debug, Clone)]
pub struct PocCoreDeviceAudioConfig {
    /// Path or binary name for out-of-process `ffmpeg` (default: `"ffmpeg"`).
    pub ffmpeg_bin: String,
    /// Optional path to save decoded stereo 48 kHz 16-bit PCM WAV for offline verification.
    pub dump_wav_path: Option<PathBuf>,
    /// Optional path to save the raw Matroska AAC-ELD stream fed to FFmpeg.
    pub dump_mkv_path: Option<PathBuf>,
    /// Volume `0.0..=1.0` applied to WASAPI output (default `0.90` for safe headroom).
    pub volume: f32,
    /// If `true`, skips opening Windows speakers (useful for headless decode-only tests).
    pub decode_only: bool,
}

impl Default for PocCoreDeviceAudioConfig {
    fn default() -> Self {
        Self {
            ffmpeg_bin: "ffmpeg".to_string(),
            dump_wav_path: None,
            dump_mkv_path: None,
            volume: 0.90,
            decode_only: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct PocCoreDeviceAudioStats {
    pub rtp_packets_in: u64,
    pub rtp_pt101_packets: u64,
    pub rtp_active_packets: u64,
    pub rtp_silence_4b_packets: u64,
    pub rtp_seq_gaps: u64,
    pub pcm_frames_decoded: u64,
    pub non_silent_chunks: u64,
    pub peak_abs: f32,
    pub rms_dbfs: f32,
    pub clipping_samples: u64,
    pub wasapi_device: String,
    pub wasapi_sample_rate_hz: u32,
    pub wasapi_channels: u16,
    pub wasapi_underruns: u64,
    pub wasapi_overruns: u64,
    pub ffmpeg_stderr: String,
    pub error: Option<String>,
}

/// Handle returned by [`spawn_poc_coredevice_audio_pipeline`] so callers can await clean shutdown
/// and read final verified PCM/WASAPI proof metrics.
pub struct PocCoreDeviceAudioHandle {
    stats_rx: tokio::sync::oneshot::Receiver<PocCoreDeviceAudioStats>,
}

impl PocCoreDeviceAudioHandle {
    pub async fn finish(self) -> PocCoreDeviceAudioStats {
        self.stats_rx
            .await
            .unwrap_or_else(|_| PocCoreDeviceAudioStats {
                error: Some("PoC audio coordinator task terminated unexpectedly".to_string()),
                ..Default::default()
            })
    }
}

/// Spawns the isolated out-of-process FFmpeg AAC-ELD -> lock-free WASAPI Shared PoC pipeline.
/// Runs completely off the video & HID threads so video/HID latency is never affected.
pub fn spawn_poc_coredevice_audio_pipeline(
    mut audio_rx: mpsc::Receiver<CoreDeviceAudioPacket>,
    mut shutdown_rx: watch::Receiver<bool>,
    telemetry: TelemetryTracker,
    cfg: PocCoreDeviceAudioConfig,
) -> Result<PocCoreDeviceAudioHandle> {
    let wasapi = if cfg.decode_only {
        None
    } else {
        let out = AudioOutput::open_with_config(AudioOutputConfig {
            device_name: None,
            max_buffer_ms: 160,
            preroll_ms: 30,
            target_buffer_ms: Some(30.0),
            strict_full_reprime: false,
        })?;
        out.set_volume(cfg.volume.clamp(0.0, 1.0));
        out.set_muted(false);
        let st = out.stats();
        telemetry.set_audio_status(
            format!("PoC FFmpeg AAC-ELD -> {}", st.device_name),
            st.sample_rate_hz,
            st.channels,
            st.occupancy_ms,
            st.underruns,
        );
        telemetry.set_av_sync("independent_poc", None);
        Some(Arc::new(out))
    };

    let mut cmd = Command::new(&cfg.ffmpeg_bin);
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "warning",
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
        MirraError::Video(format!(
            "Failed to spawn isolated PoC FFmpeg binary '{}': {e} (install via `scoop install ffmpeg`)",
            cfg.ffmpeg_bin
        ))
    })?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| MirraError::Video("FFmpeg stdin pipe unavailable".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| MirraError::Video("FFmpeg stdout pipe unavailable".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| MirraError::Video("FFmpeg stderr pipe unavailable".into()))?;

    let (stats_tx, stats_rx) = tokio::sync::oneshot::channel();
    let shared_stats = Arc::new(Mutex::new(PocCoreDeviceAudioStats::default()));
    let stderr_buf = Arc::new(Mutex::new(String::new()));

    // Background thread draining FFmpeg stderr so the child never blocks on stderr pipe buffer.
    let stderr_buf_clone = Arc::clone(&stderr_buf);
    let stderr_thread = std::thread::Builder::new()
        .name("mirra-poc-ffmpeg-err".to_string())
        .spawn(move || {
            let mut reader = stderr;
            let mut text = String::new();
            let _ = reader.read_to_string(&mut text);
            if !text.trim().is_empty() {
                warn!("PoC FFmpeg stderr: {}", text.trim());
            }
            if let Ok(mut guard) = stderr_buf_clone.lock() {
                *guard = text;
            }
        })
        .ok();

    // Dedicated OS thread reading decoded f32le 48kHz stereo PCM from FFmpeg stdout -> WASAPI.
    let wasapi_reader = wasapi.clone();
    let stats_reader = Arc::clone(&shared_stats);
    let telemetry_reader = telemetry.clone();
    let dump_wav_path = cfg.dump_wav_path.clone();
    let stdout_thread = std::thread::Builder::new()
        .name("mirra-poc-ffmpeg-pcm".to_string())
        .spawn(move || {
            let mut reader = stdout;
            let mut wav_samples: Vec<i16> = Vec::new();
            // 480 stereo f32 frames = 960 floats = 3,840 bytes = exact 10ms cadence!
            let mut raw_buf = [0u8; 3840];
            let mut leftover = Vec::<u8>::with_capacity(8);
            let mut samples = Vec::<f32>::with_capacity(1024);
            let mut sum_sq: f64 = 0.0;
            let mut total_samples: u64 = 0;
            let mut peak_abs: f32 = 0.0;
            let mut clipping_samples: u64 = 0;
            let mut non_silent_chunks: u64 = 0;
            let mut chunks_seen: u64 = 0;

            loop {
                match reader.read(&mut raw_buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        samples.clear();
                        let mut combined_slice_start = 0usize;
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
                                combined_slice_start = need;
                            } else {
                                leftover.extend_from_slice(&raw_buf[..n]);
                                continue;
                            }
                        }

                        let body = &raw_buf[combined_slice_start..n];
                        let (chunks, rem) = body.as_chunks::<4>();
                        for chunk in chunks {
                            let f = f32::from_le_bytes(*chunk);
                            samples.push(if f.is_finite() { f } else { 0.0 });
                        }
                        if !rem.is_empty() {
                            leftover.extend_from_slice(rem);
                        }
                        if samples.is_empty() {
                            continue;
                        }

                        // Measure real PCM signal amplitude (honest verification — never fake silence!)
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
                                clipping_samples += 1;
                            }
                            sum_sq += (s as f64) * (s as f64);
                            total_samples += 1;
                        }
                        if chunk_peak >= 0.002 {
                            non_silent_chunks += 1;
                        }

                        if let Some(ref out) = wasapi_reader {
                            out.push_pcm_f32(
                                &samples,
                                COREDEVICE_AUDIO_RATE_HZ,
                                COREDEVICE_AUDIO_CHANNELS as usize,
                            );
                            chunks_seen += 1;
                            if chunks_seen.is_multiple_of(20) {
                                let st = out.stats();
                                telemetry_reader.set_audio_status(
                                    format!("PoC FFmpeg AAC-ELD -> {}", st.device_name),
                                    st.sample_rate_hz,
                                    st.channels,
                                    st.occupancy_ms,
                                    st.underruns,
                                );
                            }
                        }

                        if dump_wav_path.is_some() {
                            // Cap WAV capture at 60 seconds (~5.76M stereo samples) to stay bounded
                            if wav_samples.len() < 48_000 * 2 * 60 {
                                wav_samples.extend(
                                    samples
                                        .iter()
                                        .map(|&s| (s.clamp(-1.0, 1.0) * 32767.0).round() as i16),
                                );
                            }
                        }
                    }
                    Err(e) => {
                        warn!("PoC FFmpeg stdout read ended: {e}");
                        break;
                    }
                }
            }

            if let Some(ref wav_path) = dump_wav_path {
                if !wav_samples.is_empty() {
                    if let Err(e) = write_pcm16_wav(
                        wav_path,
                        COREDEVICE_AUDIO_RATE_HZ,
                        COREDEVICE_AUDIO_CHANNELS,
                        &wav_samples,
                    ) {
                        warn!("Failed writing PoC WAV dump {}: {e}", wav_path.display());
                    } else {
                        info!(
                            "Saved PoC decoded WAV verification file: {} ({} frames)",
                            wav_path.display(),
                            wav_samples.len() / COREDEVICE_AUDIO_CHANNELS as usize
                        );
                    }
                }
            }

            let rms = if total_samples > 0 {
                (sum_sq / total_samples as f64).sqrt() as f32
            } else {
                0.0
            };
            let rms_dbfs = if rms > 1e-7 {
                20.0 * rms.log10()
            } else {
                -140.0
            };

            if let Ok(mut guard) = stats_reader.lock() {
                guard.pcm_frames_decoded = total_samples / COREDEVICE_AUDIO_CHANNELS as u64;
                guard.non_silent_chunks = non_silent_chunks;
                guard.peak_abs = peak_abs;
                guard.rms_dbfs = rms_dbfs;
                guard.clipping_samples = clipping_samples;
            }
        })
        .ok();

    // Async producer task: consumes CoreDeviceAudioPacket -> writes streaming Matroska into FFmpeg stdin.
    let dump_mkv_path = cfg.dump_mkv_path.clone();
    tokio::spawn(async move {
        let mut mkv_dump = dump_mkv_path
            .as_ref()
            .and_then(|p| File::create(p).ok())
            .map(BufWriter::new);

        let header = build_matroska_aac_eld_header(
            COREDEVICE_AUDIO_RATE_HZ,
            COREDEVICE_AUDIO_CHANNELS,
            &COREDEVICE_AAC_ELD_48K_ASC,
        );
        let mut write_failed = false;
        if let Err(e) = stdin.write_all(&header) {
            warn!("PoC FFmpeg stdin header write failed: {e}");
            write_failed = true;
        }
        if let Some(ref mut f) = mkv_dump {
            let _ = f.write_all(&header);
        }

        let mut base_ts: Option<u32> = None;
        let mut last_seq: Option<u16> = None;
        let mut cluster_start_ms: Option<u64> = None;
        let mut rtp_packets_in: u64 = 0;
        let mut rtp_pt101_packets: u64 = 0;
        let mut rtp_active_packets: u64 = 0;
        let mut rtp_silence_4b_packets: u64 = 0;
        let mut rtp_seq_gaps: u64 = 0;
        let mut pkt_buf = Vec::<u8>::with_capacity(1024);

        if !write_failed {
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    maybe_pkt = audio_rx.recv() => {
                        let Some(pkt) = maybe_pkt else { break };
                        rtp_packets_in += 1;
                        if pkt.payload_type != COREDEVICE_AUDIO_PT {
                            continue;
                        }
                        rtp_pt101_packets += 1;
                        if pkt.payload.len() <= 4 {
                            rtp_silence_4b_packets += 1;
                        } else {
                            rtp_active_packets += 1;
                        }
                        if let Some(prev) = last_seq {
                            let expected = prev.wrapping_add(1);
                            if pkt.sequence_number != expected {
                                rtp_seq_gaps += 1;
                            }
                        }
                        last_seq = Some(pkt.sequence_number);

                        let base = *base_ts.get_or_insert(pkt.timestamp);
                        let delta_ticks = pkt.timestamp.wrapping_sub(base) as u64;
                        // CoreDevice PT 101 clock is 48,000 Hz (480 ticks = 10 ms)
                        let pts_ms = (delta_ticks * 1000) / COREDEVICE_AUDIO_RATE_HZ as u64;

                        pkt_buf.clear();
                        let need_new_cluster = match cluster_start_ms {
                            None => true,
                            Some(start) => pts_ms < start || pts_ms.saturating_sub(start) >= 1000,
                        };
                        let rel_ms = if need_new_cluster {
                            cluster_start_ms = Some(pts_ms);
                            append_matroska_cluster_header(&mut pkt_buf, pts_ms);
                            0i16
                        } else {
                            let start = cluster_start_ms.unwrap_or(pts_ms);
                            (pts_ms.saturating_sub(start)).min(i16::MAX as u64) as i16
                        };

                        append_matroska_simple_block(&mut pkt_buf, 1, rel_ms, &pkt.payload);
                        if let Err(e) = stdin.write_all(&pkt_buf) {
                            warn!("PoC FFmpeg stdin write ended: {e}");
                            break;
                        }
                        let _ = stdin.flush();
                        if let Some(ref mut f) = mkv_dump {
                            let _ = f.write_all(&pkt_buf);
                        }
                    }
                }
            }
        }

        let _ = stdin.flush();
        drop(stdin);
        if let Some(mut f) = mkv_dump {
            let _ = f.flush();
        }

        // Give FFmpeg up to 600ms to flush remaining decoded PCM before clean teardown.
        let _ = tokio::task::spawn_blocking(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(600);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
            }
            if let Some(h) = stdout_thread {
                let _ = h.join();
            }
            if let Some(h) = stderr_thread {
                let _ = h.join();
            }
        })
        .await;

        let wasapi_snap = wasapi.as_ref().map(|w| w.stats());
        drop(wasapi);

        let mut final_stats = shared_stats.lock().map(|g| g.clone()).unwrap_or_default();
        final_stats.rtp_packets_in = rtp_packets_in;
        final_stats.rtp_pt101_packets = rtp_pt101_packets;
        final_stats.rtp_active_packets = rtp_active_packets;
        final_stats.rtp_silence_4b_packets = rtp_silence_4b_packets;
        final_stats.rtp_seq_gaps = rtp_seq_gaps;
        if let Some(st) = wasapi_snap {
            final_stats.wasapi_device = st.device_name;
            final_stats.wasapi_sample_rate_hz = st.sample_rate_hz;
            final_stats.wasapi_channels = st.channels;
            final_stats.wasapi_underruns = st.underruns;
            final_stats.wasapi_overruns = st.overruns;
        }
        if let Ok(guard) = stderr_buf.lock() {
            final_stats.ffmpeg_stderr = guard.clone();
        }
        let _ = stats_tx.send(final_stats);
    });

    Ok(PocCoreDeviceAudioHandle { stats_rx })
}

// =============================================================================
// Minimal Streaming Matroska (EBML / RFC 9559) Muxer for Raw AAC-ELD AUs
// =============================================================================

fn push_vint_size(out: &mut Vec<u8>, size: usize) {
    if size < 0x7F {
        out.push(0x80 | (size as u8));
    } else if size < 0x3FFF {
        let v = (size as u16) | 0x4000;
        out.extend_from_slice(&v.to_be_bytes());
    } else if size < 0x1F_FFFF {
        let v = (size as u32) | 0x20_0000;
        out.extend_from_slice(&v.to_be_bytes()[1..4]);
    } else {
        let v = (size as u32) | 0x1000_0000;
        out.extend_from_slice(&v.to_be_bytes());
    }
}

fn push_ebml_elem(out: &mut Vec<u8>, id: &[u8], payload: &[u8]) {
    out.extend_from_slice(id);
    push_vint_size(out, payload.len());
    out.extend_from_slice(payload);
}

fn push_ebml_uint(out: &mut Vec<u8>, id: &[u8], val: u64) {
    let bytes = val.to_be_bytes();
    let first_non_zero = bytes.iter().position(|&b| b != 0).unwrap_or(7);
    push_ebml_elem(out, id, &bytes[first_non_zero..]);
}

fn push_ebml_f32(out: &mut Vec<u8>, id: &[u8], val: f32) {
    push_ebml_elem(out, id, &val.to_be_bytes());
}

/// Builds a standards-compliant streaming Matroska header declaring 1 Audio track (`A_AAC`)
/// with the exact 4-byte `AudioSpecificConfig` `CodecPrivate`.
pub fn build_matroska_aac_eld_header(sample_rate_hz: u32, channels: u16, asc: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);

    // 1. EBML Header (ID 0x1A45DFA3)
    let mut ebml = Vec::new();
    push_ebml_uint(&mut ebml, &[0x42, 0x86], 1); // EBMLVersion
    push_ebml_uint(&mut ebml, &[0x42, 0xF7], 1); // EBMLReadVersion
    push_ebml_uint(&mut ebml, &[0x42, 0xF2], 4); // EBMLMaxIDLength
    push_ebml_uint(&mut ebml, &[0x42, 0xF3], 8); // EBMLMaxSizeLength
    push_ebml_elem(&mut ebml, &[0x42, 0x82], b"matroska"); // DocType
    push_ebml_uint(&mut ebml, &[0x42, 0x87], 4); // DocTypeVersion
    push_ebml_uint(&mut ebml, &[0x42, 0x85], 2); // DocTypeReadVersion
    push_ebml_elem(&mut out, &[0x1A, 0x45, 0xDF, 0xA3], &ebml);

    // 2. Segment (ID 0x18538067) with unknown/streaming size (0x01FFFFFFFFFFFFFF)
    out.extend_from_slice(&[0x18, 0x53, 0x80, 0x67]);
    out.extend_from_slice(&[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);

    // 3. Segment Info (ID 0x1549A966): TimestampScale = 1_000_000 ns (1 ms per tick)
    let mut info = Vec::new();
    push_ebml_uint(&mut info, &[0x2A, 0xD7, 0xB1], 1_000_000);
    push_ebml_elem(&mut info, &[0x4D, 0x80], b"Mirra-PoC"); // MuxingApp
    push_ebml_elem(&mut info, &[0x57, 0x41], b"Mirra-PoC"); // WritingApp
    push_ebml_elem(&mut out, &[0x15, 0x49, 0xA9, 0x66], &info);

    // 4. Tracks (ID 0x1654AE6B) -> TrackEntry (0xAE)
    let mut audio_settings = Vec::new();
    push_ebml_f32(&mut audio_settings, &[0xB5], sample_rate_hz as f32); // SamplingFrequency
    push_ebml_uint(&mut audio_settings, &[0x9F], channels as u64); // Channels

    let mut track_entry = Vec::new();
    push_ebml_uint(&mut track_entry, &[0xD7], 1); // TrackNumber = 1
    push_ebml_uint(&mut track_entry, &[0x73, 0xC5], 1); // TrackUID = 1
    push_ebml_uint(&mut track_entry, &[0x83], 2); // TrackType = 2 (Audio)
    push_ebml_elem(&mut track_entry, &[0x86], b"A_AAC"); // CodecID
    push_ebml_elem(&mut track_entry, &[0x63, 0xA2], asc); // CodecPrivate (ASC)
    push_ebml_elem(&mut track_entry, &[0xE1], &audio_settings); // Audio

    let mut tracks = Vec::new();
    push_ebml_elem(&mut tracks, &[0xAE], &track_entry);
    push_ebml_elem(&mut out, &[0x16, 0x54, 0xAE, 0x6B], &tracks);

    out
}

/// Starts a new streaming Matroska Cluster (unknown size) anchored at `cluster_pts_ms`.
pub fn append_matroska_cluster_header(out: &mut Vec<u8>, cluster_pts_ms: u64) {
    // Cluster ID 0x1F43B675 + unknown size (0x01FFFFFFFFFFFFFF)
    out.extend_from_slice(&[0x1F, 0x43, 0xB6, 0x75]);
    out.extend_from_slice(&[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    // Timestamp ID 0xE7
    push_ebml_uint(out, &[0xE7], cluster_pts_ms);
}

/// Appends one Matroska SimpleBlock (ID 0xA3) carrying a single raw AAC-ELD AU payload.
pub fn append_matroska_simple_block(
    out: &mut Vec<u8>,
    track_num: u8,
    rel_pts_ms: i16,
    payload: &[u8],
) {
    // TrackNumber VINT (1..126 -> 0x80 | track_num) + i16 BE timestamp + flags (0x80 keyframe)
    let block_len = 4 + payload.len();
    out.push(0xA3);
    push_vint_size(out, block_len);
    out.push(0x80 | (track_num & 0x7F));
    out.extend_from_slice(&rel_pts_ms.to_be_bytes());
    out.push(0x80); // keyframe, no lacing
    out.extend_from_slice(payload);
}

fn write_pcm16_wav(
    path: &std::path::Path,
    sample_rate: u32,
    channels: u16,
    samples: &[i16],
) -> std::io::Result<()> {
    let data_bytes = (samples.len() * 2) as u32;
    let byte_rate = sample_rate * channels as u32 * 2;
    let block_align = channels * 2;
    let mut f = BufWriter::new(File::create(path)?);
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + data_bytes).to_le_bytes())?;
    f.write_all(b"WAVE")?;
    f.write_all(b"fmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?; // PCM
    f.write_all(&channels.to_le_bytes())?;
    f.write_all(&sample_rate.to_le_bytes())?;
    f.write_all(&byte_rate.to_le_bytes())?;
    f.write_all(&block_align.to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?; // bits per sample
    f.write_all(b"data")?;
    f.write_all(&data_bytes.to_le_bytes())?;
    for &s in samples {
        f.write_all(&s.to_le_bytes())?;
    }
    f.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_streaming_matroska_header_and_simple_blocks() {
        let hdr = build_matroska_aac_eld_header(48_000, 2, &COREDEVICE_AAC_ELD_48K_ASC);
        // Starts with EBML magic 1A 45 DF A3
        assert_eq!(&hdr[0..4], &[0x1A, 0x45, 0xDF, 0xA3]);
        // Contains "matroska", "A_AAC", and exact ASC [F8 E6 50 00]
        assert!(hdr.windows(8).any(|w| w == b"matroska"));
        assert!(hdr.windows(5).any(|w| w == b"A_AAC"));
        assert!(hdr.windows(4).any(|w| w == COREDEVICE_AAC_ELD_48K_ASC));

        let mut stream = hdr;
        append_matroska_cluster_header(&mut stream, 0);
        // Upstream verified CoreDevice AAC-ELD 4-byte silence AU
        append_matroska_simple_block(&mut stream, 1, 0, &[0x00, 0x68, 0x34, 0x00]);
        append_matroska_simple_block(&mut stream, 1, 10, &[0x00, 0x68, 0x34, 0x00]);
        assert!(stream.windows(4).any(|w| w == [0x1F, 0x43, 0xB6, 0x75]));
        assert!(stream.ends_with(&[0x00, 0x68, 0x34, 0x00]));
    }
}
