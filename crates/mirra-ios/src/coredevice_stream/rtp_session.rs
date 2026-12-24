use super::clipboard::SavedClipboardState;
use super::hid_input::CoreDeviceInputBackend;
use super::offer::{
    build_video_offer_for_mode, extract_negotiated_stream_info, CoreDeviceNegotiatorMode,
    NegotiatedStreamInfo,
};
use super::rtp_loop::spawn_rtp_av_pump;
use super::touch_worker::spawn_live_touch_worker;
use super::{LiveTouchCmd, MAX_COMPRESSED_QUEUE_UNITS};
use crate::inspect::make_usbmuxd_provider;
use idevice::services::core_device::display_stream::{
    build_screen_audio_offer, build_start_audio_parameters, build_start_video_parameters,
    parse_answer_media_blob, CallInfoBlob, DisplayServiceClient,
};
use idevice::services::core_device::hid::{IndigoHidClient, UniversalHidServiceClient};
use idevice::services::core_device::PasteboardServiceClient;
use idevice::services::core_device_proxy::CoreDeviceProxy;
use idevice::services::rsd::RsdHandshake;
use idevice::{IdeviceService, RsdService};
use mirra_core::{
    AvSyncTracker, CompressedAccessUnit, CoreDeviceAudioPacket, MirraError, Result, ScreenSize,
    TelemetryTracker, VietnameseInputMode,
};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::sync::{mpsc, watch, Mutex};
use tracing::{debug, info, warn};

/// Active Zero-WDA Native CoreDevice Display + HID session.
pub struct CoreDeviceMirrorSession {
    pub screen_size: ScreenSize,
    pub negotiated_stream: NegotiatedStreamInfo,
    pub input: Arc<CoreDeviceInputBackend>,
    pub hevc_rx: mpsc::Receiver<CompressedAccessUnit>,
    pub hevc_queued_bytes: Arc<AtomicUsize>,
    /// Bounded non-blocking channel carrying raw CoreDevice RTP audio packets (PT 101).
    /// Callers that do not enable audio can ignore/drop this receiver with zero impact
    /// on video or HID loops.
    pub audio_rx: Option<mpsc::Receiver<CoreDeviceAudioPacket>>,
    /// Provenance-gated A/V clock synchronization tracker shared between video RTP ingress
    /// and the audio playback boundary (only locks when both streams carry verified RTCP SRs).
    pub av_sync: AvSyncTracker,
    /// Shared recovery-gate signal: set `true` when video continuity broke and the WMF decoder
    /// is dropping inter-predicted P-frames while awaiting a clean IRAP/IDR keyframe.
    pub awaiting_keyframe: Arc<AtomicBool>,
    /// Proactive freeze-recovery trigger: when set `true`, the RTP pump immediately emits a
    /// `FIR` keyframe refresh request on its next 50ms tick.
    pub force_fir: Arc<AtomicBool>,
    pub stop_tx: watch::Sender<bool>,
}

/// Starts a Zero-WDA Native CoreDevice session (`com.apple.coredevice.displayservice` RTP/HEVC
/// stream + `dtuhidd` touchscreen/keyboard/button HID) over the USB `CoreDeviceProxy` tunnel
/// using the default Mode 5 video offer.
pub async fn start_coredevice_mirror_session(
    usbmuxd_addr: &str,
    udid: &str,
    device_id: u32,
    telemetry: TelemetryTracker,
) -> Result<CoreDeviceMirrorSession> {
    start_coredevice_mirror_session_with_mode(
        usbmuxd_addr,
        udid,
        device_id,
        telemetry,
        CoreDeviceNegotiatorMode::Mode5Default,
    )
    .await
}

/// Starts a Zero-WDA Native CoreDevice USB session with an explicit `AVCMediaStreamNegotiatorMode`
/// and automatic fail-safe fallback to Mode 5 if iOS rejects the requested mode.
pub async fn start_coredevice_mirror_session_with_mode(
    usbmuxd_addr: &str,
    udid: &str,
    device_id: u32,
    telemetry: TelemetryTracker,
    negotiator_mode: CoreDeviceNegotiatorMode,
) -> Result<CoreDeviceMirrorSession> {
    let provider = make_usbmuxd_provider(usbmuxd_addr, udid, device_id)?;
    // Keep iOS wireless lockdown & Wi-Fi debugging awake while USB is connected so pulling
    // the cable out transitions cleanly to Wi-Fi Zero-WDA even after an iPhone reboot/sleep.
    crate::wireless::ensure_ios_wifi_lockdown_enabled(provider.as_ref()).await;
    let cdp = CoreDeviceProxy::connect(provider.as_ref())
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "coredevice::proxy".into(),
            message: e.to_string(),
        })?;
    let rsd_port = cdp.tunnel_info().server_rsd_port;
    let handle = cdp
        .create_software_tunnel()
        .map_err(|e| MirraError::Protocol {
            stage: "coredevice::tunnel".into(),
            message: e.to_string(),
        })?
        .to_async_handle();

    start_coredevice_mirror_over_tunnel_with_mode(
        handle,
        rsd_port,
        None,
        telemetry,
        negotiator_mode,
    )
    .await
}

/// Starts a Zero-WDA Native CoreDevice session over any established userspace `AdapterHandle`
/// (shared between USB `CoreDeviceProxy` and Wi-Fi `RemotePairing` TLS-PSK `CdTunnel`).
pub async fn start_coredevice_mirror_over_tunnel(
    handle: idevice::tcp::handle::AdapterHandle,
    rsd_port: u16,
    keepalive: Option<Box<dyn std::any::Any + Send>>,
    telemetry: TelemetryTracker,
) -> Result<CoreDeviceMirrorSession> {
    start_coredevice_mirror_over_tunnel_with_mode(
        handle,
        rsd_port,
        keepalive,
        telemetry,
        CoreDeviceNegotiatorMode::Mode5Default,
    )
    .await
}

/// Starts a Zero-WDA Native CoreDevice session over any established userspace `AdapterHandle`
/// using the requested `AVCMediaStreamNegotiatorMode`, falling back to Mode 5 if rejected.
pub async fn start_coredevice_mirror_over_tunnel_with_mode(
    mut handle: idevice::tcp::handle::AdapterHandle,
    rsd_port: u16,
    keepalive: Option<Box<dyn std::any::Any + Send>>,
    telemetry: TelemetryTracker,
    negotiator_mode: CoreDeviceNegotiatorMode,
) -> Result<CoreDeviceMirrorSession> {
    let rsd_stream = tokio::time::timeout(Duration::from_secs(4), handle.connect(rsd_port))
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "coredevice::rsd_connect_timeout".into(),
            message: format!("Timed out connecting to RSD port {rsd_port}"),
        })?
        .map_err(|e| MirraError::Protocol {
            stage: "coredevice::rsd_connect".into(),
            message: e.to_string(),
        })?;
    let mut handshake = tokio::time::timeout(Duration::from_secs(4), RsdHandshake::new(rsd_stream))
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "coredevice::rsd_handshake_timeout".into(),
            message: "Timed out during CoreDevice RSD handshake".into(),
        })?
        .map_err(|e| MirraError::Protocol {
            stage: "coredevice::rsd_handshake".into(),
            message: e.to_string(),
        })?;

    let mut display_client = tokio::time::timeout(
        Duration::from_secs(4),
        DisplayServiceClient::connect_rsd(&mut handle, &mut handshake),
    )
    .await
    .map_err(|_| MirraError::Video("DisplayServiceClient connect timed out".into()))?
    .map_err(|e| MirraError::Video(format!("DisplayServiceClient connect failed: {e}")))?;

    // Query display dimensions (logical touch space)
    let support = tokio::time::timeout(
        Duration::from_secs(2),
        display_client.get_media_support_info(),
    )
    .await
    .ok()
    .and_then(|r| r.ok());
    let screen_size = support
        .as_ref()
        .and_then(extract_display_logical_size)
        .unwrap_or(ScreenSize::new(393, 852));
    info!(
        "CoreDevice DisplayService connected (logical screen {}x{})",
        screen_size.width, screen_size.height
    );

    // Stop any stale leftover session cleanly (bounded timeout so handoff never stalls)
    let _ = tokio::time::timeout(Duration::from_secs(2), display_client.stop_media_stream()).await;

    let host_ip = handle.host_ip().to_string();
    let peer_ip = handle.peer_ip().to_string();

    let audio_udp = handle
        .bind_udp(0)
        .await
        .map_err(|e| MirraError::Video(format!("bind audio UDP: {e}")))?;
    let video_udp = handle
        .bind_udp(0)
        .await
        .map_err(|e| MirraError::Video(format!("bind video UDP: {e}")))?;

    let client_session_id = uuid::Uuid::new_v4();
    let call_info = CallInfoBlob {
        call_id: 1,
        client_version: 1,
        device_type: "Mac".into(),
        framework_version: "2200.1".into(),
        os_version: "15.0".into(),
        device_name: Some("Mirra".into()),
        audio_device_uid: None,
    };

    // 1. Start audio session first (required by AVConference to establish CoreDevice screen session)
    let audio_call_id = uuid::Uuid::new_v4().to_string().to_uppercase();
    let audio_offer = build_screen_audio_offer(&audio_call_id, &call_info)
        .map_err(|e| MirraError::Video(format!("audio offer: {e}")))?;
    let audio_params = build_start_audio_parameters(
        &host_ip,
        audio_udp.local_port(),
        &peer_ip,
        0,
        audio_offer,
        0xFFFF,
        client_session_id,
    );
    match tokio::time::timeout(
        Duration::from_secs(4),
        display_client.start_media_stream(audio_params),
    )
    .await
    {
        Ok(Ok(resp)) => {
            log_negotiated_answer("audio", &resp);
            debug!("CoreDevice audio stream started: {resp:?}");
        }
        Ok(Err(e)) => warn!("CoreDevice audio stream setup warning (continuing to video): {e}"),
        Err(_) => warn!("CoreDevice audio stream setup timed out (continuing to video)"),
    }

    // 2. Start video stream (HEVC plaintext RTP -> video_udp).
    // Right after an unclean USB unplug, iOS DisplayService may need a brief moment to release
    // the previous USB AVConference call; retry once after an explicit stop_media_stream().
    // If a non-default negotiator mode (2/7/9) fails negotiation, automatically fall back to Mode 5.
    let our_ssrc: u32 = 0x1D0C_0001;
    let build_video_start = |mode: CoreDeviceNegotiatorMode| {
        let video_call_id = uuid::Uuid::new_v4().to_string().to_uppercase();
        let video_offer = build_video_offer_for_mode(&video_call_id, &call_info, our_ssrc, mode)?;
        Result::Ok(build_start_video_parameters(
            &host_ip,
            video_udp.local_port(),
            &peer_ip,
            0,
            video_offer,
            0xFFFF,
            1,
            client_session_id,
        ))
    };
    let mut effective_mode = negotiator_mode;
    let mut fell_back_to_mode5 = false;
    let mut mode_fallback_reason: Option<String> = None;

    let video_params = build_video_start(negotiator_mode)?;
    let video_resp = match tokio::time::timeout(
        Duration::from_secs(5),
        display_client.start_media_stream(video_params),
    )
    .await
    {
        Ok(Ok(resp)) => resp,
        first_failure => {
            let reason = match first_failure {
                Ok(Err(e)) => e.to_string(),
                Err(_) => "timed out after 5s".to_string(),
                Ok(Ok(_)) => unreachable!(),
            };
            let (non_retryable, friendly_first) = classify_coredevice_display_error(&reason);
            if non_retryable {
                warn!("CoreDevice start_media_stream(video) rejected by iOS state (non-retryable): {friendly_first}");
                return Err(MirraError::Video(friendly_first));
            }
            let retry_mode = if negotiator_mode != CoreDeviceNegotiatorMode::Mode5Default {
                effective_mode = CoreDeviceNegotiatorMode::Mode5Default;
                fell_back_to_mode5 = true;
                mode_fallback_reason = Some(format!(
                    "Negotiator mode {} failed ({friendly_first}); auto-fallback to Mode 5",
                    negotiator_mode.as_i64()
                ));
                warn!(
                    "CoreDevice start_media_stream(video, mode={}) failed ({friendly_first}); falling back to Mode 5...",
                    negotiator_mode.as_i64()
                );
                CoreDeviceNegotiatorMode::Mode5Default
            } else {
                warn!(
                    "CoreDevice start_media_stream(video) initial attempt failed ({friendly_first}); retrying once after teardown settle..."
                );
                CoreDeviceNegotiatorMode::Mode5Default
            };
            tokio::time::sleep(Duration::from_millis(300)).await;
            let _ =
                tokio::time::timeout(Duration::from_secs(2), display_client.stop_media_stream())
                    .await;
            tokio::time::sleep(Duration::from_millis(150)).await;
            let retry_params = build_video_start(retry_mode)?;
            tokio::time::timeout(
                Duration::from_secs(5),
                display_client.start_media_stream(retry_params),
            )
            .await
            .map_err(|_| {
                MirraError::Video(
                    "Hết thời gian chờ iPhone mở luồng hiển thị CoreDevice. Hãy mở khóa iPhone rồi thử lại."
                        .into(),
                )
            })?
            .map_err(|e| {
                let (_, friendly) = classify_coredevice_display_error(&e.to_string());
                MirraError::Video(friendly)
            })?
        }
    };
    let mut negotiated_stream = NegotiatedStreamInfo {
        requested_mode: negotiator_mode.as_i64(),
        effective_mode: effective_mode.as_i64(),
        fell_back_to_mode5,
        fallback_reason: mode_fallback_reason,
        ..Default::default()
    };
    log_negotiated_answer("video", &video_resp);
    extract_negotiated_stream_info(&video_resp, &mut negotiated_stream);
    if let Ok(Ok(status)) = tokio::time::timeout(
        Duration::from_secs(2),
        display_client.get_media_stream_server_status(),
    )
    .await
    {
        extract_negotiated_stream_info(&status, &mut negotiated_stream);
        debug!("CoreDevice DisplayService server status: {status:?}");
    }
    info!(
        "CoreDevice HEVC video stream active on UDP {} (mode={} [req={}], stream_mode={:?}, res={}x{}, bitrate={:.1}..{:.1} Mbps, pixfmt={}, jbm={:?})",
        video_udp.local_port(),
        negotiated_stream.effective_mode,
        negotiated_stream.requested_mode,
        negotiated_stream.video_stream_mode,
        negotiated_stream.custom_width.unwrap_or(0),
        negotiated_stream.custom_height.unwrap_or(0),
        negotiated_stream.tx_min_bitrate_bps.unwrap_or(0) as f64 / 1_000_000.0,
        negotiated_stream.tx_max_bitrate_bps.unwrap_or(0) as f64 / 1_000_000.0,
        negotiated_stream
            .pixel_format_str()
            .as_deref()
            .unwrap_or("?"),
        negotiated_stream.jitter_buffer_mode,
    );
    if let Some(neg) = negotiated_stream.framerate {
        let req = telemetry.snapshot().requested_fps;
        let fallback_reason = if req > neg {
            let reason = format!(
                "Fallback {req} -> {neg} FPS: iOS CoreDevice DisplayService negotiated Framerate={neg} (mode={})",
                negotiated_stream.effective_mode
            );
            warn!("{reason}");
            Some(reason)
        } else {
            None
        };
        telemetry.set_negotiated_fps(Some(neg), fallback_reason);
    }
    let initial_peer_port = extract_sender_port(&video_resp);

    // 3. Connect authenticated HID channels (`UniversalHidServiceClient` + `IndigoHidClient`)
    let mut uhid = tokio::time::timeout(
        Duration::from_secs(4),
        UniversalHidServiceClient::connect_rsd(&mut handle, &mut handshake),
    )
    .await
    .map_err(|_| MirraError::Input("UniversalHidServiceClient connect timed out".into()))?
    .map_err(|e| MirraError::Input(format!("UniversalHidServiceClient connect failed: {e}")))?;

    match tokio::time::timeout(Duration::from_secs(2), uhid.list_connected_services()).await {
        Ok(Ok(surfaces)) if !surfaces.is_empty() => {
            info!(
                "CoreDevice HID connected surfaces ({}): {:?}",
                surfaces.len(),
                surfaces
            );
        }
        Ok(Ok(_)) => {
            // Right after an abrupt USB unplug -> Wi-Fi failover, dtuhidd can take ~150ms to
            // bind surfaces to the newly started DisplayService stream. Re-check once.
            tokio::time::sleep(Duration::from_millis(180)).await;
            if let Ok(Ok(surfaces)) =
                tokio::time::timeout(Duration::from_secs(2), uhid.list_connected_services()).await
            {
                info!(
                    "CoreDevice HID connected surfaces after settle ({}): {:?}",
                    surfaces.len(),
                    surfaces
                );
            }
        }
        Ok(Err(e)) => {
            warn!("Could not list CoreDevice HID surfaces: {e}");
        }
        Err(_) => {
            warn!("Timed out listing CoreDevice HID surfaces");
        }
    }

    // Give IndigoHidClient a generous 4s timeout + 1 brief retry so keyboard/buttons/edge-swipes
    // never silently degrade to `None` during a Wi-Fi hot-swap.
    let mut indigo = tokio::time::timeout(
        Duration::from_secs(4),
        IndigoHidClient::connect_rsd(&mut handle, &mut handshake),
    )
    .await
    .ok()
    .and_then(|r| r.ok());
    if indigo.is_none() {
        warn!("IndigoHidClient initial connect failed/timed out; retrying once after 200ms...");
        tokio::time::sleep(Duration::from_millis(200)).await;
        indigo = tokio::time::timeout(
            Duration::from_secs(3),
            IndigoHidClient::connect_rsd(&mut handle, &mut handshake),
        )
        .await
        .ok()
        .and_then(|r| r.ok());
    }
    let pasteboard = tokio::time::timeout(
        Duration::from_secs(3),
        PasteboardServiceClient::connect_rsd(&mut handle, &mut handshake),
    )
    .await
    .ok()
    .and_then(|r| match r {
        Ok(client) => Some(client),
        Err(e) => {
            warn!("CoreDevice PasteboardServiceClient unavailable: {e}");
            None
        }
    });
    let pasteboard_available = pasteboard.is_some();
    info!(
        "CoreDevice Native HID authenticated (uhid=OK, indigo={}, pasteboard={})",
        indigo.is_some(),
        pasteboard_available
    );

    let uhid = Arc::new(Mutex::new(uhid));
    let indigo = Arc::new(Mutex::new(indigo));
    let pasteboard = Arc::new(Mutex::new(pasteboard));
    let (touch_tx, touch_rx) = mpsc::unbounded_channel::<LiveTouchCmd>();
    let (stop_tx, stop_rx) = watch::channel(false);
    let is_wifi_tunnel = keepalive.is_some();
    let reconnector = Arc::new(super::HidChannelReconnector::new(
        handle.clone(),
        handshake,
        is_wifi_tunnel,
        stop_tx.clone(),
    ));

    spawn_live_touch_worker(
        Arc::clone(&uhid),
        Arc::clone(&indigo),
        Arc::clone(&reconnector),
        telemetry.clone(),
        stop_rx.clone(),
        screen_size,
        touch_rx,
    );

    let input = Arc::new(CoreDeviceInputBackend {
        screen_size,
        uhid,
        indigo,
        reconnector,
        pasteboard,
        pasteboard_available,
        vietnamese_mode: AtomicU8::new(VietnameseInputMode::default().to_u8()),
        saved_clipboard: Arc::new(StdMutex::new(SavedClipboardState::default())),
        unicode_drop_warned: AtomicBool::new(false),
        touch_tx,
        stop_rx: stop_tx.subscribe(),
        telemetry: telemetry.clone(),
    });

    // Keep HEVC queue tightly bounded in both AU count and total bytes
    // so Wi-Fi bursts never build multi-second latency or unbounded memory.
    let (hevc_tx, hevc_rx) = mpsc::channel::<CompressedAccessUnit>(MAX_COMPRESSED_QUEUE_UNITS);
    let (audio_tx, audio_rx) = mpsc::channel::<CoreDeviceAudioPacket>(256);
    let hevc_queued_bytes = Arc::new(AtomicUsize::new(0));
    let hevc_queued_bytes_prod = Arc::clone(&hevc_queued_bytes);
    let av_sync = AvSyncTracker::new(telemetry.session_epoch().max(1));
    let av_sync_stream = av_sync.clone();
    let awaiting_keyframe = Arc::new(AtomicBool::new(false));
    let awaiting_keyframe_stream = Arc::clone(&awaiting_keyframe);
    let force_fir = Arc::new(AtomicBool::new(false));
    let force_fir_stream = Arc::clone(&force_fir);
    let stream_telemetry = telemetry;

    spawn_rtp_av_pump(
        keepalive,
        display_client,
        handle,
        video_udp,
        audio_udp,
        initial_peer_port,
        our_ssrc,
        hevc_tx,
        audio_tx,
        hevc_queued_bytes_prod,
        av_sync_stream,
        awaiting_keyframe_stream,
        force_fir_stream,
        stream_telemetry,
        stop_rx,
    );

    Ok(CoreDeviceMirrorSession {
        screen_size,
        negotiated_stream,
        input,
        hevc_rx,
        hevc_queued_bytes,
        audio_rx: Some(audio_rx),
        av_sync,
        awaiting_keyframe,
        force_fir,
        stop_tx,
    })
}

fn log_negotiated_answer(kind: &str, resp: &plist::Value) {
    let Some(dict) = resp.as_dictionary() else {
        return;
    };
    let answer_bytes = dict
        .get("negotiatorAnswer")
        .or_else(|| dict.get("avcMediaStreamNegotiatorAnswer"))
        .and_then(|v| v.as_data());
    if let Some(bytes) = answer_bytes {
        match parse_answer_media_blob(bytes) {
            Ok(blob) => {
                for g in &blob.stream_groups {
                    for p in &g.payloads {
                        info!(
                            "CoreDevice {kind} answer payload: group={}, codec_type={}, rtp_pt={}, sample_rate={}Hz, p_time={}ms, flags=0x{:X}",
                            g.stream_group, p.codec_type, p.rtp_payload, p.rtp_sample_rate, p.p_time, p.media_flags
                        );
                    }
                }
                if blob.stream_groups.is_empty() {
                    debug!(
                        "CoreDevice {kind} answer decoded (0 stream_groups, general_info={:?})",
                        blob.general_info
                    );
                }
            }
            Err(e) => {
                debug!("CoreDevice {kind} answer blob parse note: {e}");
            }
        }
    } else {
        let keys: Vec<&str> = dict.keys().map(|k| k.as_str()).collect();
        info!("CoreDevice {kind} start_media_stream response keys: {keys:?}");
    }
}

fn extract_sender_port(resp: &plist::Value) -> Option<u16> {
    let dict = resp.as_dictionary()?;
    dict.get("senderPort")
        .or_else(|| dict.get("port"))
        .and_then(|v| v.as_unsigned_integer())
        .map(|p| p as u16)
}

fn extract_display_logical_size(val: &plist::Value) -> Option<ScreenSize> {
    let dict = val.as_dictionary()?;
    // Search common displayInfo / displays structures if present
    let displays = dict
        .get("displays")
        .or_else(|| dict.get("displayInfo"))
        .and_then(|v| v.as_array())?;
    let first = displays.first()?.as_dictionary()?;
    let w = first.get("width").and_then(|v| v.as_unsigned_integer())? as u32;
    let h = first.get("height").and_then(|v| v.as_unsigned_integer())? as u32;
    let scale = first
        .get("scale")
        .and_then(|v| {
            v.as_real()
                .or_else(|| v.as_unsigned_integer().map(|n| n as f64))
        })
        .unwrap_or(3.0);
    if w > 600 && scale > 1.0 {
        Some(ScreenSize::new(
            (w as f64 / scale).round() as u32,
            (h as f64 / scale).round() as u32,
        ))
    } else if w > 0 && h > 0 {
        Some(ScreenSize::new(w, h))
    } else {
        None
    }
}

/// Classifies raw Apple `CoreDeviceError` / `DisplayService` responses into a concise Vietnamese
/// message without dumping multi-kilobyte `userInfoWithNSSecureCoding` plist byte arrays to the UI.
/// Returns `(non_retryable, friendly_message)`.
pub(crate) fn classify_coredevice_display_error(raw: &str) -> (bool, String) {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("phone or voip call") || raw.contains("Integer(9022)") || raw.contains("9022")
    {
        return (
            true,
            "[DEVICE_BUSY:CALL_IN_PROGRESS] iPhone đang trong cuộc gọi hoặc ứng dụng VoIP (Zalo, Messenger, Discord, FaceTime...) đang giữ âm thanh/CallKit. Hãy kết thúc cuộc gọi rồi bấm Kết nối lại, hoặc dùng 'Chỉ xem (AirPlay)'."
                .to_string(),
        );
    }
    if lower.contains("device is locked")
        || lower.contains("passcode")
        || lower.contains("unlock the device")
    {
        return (
            true,
            "[DEVICE_BUSY:LOCKED] Màn hình iPhone đang khóa — hãy mở khóa iPhone rồi bấm Kết nối lại."
                .to_string(),
        );
    }
    if let Some(desc) = extract_ns_localized_description(raw) {
        return (
            false,
            format!("iPhone từ chối mở luồng hiển thị CoreDevice: {desc}"),
        );
    }
    (
        false,
        "Không thể mở luồng hiển thị CoreDevice trên iPhone — hãy mở khóa màn hình iPhone rồi thử lại."
            .to_string(),
    )
}

fn extract_ns_localized_description(raw: &str) -> Option<&str> {
    let key = "\"NSLocalizedDescription\": String(\"";
    let start = raw.find(key)? + key.len();
    let rest = &raw[start..];
    let end = rest.find("\")")?;
    let desc = rest[..end].trim();
    if desc.is_empty() {
        None
    } else {
        Some(desc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_coredevice_error_9022_as_non_retryable_call_in_progress() {
        let raw = r#"device returned an error: Dictionary({"code": Integer(9022), "userInfo": Dictionary({"NSLocalizedDescription": String("A phone or VoIP call is currently in progress on the device.")})})"#;
        let (non_retryable, msg) = classify_coredevice_display_error(raw);
        assert!(non_retryable);
        assert!(msg.contains("[DEVICE_BUSY:CALL_IN_PROGRESS]"));
        assert!(!msg.contains("userInfoWithNSSecureCoding"));
    }

    #[test]
    fn extracts_clean_ns_localized_description_without_plist_dump() {
        let raw = r#"Dictionary({"userInfoWithNSSecureCoding": Data([1,2,3]), "userInfo": Dictionary({"NSLocalizedDescription": String("Display stream busy right now.")})})"#;
        let (non_retryable, msg) = classify_coredevice_display_error(raw);
        assert!(!non_retryable);
        assert!(msg.contains("Display stream busy right now."));
        assert!(!msg.contains("Data([1,2,3])"));
    }
}
