use crate::model::{CheckLayer, CheckStatus, DiagnosticCheck};
use mirra_core::{CapabilityKind, CapabilitySnapshot, CapabilityState};

pub(super) fn project_gpu_check(snap: &CapabilitySnapshot) -> DiagnosticCheck {
    let Some(cap) = snap.get(CapabilityKind::GpuRenderer) else {
        return DiagnosticCheck {
            code: "E801".into(),
            layer: CheckLayer::L8GpuAndMediaDecoder,
            title: "GPU Renderer (wgpu Vulkan/DX12)".into(),
            status: CheckStatus::Warn,
            summary: "GPU capability status unknown.".into(),
            details: None,
            remediation: None,
            fix_action: None,
            duration_ms: 0,
        };
    };
    let elapsed = cap.evidence.first().map(|e| e.elapsed_ms).unwrap_or(0);
    let status = if cap.state.is_usable() {
        CheckStatus::Pass
    } else {
        CheckStatus::Fail
    };
    DiagnosticCheck {
        code: "E801".into(),
        layer: CheckLayer::L8GpuAndMediaDecoder,
        title: "GPU Renderer (wgpu Vulkan/DX12)".into(),
        status,
        summary: cap.summary.clone(),
        details: cap.detail.clone(),
        remediation: if status == CheckStatus::Fail {
            Some(
                "Update your Windows GPU drivers (Vulkan / DirectX 12) and re-run `mirra doctor`."
                    .into(),
            )
        } else {
            None
        },
        fix_action: None,
        duration_ms: elapsed,
    }
}

pub(super) fn project_media_foundation_check(snap: &CapabilitySnapshot) -> DiagnosticCheck {
    let mf = snap.get(CapabilityKind::MediaFoundationPlatform);
    let h264 = snap.get(CapabilityKind::DecoderH264);
    let hevc = snap.get(CapabilityKind::DecoderHevc);

    let elapsed = h264
        .and_then(|c| c.evidence.first().map(|e| e.elapsed_ms))
        .unwrap_or(0)
        + hevc
            .and_then(|c| c.evidence.first().map(|e| e.elapsed_ms))
            .unwrap_or(0);

    let mf_state = mf.map(|c| c.state).unwrap_or(CapabilityState::Unknown);
    let h264_state = h264.map(|c| c.state).unwrap_or(CapabilityState::Unknown);
    let hevc_state = hevc.map(|c| c.state).unwrap_or(CapabilityState::Unknown);

    let h264_code = h264
        .and_then(|c| c.evidence.first().map(|e| e.outcome_code.as_str()))
        .unwrap_or("UNKNOWN");
    let hevc_code = hevc
        .and_then(|c| c.evidence.first().map(|e| e.outcome_code.as_str()))
        .unwrap_or("UNKNOWN");

    if mf_state == CapabilityState::Unsupported {
        return DiagnosticCheck {
            code: "E802".into(),
            layer: CheckLayer::L8GpuAndMediaDecoder,
            title: "Windows Media Foundation (H.264 / HEVC MFT)".into(),
            status: CheckStatus::Warn,
            summary: "Windows Media Foundation is only available on Windows hosts.".into(),
            details: Some(format!("H.264={h264_code}, HEVC={hevc_code}")),
            remediation: Some("Use WDA/MJPEG or Demo mode on non-Windows hosts.".into()),
            fix_action: None,
            duration_ms: elapsed,
        };
    }

    if !mf_state.is_usable() {
        return DiagnosticCheck {
            code: "E802".into(),
            layer: CheckLayer::L8GpuAndMediaDecoder,
            title: "Windows Media Foundation (H.264 / HEVC MFT)".into(),
            status: CheckStatus::Fail,
            summary: "Windows Media Foundation (mfplat.dll) is unavailable; CoreDevice HEVC and AirPlay video require Media Feature Pack (no bundled HEVC software fallback).".into(),
            details: mf.and_then(|c| c.detail.clone()),
            remediation: Some(
                "On Windows N editions, install 'Media Feature Pack' via Settings -> Optional Features, then restart Windows. Demo & WDA/MJPEG modes remain available without Media Foundation.".into(),
            ),
            fix_action: None,
            duration_ms: elapsed,
        };
    }

    let (status, summary, remediation) = match (h264_state.is_usable(), hevc_state.is_usable()) {
        (true, true) => (
            CheckStatus::Pass,
            format!("Video decoders ready: H.264 ({h264_code}) & HEVC ({hevc_code})."),
            None,
        ),
        (true, false) => {
            let reason_msg = match hevc_state {
                CapabilityState::RequiresSetup => {
                    "H.264 ready, but no HEVC decoder was found (direct USB/Wi-Fi mirroring needs HEVC)."
                }
                CapabilityState::Unknown => {
                    "WMF H.264 MFT ready, but HEVC MFT probe was inconclusive (Unknown)."
                }
                _ => "WMF H.264 MFT ready, but HEVC MFT initialization failed.",
            };
            (
                CheckStatus::Warn,
                format!("{reason_msg} [H.264={h264_code}, HEVC={hevc_code}]"),
                Some(
                    "Check that mirra_ffmpeg.dll is next to mirra.exe and re-run Doctor, or use AirPlay View-Only (H.264) / WDA MJPEG if WDA is ready.".into(),
                ),
            )
        }
        (false, true) => (
            CheckStatus::Warn,
            format!("WMF HEVC MFT ready ({hevc_code}), but H.264 MFT unavailable ({h264_code})."),
            Some("CoreDevice HEVC is ready; AirPlay H.264 sessions may fail until H.264 MFT is restored.".into()),
        ),
        (false, false) => (
            CheckStatus::Fail,
            format!("WMF platform loaded, but neither H.264 ({h264_code}) nor HEVC ({hevc_code}) decoder MFT is usable."),
            Some("Install Windows Media Feature Pack, check that mirra_ffmpeg.dll is next to mirra.exe, and re-run `mirra doctor`.".into()),
        ),
    };

    let detail = format!(
        "H.264: {} | HEVC: {}",
        h264.and_then(|c| c.detail.as_deref()).unwrap_or("n/a"),
        hevc.and_then(|c| c.detail.as_deref()).unwrap_or("n/a"),
    );

    DiagnosticCheck {
        code: "E802".into(),
        layer: CheckLayer::L8GpuAndMediaDecoder,
        title: "Windows Media Foundation (H.264 / HEVC MFT)".into(),
        status,
        summary,
        details: Some(detail),
        remediation,
        fix_action: None,
        duration_ms: elapsed,
    }
}
