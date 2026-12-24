//! Shared platform-independent capability model and mode eligibility planner.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityKind {
    MediaFoundationPlatform,
    DecoderH264,
    DecoderHevc,
    GpuRenderer,
    AppleMobileDeviceRuntime,
    UsbmuxdEndpoint,
    DevicePairing,
    DeveloperMode,
    CoreDeviceTunnel,
    WdaRunner,
    FirewallMdns,
    LocalNetwork,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityScope {
    Host,
    User,
    Adapter,
    DeviceAlias,
    Session,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CapabilityKey {
    pub kind: CapabilityKind,
    pub scope: CapabilityScope,
}

impl CapabilityKey {
    pub const fn host(kind: CapabilityKind) -> Self {
        Self {
            kind,
            scope: CapabilityScope::Host,
        }
    }

    pub const fn device(kind: CapabilityKind) -> Self {
        Self {
            kind,
            scope: CapabilityScope::DeviceAlias,
        }
    }
}

/// Typed capability state (Unknown is strictly distinct from Unavailable/Unsupported).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityState {
    Available,
    Unavailable,
    Degraded,
    Unsupported,
    RequiresSetup,
    RequiresRestart,
    Unknown,
}

impl CapabilityState {
    pub fn is_usable(self) -> bool {
        matches!(self, Self::Available | Self::Degraded)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityEvidence {
    pub stage: String,
    pub provider: String,
    pub outcome_code: String,
    pub os_hresult: Option<String>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityResult {
    pub key: CapabilityKey,
    pub generation: u64,
    pub state: CapabilityState,
    pub summary: String,
    pub detail: Option<String>,
    pub evidence: Vec<CapabilityEvidence>,
    pub action_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    CoreDeviceUsb,
    CoreDeviceWifi,
    WdaMjpegUsb,
    WdaMjpegWifi,
    AirPlayViewOnly,
    MockDemo,
}

impl SessionMode {
    pub fn label_vi(self) -> &'static str {
        match self {
            Self::CoreDeviceUsb => "USB Zero-WDA (HEVC + Điều khiển 120Hz)",
            Self::CoreDeviceWifi => "Wi-Fi Zero-WDA (HEVC + Điều khiển 120Hz)",
            Self::WdaMjpegUsb => "USB WDA/MJPEG (Chế độ tương thích)",
            Self::WdaMjpegWifi => "Wi-Fi WDA/MJPEG (Chế độ tương thích)",
            Self::AirPlayViewOnly => "AirPlay (Chỉ xem màn hình)",
            Self::MockDemo => "Mô phỏng Demo (Offline)",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeatureDecision {
    pub mode: SessionMode,
    pub state: CapabilityState,
    pub blocking_keys: Vec<CapabilityKind>,
    pub optional_keys: Vec<CapabilityKind>,
    pub alternatives: Vec<SessionMode>,
    pub user_message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilitySnapshot {
    pub generation: u64,
    pub os: String,
    pub arch: String,
    pub results: Vec<CapabilityResult>,
    pub decisions: Vec<FeatureDecision>,
}

impl CapabilitySnapshot {
    pub fn from_results(generation: u64, results: Vec<CapabilityResult>) -> Self {
        let decisions = evaluate_feature_decisions(&results);
        Self {
            generation,
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            results,
            decisions,
        }
    }

    pub fn get(&self, kind: CapabilityKind) -> Option<&CapabilityResult> {
        self.results.iter().find(|r| r.key.kind == kind)
    }

    pub fn state_of(&self, kind: CapabilityKind) -> CapabilityState {
        self.get(kind)
            .map(|r| r.state)
            .unwrap_or(CapabilityState::Unknown)
    }

    pub fn decision(&self, mode: SessionMode) -> Option<&FeatureDecision> {
        self.decisions.iter().find(|d| d.mode == mode)
    }
}

/// Evaluates consistent mode eligibility across Doctor, GUI Control Hub, CLI, and TUI.
///
/// Key rule: WDA/MJPEG is ONLY recommended as an alternative when `WdaRunner` is genuinely
/// `Available` (prerequisites satisfied on both Windows and iPhone).
pub fn evaluate_feature_decisions(results: &[CapabilityResult]) -> Vec<FeatureDecision> {
    let state = |k: CapabilityKind| -> CapabilityState {
        results
            .iter()
            .find(|r| r.key.kind == k)
            .map(|r| r.state)
            .unwrap_or(CapabilityState::Unknown)
    };

    let gpu = state(CapabilityKind::GpuRenderer);
    let mf = state(CapabilityKind::MediaFoundationPlatform);
    let h264 = state(CapabilityKind::DecoderH264);
    let hevc = state(CapabilityKind::DecoderHevc);
    let usbmuxd = state(CapabilityKind::UsbmuxdEndpoint);
    let wda = state(CapabilityKind::WdaRunner);
    let lan = state(CapabilityKind::LocalNetwork);

    let wda_ready = wda.is_usable() && gpu.is_usable();
    let airplay_ready = gpu.is_usable() && mf.is_usable() && (h264.is_usable() || hevc.is_usable());

    let mut decisions = Vec::with_capacity(6);

    // 1. CoreDevice USB (requires GPU + MF + HEVC + usbmuxd)
    {
        let mut blocking = Vec::new();
        if !gpu.is_usable() {
            blocking.push(CapabilityKind::GpuRenderer);
        }
        // The bundled FFmpeg HEVC decoder works without Media Foundation.
        if !mf.is_usable() && !hevc.is_usable() {
            blocking.push(CapabilityKind::MediaFoundationPlatform);
        }
        if !hevc.is_usable() {
            blocking.push(CapabilityKind::DecoderHevc);
        }
        if !usbmuxd.is_usable() && usbmuxd != CapabilityState::Unknown {
            blocking.push(CapabilityKind::UsbmuxdEndpoint);
        }

        let mode_state = combine_states(&blocking, state);
        let mut alternatives = Vec::new();
        if !mode_state.is_usable() {
            if wda_ready && usbmuxd.is_usable() {
                alternatives.push(SessionMode::WdaMjpegUsb);
            }
            if airplay_ready {
                alternatives.push(SessionMode::AirPlayViewOnly);
            }
            if gpu.is_usable() {
                alternatives.push(SessionMode::MockDemo);
            }
        }
        let user_message = build_coredevice_message(&blocking, hevc, mf, gpu, &alternatives);
        decisions.push(FeatureDecision {
            mode: SessionMode::CoreDeviceUsb,
            state: mode_state,
            blocking_keys: blocking,
            optional_keys: vec![
                CapabilityKind::DeveloperMode,
                CapabilityKind::CoreDeviceTunnel,
            ],
            alternatives,
            user_message,
        });
    }

    // 2. CoreDevice Wi-Fi (requires GPU + MF + HEVC + LAN)
    {
        let mut blocking = Vec::new();
        if !gpu.is_usable() {
            blocking.push(CapabilityKind::GpuRenderer);
        }
        // The bundled FFmpeg HEVC decoder works without Media Foundation.
        if !mf.is_usable() && !hevc.is_usable() {
            blocking.push(CapabilityKind::MediaFoundationPlatform);
        }
        if !hevc.is_usable() {
            blocking.push(CapabilityKind::DecoderHevc);
        }
        if !lan.is_usable() && lan != CapabilityState::Unknown {
            blocking.push(CapabilityKind::LocalNetwork);
        }

        let mode_state = combine_states(&blocking, state);
        let mut alternatives = Vec::new();
        if !mode_state.is_usable() {
            if wda_ready && lan.is_usable() {
                alternatives.push(SessionMode::WdaMjpegWifi);
            }
            if airplay_ready {
                alternatives.push(SessionMode::AirPlayViewOnly);
            }
        }
        let user_message = build_coredevice_message(&blocking, hevc, mf, gpu, &alternatives);
        decisions.push(FeatureDecision {
            mode: SessionMode::CoreDeviceWifi,
            state: mode_state,
            blocking_keys: blocking,
            optional_keys: vec![CapabilityKind::LocalNetwork],
            alternatives,
            user_message,
        });
    }

    // 3. WDA/MJPEG USB (does NOT require Media Foundation or HEVC — pure-Rust zune-jpeg!)
    {
        let mut blocking = Vec::new();
        if !gpu.is_usable() {
            blocking.push(CapabilityKind::GpuRenderer);
        }
        if !usbmuxd.is_usable() && usbmuxd != CapabilityState::Unknown {
            blocking.push(CapabilityKind::UsbmuxdEndpoint);
        }
        if !wda.is_usable() {
            blocking.push(CapabilityKind::WdaRunner);
        }
        let mode_state = combine_states(&blocking, state);
        let user_message = if mode_state.is_usable() {
            "WDA/MJPEG USB sẵn sàng.".to_string()
        } else {
            "WDA/MJPEG cần WebDriverAgent đang chạy và sẵn sàng trên iPhone.".to_string()
        };
        decisions.push(FeatureDecision {
            mode: SessionMode::WdaMjpegUsb,
            state: mode_state,
            blocking_keys: blocking,
            optional_keys: vec![],
            alternatives: vec![],
            user_message,
        });
    }

    // 4. WDA/MJPEG Wi-Fi
    {
        let mut blocking = Vec::new();
        if !gpu.is_usable() {
            blocking.push(CapabilityKind::GpuRenderer);
        }
        if !lan.is_usable() && lan != CapabilityState::Unknown {
            blocking.push(CapabilityKind::LocalNetwork);
        }
        if !wda.is_usable() {
            blocking.push(CapabilityKind::WdaRunner);
        }
        let mode_state = combine_states(&blocking, state);
        let user_message = if mode_state.is_usable() {
            "WDA/MJPEG Wi-Fi sẵn sàng.".to_string()
        } else {
            "WDA/MJPEG Wi-Fi cần mạng LAN nội bộ và WebDriverAgent đang chạy trên iPhone."
                .to_string()
        };
        decisions.push(FeatureDecision {
            mode: SessionMode::WdaMjpegWifi,
            state: mode_state,
            blocking_keys: blocking,
            optional_keys: vec![],
            alternatives: vec![],
            user_message,
        });
    }

    // 5. AirPlay View-Only (requires GPU + MF + (H.264 or HEVC))
    {
        let mut blocking = Vec::new();
        if !gpu.is_usable() {
            blocking.push(CapabilityKind::GpuRenderer);
        }
        if !mf.is_usable() {
            blocking.push(CapabilityKind::MediaFoundationPlatform);
        }
        if !h264.is_usable() && !hevc.is_usable() {
            blocking.push(CapabilityKind::DecoderH264);
        }
        let mode_state = combine_states(&blocking, state);
        let user_message = if mode_state.is_usable() {
            "AirPlay Chỉ xem sẵn sàng (chọn 'Mirra' từ Trung tâm điều khiển iPhone).".to_string()
        } else if !mf.is_usable() {
            "AirPlay cần Windows Media Foundation (cài Media Feature Pack trên Windows N)."
                .to_string()
        } else {
            "Không có bộ giải mã H.264/HEVC hợp lệ trên Windows Media Foundation cho AirPlay."
                .to_string()
        };
        decisions.push(FeatureDecision {
            mode: SessionMode::AirPlayViewOnly,
            state: mode_state,
            blocking_keys: blocking,
            optional_keys: vec![CapabilityKind::FirewallMdns, CapabilityKind::LocalNetwork],
            alternatives: if wda_ready {
                vec![SessionMode::WdaMjpegUsb]
            } else {
                vec![]
            },
            user_message,
        });
    }

    // 6. Mock Demo (requires GPU only — works on Windows N without Media Foundation or HEVC!)
    {
        let mut blocking = Vec::new();
        if !gpu.is_usable() {
            blocking.push(CapabilityKind::GpuRenderer);
        }
        let mode_state = combine_states(&blocking, state);
        decisions.push(FeatureDecision {
            mode: SessionMode::MockDemo,
            state: mode_state,
            blocking_keys: blocking,
            optional_keys: vec![],
            alternatives: vec![],
            user_message: if mode_state.is_usable() {
                "Chế độ Demo mô phỏng sẵn sàng (không cần iPhone hoặc HEVC).".to_string()
            } else {
                "Không tìm thấy GPU tương thích DX12/Vulkan để mở cửa sổ đồ họa.".to_string()
            },
        });
    }

    decisions
}

fn combine_states(
    blocking: &[CapabilityKind],
    state_fn: impl Fn(CapabilityKind) -> CapabilityState,
) -> CapabilityState {
    if blocking.is_empty() {
        return CapabilityState::Available;
    }
    let mut best = CapabilityState::Unknown;
    for &k in blocking {
        let s = state_fn(k);
        match s {
            CapabilityState::Unsupported => return CapabilityState::Unsupported,
            CapabilityState::RequiresRestart => best = CapabilityState::RequiresRestart,
            CapabilityState::RequiresSetup if best != CapabilityState::RequiresRestart => {
                best = CapabilityState::RequiresSetup
            }
            CapabilityState::Unavailable
                if !matches!(
                    best,
                    CapabilityState::RequiresRestart | CapabilityState::RequiresSetup
                ) =>
            {
                best = CapabilityState::Unavailable
            }
            _ => {}
        }
    }
    best
}

fn build_coredevice_message(
    blocking: &[CapabilityKind],
    hevc: CapabilityState,
    mf: CapabilityState,
    gpu: CapabilityState,
    alternatives: &[SessionMode],
) -> String {
    if blocking.is_empty() {
        return "CoreDevice Zero-WDA (HEVC + 120Hz HID) sẵn sàng.".to_string();
    }
    if !gpu.is_usable() {
        return "Không mở được bộ kết xuất GPU (Vulkan/DX12) trên máy này.".to_string();
    }
    if !mf.is_usable() {
        return "Windows thiếu Media Foundation (mfplat.dll). Trên Windows N, hãy cài 'Media Feature Pack' rồi khởi động lại máy.".to_string();
    }
    if !hevc.is_usable() {
        let mut msg = match hevc {
            CapabilityState::Unknown => {
                "Chưa xác định được trạng thái bộ giải mã HEVC. Hãy thử kiểm tra lại trong Doctor."
                    .to_string()
            }
            CapabilityState::Unavailable | CapabilityState::RequiresSetup => {
                "Thiếu bộ giải mã HEVC. Hãy kiểm tra tệp mirra_ffmpeg.dll nằm cạnh chương trình (cài lại nếu mất) rồi bấm Kiểm tra lại."
                    .to_string()
            }
            _ => "Windows tìm thấy bộ giải mã HEVC nhưng khởi tạo thất bại.".to_string(),
        };
        if !alternatives.is_empty() {
            let names: Vec<&str> = alternatives.iter().map(|m| m.label_vi()).collect();
            msg.push_str(&format!(" Lựa chọn khả dụng ngay: {}.", names.join(", ")));
        }
        return msg;
    }
    "Chưa đủ điều kiện kết nối CoreDevice (kiểm tra Apple Devices / usbmuxd hoặc mạng LAN)."
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cap(kind: CapabilityKind, state: CapabilityState) -> CapabilityResult {
        CapabilityResult {
            key: CapabilityKey::host(kind),
            generation: 1,
            state,
            summary: String::new(),
            detail: None,
            evidence: vec![],
            action_ids: vec![],
        }
    }

    #[test]
    fn missing_hevc_blocks_coredevice_and_only_suggests_wda_when_ready() {
        let snap_no_wda = CapabilitySnapshot::from_results(
            1,
            vec![
                cap(CapabilityKind::GpuRenderer, CapabilityState::Available),
                cap(
                    CapabilityKind::MediaFoundationPlatform,
                    CapabilityState::Available,
                ),
                cap(CapabilityKind::DecoderH264, CapabilityState::Available),
                cap(CapabilityKind::DecoderHevc, CapabilityState::RequiresSetup),
                cap(CapabilityKind::UsbmuxdEndpoint, CapabilityState::Available),
                cap(CapabilityKind::WdaRunner, CapabilityState::RequiresSetup),
            ],
        );
        let cd = snap_no_wda.decision(SessionMode::CoreDeviceUsb).unwrap();
        assert!(!cd.state.is_usable());
        assert!(cd.blocking_keys.contains(&CapabilityKind::DecoderHevc));
        assert!(!cd.alternatives.contains(&SessionMode::WdaMjpegUsb));
        assert!(cd.alternatives.contains(&SessionMode::AirPlayViewOnly));

        let snap_with_wda = CapabilitySnapshot::from_results(
            2,
            vec![
                cap(CapabilityKind::GpuRenderer, CapabilityState::Available),
                cap(
                    CapabilityKind::MediaFoundationPlatform,
                    CapabilityState::Available,
                ),
                cap(CapabilityKind::DecoderH264, CapabilityState::Available),
                cap(CapabilityKind::DecoderHevc, CapabilityState::RequiresSetup),
                cap(CapabilityKind::UsbmuxdEndpoint, CapabilityState::Available),
                cap(CapabilityKind::WdaRunner, CapabilityState::Available),
            ],
        );
        let cd2 = snap_with_wda.decision(SessionMode::CoreDeviceUsb).unwrap();
        assert!(cd2.alternatives.contains(&SessionMode::WdaMjpegUsb));
    }

    #[test]
    fn missing_media_foundation_still_allows_demo_and_ready_wda() {
        let snap = CapabilitySnapshot::from_results(
            1,
            vec![
                cap(CapabilityKind::GpuRenderer, CapabilityState::Available),
                cap(
                    CapabilityKind::MediaFoundationPlatform,
                    CapabilityState::RequiresSetup,
                ),
                cap(CapabilityKind::DecoderH264, CapabilityState::Unavailable),
                cap(CapabilityKind::DecoderHevc, CapabilityState::Unavailable),
                cap(CapabilityKind::UsbmuxdEndpoint, CapabilityState::Available),
                cap(CapabilityKind::WdaRunner, CapabilityState::Available),
            ],
        );
        assert!(snap
            .decision(SessionMode::MockDemo)
            .unwrap()
            .state
            .is_usable());
        assert!(snap
            .decision(SessionMode::WdaMjpegUsb)
            .unwrap()
            .state
            .is_usable());
        assert!(!snap
            .decision(SessionMode::CoreDeviceUsb)
            .unwrap()
            .state
            .is_usable());
        assert!(!snap
            .decision(SessionMode::AirPlayViewOnly)
            .unwrap()
            .state
            .is_usable());
    }
}
