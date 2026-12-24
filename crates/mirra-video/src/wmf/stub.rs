use super::{DecodedNv12Frame, DecoderInitInfo, WmfCodec};
use crate::decoder::DecoderError;
use mirra_core::{MirraError, Result};

pub struct WmfVideoDecoder;

impl WmfVideoDecoder {
    pub fn new_codec_detailed(
        _codec: WmfCodec,
        _w: u32,
        _h: u32,
    ) -> std::result::Result<(Self, DecoderInitInfo), DecoderError> {
        Err(DecoderError::UnsupportedPlatform)
    }

    pub fn new_codec_with_options(
        _codec: WmfCodec,
        _w: u32,
        _h: u32,
        _options: super::WmfDecoderOptions,
    ) -> std::result::Result<(Self, DecoderInitInfo), DecoderError> {
        Err(DecoderError::UnsupportedPlatform)
    }

    pub fn new_codec(_codec: WmfCodec, _w: u32, _h: u32) -> Result<Self> {
        Err(MirraError::Video(
            "Windows Media Foundation decoder is only available on Windows".into(),
        ))
    }

    pub fn new(_w: u32, _h: u32) -> Result<Self> {
        Self::new_codec(WmfCodec::H264, _w, _h)
    }

    pub fn decode_annex_b(
        &mut self,
        _annex_b: &[u8],
        _pts_100ns: i64,
    ) -> Result<Option<DecodedNv12Frame>> {
        Ok(None)
    }

    pub fn decode_annex_b_typed(
        &mut self,
        _annex_b: &[u8],
        _pts_100ns: i64,
    ) -> std::result::Result<Option<DecodedNv12Frame>, DecoderError> {
        Err(DecoderError::UnsupportedPlatform)
    }

    pub fn flush(&mut self) {}

    pub fn dimensions(&self) -> (u32, u32) {
        (0, 0)
    }

    pub fn is_hardware_dxva_verified(&self) -> bool {
        false
    }

    pub fn is_device_lost(&self) -> bool {
        false
    }

    pub fn adapter_name(&self) -> Option<&str> {
        None
    }

    pub fn transfer_mode(&self) -> super::PipelineTransferMode {
        super::PipelineTransferMode::CpuCopy
    }
}

pub fn probe_wmf_codec(_codec: WmfCodec) -> super::WmfCodecProbeStatus {
    super::WmfCodecProbeStatus::UnsupportedPlatform
}
