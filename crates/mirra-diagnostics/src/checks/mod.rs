mod media;
mod network;
mod usb_ios;

use media::{project_gpu_check, project_media_foundation_check};
use network::{check_local_network, check_mdns_and_firewall, check_wda_endpoint};
use usb_ios::{
    check_apple_mobile_device_service, check_coredevice_tunnel_readiness, check_developer_mode,
    check_devices_and_pairing, check_usbmuxd_socket,
};

use crate::model::{CheckStatus, DiagnosticReport, REPORT_SCHEMA_V2};
use crate::registry::CapabilityRegistry;
use chrono::Utc;
use mirra_core::{
    CapabilityEvidence, CapabilityKey, CapabilityKind, CapabilityResult, CapabilitySnapshot,
    CapabilityState, MirraConfig,
};

pub async fn run_diagnostics(config: &MirraConfig) -> DiagnosticReport {
    let registry = CapabilityRegistry::default();
    run_diagnostics_with_registry(config, &registry, true).await
}

pub async fn run_diagnostics_with_registry(
    config: &MirraConfig,
    registry: &CapabilityRegistry,
    force_recheck: bool,
) -> DiagnosticReport {
    let mut checks = Vec::with_capacity(10);

    // L1: Apple Mobile Device Service & usbmuxd socket
    let amds_check = check_apple_mobile_device_service();
    let amds_ok = amds_check.status == CheckStatus::Pass;
    checks.push(amds_check);

    let (usbmuxd_check, usbmuxd_ok) = check_usbmuxd_socket(&config.usbmuxd_addr).await;
    checks.push(usbmuxd_check);

    // L2: Device discovery, pairing, and live lockdown/AMFI/DDI/WDA/RSD profile
    let (l2_check, paired_count, device_count, first_profile) =
        check_devices_and_pairing(&config.usbmuxd_addr, usbmuxd_ok).await;
    checks.push(l2_check);

    // L3: Real AMFI Developer Mode check
    let dev_mode_check = check_developer_mode(device_count, paired_count, first_profile.as_ref());
    let dev_mode_status = dev_mode_check.status;
    checks.push(dev_mode_check);

    // L4: Real iOS 17+ CoreDevice / DDI tunnel check
    let tunnel_check =
        check_coredevice_tunnel_readiness(usbmuxd_ok, device_count, first_profile.as_ref());
    let tunnel_status = tunnel_check.status;
    checks.push(tunnel_check);

    // L5: WebDriverAgent installed bundles + live HTTP reachability (installed != running)
    let (wda_check, wda_live_ok) = check_wda_endpoint(
        &format!("http://127.0.0.1:{}", config.wda_local_port),
        config.wda_mjpeg_local_port,
        first_profile.as_ref(),
    )
    .await;
    checks.push(wda_check);

    // L6: Windows Firewall & mDNS UDP 5353 (exact scope & configured port)
    let fw_check = check_mdns_and_firewall(config.airplay_rtsp_port);
    let fw_ok = fw_check.status == CheckStatus::Pass;
    checks.push(fw_check);

    // L7: Local LAN / Wi-Fi readiness
    let lan_check = check_local_network().await;
    let lan_ok = lan_check.status == CheckStatus::Pass;
    checks.push(lan_check);

    // L8: Shared Capability Registry projection for GPU (E801) & WMF H.264/HEVC (E802)
    let host_snap = registry.get_host_snapshot(force_recheck);
    checks.push(project_gpu_check(&host_snap));
    checks.push(project_media_foundation_check(&host_snap));

    // Combine host + live device/service capabilities into one unified CapabilitySnapshot
    let mut all_caps = host_snap.results;
    let gen = host_snap.generation;
    all_caps.push(simple_cap(
        gen,
        CapabilityKey::host(CapabilityKind::AppleMobileDeviceRuntime),
        if amds_ok {
            CapabilityState::Available
        } else {
            CapabilityState::RequiresSetup
        },
        "amds_probe",
        if amds_ok {
            "AMDS_RUNNING"
        } else {
            "AMDS_MISSING"
        },
    ));
    all_caps.push(simple_cap(
        gen,
        CapabilityKey::host(CapabilityKind::UsbmuxdEndpoint),
        if usbmuxd_ok {
            CapabilityState::Available
        } else {
            CapabilityState::Unavailable
        },
        "usbmuxd_ping",
        if usbmuxd_ok {
            "USBMUXD_OK"
        } else {
            "USBMUXD_UNREACHABLE"
        },
    ));
    all_caps.push(simple_cap(
        gen,
        CapabilityKey::device(CapabilityKind::DeveloperMode),
        match dev_mode_status {
            CheckStatus::Pass => CapabilityState::Available,
            CheckStatus::Fail => CapabilityState::RequiresSetup,
            _ => CapabilityState::Unknown,
        },
        "amfi_live",
        "DEV_MODE",
    ));
    all_caps.push(simple_cap(
        gen,
        CapabilityKey::device(CapabilityKind::CoreDeviceTunnel),
        match tunnel_status {
            CheckStatus::Pass => CapabilityState::Available,
            CheckStatus::Warn => CapabilityState::RequiresSetup,
            _ => CapabilityState::Unknown,
        },
        "coredevice_rsd",
        "COREDEVICE_TUNNEL",
    ));
    all_caps.push(simple_cap(
        gen,
        CapabilityKey::device(CapabilityKind::WdaRunner),
        if wda_live_ok {
            CapabilityState::Available
        } else {
            CapabilityState::RequiresSetup
        },
        "wda_http_probe",
        if wda_live_ok {
            "WDA_HTTP_READY"
        } else {
            "WDA_NOT_RUNNING"
        },
    ));
    all_caps.push(simple_cap(
        gen,
        CapabilityKey::host(CapabilityKind::FirewallMdns),
        if fw_ok {
            CapabilityState::Available
        } else {
            CapabilityState::RequiresSetup
        },
        "firewall_probe",
        if fw_ok {
            "FIREWALL_RULE_OK"
        } else {
            "FIREWALL_RULE_MISSING"
        },
    ));
    all_caps.push(simple_cap(
        gen,
        CapabilityKey::host(CapabilityKind::LocalNetwork),
        if lan_ok {
            CapabilityState::Available
        } else {
            CapabilityState::Unavailable
        },
        "lan_probe",
        if lan_ok { "LAN_OK" } else { "LAN_UNAVAILABLE" },
    ));

    let full_snapshot = CapabilitySnapshot::from_results(gen, all_caps);

    DiagnosticReport {
        schema_version: REPORT_SCHEMA_V2.to_string(),
        generated_at: Utc::now(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        checks,
        capabilities: Some(full_snapshot),
        redacted: false,
    }
}

fn simple_cap(
    generation: u64,
    key: CapabilityKey,
    state: CapabilityState,
    provider: &str,
    code: &str,
) -> CapabilityResult {
    CapabilityResult {
        key,
        generation,
        state,
        summary: format!("{:?}: {:?}", key.kind, state),
        detail: None,
        evidence: vec![CapabilityEvidence {
            stage: "probe".to_string(),
            provider: provider.to_string(),
            outcome_code: code.to_string(),
            os_hresult: None,
            elapsed_ms: 0,
        }],
        action_ids: vec![],
    }
}
