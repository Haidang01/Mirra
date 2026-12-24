#[cfg(target_os = "windows")]
mod com_raii;
#[cfg(target_os = "windows")]
mod decoder_win;
mod nv12_crop;
#[cfg(target_os = "windows")]
mod probe_win;
#[cfg(not(target_os = "windows"))]
mod stub;

use crate::decoder::CandidateAttempt;
use crate::native_test_schema::AccelerationEvidence;
use mirra_core::{ColorRange, PooledBytes};
use serde::{Deserialize, Serialize};

/// Maximum Annex-B access unit size accepted by `WmfVideoDecoder` (16 MiB guard against OOM / u32 truncation).
pub const MAX_ANNEX_B_INPUT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum consecutive `MF_E_TRANSFORM_STREAM_CHANGE` events allowed in a single output drain.
const MAX_STREAM_CHANGES: u32 = 4;

/// Structured probe status for a Windows Media Foundation codec MFT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WmfCodecProbeStatus {
    UnsupportedPlatform,
    PlatformUnavailable {
        stage: crate::native_test_schema::NativeTestStage,
        reason_code: String,
        hresult: Option<String>,
        detail: String,
    },
    Absent {
        candidate_count: u32,
    },
    CandidatesFound {
        candidate_count: u32,
        sync_count: u32,
        hardware_or_async_count: u32,
    },
    Unknown {
        stage: crate::native_test_schema::NativeTestStage,
        reason_code: String,
        hresult: Option<String>,
        detail: String,
    },
}

/// Codec supported by Windows Media Foundation hardware/software decoder MFT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WmfCodec {
    H264,
    Hevc,
}

impl WmfCodec {
    pub fn as_str(self) -> &'static str {
        match self {
            WmfCodec::H264 => "h264",
            WmfCodec::Hevc => "hevc",
        }
    }
}

/// Honest transfer pipeline classification.
/// Reduced-copy is NEVER mislabeled as Zero-Copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PipelineTransferMode {
    /// WMF hardware DXVA D3D11 decode into GPU surface + cached staging readback into recycled buffer pool.
    HardwareDecodeReducedCopy,
    /// WMF synchronous decode with reusable input/output buffers and recycled frame buffer pool.
    SoftwareDecodeReducedCopy,
    /// Legacy unpooled CPU copy baseline.
    #[default]
    CpuCopy,
}

impl PipelineTransferMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HardwareDecodeReducedCopy => "hardware_decode_reduced_copy",
            Self::SoftwareDecodeReducedCopy => "software_decode_reduced_copy",
            Self::CpuCopy => "cpu_copy",
        }
    }
}

/// Decoder construction options (enables paired A/B benchmarking in P03).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WmfDecoderOptions {
    pub enable_d3d11_dxva: bool,
    pub enable_buffer_pool: bool,
    /// When `true` and the decoded surface has no crop padding (`crop == 0` and `vis == coded`),
    /// preserves the GPU staging `RowPitch` directly into `DecodedNv12Frame::stride` using a single
    /// contiguous `memcpy` instead of row-by-row repacking (eliminating both D3D11 and `wgpu`
    /// 256-byte row-alignment repacking loops on live 60fps streams).
    pub preserve_gpu_stride: bool,
}

impl Default for WmfDecoderOptions {
    fn default() -> Self {
        Self {
            enable_d3d11_dxva: true,
            enable_buffer_pool: true,
            preserve_gpu_stride: false,
        }
    }
}

/// Initialization evidence returned by `WmfVideoDecoder::new_codec_detailed`.
#[derive(Debug, Clone)]
pub struct DecoderInitInfo {
    pub candidate_count: u32,
    pub sync_candidates: u32,
    pub async_or_hw_candidates: u32,
    pub selected_index: u32,
    pub selected_is_async: bool,
    pub dxva_manager_bound: bool,
    pub adapter_name: Option<String>,
    pub acceleration: AccelerationEvidence,
    pub transfer_mode: PipelineTransferMode,
    pub attempts: Vec<CandidateAttempt>,
}

/// Decoded NV12 frame (Y plane `stride * h` followed by interleaved UV plane `stride * (h / 2)`).
#[derive(Debug, Clone)]
pub struct DecodedNv12Frame {
    pub width: u32,
    pub height: u32,
    /// Row stride in bytes (`>= width`). Equals `width` when tightly packed, or the GPU staging
    /// `RowPitch` (typically 256-byte aligned) when `preserve_gpu_stride` fast path is active.
    pub stride: u32,
    pub nv12_data: PooledBytes,
    /// True iff this frame was read directly from a hardware D3D11 `IMFDXGIBuffer` GPU surface.
    pub from_gpu_surface: bool,
    /// Authoritative YUV nominal range reported by WMF (`MF_MT_VIDEO_NOMINAL_RANGE` from HEVC/H.264 VUI).
    pub color_range: ColorRange,
}

#[cfg(target_os = "windows")]
pub use decoder_win::WmfVideoDecoder;
#[cfg(target_os = "windows")]
pub use probe_win::probe_wmf_codec;
#[cfg(not(target_os = "windows"))]
pub use stub::{probe_wmf_codec, WmfVideoDecoder};

pub use nv12_crop::{crop_nv12_planes, crop_nv12_planes_checked, crop_nv12_planes_into};
pub type WmfH264Decoder = WmfVideoDecoder;
