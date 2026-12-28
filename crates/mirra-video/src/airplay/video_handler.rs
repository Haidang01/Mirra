#[cfg(test)]
use super::airplay_aac_eld_asc;
#[cfg(test)]
use super::bitstream::{avcc_to_annex_b, derive_mirror_aes_key_iv};
use super::bitstream::{
    avcc_to_annex_b_into, nal_types, parse_avcc_sps_pps, parse_hvcc_vps_sps_pps,
};
use super::h264_sps::with_display_order_promise;
use crate::hevc::HevcDecoder;
use crate::wmf::{WmfCodec, WmfDecoderOptions, WmfVideoDecoder};
use bytes::Bytes;
use mirra_core::{
    AirPlayLink, AirPlayStatus, PhoneFacts, PixelFormat, SessionState, TelemetryTracker, VideoFrame,
};
use shairplay::{PacketKind, VideoHandler, VideoPacket, VideoSession};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::watch;
use tracing::{debug, info, warn};

/// Packets that can wait for the decoder: about ten seconds. The iPhone only sends a complete
/// picture when it starts, so a dropped packet cannot be repaired later. When its screen turns on,
/// many packets arrive at once.
const QUEUE: usize = 600;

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
    fn phone_verified(&self, public_key: &[u8; 32]) {
        let key = public_key.iter().map(|b| format!("{b:02x}")).collect();
        // Told together with the picture that follows at once.
        self.status.send_if_modified(|s| {
            s.phone = Some(key);
            false
        });
    }

    fn phone_model(&self, model: Option<&str>) {
        info!("The phone that mirrors is {model:?}");
        self.status.send_if_modified(|s| {
            s.model = model.map(Into::into);
            false
        });
    }

    fn phone_facts(&self, facts: shairplay::PhoneFacts) {
        info!(
            "The phone that mirrors has iOS {:?} ({:?}) and {} name",
            facts.os_version,
            facts.os_build,
            if facts.name.is_some() { "a" } else { "no" }
        );
        self.status.send_if_modified(|s| {
            s.about = PhoneFacts {
                name: facts.name,
                ios: facts.os_version,
                ios_build: facts.os_build,
                address: facts
                    .address
                    .map(|address| address.to_canonical())
                    // The long ones tell the user nothing.
                    .filter(|address| address.is_ipv4())
                    .map(|address| address.to_string()),
            };
            false
        });
    }

    fn video_init(&self) -> Box<dyn VideoSession> {
        info!("AirPlay screen mirroring video session started");
        #[cfg(target_os = "windows")]
        if let Err(e) = crate::background_speed::keep_full_speed() {
            debug!("Windows may slow Mirra down in the background: {e}");
        }
        let (tx, rx) = mpsc::sync_channel::<DecodeMsg>(QUEUE);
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
        self.status.send_modify(|s| {
            s.link = AirPlayLink::Live;
            s.screen_off = false;
        });
        Box::new(MirraAirPlayVideoSession {
            tx,
            overflow_flag,
            session,
            sessions: Arc::clone(&self.sessions),
            status: self.status.clone(),
            started: Instant::now(),
            last_packet: Instant::now(),
        })
    }
}

struct MirraAirPlayVideoSession {
    tx: SyncSender<DecodeMsg>,
    overflow_flag: Arc<AtomicBool>,
    session: u64,
    sessions: Arc<AtomicU64>,
    status: watch::Sender<AirPlayStatus>,
    started: Instant,
    last_packet: Instant,
}

/// Also runs when the connection is cut, unlike `on_video_end`.
impl Drop for MirraAirPlayVideoSession {
    fn drop(&mut self) {
        info!(
            "AirPlay picture over after {} s, last packet {} ms ago, screen off: {}",
            self.started.elapsed().as_secs(),
            self.last_packet.elapsed().as_millis(),
            self.status.borrow().screen_off
        );
        // The phone may already have come back with a newer session.
        if self.sessions.load(Ordering::Acquire) == self.session {
            self.status.send_modify(|s| {
                s.link = AirPlayLink::Lost;
                s.screen_off = false;
            });
        }
    }
}

impl MirraAirPlayVideoSession {
    fn show_screen_off(&self, screen_off: bool) {
        if self.sessions.load(Ordering::Acquire) != self.session {
            return;
        }
        let changed = self.status.send_if_modified(|s| {
            let changed = s.screen_off != screen_off;
            s.screen_off = screen_off;
            changed
        });
        if changed {
            info!("iPhone screen is {}", if screen_off { "off" } else { "on" });
        }
    }
}

impl VideoSession for MirraAirPlayVideoSession {
    fn on_video(&mut self, packet: VideoPacket) {
        self.last_packet = Instant::now();
        if !matches!(packet.kind, PacketKind::Plist | PacketKind::Other(_)) {
            self.show_screen_off(packet.screen_off);
        }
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
            debug!("AirPlay decode queue full; dropping a frame");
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

impl ActiveDecoder {
    fn open(setup: &Setup, pts_100ns: i64) -> Result<Self, String> {
        let mut decoder = if setup.is_hevc {
            let (decoder, _) = HevcDecoder::open(1170, 2532, true).map_err(|e| {
                let code = e.reason_code();
                format!("[CAPABILITY:{code}] AirPlay HEVC decoder init failed: {e}")
            })?;
            Self::Hevc(decoder)
        } else {
            let options = WmfDecoderOptions {
                enable_d3d11_dxva: true,
                enable_buffer_pool: true,
                preserve_gpu_stride: true,
            };
            let (decoder, _) =
                WmfVideoDecoder::new_codec_with_options(WmfCodec::H264, 1170, 2532, options)
                    .map_err(|e| {
                        let code = e.reason_code();
                        format!("[CAPABILITY:{code}] AirPlay H.264 decoder init failed: {e}")
                    })?;
            Self::H264(decoder)
        };
        if !setup.param_sets.is_empty() {
            match &mut decoder {
                Self::H264(d) => drop(d.decode_annex_b(&setup.param_sets, pts_100ns)),
                Self::Hevc(d) => drop(d.decode_annex_b(&setup.param_sets, pts_100ns)),
            }
        }
        Ok(decoder)
    }
}

/// What the iPhone says about the video that follows.
#[derive(Clone, Default, PartialEq, Eq)]
struct Setup {
    is_hevc: bool,
    /// Annex-B.
    param_sets: Vec<u8>,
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
    // What the iPhone said last, and what `decoder` was made for.
    let mut setup: Option<Setup> = None;
    let mut decoder_setup: Option<Setup> = None;
    let mut annex_b_buf: Vec<u8> = Vec::with_capacity(128 * 1024);
    let mut idr_buf: Vec<u8> = Vec::with_capacity(128 * 1024);
    // Payloads since the last configuration.
    let mut since_config = 0u32;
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
                since_config = 0;
                let param_sets = with_display_order_promise(&parse_avcc_sps_pps(&cfg));
                info!(
                    "AirPlay received H.264 AvcC config ({} bytes -> {} bytes Annex-B)",
                    cfg.len(),
                    param_sets.len()
                );
                setup = Some(Setup {
                    is_hevc: false,
                    param_sets,
                });
            }
            DecodeMsg::HvcC(cfg) => {
                since_config = 0;
                let param_sets = parse_hvcc_vps_sps_pps(&cfg);
                info!(
                    "AirPlay received HEVC HvcC config ({} bytes -> {} bytes Annex-B)",
                    cfg.len(),
                    param_sets.len()
                );
                setup = Some(Setup {
                    is_hevc: true,
                    param_sets,
                });
            }
            DecodeMsg::Payload { raw, timestamp } => {
                let Some(current) = &setup else {
                    debug!("AirPlay payload received before AvcC/HvcC codec config; waiting for parameter sets");
                    continue;
                };
                // The iPhone repeats its configuration when its screen goes off and on, and then
                // goes on with changes to the last picture. Only the old decoder has that.
                if decoder_setup.as_ref() != Some(current) {
                    let pts_100ns = (started.elapsed().as_nanos() / 100) as i64;
                    decoder = match ActiveDecoder::open(current, pts_100ns) {
                        Ok(decoder) => Some(decoder),
                        Err(msg) => {
                            warn!("{msg}");
                            if let Some(tel) = &telemetry {
                                tel.record_error(msg);
                                tel.set_state(SessionState::Error);
                            }
                            None
                        }
                    };
                    decoder_setup = Some(current.clone());
                }
                let Some(active) = decoder.as_mut() else {
                    continue;
                };
                let param_sets = &current.param_sets;

                avcc_to_annex_b_into(&raw, &mut annex_b_buf);
                if annex_b_buf.is_empty() {
                    continue;
                }

                // Prepend SPS/PPS before IDR keyframes so WMF always locks cleanly
                let is_hevc = current.is_hevc;
                let is_idr = nal_types(&raw, is_hevc).any(|t| match is_hevc {
                    true => (19..=21).contains(&t),
                    false => t == 5,
                });
                since_config += 1;
                if since_config <= 5 {
                    debug!(
                        "AirPlay packet {since_config} after the configuration: {} bytes, NAL types {:?}",
                        raw.len(),
                        nal_types(&raw, is_hevc).collect::<Vec<_>>()
                    );
                }

                // Waiting for the next complete picture would freeze the screen for good. Going on
                // leaves marks that disappear where the picture changes.
                if overflow_flag.swap(false, Ordering::AcqRel) {
                    warn!("The PC could not keep up with the iPhone's picture; a part is missing");
                    if let Some(tel) = &telemetry {
                        tel.record_compressed_drop();
                    }
                }

                let input_buf: &[u8] = if is_idr && !param_sets.is_empty() {
                    idr_buf.clear();
                    idr_buf.reserve(param_sets.len() + annex_b_buf.len());
                    idr_buf.extend_from_slice(param_sets);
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
            .build(Arc::new(SilentAudioHandler::default()))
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

    #[test]
    fn finds_a_complete_picture_behind_other_units() {
        let packet = [0, 0, 0, 2, 0x06, 1, 0, 0, 0, 1, 0x65, 0, 0, 0, 9, 1];
        assert_eq!(nal_types(&packet, false).collect::<Vec<_>>(), [6, 5]);
        assert_eq!(nal_types(&[0, 0, 0, 1, 0x26], true).next(), Some(19));
        assert_eq!(nal_types(&[], false).next(), None);
    }

    #[test]
    fn a_burst_waits_for_the_decoder() {
        let (tx, waiting) = mpsc::sync_channel(QUEUE);
        let mut session = MirraAirPlayVideoSession {
            tx,
            overflow_flag: Arc::default(),
            session: 1,
            sessions: Arc::default(),
            status: watch::Sender::default(),
            started: Instant::now(),
            last_packet: Instant::now(),
        };
        // Five seconds of pictures while the decoder is busy.
        for timestamp in 0..300 {
            session.on_video(VideoPacket {
                kind: PacketKind::Payload,
                timestamp,
                screen_off: false,
                payload: Bytes::new(),
            });
        }
        assert!(!session.overflow_flag.load(Ordering::Acquire));
        assert_eq!(waiting.try_iter().count(), 300);
    }

    #[test]
    fn a_locked_phone_shows_until_the_next_picture() {
        let handler = MirraAirPlayVideoHandler {
            frame_tx: None,
            telemetry: None,
            status: watch::Sender::default(),
            sessions: Arc::default(),
        };
        let mut session = handler.video_init();
        let mut send = |kind, screen_off| {
            session.on_video(VideoPacket {
                kind,
                timestamp: 0,
                screen_off,
                payload: Bytes::new(),
            });
            handler.status.borrow().screen_off
        };
        assert!(!send(PacketKind::AvcC, false));
        assert!(send(PacketKind::AvcC, true));
        // Statistics keep coming while the screen is off.
        assert!(send(PacketKind::Plist, false));
        assert!(!send(PacketKind::Payload, false));
    }
}
