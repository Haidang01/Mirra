//! Typed native decoder contract, candidate diagnostics, and shared probe facade.

use crate::native_test_schema::{AccelerationEvidence, NativeProbeInput, NativeTestStage};
use crate::wmf::{WmfCodec, WmfVideoDecoder};
use crate::wmf_platform::WmfPlatformError;
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecoderStage {
    PlatformLoad,
    MfStartup,
    Enumerate,
    Activate,
    ConfigureInput,
    ConfigureOutput,
    StartStreaming,
    Decode,
    Geometry,
}

impl DecoderStage {
    pub fn to_native_test_stage(self) -> NativeTestStage {
        match self {
            Self::PlatformLoad => NativeTestStage::PlatformLoad,
            Self::MfStartup => NativeTestStage::MfStartup,
            Self::Enumerate => NativeTestStage::Enumerate,
            Self::Activate => NativeTestStage::Activate,
            Self::ConfigureInput | Self::ConfigureOutput | Self::StartStreaming => {
                NativeTestStage::Configure
            }
            Self::Decode => NativeTestStage::Decode,
            Self::Geometry => NativeTestStage::FixtureVerify,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateAttempt {
    pub index: u32,
    pub is_async: bool,
    pub stage: DecoderStage,
    pub hresult: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecoderError {
    UnsupportedPlatform,
    PlatformUnavailable(WmfPlatformError),
    EnumFailed {
        codec: WmfCodec,
        hresult: Option<String>,
        detail: String,
    },
    NoCandidate {
        codec: WmfCodec,
    },
    AsyncOnlyUnsupported {
        codec: WmfCodec,
        candidate_count: u32,
        attempts: Vec<CandidateAttempt>,
    },
    CandidateFailures {
        codec: WmfCodec,
        candidate_count: u32,
        attempts: Vec<CandidateAttempt>,
    },
    DecodeFailed {
        stage: DecoderStage,
        hresult: Option<String>,
        detail: String,
    },
    InvalidGeometry {
        detail: String,
    },
}

impl DecoderError {
    pub fn is_permanent_capability_error(&self) -> bool {
        matches!(
            self,
            Self::UnsupportedPlatform
                | Self::PlatformUnavailable(_)
                | Self::NoCandidate { .. }
                | Self::AsyncOnlyUnsupported { .. }
                | Self::CandidateFailures { .. }
        )
    }

    pub fn reason_code(&self) -> &'static str {
        match self {
            Self::UnsupportedPlatform => "UNSUPPORTED_PLATFORM",
            Self::PlatformUnavailable(e) => e.reason_code(),
            Self::EnumFailed { .. } => "MFT_ENUM_FAILED",
            Self::NoCandidate { .. } => "CODEC_ABSENT",
            Self::AsyncOnlyUnsupported { .. } => "ASYNC_ONLY_UNSUPPORTED",
            Self::CandidateFailures { .. } => "MFT_CANDIDATE_INIT_FAILED",
            Self::DecodeFailed { .. } => "WMF_DECODE_FAILED",
            Self::InvalidGeometry { .. } => "INVALID_NV12_GEOMETRY",
        }
    }

    pub fn stage(&self) -> DecoderStage {
        match self {
            Self::UnsupportedPlatform => DecoderStage::PlatformLoad,
            Self::PlatformUnavailable(WmfPlatformError::StartupFailed { .. }) => {
                DecoderStage::MfStartup
            }
            Self::PlatformUnavailable(_) => DecoderStage::PlatformLoad,
            Self::EnumFailed { .. } | Self::NoCandidate { .. } => DecoderStage::Enumerate,
            Self::AsyncOnlyUnsupported { .. } => DecoderStage::Activate,
            Self::CandidateFailures { attempts, .. } => attempts
                .last()
                .map(|a| a.stage)
                .unwrap_or(DecoderStage::Activate),
            Self::DecodeFailed { stage, .. } => *stage,
            Self::InvalidGeometry { .. } => DecoderStage::Geometry,
        }
    }

    pub fn hresult(&self) -> Option<String> {
        match self {
            Self::PlatformUnavailable(e) => e.hresult_hex(),
            Self::EnumFailed { hresult, .. } | Self::DecodeFailed { hresult, .. } => {
                hresult.clone()
            }
            Self::AsyncOnlyUnsupported { attempts, .. }
            | Self::CandidateFailures { attempts, .. } => {
                attempts.iter().rev().find_map(|a| a.hresult.clone())
            }
            _ => None,
        }
    }
}

impl fmt::Display for DecoderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => {
                write!(f, "Windows Media Foundation decoder is only available on Windows")
            }
            Self::PlatformUnavailable(e) => write!(f, "{e}"),
            Self::EnumFailed {
                codec,
                hresult,
                detail,
            } => write!(
                f,
                "MFTEnumEx failed for {:?} (hr={}): {detail}",
                codec,
                hresult.as_deref().unwrap_or("none")
            ),
            Self::NoCandidate { codec } => write!(
                f,
                "No compatible Windows Media Foundation decoder MFT registered for {:?}",
                codec
            ),
            Self::AsyncOnlyUnsupported {
                codec,
                candidate_count,
                ..
            } => write!(
                f,
                "Found {candidate_count} Windows Media Foundation {:?} candidate(s), but only asynchronous MFTs are available and synchronous initialization failed",
                codec
            ),
            Self::CandidateFailures {
                codec,
                candidate_count,
                attempts,
            } => {
                let last = attempts
                    .last()
                    .map(|a| format!("stage={:?} hr={} detail={}", a.stage, a.hresult.as_deref().unwrap_or("none"), a.detail))
                    .unwrap_or_else(|| "no attempt details".to_string());
                write!(
                    f,
                    "All {candidate_count} Windows Media Foundation {:?} decoder candidate(s) failed initialization ({last})",
                    codec
                )
            }
            Self::DecodeFailed {
                stage,
                hresult,
                detail,
            } => write!(
                f,
                "WMF decode error at {:?} (hr={}): {detail}",
                stage,
                hresult.as_deref().unwrap_or("none")
            ),
            Self::InvalidGeometry { detail } => {
                write!(f, "Invalid NV12 frame geometry: {detail}")
            }
        }
    }
}

impl std::error::Error for DecoderError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecoderCapabilityState {
    Available,
    Absent,
    PlatformMissing,
    InitFailed,
    DecodeFailed,
    Unknown,
    Unsupported,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecoderProbeReport {
    pub codec: String,
    pub state: DecoderCapabilityState,
    pub stage: DecoderStage,
    pub candidate_count: u32,
    pub sync_candidates: u32,
    pub async_or_hw_candidates: u32,
    pub acceleration: AccelerationEvidence,
    pub reason_code: String,
    pub hresult: Option<String>,
    pub detail: String,
    pub attempts: Vec<CandidateAttempt>,
}

impl DecoderProbeReport {
    pub fn to_native_probe_input(
        &self,
        frames_decoded: u32,
        width: u32,
        height: u32,
    ) -> NativeProbeInput {
        match self.state {
            DecoderCapabilityState::Unsupported => NativeProbeInput::UnsupportedPlatform,
            DecoderCapabilityState::Absent => NativeProbeInput::Absent {
                candidate_count: self.candidate_count,
            },
            DecoderCapabilityState::PlatformMissing | DecoderCapabilityState::Unknown => {
                NativeProbeInput::Unknown {
                    stage: self.stage.to_native_test_stage(),
                    reason_code: self.reason_code.clone(),
                    hresult: self.hresult.clone(),
                    detail: self.detail.clone(),
                }
            }
            DecoderCapabilityState::InitFailed => NativeProbeInput::InitFailed {
                stage: self.stage.to_native_test_stage(),
                candidate_count: self.candidate_count,
                reason_code: self.reason_code.clone(),
                hresult: self.hresult.clone(),
                detail: self.detail.clone(),
            },
            DecoderCapabilityState::DecodeFailed => NativeProbeInput::DecodeFailed {
                stage: self.stage.to_native_test_stage(),
                candidate_count: self.candidate_count,
                reason_code: self.reason_code.clone(),
                hresult: self.hresult.clone(),
                detail: self.detail.clone(),
            },
            DecoderCapabilityState::Available => NativeProbeInput::ReadyAndDecoded {
                candidate_count: self.candidate_count,
                acceleration_evidence: self.acceleration,
                frames_decoded,
                width,
                height,
            },
        }
    }
}

/// Shared decoder probe facade used by Doctor, Session Planner, and Native Media Tests.
pub struct DecoderProbe;

impl DecoderProbe {
    /// Probes real WMF platform load, MFT enumeration, candidate activation, and NV12 output configuration.
    /// Does NOT infer hardware acceleration merely from GPU presence.
    pub fn probe_codec(codec: WmfCodec) -> DecoderProbeReport {
        match WmfVideoDecoder::new_codec_detailed(codec, 64, 64) {
            Ok((mut decoder, info)) => {
                decoder.flush();
                DecoderProbeReport {
                    codec: codec.as_str().to_string(),
                    state: DecoderCapabilityState::Available,
                    stage: DecoderStage::StartStreaming,
                    candidate_count: info.candidate_count,
                    sync_candidates: info.sync_candidates,
                    async_or_hw_candidates: info.async_or_hw_candidates,
                    acceleration: info.acceleration,
                    reason_code: "OK".to_string(),
                    hresult: None,
                    detail: format!(
                        "WMF {:?} MFT ready (candidates={}, sync={}, selected_idx={})",
                        codec, info.candidate_count, info.sync_candidates, info.selected_index
                    ),
                    attempts: info.attempts,
                }
            }
            Err(err) => {
                let (state, candidate_count, attempts) = match &err {
                    DecoderError::UnsupportedPlatform => {
                        (DecoderCapabilityState::Unsupported, 0, Vec::new())
                    }
                    DecoderError::PlatformUnavailable(_) => {
                        (DecoderCapabilityState::PlatformMissing, 0, Vec::new())
                    }
                    DecoderError::EnumFailed { .. } => {
                        (DecoderCapabilityState::Unknown, 0, Vec::new())
                    }
                    DecoderError::NoCandidate { .. } => {
                        (DecoderCapabilityState::Absent, 0, Vec::new())
                    }
                    DecoderError::AsyncOnlyUnsupported {
                        candidate_count,
                        attempts,
                        ..
                    }
                    | DecoderError::CandidateFailures {
                        candidate_count,
                        attempts,
                        ..
                    } => (
                        DecoderCapabilityState::InitFailed,
                        *candidate_count,
                        attempts.clone(),
                    ),
                    DecoderError::DecodeFailed { .. } | DecoderError::InvalidGeometry { .. } => {
                        (DecoderCapabilityState::DecodeFailed, 1, Vec::new())
                    }
                };
                DecoderProbeReport {
                    codec: codec.as_str().to_string(),
                    state,
                    stage: err.stage(),
                    candidate_count,
                    sync_candidates: 0,
                    async_or_hw_candidates: 0,
                    acceleration: AccelerationEvidence::Unknown,
                    reason_code: err.reason_code().to_string(),
                    hresult: err.hresult(),
                    detail: err.to_string(),
                    attempts,
                }
            }
        }
    }
}
