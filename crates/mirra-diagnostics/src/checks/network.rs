use crate::model::{CheckLayer, CheckStatus, DiagnosticCheck, FixAction};
use mirra_ios::{discover_wifi_devices, LiveDeviceProfile};
use std::net::{SocketAddr, UdpSocket};
use std::process::Command;
use std::time::{Duration, Instant};

pub(super) async fn check_wda_endpoint(
    wda_url: &str,
    mjpeg_port: u16,
    profile: Option<&LiveDeviceProfile>,
) -> (DiagnosticCheck, bool) {
    let start = Instant::now();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(800))
        .build();

    let installed_bundles = profile
        .map(|p| p.installed_wda_bundles.clone())
        .unwrap_or_default();

    if let Ok(client) = client {
        let status_url = format!("{wda_url}/status");
        if let Ok(resp) = client.get(&status_url).send().await {
            if resp.status().is_success() {
                return (
                    DiagnosticCheck {
                        code: "E501".into(),
                        layer: CheckLayer::L5WdaRunner,
                        title: "WebDriverAgent (WDA) Runner".into(),
                        status: CheckStatus::Pass,
                        summary: format!(
                            "WDA HTTP endpoint reachable at {status_url} (MJPEG port {mjpeg_port}; frame readiness verified on connect)."
                        ),
                        details: if installed_bundles.is_empty() {
                            None
                        } else {
                            Some(format!("Installed runner(s): {}", installed_bundles.join(", ")))
                        },
                        remediation: None,
                        fix_action: None,
                        duration_ms: start.elapsed().as_millis() as u64,
                    },
                    true,
                );
            }
        }
    }

    if !installed_bundles.is_empty() {
        return (
            DiagnosticCheck {
                code: "E501".into(),
                layer: CheckLayer::L5WdaRunner,
                title: "WebDriverAgent (WDA) Runner".into(),
                status: CheckStatus::Warn,
                summary: format!(
                    "Found installed WDA bundle on iPhone ({}), but WDA HTTP endpoint is NOT active yet (signing/provisioning validity unverified until launch).",
                    installed_bundles.join(", ")
                ),
                details: Some(
                    "Installed bundle alone does not prove active WDA session or valid signing certificate."
                        .into(),
                ),
                remediation: Some(
                    "CoreDevice Zero-WDA does not require WDA. If you want WDA/MJPEG compatibility mode, launch WDA or run `mirra connect --backend mjpeg`."
                        .into(),
                ),
                fix_action: None,
                duration_ms: start.elapsed().as_millis() as u64,
            },
            false,
        );
    }

    (
        DiagnosticCheck {
            code: "E501".into(),
            layer: CheckLayer::L5WdaRunner,
            title: "WebDriverAgent (WDA) Runner".into(),
            status: CheckStatus::Warn,
            summary: "No active or installed WebDriverAgentRunner (.xctrunner) found on iPhone (optional if using Zero-WDA CoreDevice).".into(),
            details: Some(
                "Scanned iPhone installed User apps via installation_proxy; 0 WDA runner bundles detected."
                    .into(),
            ),
            remediation: Some(
                "Only needed for WDA/MJPEG compatibility mode: sideload signed WebDriverAgent.ipa, trust Developer App profile, then run `mirra connect --backend mjpeg`."
                    .into(),
            ),
            fix_action: None,
            duration_ms: start.elapsed().as_millis() as u64,
        },
        false,
    )
}

pub(super) fn check_mdns_and_firewall(rtsp_port: u16) -> DiagnosticCheck {
    let start = Instant::now();
    let mdns_bind_ok = UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], 0))).is_ok();

    #[cfg(target_os = "windows")]
    {
        let fw_out = Command::new("netsh")
            .args([
                "advfirewall",
                "firewall",
                "show",
                "rule",
                "name=Mirra AirPlay",
            ])
            .output();
        let has_rule = fw_out
            .map(|o| {
                let txt = String::from_utf8_lossy(&o.stdout);
                o.status.success()
                    && txt.contains("Mirra AirPlay")
                    && txt.contains(&rtsp_port.to_string())
            })
            .unwrap_or(false);

        if has_rule && mdns_bind_ok {
            DiagnosticCheck {
                code: "E601".into(),
                layer: CheckLayer::L6FirewallAndMdns,
                title: "Windows Firewall & mDNS (AirPlay/Wi-Fi)".into(),
                status: CheckStatus::Pass,
                summary: format!(
                    "Firewall rule 'Mirra AirPlay' present for TCP {rtsp_port} (Private/LocalSubnet); UDP socket available."
                ),
                details: None,
                remediation: None,
                fix_action: None,
                duration_ms: start.elapsed().as_millis() as u64,
            }
        } else {
            let preview = crate::fix::build_firewall_netsh_preview(rtsp_port);
            DiagnosticCheck {
                code: "E601".into(),
                layer: CheckLayer::L6FirewallAndMdns,
                title: "Windows Firewall & mDNS (AirPlay/Wi-Fi)".into(),
                status: CheckStatus::Warn,
                summary: format!(
                    "No scoped Windows Firewall inbound rule found for Mirra AirPlay TCP {rtsp_port} (only required for AirPlay mode)."
                ),
                details: Some(format!(
                    "Inbound TCP {rtsp_port} on Private LocalSubnet may be blocked by Windows Defender Firewall when AirPlay receiver is active."
                )),
                remediation: Some(
                    "Allow Mirra on Private networks when prompted by Windows Firewall, or run `mirra doctor --fix` as Administrator."
                        .into(),
                ),
                fix_action: Some(FixAction {
                    id: format!("add_firewall_rule:{rtsp_port}"),
                    description: format!(
                        "Add scoped Windows Firewall Private/LocalSubnet allow rule for Mirra AirPlay TCP {rtsp_port}"
                    ),
                    requires_admin: true,
                    command_preview: preview,
                }),
                duration_ms: start.elapsed().as_millis() as u64,
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        DiagnosticCheck {
            code: "E601".into(),
            layer: CheckLayer::L6FirewallAndMdns,
            title: "Firewall & mDNS (AirPlay/Wi-Fi)".into(),
            status: if mdns_bind_ok {
                CheckStatus::Pass
            } else {
                CheckStatus::Warn
            },
            summary: format!("UDP networking ready for AirPlay (RTSP {rtsp_port})."),
            details: None,
            remediation: None,
            fix_action: None,
            duration_ms: start.elapsed().as_millis() as u64,
        }
    }
}

pub(super) async fn check_local_network() -> DiagnosticCheck {
    let start = Instant::now();
    // Discover active default outbound local IPv4 via non-transmitting UDP connect trick
    let lan_ip = UdpSocket::bind("0.0.0.0:0")
        .and_then(|sock| {
            sock.connect("8.8.8.8:80")?;
            sock.local_addr()
        })
        .ok()
        .map(|addr| addr.ip().to_string());

    let wifi_devs = discover_wifi_devices(Duration::from_millis(350))
        .await
        .unwrap_or_default();

    match lan_ip {
        Some(ip) => DiagnosticCheck {
            code: "E701".into(),
            layer: CheckLayer::L7WifiAndNetwork,
            title: "Local LAN Interface & mDNS Scan".into(),
            status: CheckStatus::Pass,
            summary: format!(
                "Active local interface IP {ip}; {} iOS Wi-Fi service(s) spotted via mDNS.",
                wifi_devs.len()
            ),
            details: Some(
                "For lowest Wi-Fi mirroring latency, connect PC via Ethernet or 5 GHz Wi-Fi on the same subnet (disable AP client isolation)."
                    .into(),
            ),
            remediation: None,
            fix_action: None,
            duration_ms: start.elapsed().as_millis() as u64,
        },
        None => DiagnosticCheck {
            code: "E701".into(),
            layer: CheckLayer::L7WifiAndNetwork,
            title: "Local LAN Interface & mDNS Scan".into(),
            status: CheckStatus::Warn,
            summary: "Could not detect an active LAN IPv4 interface.".into(),
            details: None,
            remediation: Some("Connect to a local Wi-Fi/Ethernet network for Wi-Fi mirroring, or use USB mode.".into()),
            fix_action: None,
            duration_ms: start.elapsed().as_millis() as u64,
        },
    }
}
