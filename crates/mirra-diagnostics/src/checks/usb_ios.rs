use crate::model::{CheckLayer, CheckStatus, DiagnosticCheck, FixAction};
use mirra_ios::{inspect_usb_device, LiveDeviceProfile, UsbmuxdClient};
use std::process::Command;
use std::time::Instant;

pub(super) fn check_apple_mobile_device_service() -> DiagnosticCheck {
    let start = Instant::now();
    #[cfg(target_os = "windows")]
    {
        // 1. Check modern Microsoft Store "Apple Devices" user-mode process (/FO CSV prevents 25-char truncation)
        let store_proc = Command::new("tasklist.exe")
            .args([
                "/FI",
                "IMAGENAME eq AppleMobileDeviceProcess.exe",
                "/FO",
                "CSV",
                "/NH",
            ])
            .output();
        if let Ok(out) = store_proc {
            let text = String::from_utf8_lossy(&out.stdout);
            if out.status.success() && text.contains("AppleMobileDeviceProcess.exe") {
                return DiagnosticCheck {
                    code: "E101".into(),
                    layer: CheckLayer::L1UsbAndAppleServices,
                    title: "Apple Mobile Device Runtime (AMDS)".into(),
                    status: CheckStatus::Pass,
                    summary:
                        "Apple Devices (Store) runtime `AppleMobileDeviceProcess.exe` is RUNNING."
                            .into(),
                    details: None,
                    remediation: None,
                    fix_action: None,
                    duration_ms: start.elapsed().as_millis() as u64,
                };
            }
        }

        // 2. Fall back to checking classic iTunes Win32 service
        let output = Command::new("sc.exe")
            .args(["query", "Apple Mobile Device Service"])
            .output();

        match output {
            Ok(out) => {
                let text = String::from_utf8_lossy(&out.stdout).to_string();
                if out.status.success() && text.contains("RUNNING") {
                    DiagnosticCheck {
                        code: "E101".into(),
                        layer: CheckLayer::L1UsbAndAppleServices,
                        title: "Apple Mobile Device Runtime (AMDS)".into(),
                        status: CheckStatus::Pass,
                        summary: "Classic Apple Mobile Device Service (iTunes) is RUNNING.".into(),
                        details: None,
                        remediation: None,
                        fix_action: None,
                        duration_ms: start.elapsed().as_millis() as u64,
                    }
                } else if out.status.success() {
                    DiagnosticCheck {
                        code: "E101".into(),
                        layer: CheckLayer::L1UsbAndAppleServices,
                        title: "Apple Mobile Device Runtime (AMDS)".into(),
                        status: CheckStatus::Fail,
                        summary: "Apple Mobile Device Service is installed but NOT running.".into(),
                        details: Some(text.trim().to_string()),
                        remediation: Some(
                            "Start the service via `sc start \"Apple Mobile Device Service\"` (Admin) or run `mirra doctor --fix`."
                                .into(),
                        ),
                        fix_action: Some(FixAction {
                            id: "start_amds".into(),
                            description: "Start Windows Apple Mobile Device Service".into(),
                            requires_admin: true,
                            command_preview: "sc.exe start \"Apple Mobile Device Service\"".into(),
                        }),
                        duration_ms: start.elapsed().as_millis() as u64,
                    }
                } else {
                    DiagnosticCheck {
                        code: "E101".into(),
                        layer: CheckLayer::L1UsbAndAppleServices,
                        title: "Apple Mobile Device Runtime (AMDS)".into(),
                        status: CheckStatus::Fail,
                        summary: "Apple Devices / Apple Mobile Device Support is NOT running or installed.".into(),
                        details: Some(
                            "USB communication requires Apple's official usbmuxd runtime (included with Microsoft Store 'Apple Devices' or iTunes)."
                                .into(),
                        ),
                        remediation: Some(
                            "Install and open 'Apple Devices' from Microsoft Store (or `winget install Apple.iTunes`), then reconnect your iPhone."
                                .into(),
                        ),
                        fix_action: None,
                        duration_ms: start.elapsed().as_millis() as u64,
                    }
                }
            }
            Err(e) => DiagnosticCheck {
                code: "E101".into(),
                layer: CheckLayer::L1UsbAndAppleServices,
                title: "Apple Mobile Device Runtime (AMDS)".into(),
                status: CheckStatus::Warn,
                summary: format!("Could not query Windows Service Control Manager: {e}"),
                details: None,
                remediation: None,
                fix_action: None,
                duration_ms: start.elapsed().as_millis() as u64,
            },
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        DiagnosticCheck {
            code: "E101".into(),
            layer: CheckLayer::L1UsbAndAppleServices,
            title: "System usbmuxd Daemon".into(),
            status: CheckStatus::Pass,
            summary: "Non-Windows platform; relying on native usbmuxd daemon.".into(),
            details: None,
            remediation: None,
            fix_action: None,
            duration_ms: start.elapsed().as_millis() as u64,
        }
    }
}

pub(super) async fn check_usbmuxd_socket(addr: &str) -> (DiagnosticCheck, bool) {
    let start = Instant::now();
    let client = UsbmuxdClient::new(addr);
    match client.ping().await {
        Ok(()) => (
            DiagnosticCheck {
                code: "E102".into(),
                layer: CheckLayer::L1UsbAndAppleServices,
                title: "usbmuxd TCP Endpoint".into(),
                status: CheckStatus::Pass,
                summary: format!("usbmuxd reachable at {addr}."),
                details: None,
                remediation: None,
                fix_action: None,
                duration_ms: start.elapsed().as_millis() as u64,
            },
            true,
        ),
        Err(e) => (
            DiagnosticCheck {
                code: "E102".into(),
                layer: CheckLayer::L1UsbAndAppleServices,
                title: "usbmuxd TCP Endpoint".into(),
                status: CheckStatus::Fail,
                summary: format!("Cannot connect to usbmuxd at {addr}."),
                details: Some(e.to_string()),
                remediation: Some(
                    "Ensure Apple Mobile Device Service (AMDS) is installed and running so port 27015 is listening."
                        .into(),
                ),
                fix_action: None,
                duration_ms: start.elapsed().as_millis() as u64,
            },
            false,
        ),
    }
}

pub(super) async fn check_devices_and_pairing(
    addr: &str,
    usbmuxd_ok: bool,
) -> (DiagnosticCheck, usize, usize, Option<LiveDeviceProfile>) {
    let start = Instant::now();
    if !usbmuxd_ok {
        return (
            DiagnosticCheck {
                code: "E201".into(),
                layer: CheckLayer::L2DiscoveryAndPairing,
                title: "USB / Wi-Fi Device Discovery & Pairing".into(),
                status: CheckStatus::Skipped,
                summary: "Skipped USB discovery because usbmuxd is unavailable.".into(),
                details: None,
                remediation: Some(
                    "Fix E101/E102 first, or use Wi-Fi mode if iPhone WDA IP is known.".into(),
                ),
                fix_action: None,
                duration_ms: start.elapsed().as_millis() as u64,
            },
            0,
            0,
            None,
        );
    }

    let client = UsbmuxdClient::new(addr);
    match client.list_devices().await {
        Ok(devs) if devs.is_empty() => (
            DiagnosticCheck {
                code: "E201".into(),
                layer: CheckLayer::L2DiscoveryAndPairing,
                title: "USB / Wi-Fi Device Discovery & Pairing".into(),
                status: CheckStatus::Warn,
                summary: "usbmuxd is active, but 0 iPhones are currently detected.".into(),
                details: Some("Verify you are using a data-capable USB cable (not charge-only) and unlock your iPhone.".into()),
                remediation: Some("Connect your iPhone via USB data cable and tap 'Trust This Computer'.".into()),
                fix_action: None,
                duration_ms: start.elapsed().as_millis() as u64,
            },
            0,
            0,
            None,
        ),
        Ok(devs) => {
            let mut paired = 0usize;
            let mut summaries = Vec::new();
            let mut first_profile = None;
            for d in &devs {
                let is_paired = client.has_pair_record(&d.udid).await.unwrap_or(false);
                if is_paired {
                    paired += 1;
                    if first_profile.is_none() {
                        if let Ok(prof) = inspect_usb_device(addr, &d.udid, d.device_id).await {
                            summaries.push(format!(
                                "{} ({}, iOS {}, bat {}%, {}) [{}]",
                                prof.device_name,
                                prof.marketing_model,
                                prof.ios_version,
                                prof.battery_percent.map(|b| b.to_string()).unwrap_or_else(|| "?".into()),
                                d.udid,
                                d.connection_type
                            ));
                            first_profile = Some(prof);
                            continue;
                        }
                    }
                }
                summaries.push(format!(
                    "{} [{}] {}",
                    d.udid,
                    d.connection_type,
                    if is_paired { "paired" } else { "unpaired" }
                ));
            }
            let status = if paired == devs.len() {
                CheckStatus::Pass
            } else {
                CheckStatus::Warn
            };
            (
                DiagnosticCheck {
                    code: "E202".into(),
                    layer: CheckLayer::L2DiscoveryAndPairing,
                    title: "USB / Wi-Fi Device Discovery & Pairing".into(),
                    status,
                    summary: format!("Found {} iOS device(s), {paired} paired.", devs.len()),
                    details: Some(summaries.join("; ")),
                    remediation: if paired < devs.len() {
                        Some("Unlock your iPhone and accept the 'Trust This Computer' prompt.".into())
                    } else {
                        None
                    },
                    fix_action: None,
                    duration_ms: start.elapsed().as_millis() as u64,
                },
                paired,
                devs.len(),
                first_profile,
            )
        }
        Err(e) => (
            DiagnosticCheck {
                code: "E201".into(),
                layer: CheckLayer::L2DiscoveryAndPairing,
                title: "USB / Wi-Fi Device Discovery & Pairing".into(),
                status: CheckStatus::Fail,
                summary: format!("Failed querying usbmuxd device list: {e}"),
                details: None,
                remediation: Some("Restart Apple Mobile Device Service and replug the USB cable.".into()),
                fix_action: None,
                duration_ms: start.elapsed().as_millis() as u64,
            },
            0,
            0,
            None,
        ),
    }
}

pub(super) fn check_developer_mode(
    device_count: usize,
    paired_count: usize,
    profile: Option<&LiveDeviceProfile>,
) -> DiagnosticCheck {
    let start = Instant::now();
    if device_count == 0 {
        return DiagnosticCheck {
            code: "E301".into(),
            layer: CheckLayer::L3DeveloperMode,
            title: "iOS Developer Mode (AMFI Live Check)".into(),
            status: CheckStatus::Skipped,
            summary: "No connected iPhone to query Developer Mode.".into(),
            details: None,
            remediation: Some(
                "Trên iPhone: Cài đặt -> Quyền riêng tư & Bảo mật -> Chế độ nhà phát triển -> Bật (khởi động lại 1 lần)."
                    .into(),
            ),
            fix_action: None,
            duration_ms: start.elapsed().as_millis() as u64,
        };
    }

    if paired_count == 0 {
        return DiagnosticCheck {
            code: "E301".into(),
            layer: CheckLayer::L3DeveloperMode,
            title: "iOS Developer Mode (AMFI Live Check)".into(),
            status: CheckStatus::Warn,
            summary: "Device is not paired yet; cannot query AMFI Developer Mode.".into(),
            details: None,
            remediation: Some(
                "Trust this PC on the iPhone first, then enable Developer Mode.".into(),
            ),
            fix_action: None,
            duration_ms: start.elapsed().as_millis() as u64,
        };
    }

    match profile.and_then(|p| p.developer_mode_enabled) {
        Some(true) => DiagnosticCheck {
            code: "E301".into(),
            layer: CheckLayer::L3DeveloperMode,
            title: "iOS Developer Mode (AMFI Live Check)".into(),
            status: CheckStatus::Pass,
            summary: "VERIFIED via AMFI: Developer Mode is ENABLED on iPhone.".into(),
            details: None,
            remediation: None,
            fix_action: None,
            duration_ms: start.elapsed().as_millis() as u64,
        },
        Some(false) => DiagnosticCheck {
            code: "E301".into(),
            layer: CheckLayer::L3DeveloperMode,
            title: "iOS Developer Mode (AMFI Live Check)".into(),
            status: CheckStatus::Fail,
            summary: "VERIFIED via AMFI: Developer Mode is OFF on iPhone.".into(),
            details: Some("iOS blocks XCUITest / WDA / CoreDevice developer services while Developer Mode is disabled.".into()),
            remediation: Some("Trên iPhone: Cài đặt -> Quyền riêng tư & Bảo mật -> Chế độ nhà phát triển -> Bật (khởi động lại 1 lần).".into()),
            fix_action: None,
            duration_ms: start.elapsed().as_millis() as u64,
        },
        None => DiagnosticCheck {
            code: "E301".into(),
            layer: CheckLayer::L3DeveloperMode,
            title: "iOS Developer Mode (AMFI Live Check)".into(),
            status: CheckStatus::Warn,
            summary: "Could not read AMFI Developer Mode status (iPhone may be locked).".into(),
            details: None,
            remediation: Some("Unlock your iPhone screen and re-run `mirra doctor`.".into()),
            fix_action: None,
            duration_ms: start.elapsed().as_millis() as u64,
        },
    }
}

pub(super) fn check_coredevice_tunnel_readiness(
    usbmuxd_ok: bool,
    device_count: usize,
    profile: Option<&LiveDeviceProfile>,
) -> DiagnosticCheck {
    let start = Instant::now();
    if !usbmuxd_ok || device_count == 0 {
        return DiagnosticCheck {
            code: "E401".into(),
            layer: CheckLayer::L4CoreDeviceTunnel,
            title: "iOS 17+ CoreDevice / DDI Tunnel".into(),
            status: CheckStatus::Skipped,
            summary: "Waiting for a paired USB/Wi-Fi device before testing CoreDevice tunnel.".into(),
            details: Some(
                "Mirra uses userspace CoreDeviceProxy tunneling over usbmuxd (no WinTun driver or Admin required)."
                    .into(),
            ),
            remediation: None,
            fix_action: None,
            duration_ms: start.elapsed().as_millis() as u64,
        };
    }

    if let Some(p) = profile {
        let status = if p.coredevice_tunnel_ok && p.ddi_mounted {
            CheckStatus::Pass
        } else if p.coredevice_tunnel_ok {
            CheckStatus::Warn
        } else {
            CheckStatus::Warn
        };
        let summary = format!(
            "CoreDeviceProxy RSD: {} ({} services) | DDI mounted: {} ({} image(s)).",
            if p.coredevice_tunnel_ok {
                "ONLINE"
            } else {
                "unavailable"
            },
            p.rsd_service_count,
            if p.ddi_mounted { "YES" } else { "NO" },
            p.mounted_images_count
        );
        let details = Some(format!(
            "Native CoreDevice capabilities -> displayservice(HEVC): {}, dtuhidd(HID): {}",
            p.coredevice_has_display_stream, p.coredevice_has_hid
        ));
        let remediation = if !p.ddi_mounted {
            Some("Developer Disk Image (DDI) is not mounted yet. Mounting personalized DDI unlocks testmanagerd, WDA auto-launch, and CoreDevice developer services.".into())
        } else {
            None
        };
        return DiagnosticCheck {
            code: "E401".into(),
            layer: CheckLayer::L4CoreDeviceTunnel,
            title: "iOS 17+ CoreDevice / DDI Tunnel".into(),
            status,
            summary,
            details,
            remediation,
            fix_action: None,
            duration_ms: start.elapsed().as_millis() as u64,
        };
    }

    DiagnosticCheck {
        code: "E401".into(),
        layer: CheckLayer::L4CoreDeviceTunnel,
        title: "iOS 17+ CoreDevice / DDI Tunnel".into(),
        status: CheckStatus::Warn,
        summary: "Could not complete live CoreDeviceProxy probe (unlock iPhone and retry).".into(),
        details: None,
        remediation: None,
        fix_action: None,
        duration_ms: start.elapsed().as_millis() as u64,
    }
}
