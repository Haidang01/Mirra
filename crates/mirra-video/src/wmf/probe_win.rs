use super::com_raii::{hr_hex, ComMfSession, MftActivateArray};
use super::WmfCodec;
use crate::decoder::DecoderError;
use crate::wmf_platform::WmfPlatform;
use windows::Win32::Media::MediaFoundation::{
    MFMediaType_Video, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12,
    MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_LOCALMFT,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_REGISTER_TYPE_INFO,
};

pub fn probe_wmf_codec(codec: WmfCodec) -> super::WmfCodecProbeStatus {
    use crate::native_test_schema::NativeTestStage;
    let platform = match WmfPlatform::try_load() {
        Ok(p) => p,
        Err(e) => {
            return super::WmfCodecProbeStatus::PlatformUnavailable {
                stage: NativeTestStage::PlatformLoad,
                reason_code: e.reason_code().to_string(),
                hresult: e.hresult_hex(),
                detail: e.to_string(),
            };
        }
    };
    let _session = match ComMfSession::start(platform) {
        Ok(s) => s,
        Err(DecoderError::PlatformUnavailable(e)) => {
            return super::WmfCodecProbeStatus::PlatformUnavailable {
                stage: NativeTestStage::MfStartup,
                reason_code: e.reason_code().to_string(),
                hresult: e.hresult_hex(),
                detail: e.to_string(),
            };
        }
        Err(e) => {
            return super::WmfCodecProbeStatus::Unknown {
                stage: NativeTestStage::MfStartup,
                reason_code: e.reason_code().to_string(),
                hresult: e.hresult(),
                detail: e.to_string(),
            };
        }
    };

    let subtype = match codec {
        WmfCodec::H264 => MFVideoFormat_H264,
        WmfCodec::Hevc => MFVideoFormat_HEVC,
    };
    let in_info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    let out_info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };

    let sync_res = unsafe {
        MftActivateArray::enumerate(
            platform,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            &in_info,
            &out_info,
        )
    };
    let all_res = unsafe {
        MftActivateArray::enumerate(
            platform,
            MFT_ENUM_FLAG_HARDWARE
                | MFT_ENUM_FLAG_SYNCMFT
                | MFT_ENUM_FLAG_ASYNCMFT
                | MFT_ENUM_FLAG_LOCALMFT
                | MFT_ENUM_FLAG_SORTANDFILTER,
            &in_info,
            &out_info,
        )
    };

    match (sync_res, all_res) {
        (Ok(sync_arr), Ok(all_arr)) => {
            let sync_count = sync_arr.count;
            let all_count = all_arr.count;
            if all_count == 0 && sync_count == 0 {
                super::WmfCodecProbeStatus::Absent { candidate_count: 0 }
            } else {
                super::WmfCodecProbeStatus::CandidatesFound {
                    candidate_count: all_count.max(sync_count),
                    sync_count,
                    hardware_or_async_count: all_count.saturating_sub(sync_count),
                }
            }
        }
        (Err(e), _) | (_, Err(e)) => super::WmfCodecProbeStatus::Unknown {
            stage: NativeTestStage::Enumerate,
            reason_code: "MFT_ENUM_ERROR".to_string(),
            hresult: Some(hr_hex(&e)),
            detail: format!("MFTEnumEx failed for {:?}: {e}", codec),
        },
    }
}
