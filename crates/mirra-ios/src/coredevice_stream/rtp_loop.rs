use super::MAX_COMPRESSED_QUEUE_BYTES;
use idevice::services::core_device::display_stream::{
    build_frame_ack, build_keyframe_request, build_liveness, build_rctl, is_rtcp,
    DisplayServiceClient, HevcDepacketizer, ReportBlock, RtpPacket, SenderReport,
};
use idevice::tcp::handle::{AdapterHandle, UdpSocketHandle};
use idevice::ReadWrite;
use mirra_core::{
    classify_network_health, inspect_hevc_annex_b, AvSyncTracker, ClockAnchor,
    CompressedAccessUnit, CoreDeviceAudioPacket, RtcpSrClockMapper, RtpNetworkStats,
    TelemetryTracker, TimestampProvenance,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

/// Classifies an incoming 16-bit RTP sequence number relative to the last accepted sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RtpSeqOrder {
    /// Expected next sequence number (or first packet of the stream).
    InOrder,
    /// Duplicate or late out-of-order packet behind the frontier; ignore without flushing decoder.
    DuplicateOrLate,
    /// Genuine forward sequence gap indicating one or more lost packets.
    ForwardGap { lost: u16 },
}

#[inline]
pub(crate) fn classify_rtp_sequence(prev_seq: Option<u16>, seq: u16) -> RtpSeqOrder {
    let Some(prev) = prev_seq else {
        return RtpSeqOrder::InOrder;
    };
    let expected = prev.wrapping_add(1);
    if seq == expected {
        return RtpSeqOrder::InOrder;
    }
    let diff = seq.wrapping_sub(expected) as i16;
    if diff < 0 {
        RtpSeqOrder::DuplicateOrLate
    } else {
        RtpSeqOrder::ForwardGap { lost: diff as u16 }
    }
}

const FIR_MIN_INTERVAL: Duration = Duration::from_millis(150);
const RECOVERY_FIR_INTERVAL: Duration = Duration::from_millis(250);
const MAX_IN_WINDOW_REORDER_BEHIND: u16 = 16;

enum OutboundUdp {
    Video(u16, Vec<u8>),
    Audio(u16, Vec<u8>),
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_rtp_av_pump(
    keepalive: Option<Box<dyn std::any::Any + Send>>,
    display_client: DisplayServiceClient<Box<dyn ReadWrite>>,
    handle: AdapterHandle,
    video_udp: UdpSocketHandle,
    audio_udp: UdpSocketHandle,
    initial_peer_port: Option<u16>,
    our_ssrc: u32,
    hevc_tx: mpsc::Sender<CompressedAccessUnit>,
    audio_tx: mpsc::Sender<CoreDeviceAudioPacket>,
    hevc_queued_bytes_prod: Arc<AtomicUsize>,
    av_sync_stream: AvSyncTracker,
    awaiting_keyframe: Arc<AtomicBool>,
    force_fir: Arc<AtomicBool>,
    stream_telemetry: TelemetryTracker,
    mut stop_rx: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        let _keep_control = keepalive;
        let mut display_client = display_client;
        let _keep_handle = handle;
        let video_udp = Arc::new(video_udp);
        let audio_udp = Arc::new(audio_udp);

        // Decouple outbound UDP control packets (FrameAck, RCTL, RTCP RR, FIR) onto a dedicated
        // async sender task so Wi-Fi CdTunnel TCP write backpressure NEVER stalls inbound RTP recv!
        let (outbound_tx, mut outbound_rx) = mpsc::channel::<OutboundUdp>(48);
        let outbound_dead = Arc::new(AtomicBool::new(false));
        let v_udp_tx = Arc::clone(&video_udp);
        let a_udp_tx = Arc::clone(&audio_udp);
        let dead_flag = Arc::clone(&outbound_dead);
        let mut out_stop_rx = stop_rx.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    changed = out_stop_rx.changed() => {
                        if changed.is_err() || *out_stop_rx.borrow() {
                            break;
                        }
                    }
                    maybe = outbound_rx.recv() => {
                        let Some(msg) = maybe else { break };
                        let res = match msg {
                            OutboundUdp::Video(port, data) => v_udp_tx.send_to(port, data).await,
                            OutboundUdp::Audio(port, data) => a_udp_tx.send_to(port, data).await,
                        };
                        if res.is_err() {
                            dead_flag.store(true, Ordering::Release);
                            break;
                        }
                    }
                }
            }
        });
        let send_video_ctrl = |port: u16, data: Vec<u8>| {
            let _ = outbound_tx.try_send(OutboundUdp::Video(port, data));
        };
        let send_audio_ctrl = |port: u16, data: Vec<u8>| {
            let _ = outbound_tx.try_send(OutboundUdp::Audio(port, data));
        };
        let mut rctl_tick_count: u64 = 0;

        let mut depacketizer = HevcDepacketizer::new();
        let mut video_sr_mapper = RtcpSrClockMapper::new(24_000);
        let mut audio_sr_mapper = RtcpSrClockMapper::new(48_000);
        let mut video_net_stats = RtpNetworkStats::new(24_000);
        let mut audio_net_stats = RtpNetworkStats::new(48_000);
        let mut prev_discontinuities_tick: u64 = 0;
        let mut peer_port: Option<u16> = initial_peer_port;
        let mut audio_peer_port: Option<u16> = None;
        let mut media_ssrc: u32 = 0;
        let mut base_seq: Option<u16> = None;
        let mut prev_seq: Option<u16> = None;
        let mut highest_seq_u16: u16 = 0;
        let mut highest_seq: u32 = 0;
        let mut frame_count: u16 = 0;
        let mut fir_seq: u8 = 1;
        let mut last_lsr: u32 = 0;
        let mut last_audio_ts: Option<u32> = None;
        let mut logged_first_audio_rtp = false;
        let mut logged_audio_active_payload = false;
        let mut logged_audio_ts_delta = false;
        let mut last_video_frame_ts: Option<u32> = None;
        let mut logged_video_ts_samples = 0u32;
        let mut requested_initial_keyframe = false;
        let mut pending_discontinuity = false;
        let mut next_au_cap: usize = 96 * 1024;
        let mut pending_au: Vec<u8> = Vec::with_capacity(next_au_cap);
        let session_start = Instant::now();
        // + VFR-safe watchdog:
        // - `last_video_channel_rx_at` tracks ANY traffic on `video_udp` (Video RTCP SR + Video RTP),
        //   and is NEVER reset by `audio_udp` (so audio RTCP cannot mask a dead video channel).
        // - `last_video_frame_rx_at` tracks completed video frames (`pkt.marker`) so a startup stall
        //   (RTCP alive but zero initial video frames after handoff) still triggers recovery, while a
        //   static iPhone VFR screen (Video RTCP SR alive after frames started) is never killed falsely.
        let mut last_video_channel_rx_at = Instant::now();
        let mut last_video_frame_rx_at = Instant::now();
        let mut last_fir_at = Instant::now() - Duration::from_secs(5);

        let mut rctl_tick = tokio::time::interval(Duration::from_millis(50));
        rctl_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        let mut liveness_tick = tokio::time::interval(Duration::from_secs(1));
        liveness_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                biased;
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        break;
                    }
                }
                audio_res = audio_udp.recv() => {
                    if let Ok(dg) = audio_res {
                        if audio_peer_port.is_none() && dg.source_port != 0 {
                            audio_peer_port = Some(dg.source_port);
                        }
                        if is_rtcp(&dg.data) {
                            let rx_now = Instant::now();
                            let _ = audio_sr_mapper.update_from_rtcp(&dg.data);
                            if let (Some(sr), Some(ap)) = (SenderReport::parse_first(&dg.data), audio_peer_port) {
                                audio_net_stats.on_sender_report(sr.ntp_middle, rx_now);
                                let am = audio_net_stats.take_report_metrics(rx_now);
                                let blocks = [ReportBlock {
                                    source_ssrc: sr.ssrc,
                                    fraction_lost: am.fraction_lost,
                                    cumulative_lost: (am.cumulative_lost.max(0) as u32) & 0x00FF_FFFF,
                                    highest_seq: am.extended_highest_seq,
                                    jitter: am.jitter_ticks,
                                    lsr: sr.ntp_middle,
                                    dlsr: am.dlsr,
                                }];
                                send_audio_ctrl(ap, build_liveness(our_ssrc + 1, "mirra", &blocks));
                            }
                        } else if let Some(apkt) = RtpPacket::parse(&dg.data) {
                            let rx_now = Instant::now();
                            audio_net_stats.on_rtp_packet(apkt.sequence_number, apkt.timestamp, rx_now);
                            if apkt.payload.len() > 8 {
                                stream_telemetry.record_audio_active_packet();
                            }
                            // CoreDevice audio discovery probe: observe real RTP audio payload metadata
                            // (zero `snapshot()` Mutex lock/sort on hot 100pkt/s audio path!)
                            let ts_delta = last_audio_ts.map(|p| apkt.timestamp.wrapping_sub(p));
                            last_audio_ts = Some(apkt.timestamp);
                            if !logged_first_audio_rtp {
                                logged_first_audio_rtp = true;
                                let head_hex: String = apkt
                                    .payload
                                    .iter()
                                    .take(16)
                                    .map(|b| format!("{b:02X}"))
                                    .collect::<Vec<_>>()
                                    .join(" ");
                                info!(
                                    "P08 CoreDevice audio RTP first: pt={}, ssrc=0x{:08X}, ts={}, payload={}B, head=[{}]",
                                    apkt.payload_type, apkt.ssrc, apkt.timestamp, apkt.payload.len(), head_hex
                                );
                            } else if !logged_audio_ts_delta {
                                if let Some(dt) = ts_delta {
                                    if dt > 0 {
                                        logged_audio_ts_delta = true;
                                        info!(
                                            "P08 CoreDevice audio RTP cadence: pt={}, ts_delta={} ticks, payload={}B",
                                            apkt.payload_type, dt, apkt.payload.len()
                                        );
                                    }
                                }
                            }
                            if !logged_audio_active_payload && apkt.payload.len() > 8 {
                                logged_audio_active_payload = true;
                                let head_hex: String = apkt
                                    .payload
                                    .iter()
                                    .take(24)
                                    .map(|b| format!("{b:02X}"))
                                    .collect::<Vec<_>>()
                                    .join(" ");
                                info!(
                                    "P08 CoreDevice audio ACTIVE payload observed: pt={}, ts_delta={:?}, payload={}B, head=[{}]",
                                    apkt.payload_type, ts_delta, apkt.payload.len(), head_hex
                                );
                            }
                            stream_telemetry.record_audio_rtp_packet(apkt.payload_type);
                            if !apkt.payload.is_empty() {
                                // Non-blocking try_send: audio must NEVER stall video RTP or HID!
                                if audio_tx
                                    .try_send(CoreDeviceAudioPacket {
                                        payload_type: apkt.payload_type,
                                        sequence_number: apkt.sequence_number,
                                        timestamp: apkt.timestamp,
                                        received_at: Instant::now(),
                                        ntp_media_time_us: audio_sr_mapper
                                            .rtp_to_ntp_us(apkt.timestamp),
                                        payload: apkt.payload.to_vec(),
                                    })
                                    .is_err()
                                {
                                    stream_telemetry.record_audio_channel_drop();
                                }
                            }
                        }
                    }
                }
                res = video_udp.recv() => {
                    let Ok(dg) = res else { break };
                    let rx_now = Instant::now();
                    last_video_channel_rx_at = rx_now;
                    stream_telemetry.record_video_channel_rx();
                    if peer_port.is_none() && dg.source_port != 0 {
                        peer_port = Some(dg.source_port);
                    }
                    let data = &dg.data;
                    if is_rtcp(data) {
                        let _ = video_sr_mapper.update_from_rtcp(data);
                        if let Some(sr) = SenderReport::parse_first(data) {
                            media_ssrc = sr.ssrc;
                            last_lsr = sr.ntp_middle;
                            video_net_stats.on_sender_report(sr.ntp_middle, rx_now);
                            if let Some(pp) = peer_port {
                                let vm = video_net_stats.take_report_metrics(rx_now);
                                let blocks = [ReportBlock {
                                    source_ssrc: sr.ssrc,
                                    fraction_lost: vm.fraction_lost,
                                    cumulative_lost: (vm.cumulative_lost.max(0) as u32) & 0x00FF_FFFF,
                                    highest_seq: vm.extended_highest_seq.max(highest_seq),
                                    jitter: vm.jitter_ticks,
                                    lsr: sr.ntp_middle,
                                    dlsr: vm.dlsr,
                                }];
                                let reply = if !requested_initial_keyframe || !depacketizer.has_parameter_sets() {
                                    requested_initial_keyframe = true;
                                    let r = build_keyframe_request(our_ssrc, "mirra", sr.ssrc, &blocks, fir_seq);
                                    fir_seq = fir_seq.wrapping_add(1);
                                    last_fir_at = rx_now;
                                    r
                                } else {
                                    build_liveness(our_ssrc, "mirra", &blocks)
                                };
                                send_video_ctrl(pp, reply);
                            }
                        }
                        continue;
                    }

                    if let Some(pkt) = RtpPacket::parse(data) {
                        video_net_stats.on_rtp_packet(pkt.sequence_number, pkt.timestamp, rx_now);
                        if pkt.ssrc != 0 {
                            media_ssrc = pkt.ssrc;
                        }
                        if base_seq.is_none() {
                            base_seq = Some(pkt.sequence_number);
                        }
                        // Distinguish duplicate/late packets from genuine forward packet loss so
                        // minor Wi-Fi reordering/duplication NEVER flushes the WMF decoder.
                        let mut advance_frontier = true;
                        match classify_rtp_sequence(prev_seq, pkt.sequence_number) {
                            RtpSeqOrder::InOrder => {}
                            RtpSeqOrder::DuplicateOrLate => {
                                let behind = prev_seq
                                    .map(|p| p.wrapping_sub(pkt.sequence_number))
                                    .unwrap_or(0);
                                if (1..=MAX_IN_WINDOW_REORDER_BEHIND).contains(&behind) {
                                    // Mild Wi-Fi reordering inside HevcDepacketizer's 32-pkt reorder window:
                                    // feed to depacketizer so buffered future packets can drain cleanly without
                                    // regressing `prev_seq` or triggering a false discontinuity.
                                    advance_frontier = false;
                                } else {
                                    debug!(
                                        "Ignoring duplicate/late video RTP seq {} (frontier={:?})",
                                        pkt.sequence_number, prev_seq
                                    );
                                    continue;
                                }
                            }
                            RtpSeqOrder::ForwardGap { lost } => {
                                debug!(
                                    "CoreDevice RTP forward gap ({} packet(s) lost before seq {}) -> marking discontinuity & requesting IDR refresh",
                                    lost, pkt.sequence_number
                                );
                                if !pending_au.is_empty() {
                                    pending_au.clear();
                                    stream_telemetry.record_compressed_drop();
                                }
                                pending_discontinuity = true;
                                awaiting_keyframe.store(true, Ordering::Release);
                                stream_telemetry.record_discontinuity();
                                if let Some(pp) = peer_port {
                                    if media_ssrc != 0 && last_fir_at.elapsed() >= FIR_MIN_INTERVAL {
                                        let p = build_keyframe_request(our_ssrc, "mirra", media_ssrc, &[], fir_seq);
                                        fir_seq = fir_seq.wrapping_add(1);
                                        last_fir_at = Instant::now();
                                        send_video_ctrl(pp, p);
                                    }
                                }
                            }
                        }
                        if advance_frontier {
                            prev_seq = Some(pkt.sequence_number);
                            highest_seq_u16 = pkt.sequence_number;
                            highest_seq = pkt.sequence_number as u32;
                        }

                        depacketizer.push(pkt.sequence_number, pkt.timestamp, pkt.payload);
                        let chunk = depacketizer.take_output();
                        if !chunk.is_empty() {
                            pending_au.extend_from_slice(&chunk);
                        }

                        // Marker bit marks end of a video frame: send per-frame ACK & enqueue bounded AU to WMF
                        if pkt.marker {
                            if let Some(prev_vts) = last_video_frame_ts {
                                let vdt = pkt.timestamp.wrapping_sub(prev_vts);
                                if vdt > 0 && logged_video_ts_samples < 3 {
                                    logged_video_ts_samples += 1;
                                    debug!(
                                        "CoreDevice video RTP frame delta #{}: pt={}, ts_delta={} ticks",
                                        logged_video_ts_samples, pkt.payload_type, vdt
                                    );
                                }
                            }
                            last_video_frame_ts = Some(pkt.timestamp);
                            last_video_frame_rx_at = Instant::now();
                            let v_ntp_us = video_sr_mapper.rtp_to_ntp_us(pkt.timestamp);
                            if !av_sync_stream.is_present_video_clock_active() {
                                if let Some(ntp_us) = v_ntp_us {
                                    let epoch = stream_telemetry.session_epoch().max(1);
                                    let dec = av_sync_stream.update_video(ClockAnchor {
                                        epoch,
                                        provenance: TimestampProvenance::SourceTicks { clock_hz: 24_000 },
                                        media_time_us: ntp_us,
                                        host_time_us: av_sync_stream.host_time_us_at(last_video_frame_rx_at),
                                    });
                                    stream_telemetry.set_av_sync_full(
                                        dec.state.as_str(),
                                        dec.offset_ms,
                                        Some(dec.drift_ppm),
                                    );
                                }
                            }
                            frame_count = frame_count.wrapping_add(1);
                            let mut allow_frame_ack =
                                !pending_discontinuity && !awaiting_keyframe.load(Ordering::Acquire);
                            if !pending_au.is_empty() {
                                let au_len = pending_au.len();
                                // Adaptively pre-size the replacement buffer to avoid 5-7 reallocs/frame
                                next_au_cap = ((next_au_cap * 3 + au_len + 8192) / 4)
                                    .clamp(64 * 1024, 256 * 1024);
                                let au_bytes = std::mem::replace(
                                    &mut pending_au,
                                    Vec::with_capacity(next_au_cap),
                                );
                                let flags = inspect_hevc_annex_b(&au_bytes);
                                if flags.is_irap {
                                    allow_frame_ack = true;
                                }
                                let cur_bytes = hevc_queued_bytes_prod.load(Ordering::Acquire);
                                let over_budget = cur_bytes.saturating_add(au_len) > MAX_COMPRESSED_QUEUE_BYTES
                                    && !flags.is_irap;

                                if over_budget {
                                    allow_frame_ack = false;
                                    pending_discontinuity = true;
                                    awaiting_keyframe.store(true, Ordering::Release);
                                    stream_telemetry.record_compressed_drop();
                                    stream_telemetry.record_discontinuity();
                                    if let Some(pp) = peer_port {
                                        if media_ssrc != 0 && last_fir_at.elapsed() >= FIR_MIN_INTERVAL {
                                            let p = build_keyframe_request(our_ssrc, "mirra", media_ssrc, &[], fir_seq);
                                            fir_seq = fir_seq.wrapping_add(1);
                                            last_fir_at = Instant::now();
                                            send_video_ctrl(pp, p);
                                        }
                                    }
                                } else {
                                    let unit = CompressedAccessUnit {
                                        data: au_bytes,
                                        rtp_timestamp: Some(pkt.timestamp),
                                        ntp_media_time_us: v_ntp_us,
                                        ingress_at: last_video_frame_rx_at,
                                        is_keyframe: flags.is_irap,
                                        has_param_sets: flags.has_all_param_sets(),
                                        discontinuity: pending_discontinuity,
                                    };
                                    match hevc_tx.try_send(unit) {
                                        Ok(()) => {
                                            pending_discontinuity = false;
                                            hevc_queued_bytes_prod.fetch_add(au_len, Ordering::AcqRel);
                                        }
                                        Err(_) => {
                                            // Queue full: mark discontinuity so decoder flushes & waits for a clean IDR
                                            allow_frame_ack = false;
                                            pending_discontinuity = true;
                                            awaiting_keyframe.store(true, Ordering::Release);
                                            stream_telemetry.record_compressed_drop();
                                            stream_telemetry.record_discontinuity();
                                            if let Some(pp) = peer_port {
                                                if media_ssrc != 0 && last_fir_at.elapsed() >= FIR_MIN_INTERVAL {
                                                    let p = build_keyframe_request(our_ssrc, "mirra", media_ssrc, &[], fir_seq);
                                                    fir_seq = fir_seq.wrapping_add(1);
                                                    last_fir_at = Instant::now();
                                                    send_video_ctrl(pp, p);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            if allow_frame_ack {
                                if let Some(pp) = peer_port {
                                    let ack = build_frame_ack(our_ssrc, pkt.timestamp);
                                    send_video_ctrl(pp, ack);
                                }
                            }
                        }
                    }
                }
                _ = rctl_tick.tick() => {
                    if outbound_dead.load(Ordering::Acquire) {
                        warn!("CoreDevice outbound UDP sender reported tunnel closed -> exiting stream");
                        break;
                    }
                    rctl_tick_count = rctl_tick_count.wrapping_add(1);
                    // Periodic 50ms RCTL receiver-control report required by Apple AVConference
                    if let Some(pp) = peer_port {
                        let clock_ms = (session_start.elapsed().as_millis() & 0xFFFF) as u16;
                        let rel_seq = base_seq
                            .map(|b| highest_seq_u16.wrapping_sub(b))
                            .unwrap_or(0);
                        let rctl = build_rctl(our_ssrc, clock_ms, frame_count, rel_seq);
                        send_video_ctrl(pp, rctl);

                        let forced_fir = force_fir.swap(false, Ordering::AcqRel);
                        // Periodic 250ms FIR retry while HevcRecoveryGate is waiting for a clean IDR,
                        // or immediate FIR burst requested by proactive VFR freeze detector.
                        if (forced_fir
                            || (awaiting_keyframe.load(Ordering::Acquire)
                                && last_fir_at.elapsed() >= RECOVERY_FIR_INTERVAL))
                            && media_ssrc != 0
                        {
                            let now = Instant::now();
                            let vm = video_net_stats.take_report_metrics(now);
                            let blocks = [ReportBlock {
                                source_ssrc: media_ssrc,
                                fraction_lost: vm.fraction_lost,
                                cumulative_lost: (vm.cumulative_lost.max(0) as u32) & 0x00FF_FFFF,
                                highest_seq: vm.extended_highest_seq.max(highest_seq),
                                jitter: vm.jitter_ticks,
                                lsr: last_lsr,
                                dlsr: vm.dlsr,
                            }];
                            let kf_req = build_keyframe_request(
                                our_ssrc,
                                "mirra",
                                media_ssrc,
                                &blocks,
                                fir_seq,
                            );
                            fir_seq = fir_seq.wrapping_add(1);
                            last_fir_at = now;
                            send_video_ctrl(pp, kf_req);
                        } else if rctl_tick_count.is_multiple_of(5)
                            && media_ssrc != 0
                            && (video_net_stats.jitter_ms() >= 12.0
                                || video_net_stats.last_packet_loss_pct() > 0.5)
                        {
                            // Fast 250ms congestion RTCP RR feedback when Wi-Fi jitter/loss spikes
                            // so iOS AVConference adapts bitrate down smoothly before stuttering.
                            let now = Instant::now();
                            let vm = video_net_stats.take_report_metrics(now);
                            let blocks = [ReportBlock {
                                source_ssrc: media_ssrc,
                                fraction_lost: vm.fraction_lost,
                                cumulative_lost: (vm.cumulative_lost.max(0) as u32) & 0x00FF_FFFF,
                                highest_seq: vm.extended_highest_seq.max(highest_seq),
                                jitter: vm.jitter_ticks,
                                lsr: last_lsr,
                                dlsr: vm.dlsr,
                            }];
                            send_video_ctrl(pp, build_liveness(our_ssrc, "mirra", &blocks));
                        }
                    }
                }
                _ = liveness_tick.tick() => {
                    // Watchdog monitors the video UDP channel only (audio RTCP never resets it),
                    // while respecting iOS VFR static screens where Video RTCP SRs continue without new RTP frames.
                    let video_channel_silent = last_video_channel_rx_at.elapsed();
                    let video_frame_silent = last_video_frame_rx_at.elapsed();
                    if video_channel_silent >= Duration::from_secs(8) {
                        warn!(
                            "CoreDevice video channel silent for {:.1}s (stalled Wi-Fi/USB stream) -> triggering recovery",
                            video_channel_silent.as_secs_f32()
                        );
                        break;
                    }
                    if frame_count == 0 && video_frame_silent >= Duration::from_secs(10) {
                        warn!(
                            "CoreDevice received 0 video frames after {:.1}s (startup video stall) -> triggering recovery",
                            video_frame_silent.as_secs_f32()
                        );
                        break;
                    }
                    let now = Instant::now();
                    let vm = video_net_stats.take_report_metrics(now);
                    let combined_jitter_ms = vm.jitter_ms.max(audio_net_stats.jitter_ms());
                    let combined_loss_pct = vm
                        .packet_loss_pct
                        .max(audio_net_stats.last_packet_loss_pct());
                    let total_disc = stream_telemetry.discontinuities();
                    let disc_delta = total_disc.saturating_sub(prev_discontinuities_tick);
                    prev_discontinuities_tick = total_disc;
                    let net_health =
                        classify_network_health(combined_jitter_ms, combined_loss_pct, disc_delta);
                    stream_telemetry.set_network_metrics(
                        combined_jitter_ms,
                        combined_loss_pct,
                        net_health.as_str(),
                    );

                    if let Some(pp) = peer_port {
                        let blocks = if media_ssrc != 0 {
                            vec![ReportBlock {
                                source_ssrc: media_ssrc,
                                fraction_lost: vm.fraction_lost,
                                cumulative_lost: (vm.cumulative_lost.max(0) as u32) & 0x00FF_FFFF,
                                highest_seq: vm.extended_highest_seq.max(highest_seq),
                                jitter: vm.jitter_ticks,
                                lsr: last_lsr,
                                dlsr: vm.dlsr,
                            }]
                        } else {
                            vec![]
                        };
                        let need_refresh = (!depacketizer.has_parameter_sets()
                            || awaiting_keyframe.load(Ordering::Acquire)
                            || (frame_count == 0 && video_frame_silent >= Duration::from_secs(2))
                            || video_channel_silent >= Duration::from_secs(2))
                            && media_ssrc != 0;
                        let pkt = if need_refresh {
                            let p = build_keyframe_request(our_ssrc, "mirra", media_ssrc, &blocks, fir_seq);
                            fir_seq = fir_seq.wrapping_add(1);
                            last_fir_at = Instant::now();
                            p
                        } else {
                            build_liveness(our_ssrc, "mirra", &blocks)
                        };
                        if outbound_dead.load(Ordering::Acquire) {
                            warn!("CoreDevice RTCP liveness send failed -> triggering auto-reconnect");
                            break;
                        }
                        send_video_ctrl(pp, pkt);
                    }
                }
            }
        }
        // Cleanly notify iOS DisplayService on teardown so USB <-> Wi-Fi hot-swap
        // can re-acquire the display stream immediately without waiting for timeout.
        let _ = tokio::time::timeout(
            Duration::from_millis(350),
            display_client.stop_media_stream(),
        )
        .await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_rtp_sequences_across_wraparound_without_false_discontinuities() {
        assert_eq!(classify_rtp_sequence(None, 100), RtpSeqOrder::InOrder);
        assert_eq!(classify_rtp_sequence(Some(100), 101), RtpSeqOrder::InOrder);
        assert_eq!(classify_rtp_sequence(Some(65_535), 0), RtpSeqOrder::InOrder);

        // Duplicates and late out-of-order packets must NOT trigger discontinuity flushes
        assert_eq!(
            classify_rtp_sequence(Some(100), 100),
            RtpSeqOrder::DuplicateOrLate
        );
        assert_eq!(
            classify_rtp_sequence(Some(100), 99),
            RtpSeqOrder::DuplicateOrLate
        );
        assert_eq!(
            classify_rtp_sequence(Some(0), 65_535),
            RtpSeqOrder::DuplicateOrLate
        );

        // Genuine forward packet loss
        assert_eq!(
            classify_rtp_sequence(Some(100), 102),
            RtpSeqOrder::ForwardGap { lost: 1 }
        );
        assert_eq!(
            classify_rtp_sequence(Some(65_535), 2),
            RtpSeqOrder::ForwardGap { lost: 2 }
        );
    }
}
