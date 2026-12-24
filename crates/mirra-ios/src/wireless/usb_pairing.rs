use super::discovery::probe_cached_wireless_endpoint;
use super::store::{
    default_host_name, forget_wireless_pairing, meta_file_path, pairing_file_path,
    wireless_store_dir,
};
use super::{is_idevice_pairing_revoked_err, WirelessPairingMeta, WirelessPairingStatus};
use crate::inspect::{inspect_usb_device, make_usbmuxd_provider};
use idevice::provider::IdeviceProvider;
use idevice::remote_pairing::{RemotePairingLockdownService, RpPairingFile};
use idevice::services::lockdown::LockdownClient;
use idevice::IdeviceService;
use mirra_core::{MirraError, Result};
use std::time::Duration;
use tracing::{debug, info, warn};

/// Ensures iOS `com.apple.mobile.wireless_lockdown` has `EnableWifiConnections = true` and
/// `EnableWifiDebugging = true` while connected over USB so `_remotepairing._tcp` and Wi-Fi
/// lockdown (TCP 62078) stay awake for instant USB -> Wi-Fi hot-swap.
pub(crate) async fn ensure_ios_wifi_lockdown_enabled(provider: &dyn IdeviceProvider) {
    let fut = async {
        let Ok(mut lc) = LockdownClient::connect(provider).await else {
            return;
        };
        let Ok(pf) = provider.get_pairing_file().await else {
            return;
        };
        if lc.start_session(&pf).await.is_ok() {
            let _ = lc
                .set_value(
                    "EnableWifiConnections",
                    plist::Value::Boolean(true),
                    Some("com.apple.mobile.wireless_lockdown"),
                )
                .await;
            let _ = lc
                .set_value(
                    "EnableWifiDebugging",
                    plist::Value::Boolean(true),
                    Some("com.apple.mobile.wireless_lockdown"),
                )
                .await;
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(2), fut).await;
}

/// Verifies a locally saved Wi-Fi `RpPairingFile` over an active USB connection without
/// triggering any iPhone pairing prompt (`attempt_pair_verify` + `validate_pairing` only).
///
/// - `Valid`: iPhone still trusts the saved key (and `_remotepairing._tcp` is woken up).
/// - `Revoked`: iPhone explicitly rejected the saved key (e.g. user unpaired Mac from iPhone);
///   stale local `.rppairing.plist` and `.meta.json` are automatically deleted so the UI immediately
///   offers fresh re-pairing.
/// - `Indeterminate`: USB/lockdown transient failure or locked screen; local files are preserved.
pub async fn verify_wireless_pairing_over_usb(
    usbmuxd_addr: &str,
    udid: &str,
    device_id: u32,
) -> WirelessPairingStatus {
    let dir = wireless_store_dir();
    let rp_path = pairing_file_path(&dir, udid);
    if !rp_path.exists() {
        return WirelessPairingStatus::Missing;
    }
    let Ok(mut rp_file) = RpPairingFile::read_from_file(&rp_path).await else {
        return WirelessPairingStatus::Missing;
    };
    let host_name = std::fs::read_to_string(meta_file_path(&dir, udid))
        .ok()
        .and_then(|s| serde_json::from_str::<WirelessPairingMeta>(&s).ok())
        .map(|m| m.host_name)
        .unwrap_or_else(default_host_name);

    let Ok(provider) = make_usbmuxd_provider(usbmuxd_addr, udid, device_id) else {
        return WirelessPairingStatus::Indeterminate;
    };

    let fut = async {
        ensure_ios_wifi_lockdown_enabled(provider.as_ref()).await;
        let Ok(rp_svc) = RemotePairingLockdownService::connect(provider.as_ref()).await else {
            return WirelessPairingStatus::Indeterminate;
        };
        let Ok(mut client) = rp_svc.into_client(&host_name) else {
            return WirelessPairingStatus::Indeterminate;
        };
        if let Err(e) = client.attempt_pair_verify().await {
            return if is_idevice_pairing_revoked_err(&e) {
                WirelessPairingStatus::Revoked
            } else {
                WirelessPairingStatus::Indeterminate
            };
        }
        match client.validate_pairing(&mut rp_file).await {
            Ok(()) => WirelessPairingStatus::Valid,
            Err(e) if is_idevice_pairing_revoked_err(&e) => WirelessPairingStatus::Revoked,
            Err(_) => WirelessPairingStatus::Indeterminate,
        }
    };

    match tokio::time::timeout(Duration::from_secs(4), fut).await {
        Ok(WirelessPairingStatus::Valid) => {
            info!(
                "Verified & woke iOS RemotePairing Wi-Fi listener over USB for {}",
                udid
            );
            WirelessPairingStatus::Valid
        }
        Ok(WirelessPairingStatus::Revoked) => {
            warn!(
                "iPhone revoked saved Wi-Fi RemotePairing record for {}; clearing stale local pairing files",
                udid
            );
            let _ = forget_wireless_pairing(udid);
            WirelessPairingStatus::Revoked
        }
        _ => {
            debug!("USB RemotePairing verification indeterminate for {udid}");
            WirelessPairingStatus::Indeterminate
        }
    }
}

/// Silently wakes iOS `remotepairingdeviced` over USB using an already-saved `RpPairingFile`
/// (`attempt_pair_verify` + `validate_pairing` only — NEVER invokes `pair()`, so it never shows
/// any Trust/Allow prompt on the iPhone). Automatically clears local pairing files if iPhone
/// explicitly reports the pairing was revoked.
pub async fn wake_ios_remote_pairing_over_usb(
    usbmuxd_addr: &str,
    udid: &str,
    device_id: u32,
) -> bool {
    matches!(
        verify_wireless_pairing_over_usb(usbmuxd_addr, udid, device_id).await,
        WirelessPairingStatus::Valid
    )
}

/// Performs one-time USB-assisted Wireless RemotePairing (`com.apple.dt.remotepairingdeviced.lockdown`)
/// with a connected iPhone and stores the Ed25519 + `alt_irk` pairing keys locally.
///
/// Once paired, the USB cable can be unplugged and Mirra will connect over Wi-Fi directly using
/// Apple's `_remotepairing._tcp` + TLS-PSK CDTunnel + RSD Zero-WDA pipeline!
pub async fn pair_wireless_over_usb(
    usbmuxd_addr: &str,
    udid: &str,
    device_id: u32,
) -> Result<WirelessPairingMeta> {
    let dir = wireless_store_dir();
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "wireless::mkdir".into(),
            message: e.to_string(),
        })?;

    // Inspect live device metadata over USB first
    let profile = inspect_usb_device(usbmuxd_addr, udid, device_id).await?;
    let host_name = default_host_name();
    let rp_path = pairing_file_path(&dir, udid);

    // Always clear any stale/revoked local pairing record and generate a brand-new Ed25519
    // identity so re-pairing after the user unpaired Mirra on the iPhone succeeds cleanly.
    if forget_wireless_pairing(udid).unwrap_or(false) {
        info!(
            "Cleared previous wireless pairing record for {} before fresh USB pairing",
            profile.device_name
        );
    }
    let mut rp_file = RpPairingFile::generate(&host_name);

    let provider = make_usbmuxd_provider(usbmuxd_addr, udid, device_id)?;
    ensure_ios_wifi_lockdown_enabled(provider.as_ref()).await;

    info!(
        "Starting fresh Wireless RemotePairing with {} (iOS {})... If iPhone prompts to Allow/Trust, tap Allow on the iPhone screen.",
        profile.device_name, profile.ios_version
    );

    let mut remotepairing_udid: Option<String> = None;
    let mut last_pair_err: Option<MirraError> = None;
    for attempt in 1..=2 {
        let rp_service = match RemotePairingLockdownService::connect(provider.as_ref()).await {
            Ok(svc) => svc,
            Err(e) => {
                last_pair_err = Some(MirraError::Protocol {
                    stage: "wireless::lockdown_connect".into(),
                    message: format!(
                        "Could not connect to com.apple.dt.remotepairingdeviced.lockdown: {e}"
                    ),
                });
                if attempt == 1 {
                    tokio::time::sleep(Duration::from_millis(350)).await;
                    continue;
                }
                break;
            }
        };

        let mut client = match rp_service.into_client(&host_name) {
            Ok(c) => c,
            Err(e) => {
                last_pair_err = Some(MirraError::Protocol {
                    stage: "wireless::into_client".into(),
                    message: e.to_string(),
                });
                break;
            }
        };

        // Attempt 1 runs standard `connect()` (handshake -> verify -> setupManualPairing).
        // Attempt 2 opens a fresh lockdown socket and goes directly from handshake into `pair()`
        // in case iOS closed the socket upon rejecting `verifyManualPairing` for a fresh keypair.
        let pair_res = if attempt == 1 {
            client
                .connect(&mut rp_file, || async { "000000".to_string() })
                .await
        } else {
            match client.attempt_pair_verify().await {
                Ok(_) => {
                    client
                        .pair(&mut rp_file, || async { "000000".to_string() })
                        .await
                }
                Err(e) => Err(e),
            }
        };

        match pair_res {
            Ok(()) => {
                remotepairing_udid = client
                    .paired_peer_device()
                    .ok()
                    .map(|p| p.remotepairing_udid.clone());
                last_pair_err = None;
                break;
            }
            Err(e) => {
                warn!(
                    "USB RemotePairing attempt {attempt}/2 failed for {}: {e}",
                    profile.device_name
                );
                last_pair_err = Some(MirraError::Protocol {
                    stage: "wireless::pair".into(),
                    message: format!("RemotePairing handshake failed: {e}"),
                });
                if attempt == 1 {
                    // Generate a fresh keypair and retry once on a clean lockdown socket in case
                    // `remotepairingdeviced` was still settling after a prior revocation.
                    rp_file = RpPairingFile::generate(&host_name);
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
            }
        }
    }

    if let Some(err) = last_pair_err {
        return Err(err);
    }

    rp_file
        .write_to_file(&rp_path)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "wireless::save_rppairing".into(),
            message: e.to_string(),
        })?;

    let mut meta = WirelessPairingMeta {
        udid: udid.to_string(),
        device_name: profile.device_name,
        model: profile.marketing_model,
        ios_version: profile.ios_version,
        host_name,
        remotepairing_udid,
        last_known_ip: None,
        last_known_port: None,
    };

    let meta_json = serde_json::to_string_pretty(&meta).map_err(|e| MirraError::Protocol {
        stage: "wireless::serialize_meta".into(),
        message: e.to_string(),
    })?;
    mirra_core::platform_paths::atomic_write_file(
        &meta_file_path(&dir, udid),
        meta_json.as_bytes(),
    )
    .map_err(|e| MirraError::Protocol {
        stage: "wireless::save_meta".into(),
        message: e.to_string(),
    })?;

    // Immediately pre-warm the fresh Wi-Fi mDNS endpoint cache so unplugging USB connects
    // on the very first attempt without stale IP/port residues.
    if let Some((ip, port)) =
        probe_cached_wireless_endpoint(udid, Duration::from_millis(1800)).await
    {
        meta.last_known_ip = Some(ip.to_string());
        meta.last_known_port = Some(port);
    }

    info!(
        "Wireless pairing saved to {} (alt_irk present: {}, cached_wifi={:?}:{:?})",
        rp_path.display(),
        rp_file.alt_irk.is_some(),
        meta.last_known_ip,
        meta.last_known_port
    );
    Ok(meta)
}
