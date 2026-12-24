use idevice::services::core_device::display_stream::{build_screen_video_offer, CallInfoBlob};
use mirra_core::{MirraError, Result, StreamingProfile};
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

const SCREEN_HEVC_FLS: &str =
    "FLS;MS:-1;LF:-1;LTR;CABAC;POS:0;EOD:1;HTS:2;RR:3;AR:16/9,5/8;XR:16/9,5/8;";

/// FourCC `'420v'` (`0x34323076` = `875704438`): 8-bit 4:2:0 video/limited range (16..235).
pub const PIXEL_FORMAT_420V: u32 = u32::from_be_bytes(*b"420v");
/// FourCC `'420f'` (`0x34323066` = `875704422`): 8-bit 4:2:0 full range (0..255).
pub const PIXEL_FORMAT_420F: u32 = u32::from_be_bytes(*b"420f");
/// FourCC `'444f'` (`0x34343466` = `875836518`): 8-bit 4:4:4 full range (`kCVPixelFormatType_444YpCbCr8BiPlanarFullRange`).
pub const PIXEL_FORMAT_444F: u32 = u32::from_be_bytes(*b"444f");

/// Supported Apple CoreDevice `AVCMediaStreamNegotiatorMode` profiles empirically verified on
/// iPhone 14 Pro (`iPhone15,2`, iOS 27.3 `AVConference`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreDeviceNegotiatorMode {
    /// Mode 5 (baseline default): 1184x2560 padded, 6 Mbps max / 333 kbps min, 420f, JBM=1.
    #[default]
    Mode5Default,
    /// Mode 2: native 1:1 (1179x2556), 40 Mbps max / 20 Mbps min, 420v, JBM=1.
    Mode2HighBitrate,
    /// Mode 7: native 1:1 (1179x2556), 60 Mbps max / 20 Mbps min, 420f (observed with standard FLS), JBM=1.
    Mode7UltraBitrate,
    /// Mode 9: native 1:1 (1179x2556), 40 Mbps max / 20 Mbps min, 420v, JBM=0 (low-latency).
    Mode9LowLatency,
}

impl CoreDeviceNegotiatorMode {
    pub const fn as_i64(self) -> i64 {
        match self {
            Self::Mode5Default => 5,
            Self::Mode2HighBitrate => 2,
            Self::Mode7UltraBitrate => 7,
            Self::Mode9LowLatency => 9,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Mode5Default => "mode5 (6Mbps 420f JBM=1)",
            Self::Mode2HighBitrate => "mode2 (40Mbps 420v JBM=1)",
            Self::Mode7UltraBitrate => "mode7 (60Mbps 420f JBM=1)",
            Self::Mode9LowLatency => "mode9 (40Mbps 420v JBM=0)",
        }
    }

    pub const fn from_i64(v: i64) -> Option<Self> {
        match v {
            5 => Some(Self::Mode5Default),
            2 => Some(Self::Mode2HighBitrate),
            7 => Some(Self::Mode7UltraBitrate),
            9 => Some(Self::Mode9LowLatency),
            _ => None,
        }
    }
}

/// User / CLI preference for selecting CoreDevice `AVCMediaStreamNegotiatorMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreDeviceNegotiatorPreference {
    /// Automatic transport- and profile-aware mode selection.
    #[default]
    Auto,
    /// Explicit override for empirical A/B benchmarking or manual tuning.
    Fixed(CoreDeviceNegotiatorMode),
}

impl CoreDeviceNegotiatorPreference {
    /// Resolves the target negotiator mode for the active transport and streaming profile.
    ///
    /// - **Wi-Fi (`Auto`)**: always uses **Mode 5** (`0.3..6.0 Mbps`) because Modes 2/7/9 enforce
    ///   `TXMinBitrate = 20 Mbps`, which risks stalls on congested LANs.
    /// - **USB (`Auto`)**: maps to empirically validated high-bitrate modes on USB 2.0/3.0:
    ///   - `Auto` / `LowLatency` / `Balanced` -> **Mode 9** (`20..40 Mbps`, `JBM=0`, native `1178x2556`,
    ///     lowest P50/P95/P99/max decode latency and 6.9x higher bitrate than Mode 5).
    ///   - `HighQuality` -> **Mode 2** (`20..40 Mbps`, `JBM=1` steady jitter cushion, native `1180x2556`).
    /// - **`Fixed(mode)`**: honors explicit CLI override for benchmarking or troubleshooting.
    pub const fn resolve(
        self,
        profile: StreamingProfile,
        is_wifi: bool,
    ) -> CoreDeviceNegotiatorMode {
        match self {
            Self::Fixed(m) => m,
            Self::Auto => {
                if is_wifi {
                    CoreDeviceNegotiatorMode::Mode5Default
                } else {
                    match profile {
                        StreamingProfile::HighQuality => CoreDeviceNegotiatorMode::Mode2HighBitrate,
                        StreamingProfile::Auto
                        | StreamingProfile::LowLatency
                        | StreamingProfile::Balanced => CoreDeviceNegotiatorMode::Mode9LowLatency,
                    }
                }
            }
        }
    }
}

/// Negotiated `com.apple.coredevice.displayservice` video stream metadata returned by iOS.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NegotiatedStreamInfo {
    pub requested_mode: i64,
    pub effective_mode: i64,
    pub fell_back_to_mode5: bool,
    pub fallback_reason: Option<String>,
    pub video_stream_mode: Option<u32>,
    pub framerate: Option<u32>,
    pub custom_width: Option<u32>,
    pub custom_height: Option<u32>,
    pub tx_max_bitrate_bps: Option<u64>,
    pub tx_min_bitrate_bps: Option<u64>,
    pub pixel_format_fourcc: Option<u32>,
    pub jitter_buffer_mode: Option<u32>,
    pub codec_feature_list: Option<String>,
}

impl NegotiatedStreamInfo {
    /// Decodes the big-endian FourCC integer (e.g. `875704438` -> `"420v"`).
    pub fn pixel_format_str(&self) -> Option<String> {
        let code = self.pixel_format_fourcc?;
        let bytes = code.to_be_bytes();
        if bytes.iter().all(|b| b.is_ascii_graphic()) {
            Some(String::from_utf8_lossy(&bytes).into_owned())
        } else {
            Some(format!("0x{code:08X}"))
        }
    }

    /// True when iOS negotiated a video/limited-range pixel format (`'420v'`).
    pub fn is_limited_color_range(&self) -> bool {
        self.pixel_format_fourcc == Some(PIXEL_FORMAT_420V)
    }
}

/// Builds the binary plist video offer for `com.apple.coredevice.displayservice`.
///
/// For `Mode5Default`, delegates verbatim to `idevice`'s `build_screen_video_offer` so the
/// proven baseline remains byte-for-byte identical. For Modes 2, 7, and 9, builds a self-contained
/// V1 `VCMediaNegotiationBlob` protobuf with high-bandwidth link parameters and stored-zlib wrapper.
pub fn build_video_offer_for_mode(
    call_id: &str,
    call_info: &CallInfoBlob,
    ssrc: u32,
    mode: CoreDeviceNegotiatorMode,
) -> Result<Vec<u8>> {
    if mode == CoreDeviceNegotiatorMode::Mode5Default {
        return build_screen_video_offer(call_id, call_info, ssrc)
            .map_err(|e| MirraError::Video(format!("video offer (mode 5): {e}")));
    }

    let raw_blob = build_high_bandwidth_video_media_blob(ssrc, ntp_now());
    let compressed = zlib_wrap_stored(&raw_blob);
    wrap_offer_plist(call_id, call_info, &compressed, mode.as_i64())
}

/// Extracts `NegotiatedStreamInfo` from a `start_media_stream` or `get_media_stream_server_status`
/// plist response, merging missing fields from `existing` when available.
pub fn extract_negotiated_stream_info(val: &plist::Value, existing: &mut NegotiatedStreamInfo) {
    let Some(stream_cfg) = find_video_stream_config(val) else {
        return;
    };
    if existing.video_stream_mode.is_none() {
        existing.video_stream_mode = stream_cfg
            .get("VideoStreamMode")
            .and_then(|v| v.as_unsigned_integer())
            .map(|n| n as u32);
    }
    if existing.framerate.is_none() {
        existing.framerate = stream_cfg
            .get("Framerate")
            .and_then(|v| v.as_unsigned_integer())
            .filter(|&n| n > 0)
            .map(|n| n as u32);
    }
    if existing.custom_width.is_none() {
        existing.custom_width = stream_cfg
            .get("CustomWidth")
            .and_then(|v| v.as_unsigned_integer())
            .filter(|&n| n > 0)
            .map(|n| n as u32);
    }
    if existing.custom_height.is_none() {
        existing.custom_height = stream_cfg
            .get("CustomHeight")
            .and_then(|v| v.as_unsigned_integer())
            .filter(|&n| n > 0)
            .map(|n| n as u32);
    }
    if existing.tx_max_bitrate_bps.is_none() {
        existing.tx_max_bitrate_bps = stream_cfg
            .get("TXMaxBitrate")
            .and_then(|v| v.as_unsigned_integer());
    }
    if existing.tx_min_bitrate_bps.is_none() {
        existing.tx_min_bitrate_bps = stream_cfg
            .get("TXMinBitrate")
            .and_then(|v| v.as_unsigned_integer());
    }
    if existing.pixel_format_fourcc.is_none() {
        existing.pixel_format_fourcc = stream_cfg
            .get("PixelFormat")
            .and_then(|v| v.as_unsigned_integer())
            .map(|n| n as u32);
    }
    if existing.jitter_buffer_mode.is_none() {
        existing.jitter_buffer_mode = stream_cfg
            .get("JitterBufferMode")
            .and_then(|v| v.as_unsigned_integer())
            .map(|n| n as u32);
    }
    if existing.codec_feature_list.is_none() {
        existing.codec_feature_list = stream_cfg
            .get("TxCodecFeatureListString")
            .and_then(|v| v.as_string())
            .map(|s| s.to_string());
    }
}

fn find_video_stream_config(val: &plist::Value) -> Option<&plist::Dictionary> {
    let dict = val.as_dictionary()?;
    if let Some(cfg) = dict
        .get("connection")
        .and_then(|c| c.as_dictionary())
        .and_then(|c| c.get("streamConfig"))
        .and_then(|s| s.as_dictionary())
    {
        return Some(cfg);
    }
    if let Some(sessions) = dict.get("sessions").and_then(|s| s.as_array()) {
        for sess in sessions {
            let Some(conn) = sess
                .as_dictionary()
                .and_then(|d| d.get("connection"))
                .and_then(|c| c.as_dictionary())
            else {
                continue;
            };
            if conn.get("type").and_then(|t| t.as_string()) != Some("video") {
                continue;
            }
            if let Some(cfg) = conn.get("streamConfig").and_then(|s| s.as_dictionary()) {
                return Some(cfg);
            }
        }
    }
    None
}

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
) {
    let mut m = Vec::with_capacity(32);
    push_uint_field(&mut m, 1, 1);
    push_uint_field(&mut m, 2, variant);
    push_uint_field(&mut m, 3, formats);
    push_uint_field(&mut m, 4, preferred);
    if let Some(ext1) = formats_ext1 {
        push_uint_field(&mut m, 5, ext1);
    }
    push_bytes_field(out, 2, &m);
}

fn build_high_bandwidth_video_media_blob(session_id: u32, ntp_time: u64) -> Vec<u8> {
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
    push_format_desc(&mut h264, 1, 0xc3c3, 0, None);
    push_format_desc(&mut h264, 2, 0xc3c3, 0, None);
    push_format_desc(&mut h264, 1, 0xc3c3, 0, None);
    push_format_desc(&mut h264, 2, 0xc3c3, 0, None);
    push_bytes_field(&mut h264, 3, b"FLS;SW:1;");
    push_uint_field(&mut h264, 4, 1);
    push_bytes_field(&mut screen, 3, &h264);

    // HEVC (PT 100) — advertise full format mask for high-bitrate modes 2/7/9
    let mut hevc = Vec::with_capacity(160);
    push_uint_field(&mut hevc, 1, 100);
    push_format_desc(&mut hevc, 1, 0xFFFF_FFFF, 0, Some(0xFFFF_FFFF));
    push_format_desc(&mut hevc, 2, 0xFFFF_FFFF, 0, Some(0xFFFF_FFFF));
    push_bytes_field(&mut hevc, 3, SCREEN_HEVC_FLS.as_bytes());
    push_uint_field(&mut hevc, 4, 1);
    push_bytes_field(&mut screen, 3, &hevc);

    push_uint_field(&mut screen, 7, 1);
    push_uint_field(&mut screen, 8, 1);
    push_uint_field(&mut screen, 12, 1);
    push_bytes_field(&mut out, 5, &screen);

    push_bytes_field(&mut out, 6, b"Viceroy 1.7.0");
    push_uint_field(&mut out, 8, 0);
    let params: [(u64, u64, Option<u64>); 10] = [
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
    plist::to_writer_binary(&mut out, &plist::Value::Dictionary(dict))
        .map_err(|e| MirraError::Video(format!("encode video offer plist (mode {mode}): {e}")))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fourcc_constants_and_limited_range_detection_match_apple_values() {
        assert_eq!(PIXEL_FORMAT_420V, 875_704_438);
        assert_eq!(PIXEL_FORMAT_420F, 875_704_422);
        assert_eq!(PIXEL_FORMAT_444F, 875_836_518);

        let info_v = NegotiatedStreamInfo {
            pixel_format_fourcc: Some(875_704_438),
            ..Default::default()
        };
        assert_eq!(info_v.pixel_format_str().as_deref(), Some("420v"));
        assert!(info_v.is_limited_color_range());

        let info_f = NegotiatedStreamInfo {
            pixel_format_fourcc: Some(875_704_422),
            ..Default::default()
        };
        assert_eq!(info_f.pixel_format_str().as_deref(), Some("420f"));
        assert!(!info_f.is_limited_color_range());

        let info_444 = NegotiatedStreamInfo {
            pixel_format_fourcc: Some(875_836_518),
            ..Default::default()
        };
        assert_eq!(info_444.pixel_format_str().as_deref(), Some("444f"));
        assert!(!info_444.is_limited_color_range());
    }

    #[test]
    fn builds_valid_binary_plist_offer_with_requested_negotiator_mode() {
        let call_info = CallInfoBlob {
            call_id: 1,
            client_version: 1,
            device_type: "Mac".into(),
            framework_version: "2200.1".into(),
            os_version: "15.0".into(),
            device_name: Some("Mirra".into()),
            audio_device_uid: None,
        };
        for mode in [
            CoreDeviceNegotiatorMode::Mode5Default,
            CoreDeviceNegotiatorMode::Mode2HighBitrate,
            CoreDeviceNegotiatorMode::Mode7UltraBitrate,
            CoreDeviceNegotiatorMode::Mode9LowLatency,
        ] {
            let bytes = build_video_offer_for_mode("TEST-CALL-ID", &call_info, 0x1D0C_0001, mode)
                .expect("offer build should succeed");
            let val: plist::Value =
                plist::from_bytes(&bytes).expect("offer should be valid binary plist");
            let dict = val.as_dictionary().expect("offer root must be dictionary");
            let encoded_mode = dict
                .get("avcMediaStreamNegotiatorMode")
                .and_then(|v| v.as_signed_integer())
                .expect("offer must contain avcMediaStreamNegotiatorMode");
            assert_eq!(encoded_mode, mode.as_i64());
            let blob = dict
                .get("avcMediaStreamNegotiatorMediaBlob")
                .and_then(|v| v.as_data())
                .expect("offer must contain media blob");
            assert!(blob.len() > 32);
            assert_eq!(blob[0], 0x78, "media blob must start with zlib header");
        }
    }

    #[test]
    fn extracts_negotiated_stream_config_from_server_status_sessions() {
        let mut sc = plist::Dictionary::new();
        sc.insert("VideoStreamMode".into(), plist::Value::Integer(5u64.into()));
        sc.insert("Framerate".into(), plist::Value::Integer(60u64.into()));
        sc.insert("CustomWidth".into(), plist::Value::Integer(1179u64.into()));
        sc.insert("CustomHeight".into(), plist::Value::Integer(2556u64.into()));
        sc.insert(
            "TXMaxBitrate".into(),
            plist::Value::Integer(40_000_000u64.into()),
        );
        sc.insert(
            "TXMinBitrate".into(),
            plist::Value::Integer(20_000_000u64.into()),
        );
        sc.insert(
            "PixelFormat".into(),
            plist::Value::Integer(875_704_438u64.into()),
        );
        sc.insert(
            "JitterBufferMode".into(),
            plist::Value::Integer(0u64.into()),
        );
        sc.insert(
            "TxCodecFeatureListString".into(),
            plist::Value::String("FLS;HTS:2".into()),
        );

        let mut conn = plist::Dictionary::new();
        conn.insert("type".into(), plist::Value::String("video".into()));
        conn.insert("streamConfig".into(), plist::Value::Dictionary(sc));

        let mut sess = plist::Dictionary::new();
        sess.insert("connection".into(), plist::Value::Dictionary(conn));

        let mut root = plist::Dictionary::new();
        root.insert(
            "sessions".into(),
            plist::Value::Array(vec![plist::Value::Dictionary(sess)]),
        );

        let mut info = NegotiatedStreamInfo {
            requested_mode: 9,
            effective_mode: 9,
            ..Default::default()
        };
        extract_negotiated_stream_info(&plist::Value::Dictionary(root), &mut info);
        assert_eq!(info.video_stream_mode, Some(5));
        assert_eq!(info.framerate, Some(60));
        assert_eq!(info.custom_width, Some(1179));
        assert_eq!(info.custom_height, Some(2556));
        assert_eq!(info.tx_max_bitrate_bps, Some(40_000_000));
        assert_eq!(info.tx_min_bitrate_bps, Some(20_000_000));
        assert_eq!(info.pixel_format_str().as_deref(), Some("420v"));
        assert_eq!(info.jitter_buffer_mode, Some(0));
        assert!(info.is_limited_color_range());
    }

    #[test]
    fn auto_negotiator_mode_picks_verified_usb_modes_and_keeps_wifi_on_mode5() {
        let auto = CoreDeviceNegotiatorPreference::Auto;
        // USB: verified high-bitrate modes
        assert_eq!(
            auto.resolve(StreamingProfile::LowLatency, false),
            CoreDeviceNegotiatorMode::Mode9LowLatency
        );
        assert_eq!(
            auto.resolve(StreamingProfile::Balanced, false),
            CoreDeviceNegotiatorMode::Mode9LowLatency
        );
        assert_eq!(
            auto.resolve(StreamingProfile::Auto, false),
            CoreDeviceNegotiatorMode::Mode9LowLatency
        );
        assert_eq!(
            auto.resolve(StreamingProfile::HighQuality, false),
            CoreDeviceNegotiatorMode::Mode2HighBitrate
        );

        // Wi-Fi: always Mode 5 under Auto (avoids 20 Mbps minimum floor stalls)
        for profile in [
            StreamingProfile::Auto,
            StreamingProfile::LowLatency,
            StreamingProfile::Balanced,
            StreamingProfile::HighQuality,
        ] {
            assert_eq!(
                auto.resolve(profile, true),
                CoreDeviceNegotiatorMode::Mode5Default
            );
        }

        // Explicit Fixed override wins on both USB and Wi-Fi
        let fixed7 =
            CoreDeviceNegotiatorPreference::Fixed(CoreDeviceNegotiatorMode::Mode7UltraBitrate);
        assert_eq!(
            fixed7.resolve(StreamingProfile::Balanced, false),
            CoreDeviceNegotiatorMode::Mode7UltraBitrate
        );
        assert_eq!(
            fixed7.resolve(StreamingProfile::Balanced, true),
            CoreDeviceNegotiatorMode::Mode7UltraBitrate
        );
    }
}
