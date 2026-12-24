use super::discovery::{discover_wireless_coredevices, query_unicast_remotepairing_port};
use super::store::{forget_wireless_pairing, load_saved_wireless_pairings, persist_wireless_meta};
use super::{
    is_idevice_pairing_revoked_err, is_wifi_pairing_revoked_error, DiscoveredWirelessDevice,
    WirelessMirrorSession, WirelessPairingMeta, REMOTE_PAIRING_MDNS_TYPE,
    WIFI_PAIRING_REVOKED_MARKER,
};
use crate::coredevice_stream::{start_coredevice_mirror_over_tunnel, CoreDeviceMirrorSession};
use crate::usbmuxd::UsbmuxdClient;
use idevice::pairing_file::PairingFile;
use idevice::provider::IdeviceProvider;
use idevice::remote_pairing::{
    connect_tls_psk_tunnel_native, RemotePairingClient, RemotePairingLockdownService,
    RpPairingFile, RpPairingSocket,
};
use idevice::services::core_device_proxy::CoreDeviceProxy;
use idevice::{Idevice, IdeviceError, IdeviceService};
use mirra_core::{MirraError, Result, TelemetryTracker};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::time::Duration;
use tokio::net::TcpStream;
use tracing::{info, warn};

/// Connects wirelessly to a paired iPhone over Wi-Fi (`_remotepairing._tcp` -> `RemotePairingClient`
/// -> TLS-PSK `CdTunnel` -> Userspace TCP Stack -> RSD -> Zero-WDA HEVC 60fps + 120Hz Native HID).
///
/// Uses a two-stage strategy for fast USB -> Wi-Fi failover:
/// 1. **Direct TCP Fast-Path**: If `meta.json` has a cached `(last_known_ip, last_known_port)` for
///    the target UDID, attempts an immediate TCP connect (1.5s connect timeout) with zero mDNS wait.
/// 2. **mDNS Fallback**: If no cached endpoint exists or the cached port rotated/failed, browses
///    `_remotepairing._tcp.local.` and tries every matching endpoint.
pub async fn start_wireless_coredevice_mirror_session(
    target_ip: Option<&str>,
    target_udid: Option<&str>,
    telemetry: TelemetryTracker,
) -> Result<WirelessMirrorSession> {
    let saved = load_saved_wireless_pairings().await;
    if saved.is_empty() {
        return Err(MirraError::DeviceNotFound(
            "Chưa có khóa ghép đôi Wi-Fi. Hãy cắm cáp USB 1 lần và chạy `mirra wifi-pair` trước."
                .into(),
        ));
    }

    let mut last_err: Option<MirraError> = None;
    let mut tried_fast_addr: Option<(IpAddr, u16)> = None;

    // Stage 1: Fast-Path Direct TCP using cached (last_known_ip, last_known_port) — zero mDNS delay!
    for (rp, meta) in &saved {
        if let Some(u_filter) = target_udid {
            if meta.udid != u_filter {
                continue;
            }
        }
        let Some(ref cached_ip_str) = meta.last_known_ip else {
            continue;
        };
        let Some(cached_port) = meta.last_known_port else {
            continue;
        };
        if let Some(ip_filter) = target_ip {
            if cached_ip_str != ip_filter {
                continue;
            }
        }
        let Ok(cached_ip) = cached_ip_str.parse::<IpAddr>() else {
            continue;
        };

        tried_fast_addr = Some((cached_ip, cached_port));
        let cached_ep = DiscoveredWirelessDevice {
            instance_name: meta.udid.clone(),
            ip: cached_ip,
            port: cached_port,
            identifier: meta.remotepairing_udid.clone(),
            auth_tag: None,
            matched_meta: Some(meta.clone()),
        };
        let mut rp_clone = rp.clone();
        let mut meta_clone = meta.clone();
        info!(
            "Fast-path Wi-Fi connect to cached endpoint {} ({}:{})...",
            meta_clone.device_name, cached_ip, cached_port
        );
        match Box::pin(connect_single_wireless_candidate(
            &cached_ep,
            &mut rp_clone,
            &meta_clone,
            telemetry.clone(),
            Duration::from_millis(1500),
        ))
        .await
        {
            Ok(session) => {
                meta_clone.last_known_ip = Some(cached_ip.to_string());
                meta_clone.last_known_port = Some(cached_port);
                persist_wireless_meta(&meta_clone);
                return Ok(WirelessMirrorSession {
                    udid: meta_clone.udid,
                    device_name: meta_clone.device_name,
                    ios_version: meta_clone.ios_version,
                    ip: cached_ip,
                    session,
                });
            }
            Err(e) => {
                // If iOS itself explicitly rejected start_media_stream due to device state
                // (e.g. CoreDeviceError 9022 active phone/VoIP call or locked screen), return
                // immediately instead of wasting seconds falling back to mDNS discovery!
                if e.to_string().contains("[DEVICE_BUSY:")
                    || is_wifi_pairing_revoked_error(&e.to_string())
                {
                    return Err(e);
                }
                warn!(
                    "Fast-path cached Wi-Fi endpoint {}:{} failed ({e}); falling back to mDNS discovery...",
                    cached_ip, cached_port
                );
                last_err = Some(e);
            }
        }
    }

    // Stage 2: Fresh mDNS discovery (`_remotepairing._tcp.local.`)
    info!("Scanning Wi-Fi LAN for paired iPhone ({REMOTE_PAIRING_MDNS_TYPE})...");
    let discovered = discover_wireless_coredevices(Duration::from_millis(2400)).await;
    if discovered.is_empty() {
        // Stage 2.5 + Stage 3: Unicast mDNS (:5353) + Unicast TCP 62078 Lockdown fallback
        // (bypasses routers/APs that drop UDP multicast 224.0.0.251:5353!)
        for (rp, meta) in &saved {
            if let Some(u_filter) = target_udid {
                if meta.udid != u_filter {
                    continue;
                }
            }
            let ip_str = target_ip
                .map(str::to_string)
                .or_else(|| meta.last_known_ip.clone());
            let Some(ip_str) = ip_str else { continue };
            let Ok(ip) = ip_str.parse::<IpAddr>() else {
                continue;
            };
            let mut rp_clone = rp.clone();
            let mut meta_clone = meta.clone();

            // Stage 2.5: Direct unicast mDNS query to `ip:5353` for `_remotepairing._tcp.local.`
            if let Some(fresh_port) =
                query_unicast_remotepairing_port(ip, Duration::from_millis(700)).await
            {
                if tried_fast_addr != Some((ip, fresh_port)) {
                    info!(
                        "Unicast mDNS ({}:5353) discovered fresh _remotepairing port {} for {}!",
                        ip, fresh_port, meta_clone.device_name
                    );
                    let ep = DiscoveredWirelessDevice {
                        instance_name: meta_clone.udid.clone(),
                        ip,
                        port: fresh_port,
                        identifier: meta_clone.remotepairing_udid.clone(),
                        auth_tag: None,
                        matched_meta: Some(meta_clone.clone()),
                    };
                    match Box::pin(connect_single_wireless_candidate(
                        &ep,
                        &mut rp_clone,
                        &meta_clone,
                        telemetry.clone(),
                        Duration::from_millis(2000),
                    ))
                    .await
                    {
                        Ok(session) => {
                            meta_clone.last_known_ip = Some(ip.to_string());
                            meta_clone.last_known_port = Some(fresh_port);
                            persist_wireless_meta(&meta_clone);
                            return Ok(WirelessMirrorSession {
                                udid: meta_clone.udid,
                                device_name: meta_clone.device_name,
                                ios_version: meta_clone.ios_version,
                                ip,
                                session,
                            });
                        }
                        Err(e) => {
                            if e.to_string().contains("[DEVICE_BUSY:")
                                || is_wifi_pairing_revoked_error(&e.to_string())
                            {
                                return Err(e);
                            }
                            warn!(
                                "Unicast mDNS endpoint {}:{} failed ({e}); continuing to Unicast Lockdown...",
                                ip, fresh_port
                            );
                        }
                    }
                }
            }

            info!(
                "mDNS returned 0 endpoints; trying Unicast Wi-Fi Lockdown (TCP {}:62078) for {}...",
                ip, meta_clone.device_name
            );
            match Box::pin(connect_via_unicast_lockdown(
                ip,
                &mut rp_clone,
                &meta_clone,
                telemetry.clone(),
            ))
            .await
            {
                Ok(session) => {
                    meta_clone.last_known_ip = Some(ip.to_string());
                    persist_wireless_meta(&meta_clone);
                    return Ok(WirelessMirrorSession {
                        udid: meta_clone.udid,
                        device_name: meta_clone.device_name,
                        ios_version: meta_clone.ios_version,
                        ip,
                        session,
                    });
                }
                Err(e) => {
                    if e.to_string().contains("[DEVICE_BUSY:")
                        || is_wifi_pairing_revoked_error(&e.to_string())
                    {
                        return Err(e);
                    }
                    warn!(
                        "Unicast Wi-Fi Lockdown ({}:62078) failed for {}: {e}",
                        ip, meta_clone.device_name
                    );
                    last_err = Some(e);
                }
            }
        }

        return Err(last_err.unwrap_or_else(|| {
            MirraError::DeviceNotFound(
                "Không tìm thấy iPhone phát `_remotepairing._tcp` trên Wi-Fi. Đảm bảo iPhone và PC cùng mạng Wi-Fi, màn hình iPhone đang bật, và đã chạy `mirra wifi-pair`."
                    .into(),
            )
        }));
    }

    // Build prioritized candidate list: (discovered_endpoint, rp_file, meta)
    let mut candidates: Vec<(DiscoveredWirelessDevice, RpPairingFile, WirelessPairingMeta)> =
        Vec::new();

    for dev in &discovered {
        if let Some(ip_filter) = target_ip {
            if dev.ip.to_string() != ip_filter {
                continue;
            }
        }
        if tried_fast_addr == Some((dev.ip, dev.port)) {
            continue;
        }

        // 1. Cryptographically matched pairing via authTag
        if let Some(ref matched) = dev.matched_meta {
            if let Some(u_filter) = target_udid {
                if matched.udid != u_filter {
                    continue;
                }
            }
            if let Some((rp, meta)) = saved.iter().find(|(_, m)| m.udid == matched.udid) {
                candidates.push((dev.clone(), rp.clone(), meta.clone()));
                continue;
            }
        }

        // 2. Fallback: try saved pairings directly against this endpoint (validates via X25519)
        for (rp, meta) in &saved {
            if let Some(u_filter) = target_udid {
                if meta.udid != u_filter {
                    continue;
                }
            }
            candidates.push((dev.clone(), rp.clone(), meta.clone()));
        }
    }

    if candidates.is_empty() {
        return Err(last_err.unwrap_or_else(|| {
            MirraError::DeviceNotFound(format!(
                "Không tìm thấy iPhone khớp bộ lọc Wi-Fi (phát hiện {} thiết bị `_remotepairing._tcp` trên LAN).",
                discovered.len()
            ))
        }));
    }

    for (endpoint, mut rp_file, mut meta) in candidates {
        info!(
            "Connecting Wireless CoreDevice to {} at {}:{}...",
            meta.device_name, endpoint.ip, endpoint.port
        );
        match Box::pin(connect_single_wireless_candidate(
            &endpoint,
            &mut rp_file,
            &meta,
            telemetry.clone(),
            Duration::from_secs(4),
        ))
        .await
        {
            Ok(session) => {
                // Persist last known IP & port atomically for subsequent fast-path hot-swaps
                meta.last_known_ip = Some(endpoint.ip.to_string());
                meta.last_known_port = Some(endpoint.port);
                persist_wireless_meta(&meta);
                return Ok(WirelessMirrorSession {
                    udid: meta.udid,
                    device_name: meta.device_name,
                    ios_version: meta.ios_version,
                    ip: endpoint.ip,
                    session,
                });
            }
            Err(e) => {
                if e.to_string().contains("[DEVICE_BUSY:")
                    || is_wifi_pairing_revoked_error(&e.to_string())
                {
                    return Err(e);
                }
                warn!(
                    "Wireless candidate {}:{} ({}) failed: {e}",
                    endpoint.ip, endpoint.port, meta.device_name
                );
                last_err = Some(e);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| {
        MirraError::DeviceNotFound("Không thể thiết lập đường hầm CoreDevice qua Wi-Fi.".into())
    }))
}

async fn connect_single_wireless_candidate(
    endpoint: &DiscoveredWirelessDevice,
    rp_file: &mut RpPairingFile,
    meta: &WirelessPairingMeta,
    telemetry: TelemetryTracker,
    tcp_connect_timeout: Duration,
) -> Result<CoreDeviceMirrorSession> {
    let rp_addr = SocketAddr::new(endpoint.ip, endpoint.port);
    let tcp = tokio::time::timeout(tcp_connect_timeout, TcpStream::connect(rp_addr))
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "wireless::tcp_timeout".into(),
            message: format!("Timed out connecting to {rp_addr}"),
        })?
        .map_err(|e| MirraError::Protocol {
            stage: "wireless::tcp_connect".into(),
            message: format!("TCP connect {rp_addr}: {e}"),
        })?;
    let _ = tcp.set_nodelay(true);

    let mut client = RemotePairingClient::new(RpPairingSocket::new(tcp), &meta.host_name);

    // Fast cryptographic X25519 pair-verify (no popup on iPhone!) with strict bounded timeouts
    tokio::time::timeout(Duration::from_secs(4), client.attempt_pair_verify())
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "wireless::attempt_pair_verify_timeout".into(),
            message: format!("Timed out during RemotePairing pair-verify with {rp_addr}"),
        })?
        .map_err(|e| MirraError::Protocol {
            stage: "wireless::attempt_pair_verify".into(),
            message: e.to_string(),
        })?;
    tokio::time::timeout(Duration::from_secs(4), client.validate_pairing(rp_file))
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "wireless::validate_pairing_timeout".into(),
            message: format!("Timed out validating RemotePairing keys with {rp_addr}"),
        })?
        .map_err(|e| {
            if is_idevice_pairing_revoked_err(&e) {
                warn!(
                    "iPhone {} rejected Wi-Fi pair-verify ({e}); clearing revoked local pairing files",
                    meta.udid
                );
                let _ = forget_wireless_pairing(&meta.udid);
                MirraError::Protocol {
                    stage: "wireless::validate_pairing".into(),
                    message: format!(
                        "{WIFI_PAIRING_REVOKED_MARKER} Pair verification rejected (re-run `mirra wifi-pair` via USB): {e}"
                    ),
                }
            } else {
                MirraError::Protocol {
                    stage: "wireless::validate_pairing".into(),
                    message: format!("Pair verification rejected (re-run `mirra wifi-pair` via USB): {e}"),
                }
            }
        })?;

    // Ask iPhone to open an encrypted wireless CDTunnel TCP listener
    let tunnel_port = tokio::time::timeout(Duration::from_secs(4), client.create_tcp_listener())
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "wireless::create_tcp_listener_timeout".into(),
            message: format!("Timed out waiting for iPhone CDTunnel listener on {rp_addr}"),
        })?
        .map_err(|e| MirraError::Protocol {
            stage: "wireless::create_tcp_listener".into(),
            message: e.to_string(),
        })?;
    info!(
        "iPhone opened wireless CDTunnel listener on {}:{}",
        endpoint.ip, tunnel_port
    );

    let tunnel_addr = SocketAddr::new(endpoint.ip, tunnel_port);
    let tunnel_tcp = connect_tuned_tcp(tunnel_addr, Duration::from_secs(4), 2 * 1024 * 1024)
        .await
        .map_err(|e| MirraError::Protocol {
            stage: "wireless::tunnel_tcp_connect".into(),
            message: format!("CDTunnel TCP connect {tunnel_addr}: {e}"),
        })?;

    // Pure-Rust TLS 1.2 PSK + CDTunnel handshake
    let cd_tunnel = tokio::time::timeout(
        Duration::from_secs(5),
        connect_tls_psk_tunnel_native(tunnel_tcp, client.encryption_key()),
    )
    .await
    .map_err(|_| MirraError::Protocol {
        stage: "wireless::tls_psk_timeout".into(),
        message: format!("Timed out during TLS-PSK CDTunnel handshake with {tunnel_addr}"),
    })?
    .map_err(|e| MirraError::Protocol {
        stage: "wireless::tls_psk_cdtunnel".into(),
        message: e.to_string(),
    })?;

    let our_ip: IpAddr =
        cd_tunnel
            .info
            .client_address
            .parse()
            .map_err(|e| MirraError::Protocol {
                stage: "wireless::parse_client_ip".into(),
                message: format!("invalid tunnel client IP: {e}"),
            })?;
    let their_ip: IpAddr =
        cd_tunnel
            .info
            .server_address
            .parse()
            .map_err(|e| MirraError::Protocol {
                stage: "wireless::parse_server_ip".into(),
                message: format!("invalid tunnel server IP: {e}"),
            })?;
    let mtu = cd_tunnel.info.mtu as usize;
    let rsd_port = cd_tunnel.info.server_rsd_port;
    info!(
        "Wireless TLS-PSK CDTunnel established ({our_ip} <-> {their_ip}, RSD port {rsd_port}, MTU {mtu})"
    );

    let stream = cd_tunnel.into_inner();
    let mut adapter = idevice::tcp::adapter::Adapter::new(Box::new(stream), our_ip, their_ip);
    adapter.set_mss(mtu.saturating_sub(60));
    let handle = adapter.to_async_handle();

    // Launch the exact same Zero-WDA HEVC 60fps + 120Hz Native HID engine over Wi-Fi!
    // Keep `client` alive for the duration of the session so iOS does not tear down the tunnel.
    Box::pin(start_coredevice_mirror_over_tunnel(
        handle,
        rsd_port,
        Some(Box::new(client)),
        telemetry,
    ))
    .await
}

#[derive(Debug, Clone)]
pub struct DirectWifiTcpProvider {
    pub(crate) addr: IpAddr,
    pub(crate) pairing_file: PairingFile,
    pub(crate) label: String,
    pub(crate) connect_timeout: Duration,
}

impl IdeviceProvider for DirectWifiTcpProvider {
    fn connect(
        &self,
        port: u16,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<Idevice, IdeviceError>> + Send>> {
        let addr = self.addr;
        let label = self.label.clone();
        let timeout = self.connect_timeout;
        Box::pin(async move {
            let sock = SocketAddr::new(addr, port);
            let stream = tokio::time::timeout(timeout, TcpStream::connect(sock))
                .await
                .map_err(|_| {
                    IdeviceError::Socket(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        format!("TCP connect timed out: {sock}"),
                    ))
                })??;
            let _ = stream.set_nodelay(true);
            Ok(Idevice::new(Box::new(stream), label))
        })
    }

    fn label(&self) -> &str {
        &self.label
    }

    fn get_pairing_file(
        &self,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<PairingFile, IdeviceError>> + Send>> {
        let pf = self.pairing_file.clone();
        Box::pin(async move { Ok(pf) })
    }
}

/// Unicast Wi-Fi fallback (zero multicast mDNS required): connects directly to iPhone's
/// `lockdownd` on `ip:62078` using the existing Apple `usbmuxd` PairRecord and attempts:
/// 1. `RemotePairingLockdownService` (`com.apple.dt.remotepairingdeviced.lockdown`) ->
///    pair-verify -> `create_tcp_listener()` -> TLS-PSK `CdTunnel`,
/// 2. `CoreDeviceProxy` (`com.apple.internal.devicecompute.CoreDeviceProxy`) over Wi-Fi lockdown.
async fn connect_via_unicast_lockdown(
    ip: IpAddr,
    rp_file: &mut RpPairingFile,
    meta: &WirelessPairingMeta,
    telemetry: TelemetryTracker,
) -> Result<CoreDeviceMirrorSession> {
    let mux = UsbmuxdClient::new("127.0.0.1:27015");
    let pair_bytes = mux.read_pair_record_bytes(&meta.udid).await?;
    let pairing_file = PairingFile::from_bytes(&pair_bytes).map_err(|e| MirraError::Protocol {
        stage: "wireless::parse_pair_record".into(),
        message: format!("Failed parsing usbmuxd PairRecord: {e}"),
    })?;

    let provider = DirectWifiTcpProvider {
        addr: ip,
        pairing_file,
        label: meta.host_name.clone(),
        connect_timeout: Duration::from_secs(3),
    };

    // Attempt A: RemotePairingLockdownService over TCP 62078 -> create_tcp_listener() -> TLS-PSK CdTunnel.
    // Wrapped in an inner async block so ANY failure (e.g. pair_verify socket close on iOS 27.3 Wi-Fi)
    // logs a warning and cleanly falls through to Attempt B (`CoreDeviceProxy` directly over TCP 62078)
    // instead of returning early.
    let attempt_a: Result<CoreDeviceMirrorSession> = async {
        let rp_svc = tokio::time::timeout(
            Duration::from_secs(5),
            RemotePairingLockdownService::connect(&provider),
        )
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "wireless::unicast_rp_connect_timeout".into(),
            message: format!("Timed out connecting RemotePairingLockdownService on {ip}:62078"),
        })?
        .map_err(|e| MirraError::Protocol {
            stage: "wireless::unicast_rp_connect".into(),
            message: e.to_string(),
        })?;

        info!(
            "Unicast Wi-Fi Lockdown connected to com.apple.dt.remotepairingdeviced.lockdown on {ip}:62078!"
        );
        let mut client = rp_svc
            .into_client(&meta.host_name)
            .map_err(|e| MirraError::Protocol {
                stage: "wireless::unicast_into_client".into(),
                message: e.to_string(),
            })?;

        tokio::time::timeout(Duration::from_secs(4), client.attempt_pair_verify())
            .await
            .map_err(|_| MirraError::Protocol {
                stage: "wireless::unicast_pair_verify_timeout".into(),
                message: format!("Timed out pair-verify over {ip}:62078"),
            })?
            .map_err(|e| MirraError::Protocol {
                stage: "wireless::unicast_pair_verify".into(),
                message: e.to_string(),
            })?;

        tokio::time::timeout(Duration::from_secs(4), client.validate_pairing(rp_file))
            .await
            .map_err(|_| MirraError::Protocol {
                stage: "wireless::unicast_validate_timeout".into(),
                message: format!("Timed out validate_pairing over {ip}:62078"),
            })?
            .map_err(|e| {
                if is_idevice_pairing_revoked_err(&e) {
                    warn!(
                        "iPhone {} rejected unicast Wi-Fi pair-verify ({e}); clearing revoked local pairing files",
                        meta.udid
                    );
                    let _ = forget_wireless_pairing(&meta.udid);
                    MirraError::Protocol {
                        stage: "wireless::unicast_validate".into(),
                        message: format!(
                            "{WIFI_PAIRING_REVOKED_MARKER} Pair verification rejected over {ip}:62078: {e}"
                        ),
                    }
                } else {
                    MirraError::Protocol {
                        stage: "wireless::unicast_validate".into(),
                        message: e.to_string(),
                    }
                }
            })?;

        let tunnel_port =
            tokio::time::timeout(Duration::from_secs(4), client.create_tcp_listener())
                .await
                .map_err(|_| MirraError::Protocol {
                    stage: "wireless::unicast_listener_timeout".into(),
                    message: format!("Timed out waiting for CDTunnel listener on {ip}:62078"),
                })?
                .map_err(|e| MirraError::Protocol {
                    stage: "wireless::unicast_listener".into(),
                    message: e.to_string(),
                })?;

        info!(
            "Unicast Wi-Fi Lockdown opened TLS-PSK CDTunnel listener on {ip}:{tunnel_port}!"
        );
        let tunnel_addr = SocketAddr::new(ip, tunnel_port);
        let tunnel_tcp = connect_tuned_tcp(tunnel_addr, Duration::from_secs(4), 2 * 1024 * 1024)
            .await
            .map_err(|e| MirraError::Protocol {
                stage: "wireless::unicast_tunnel_connect".into(),
                message: format!("CDTunnel TCP connect {tunnel_addr}: {e}"),
            })?;

        let cd_tunnel = tokio::time::timeout(
            Duration::from_secs(5),
            connect_tls_psk_tunnel_native(tunnel_tcp, client.encryption_key()),
        )
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "wireless::unicast_tls_psk_timeout".into(),
            message: format!("Timed out TLS-PSK CDTunnel handshake on {tunnel_addr}"),
        })?
        .map_err(|e| MirraError::Protocol {
            stage: "wireless::unicast_tls_psk".into(),
            message: e.to_string(),
        })?;

        let our_ip: IpAddr = cd_tunnel
            .info
            .client_address
            .parse()
            .map_err(|e| MirraError::Protocol {
                stage: "wireless::parse_client_ip".into(),
                message: format!("invalid tunnel client IP: {e}"),
            })?;
        let their_ip: IpAddr =
            cd_tunnel
                .info
                .server_address
                .parse()
                .map_err(|e| MirraError::Protocol {
                    stage: "wireless::parse_server_ip".into(),
                    message: format!("invalid tunnel server IP: {e}"),
                })?;
        let mtu = cd_tunnel.info.mtu as usize;
        let rsd_port = cd_tunnel.info.server_rsd_port;
        info!(
            "Unicast Wireless TLS-PSK CDTunnel established ({our_ip} <-> {their_ip}, RSD port {rsd_port}, MTU {mtu})"
        );
        let stream = cd_tunnel.into_inner();
        let mut adapter = idevice::tcp::adapter::Adapter::new(Box::new(stream), our_ip, their_ip);
        adapter.set_mss(mtu.saturating_sub(60));
        let handle = adapter.to_async_handle();
        Box::pin(start_coredevice_mirror_over_tunnel(
            handle,
            rsd_port,
            Some(Box::new(client)),
            telemetry.clone(),
        ))
        .await
    }
    .await;

    match attempt_a {
        Ok(session) => return Ok(session),
        Err(e) => {
            if e.to_string().contains("[DEVICE_BUSY:")
                || is_wifi_pairing_revoked_error(&e.to_string())
            {
                return Err(e);
            }
            warn!(
                "Unicast RemotePairingLockdownService on {ip}:62078 failed ({e}); falling through to CoreDeviceProxy over Wi-Fi..."
            );
        }
    }

    // Attempt B: CoreDeviceProxy directly over Wi-Fi lockdownd (TCP 62078)
    let cdp = tokio::time::timeout(Duration::from_secs(5), CoreDeviceProxy::connect(&provider))
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "wireless::unicast_cdp_timeout".into(),
            message: format!("Timed out connecting CoreDeviceProxy over {ip}:62078"),
        })?
        .map_err(|e| MirraError::Protocol {
            stage: "wireless::unicast_cdp".into(),
            message: format!("CoreDeviceProxy over Wi-Fi {ip}:62078 rejected: {e}"),
        })?;
    let rsd_port = cdp.tunnel_info().server_rsd_port;
    let handle = cdp
        .create_software_tunnel()
        .map_err(|e| MirraError::Protocol {
            stage: "wireless::unicast_cdp_tunnel".into(),
            message: e.to_string(),
        })?
        .to_async_handle();
    info!("Unicast Wi-Fi CoreDeviceProxy tunnel established on {ip}:62078 (RSD port {rsd_port})!");
    Box::pin(start_coredevice_mirror_over_tunnel(
        handle, rsd_port, None, telemetry,
    ))
    .await
}

/// Open wireless RSD tunnel handle reusable by non-mirror services (e.g. Native File & Media Bridge).
pub struct WirelessRsdTunnel {
    pub udid: String,
    pub device_name: String,
    pub adapter: idevice::tcp::handle::AdapterHandle,
    pub rsd: idevice::services::rsd::RsdHandshake,
    _keepalive: Option<Box<dyn std::any::Any + Send>>,
}

/// Opens a lightweight encrypted Wi-Fi RSD tunnel to a paired iPhone using cached fast-path TCP
/// first, then unicast mDNS (`:5353`), then multicast mDNS (`_remotepairing._tcp.local.`).
pub async fn open_wireless_rsd_tunnel(
    target_ip: Option<&str>,
    target_udid: Option<&str>,
) -> Result<WirelessRsdTunnel> {
    let saved = load_saved_wireless_pairings().await;
    if saved.is_empty() {
        return Err(MirraError::DeviceNotFound(
            "Chưa có ghép đôi Wi-Fi. Hãy cắm cáp USB 1 lần hoặc ghép Wi-Fi trước.".into(),
        ));
    }

    let mut tried_fast: Option<(IpAddr, u16)> = None;
    let mut last_err: Option<MirraError> = None;

    // 1. Cached fast-path direct TCP
    for (rp, meta) in &saved {
        if let Some(u) = target_udid {
            if meta.udid != u {
                continue;
            }
        }
        let Some(ref ip_s) = meta.last_known_ip else {
            continue;
        };
        let Some(port) = meta.last_known_port else {
            continue;
        };
        if let Some(ip_f) = target_ip {
            if ip_s != ip_f {
                continue;
            }
        }
        let Ok(ip) = ip_s.parse::<IpAddr>() else {
            continue;
        };
        tried_fast = Some((ip, port));
        let mut rp_clone = rp.clone();
        let mut meta_clone = meta.clone();
        match connect_wireless_rsd_endpoint(
            ip,
            port,
            &mut rp_clone,
            &meta_clone,
            Duration::from_millis(1800),
        )
        .await
        {
            Ok(tunnel) => {
                meta_clone.last_known_ip = Some(ip.to_string());
                meta_clone.last_known_port = Some(port);
                persist_wireless_meta(&meta_clone);
                return Ok(tunnel);
            }
            Err(e) => {
                if is_wifi_pairing_revoked_error(&e.to_string()) {
                    return Err(e);
                }
                last_err = Some(e);
            }
        }
    }

    // 2. Unicast mDNS query to cached/target IP
    for (rp, meta) in &saved {
        if let Some(u) = target_udid {
            if meta.udid != u {
                continue;
            }
        }
        let ip_s = target_ip
            .map(str::to_string)
            .or_else(|| meta.last_known_ip.clone());
        let Some(ip_s) = ip_s else { continue };
        let Ok(ip) = ip_s.parse::<IpAddr>() else {
            continue;
        };
        if let Some(port) = query_unicast_remotepairing_port(ip, Duration::from_millis(750)).await {
            if tried_fast != Some((ip, port)) {
                let mut rp_clone = rp.clone();
                let mut meta_clone = meta.clone();
                if let Ok(tunnel) = connect_wireless_rsd_endpoint(
                    ip,
                    port,
                    &mut rp_clone,
                    &meta_clone,
                    Duration::from_millis(2200),
                )
                .await
                {
                    meta_clone.last_known_ip = Some(ip.to_string());
                    meta_clone.last_known_port = Some(port);
                    persist_wireless_meta(&meta_clone);
                    return Ok(tunnel);
                }
            }
        }
    }

    // 3. Multicast mDNS fallback
    let discovered = discover_wireless_coredevices(Duration::from_millis(1800)).await;
    for dev in discovered {
        if let Some(ip_f) = target_ip {
            if dev.ip.to_string() != ip_f {
                continue;
            }
        }
        if tried_fast == Some((dev.ip, dev.port)) {
            continue;
        }
        for (rp, meta) in &saved {
            if let Some(u) = target_udid {
                if meta.udid != u {
                    continue;
                }
            }
            if let Some(ref matched) = dev.matched_meta {
                if matched.udid != meta.udid {
                    continue;
                }
            }
            let mut rp_clone = rp.clone();
            let mut meta_clone = meta.clone();
            match connect_wireless_rsd_endpoint(
                dev.ip,
                dev.port,
                &mut rp_clone,
                &meta_clone,
                Duration::from_secs(3),
            )
            .await
            {
                Ok(tunnel) => {
                    meta_clone.last_known_ip = Some(dev.ip.to_string());
                    meta_clone.last_known_port = Some(dev.port);
                    persist_wireless_meta(&meta_clone);
                    return Ok(tunnel);
                }
                Err(e) => {
                    last_err = Some(e);
                }
            }
        }
    }

    Err(last_err.unwrap_or_else(|| {
        MirraError::DeviceNotFound(
            "Không kết nối được iPhone qua Wi-Fi. Hãy cắm cáp USB hoặc mở màn hình iPhone cùng mạng Wi-Fi.".into(),
        )
    }))
}

async fn connect_wireless_rsd_endpoint(
    ip: IpAddr,
    port: u16,
    rp_file: &mut RpPairingFile,
    meta: &WirelessPairingMeta,
    tcp_timeout: Duration,
) -> Result<WirelessRsdTunnel> {
    let rp_addr = SocketAddr::new(ip, port);
    let tcp = tokio::time::timeout(tcp_timeout, TcpStream::connect(rp_addr))
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "file_bridge::wifi_tcp_timeout".into(),
            message: format!("Timed out connecting to {rp_addr}"),
        })?
        .map_err(|e| MirraError::Protocol {
            stage: "file_bridge::wifi_tcp".into(),
            message: e.to_string(),
        })?;
    let _ = tcp.set_nodelay(true);

    let mut client = RemotePairingClient::new(RpPairingSocket::new(tcp), &meta.host_name);
    tokio::time::timeout(Duration::from_secs(4), client.attempt_pair_verify())
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "file_bridge::pair_verify_timeout".into(),
            message: "Wi-Fi pair-verify timed out".into(),
        })?
        .map_err(|e| MirraError::Protocol {
            stage: "file_bridge::pair_verify".into(),
            message: e.to_string(),
        })?;
    tokio::time::timeout(Duration::from_secs(4), client.validate_pairing(rp_file))
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "file_bridge::validate_timeout".into(),
            message: "Wi-Fi validate-pairing timed out".into(),
        })?
        .map_err(|e| {
            if is_idevice_pairing_revoked_err(&e) {
                let _ = forget_wireless_pairing(&meta.udid);
                MirraError::Protocol {
                    stage: "file_bridge::validate".into(),
                    message: format!("{WIFI_PAIRING_REVOKED_MARKER} {e}"),
                }
            } else {
                MirraError::Protocol {
                    stage: "file_bridge::validate".into(),
                    message: e.to_string(),
                }
            }
        })?;

    let tunnel_port = tokio::time::timeout(Duration::from_secs(4), client.create_tcp_listener())
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "file_bridge::listener_timeout".into(),
            message: "Timed out creating Wi-Fi tunnel listener".into(),
        })?
        .map_err(|e| MirraError::Protocol {
            stage: "file_bridge::listener".into(),
            message: e.to_string(),
        })?;

    let tunnel_addr = SocketAddr::new(ip, tunnel_port);
    let tunnel_tcp = tokio::time::timeout(Duration::from_secs(4), TcpStream::connect(tunnel_addr))
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "file_bridge::cdtunnel_tcp_timeout".into(),
            message: "Timed out connecting CDTunnel TCP".into(),
        })?
        .map_err(|e| MirraError::Protocol {
            stage: "file_bridge::cdtunnel_tcp".into(),
            message: e.to_string(),
        })?;
    let _ = tunnel_tcp.set_nodelay(true);

    let cd_tunnel = tokio::time::timeout(
        Duration::from_secs(5),
        connect_tls_psk_tunnel_native(tunnel_tcp, client.encryption_key()),
    )
    .await
    .map_err(|_| MirraError::Protocol {
        stage: "file_bridge::tls_psk_timeout".into(),
        message: "Timed out during Wi-Fi TLS-PSK handshake".into(),
    })?
    .map_err(|e| MirraError::Protocol {
        stage: "file_bridge::tls_psk".into(),
        message: e.to_string(),
    })?;

    let our_ip: IpAddr =
        cd_tunnel
            .info
            .client_address
            .parse()
            .map_err(|e| MirraError::Protocol {
                stage: "file_bridge::client_ip".into(),
                message: format!("{e}"),
            })?;
    let their_ip: IpAddr =
        cd_tunnel
            .info
            .server_address
            .parse()
            .map_err(|e| MirraError::Protocol {
                stage: "file_bridge::server_ip".into(),
                message: format!("{e}"),
            })?;
    let mtu = cd_tunnel.info.mtu as usize;
    let rsd_port = cd_tunnel.info.server_rsd_port;

    let mut adapter =
        idevice::tcp::adapter::Adapter::new(Box::new(cd_tunnel.into_inner()), our_ip, their_ip);
    adapter.set_mss(mtu.saturating_sub(60));
    let mut handle = adapter.to_async_handle();

    let rsd_stream = tokio::time::timeout(Duration::from_secs(4), handle.connect(rsd_port))
        .await
        .map_err(|_| MirraError::Protocol {
            stage: "file_bridge::rsd_connect_timeout".into(),
            message: "Timed out connecting RSD over Wi-Fi".into(),
        })?
        .map_err(|e| MirraError::Protocol {
            stage: "file_bridge::rsd_connect".into(),
            message: e.to_string(),
        })?;
    let rsd = tokio::time::timeout(
        Duration::from_secs(4),
        idevice::services::rsd::RsdHandshake::new(rsd_stream),
    )
    .await
    .map_err(|_| MirraError::Protocol {
        stage: "file_bridge::rsd_handshake_timeout".into(),
        message: "Timed out during Wi-Fi RSD handshake".into(),
    })?
    .map_err(|e| MirraError::Protocol {
        stage: "file_bridge::rsd_handshake".into(),
        message: e.to_string(),
    })?;

    Ok(WirelessRsdTunnel {
        udid: meta.udid.clone(),
        device_name: meta.device_name.clone(),
        adapter: handle,
        rsd,
        _keepalive: Some(Box::new(client)),
    })
}

/// Verified direct native-OS TCP Wi-Fi link (`ip:62078` via Apple `lockdownd` PairRecord).
/// Bypasses userspace `CdTunnel` completely so Wi-Fi AFC / House Arrest reaches full LAN speed.
#[derive(Debug, Clone)]
pub struct DirectWifiLockdownLink {
    pub udid: String,
    pub device_name: String,
    pub ip: IpAddr,
    pub provider: DirectWifiTcpProvider,
}

/// In-memory session cache of UDIDs where iOS rejected `com.apple.afc` over direct Wi-Fi TCP 62078
/// (standard on iOS 17+/26+ where wireless AFC is served via CoreDevice RSD `com.apple.afc.shim.remote`).
/// Prevents wasting 400ms+ re-probing port 62078 on subsequent File Bridge requests.
fn direct_wifi_afc_blocked_udids() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static BLOCKED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    BLOCKED.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

/// Probes and opens a direct native-OS TCP Wi-Fi `lockdownd` + `AFC` provider (`ip:62078`) for a
/// paired iPhone. Verifies an actual `afc.get_device_info()` read so devices that accept lockdown
/// but close Wi-Fi AFC (iOS 17+/26+) immediately fall back to Wi-Fi CoreDevice RSD cleanly.
pub async fn open_direct_wifi_lockdown_link(
    usbmuxd_addr: &str,
    target_udid: Option<&str>,
) -> Result<(DirectWifiLockdownLink, idevice::services::afc::AfcClient)> {
    let saved = load_saved_wireless_pairings().await;
    if saved.is_empty() {
        return Err(MirraError::DeviceNotFound(
            "Chưa có ghép đôi Wi-Fi. Hãy cắm cáp USB 1 lần và ghép Wi-Fi trước.".into(),
        ));
    }

    let mux = UsbmuxdClient::new(usbmuxd_addr);
    let mut candidates: Vec<(IpAddr, WirelessPairingMeta)> = Vec::new();
    for (_, meta) in &saved {
        if let Some(u) = target_udid {
            if meta.udid != u {
                continue;
            }
        }
        if direct_wifi_afc_blocked_udids()
            .lock()
            .map(|set| set.contains(&meta.udid))
            .unwrap_or(false)
        {
            continue;
        }
        if let Some(ref ip_s) = meta.last_known_ip {
            if let Ok(ip) = ip_s.parse::<IpAddr>() {
                candidates.push((ip, meta.clone()));
            }
        }
    }

    // If no unblocked cached IP exists, check if all matching devices are known RSD-only
    if candidates.is_empty() {
        let any_unblocked = saved.iter().any(|(_, meta)| {
            target_udid.map(|u| u == meta.udid).unwrap_or(true)
                && !direct_wifi_afc_blocked_udids()
                    .lock()
                    .map(|set| set.contains(&meta.udid))
                    .unwrap_or(false)
        });
        if !any_unblocked {
            return Err(MirraError::DeviceNotFound(
                "Thiết bị dùng Wi-Fi CoreDevice RSD (bỏ qua cổng 62078).".into(),
            ));
        }
        let discovered = discover_wireless_coredevices(Duration::from_millis(1200)).await;
        for dev in discovered {
            if let Some(ref meta) = dev.matched_meta {
                if target_udid.map(|u| u == meta.udid).unwrap_or(true) {
                    candidates.push((dev.ip, meta.clone()));
                }
            }
        }
    }

    let mut last_err = None;
    for (ip, mut meta) in candidates {
        let pair_bytes = match mux.read_pair_record_bytes(&meta.udid).await {
            Ok(b) => b,
            Err(e) => {
                last_err = Some(e);
                continue;
            }
        };
        let pairing_file = match PairingFile::from_bytes(&pair_bytes) {
            Ok(pf) => pf,
            Err(e) => {
                last_err = Some(MirraError::Protocol {
                    stage: "file_bridge::parse_pair".into(),
                    message: e.to_string(),
                });
                continue;
            }
        };

        let provider = DirectWifiTcpProvider {
            addr: ip,
            pairing_file: pairing_file.clone(),
            label: meta.host_name.clone(),
            connect_timeout: Duration::from_millis(1500),
        };

        // End-to-end probe: verify BOTH `lockdownd` AND an actual `com.apple.afc` read succeed,
        // returning the verified `AfcClient` directly so callers don't pay a second handshake!
        let probe_ok = tokio::time::timeout(Duration::from_millis(2400), async {
            let mut afc = idevice::services::afc::AfcClient::connect(&provider).await?;
            let _ = afc.get_device_info().await?;
            Ok::<idevice::services::afc::AfcClient, IdeviceError>(afc)
        })
        .await;

        match probe_ok {
            Ok(Ok(afc)) => {
                meta.last_known_ip = Some(ip.to_string());
                persist_wireless_meta(&meta);
                info!(
                    "Direct Wi-Fi TCP 62078 AFC File Bridge verified for {} ({ip}) — zero CdTunnel overhead!",
                    meta.device_name
                );
                return Ok((
                    DirectWifiLockdownLink {
                        udid: meta.udid,
                        device_name: meta.device_name,
                        ip,
                        provider,
                    },
                    afc,
                ));
            }
            Ok(Err(e)) => {
                warn!(
                    "Direct Wi-Fi TCP {ip}:62078 AFC rejected ({e}); caching RSD-first for {} and falling back to Wi-Fi RSD",
                    meta.device_name
                );
                if let Ok(mut set) = direct_wifi_afc_blocked_udids().lock() {
                    set.insert(meta.udid.clone());
                }
                last_err = Some(MirraError::Protocol {
                    stage: "file_bridge::direct_wifi_probe".into(),
                    message: e.to_string(),
                });
            }
            Err(_) => {
                warn!("Direct Wi-Fi TCP {ip}:62078 AFC probe timed out; falling back to Wi-Fi RSD");
                last_err = Some(MirraError::Protocol {
                    stage: "file_bridge::direct_wifi_timeout".into(),
                    message: format!("Timed out probing {ip}:62078"),
                });
            }
        }
    }

    Err(last_err.unwrap_or_else(|| {
        MirraError::DeviceNotFound("Không mở được kết nối Wi-Fi TCP trực tiếp.".into())
    }))
}

/// Connects a TCP socket with `TCP_NODELAY` and larger OS `SO_RCVBUF`/`SO_SNDBUF` buffers
/// to absorb Wi-Fi jitter bursts and boost large-file throughput without adding new dependencies.
pub(crate) async fn connect_tuned_tcp(
    addr: SocketAddr,
    timeout: Duration,
    buf_bytes: u32,
) -> std::io::Result<TcpStream> {
    let socket = match addr {
        SocketAddr::V4(_) => tokio::net::TcpSocket::new_v4()?,
        SocketAddr::V6(_) => tokio::net::TcpSocket::new_v6()?,
    };
    let _ = socket.set_recv_buffer_size(buf_bytes);
    let _ = socket.set_send_buffer_size(buf_bytes);
    let stream = tokio::time::timeout(timeout, socket.connect(addr))
        .await
        .map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::TimedOut, "TCP connect timed out")
        })??;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}
