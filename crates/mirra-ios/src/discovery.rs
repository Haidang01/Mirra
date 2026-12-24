use crate::usbmuxd::UsbmuxdClient;
use mdns_sd::{ServiceDaemon, ServiceEvent};
use mirra_core::{ConnectionType, DeviceInfo, DeviceState, Result};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const APPLE_MOBDEV_MDNS: &str = "_apple-mobdev2._tcp.local.";

/// Discovers iOS devices on the local Wi-Fi network via mDNS (`_apple-mobdev2._tcp.local.`).
pub async fn discover_wifi_devices(scan_duration: Duration) -> Result<Vec<DeviceInfo>> {
    tokio::task::spawn_blocking(move || {
        let mut found: HashMap<String, DeviceInfo> = HashMap::new();
        let Ok(daemon) = ServiceDaemon::new() else {
            return Ok(Vec::new());
        };
        let Ok(receiver) = daemon.browse(APPLE_MOBDEV_MDNS) else {
            let _ = daemon.shutdown();
            return Ok(Vec::new());
        };

        let deadline = Instant::now() + scan_duration;
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match receiver.recv_timeout(remaining.min(Duration::from_millis(120))) {
                Ok(ServiceEvent::ServiceResolved(info)) => {
                    let ip = info
                        .get_addresses()
                        .iter()
                        .find(|a| a.is_ipv4())
                        .or_else(|| info.get_addresses().iter().next())
                        .map(|a| a.to_string());

                    let fullname = info.get_fullname().to_string();
                    let label = fullname
                        .split('.')
                        .next()
                        .unwrap_or("iPhone-WiFi")
                        .to_string();

                    let key = ip.clone().unwrap_or_else(|| label.clone());
                    found.insert(
                        key,
                        DeviceInfo {
                            udid: label.clone(),
                            device_id: None,
                            name: format!("iPhone Wi-Fi ({label})"),
                            product_type: None,
                            ios_version: None,
                            connection: ConnectionType::Wifi,
                            ip_address: ip,
                            state: DeviceState::Discovered,
                        },
                    );
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }

        let _ = daemon.shutdown();
        Ok(found.into_values().collect())
    })
    .await
    .map_err(|e| mirra_core::MirraError::Other(e.to_string()))?
}

/// Discovers both USB/Network devices via `usbmuxd` and LAN Wi-Fi devices via mDNS.
pub async fn discover_all_devices(usbmuxd_addr: &str, wifi_scan: Duration) -> Vec<DeviceInfo> {
    let mut devices = Vec::new();
    let client = UsbmuxdClient::new(usbmuxd_addr);

    if let Ok(mux_devices) = client.list_devices().await {
        for dev in mux_devices {
            let paired = client.has_pair_record(&dev.udid).await.unwrap_or(false);
            let mut info = dev.clone().into_device_info(paired);
            if paired && dev.connection_type == ConnectionType::Usb {
                if let Ok(profile) =
                    crate::inspect::inspect_usb_device(usbmuxd_addr, &dev.udid, dev.device_id).await
                {
                    info.name = profile.device_name;
                    info.product_type = Some(profile.marketing_model);
                    info.ios_version = Some(profile.ios_version);
                    if profile.developer_mode_enabled == Some(false) {
                        info.state = DeviceState::NeedsDeveloperMode;
                    } else if !profile.installed_wda_bundles.is_empty() {
                        info.state = DeviceState::Ready;
                    }
                }
            }
            devices.push(info);
        }
    }

    // 2. Wireless Zero-WDA CoreDevices (`_remotepairing._tcp.local.`)
    let rp_devs = crate::wireless::discover_wireless_coredevices(wifi_scan).await;
    for rp in rp_devs {
        let ip_str = rp.ip.to_string();
        if let Some(meta) = rp.matched_meta {
            devices.push(DeviceInfo {
                udid: meta.udid,
                device_id: None,
                name: format!("{} [Wi-Fi]", meta.device_name),
                product_type: Some(meta.model),
                ios_version: Some(meta.ios_version),
                connection: ConnectionType::Wifi,
                ip_address: Some(ip_str),
                state: DeviceState::Ready,
            });
        } else {
            devices.push(DeviceInfo {
                udid: rp.instance_name.clone(),
                device_id: None,
                name: format!("iPhone Wi-Fi ({})", rp.instance_name),
                product_type: None,
                ios_version: None,
                connection: ConnectionType::Wifi,
                ip_address: Some(ip_str),
                state: DeviceState::Discovered,
            });
        }
    }

    // 3. Legacy Wi-Fi mDNS (`_apple-mobdev2._tcp.local.`) — deduplicated by IP
    if let Ok(wifi_devs) = discover_wifi_devices(wifi_scan).await {
        for wdev in wifi_devs {
            let duplicate = devices.iter().any(|existing| {
                existing.ip_address.is_some() && existing.ip_address == wdev.ip_address
            });
            if !duplicate {
                devices.push(wdev);
            }
        }
    }

    devices
}
