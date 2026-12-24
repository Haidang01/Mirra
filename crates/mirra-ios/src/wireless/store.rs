use super::WirelessPairingMeta;
use idevice::remote_pairing::RpPairingFile;
use mirra_core::Result;
use std::path::{Path, PathBuf};

/// Returns `%LOCALAPPDATA%\Mirra\wireless` (CWD-independent via `platform_paths`).
pub fn wireless_store_dir() -> PathBuf {
    mirra_core::platform_paths::app_data_dir().join("wireless")
}

/// Explicitly revokes and removes locally stored wireless RemotePairing keys and metadata for `udid`.
pub fn forget_wireless_pairing(udid: &str) -> Result<bool> {
    let dir = wireless_store_dir();
    let rp_path = pairing_file_path(&dir, udid);
    let meta_path = meta_file_path(&dir, udid);
    let mut removed = false;
    if rp_path.exists() {
        std::fs::remove_file(&rp_path)?;
        removed = true;
    }
    if meta_path.exists() {
        std::fs::remove_file(&meta_path)?;
        removed = true;
    }
    Ok(removed)
}

pub(super) fn default_host_name() -> String {
    let comp = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "Windows".to_string());
    format!("Mirra-{comp}")
}

pub(super) fn pairing_file_path(dir: &Path, udid: &str) -> PathBuf {
    dir.join(format!("{udid}.rppairing.plist"))
}

pub(super) fn meta_file_path(dir: &Path, udid: &str) -> PathBuf {
    dir.join(format!("{udid}.meta.json"))
}

/// Loads all saved wireless pairing records (`(RpPairingFile, WirelessPairingMeta)`) from disk.
pub async fn load_saved_wireless_pairings() -> Vec<(RpPairingFile, WirelessPairingMeta)> {
    let dir = wireless_store_dir();
    let Ok(mut rd) = tokio::fs::read_dir(&dir).await else {
        return Vec::new();
    };
    let mut out = Vec::new();
    while let Ok(Some(entry)) = rd.next_entry().await {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(meta_str) = tokio::fs::read_to_string(&path).await else {
            continue;
        };
        let Ok(meta) = serde_json::from_str::<WirelessPairingMeta>(&meta_str) else {
            continue;
        };
        let rp_path = pairing_file_path(&dir, &meta.udid);
        if let Ok(rp) = RpPairingFile::read_from_file(&rp_path).await {
            out.push((rp, meta));
        }
    }
    out
}

/// Lists saved wireless pairing metadata synchronously (for CLI/TUI summaries).
pub fn list_saved_wireless_meta() -> Vec<WirelessPairingMeta> {
    let dir = wireless_store_dir();
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("json") {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Ok(meta) = serde_json::from_str::<WirelessPairingMeta>(&raw) {
                    out.push(meta);
                }
            }
        }
    }
    out
}

pub(super) fn persist_wireless_meta(meta: &WirelessPairingMeta) {
    let dir = wireless_store_dir();
    if let Ok(json) = serde_json::to_string_pretty(meta) {
        let _ = mirra_core::platform_paths::atomic_write_file(
            &meta_file_path(&dir, &meta.udid),
            json.as_bytes(),
        );
    }
}
