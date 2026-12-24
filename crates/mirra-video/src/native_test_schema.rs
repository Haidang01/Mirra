use serde::{Deserialize, Serialize};

pub const NATIVE_MEDIA_TEST_SCHEMA_V1: &str = "mirra.native_media_test.v1";

/// Execution policy for native Windows Media Foundation codec validation lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeTestPolicy {
    /// Required capability lane (e.g., dedicated native lab): absence or unknown MUST FAIL.
    Strict,
    /// Advisory/hosted capability lane: proven absence is SKIP (never PASS), unknown is INCONCLUSIVE (never PASS),
    /// and any init/decode failure when a candidate exists MUST FAIL.
    Advisory,
}

impl NativeTestPolicy {
    pub fn from_env() -> Self {
        match std::env::var("MIRRA_NATIVE_MEDIA_POLICY")
            .unwrap_or_else(|_| "strict".to_string())
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "advisory" | "optional" => Self::Advisory,
            _ => Self::Strict,
        }
    }
}

/// Execution stage where a native media probe/test succeeded or stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeTestStage {
    PlatformLoad,
    MfStartup,
    Enumerate,
    Activate,
    Configure,
    Decode,
    FixtureVerify,
}

/// Hardware vs software acceleration provenance. Never inferred solely from GPU presence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccelerationEvidence {
    VerifiedHardware,
    Software,
    Unknown,
}

/// Machine-readable disposition of a native codec capability test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeTestOutcome {
    Pass,
    SkipAbsent,
    FailMissingRequired,
    FailInit,
    FailDecode,
    FailInconclusive,
    InconclusiveAdvisory,
}

impl NativeTestOutcome {
    /// Returns true when the test harness MUST exit non-zero / panic to fail the lane.
    pub fn is_failure(&self) -> bool {
        matches!(
            self,
            Self::FailMissingRequired | Self::FailInit | Self::FailDecode | Self::FailInconclusive
        )
    }

    pub fn is_pass(&self) -> bool {
        matches!(self, Self::Pass)
    }
}

/// Structured input from a real or synthetic media provider used by the disposition evaluator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeProbeInput {
    UnsupportedPlatform,
    Absent {
        candidate_count: u32,
    },
    InitFailed {
        stage: NativeTestStage,
        candidate_count: u32,
        reason_code: String,
        hresult: Option<String>,
        detail: String,
    },
    DecodeFailed {
        stage: NativeTestStage,
        candidate_count: u32,
        reason_code: String,
        hresult: Option<String>,
        detail: String,
    },
    Unknown {
        stage: NativeTestStage,
        reason_code: String,
        hresult: Option<String>,
        detail: String,
    },
    ReadyAndDecoded {
        candidate_count: u32,
        acceleration_evidence: AccelerationEvidence,
        frames_decoded: u32,
        width: u32,
        height: u32,
    },
}

/// Evaluates the strict/advisory disposition contract from ADR-05 and 10-testing-architecture.md.
pub fn evaluate_native_disposition(
    policy: NativeTestPolicy,
    input: &NativeProbeInput,
) -> (NativeTestOutcome, NativeTestStage, String) {
    match input {
        NativeProbeInput::UnsupportedPlatform => match policy {
            NativeTestPolicy::Strict => (
                NativeTestOutcome::FailMissingRequired,
                NativeTestStage::PlatformLoad,
                "UNSUPPORTED_PLATFORM".to_string(),
            ),
            NativeTestPolicy::Advisory => (
                NativeTestOutcome::SkipAbsent,
                NativeTestStage::PlatformLoad,
                "UNSUPPORTED_PLATFORM".to_string(),
            ),
        },
        NativeProbeInput::Absent { .. } => match policy {
            NativeTestPolicy::Strict => (
                NativeTestOutcome::FailMissingRequired,
                NativeTestStage::Enumerate,
                "CODEC_ABSENT_REQUIRED".to_string(),
            ),
            NativeTestPolicy::Advisory => (
                NativeTestOutcome::SkipAbsent,
                NativeTestStage::Enumerate,
                "CODEC_ABSENT_OPTIONAL".to_string(),
            ),
        },
        NativeProbeInput::InitFailed {
            stage, reason_code, ..
        } => (NativeTestOutcome::FailInit, *stage, reason_code.clone()),
        NativeProbeInput::DecodeFailed {
            stage, reason_code, ..
        } => (NativeTestOutcome::FailDecode, *stage, reason_code.clone()),
        NativeProbeInput::Unknown {
            stage, reason_code, ..
        } => match policy {
            NativeTestPolicy::Strict => (
                NativeTestOutcome::FailInconclusive,
                *stage,
                reason_code.clone(),
            ),
            NativeTestPolicy::Advisory => (
                NativeTestOutcome::InconclusiveAdvisory,
                *stage,
                reason_code.clone(),
            ),
        },
        NativeProbeInput::ReadyAndDecoded { frames_decoded, .. } => {
            if *frames_decoded == 0 {
                (
                    NativeTestOutcome::FailDecode,
                    NativeTestStage::Decode,
                    "ZERO_FRAMES_DECODED".to_string(),
                )
            } else {
                (
                    NativeTestOutcome::Pass,
                    NativeTestStage::FixtureVerify,
                    "OK".to_string(),
                )
            }
        }
    }
}

/// Public-safe machine-readable report emitted by the native media test harness.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NativeMediaTestReport {
    pub schema: String,
    pub source_sha: String,
    pub artifact_hash: String,
    pub target: String,
    pub image_version: String,
    pub codec: String,
    pub policy: NativeTestPolicy,
    pub stage: NativeTestStage,
    pub candidate_count: u32,
    pub acceleration_evidence: AccelerationEvidence,
    pub outcome: NativeTestOutcome,
    pub reason_code: String,
    pub hresult: Option<String>,
    pub frames_decoded: u32,
    pub width: u32,
    pub height: u32,
    pub elapsed_ms: u64,
    pub detail: String,
}

impl NativeMediaTestReport {
    pub fn from_probe(
        codec: &str,
        policy: NativeTestPolicy,
        input: &NativeProbeInput,
        elapsed_ms: u64,
    ) -> Self {
        let (outcome, stage, reason_code) = evaluate_native_disposition(policy, input);
        let (candidate_count, acceleration_evidence, hresult, frames_decoded, width, height, detail) =
            match input {
                NativeProbeInput::UnsupportedPlatform => (
                    0,
                    AccelerationEvidence::Unknown,
                    None,
                    0,
                    0,
                    0,
                    "Non-Windows host platform".to_string(),
                ),
                NativeProbeInput::Absent { candidate_count } => (
                    *candidate_count,
                    AccelerationEvidence::Unknown,
                    None,
                    0,
                    0,
                    0,
                    format!("No compatible WMF decoder MFT registered for {codec}"),
                ),
                NativeProbeInput::InitFailed {
                    candidate_count,
                    hresult,
                    detail,
                    ..
                } => (
                    *candidate_count,
                    AccelerationEvidence::Unknown,
                    hresult.clone(),
                    0,
                    0,
                    0,
                    detail.clone(),
                ),
                NativeProbeInput::DecodeFailed {
                    candidate_count,
                    hresult,
                    detail,
                    ..
                } => (
                    *candidate_count,
                    AccelerationEvidence::Unknown,
                    hresult.clone(),
                    0,
                    0,
                    0,
                    detail.clone(),
                ),
                NativeProbeInput::Unknown {
                    hresult, detail, ..
                } => (
                    0,
                    AccelerationEvidence::Unknown,
                    hresult.clone(),
                    0,
                    0,
                    0,
                    detail.clone(),
                ),
                NativeProbeInput::ReadyAndDecoded {
                    candidate_count,
                    acceleration_evidence,
                    frames_decoded,
                    width,
                    height,
                } => (
                    *candidate_count,
                    *acceleration_evidence,
                    None,
                    *frames_decoded,
                    *width,
                    *height,
                    format!(
                        "Decoded {frames_decoded} NV12 frame(s) ({width}x{height}) via verified WMF MFT"
                    ),
                ),
            };

        Self {
            schema: NATIVE_MEDIA_TEST_SCHEMA_V1.to_string(),
            source_sha: std::env::var("MIRRA_SOURCE_SHA").unwrap_or_else(|_| "unknown".to_string()),
            artifact_hash: std::env::var("MIRRA_ARTIFACT_HASH")
                .unwrap_or_else(|_| "unknown".to_string()),
            target: format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
            image_version: std::env::var("ImageVersion")
                .or_else(|_| std::env::var("MIRRA_IMAGE_VERSION"))
                .unwrap_or_else(|_| "local-host".to_string()),
            codec: codec.to_string(),
            policy,
            stage,
            candidate_count,
            acceleration_evidence,
            outcome,
            reason_code,
            hresult,
            frames_decoded,
            width,
            height,
            elapsed_ms,
            detail,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_fails_when_codec_absent_or_unknown() {
        let (out_abs, _, _) = evaluate_native_disposition(
            NativeTestPolicy::Strict,
            &NativeProbeInput::Absent { candidate_count: 0 },
        );
        assert_eq!(out_abs, NativeTestOutcome::FailMissingRequired);
        assert!(out_abs.is_failure());

        let (out_unk, _, _) = evaluate_native_disposition(
            NativeTestPolicy::Strict,
            &NativeProbeInput::Unknown {
                stage: NativeTestStage::Enumerate,
                reason_code: "ENUM_ERROR".into(),
                hresult: Some("0x80004005".into()),
                detail: "enum failed".into(),
            },
        );
        assert_eq!(out_unk, NativeTestOutcome::FailInconclusive);
        assert!(out_unk.is_failure());
    }

    #[test]
    fn advisory_skips_proven_absence_but_fails_init_and_decode_errors() {
        let (out_abs, _, code) = evaluate_native_disposition(
            NativeTestPolicy::Advisory,
            &NativeProbeInput::Absent { candidate_count: 0 },
        );
        assert_eq!(out_abs, NativeTestOutcome::SkipAbsent);
        assert!(!out_abs.is_failure());
        assert!(!out_abs.is_pass());
        assert_eq!(code, "CODEC_ABSENT_OPTIONAL");

        let (out_init, _, _) = evaluate_native_disposition(
            NativeTestPolicy::Advisory,
            &NativeProbeInput::InitFailed {
                stage: NativeTestStage::Activate,
                candidate_count: 1,
                reason_code: "ACTIVATE_FAILED".into(),
                hresult: Some("0x8007000E".into()),
                detail: "broken mft".into(),
            },
        );
        assert_eq!(out_init, NativeTestOutcome::FailInit);
        assert!(out_init.is_failure());

        let (out_dec, _, _) = evaluate_native_disposition(
            NativeTestPolicy::Advisory,
            &NativeProbeInput::DecodeFailed {
                stage: NativeTestStage::Decode,
                candidate_count: 1,
                reason_code: "DECODE_FAILED".into(),
                hresult: None,
                detail: "0 frames".into(),
            },
        );
        assert_eq!(out_dec, NativeTestOutcome::FailDecode);
        assert!(out_dec.is_failure());

        let (out_unk, _, _) = evaluate_native_disposition(
            NativeTestPolicy::Advisory,
            &NativeProbeInput::Unknown {
                stage: NativeTestStage::MfStartup,
                reason_code: "MF_STARTUP_ERROR".into(),
                hresult: Some("0xC00D36B2".into()),
                detail: "mf startup error".into(),
            },
        );
        assert_eq!(out_unk, NativeTestOutcome::InconclusiveAdvisory);
        assert!(!out_unk.is_pass());
    }

    #[test]
    fn zero_frames_decoded_is_never_pass() {
        let (out, stage, code) = evaluate_native_disposition(
            NativeTestPolicy::Strict,
            &NativeProbeInput::ReadyAndDecoded {
                candidate_count: 1,
                acceleration_evidence: AccelerationEvidence::Software,
                frames_decoded: 0,
                width: 64,
                height: 64,
            },
        );
        assert_eq!(out, NativeTestOutcome::FailDecode);
        assert_eq!(stage, NativeTestStage::Decode);
        assert_eq!(code, "ZERO_FRAMES_DECODED");
        assert!(out.is_failure());
    }
}
