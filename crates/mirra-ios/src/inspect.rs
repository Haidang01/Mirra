use idevice::provider::{IdeviceProvider, UsbmuxdProvider};
use idevice::services::amfi::AmfiClient;
use idevice::services::core_device_proxy::CoreDeviceProxy;
use idevice::services::installation_proxy::InstallationProxyClient;
use idevice::services::lockdown::LockdownClient;
use idevice::services::mobile_image_mounter::ImageMounter;
use idevice::services::rsd::RsdHandshake;
use idevice::usbmuxd::UsbmuxdAddr;
use idevice::IdeviceService;
use mirra_core::{MirraError, Result};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::Arc;
use tracing::{debug, warn};

/// Rich live profile queried directly from a paired iPhone over `usbmuxd` + `lockdownd` +
/// `amfi` + `installation_proxy` + `mobile_image_mounter` + `CoreDeviceProxy`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveDeviceProfile {
    pub udid: String,
    pub device_id: u32,
    pub device_name: String,
    pub product_type: String,
    pub marketing_model: String,
    pub ios_version: String,
    pub build_version: Option<String>,
    pub wifi_mac: Option<String>,
    pub battery_percent: Option<u8>,
    pub developer_mode_enabled: Option<bool>,
    pub ddi_mounted: bool,
    pub mounted_images_count: usize,
    pub installed_wda_bundles: Vec<String>,
    pub user_apps_count: usize,
    pub coredevice_tunnel_ok: bool,
    pub coredevice_has_display_stream: bool,
    pub coredevice_has_hid: bool,
    pub rsd_service_count: usize,
}

pub fn make_usbmuxd_provider(
    usbmuxd_addr: &str,
    udid: &str,
    device_id: u32,
) -> Result<Arc<UsbmuxdProvider>> {
    let sock: SocketAddr = usbmuxd_addr.parse().map_err(|e| MirraError::Protocol {
        stage: "usbmuxd::addr".into(),
        message: format!("invalid usbmuxd socket address '{usbmuxd_addr}': {e}"),
    })?;

    Ok(Arc::new(UsbmuxdProvider {
        addr: UsbmuxdAddr::TcpSocket(sock),
        tag: 1,
        udid: udid.to_string(),
        device_id,
        label: "mirra".to_string(),
    }))
}

/// Queries live metadata, Developer Mode, DDI status, installed WDA runners, and iOS 17+
/// CoreDevice/RSD capabilities from a connected USB iPhone.
pub async fn inspect_usb_device(
    usbmuxd_addr: &str,
    udid: &str,
    device_id: u32,
) -> Result<LiveDeviceProfile> {
    let provider = make_usbmuxd_provider(usbmuxd_addr, udid, device_id)?;
    let pairing_file = provider
        .get_pairing_file()
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "lockdown::pair_record".into(),
            message: format!("failed reading pairing record: {e}"),
        })?;

    let mut lockdown = LockdownClient::connect(provider.as_ref())
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "lockdown::connect".into(),
            message: e.to_string(),
        })?;
    lockdown
        .start_session(&pairing_file)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "lockdown::start_session".into(),
            message: e.to_string(),
        })?;

    let device_name = lockdown
        .get_value(Some("DeviceName"), None)
        .await
        .ok()
        .and_then(|v| v.as_string().map(ToOwned::to_owned))
        .unwrap_or_else(|| format!("iPhone ({})", &udid[..udid.len().min(8)]));

    let product_type = lockdown
        .get_value(Some("ProductType"), None)
        .await
        .ok()
        .and_then(|v| v.as_string().map(ToOwned::to_owned))
        .unwrap_or_else(|| "Unknown".to_string());

    let ios_version = lockdown
        .get_value(Some("ProductVersion"), None)
        .await
        .ok()
        .and_then(|v| v.as_string().map(ToOwned::to_owned))
        .unwrap_or_else(|| "Unknown".to_string());

    let build_version = lockdown
        .get_value(Some("BuildVersion"), None)
        .await
        .ok()
        .and_then(|v| v.as_string().map(ToOwned::to_owned));

    let wifi_mac = lockdown
        .get_value(Some("WiFiAddress"), None)
        .await
        .ok()
        .and_then(|v| v.as_string().map(ToOwned::to_owned));

    let battery_percent = lockdown
        .get_value(
            Some("BatteryCurrentCapacity"),
            Some("com.apple.mobile.battery"),
        )
        .await
        .ok()
        .and_then(|v| v.as_unsigned_integer())
        .map(|v| v.min(100) as u8);

    // Query real Developer Mode status via AMFI (iOS 16+)
    let developer_mode_enabled = match AmfiClient::connect(provider.as_ref()).await {
        Ok(mut amfi) => match amfi.get_developer_mode_status().await {
            Ok(enabled) => Some(enabled),
            Err(e) => {
                debug!("AMFI developer mode query failed: {e}");
                None
            }
        },
        Err(e) => {
            debug!("AMFI connect failed: {e}");
            None
        }
    };

    // Query mounted Developer Disk Images (DDI)
    let (ddi_mounted, mounted_images_count) = match ImageMounter::connect(provider.as_ref()).await {
        Ok(mut mounter) => match mounter.copy_devices().await {
            Ok(list) => (!list.is_empty(), list.len()),
            Err(e) => {
                debug!("ImageMounter copy_devices failed: {e}");
                (false, 0)
            }
        },
        Err(e) => {
            debug!("ImageMounter connect failed: {e}");
            (false, 0)
        }
    };

    // Query installed user apps & detect WDA / XCTest runner bundles
    let (installed_wda_bundles, user_apps_count) =
        match InstallationProxyClient::connect(provider.as_ref()).await {
            Ok(mut proxy) => match proxy.get_apps(Some("User"), None).await {
                Ok(apps) => {
                    let count = apps.len();
                    let mut wda_list: Vec<String> = apps
                        .iter()
                        .filter_map(|(bundle_id, val)| {
                            let lower = bundle_id.to_ascii_lowercase();
                            let exec_is_runner = val
                                .as_dictionary()
                                .and_then(|d| d.get("CFBundleExecutable"))
                                .and_then(|v| v.as_string())
                                .map(|s| s.ends_with("-Runner"))
                                .unwrap_or(false);
                            if lower.contains("webdriveragent")
                                || lower.contains("wda")
                                || lower.ends_with(".xctrunner")
                                || exec_is_runner
                            {
                                Some(bundle_id.clone())
                            } else {
                                None
                            }
                        })
                        .collect();
                    wda_list.sort();
                    (wda_list, count)
                }
                Err(e) => {
                    warn!("installation_proxy get_apps failed: {e}");
                    (Vec::new(), 0)
                }
            },
            Err(e) => {
                warn!("installation_proxy connect failed: {e}");
                (Vec::new(), 0)
            }
        };

    // Probe iOS 17+ CoreDeviceProxy userspace tunnel + RSD services (zero Admin/WinTun!)
    let (
        coredevice_tunnel_ok,
        coredevice_has_display_stream,
        coredevice_has_hid,
        rsd_service_count,
        cryptex_ddi_installed,
    ) = probe_coredevice_rsd(provider.as_ref()).await;

    let ddi_mounted = ddi_mounted || cryptex_ddi_installed;
    let mounted_images_count = if cryptex_ddi_installed && mounted_images_count == 0 {
        1
    } else {
        mounted_images_count
    };

    let marketing_model = friendly_model_name(&product_type).to_string();

    Ok(LiveDeviceProfile {
        udid: udid.to_string(),
        device_id,
        device_name,
        product_type,
        marketing_model,
        ios_version,
        build_version,
        wifi_mac,
        battery_percent,
        developer_mode_enabled,
        ddi_mounted,
        mounted_images_count,
        installed_wda_bundles,
        user_apps_count,
        coredevice_tunnel_ok,
        coredevice_has_display_stream,
        coredevice_has_hid,
        rsd_service_count,
    })
}

async fn probe_coredevice_rsd(provider: &dyn IdeviceProvider) -> (bool, bool, bool, usize, bool) {
    let Ok(cdp) = CoreDeviceProxy::connect(provider).await else {
        return (false, false, false, 0, false);
    };
    let rsd_port = cdp.tunnel_info().server_rsd_port;
    let Ok(adapter) = cdp.create_software_tunnel() else {
        return (false, false, false, 0, false);
    };
    let mut handle = adapter.to_async_handle();
    let Ok(stream) = handle.connect(rsd_port).await else {
        return (true, false, false, 0, false);
    };
    match RsdHandshake::new(stream).await {
        Ok(mut handshake) => {
            let count = handshake.services.len();
            let has_display = handshake
                .services
                .contains_key("com.apple.coredevice.displayservice");
            let has_hid = handshake
                .services
                .keys()
                .any(|k| k.contains("uhid") || k.contains("hid"));

            let cryptex_ddi = if has_display || has_hid {
                true
            } else if handshake
                .services
                .contains_key("com.apple.security.cryptexd.remote")
            {
                use idevice::services::cryptexd::CryptexdClient;
                use idevice::RsdService;
                let fut = async {
                    if let Ok(client) =
                        CryptexdClient::connect_rsd(&mut handle, &mut handshake).await
                    {
                        client
                            .copy_installed()
                            .await
                            .map(|list| {
                                list.iter().any(|c| {
                                    c.identifier.to_ascii_lowercase().contains("developer")
                                })
                            })
                            .unwrap_or(false)
                    } else {
                        false
                    }
                };
                tokio::time::timeout(std::time::Duration::from_secs(2), fut)
                    .await
                    .unwrap_or(false)
            } else {
                false
            };

            (true, has_display, has_hid, count, cryptex_ddi)
        }
        Err(e) => {
            debug!("RSD handshake failed: {e}");
            (true, false, false, 0, false)
        }
    }
}

pub fn friendly_model_name(product_type: &str) -> &str {
    match product_type {
        "iPhone14,2" => "iPhone 13 Pro",
        "iPhone14,3" => "iPhone 13 Pro Max",
        "iPhone14,4" => "iPhone 13 mini",
        "iPhone14,5" => "iPhone 13",
        "iPhone14,6" => "iPhone SE (3rd gen)",
        "iPhone14,7" => "iPhone 14",
        "iPhone14,8" => "iPhone 14 Plus",
        "iPhone15,2" => "iPhone 14 Pro",
        "iPhone15,3" => "iPhone 14 Pro Max",
        "iPhone15,4" => "iPhone 15",
        "iPhone15,5" => "iPhone 15 Plus",
        "iPhone16,1" => "iPhone 15 Pro",
        "iPhone16,2" => "iPhone 15 Pro Max",
        "iPhone17,1" => "iPhone 16 Pro",
        "iPhone17,2" => "iPhone 16 Pro Max",
        "iPhone17,3" => "iPhone 16",
        "iPhone17,4" => "iPhone 16 Plus",
        "iPhone17,5" => "iPhone 16e",
        "iPhone18,1" => "iPhone 17 Pro",
        "iPhone18,2" => "iPhone 17 Pro Max",
        "iPhone18,3" => "iPhone 17",
        "iPhone18,4" => "iPhone 17 Air",
        other => other,
    }
}

/// Calls Apple's `com.apple.amfi.lockdown` service over USB to reveal the hidden
/// `Settings -> Privacy & Security -> Developer Mode` toggle on brand-new iPhones.
pub async fn reveal_developer_mode_ui(
    usbmuxd_addr: &str,
    udid: &str,
    device_id: u32,
) -> Result<()> {
    let provider = make_usbmuxd_provider(usbmuxd_addr, udid, device_id)?;
    let mut amfi =
        AmfiClient::connect(provider.as_ref())
            .await
            .map_err(|e| MirraError::Protocol {
                stage: "amfi::connect".into(),
                message: e.to_string(),
            })?;
    amfi.reveal_developer_mode_option_in_ui()
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "amfi::reveal_developer_mode".into(),
            message: e.to_string(),
        })?;
    Ok(())
}
