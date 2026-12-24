//! Shared Capability Registry & Provider Adapters.
//!
//! Coordinates host/media/GPU capability probing with in-memory TTL caching, generation fencing,
//! and injectable media providers so Doctor and the Session Planner always agree on the same snapshot.

use mirra_core::{
    CapabilityEvidence, CapabilityKey, CapabilityKind, CapabilityResult, CapabilitySnapshot,
    CapabilityState,
};
use mirra_video::hevc::FFMPEG_READY_CODE;
use mirra_video::{
    probe_hevc_decoder, DecoderCapabilityState, DecoderProbe, DecoderProbeReport, WmfCodec,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Injectable provider for native H.264/HEVC decoder capabilities (enables deterministic V04/T06 tests).
pub trait MediaCapabilityProvider: Send + Sync {
    fn probe_h264(&self) -> DecoderProbeReport;
    fn probe_hevc(&self) -> DecoderProbeReport;
}

/// Default production media provider backed by the shared `mirra_video::DecoderProbe` factory.
#[derive(Debug, Default)]
pub struct WmfMediaCapabilityProvider;

impl MediaCapabilityProvider for WmfMediaCapabilityProvider {
    fn probe_h264(&self) -> DecoderProbeReport {
        DecoderProbe::probe_codec(WmfCodec::H264)
    }

    fn probe_hevc(&self) -> DecoderProbeReport {
        probe_hevc_decoder()
    }
}

/// GPU adapter probe summary evaluated using the exact same backend order & `request_device` check
/// as `HubGpuSurface::create` and `GpuRenderer::new` (fixes F09).
#[derive(Debug, Clone)]
pub struct GpuProbeSummary {
    pub state: CapabilityState,
    pub backend_name: String,
    pub adapter_name: String,
    pub device_type: String,
    pub enumerated_count: usize,
    pub detail: String,
    pub elapsed_ms: u64,
}

pub fn probe_gpu_renderer_capability() -> GpuProbeSummary {
    let start = Instant::now();

    #[cfg(target_os = "windows")]
    let backend_attempts: &[wgpu::Backends] = &[wgpu::Backends::VULKAN, wgpu::Backends::DX12];
    #[cfg(not(target_os = "windows"))]
    let backend_attempts: &[wgpu::Backends] = &[wgpu::Backends::all()];

    let mut total_adapters = 0usize;
    let mut last_err: Option<String> = None;

    for &backends in backend_attempts {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends,
            flags: wgpu::InstanceFlags::empty(),
            ..Default::default()
        });
        let adapters = instance.enumerate_adapters(backends);
        total_adapters += adapters.len();

        for adapter in adapters {
            let info = adapter.get_info();
            match pollster::block_on(
                adapter.request_device(&wgpu::DeviceDescriptor::default(), None),
            ) {
                Ok((_device, _queue)) => {
                    return GpuProbeSummary {
                        state: CapabilityState::Available,
                        backend_name: format!("{:?}", info.backend),
                        adapter_name: info.name,
                        device_type: format!("{:?}", info.device_type),
                        enumerated_count: total_adapters,
                        detail: format!(
                            "Verified request_device() on {} ({:?}, {:?}); {} adapter(s) enumerated.",
                            info.backend.to_str(),
                            info.device_type,
                            info.backend,
                            total_adapters
                        ),
                        elapsed_ms: start.elapsed().as_millis() as u64,
                    };
                }
                Err(e) => {
                    last_err = Some(format!("{} ({:?}): {e}", info.name, info.backend));
                }
            }
        }
    }

    GpuProbeSummary {
        state: if total_adapters == 0 {
            CapabilityState::Unavailable
        } else {
            CapabilityState::Unavailable
        },
        backend_name: "none".to_string(),
        adapter_name: "none".to_string(),
        device_type: "none".to_string(),
        enumerated_count: total_adapters,
        detail: last_err.unwrap_or_else(|| {
            "No compatible Vulkan/DX12 GPU adapter succeeded request_device().".to_string()
        }),
        elapsed_ms: start.elapsed().as_millis() as u64,
    }
}

struct CachedHostSnapshot {
    snapshot: CapabilitySnapshot,
    expires_at: Instant,
}

/// In-memory capability registry with generation counter, TTL expiry, and explicit invalidation.
pub struct CapabilityRegistry {
    media: Arc<dyn MediaCapabilityProvider>,
    cache: Mutex<(u64, Option<CachedHostSnapshot>)>,
    positive_ttl: Duration,
    negative_ttl: Duration,
}

impl Default for CapabilityRegistry {
    fn default() -> Self {
        Self::new(Arc::new(WmfMediaCapabilityProvider))
    }
}

impl CapabilityRegistry {
    pub fn new(media: Arc<dyn MediaCapabilityProvider>) -> Self {
        Self {
            media,
            cache: Mutex::new((0, None)),
            positive_ttl: Duration::from_secs(600),
            negative_ttl: Duration::from_secs(30),
        }
    }

    pub fn invalidate(&self) {
        if let Ok(mut guard) = self.cache.lock() {
            guard.0 = guard.0.saturating_add(1);
            guard.1 = None;
        }
    }

    /// Returns a cached host capability snapshot if valid, or probes fresh host capabilities.
    pub fn get_host_snapshot(&self, force_recheck: bool) -> CapabilitySnapshot {
        if !force_recheck {
            if let Ok(guard) = self.cache.lock() {
                if let Some(cached) = &guard.1 {
                    if Instant::now() < cached.expires_at {
                        return cached.snapshot.clone();
                    }
                }
            }
        }

        let gen = {
            let mut guard = self.cache.lock().expect("CapabilityRegistry lock poisoned");
            guard.0 = guard.0.saturating_add(1);
            guard.0
        };

        let snapshot = self.probe_host_snapshot_uncached(gen);
        let all_core_ok = snapshot.state_of(CapabilityKind::GpuRenderer).is_usable()
            && snapshot
                .state_of(CapabilityKind::MediaFoundationPlatform)
                .is_usable()
            && snapshot.state_of(CapabilityKind::DecoderHevc).is_usable();
        let ttl = if all_core_ok {
            self.positive_ttl
        } else {
            self.negative_ttl
        };

        if let Ok(mut guard) = self.cache.lock() {
            if guard.0 == gen {
                guard.1 = Some(CachedHostSnapshot {
                    snapshot: snapshot.clone(),
                    expires_at: Instant::now() + ttl,
                });
            }
        }
        snapshot
    }

    fn probe_host_snapshot_uncached(&self, generation: u64) -> CapabilitySnapshot {
        let gpu = probe_gpu_renderer_capability();
        let t_h264 = Instant::now();
        let h264_rep = self.media.probe_h264();
        let h264_ms = t_h264.elapsed().as_millis() as u64;

        let t_hevc = Instant::now();
        let hevc_rep = self.media.probe_hevc();
        let hevc_ms = t_hevc.elapsed().as_millis() as u64;

        let mf_result = derive_mf_platform_capability(generation, &h264_rep, &hevc_rep);
        let h264_result =
            map_decoder_report(generation, CapabilityKind::DecoderH264, &h264_rep, h264_ms);
        let hevc_result =
            map_decoder_report(generation, CapabilityKind::DecoderHevc, &hevc_rep, hevc_ms);
        let gpu_result = CapabilityResult {
            key: CapabilityKey::host(CapabilityKind::GpuRenderer),
            generation,
            state: gpu.state,
            summary: if gpu.state.is_usable() {
                format!(
                    "GPU ready: {} ({}, {}).",
                    gpu.adapter_name, gpu.backend_name, gpu.device_type
                )
            } else {
                "No compatible Vulkan/DX12 GPU adapter succeeded device creation.".to_string()
            },
            detail: Some(gpu.detail),
            evidence: vec![CapabilityEvidence {
                stage: "request_device".to_string(),
                provider: "wgpu".to_string(),
                outcome_code: if gpu.state.is_usable() {
                    "GPU_READY".to_string()
                } else {
                    "GPU_UNAVAILABLE".to_string()
                },
                os_hresult: None,
                elapsed_ms: gpu.elapsed_ms,
            }],
            action_ids: vec![],
        };

        CapabilitySnapshot::from_results(
            generation,
            vec![gpu_result, mf_result, h264_result, hevc_result],
        )
    }
}

fn derive_mf_platform_capability(
    generation: u64,
    h264: &DecoderProbeReport,
    hevc: &DecoderProbeReport,
) -> CapabilityResult {
    let missing_rep = [&h264, &hevc]
        .into_iter()
        .find(|r| r.state == DecoderCapabilityState::PlatformMissing);
    let unsupported_rep = [&h264, &hevc]
        .into_iter()
        .find(|r| r.state == DecoderCapabilityState::Unsupported);

    if let Some(r) = unsupported_rep {
        return CapabilityResult {
            key: CapabilityKey::host(CapabilityKind::MediaFoundationPlatform),
            generation,
            state: CapabilityState::Unsupported,
            summary: "Windows Media Foundation is not supported on this OS.".to_string(),
            detail: Some(r.detail.clone()),
            evidence: vec![CapabilityEvidence {
                stage: "platform_load".to_string(),
                provider: "wmf_platform".to_string(),
                outcome_code: r.reason_code.clone(),
                os_hresult: r.hresult.clone(),
                elapsed_ms: 0,
            }],
            action_ids: vec![],
        };
    }

    if let Some(r) = missing_rep {
        return CapabilityResult {
            key: CapabilityKey::host(CapabilityKind::MediaFoundationPlatform),
            generation,
            state: CapabilityState::RequiresSetup,
            summary: "Windows Media Foundation (mfplat.dll) is missing or failed MFStartup."
                .to_string(),
            detail: Some(r.detail.clone()),
            evidence: vec![CapabilityEvidence {
                stage: format!("{:?}", r.stage),
                provider: "wmf_platform".to_string(),
                outcome_code: r.reason_code.clone(),
                os_hresult: r.hresult.clone(),
                elapsed_ms: 0,
            }],
            action_ids: vec!["install_media_feature_pack".to_string()],
        };
    }

    CapabilityResult {
        key: CapabilityKey::host(CapabilityKind::MediaFoundationPlatform),
        generation,
        state: CapabilityState::Available,
        summary: "Windows Media Foundation (mfplat.dll) dynamically loaded from System32."
            .to_string(),
        detail: None,
        evidence: vec![CapabilityEvidence {
            stage: "mf_startup".to_string(),
            provider: "wmf_platform".to_string(),
            outcome_code: "OK".to_string(),
            os_hresult: None,
            elapsed_ms: 0,
        }],
        action_ids: vec![],
    }
}

pub fn map_decoder_report(
    generation: u64,
    kind: CapabilityKind,
    rep: &DecoderProbeReport,
    elapsed_ms: u64,
) -> CapabilityResult {
    let codec_label = if kind == CapabilityKind::DecoderHevc {
        "HEVC"
    } else {
        "H.264"
    };
    let (state, summary, action_ids) = match rep.state {
        DecoderCapabilityState::Available if rep.reason_code == FFMPEG_READY_CODE => (
            CapabilityState::Available,
            format!("Bundled FFmpeg {codec_label} decoder verified."),
            vec![],
        ),
        DecoderCapabilityState::Available => (
            CapabilityState::Available,
            format!(
                "WMF {codec_label} MFT verified ({} candidate(s), accel={:?}).",
                rep.candidate_count, rep.acceleration
            ),
            vec![],
        ),
        DecoderCapabilityState::Absent => (
            CapabilityState::RequiresSetup,
            format!("No Windows Media Foundation {codec_label} decoder MFT is registered."),
            if kind == CapabilityKind::DecoderHevc {
                vec!["install_hevc_extension".to_string()]
            } else {
                vec!["install_media_feature_pack".to_string()]
            },
        ),
        DecoderCapabilityState::PlatformMissing => (
            CapabilityState::RequiresSetup,
            format!("Media Foundation platform unavailable; cannot initialize {codec_label} MFT."),
            vec!["install_media_feature_pack".to_string()],
        ),
        DecoderCapabilityState::InitFailed | DecoderCapabilityState::DecodeFailed => (
            CapabilityState::Unavailable,
            format!(
                "Windows found {} {codec_label} MFT candidate(s), but initialization failed ({}).",
                rep.candidate_count, rep.reason_code
            ),
            vec![],
        ),
        DecoderCapabilityState::Unknown => (
            CapabilityState::Unknown,
            format!(
                "Could not determine {codec_label} decoder status ({}).",
                rep.reason_code
            ),
            vec![],
        ),
        DecoderCapabilityState::Unsupported => (
            CapabilityState::Unsupported,
            format!("{codec_label} WMF decoder unsupported on non-Windows host."),
            vec![],
        ),
    };

    CapabilityResult {
        key: CapabilityKey::host(kind),
        generation,
        state,
        summary,
        detail: Some(rep.detail.clone()),
        evidence: vec![CapabilityEvidence {
            stage: format!("{:?}", rep.stage),
            provider: "mirra_video::DecoderProbe".to_string(),
            outcome_code: rep.reason_code.clone(),
            os_hresult: rep.hresult.clone(),
            elapsed_ms,
        }],
        action_ids,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirra_core::SessionMode;
    use mirra_video::{AccelerationEvidence, DecoderStage};

    struct FakeMediaProvider {
        h264: DecoderProbeReport,
        hevc: DecoderProbeReport,
    }

    impl MediaCapabilityProvider for FakeMediaProvider {
        fn probe_h264(&self) -> DecoderProbeReport {
            self.h264.clone()
        }
        fn probe_hevc(&self) -> DecoderProbeReport {
            self.hevc.clone()
        }
    }

    fn fake_report(codec: &str, state: DecoderCapabilityState, reason: &str) -> DecoderProbeReport {
        DecoderProbeReport {
            codec: codec.to_string(),
            state,
            stage: DecoderStage::Enumerate,
            candidate_count: if state == DecoderCapabilityState::Available {
                1
            } else {
                0
            },
            sync_candidates: if state == DecoderCapabilityState::Available {
                1
            } else {
                0
            },
            async_or_hw_candidates: 0,
            acceleration: AccelerationEvidence::Unknown,
            reason_code: reason.to_string(),
            hresult: None,
            detail: format!("fake {codec} {reason}"),
            attempts: vec![],
        }
    }

    #[test]
    fn registry_propagates_absent_hevc_and_unknown_distinctly() {
        let reg = CapabilityRegistry::new(Arc::new(FakeMediaProvider {
            h264: fake_report("h264", DecoderCapabilityState::Available, "OK"),
            hevc: fake_report("hevc", DecoderCapabilityState::Absent, "CODEC_ABSENT"),
        }));
        let snap = reg.get_host_snapshot(true);
        assert_eq!(
            snap.state_of(CapabilityKind::DecoderH264),
            CapabilityState::Available
        );
        assert_eq!(
            snap.state_of(CapabilityKind::DecoderHevc),
            CapabilityState::RequiresSetup
        );
        assert_eq!(
            snap.state_of(CapabilityKind::MediaFoundationPlatform),
            CapabilityState::Available
        );
        let cd = snap.decision(SessionMode::CoreDeviceUsb).unwrap();
        assert!(!cd.state.is_usable());

        let reg_unk = CapabilityRegistry::new(Arc::new(FakeMediaProvider {
            h264: fake_report("h264", DecoderCapabilityState::Unknown, "MFT_ENUM_FAILED"),
            hevc: fake_report("hevc", DecoderCapabilityState::Unknown, "MFT_ENUM_FAILED"),
        }));
        let snap_unk = reg_unk.get_host_snapshot(true);
        assert_eq!(
            snap_unk.state_of(CapabilityKind::DecoderHevc),
            CapabilityState::Unknown
        );
    }
}
