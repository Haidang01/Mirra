use crate::inspect::make_usbmuxd_provider;
use idevice::provider::IdeviceProvider;
use idevice::services::core_device_proxy::CoreDeviceProxy;
use idevice::services::cryptexd::{Cryptex1Assets, CryptexInstallRequest, CryptexdClient};
use idevice::services::lockdown::LockdownClient;
use idevice::services::mobile_image_mounter::ImageMounter;
use idevice::services::rsd::RsdHandshake;
use idevice::tss::{select_cryptex_build_identity, TSSRequest};
use idevice::{IdeviceService, RsdService};
use mirra_core::{MirraError, Result};
use std::path::{Path, PathBuf};
use tracing::{info, warn};

#[derive(Debug, Clone)]
pub struct DdiMountOutcome {
    pub already_mounted: bool,
    pub method: String,
    pub cache_dir: PathBuf,
}

/// Maximum permitted size of any single DDI file (128 MiB).
const MAX_DDI_ASSET_BYTES: usize = 128 * 1024 * 1024;

fn ddi_cache_root() -> PathBuf {
    mirra_core::platform_paths::app_data_dir().join("ddi")
}

/// Reads one Developer Disk Image file. Mirra does not download Apple's image: the user points
/// `MIRRA_DDI_LOCAL_DIR` at their own copy, for example the one that comes with Xcode.
async fn read_ddi_file(cached: &Path) -> Result<Vec<u8>> {
    let name = cached.file_name().unwrap_or_default();
    let own_copy = std::env::var_os("MIRRA_DDI_LOCAL_DIR")
        .filter(|dir| !dir.is_empty())
        .map(|dir| PathBuf::from(dir).join(name));
    for path in own_copy.iter().map(PathBuf::as_path).chain([cached]) {
        if let Ok(bytes) = tokio::fs::read(path).await {
            if !bytes.is_empty() && bytes.len() <= MAX_DDI_ASSET_BYTES {
                info!("Using DDI file {}", path.display());
                return Ok(bytes);
            }
        }
    }
    Err(MirraError::Protocol {
        stage: "ddi::missing".into(),
        message: format!(
            "Developer Disk Image file {} not found. Set MIRRA_DDI_LOCAL_DIR to a folder with your own copy.",
            name.to_string_lossy()
        ),
    })
}

/// Takes the user's own copy, personalizes via Apple TSS, and mounts the
/// Developer Disk Image (DDI) for iOS 17–27+ (supporting both Cryptex1 and Personalized DDI).
pub async fn mount_ddi_auto(
    usbmuxd_addr: &str,
    udid: &str,
    device_id: u32,
) -> Result<DdiMountOutcome> {
    let provider = make_usbmuxd_provider(usbmuxd_addr, udid, device_id)?;
    let pairing_file = provider
        .get_pairing_file()
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::pair".into(),
            message: e.to_string(),
        })?;

    let mut lockdown = LockdownClient::connect(provider.as_ref())
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::lockdown".into(),
            message: e.to_string(),
        })?;
    lockdown
        .start_session(&pairing_file)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::lockdown_session".into(),
            message: e.to_string(),
        })?;

    let ecid = lockdown
        .get_value(Some("UniqueChipID"), None)
        .await
        .ok()
        .and_then(|v| v.as_unsigned_integer())
        .ok_or_else(|| MirraError::Protocol {
            stage: "ddi::ecid".into(),
            message: "Could not read UniqueChipID (ECID) from iPhone".into(),
        })?;

    let ios_ver = lockdown
        .get_value(Some("ProductVersion"), None)
        .await
        .ok()
        .and_then(|v| v.as_string().map(ToOwned::to_owned))
        .unwrap_or_else(|| "17.0".to_string());
    let ios_major: u32 = ios_ver
        .split('.')
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(17);

    let cache_root = ddi_cache_root();

    // Check if already mounted via ImageMounter
    if let Ok(mut mounter) = ImageMounter::connect(provider.as_ref()).await {
        if let Ok(list) = mounter.copy_devices().await {
            if !list.is_empty() {
                return Ok(DdiMountOutcome {
                    already_mounted: true,
                    method: "Personalized (already mounted)".into(),
                    cache_dir: cache_root,
                });
            }
        }
    }

    // On iOS 26+ try Cryptex1 DDI over CoreDevice RSD first if cryptexd is advertised
    if ios_major >= 26 {
        match try_mount_cryptex1_ddi(provider.as_ref(), &cache_root, ios_major).await {
            Ok(outcome) => return Ok(outcome),
            Err(e) => {
                warn!("Cryptex1 DDI attempt did not succeed ({e}); falling back to Personalized ImageMounter");
            }
        }
    }

    // Standard iOS 17+ Personalized DDI via ImageMounter + Apple TSS (keyed by iOS major)
    let dir = cache_root.join(format!("personalized-ios{ios_major}"));
    let build_manifest = read_ddi_file(&dir.join("BuildManifest.plist")).await?;
    let trust_cache = read_ddi_file(&dir.join("Image.dmg.trustcache")).await?;
    let image = read_ddi_file(&dir.join("Image.dmg")).await?;

    info!("Signing Personalized DDI with Apple TSS and uploading to iPhone ({ios_ver})...");
    let mut mounter = ImageMounter::connect(provider.as_ref())
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::mounter_connect".into(),
            message: e.to_string(),
        })?;

    mounter
        .mount_personalized(
            provider.as_ref(),
            image,
            trust_cache,
            &build_manifest,
            None,
            ecid,
        )
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::mount_personalized".into(),
            message: e.to_string(),
        })?;

    Ok(DdiMountOutcome {
        already_mounted: false,
        method: "Personalized DDI (ImageMounter + Apple TSS)".into(),
        cache_dir: dir,
    })
}

async fn try_mount_cryptex1_ddi(
    provider: &dyn IdeviceProvider,
    cache_root: &Path,
    ios_major: u32,
) -> Result<DdiMountOutcome> {
    let cdp = CoreDeviceProxy::connect(provider)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::cdp".into(),
            message: e.to_string(),
        })?;
    let rsd_port = cdp.tunnel_info().server_rsd_port;
    let mut handle = cdp
        .create_software_tunnel()
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::tunnel".into(),
            message: e.to_string(),
        })?
        .to_async_handle();
    let stream = handle
        .connect(rsd_port)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::rsd_connect".into(),
            message: e.to_string(),
        })?;
    let mut handshake = RsdHandshake::new(stream)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::rsd_handshake".into(),
            message: e.to_string(),
        })?;

    if !handshake
        .services
        .contains_key("com.apple.security.cryptexd.remote")
    {
        return Err(MirraError::Protocol {
            stage: "ddi::cryptexd".into(),
            message: "cryptexd.remote not advertised by RSD".into(),
        });
    }

    // Check if DDI cryptex is already installed
    if let Ok(client) = CryptexdClient::connect_rsd(&mut handle, &mut handshake).await {
        if let Ok(installed) = client.copy_installed().await {
            if installed
                .iter()
                .any(|c| c.identifier.to_ascii_lowercase().contains("developer"))
            {
                return Ok(DdiMountOutcome {
                    already_mounted: true,
                    method: "Cryptex1 DDI (already installed)".into(),
                    cache_dir: cache_root.join("cryptex"),
                });
            }
        }
    }

    let dir = cache_root.join(format!("cryptex-ios{ios_major}"));
    let manifest_bytes = read_ddi_file(&dir.join("BuildManifest.plist")).await?;
    let trustcache = read_ddi_file(&dir.join("Image.dmg.trustcache")).await?;
    let info_bytes = read_ddi_file(&dir.join("Image.dmg.cryptex_info")).await?;
    let root_hash = read_ddi_file(&dir.join("Image.dmg.root_hash")).await?;
    let image = read_ddi_file(&dir.join("Image.dmg")).await?;

    let manifest_dict: plist::Dictionary =
        plist::from_bytes(&manifest_bytes).map_err(|e| MirraError::Protocol {
            stage: "ddi::cryptex_manifest".into(),
            message: e.to_string(),
        })?;
    let build_identity = select_cryptex_build_identity(&manifest_dict)
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::cryptex_identity".into(),
            message: e.to_string(),
        })?
        .clone();

    let assets =
        Cryptex1Assets::from_parts(image, trustcache, info_bytes, root_hash, build_identity);
    let nonce_domain = assets.nonce_domain().map_err(|e| MirraError::Protocol {
        stage: "ddi::cryptex_nonce_domain".into(),
        message: e.to_string(),
    })?;
    let cryptex_props = assets
        .cryptex1_properties()
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::cryptex_props".into(),
            message: e.to_string(),
        })?;

    // Each CryptexdClient routine consumes the connection
    let chip_instance = CryptexdClient::connect_rsd(&mut handle, &mut handshake)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::cryptex_id_conn".into(),
            message: e.to_string(),
        })?
        .read_personalization_identifiers()
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::cryptex_id".into(),
            message: e.to_string(),
        })?;

    let nonce = CryptexdClient::connect_rsd(&mut handle, &mut handshake)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::cryptex_nonce_conn".into(),
            message: e.to_string(),
        })?
        .cryptex_nonce(nonce_domain)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::cryptex_nonce".into(),
            message: e.to_string(),
        })?;

    info!("Requesting Cryptex1 DDI ticket from Apple TSS...");
    let mut tss = TSSRequest::new();
    tss.add_cryptex1_tags(&assets.build_identity, &chip_instance, &nonce)
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::cryptex_tss_tags".into(),
            message: e.to_string(),
        })?;
    let tss_resp = tss.send().await.map_err(|e| MirraError::Protocol {
        stage: "ddi::cryptex_tss_send".into(),
        message: e.to_string(),
    })?;
    let im4m = tss_resp
        .as_dictionary()
        .and_then(|d| d.get("Cryptex1,Ticket"))
        .and_then(|v| v.as_data())
        .map(|d| d.to_vec())
        .ok_or_else(|| MirraError::Protocol {
            stage: "ddi::cryptex_ticket".into(),
            message: "missing Cryptex1,Ticket in Apple TSS response".into(),
        })?;

    info!("Installing Cryptex1 DDI on iPhone over CoreDevice RSD...");
    let req = CryptexInstallRequest::new(
        assets.image,
        assets.trustcache,
        im4m,
        assets.info,
        assets.volumehash,
        cryptex_props,
    );
    CryptexdClient::connect_rsd(&mut handle, &mut handshake)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::cryptex_install_conn".into(),
            message: e.to_string(),
        })?
        .install(req)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "ddi::cryptex_install".into(),
            message: e.to_string(),
        })?;

    Ok(DdiMountOutcome {
        already_mounted: false,
        method: "Cryptex1 DDI (cryptexd + Apple TSS)".into(),
        cache_dir: dir,
    })
}
