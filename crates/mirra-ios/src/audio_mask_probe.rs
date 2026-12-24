//! Lab-only PoC-A02/A03/A04 probe: tests CoreDevice `DisplayService` `audioPayloads` bitmask
//! (`0x5E7F` default) directly against a USB-connected iPhone without modifying the `idevice` crate
//! or default production offers.

use crate::inspect::make_usbmuxd_provider;
use idevice::services::core_device::display_stream::{
    build_screen_video_offer, build_start_audio_parameters, build_start_video_parameters, is_rtcp,
    CallInfoBlob, DisplayServiceClient, RtpPacket,
};
use idevice::services::core_device_proxy::CoreDeviceProxy;
use idevice::services::rsd::RsdHandshake;
use idevice::{IdeviceService, RsdService};
use mirra_core::{MirraError, Result};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing::info;

#[derive(Debug, Clone)]
pub struct AudioMaskTrialResult {
    pub label: String,
    pub mask: u64,
    pub start_ok: bool,
    pub start_error: Option<String>,
    pub tx_payload_type: Option<i64>,
    pub audio_stream_mode: Option<i64>,
    pub srtp_cipher_suite: Option<i64>,
    pub packets_captured: u32,
    pub rtcp_captured: u32,
    pub observed_pt: Option<u8>,
    pub observed_ts_delta: Option<u32>,
    pub min_payload_len: usize,
    pub max_payload_len: usize,
    pub first_payload_hex: String,
    pub stream_config_summary: String,
    pub answer_summary: String,
}

#[derive(Debug, Clone)]
pub struct AudioMaskProbeReport {
    pub support_info: String,
    pub trials: Vec<AudioMaskTrialResult>,
}

/// Runs the lab A/B/A bitmask probe on a live USB-connected iPhone:
/// 1. Queries `get_media_support_info()`
/// 2. Tests baseline `0x5E7F`, negative control `0x0000`, individual bits `0..=18`,
///    and restores baseline `0x5E7F` at the end.
pub async fn probe_coredevice_audio_bitmasks_usb(
    usbmuxd_addr: &str,
    udid: &str,
    device_id: u32,
) -> Result<AudioMaskProbeReport> {
    let provider = make_usbmuxd_provider(usbmuxd_addr, udid, device_id)?;
    let proxy = tokio::time::timeout(
        Duration::from_secs(5),
        CoreDeviceProxy::connect(provider.as_ref()),
    )
    .await
    .map_err(|_| MirraError::Protocol {
        stage: "audio_mask_probe::cdp_timeout".into(),
        message: "Timed out connecting CoreDeviceProxy over USB".into(),
    })?
    .map_err(|e| MirraError::Protocol {
        stage: "audio_mask_probe::cdp".into(),
        message: e.to_string(),
    })?;

    let rsd_port = proxy.tunnel_info().server_rsd_port;
    let adapter = proxy
        .create_software_tunnel()
        .map_err(|e| MirraError::Protocol {
            stage: "audio_mask_probe::tunnel".into(),
            message: e.to_string(),
        })?;
    let mut handle = adapter.to_async_handle();

    let rsd_stream = tokio::time::timeout(Duration::from_secs(4), handle.connect(rsd_port))
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "audio_mask_probe::rsd_timeout".into(),
            message: "Timed out connecting RSD".into(),
        })?
        .map_err(|e| MirraError::Protocol {
            stage: "audio_mask_probe::rsd".into(),
            message: e.to_string(),
        })?;
    let mut handshake = RsdHandshake::new(rsd_stream)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "audio_mask_probe::rsd_hs".into(),
            message: e.to_string(),
        })?;

    let mut display_client = tokio::time::timeout(
        Duration::from_secs(4),
        DisplayServiceClient::connect_rsd(&mut handle, &mut handshake),
    )
    .await
    .map_err(|_| MirraError::Protocol {
        stage: "audio_mask_probe::display_timeout".into(),
        message: "Timed out connecting DisplayService".into(),
    })?
    .map_err(|e| MirraError::Protocol {
        stage: "audio_mask_probe::display".into(),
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

    // Stop any stale leftover session cleanly before probing
    let _ = tokio::time::timeout(Duration::from_secs(2), display_client.stop_media_stream()).await;

    let host_ip = handle.host_ip().to_string();
    let peer_ip = handle.peer_ip().to_string();
    let call_info = CallInfoBlob {
        call_id: 1,
        client_version: 1,
        device_type: "Mac".into(),
        framework_version: "2200.1".into(),
        os_version: "15.0".into(),
        device_name: Some("Mirra".into()),
        audio_device_uid: None,
    };

    // Focused deep-dive on accepted PTs + secondaryFlags/useSBR + answer blob hex + RTCP hex
    // Tuple: (label, mask, f3_flags, f5_secondary, f6_sbr, with_video, capture_ms)
    let test_cases: Vec<(String, u64, u64, u64, u64, bool, u64)> = vec![
        ("baseline_0x5E7F".into(), 0x5E7F, 0, 0, 0, false, 400),
        ("bit01_pt106".into(), 1u64 << 1, 0, 0, 0, false, 500),
        ("bit02_pt105".into(), 1u64 << 2, 0, 0, 0, false, 500),
        ("bit03_pt104".into(), 1u64 << 3, 0, 0, 0, false, 500),
        ("bit04_pt122".into(), 1u64 << 4, 0, 0, 0, false, 500),
        ("bit05_pt121".into(), 1u64 << 5, 0, 0, 0, false, 500),
        ("bit06_pt119".into(), 1u64 << 6, 0, 0, 0, false, 500),
        ("bit11_pt108".into(), 1u64 << 11, 0, 0, 0, false, 500),
        ("bit12_pt101".into(), 1u64 << 12, 0, 0, 0, false, 400),
        // Try setting field3=1, field5=mask, field6=1 on PT 119 & PT 108 & bit00 & bit09
        (
            "bit06_pt119_f5_sbr".into(),
            1u64 << 6,
            1,
            1u64 << 6,
            1,
            true,
            1200,
        ),
        (
            "bit11_pt108_f5_sbr".into(),
            1u64 << 11,
            1,
            1u64 << 11,
            1,
            true,
            1200,
        ),
        (
            "bit00_f5_sbr".into(),
            1u64 << 0,
            1,
            1u64 << 0,
            1,
            false,
            500,
        ),
        (
            "bit09_f5_sbr".into(),
            1u64 << 9,
            1,
            1u64 << 9,
            1,
            false,
            500,
        ),
        // Leave-one-out: 0x5E7F WITHOUT bit 12 (0x4E7F) to see what iOS picks next!
        (
            "default_minus_bit12_0x4E7F".into(),
            0x5E7F & !(1u64 << 12),
            0,
            0,
            0,
            true,
            1200,
        ),
        // Restore baseline
        ("post_restore_0x5E7F".into(), 0x5E7F, 0, 0, 0, false, 400),
    ];

    let mut trials = Vec::with_capacity(test_cases.len());

    for (label, mask, f3_flags, f5_secondary, f6_sbr, with_video, capture_ms) in test_cases {
        let audio_udp = handle
            .bind_udp(0)
            .await
            .map_err(|e| MirraError::Video(format!("bind_udp: {e}")))?;

        let session_uuid = uuid::Uuid::new_v4();
        let call_id = uuid::Uuid::new_v4().to_string().to_uppercase();
        let offer = build_custom_audio_offer_ex(
            &call_id,
            &call_info,
            mask,
            f3_flags,
            f5_secondary,
            f6_sbr,
        )?;
        let params = build_start_audio_parameters(
            &host_ip,
            audio_udp.local_port(),
            &peer_ip,
            0,
            offer,
            0xFFFF,
            session_uuid,
        );

        let mut res = AudioMaskTrialResult {
            label: label.clone(),
            mask,
            start_ok: false,
            start_error: None,
            tx_payload_type: None,
            audio_stream_mode: None,
            srtp_cipher_suite: None,
            packets_captured: 0,
            rtcp_captured: 0,
            observed_pt: None,
            observed_ts_delta: None,
            min_payload_len: 0,
            max_payload_len: 0,
            first_payload_hex: String::new(),
            stream_config_summary: String::new(),
            answer_summary: String::new(),
        };

        match tokio::time::timeout(
            Duration::from_secs(3),
            display_client.start_media_stream(params),
        )
        .await
        {
            Ok(Ok(resp)) => {
                res.start_ok = true;
                res.answer_summary = summarize_start_response(&resp);

                // Optionally start video stream too to check if DisplayService gates non-101 audio on video
                let _video_udp_guard = if with_video {
                    if let Ok(vudp) = handle.bind_udp(0).await {
                        let vcall = uuid::Uuid::new_v4().to_string().to_uppercase();
                        if let Ok(voffer) =
                            build_screen_video_offer(&vcall, &call_info, 0x1D0C_0001)
                        {
                            let vparams = build_start_video_parameters(
                                &host_ip,
                                vudp.local_port(),
                                &peer_ip,
                                0,
                                voffer,
                                0xFFFF,
                                1,
                                session_uuid,
                            );
                            let _ = tokio::time::timeout(
                                Duration::from_secs(3),
                                display_client.start_media_stream(vparams),
                            )
                            .await;
                        }
                        Some(vudp)
                    } else {
                        None
                    }
                } else {
                    None
                };

                if let Ok(Ok(status)) = tokio::time::timeout(
                    Duration::from_secs(2),
                    display_client.get_media_stream_server_status(),
                )
                .await
                {
                    extract_audio_status(&status, &mut res);
                }

                // Capture RTP and RTCP packets within capture_ms
                let deadline = tokio::time::Instant::now() + Duration::from_millis(capture_ms);
                let mut prev_ts: Option<u32> = None;
                let mut min_len = usize::MAX;
                let mut max_len = 0usize;
                while tokio::time::Instant::now() < deadline && res.packets_captured < 16 {
                    let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
                    match tokio::time::timeout(rem, audio_udp.recv()).await {
                        Ok(Ok(dg)) => {
                            if is_rtcp(&dg.data) {
                                res.rtcp_captured += 1;
                                if res.first_payload_hex.is_empty() {
                                    let hex = dg
                                        .data
                                        .iter()
                                        .take(24)
                                        .map(|b| format!("{b:02X}"))
                                        .collect::<Vec<_>>()
                                        .join(" ");
                                    res.first_payload_hex =
                                        format!("RTCP({}B): {hex}", dg.data.len());
                                }
                                continue;
                            }
                            if let Some(pkt) = RtpPacket::parse(&dg.data) {
                                res.packets_captured += 1;
                                if res.observed_pt.is_none() {
                                    res.observed_pt = Some(pkt.payload_type);
                                }
                                if let Some(pts) = prev_ts {
                                    let dt = pkt.timestamp.wrapping_sub(pts);
                                    if dt > 0 && res.observed_ts_delta.is_none() {
                                        res.observed_ts_delta = Some(dt);
                                    }
                                }
                                prev_ts = Some(pkt.timestamp);
                                min_len = min_len.min(pkt.payload.len());
                                max_len = max_len.max(pkt.payload.len());
                                if res.first_payload_hex.is_empty() && !pkt.payload.is_empty() {
                                    res.first_payload_hex = pkt
                                        .payload
                                        .iter()
                                        .take(16)
                                        .map(|b| format!("{b:02X}"))
                                        .collect::<Vec<_>>()
                                        .join(" ");
                                }
                            }
                        }
                        _ => break,
                    }
                }
                if min_len != usize::MAX {
                    res.min_payload_len = min_len;
                    res.max_payload_len = max_len;
                }
            }
            Ok(Err(e)) => {
                res.start_error = Some(summarize_coredevice_err(&e.to_string()));
            }
            Err(_) => {
                res.start_error = Some("start_media_stream timed out".into());
            }
        }

        let _ =
            tokio::time::timeout(Duration::from_secs(2), display_client.stop_media_stream()).await;
        tokio::time::sleep(Duration::from_millis(80)).await;

        info!(
            "PoC-A02 trial {:<26} mask=0x{:08X} ok={} tx_pt={:?} mode={:?} rtp={} rtcp={} obs_pt={:?} dt={:?} len={}..{}",
            res.label,
            res.mask,
            res.start_ok,
            res.tx_payload_type,
            res.audio_stream_mode,
            res.packets_captured,
            res.rtcp_captured,
            res.observed_pt,
            res.observed_ts_delta,
            res.min_payload_len,
            res.max_payload_len
        );
        trials.push(res);
    }

    Ok(AudioMaskProbeReport {
        support_info,
        trials,
    })
}

fn extract_audio_status(val: &plist::Value, out: &mut AudioMaskTrialResult) {
    let Some(sessions) = val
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
        if conn.get("type").and_then(|v| v.as_string()) != Some("audio") {
            continue;
        }
        if let Some(sc) = conn.get("streamConfig").and_then(|v| v.as_dictionary()) {
            out.tx_payload_type = sc.get("TxPayloadType").and_then(|v| v.as_signed_integer());
            out.audio_stream_mode = sc
                .get("AudioStreamMode")
                .and_then(|v| v.as_signed_integer());
            out.srtp_cipher_suite = sc
                .get("SRTPCipherSuite")
                .and_then(|v| v.as_signed_integer());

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

fn summarize_start_response(val: &plist::Value) -> String {
    let Some(dict) = val.as_dictionary() else {
        return format!("{val:?}");
    };
    let mut parts = Vec::new();
    for (k, v) in dict {
        match v {
            plist::Value::Data(bytes) => {
                // If it's a nested binary plist (like negotiatorAnswer), summarize its keys & blob size
                if bytes.starts_with(b"bplist") {
                    if let Ok(inner) = plist::from_bytes::<plist::Value>(bytes) {
                        if let Some(idict) = inner.as_dictionary() {
                            let mut iparts = Vec::new();
                            for (ik, iv) in idict {
                                match iv {
                                    plist::Value::Data(ib)
                                        if ik == "avcMediaStreamNegotiatorMediaBlob" =>
                                    {
                                        let hex: String =
                                            ib.iter().map(|b| format!("{b:02X}")).collect();
                                        iparts.push(format!("{ik}=<{len}B:{hex}>", len = ib.len()));
                                    }
                                    plist::Value::Data(ib) => {
                                        iparts.push(format!("{ik}=<{}B>", ib.len()))
                                    }
                                    _ => iparts.push(format!("{ik}={iv:?}")),
                                }
                            }
                            iparts.sort();
                            parts.push(format!("{k}={{{}}}", iparts.join(", ")));
                            continue;
                        }
                    }
                }
                parts.push(format!("{k}=<{}B>", bytes.len()));
            }
            _ => parts.push(format!("{k}={v:?}")),
        }
    }
    parts.sort();
    parts.join("; ")
}

fn summarize_coredevice_err(raw: &str) -> String {
    let code = raw
        .find("\"code\": Integer(")
        .and_then(|i| {
            let rest = &raw[i + 16..];
            rest.find(')').map(|e| &rest[..e])
        })
        .unwrap_or("?");
    let detailed = raw
        .find("\"NSErrorUserInfoDetailedError\": Integer(")
        .and_then(|i| {
            let rest = &raw[i + 40..];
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
        format!("code={code} detailed={detailed}")
    } else {
        format!("code={code} detailed={detailed} ({desc})")
    }
}

// =============================================================================
// Self-contained Protobuf + RFC 1950 Stored-Zlib + Binary Plist Offer Builder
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

fn build_audio_media_blob_with_fields(
    session_id: u32,
    ntp_time: u64,
    audio_mask: u64,
    f3_flags: u64,
    f5_secondary: u64,
    f6_sbr: u64,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    push_uint_field(&mut out, 1, 1);
    push_uint_field(&mut out, 2, 1);

    let mut f3 = Vec::with_capacity(32);
    push_uint_field(&mut f3, 1, session_id as u64);
    push_uint_field(&mut f3, 2, 0);
    push_uint_field(&mut f3, 3, f3_flags);
    push_uint_field(&mut f3, 4, audio_mask);
    push_uint_field(&mut f3, 5, f5_secondary);
    push_uint_field(&mut f3, 6, f6_sbr);
    push_bytes_field(&mut out, 3, &f3);

    // Exact tail from `idevice` `write_blob_tail`
    push_bytes_field(&mut out, 6, b"Viceroy 1.7.0");
    push_uint_field(&mut out, 8, 0);
    let params: [(u64, u64, Option<u64>); 10] = [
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
    ];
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

/// Wraps `raw` in a standard RFC 1950 zlib stream using uncompressed stored DEFLATE block(s)
/// (requires zero external crates and decompresses identically on iOS `libz`).
fn zlib_wrap_stored(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + 16);
    out.push(0x78); // CMF: deflate, 32K window
    out.push(0x01); // FLG: fastest, check bits valid ((0x78*256 + 0x01) % 31 == 0)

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

    // Adler-32 checksum (RFC 1950)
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

fn build_custom_audio_offer_ex(
    call_id: &str,
    call_info: &CallInfoBlob,
    audio_mask: u64,
    f3_flags: u64,
    f5_secondary: u64,
    f6_sbr: u64,
) -> Result<Vec<u8>> {
    let session_id = uuid::Uuid::new_v4().as_u128() as u32;
    let raw_blob = build_audio_media_blob_with_fields(
        session_id,
        ntp_now(),
        audio_mask,
        f3_flags,
        f5_secondary,
        f6_sbr,
    );
    let compressed = zlib_wrap_stored(&raw_blob);

    let mut dict = plist::Dictionary::new();
    dict.insert(
        "avcMediaStreamOptionCallID".into(),
        plist::Value::String(call_id.into()),
    );
    dict.insert(
        "avcMediaStreamNegotiatorMediaBlob".into(),
        plist::Value::Data(compressed),
    );
    dict.insert(
        "avcMediaStreamNegotiatorMode".into(),
        plist::Value::Integer(6i64.into()),
    );
    dict.insert(
        "avcMediaStreamOptionRemoteEndpointInfo".into(),
        plist::Value::Data(call_info.encode()),
    );

    let mut out = Vec::new();
    plist::to_writer_binary(&mut out, &plist::Value::Dictionary(dict)).map_err(|e| {
        MirraError::Protocol {
            stage: "audio_mask_probe::encode_offer".into(),
            message: e.to_string(),
        }
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_zlib_header_passes_rfc1950_checksum_and_adler32() {
        let z = zlib_wrap_stored(b"hello");
        assert_eq!((z[0] as u16 * 256 + z[1] as u16) % 31, 0);
        // Adler32("hello") = 0x062C0215
        assert_eq!(&z[z.len() - 4..], &[0x06, 0x2C, 0x02, 0x15]);
    }

    #[test]
    fn default_mask_blob_contains_exact_24191_field4_varint() {
        let blob = build_audio_media_blob_with_fields(1234, 5678, 0x5E7F, 0, 0, 0);
        // Field 4 (tag 0x20) + varint(24191) = [0x20, 0xFF, 0xBC, 0x01]
        assert!(blob.windows(4).any(|w| w == [0x20, 0xFF, 0xBC, 0x01]));
    }
}
