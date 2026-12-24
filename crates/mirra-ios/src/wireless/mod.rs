mod discovery;
mod store;
pub(crate) mod tunnel;
mod usb_pairing;

pub use discovery::{discover_wireless_coredevices, probe_cached_wireless_endpoint};
pub use store::{
    forget_wireless_pairing, list_saved_wireless_meta, load_saved_wireless_pairings,
    wireless_store_dir,
};
pub use tunnel::{
    open_direct_wifi_lockdown_link, open_wireless_rsd_tunnel,
    start_wireless_coredevice_mirror_session, DirectWifiLockdownLink, DirectWifiTcpProvider,
    WirelessRsdTunnel,
};
pub(crate) use usb_pairing::ensure_ios_wifi_lockdown_enabled;
pub use usb_pairing::{
    pair_wireless_over_usb, verify_wireless_pairing_over_usb, wake_ios_remote_pairing_over_usb,
};

use crate::coredevice_stream::CoreDeviceMirrorSession;
use idevice::remote_pairing::errors::RemotePairingError;
use idevice::IdeviceError;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

pub const REMOTE_PAIRING_MDNS_TYPE: &str = "_remotepairing._tcp.local.";
pub const WIFI_PAIRING_REVOKED_MARKER: &str = "[WIFI_PAIRING_REVOKED]";

/// Result of verifying a locally saved Wi-Fi RemotePairing record against a USB-connected iPhone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WirelessPairingStatus {
    /// iPhone cryptographically verified the saved pairing key (and woke `_remotepairing._tcp`).
    Valid,
    /// iPhone explicitly rejected the saved pairing key (unpaired from iPhone); local stale files were cleared.
    Revoked,
    /// Could not confirm right now (iPhone locked, busy, or transient timeout); local files preserved.
    Indeterminate,
    /// No local Wi-Fi pairing record exists for this UDID.
    Missing,
}

pub(super) fn is_idevice_pairing_revoked_err(err: &IdeviceError) -> bool {
    if matches!(
        err,
        IdeviceError::RemotePairing(
            RemotePairingError::PairVerifyFailed | RemotePairingError::PairingRejected(_)
        )
    ) {
        return true;
    }
    let s = err.to_string().to_ascii_lowercase();
    s.contains("pairverifyfailed")
        || s.contains("pair verify failed")
        || s.contains("pairingrejected")
        || s.contains("pairing rejected")
}

/// Returns `true` if an error string indicates the iPhone cryptographically rejected/revoked
/// the saved Wi-Fi RemotePairing key (so retrying Wi-Fi without re-pairing via USB is futile).
pub fn is_wifi_pairing_revoked_error(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("wifi_pairing_revoked")
        || lower.contains("pairverifyfailed")
        || lower.contains("pair verify failed")
        || lower.contains("pairingrejected")
        || lower.contains("pairing rejected")
        || lower.contains("pair verification rejected")
}

/// Saved metadata for a wirelessly paired CoreDevice iPhone.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WirelessPairingMeta {
    pub udid: String,
    pub device_name: String,
    pub model: String,
    pub ios_version: String,
    pub host_name: String,
    pub remotepairing_udid: Option<String>,
    pub last_known_ip: Option<String>,
    #[serde(default)]
    pub last_known_port: Option<u16>,
}

/// An iPhone discovered on LAN advertising Apple's `_remotepairing._tcp.local.` service.
#[derive(Debug, Clone)]
pub struct DiscoveredWirelessDevice {
    pub instance_name: String,
    pub ip: IpAddr,
    pub port: u16,
    pub identifier: Option<String>,
    pub auth_tag: Option<String>,
    /// Matched saved pairing metadata if `authTag` cryptographically matched a local `RpPairingFile`.
    pub matched_meta: Option<WirelessPairingMeta>,
}

/// Active wireless CoreDevice session with metadata for window title & telemetry.
pub struct WirelessMirrorSession {
    pub udid: String,
    pub device_name: String,
    pub ios_version: String,
    pub ip: IpAddr,
    pub session: CoreDeviceMirrorSession,
}
