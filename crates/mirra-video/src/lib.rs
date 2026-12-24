pub mod airplay;
pub mod audio;
#[cfg(target_os = "windows")]
mod background_speed;
pub mod coredevice;
pub mod coredevice_audio;
pub mod d3d11_dxva;
pub mod decoder;
pub mod ffmpeg_hevc;
pub mod hevc;
pub mod libavcodec_eld;
pub mod mjpeg;
pub mod mock;
pub mod native_test_schema;
pub mod poc_audio;
pub mod wmf;
pub mod wmf_platform;

pub use airplay::{avcc_to_annex_b, AirPlayConfig, AirPlayReceiver};
pub use audio::{list_audio_output_devices, AudioOutput, AudioOutputConfig, AudioStats};
pub use coredevice::CoreDeviceHevcVideoSource;
pub use coredevice_audio::{
    discover_ffmpeg_binary, is_any_audio_decoder_available, is_external_ffmpeg_available,
    spawn_coredevice_audio_engine, spawn_coredevice_audio_engine_for_transport, AudioBufferPolicy,
    AudioDecoderBackendPreference, CoreDeviceAudioEngineHandle, CoreDeviceAudioMetrics,
    CoreDeviceAudioMetricsHandle,
};
pub use decoder::{
    CandidateAttempt, DecoderCapabilityState, DecoderError, DecoderProbe, DecoderProbeReport,
    DecoderStage,
};
pub use ffmpeg_hevc::FfmpegHevcDecoder;
pub use hevc::{probe_hevc_decoder, HevcDecoder};
pub use libavcodec_eld::{
    is_experimental_libavcodec_available, LibavcodecEldDecoder, LibavcodecLinkMode,
};
pub use mjpeg::{decode_jpeg_to_rgba, MjpegVideoSource};
pub use mock::MockVideoSource;
pub use native_test_schema::{
    evaluate_native_disposition, AccelerationEvidence, NativeMediaTestReport, NativeProbeInput,
    NativeTestOutcome, NativeTestPolicy, NativeTestStage, NATIVE_MEDIA_TEST_SCHEMA_V1,
};
pub use poc_audio::{
    spawn_poc_coredevice_audio_pipeline, PocCoreDeviceAudioConfig, PocCoreDeviceAudioHandle,
    PocCoreDeviceAudioStats, COREDEVICE_AAC_ELD_48K_ASC,
};
pub use wmf::{
    crop_nv12_planes, crop_nv12_planes_checked, crop_nv12_planes_into, probe_wmf_codec,
    DecodedNv12Frame, DecoderInitInfo, PipelineTransferMode, WmfCodec, WmfCodecProbeStatus,
    WmfDecoderOptions, WmfH264Decoder, WmfVideoDecoder,
};
pub use wmf_platform::{WmfPlatform, WmfPlatformError};
