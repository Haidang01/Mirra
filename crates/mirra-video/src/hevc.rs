//! HEVC decoder selection: FFmpeg first (free, bundled), Windows Media Foundation as fallback.

use crate::decoder::DecoderStage;
use crate::decoder::{DecoderCapabilityState, DecoderError, DecoderProbe, DecoderProbeReport};
use crate::ffmpeg_hevc::FfmpegHevcDecoder;
use crate::native_test_schema::AccelerationEvidence;
use crate::wmf::{
    DecodedNv12Frame, DecoderInitInfo, PipelineTransferMode, WmfCodec, WmfDecoderOptions,
    WmfVideoDecoder,
};
use tracing::{info, warn};

/// `reason_code` reported when the bundled FFmpeg decoder is the one in use.
pub const FFMPEG_READY_CODE: &str = "OK_FFMPEG";

pub enum HevcDecoder {
    Ffmpeg(FfmpegHevcDecoder),
    Windows(WmfVideoDecoder),
}

impl HevcDecoder {
    /// `enable_dxva` only applies to the Windows fallback.
    pub fn open(
        width: u32,
        height: u32,
        enable_dxva: bool,
    ) -> Result<(Self, DecoderInitInfo), DecoderError> {
        match FfmpegHevcDecoder::open() {
            Ok(decoder) => {
                info!("HEVC decoder: FFmpeg (CPU)");
                Ok((Self::Ffmpeg(decoder), ffmpeg_init_info()))
            }
            Err(ffmpeg_error) => {
                warn!("FFmpeg HEVC decoder unavailable ({ffmpeg_error}); trying Windows");
                let (decoder, info) = WmfVideoDecoder::new_codec_with_options(
                    WmfCodec::Hevc,
                    width,
                    height,
                    WmfDecoderOptions {
                        enable_d3d11_dxva: enable_dxva,
                        enable_buffer_pool: true,
                        preserve_gpu_stride: true,
                    },
                )?;
                Ok((Self::Windows(decoder), info))
            }
        }
    }

    pub fn decode_annex_b(
        &mut self,
        annex_b: &[u8],
        pts_100ns: i64,
    ) -> Result<Option<DecodedNv12Frame>, DecoderError> {
        match self {
            Self::Ffmpeg(d) => d.decode_annex_b(annex_b, pts_100ns),
            Self::Windows(d) => d.decode_annex_b_typed(annex_b, pts_100ns),
        }
    }

    pub fn flush(&mut self) {
        match self {
            Self::Ffmpeg(d) => d.flush(),
            Self::Windows(d) => d.flush(),
        }
    }

    pub fn is_device_lost(&self) -> bool {
        match self {
            Self::Ffmpeg(_) => false,
            Self::Windows(d) => d.is_device_lost(),
        }
    }

    pub fn transfer_mode(&self) -> PipelineTransferMode {
        match self {
            Self::Ffmpeg(_) => PipelineTransferMode::SoftwareDecodeReducedCopy,
            Self::Windows(d) => d.transfer_mode(),
        }
    }

    /// Text shown in the statistics overlay.
    pub fn acceleration_label(&self, from_gpu_surface: bool) -> &'static str {
        match self {
            Self::Ffmpeg(_) => "FFmpeg HEVC (CPU)",
            Self::Windows(_) if from_gpu_surface => "WMF D3D11 DXVA Hardware (Reduced-Copy Pool)",
            Self::Windows(_) => "WMF Sync NV12 (Pooled Reduced-Copy)",
        }
    }
}

fn ffmpeg_init_info() -> DecoderInitInfo {
    DecoderInitInfo {
        candidate_count: 1,
        sync_candidates: 1,
        async_or_hw_candidates: 0,
        selected_index: 0,
        selected_is_async: false,
        dxva_manager_bound: false,
        adapter_name: None,
        acceleration: AccelerationEvidence::Software,
        transfer_mode: PipelineTransferMode::SoftwareDecodeReducedCopy,
        attempts: Vec::new(),
    }
}

/// Reports whether any usable HEVC decoder exists, in the order `HevcDecoder::open` tries them.
pub fn probe_hevc_decoder() -> DecoderProbeReport {
    match FfmpegHevcDecoder::open() {
        Ok(_) => DecoderProbeReport {
            codec: WmfCodec::Hevc.as_str().to_string(),
            state: DecoderCapabilityState::Available,
            stage: DecoderStage::StartStreaming,
            candidate_count: 1,
            sync_candidates: 1,
            async_or_hw_candidates: 0,
            acceleration: AccelerationEvidence::Software,
            reason_code: FFMPEG_READY_CODE.to_string(),
            hresult: None,
            detail: "Bundled FFmpeg HEVC decoder ready".to_string(),
            attempts: Vec::new(),
        },
        Err(ffmpeg_error) => {
            let mut report = DecoderProbe::probe_codec(WmfCodec::Hevc);
            report.detail = format!("{} | FFmpeg: {ffmpeg_error}", report.detail);
            report
        }
    }
}
