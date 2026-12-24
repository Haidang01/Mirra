use crate::inspect::make_usbmuxd_provider;
use idevice::services::dvt::xctest::{TestConfig, WdaBridgedRunHandle, XCUITestService};
use idevice::services::installation_proxy::InstallationProxyClient;
use idevice::IdeviceService;
use mirra_core::{MirraError, Result};
use std::time::Duration;
use tracing::info;

/// Live auto-launched WebDriverAgent session running over iOS 11–16 (lockdown) or
/// iOS 17–26+ (CoreDeviceProxy userspace tunnel + RSD), with local HTTP/MJPEG bridge ports.
pub struct LaunchedWdaSession {
    pub bundle_id: String,
    pub wda_url: String,
    pub mjpeg_url: String,
    handle: Option<WdaBridgedRunHandle>,
}

impl LaunchedWdaSession {
    pub fn shutdown(mut self) {
        if let Some(h) = self.handle.take() {
            h.abort();
        }
    }
}

impl Drop for LaunchedWdaSession {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            h.abort();
        }
    }
}

/// Automatically detects an installed WDA runner bundle (or uses `bundle_id_override`),
/// launches it via `XCUITestService` (handling CoreDeviceProxy RSD on iOS 17+ automatically),
/// waits for WDA `/status` readiness, and exposes localhost HTTP + MJPEG URLs.
pub async fn launch_wda_session(
    usbmuxd_addr: &str,
    udid: &str,
    device_id: u32,
    bundle_id_override: Option<&str>,
    readiness_timeout: Duration,
) -> Result<LaunchedWdaSession> {
    let provider = make_usbmuxd_provider(usbmuxd_addr, udid, device_id)?;
    let mut install_proxy = InstallationProxyClient::connect(provider.as_ref())
        .await
        .map_err(|e| MirraError::Wda(format!("installation_proxy connect failed: {e}")))?;

    let bundle_id = if let Some(b) = bundle_id_override {
        b.to_string()
    } else {
        let apps = install_proxy
            .get_apps(Some("User"), None)
            .await
            .map_err(|e| MirraError::Wda(format!("failed listing apps: {e}")))?;

        apps.iter()
            .find_map(|(id, val)| {
                let lower = id.to_ascii_lowercase();
                let is_runner = val
                    .as_dictionary()
                    .and_then(|d| d.get("CFBundleExecutable"))
                    .and_then(|v| v.as_string())
                    .map(|s| s.ends_with("-Runner"))
                    .unwrap_or(false);
                if (lower.contains("webdriveragent") || lower.contains("wda") || lower.ends_with(".xctrunner"))
                    && is_runner
                {
                    Some(id.clone())
                } else {
                    None
                }
            })
            .ok_or_else(|| {
                MirraError::Wda(
                    "No signed WebDriverAgentRunner (.xctrunner) found on iPhone. Sideload WebDriverAgent.ipa via Sideloadly/AltStore/SideStore first."
                        .into(),
                )
            })?
    };

    info!(
        "Auto-launching WDA runner bundle '{}' via XCUITestService...",
        bundle_id
    );
    let cfg = TestConfig::from_installation_proxy(&mut install_proxy, &bundle_id, None)
        .await
        .map_err(|e| MirraError::Wda(format!("TestConfig build failed for '{bundle_id}': {e}")))?;

    let service = XCUITestService::new(provider);
    let handle = service
        .run_until_wda_ready_with_bridge(cfg, readiness_timeout)
        .await
        .map_err(|e| MirraError::Wda(format!("XCUITestService failed launching WDA: {e}")))?;

    let wda_url = handle.wda_url().to_string();
    let mjpeg_url = format!("{}/", handle.mjpeg_url().trim_end_matches('/'));
    info!("WDA ready! Localhost bridge -> WDA: {wda_url}, MJPEG: {mjpeg_url}");

    Ok(LaunchedWdaSession {
        bundle_id,
        wda_url,
        mjpeg_url,
        handle: Some(handle),
    })
}
