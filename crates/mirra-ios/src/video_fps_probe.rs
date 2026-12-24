//! Phase 02 CoreDevice DisplayService Video Capability & Negotiation Probe.
//!
//! Operates strictly over USB `CoreDeviceProxy` -> RSD -> `com.apple.coredevice.displayservice`
//! without modifying the upstream `idevice` crate or production streaming defaults.
//! Dumps `get_media_support_info()`, the raw video `negotiatorAnswer` blob, negotiated
//! `streamConfig` fields (`Framerate`, `CustomWidth`, `CustomHeight`, `TXMaxBitrate`, etc.),
//! and live 24 kHz RTP timestamp delta histograms for controlled protocol trials.

use crate::inspect::make_usbmuxd_provider;
use idevice::services::core_device::display_stream::{
    build_frame_ack, build_keyframe_request, build_liveness, build_rctl, build_screen_audio_offer,
    build_screen_video_offer, build_start_audio_parameters, build_start_video_parameters, is_rtcp,
    CallInfoBlob, DisplayServiceClient, MediaNegotiationBlob, ReportBlock, RtpPacket, SenderReport,
};
use idevice::services::core_device::hid::{
    UniversalHidServiceClient, TOUCHSCREEN_STATE_CONTACT, TOUCHSCREEN_STATE_RELEASE,
};
use idevice::services::core_device_proxy::CoreDeviceProxy;
use idevice::services::rsd::RsdHandshake;
use idevice::{IdeviceService, RsdService};
use mirra_core::{MirraError, Result};
use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing::info;

#[derive(Debug, Clone)]
pub struct VideoFpsTrialResult {
    pub label: String,
    pub start_ok: bool,
    pub start_error: Option<String>,
    pub negotiated_framerate: Option<i64>,
    pub custom_width: Option<i64>,
    pub custom_height: Option<i64>,
    pub video_resolution: Option<i64>,
    pub video_stream_mode: Option<i64>,
    pub tx_max_bitrate: Option<i64>,
    pub tx_payload_type: Option<i64>,
    pub hdr_mode: Option<i64>,
    pub tiles_per_frame: Option<i64>,
    pub tx_fls: Option<String>,
    pub capture_secs: f32,
    pub rtp_packets: u32,
    pub rtcp_packets: u32,
    pub video_frames: u32,
    pub observed_frame_fps: f32,
    pub median_ts_delta: Option<u32>,
    pub min_ts_delta: Option<u32>,
    pub max_ts_delta: Option<u32>,
    pub ts_derived_fps: Option<f32>,
    pub top_ts_deltas: String,
    pub bitrate_kbps: u32,
    pub answer_blob_hex: String,
    pub answer_summary: String,
    pub stream_config_summary: String,
}

#[derive(Debug, Clone)]
pub struct VideoFpsProbeReport {
    pub support_info: String,
    pub trials: Vec<VideoFpsTrialResult>,
}

#[derive(Clone)]
struct VideoOfferVariant {
    label: &'static str,
    use_default_idevice_offer: bool,
    use_v2_blob: bool,
    use_start_video_output: bool,
    negotiator_mode: i64,
    display_mode_override: Option<&'static str>,
    inject_hid_scroll: bool,
    formats: u64,
    formats_ext1: Option<u64>,
    preferred_format: u64,
    preferred_format_ext1: Option<u64>,
    hevc_fls: &'static str,
    param_set: u64,
    screen_f8: u64,
    high_bandwidth: bool,
    client_features: u64,
    os_version: &'static str,
    framework_version: &'static str,
    capture_ms: u64,
}

const DEFAULT_SCREEN_HEVC_FLS: &str =
    "FLS;MS:-1;LF:-1;LTR;CABAC;POS:0;EOD:1;HTS:2;RR:3;AR:16/9,5/8;XR:16/9,5/8;";

impl VideoOfferVariant {
    fn base(label: &'static str) -> Self {
        Self {
            label,
            use_default_idevice_offer: false,
            use_v2_blob: false,
            use_start_video_output: false,
            negotiator_mode: 5,
            display_mode_override: None,
            inject_hid_scroll: false,
            formats: 0xc3c3,
            formats_ext1: None,
            preferred_format: 0,
            preferred_format_ext1: None,
            hevc_fls: DEFAULT_SCREEN_HEVC_FLS,
            param_set: 14,
            screen_f8: 63,
            high_bandwidth: false,
            client_features: 0xFFFF,
            os_version: "15.0",
            framework_version: "2200.1",
            capture_ms: 2500,
        }
    }
}

/// Runs a controlled Phase 02 CoreDevice video negotiation probe over USB.
pub async fn probe_coredevice_video_fps_usb(
    usbmuxd_addr: &str,
    udid: &str,
    device_id: u32,
    capture_ms_override: Option<u64>,
) -> Result<VideoFpsProbeReport> {
    let provider = make_usbmuxd_provider(usbmuxd_addr, udid, device_id)?;
    let proxy = tokio::time::timeout(
        Duration::from_secs(5),
        CoreDeviceProxy::connect(provider.as_ref()),
    )
    .await
    .map_err(|_| MirraError::Protocol {
        stage: "video_fps_probe::cdp_timeout".into(),
        message: "Timed out connecting CoreDeviceProxy over USB".into(),
    })?
    .map_err(|e| MirraError::Protocol {
        stage: "video_fps_probe::cdp".into(),
        message: e.to_string(),
    })?;

    let rsd_port = proxy.tunnel_info().server_rsd_port;
    let adapter = proxy
        .create_software_tunnel()
        .map_err(|e| MirraError::Protocol {
            stage: "video_fps_probe::tunnel".into(),
            message: e.to_string(),
        })?;
    let mut handle = adapter.to_async_handle();

    let rsd_stream = tokio::time::timeout(Duration::from_secs(4), handle.connect(rsd_port))
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "video_fps_probe::rsd_timeout".into(),
            message: "Timed out connecting RSD".into(),
        })?
        .map_err(|e| MirraError::Protocol {
            stage: "video_fps_probe::rsd".into(),
            message: e.to_string(),
        })?;
    let mut handshake = RsdHandshake::new(rsd_stream)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "video_fps_probe::rsd_hs".into(),
            message: e.to_string(),
        })?;

    let mut display_client = tokio::time::timeout(
        Duration::from_secs(4),
        DisplayServiceClient::connect_rsd(&mut handle, &mut handshake),
    )
    .await
    .map_err(|_| MirraError::Protocol {
        stage: "video_fps_probe::display_timeout".into(),
        message: "Timed out connecting DisplayService".into(),
    })?
    .map_err(|e| MirraError::Protocol {
        stage: "video_fps_probe::display".into(),
        message: e.to_string(),
    })?;

    let support_info = match tokio::time::timeout(
        Duration::from_secs(3),
        display_client.get_media_support_info(),
    )
    .await
    {
        Ok(Ok(val)) => format!("{val:?}"),
        Ok(Err(e)) => format!("error: {e}"),
        Err(_) => "timeout".to_string(),
    };

    let _ = tokio::time::timeout(Duration::from_secs(2), display_client.stop_media_stream()).await;
    tokio::time::sleep(Duration::from_millis(150)).await;

    let host_ip = handle.host_ip().to_string();
    let peer_ip = handle.peer_ip().to_string();

    let _cap_ms = capture_ms_override.unwrap_or(2500).clamp(800, 15_000);
    let mut uhid = tokio::time::timeout(
        Duration::from_secs(3),
        UniversalHidServiceClient::connect_rsd(&mut handle, &mut handshake),
    )
    .await
    .ok()
    .and_then(|r| r.ok());

    let variants = vec![
        {
            let mut v = VideoOfferVariant::base("m00_mode0");
            v.negotiator_mode = 0;
            v.formats = 0xFFFF_FFFF;
            v.formats_ext1 = Some(0xFFFF_FFFF);
            v.high_bandwidth = true;
            v.capture_ms = 600;
            v
        },
        {
            let mut v = VideoOfferVariant::base("m02_mode2_dump");
            v.negotiator_mode = 2;
            v.formats = 0xFFFF_FFFF;
            v.formats_ext1 = Some(0xFFFF_FFFF);
            v.high_bandwidth = true;
            v.capture_ms = 600;
            v
        },
        {
            let mut v = VideoOfferVariant::base("m07_mode7_dump");
            v.negotiator_mode = 7;
            v.formats = 0xFFFF_FFFF;
            v.formats_ext1 = Some(0xFFFF_FFFF);
            v.high_bandwidth = true;
            v.capture_ms = 600;
            v
        },
        {
            let mut v = VideoOfferVariant::base("m07_rr6_hts4");
            v.negotiator_mode = 7;
            v.hevc_fls =
                "FLS;MS:-1;LF:-1;LTR;CABAC;POS:0;EOD:1;HTS:4;RR:6;AR:16/9,5/8;XR:16/9,5/8;";
            v.formats = 0xFFFF_FFFF;
            v.formats_ext1 = Some(0xFFFF_FFFF);
            v.high_bandwidth = true;
            v.capture_ms = 600;
            v
        },
        {
            let mut v = VideoOfferVariant::base("m09_mode9");
            v.negotiator_mode = 9;
            v.formats = 0xFFFF_FFFF;
            v.formats_ext1 = Some(0xFFFF_FFFF);
            v.high_bandwidth = true;
            v.capture_ms = 600;
            v
        },
        {
            let mut v = VideoOfferVariant::base("m10_mode10");
            v.negotiator_mode = 10;
            v.formats = 0xFFFF_FFFF;
            v.formats_ext1 = Some(0xFFFF_FFFF);
            v.high_bandwidth = true;
            v.capture_ms = 600;
            v
        },
        {
            let mut v = VideoOfferVariant::base("m11_mode11");
            v.negotiator_mode = 11;
            v.formats = 0xFFFF_FFFF;
            v.formats_ext1 = Some(0xFFFF_FFFF);
            v.high_bandwidth = true;
            v.capture_ms = 600;
            v
        },
        {
            let mut v = VideoOfferVariant::base("m12_mode12");
            v.negotiator_mode = 12;
            v.formats = 0xFFFF_FFFF;
            v.formats_ext1 = Some(0xFFFF_FFFF);
            v.high_bandwidth = true;
            v.capture_ms = 600;
            v
        },
        {
            let mut v = VideoOfferVariant::base("m13_mode13");
            v.negotiator_mode = 13;
            v.formats = 0xFFFF_FFFF;
            v.formats_ext1 = Some(0xFFFF_FFFF);
            v.high_bandwidth = true;
            v.capture_ms = 600;
            v
        },
        {
            let mut v = VideoOfferVariant::base("m14_mode14");
            v.negotiator_mode = 14;
            v.formats = 0xFFFF_FFFF;
            v.formats_ext1 = Some(0xFFFF_FFFF);
            v.high_bandwidth = true;
            v.capture_ms = 600;
            v
        },
        {
            let mut v = VideoOfferVariant::base("m15_mode15");
            v.negotiator_mode = 15;
            v.formats = 0xFFFF_FFFF;
            v.formats_ext1 = Some(0xFFFF_FFFF);
            v.high_bandwidth = true;
            v.capture_ms = 600;
            v
        },
        {
            let mut v = VideoOfferVariant::base("m16_mode16");
            v.negotiator_mode = 16;
            v.formats = 0xFFFF_FFFF;
            v.formats_ext1 = Some(0xFFFF_FFFF);
            v.high_bandwidth = true;
            v.capture_ms = 600;
            v
        },
        {
            let mut v = VideoOfferVariant::base("m17_mode17");
            v.negotiator_mode = 17;
            v.formats = 0xFFFF_FFFF;
            v.formats_ext1 = Some(0xFFFF_FFFF);
            v.high_bandwidth = true;
            v.capture_ms = 600;
            v
        },
        {
            let mut v = VideoOfferVariant::base("m18_mode18");
            v.negotiator_mode = 18;
            v.formats = 0xFFFF_FFFF;
            v.formats_ext1 = Some(0xFFFF_FFFF);
            v.high_bandwidth = true;
            v.capture_ms = 600;
            v
        },
        {
            let mut v = VideoOfferVariant::base("m19_mode19");
            v.negotiator_mode = 19;
            v.formats = 0xFFFF_FFFF;
            v.formats_ext1 = Some(0xFFFF_FFFF);
            v.high_bandwidth = true;
            v.capture_ms = 600;
            v
        },
        {
            let mut v = VideoOfferVariant::base("m20_mode20");
            v.negotiator_mode = 20;
            v.formats = 0xFFFF_FFFF;
            v.formats_ext1 = Some(0xFFFF_FFFF);
            v.high_bandwidth = true;
            v.capture_ms = 600;
            v
        },
    ];

    let mut trials = Vec::with_capacity(variants.len());
    for (idx, var) in variants.iter().enumerate() {
        let mut res = VideoFpsTrialResult {
            label: var.label.to_string(),
            start_ok: false,
            start_error: None,
            negotiated_framerate: None,
            custom_width: None,
            custom_height: None,
            video_resolution: None,
            video_stream_mode: None,
            tx_max_bitrate: None,
            tx_payload_type: None,
            hdr_mode: None,
            tiles_per_frame: None,
            tx_fls: None,
            capture_secs: 0.0,
            rtp_packets: 0,
            rtcp_packets: 0,
            video_frames: 0,
            observed_frame_fps: 0.0,
            median_ts_delta: None,
            min_ts_delta: None,
            max_ts_delta: None,
            ts_derived_fps: None,
            top_ts_deltas: String::new(),
            bitrate_kbps: 0,
            answer_blob_hex: String::new(),
            answer_summary: String::new(),
            stream_config_summary: String::new(),
        };

        let _ =
            tokio::time::timeout(Duration::from_secs(2), display_client.stop_media_stream()).await;
        tokio::time::sleep(Duration::from_millis(120)).await;

        let audio_udp = handle
            .bind_udp(0)
            .await
            .map_err(|e| MirraError::Video(format!("bind audio udp: {e}")))?;
        let video_udp = handle
            .bind_udp(0)
            .await
            .map_err(|e| MirraError::Video(format!("bind video udp: {e}")))?;

        let client_session_id = uuid::Uuid::new_v4();
        let call_info = CallInfoBlob {
            call_id: 1,
            client_version: 1,
            device_type: "Mac".into(),
            framework_version: var.framework_version.into(),
            os_version: var.os_version.into(),
            device_name: Some("Mirra".into()),
            audio_device_uid: None,
        };

        // 1. Start audio session first (required by AVConference screen sharing)
        let audio_call_id = uuid::Uuid::new_v4().to_string().to_uppercase();
        if let Ok(audio_offer) = build_screen_audio_offer(&audio_call_id, &call_info) {
            let audio_params = build_start_audio_parameters(
                &host_ip,
                audio_udp.local_port(),
                &peer_ip,
                0,
                audio_offer,
                var.client_features,
                client_session_id,
            );
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                display_client.start_media_stream(audio_params),
            )
            .await;
        }

        // 2. Build and invoke video start offer
        let our_ssrc: u32 = 0x1D0C_1000 + idx as u32;
        let video_call_id = uuid::Uuid::new_v4().to_string().to_uppercase();
        let video_offer = if var.use_default_idevice_offer {
            build_screen_video_offer(&video_call_id, &call_info, our_ssrc)
                .map_err(|e| MirraError::Video(format!("default video offer: {e}")))?
        } else if var.use_v2_blob {
            let blob = MediaNegotiationBlob::video_offer(our_ssrc)
                .to_negotiator_offer()
                .map_err(|e| MirraError::Video(format!("v2 video offer: {e}")))?;
            wrap_offer_plist(&video_call_id, &call_info, &blob, 5)?
        } else {
            build_custom_video_offer(&video_call_id, &call_info, our_ssrc, var)?
        };

        let mut video_params = build_start_video_parameters(
            &host_ip,
            video_udp.local_port(),
            &peer_ip,
            0,
            video_offer,
            var.client_features,
            1,
            client_session_id,
        );
        if let Some(dm) = var.display_mode_override {
            if let Some(idevice::xpc::XPCObject::Dictionary(opts)) = video_params.get_mut("options")
            {
                let mut d = idevice::xpc::Dictionary::new();
                d.insert("string".into(), idevice::xpc::XPCObject::String(dm.into()));
                opts.insert(
                    "CoreDeviceVideoDisplayMode".into(),
                    idevice::xpc::XPCObject::Dictionary(d),
                );
            }
        }

        let start_res = if var.use_start_video_output {
            tokio::time::timeout(
                Duration::from_secs(4),
                display_client.start_video_output(video_params),
            )
            .await
        } else {
            tokio::time::timeout(
                Duration::from_secs(4),
                display_client.start_media_stream(video_params),
            )
            .await
        };

        match start_res {
            Ok(Ok(resp)) => {
                res.start_ok = true;
                let (summary, blob_hex) = summarize_video_answer(&resp);
                res.answer_summary = summary;
                res.answer_blob_hex = blob_hex;

                if let Ok(Ok(status)) = tokio::time::timeout(
                    Duration::from_secs(2),
                    display_client.get_media_stream_server_status(),
                )
                .await
                {
                    populate_video_stream_config(&status, &mut res);
                }

                // Capture live RTP video packets & measure 24 kHz timestamp deltas
                let capture_start = Instant::now();
                let deadline = capture_start + Duration::from_millis(var.capture_ms);
                let mut peer_port: Option<u16> = None;
                let mut media_ssrc: u32 = 0;
                let mut highest_seq: u32 = 0;
                let mut base_seq: Option<u16> = None;
                let mut frame_counter: u16 = 0;
                let mut fir_seq: u8 = 1;
                let mut requested_kf = false;
                let mut last_frame_ts: Option<u32> = None;
                let mut ts_deltas: Vec<u32> = Vec::with_capacity(512);
                let mut total_bytes: u64 = 0;
                let mut last_rctl = Instant::now();
                let mut last_hid_step = Instant::now();
                let mut hid_phase: u32 = 0;

                while Instant::now() < deadline {
                    if var.inject_hid_scroll && last_hid_step.elapsed() >= Duration::from_millis(16)
                    {
                        last_hid_step = Instant::now();
                        if let Some(ref mut hid) = uhid {
                            // Continuous smooth back-and-forth vertical swipe in the middle of
                            // the screen to force iOS ProMotion 120Hz active animation without
                            // leaving the current scrollable page.
                            let phase = hid_phase % 40;
                            let norm_y = if phase < 20 {
                                0.65 - (phase as f64) * 0.015
                            } else {
                                0.35 + ((phase - 20) as f64) * 0.015
                            };
                            let touching = phase != 19 && phase != 39;
                            let state = if touching {
                                TOUCHSCREEN_STATE_CONTACT
                            } else {
                                TOUCHSCREEN_STATE_RELEASE
                            };
                            let hx = (0.5 * 32767.0) as u16;
                            let hy = (norm_y.clamp(0.1, 0.9) * 32767.0) as u16;
                            let _ = tokio::time::timeout(
                                Duration::from_millis(40),
                                hid.send_touchscreen(state, hx, hy, None),
                            )
                            .await;
                            hid_phase = hid_phase.wrapping_add(1);
                        }
                    }
                    let rem = deadline.saturating_duration_since(Instant::now());
                    let wait = rem.min(Duration::from_millis(50));
                    if let Ok(Ok(dg)) = tokio::time::timeout(wait, video_udp.recv()).await {
                        if peer_port.is_none() && dg.source_port != 0 {
                            peer_port = Some(dg.source_port);
                        }
                        if is_rtcp(&dg.data) {
                            res.rtcp_packets += 1;
                            if let (Some(sr), Some(pp)) =
                                (SenderReport::parse_first(&dg.data), peer_port)
                            {
                                media_ssrc = sr.ssrc;
                                let blocks = [ReportBlock {
                                    source_ssrc: sr.ssrc,
                                    highest_seq,
                                    lsr: sr.ntp_middle,
                                    ..Default::default()
                                }];
                                let pkt = if !requested_kf {
                                    requested_kf = true;
                                    let r = build_keyframe_request(
                                        our_ssrc, "mirra", sr.ssrc, &blocks, fir_seq,
                                    );
                                    fir_seq = fir_seq.wrapping_add(1);
                                    r
                                } else {
                                    build_liveness(our_ssrc, "mirra", &blocks)
                                };
                                let _ = video_udp.send_to(pp, pkt).await;
                            }
                        } else if let Some(pkt) = RtpPacket::parse(&dg.data) {
                            res.rtp_packets += 1;
                            total_bytes += pkt.payload.len() as u64;
                            if pkt.ssrc != 0 {
                                media_ssrc = pkt.ssrc;
                            }
                            if base_seq.is_none() {
                                base_seq = Some(pkt.sequence_number);
                            }
                            highest_seq = pkt.sequence_number as u32;
                            if pkt.marker {
                                res.video_frames += 1;
                                frame_counter = frame_counter.wrapping_add(1);
                                if let Some(prev) = last_frame_ts {
                                    let dt = pkt.timestamp.wrapping_sub(prev);
                                    if dt > 0 && dt < 24_000 {
                                        ts_deltas.push(dt);
                                    }
                                }
                                last_frame_ts = Some(pkt.timestamp);
                                if let Some(pp) = peer_port {
                                    let ack = build_frame_ack(our_ssrc, pkt.timestamp);
                                    let _ = video_udp.send_to(pp, ack).await;
                                }
                            }
                        }
                    }
                    if last_rctl.elapsed() >= Duration::from_millis(50) {
                        last_rctl = Instant::now();
                        if let Some(pp) = peer_port {
                            let clock_ms = (capture_start.elapsed().as_millis() & 0xFFFF) as u16;
                            let rel_seq = base_seq
                                .map(|b| (highest_seq as u16).wrapping_sub(b))
                                .unwrap_or(0);
                            let rctl = build_rctl(our_ssrc, clock_ms, frame_counter, rel_seq);
                            let _ = video_udp.send_to(pp, rctl).await;
                            if !requested_kf && media_ssrc != 0 {
                                requested_kf = true;
                                let kf = build_keyframe_request(
                                    our_ssrc,
                                    "mirra",
                                    media_ssrc,
                                    &[],
                                    fir_seq,
                                );
                                fir_seq = fir_seq.wrapping_add(1);
                                let _ = video_udp.send_to(pp, kf).await;
                            }
                        }
                    }
                }

                if var.inject_hid_scroll {
                    if let Some(ref mut hid) = uhid {
                        let _ = tokio::time::timeout(
                            Duration::from_millis(80),
                            hid.send_touchscreen(TOUCHSCREEN_STATE_RELEASE, 16384, 16384, None),
                        )
                        .await;
                    }
                }
                let elapsed = capture_start.elapsed().as_secs_f32().max(0.001);
                res.capture_secs = elapsed;
                res.observed_frame_fps = res.video_frames as f32 / elapsed;
                res.bitrate_kbps = ((total_bytes as f64 * 8.0) / (elapsed as f64 * 1000.0)) as u32;

                if !ts_deltas.is_empty() {
                    let mut sorted = ts_deltas.clone();
                    sorted.sort_unstable();
                    let min = sorted[0];
                    let max = sorted[sorted.len() - 1];
                    let med = sorted[sorted.len() / 2];
                    res.min_ts_delta = Some(min);
                    res.median_ts_delta = Some(med);
                    res.max_ts_delta = Some(max);
                    if med > 0 {
                        res.ts_derived_fps = Some(24_000.0 / med as f32);
                    }
                    let mut counts: BTreeMap<u32, u32> = BTreeMap::new();
                    for d in &ts_deltas {
                        *counts.entry(*d).or_insert(0) += 1;
                    }
                    let mut top: Vec<(u32, u32)> = counts.into_iter().collect();
                    top.sort_by_key(|a| std::cmp::Reverse(a.1));
                    res.top_ts_deltas = top
                        .into_iter()
                        .take(5)
                        .map(|(d, c)| format!("{d}x{c}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                }
            }
            Ok(Err(e)) => {
                res.start_error = Some(summarize_err(&e.to_string()));
            }
            Err(_) => {
                res.start_error = Some("timeout (4s)".to_string());
            }
        }

        info!(
            "[video_fps_probe] {}: ok={}, negotiated_fps={:?}, res={:?}x{:?}, max_br={:?}, frames={}, obs_fps={:.1}, ts_med={:?} ({:?} fps)",
            res.label,
            res.start_ok,
            res.negotiated_framerate,
            res.custom_width,
            res.custom_height,
            res.tx_max_bitrate,
            res.video_frames,
            res.observed_frame_fps,
            res.median_ts_delta,
            res.ts_derived_fps,
        );
        trials.push(res);
    }

    let _ = tokio::time::timeout(Duration::from_secs(2), display_client.stop_media_stream()).await;

    Ok(VideoFpsProbeReport {
        support_info,
        trials,
    })
}

fn populate_video_stream_config(status: &plist::Value, out: &mut VideoFpsTrialResult) {
    let Some(sessions) = status
        .as_dictionary()
        .and_then(|d| d.get("sessions"))
        .and_then(|v| v.as_array())
    else {
        return;
    };
    for sess in sessions {
        let Some(conn) = sess
            .as_dictionary()
            .and_then(|d| d.get("connection"))
            .and_then(|v| v.as_dictionary())
        else {
            continue;
        };
        if conn.get("type").and_then(|v| v.as_string()) != Some("video") {
            continue;
        }
        if let Some(sc) = conn.get("streamConfig").and_then(|v| v.as_dictionary()) {
            out.negotiated_framerate = sc.get("Framerate").and_then(|v| v.as_signed_integer());
            out.custom_width = sc.get("CustomWidth").and_then(|v| v.as_signed_integer());
            out.custom_height = sc.get("CustomHeight").and_then(|v| v.as_signed_integer());
            out.video_resolution = sc
                .get("VideoResolution")
                .and_then(|v| v.as_signed_integer());
            out.video_stream_mode = sc
                .get("VideoStreamMode")
                .and_then(|v| v.as_signed_integer());
            out.tx_max_bitrate = sc.get("TXMaxBitrate").and_then(|v| v.as_signed_integer());
            out.tx_payload_type = sc.get("TxPayloadType").and_then(|v| v.as_signed_integer());
            out.hdr_mode = sc.get("HDRMode").and_then(|v| v.as_signed_integer());
            out.tiles_per_frame = sc.get("TilesPerFrame").and_then(|v| v.as_signed_integer());
            out.tx_fls = sc
                .get("TxCodecFeatureListString")
                .and_then(|v| v.as_string())
                .map(|s| s.to_string());

            let mut pairs: Vec<String> = sc
                .iter()
                .map(|(k, v)| match v {
                    plist::Value::Data(d) => format!("{k}=<{}B>", d.len()),
                    _ => format!("{k}={v:?}"),
                })
                .collect();
            pairs.sort();
            out.stream_config_summary = pairs.join(", ");
            break;
        }
    }
}

fn summarize_video_answer(val: &plist::Value) -> (String, String) {
    let mut blob_hex = String::new();
    let Some(dict) = val.as_dictionary() else {
        return (format!("{val:?}"), blob_hex);
    };
    let mut parts = Vec::new();
    for (k, v) in dict {
        match v {
            plist::Value::Data(bytes) if bytes.starts_with(b"bplist") => {
                if let Ok(inner) = plist::from_bytes::<plist::Value>(bytes) {
                    if let Some(idict) = inner.as_dictionary() {
                        let mut iparts = Vec::new();
                        for (ik, iv) in idict {
                            match iv {
                                plist::Value::Data(ib)
                                    if ik == "avcMediaStreamNegotiatorMediaBlob" =>
                                {
                                    blob_hex = ib.iter().map(|b| format!("{b:02X}")).collect();
                                    iparts.push(format!("{ik}=<{}B>", ib.len()));
                                }
                                plist::Value::Data(ib) => {
                                    let hex: String =
                                        ib.iter().map(|b| format!("{b:02X}")).collect();
                                    iparts.push(format!("{ik}=<{}B:{hex}>", ib.len()));
                                }
                                _ => iparts.push(format!("{ik}={iv:?}")),
                            }
                        }
                        iparts.sort();
                        parts.push(format!("{k}={{{}}}", iparts.join(", ")));
                        continue;
                    }
                }
                parts.push(format!("{k}=<{}B>", bytes.len()));
            }
            plist::Value::Data(bytes) => parts.push(format!("{k}=<{}B>", bytes.len())),
            _ => parts.push(format!("{k}={v:?}")),
        }
    }
    parts.sort();
    (parts.join("; "), blob_hex)
}

fn summarize_err(raw: &str) -> String {
    let code = raw
        .find("\"code\": Integer(")
        .and_then(|i| {
            let rest = &raw[i + 16..];
            rest.find(')').map(|e| &rest[..e])
        })
        .unwrap_or("?");
    let desc = raw
        .find("\"NSLocalizedDescription\": String(\"")
        .and_then(|i| {
            let rest = &raw[i + 34..];
            rest.find("\")").map(|e| &rest[..e])
        })
        .unwrap_or("");
    if desc.is_empty() {
        format!("code={code}")
    } else {
        format!("code={code} ({desc})")
    }
}

// =============================================================================
// Self-contained VCMediaNegotiationBlob Video Offer Builder (zero extra crates)
// =============================================================================

fn push_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let byte = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            break;
        } else {
            out.push(byte | 0x80);
        }
    }
}

fn push_uint_field(out: &mut Vec<u8>, field: u32, v: u64) {
    push_varint(out, (field as u64) << 3);
    push_varint(out, v);
}

fn push_bytes_field(out: &mut Vec<u8>, field: u32, data: &[u8]) {
    push_varint(out, ((field as u64) << 3) | 2);
    push_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

fn push_format_desc(
    out: &mut Vec<u8>,
    variant: u64,
    formats: u64,
    preferred: u64,
    formats_ext1: Option<u64>,
    preferred_ext1: Option<u64>,
) {
    let mut m = Vec::with_capacity(32);
    push_uint_field(&mut m, 1, 1);
    push_uint_field(&mut m, 2, variant);
    push_uint_field(&mut m, 3, formats);
    push_uint_field(&mut m, 4, preferred);
    if let Some(ext1) = formats_ext1 {
        push_uint_field(&mut m, 5, ext1);
    }
    if let Some(pext1) = preferred_ext1 {
        push_uint_field(&mut m, 6, pext1);
    }
    push_bytes_field(out, 2, &m);
}

fn build_custom_video_media_blob(
    session_id: u32,
    ntp_time: u64,
    var: &VideoOfferVariant,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(512);
    push_uint_field(&mut out, 1, 1);
    push_uint_field(&mut out, 2, 1);

    // Field 5: screenSettings (VCMediaNegotiationBlobVideoSettings)
    let mut screen = Vec::with_capacity(256);
    push_uint_field(&mut screen, 1, session_id as u64);
    push_uint_field(&mut screen, 2, 0);

    // H.264 (PT 123)
    let mut h264 = Vec::with_capacity(96);
    push_uint_field(&mut h264, 1, 123);
    push_format_desc(&mut h264, 1, 0xc3c3, 0, None, None);
    push_format_desc(&mut h264, 2, 0xc3c3, 0, None, None);
    push_format_desc(&mut h264, 1, 0xc3c3, 0, None, None);
    push_format_desc(&mut h264, 2, 0xc3c3, 0, None, None);
    push_bytes_field(&mut h264, 3, b"FLS;SW:1;");
    push_uint_field(&mut h264, 4, 1);
    push_bytes_field(&mut screen, 3, &h264);

    // HEVC (PT 100)
    let mut hevc = Vec::with_capacity(160);
    push_uint_field(&mut hevc, 1, 100);
    push_format_desc(
        &mut hevc,
        1,
        var.formats,
        var.preferred_format,
        var.formats_ext1,
        var.preferred_format_ext1,
    );
    push_format_desc(
        &mut hevc,
        2,
        var.formats,
        var.preferred_format,
        var.formats_ext1,
        var.preferred_format_ext1,
    );
    push_bytes_field(&mut hevc, 3, var.hevc_fls.as_bytes());
    push_uint_field(&mut hevc, 4, var.param_set);
    push_bytes_field(&mut screen, 3, &hevc);

    push_uint_field(&mut screen, 7, 1);
    push_uint_field(&mut screen, 8, var.screen_f8);
    push_uint_field(&mut screen, 12, 1);
    push_bytes_field(&mut out, 5, &screen);

    // Shared tail
    push_bytes_field(&mut out, 6, b"Viceroy 1.7.0");
    push_uint_field(&mut out, 8, 0);
    let params: [(u64, u64, Option<u64>); 10] = if var.high_bandwidth {
        [
            (0, 40_000_000, Some(0x18000)),
            (4074, 0, Some(0x4000)),
            (0, 100_000_000, Some(0x40000)),
            (0, 60_000_000, Some(0x3000)),
            (16, 4100, None),
            (0, 20_000_000, Some(0x20000)),
            (4, 6500, None),
            (0, 120_000_000, Some(0x100000)),
            (1, 299, None),
            (0, 100_000_000, Some(0x80000)),
        ]
    } else {
        [
            (0, 20_000_000, Some(0x18000)),
            (4074, 0, Some(0x4000)),
            (0, 60_000_000, Some(0x40000)),
            (0, 40_000_000, Some(0x3000)),
            (16, 4100, None),
            (0, 6_000_000, Some(0x20000)),
            (4, 6500, None),
            (0, 100_000_000, Some(0x100000)),
            (1, 299, None),
            (0, 75_000_000, Some(0x80000)),
        ]
    };
    for (id, val, flags) in params {
        let mut p = Vec::with_capacity(24);
        push_uint_field(&mut p, 1, id);
        push_uint_field(&mut p, 2, val);
        if let Some(fl) = flags {
            push_uint_field(&mut p, 3, fl);
        }
        push_bytes_field(&mut out, 9, &p);
    }
    push_uint_field(&mut out, 13, ntp_time);
    push_uint_field(&mut out, 14, 2);
    push_uint_field(&mut out, 16, 0);
    push_uint_field(&mut out, 18, 1);
    out
}

fn zlib_wrap_stored(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + 16);
    out.push(0x78);
    out.push(0x01);
    let mut offset = 0usize;
    loop {
        let rem = raw.len().saturating_sub(offset);
        let chunk_len = rem.min(65535);
        let is_final = offset + chunk_len >= raw.len();
        out.push(if is_final { 0x01 } else { 0x00 });
        let len_u16 = chunk_len as u16;
        out.extend_from_slice(&len_u16.to_le_bytes());
        out.extend_from_slice(&(!len_u16).to_le_bytes());
        out.extend_from_slice(&raw[offset..offset + chunk_len]);
        offset += chunk_len;
        if is_final {
            break;
        }
    }
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in raw {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    let adler = (b << 16) | a;
    out.extend_from_slice(&adler.to_be_bytes());
    out
}

fn ntp_now() -> u64 {
    const UNIX_TO_NTP: u64 = 2_208_988_800;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() + UNIX_TO_NTP;
    let frac = ((now.subsec_nanos() as u64) << 32) / 1_000_000_000;
    (secs << 32) | frac
}

fn build_custom_video_offer(
    call_id: &str,
    call_info: &CallInfoBlob,
    ssrc: u32,
    var: &VideoOfferVariant,
) -> Result<Vec<u8>> {
    let raw_blob = build_custom_video_media_blob(ssrc, ntp_now(), var);
    let compressed = zlib_wrap_stored(&raw_blob);
    wrap_offer_plist(call_id, call_info, &compressed, var.negotiator_mode)
}

fn wrap_offer_plist(
    call_id: &str,
    call_info: &CallInfoBlob,
    compressed_blob: &[u8],
    mode: i64,
) -> Result<Vec<u8>> {
    let mut dict = plist::Dictionary::new();
    dict.insert(
        "avcMediaStreamOptionCallID".into(),
        plist::Value::String(call_id.into()),
    );
    dict.insert(
        "avcMediaStreamNegotiatorMediaBlob".into(),
        plist::Value::Data(compressed_blob.to_vec()),
    );
    dict.insert(
        "avcMediaStreamNegotiatorMode".into(),
        plist::Value::Integer(mode.into()),
    );
    dict.insert(
        "avcMediaStreamOptionRemoteEndpointInfo".into(),
        plist::Value::Data(call_info.encode()),
    );

    let mut out = Vec::new();
    plist::to_writer_binary(&mut out, &plist::Value::Dictionary(dict)).map_err(|e| {
        MirraError::Protocol {
            stage: "video_fps_probe::encode_offer".into(),
            message: e.to_string(),
        }
    })?;
    Ok(out)
}
