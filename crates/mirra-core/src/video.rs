use crate::pool::PooledBytes;
use crate::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::time::Instant;
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgba8,
    Nv12,
}

/// YUV luminance/chrominance nominal range carried by NV12 video frames.
///
/// - `Full` (`420f`, `MFNominalRange_0_255`): Y in `[0..255]`, Cb/Cr in `[0..255]` (CoreDevice Mode 5 / Mode 7).
/// - `Limited` (`420v`, `MFNominalRange_16_235`): Y in `[16..235]`, Cb/Cr in `[16..240]` (CoreDevice Mode 2 / Mode 9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorRange {
    #[default]
    Full,
    Limited,
}

/// Raw CoreDevice system audio RTP packet (e.g. PT 101, 48 kHz AAC-ELD 480 samples/frame).
#[derive(Debug, Clone)]
pub struct CoreDeviceAudioPacket {
    pub payload_type: u8,
    pub sequence_number: u16,
    pub timestamp: u32,
    /// Host arrival timestamp when this RTP audio packet entered Mirra.
    pub received_at: Instant,
    /// Optional verified RFC 3550 RTCP-SR NTP media time in microseconds (present only when a
    /// non-zero RTCP Sender Report has anchored this audio stream's RTP clock).
    pub ntp_media_time_us: Option<i64>,
    pub payload: Vec<u8>,
}

/// Unique frame identity scoped to a monotonic session epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct MediaId {
    pub epoch: u64,
    pub sequence: u64,
}

impl MediaId {
    pub const fn new(epoch: u64, sequence: u64) -> Self {
        Self { epoch, sequence }
    }
}

/// Explicit clock provenance for frame timestamps.
/// Synthetic timestamps MUST NEVER be treated as capture clocks or A/V sync anchors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimestampProvenance {
    /// True upstream source clock ticks (e.g., CoreDevice RTP 90 kHz clock).
    SourceTicks { clock_hz: u32 },
    /// Local host monotonic clock captured at packet/AU/decode boundary.
    HostMonotonic,
    /// Locally synthesized fixed-interval ticks (e.g., AirPlay / Mock — invalid for A/V sync).
    Synthetic,
    /// Timestamp provenance unavailable or unverified.
    #[default]
    Unavailable,
}

/// Lightweight per-frame lifecycle metadata carried off-allocation across pipeline stages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameMeta {
    pub id: MediaId,
    pub pts_provenance: TimestampProvenance,
    pub source_timestamp: Option<i64>,
    /// Verified RTCP-SR NTP media timestamp in microseconds (present when anchored by RTCP SR).
    pub ntp_media_time_us: Option<i64>,
    pub ingress_at: Option<Instant>,
    pub decoded_at: Option<Instant>,
    pub is_keyframe: bool,
    pub color_range: ColorRange,
}

impl Default for FrameMeta {
    fn default() -> Self {
        Self {
            id: MediaId::default(),
            pts_provenance: TimestampProvenance::Unavailable,
            source_timestamp: None,
            ntp_media_time_us: None,
            ingress_at: None,
            decoded_at: None,
            is_keyframe: false,
            color_range: ColorRange::Full,
        }
    }
}

/// Typed result of a single GPU render pass so surface reconfigurations and repeat redraws
/// NEVER inflate `unique_frames_presented` or `frames_presented`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderOutcome {
    /// A brand-new unique video frame (`MediaId`) was submitted and presented to the swapchain.
    NewFrameSubmitted(MediaId),
    /// Swapchain presented a UI/chrome redraw reusing the previously uploaded frame.
    RepeatedRedraw,
    /// Swapchain surface was Lost/Outdated and reconfigured without presenting a new video frame.
    SurfaceReconfigured,
    /// Swapchain presented before any decoded video frame arrived.
    NoFrame,
}

#[derive(Debug, Clone)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    /// Optional row stride in bytes for `PixelFormat::Nv12` (when `>= width`, allows preserving
    /// 256-byte GPU-aligned D3D11 staging row pitch directly into `wgpu::Queue::write_texture`
    /// without row-by-row repacking). `0` means tightly packed (`width`).
    pub stride: u32,
    pub format: PixelFormat,
    pub pts_us: u64,
    pub frame_seq: u64,
    pub meta: FrameMeta,
    pub data: PooledBytes,
}

impl VideoFrame {
    /// Effective row stride in bytes for NV12 luma/chroma planes (`>= width`).
    #[inline]
    pub fn nv12_row_stride(&self) -> u32 {
        self.stride.max(self.width)
    }
}

/// Complete compressed Annex-B video access unit passed from network/depacketizer ingress
/// into the hardware/WMF decoder queue.
#[derive(Debug, Clone)]
pub struct CompressedAccessUnit {
    pub data: Vec<u8>,
    pub rtp_timestamp: Option<u32>,
    /// Verified RFC 3550 RTCP-SR NTP media time in microseconds when available.
    pub ntp_media_time_us: Option<i64>,
    pub ingress_at: Instant,
    pub is_keyframe: bool,
    pub has_param_sets: bool,
    /// Set when RTP loss or bounded queue overflow occurred immediately before this AU,
    /// instructing the decoder to flush and resync cleanly on the next IRAP/IDR boundary.
    pub discontinuity: bool,
}

/// Summary of HEVC Annex-B NAL unit types present inside an access unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HevcAuFlags {
    pub is_irap: bool,
    pub has_vps: bool,
    pub has_sps: bool,
    pub has_pps: bool,
}

impl HevcAuFlags {
    pub const fn has_all_param_sets(self) -> bool {
        self.has_vps && self.has_sps && self.has_pps
    }
}

/// Inspects an HEVC Annex-B byte buffer for VPS(32), SPS(33), PPS(34), and IRAP keyframes (16..=21).
/// Pure, zero-allocation SWAR-accelerated scanner safe for untrusted/truncated network buffers.
pub fn inspect_hevc_annex_b(data: &[u8]) -> HevcAuFlags {
    let mut flags = HevcAuFlags::default();
    let len = data.len();
    let mut i = 0usize;
    while i + 3 < len {
        // SWAR fast-skip: jump 8 bytes at a time whenever none of the 8 bytes is `0x00`.
        while i + 11 < len {
            let word = u64::from_ne_bytes([
                data[i],
                data[i + 1],
                data[i + 2],
                data[i + 3],
                data[i + 4],
                data[i + 5],
                data[i + 6],
                data[i + 7],
            ]);
            // Standard SWAR zero-byte test: non-zero iff any byte in `word` is 0x00
            let has_zero = word.wrapping_sub(0x0101_0101_0101_0101) & !word & 0x8080_8080_8080_8080;
            if has_zero != 0 {
                break;
            }
            i += 8;
        }
        if i + 3 >= len {
            break;
        }
        let sc_len = if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                3
            } else if i + 4 < len && data[i + 2] == 0 && data[i + 3] == 1 {
                4
            } else {
                0
            }
        } else {
            0
        };
        if sc_len > 0 {
            let nal_pos = i + sc_len;
            if nal_pos < len {
                let nal_type = (data[nal_pos] >> 1) & 0x3F;
                match nal_type {
                    32 => flags.has_vps = true,
                    33 => flags.has_sps = true,
                    34 => flags.has_pps = true,
                    16..=21 => flags.is_irap = true,
                    _ => {}
                }
            }
            i = nal_pos + 1;
        } else {
            i += 1;
        }
    }
    flags
}

/// Pluggable video stream source (CoreDevice HEVC, AirPlay H.264/HEVC, WDA MJPEG, or Mock).
#[async_trait]
pub trait VideoSource: Send + Sync {
    fn backend_name(&self) -> &'static str;

    /// Runs the capture/decode loop, pushing latest frames into `tx` (drop-oldest semantics via watch).
    async fn run(
        self: Box<Self>,
        tx: watch::Sender<Option<VideoFrame>>,
        shutdown: watch::Receiver<bool>,
    ) -> Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspects_hevc_annex_b_param_sets_and_irap_keyframes() {
        // VPS (32 -> 0x40), SPS (33 -> 0x42), PPS (34 -> 0x44), IDR_W_RADL (19 -> 0x26)
        let idr_au = [
            0, 0, 0, 1, 0x40, 0x01, 0xAA, 0, 0, 0, 1, 0x42, 0x01, 0xBB, 0, 0, 1, 0x44, 0x01, 0xCC,
            0, 0, 0, 1, 0x26, 0x01, 0xDD,
        ];
        let flags = inspect_hevc_annex_b(&idr_au);
        assert!(flags.has_vps);
        assert!(flags.has_sps);
        assert!(flags.has_pps);
        assert!(flags.has_all_param_sets());
        assert!(flags.is_irap);

        // TRAIL_R non-keyframe P-slice (NAL type 1 -> 0x02)
        let p_au = [0, 0, 0, 1, 0x02, 0x01, 0xEE, 0xFF];
        let p_flags = inspect_hevc_annex_b(&p_au);
        assert!(!p_flags.is_irap);
        assert!(!p_flags.has_all_param_sets());
    }
}
