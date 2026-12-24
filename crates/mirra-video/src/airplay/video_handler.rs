#[cfg(test)]
use super::airplay_aac_eld_asc;
#[cfg(test)]
use super::bitstream::{avcc_to_annex_b, derive_mirror_aes_key_iv};
use super::bitstream::{avcc_to_annex_b_into, parse_avcc_sps_pps, parse_hvcc_vps_sps_pps};
use super::h264_sps::with_display_order_promise;
use crate::hevc::HevcDecoder;
use crate::wmf::{WmfCodec, WmfDecoderOptions, WmfVideoDecoder};
use bytes::Bytes;
use mirra_core::{
    AirPlayLink, AirPlayStatus, PixelFormat, SessionState, TelemetryTracker, VideoFrame,
};
use shairplay::{PacketKind, VideoHandler, VideoPacket, VideoSession};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::watch;
use tracing::{debug, info, warn};

enum DecodeMsg {
    AvcC(Bytes),
    HvcC(Bytes),
    Payload { raw: Bytes, timestamp: u64 },
}

pub(super) struct MirraAirPlayVideoHandler {
    pub(super) frame_tx: Option<watch::Sender<Option<VideoFrame>>>,
    pub(super) telemetry: Option<TelemetryTracker>,
    pub(super) status: watch::Sender<AirPlayStatus>,
    /// Number of the newest session.
    pub(super) sessions: Arc<AtomicU64>,
}

impl VideoHandler for MirraAirPlayVideoHandler {
    fn video_init(&self) -> Box<dyn VideoSession> {
        info!("AirPlay screen mirroring video session started");
        #[cfg(target_os = "windows")]
        if let Err(e) = crate::background_speed::keep_full_speed() {
            debug!("Windows may slow Mirra down in the background: {e}");
        }
        let (tx, rx) = mpsc::sync_channel::<DecodeMsg>(24);
        let frame_tx = self.frame_tx.clone();
        let telemetry = self.telemetry.clone();
        let overflow_flag = Arc::new(AtomicBool::new(false));
        let overflow_decode = Arc::clone(&overflow_flag);

        std::thread::Builder::new()
            .name("mirra-airplay-wmf".into())
            .spawn(move || {
                run_airplay_decoder_loop(rx, frame_tx, telemetry, overflow_decode);
            })
            .ok();

        let session = self.sessions.fetch_add(1, Ordering::AcqRel) + 1;
        self.status.send_modify(|s| s.link = AirPlayLink::Live);
        Box::new(MirraAirPlayVideoSession {
            tx,
            overflow_flag,
            session,
            sessions: Arc::clone(&self.sessions),
            status: self.status.clone(),
        })
    }
}

struct MirraAirPlayVideoSession {
    tx: SyncSender<DecodeMsg>,
    overflow_flag: Arc<AtomicBool>,
    session: u64,
    sessions: Arc<AtomicU64>,
    status: watch::Sender<AirPlayStatus>,
}

/// Also runs when the connection is cut, unlike `on_video_end`.
impl Drop for MirraAirPlayVideoSession {
    fn drop(&mut self) {
        // The phone may already have come back with a newer session.
        if self.sessions.load(Ordering::Acquire) == self.session {
            self.status.send_modify(|s| s.link = AirPlayLink::Lost);
        }
    }
}

impl VideoSession for MirraAirPlayVideoSession {
    fn on_video(&mut self, packet: VideoPacket) {
        let msg = match packet.kind {
            PacketKind::AvcC => DecodeMsg::AvcC(packet.payload),
            PacketKind::HvcC => DecodeMsg::HvcC(packet.payload),
            PacketKind::Payload => DecodeMsg::Payload {
                raw: packet.payload,
                timestamp: packet.timestamp,
            },
            _ => return,
        };
        if let Err(mpsc::TrySendError::Full(_)) = self.tx.try_send(msg) {
            self.overflow_flag.store(true, Ordering::Release);
            debug!("AirPlay decode queue full; dropping frame and gating until next IDR");
        }
    }

    fn on_video_end(&mut self) {
        info!("AirPlay screen mirroring video session ended");
    }
}

enum ActiveDecoder {
    H264(WmfVideoDecoder),
    Hevc(HevcDecoder),
}

/// Logs how evenly frames arrive, compared with the times the phone put on them. The two clocks
/// differ, so only the spread means something.
#[derive(Default)]
struct Arrivals(Vec<i64>);

impl Arrivals {
    fn add(&mut self, captured_us: u64) {
        /// Seconds between the NTP and the UNIX epoch.
        const NTP_EPOCH: i64 = 2_208_988_800;
        let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else {
            return;
        };
        self.0
            .push(now.as_micros() as i64 + NTP_EPOCH * 1_000_000 - captured_us as i64);
        if self.0.len() == 200 {
            self.0.sort_unstable();
            let earliest = self.0[0];
            let after = |percent: usize| (self.0[199 * percent / 100] - earliest) / 1000;
            debug!(
                "AirPlay: 200 frames, later than the earliest by p50 {} p90 {} p99 {} ms",
                after(50),
                after(90),
                after(99)
            );
            self.0.clear();
        }
    }
}

fn run_airplay_decoder_loop(
    rx: mpsc::Receiver<DecodeMsg>,
    frame_tx: Option<watch::Sender<Option<VideoFrame>>>,
    telemetry: Option<TelemetryTracker>,
    overflow_flag: Arc<AtomicBool>,
) {
    crate::coredevice::boost_decode_thread_priority();
    let mut decoder: Option<ActiveDecoder> = None;
    let mut param_sets: Vec<u8> = Vec::new();
    let mut annex_b_buf: Vec<u8> = Vec::with_capacity(128 * 1024);
    let mut idr_buf: Vec<u8> = Vec::with_capacity(128 * 1024);
    let mut awaiting_idr = false;
    let mut seq = 0u64;
    let started = Instant::now();
    let mut logged_first = false;
    let mut prev_raw_ts: Option<u64> = None;
    let mut logged_ts_samples = 0u32;
    let mut frames_in = 0u64;
    let mut arrivals = Arrivals::default();

    if let Some(tel) = &telemetry {
        tel.set_state(SessionState::Streaming);
    }

    while let Ok(msg) = rx.recv() {
        match msg {
            DecodeMsg::AvcC(cfg) => {
                let sps_pps = parse_avcc_sps_pps(&cfg);
                let sps_pps = with_display_order_promise(&sps_pps);
                info!(
                    "AirPlay received H.264 AvcC config ({} bytes -> {} bytes Annex-B)",
                    cfg.len(),
                    sps_pps.len()
                );
                if !sps_pps.is_empty() {
                    param_sets = sps_pps;
                }
                match WmfVideoDecoder::new_codec_with_options(
                    WmfCodec::H264,
                    1170,
                    2532,
                    WmfDecoderOptions {
                        enable_d3d11_dxva: true,
                        enable_buffer_pool: true,
                        preserve_gpu_stride: true,
                    },
                ) {
                    Ok((mut d, _)) => {
                        let pts_100ns = (started.elapsed().as_nanos() / 100) as i64;
                        if !param_sets.is_empty() {
                            let _ = d.decode_annex_b(&param_sets, pts_100ns);
                        }
                        decoder = Some(ActiveDecoder::H264(d));
                    }
                    Err(e) => {
                        let msg = format!(
                            "[CAPABILITY:{}] AirPlay H.264 decoder init failed: {e}",
                            e.reason_code()
                        );
                        warn!("{msg}");
                        if let Some(tel) = &telemetry {
                            tel.record_error(msg);
                            tel.set_state(SessionState::Error);
                        }
                    }
                }
            }
            DecodeMsg::HvcC(cfg) => {
                let vps_sps_pps = parse_hvcc_vps_sps_pps(&cfg);
                info!(
                    "AirPlay received HEVC HvcC config ({} bytes -> {} bytes Annex-B)",
                    cfg.len(),
                    vps_sps_pps.len()
                );
                if !vps_sps_pps.is_empty() {
                    param_sets = vps_sps_pps;
                }
                match HevcDecoder::open(1170, 2532, true) {
                    Ok((mut d, _)) => {
                        let pts_100ns = (started.elapsed().as_nanos() / 100) as i64;
                        if !param_sets.is_empty() {
                            let _ = d.decode_annex_b(&param_sets, pts_100ns);
                        }
                        decoder = Some(ActiveDecoder::Hevc(d));
                    }
                    Err(e) => {
                        let msg = format!(
                            "[CAPABILITY:{}] AirPlay HEVC decoder init failed: {e}",
                            e.reason_code()
                        );
                        warn!("{msg}");
                        if let Some(tel) = &telemetry {
                            tel.record_error(msg);
                            tel.set_state(SessionState::Error);
                        }
                    }
                }
            }
            DecodeMsg::Payload { raw, timestamp } => {
                // Only decode once codec config (AvcC/HvcC) has established the active decoder
                let Some(active) = decoder.as_mut() else {
                    debug!("AirPlay payload received before AvcC/HvcC codec config; waiting for parameter sets");
                    continue;
                };

                avcc_to_annex_b_into(&raw, &mut annex_b_buf);
                if annex_b_buf.is_empty() {
                    continue;
                }

                // Prepend SPS/PPS before IDR keyframes so WMF always locks cleanly
                let is_idr = match active {
                    ActiveDecoder::H264(_) => {
                        annex_b_buf.get(4).map(|b| (b & 0x1F) == 5).unwrap_or(false)
                    }
                    ActiveDecoder::Hevc(_) => annex_b_buf
                        .get(4)
                        .map(|b| {
                            let t = (b >> 1) & 0x3F;
                            t == 19 || t == 20 || t == 21
                        })
                        .unwrap_or(false),
                };

                if overflow_flag.swap(false, Ordering::AcqRel) {
                    awaiting_idr = true;
                    match active {
                        ActiveDecoder::H264(d) => d.flush(),
                        ActiveDecoder::Hevc(d) => d.flush(),
                    }
                }
                if awaiting_idr {
                    if !is_idr {
                        if let Some(tel) = &telemetry {
                            tel.record_compressed_drop();
                        }
                        continue;
                    }
                    awaiting_idr = false;
                }

                let input_buf: &[u8] = if is_idr && !param_sets.is_empty() {
                    idr_buf.clear();
                    idr_buf.reserve(param_sets.len() + annex_b_buf.len());
                    idr_buf.extend_from_slice(&param_sets);
                    idr_buf.extend_from_slice(&annex_b_buf);
                    &idr_buf
                } else {
                    &annex_b_buf
                };

                // Monotonic host 100ns PTS for WMF (never assume fixed 60fps 166_667 ticks).
                let pts_100ns = (started.elapsed().as_nanos() / 100) as i64;
                // AirPlay mirroring 128-byte header timestamp (u64) is NTP 32.32 fixed-point
                // monotonic uptime (empirically verified on iPhone 14 Pro iOS 27.3:
                // delta ~71,638,578 / 2^32 = 16.680 ms = 59.95 FPS).
                let (provenance, src_ts_opt, src_us_opt) = if timestamp != 0 {
                    let us = airplay_ntp32_32_to_us(timestamp);
                    (
                        mirra_core::TimestampProvenance::SourceTicks {
                            clock_hz: 1_000_000,
                        },
                        Some(us as i64),
                        Some(us),
                    )
                } else {
                    (mirra_core::TimestampProvenance::Synthetic, None, None)
                };
                if let Some(us) = src_us_opt {
                    if let Some(prev) = prev_raw_ts {
                        let dt_us = us.saturating_sub(prev);
                        if dt_us > 0 && logged_ts_samples < 5 {
                            logged_ts_samples += 1;
                            info!(
                                "AirPlay video source timestamp delta #{}: raw=0x{:016X}, dt={}us ({:.1} fps)",
                                logged_ts_samples,
                                timestamp,
                                dt_us,
                                1_000_000.0 / dt_us as f64
                            );
                        }
                    }
                    prev_raw_ts = Some(us);
                    arrivals.add(us);
                }
                frames_in += 1;
                if let Some(tel) = &telemetry {
                    if let Some(delay) = tel.take_touch_to_frame() {
                        debug!(
                            "AirPlay: first frame {} ms after the touch, {} frames held by the decoder",
                            delay.as_millis(),
                            (frames_in - 1).saturating_sub(seq)
                        );
                    }
                    tel.set_timestamp_provenance(provenance);
                    tel.record_ingress();
                    if let Some(us) = src_us_opt {
                        tel.record_source_timestamp((us & 0xFFFF_FFFF) as u32, 1_000_000);
                    }
                }
                let t0 = Instant::now();
                let decoded = match active {
                    ActiveDecoder::H264(d) => d.decode_annex_b_typed(input_buf, pts_100ns),
                    ActiveDecoder::Hevc(d) => d.decode_annex_b(input_buf, pts_100ns),
                };

                match decoded {
                    Ok(Some(nv12)) => {
                        seq += 1;
                        let decoded_at = Instant::now();
                        let dec_ms = decoded_at.duration_since(t0).as_secs_f32() * 1000.0;
                        if !logged_first {
                            logged_first = true;
                            info!(
                                "AirPlay first live frame decoded: {}x{} ({:.1}ms, gpu_surface={})",
                                nv12.width, nv12.height, dec_ms, nv12.from_gpu_surface
                            );
                        }
                        if let Some(tel) = &telemetry {
                            tel.record_frame(nv12.width, nv12.height, raw.len(), dec_ms);
                        }
                        if let Some(tx) = &frame_tx {
                            let _ = tx.send(Some(VideoFrame {
                                width: nv12.width,
                                height: nv12.height,
                                stride: nv12.stride,
                                format: PixelFormat::Nv12,
                                data: nv12.nv12_data,
                                pts_us: src_us_opt.unwrap_or((pts_100ns / 10) as u64),
                                frame_seq: seq,
                                meta: mirra_core::FrameMeta {
                                    id: mirra_core::MediaId::new(0, seq),
                                    pts_provenance: provenance,
                                    source_timestamp: src_ts_opt,
                                    ntp_media_time_us: None,
                                    ingress_at: Some(t0),
                                    decoded_at: Some(decoded_at),
                                    is_keyframe: is_idr,
                                    color_range: nv12.color_range,
                                },
                            }));
                        }
                    }
                    Ok(None) => {}
                    Err(e) => debug!("AirPlay decode warning: {e}"),
                }
            }
        }
    }
}

fn airplay_ntp32_32_to_us(ntp: u64) -> u64 {
    let secs = ntp >> 32;
    let frac = ntp & 0xFFFF_FFFF;
    secs.saturating_mul(1_000_000)
        .saturating_add((frac.saturating_mul(1_000_000)) >> 32)
}

#[cfg(test)]
mod tests {
    use super::super::audio_sink::SilentAudioHandler;
    use super::super::bitstream::parse_mac_bytes;
    use super::airplay_ntp32_32_to_us;

    #[test]
    fn airplay_ntp32_32_converts_real_ios27_capture_deltas_to_60fps() {
        // Real captured consecutive AirPlay 2 header timestamps from iPhone 14 Pro iOS 27.3
        let t1 = airplay_ntp32_32_to_us(0x0000_7C9A_FA8F_9096);
        let t2 = airplay_ntp32_32_to_us(0x0000_7C9A_FED4_AE42);
        let dt_us = t2.saturating_sub(t1);
        assert!(
            (16_500..=16_850).contains(&dt_us),
            "expected ~16680us (60fps), got {dt_us}us"
        );
    }
    use super::*;
    use shairplay::RaopServer;
    use std::sync::Arc;

    #[test]
    fn builds_standard_airplay_aac_eld_asc() {
        assert_eq!(airplay_aac_eld_asc(44_100, 2), [0xF8, 0xE8, 0x50, 0x00]);
        assert_eq!(airplay_aac_eld_asc(48_000, 2), [0xF8, 0xE6, 0x50, 0x00]);
    }

    #[test]
    fn converts_avcc_nals_to_annex_b() {
        let avcc = [
            0x00, 0x00, 0x00, 0x03, 0x67, 0x42, 0x00, 0x00, 0x00, 0x00, 0x02, 0x68, 0xCE,
        ];
        let annex = avcc_to_annex_b(&avcc);
        assert_eq!(
            annex,
            vec![0, 0, 0, 1, 0x67, 0x42, 0x00, 0, 0, 0, 1, 0x68, 0xCE]
        );
    }

    #[test]
    fn derives_deterministic_aes_mirror_key() {
        let fp_key = [0x11u8; 16];
        let (k1, iv1) = derive_mirror_aes_key_iv(&fp_key, 12345);
        let (k2, iv2) = derive_mirror_aes_key_iv(&fp_key, 12345);
        assert_eq!(k1, k2);
        assert_eq!(iv1, iv2);
        assert_ne!(k1, iv1);
    }

    #[test]
    fn airplay_mdns_advertises_ios27_video_txt_records() {
        let server = RaopServer::builder()
            .name("Mirra")
            .hwaddr(parse_mac_bytes("58:55:CA:1A:E2:88"))
            .port(7000)
            .video_handler(Arc::new(MirraAirPlayVideoHandler {
                frame_tx: None,
                telemetry: None,
                status: watch::Sender::default(),
                sessions: Arc::default(),
            }))
            .build(Arc::new(SilentAudioHandler))
            .expect("shairplay server should build cleanly");
        let svc = server.service_info();
        assert_eq!(svc.airplay_name, "Mirra");
        let has_ap = |k: &str| {
            svc.airplay_txt
                .iter()
                .any(|(key, val)| key == k && !val.is_empty())
        };
        let has_raop = |k: &str| {
            svc.raop_txt
                .iter()
                .any(|(key, val)| key == k && !val.is_empty())
        };
        assert!(has_ap("pk"), "missing Ed25519 pk in _airplay._tcp TXT");
        assert!(has_ap("pi"), "missing pairing UUID pi in _airplay._tcp TXT");
        assert!(has_ap("features"), "missing features in _airplay._tcp TXT");
        assert!(has_ap("flags"), "missing flags in _airplay._tcp TXT");
        assert!(has_ap("srcvers"), "missing srcvers in _airplay._tcp TXT");
        assert!(has_raop("ft"), "missing ft in _raop._tcp TXT");
        assert!(has_raop("sf"), "missing sf in _raop._tcp TXT");
        assert!(has_raop("pk"), "missing pk in _raop._tcp TXT");
    }

    #[test]
    fn an_old_session_ending_does_not_hide_the_new_one() {
        let handler = MirraAirPlayVideoHandler {
            frame_tx: None,
            telemetry: None,
            status: watch::Sender::default(),
            sessions: Arc::default(),
        };
        let link = || handler.status.borrow().link;
        assert_eq!(link(), AirPlayLink::Waiting);
        let first = handler.video_init();
        let second = handler.video_init();
        drop(first);
        assert_eq!(link(), AirPlayLink::Live);
        drop(second);
        assert_eq!(link(), AirPlayLink::Lost);
    }
}
