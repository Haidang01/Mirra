use super::store::{load_saved_wireless_pairings, meta_file_path, wireless_store_dir};
#[cfg(test)]
use super::{is_wifi_pairing_revoked_error, WIFI_PAIRING_REVOKED_MARKER};
use super::{DiscoveredWirelessDevice, WirelessPairingMeta, REMOTE_PAIRING_MDNS_TYPE};
use idevice::remote_pairing::{PeerDevice, RpPairingFile};
use mdns_sd::{ServiceDaemon, ServiceEvent};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

/// Discovers iPhones on the local Wi-Fi network advertising `_remotepairing._tcp.local.`
/// and cryptographically matches them against locally saved `RpPairingFile` records.
pub async fn discover_wireless_coredevices(timeout: Duration) -> Vec<DiscoveredWirelessDevice> {
    let saved = load_saved_wireless_pairings().await;
    tokio::task::spawn_blocking(move || discover_wireless_mdns_blocking(timeout, &saved))
        .await
        .unwrap_or_default()
}

fn discover_wireless_mdns_blocking(
    timeout: Duration,
    saved: &[(RpPairingFile, WirelessPairingMeta)],
) -> Vec<DiscoveredWirelessDevice> {
    let Ok(mdns) = ServiceDaemon::new() else {
        warn!("Failed starting mDNS daemon for _remotepairing._tcp discovery");
        return Vec::new();
    };
    let Ok(receiver) = mdns.browse(REMOTE_PAIRING_MDNS_TYPE) else {
        let _ = mdns.shutdown();
        return Vec::new();
    };

    let mut found: HashMap<String, DiscoveredWirelessDevice> = HashMap::new();
    let deadline = Instant::now() + timeout;

    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match receiver.recv_timeout(remaining.min(Duration::from_millis(120))) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                // Prefer IPv4 address on Windows LANs; fall back to non-link-local / any IPv6
                let chosen_ip = info
                    .get_addresses()
                    .iter()
                    .find(|ip| ip.is_ipv4())
                    .or_else(|| info.get_addresses().iter().next())
                    .copied();
                let Some(ip) = chosen_ip else { continue };
                let port = info.get_port();
                let fullname = info.get_fullname().to_string();
                let instance_short = fullname
                    .strip_suffix(&format!(".{REMOTE_PAIRING_MDNS_TYPE}"))
                    .or_else(|| fullname.split('.').next())
                    .unwrap_or(&fullname)
                    .to_string();

                let props = info.get_properties();
                let txt_identifier = props
                    .get_property_val_str("identifier")
                    .or_else(|| props.get_property_val_str("service_identifier"))
                    .map(str::to_string);
                let txt_auth_tag = props
                    .get_property_val_str("authTag")
                    .or_else(|| props.get_property_val_str("authtag"))
                    .map(str::to_string);

                let matched_meta = find_matching_pairing(
                    saved,
                    txt_identifier.as_deref(),
                    &instance_short,
                    txt_auth_tag.as_deref(),
                );

                debug!(
                    "mDNS _remotepairing._tcp resolved: {} -> {}:{} (id={:?}, authTag={}, matched={})",
                    instance_short,
                    ip,
                    port,
                    txt_identifier,
                    txt_auth_tag.is_some(),
                    matched_meta.is_some()
                );

                let is_matched = matched_meta.is_some();
                found.insert(
                    fullname,
                    DiscoveredWirelessDevice {
                        instance_name: instance_short,
                        ip,
                        port,
                        identifier: txt_identifier,
                        auth_tag: txt_auth_tag,
                        matched_meta,
                    },
                );
                // Early exit as soon as we get a cryptographic authTag match to our saved pairing
                if is_matched && saved.len() == 1 {
                    break;
                }
            }
            Ok(_) => {}
            Err(_) => {
                if !found.is_empty() && Instant::now() + Duration::from_millis(300) >= deadline {
                    break;
                }
            }
        }
    }

    let _ = mdns.shutdown();
    let mut list: Vec<DiscoveredWirelessDevice> = found.into_values().collect();
    // Sort matched devices first
    list.sort_by_key(|d| d.matched_meta.is_none());
    list
}

fn find_matching_pairing(
    saved: &[(RpPairingFile, WirelessPairingMeta)],
    txt_identifier: Option<&str>,
    instance_short: &str,
    auth_tag: Option<&str>,
) -> Option<WirelessPairingMeta> {
    let tag = auth_tag?;
    for (rp, meta) in saved {
        let Some(irk) = rp.alt_irk() else { continue };
        if let Some(id) = txt_identifier {
            if PeerDevice::validate_auth_tag(irk, id, tag) {
                return Some(meta.clone());
            }
        }
        if PeerDevice::validate_auth_tag(irk, instance_short, tag) {
            return Some(meta.clone());
        }
    }
    None
}

/// Background pre-warm probe: discovers the live `_remotepairing._tcp` `(ip, port)` for `udid`
/// while USB is active and persists it to `meta.json` so subsequent USB -> Wi-Fi hot-swap can
/// take the direct-TCP fast path (<500ms) without waiting on cold mDNS resolution.
pub async fn probe_cached_wireless_endpoint(
    udid: &str,
    timeout: Duration,
) -> Option<(IpAddr, u16)> {
    let discovered = discover_wireless_coredevices(timeout).await;
    let found = discovered.into_iter().find(|d| {
        d.matched_meta
            .as_ref()
            .map(|m| m.udid == udid)
            .unwrap_or(false)
    })?;

    if let Some(mut meta) = found.matched_meta {
        let ip_str = found.ip.to_string();
        if meta.last_known_ip.as_deref() != Some(ip_str.as_str())
            || meta.last_known_port != Some(found.port)
        {
            meta.last_known_ip = Some(ip_str);
            meta.last_known_port = Some(found.port);
            let dir = wireless_store_dir();
            if let Ok(json) = serde_json::to_string_pretty(&meta) {
                let _ = mirra_core::platform_paths::atomic_write_file(
                    &meta_file_path(&dir, &meta.udid),
                    json.as_bytes(),
                );
            }
        }
    }

    info!(
        "Pre-warmed wireless endpoint cache for {} -> {}:{}",
        udid, found.ip, found.port
    );
    Some((found.ip, found.port))
}

/// Sends an RFC 6762 unicast-response (`QU` bit) mDNS PTR query for `_remotepairing._tcp.local.`
/// directly to `ip:5353` so routers that drop LAN multicast `224.0.0.251:5353` still yield the
/// iPhone's live ephemeral RemotePairing TCP port.
pub(super) async fn query_unicast_remotepairing_port(ip: IpAddr, timeout: Duration) -> Option<u16> {
    let bind_addr: SocketAddr = match ip {
        IpAddr::V4(_) => SocketAddr::from(([0, 0, 0, 0], 0)),
        IpAddr::V6(_) => SocketAddr::from(([0u16; 8], 0)),
    };
    let sock = tokio::net::UdpSocket::bind(bind_addr).await.ok()?;
    let target = SocketAddr::new(ip, 5353);
    // DNS header (12B, QDCOUNT=1) + `_remotepairing._tcp.local.` + QTYPE=PTR(12) + QCLASS=IN|QU(0x8001)
    let query: [u8; 43] = [
        0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 14, b'_', b'r',
        b'e', b'm', b'o', b't', b'e', b'p', b'a', b'i', b'r', b'i', b'n', b'g', 4, b'_', b't',
        b'c', b'p', 5, b'l', b'o', b'c', b'a', b'l', 0, 0x00, 0x0C, 0x80, 0x01,
    ];
    let _ = sock.send_to(&query, target).await.ok()?;
    let mut buf = [0u8; 1500];
    let (n, _) = tokio::time::timeout(timeout, sock.recv_from(&mut buf))
        .await
        .ok()?
        .ok()?;
    parse_mdns_srv_port(&buf[..n])
}

fn skip_dns_name(packet: &[u8], mut off: usize) -> Option<usize> {
    let mut steps = 0usize;
    while off < packet.len() && steps < 128 {
        steps += 1;
        let len = packet[off];
        if len == 0 {
            return Some(off + 1);
        }
        if (len & 0xC0) == 0xC0 {
            return if off + 2 <= packet.len() {
                Some(off + 2)
            } else {
                None
            };
        }
        off += 1 + len as usize;
    }
    None
}

/// Extracts the first non-zero `SRV` (type 33) port from an mDNS response packet.
fn parse_mdns_srv_port(packet: &[u8]) -> Option<u16> {
    if packet.len() < 12 {
        return None;
    }
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]) as usize;
    let ancount = u16::from_be_bytes([packet[6], packet[7]]) as usize;
    let nscount = u16::from_be_bytes([packet[8], packet[9]]) as usize;
    let arcount = u16::from_be_bytes([packet[10], packet[11]]) as usize;
    let mut off = 12usize;

    for _ in 0..qdcount {
        off = skip_dns_name(packet, off)?;
        off = off.checked_add(4)?;
        if off > packet.len() {
            return None;
        }
    }

    let total_rr = ancount.saturating_add(nscount).saturating_add(arcount);
    for _ in 0..total_rr {
        off = skip_dns_name(packet, off)?;
        if off + 10 > packet.len() {
            return None;
        }
        let rtype = u16::from_be_bytes([packet[off], packet[off + 1]]);
        let rdlen = u16::from_be_bytes([packet[off + 8], packet[off + 9]]) as usize;
        off += 10;
        if off + rdlen > packet.len() {
            return None;
        }
        // SRV record: priority (2) + weight (2) + port (2) + target
        if rtype == 33 && rdlen >= 6 {
            let port = u16::from_be_bytes([packet[off + 4], packet[off + 5]]);
            if port > 0 {
                return Some(port);
            }
        }
        off += rdlen;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unicast_mdns_srv_port_with_compression_pointer() {
        // Minimal DNS response: 0 questions, 1 SRV answer using pointer 0xC0 0x0C -> port 51234
        let mut pkt = vec![
            0x00, 0x00, 0x84, 0x00, // ID=0, QR=1 AA=1
            0x00, 0x00, // QDCOUNT=0
            0x00, 0x01, // ANCOUNT=1
            0x00, 0x00, // NSCOUNT=0
            0x00, 0x00, // ARCOUNT=0
            // Name: "\x03ios\x00"
            0x03, b'i', b'o', b's', 0x00, // TYPE=SRV (33), CLASS=IN (1)
            0x00, 0x21, 0x00, 0x01, // TTL=120
            0x00, 0x00, 0x00, 0x78, // RDLENGTH=8 (prio+weight+port+ptr)
            0x00, 0x08, // priority=0, weight=0, port=51234 (0xC822), target=ptr(0xC00C)
            0x00, 0x00, 0x00, 0x00, 0xC8, 0x22, 0xC0, 0x0C,
        ];
        assert_eq!(parse_mdns_srv_port(&pkt), Some(51234));
        pkt.truncate(10);
        assert_eq!(parse_mdns_srv_port(&pkt), None);
    }

    #[test]
    fn detects_wifi_pairing_revoked_errors_without_false_positives_on_transient_io() {
        assert!(is_wifi_pairing_revoked_error(WIFI_PAIRING_REVOKED_MARKER));
        assert!(is_wifi_pairing_revoked_error(
            "RemotePairing error: PairVerifyFailed"
        ));
        assert!(is_wifi_pairing_revoked_error(
            "Pair verification rejected (re-run `mirra wifi-pair` via USB)"
        ));
        assert!(!is_wifi_pairing_revoked_error("device socket io failed"));
        assert!(!is_wifi_pairing_revoked_error("TCP connect timed out"));
    }
}
