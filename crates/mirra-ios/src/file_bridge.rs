//! Native iOS File & Media Bridge (`AFC` + `House Arrest` + `installation_proxy`).
//!
//! Supports three prioritized native transports with a 60-second warm session cache:
//! 1. **USB (`usbmuxd`)** — fastest, works without Developer Mode.
//! 2. **Direct Wi-Fi TCP (`ip:62078` via Apple PairRecord)** — native OS TCP (zero `CdTunnel`
//!    userspace TCP overhead), reaching full 5 GHz LAN throughput (~25–45 MB/s) and parallel `/DCIM` scan.
//! 3. **Encrypted Wi-Fi RSD (`RemotePairing` -> `CdTunnel`)** — automatic fallback when port 62078 is closed.

use crate::afc_fast::{
    fast_stream_afc_to_local, fast_stream_local_to_afc, read_afc_file_bounded_fast,
};
use crate::fast_provider::{cache_usb_device_name, cached_usb_device_name, FastUsbmuxdProvider};
use crate::usbmuxd::UsbmuxdClient;
use crate::wireless::{
    open_direct_wifi_lockdown_link, open_wireless_rsd_tunnel, DirectWifiTcpProvider,
    WirelessRsdTunnel,
};
use idevice::provider::IdeviceProvider;
use idevice::services::afc::AfcClient;
use idevice::services::house_arrest::HouseArrestClient;
use idevice::services::installation_proxy::InstallationProxyClient;
use idevice::services::lockdown::LockdownClient;
use idevice::{IdeviceService, RsdService};
use mirra_core::{
    classify_media_kind, is_already_exported_locally, sanitize_remote_name, ConnectionType,
    DeviceStorageInfo, FileBridgeOverview, FileBridgeTransport, FileBridgeTransportMode, MediaItem,
    MirraError, RemoteFileEntry, Result, ShareableApp, TransferDirection, TransferProgress,
    TransferSummary,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Notify, Semaphore};
use tokio::task::JoinSet;
use tracing::{debug, info, warn};

const FAST_CHUNK_BYTES: usize = 1024 * 1024; // 1 MiB for native OS TCP (USB & Direct Wi-Fi)
const TUNNEL_CHUNK_BYTES: usize = 512 * 1024; // 512 KiB for userspace CdTunnel Wi-Fi RSD (2x fewer RTTs)
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(120);
const WARM_SESSION_TTL: Duration = Duration::from_secs(60);
const MAX_PARALLEL_DCIM_WORKERS: usize = 4;
const MAX_PARALLEL_EXPORT_WORKERS: usize = 3;
const MAX_PARALLEL_UPLOAD_WORKERS: usize = 2;
const THUMB_VARIANTS: [&str; 5] = ["5005.JPG", "5003.JPG", "5001.JPG", "5005.jpg", "5003.jpg"];
static PREFERRED_THUMB_VARIANT: AtomicUsize = AtomicUsize::new(0);
/// Number of newest `/DCIM` items to fetch full size/date metadata for during Wi-Fi RSD Fast-Scan.
/// Keeps Wi-Fi overview load under ~2–3 seconds even on libraries with 2,000+ photos while listing
/// every single photo & video so older items remain previewable and downloadable.
const WIFI_FAST_STAT_LIMIT: usize = 150;
/// On USB / Direct Wi-Fi, libraries up to this count fetch full metadata for every file (~0.7s).
/// Above this threshold (e.g. 10,000–50,000 photos), only the newest `USB_FAST_STAT_LIMIT` items
/// are stat-ed upfront so the `Tệp tin` tab still opens in under ~1 second.
const USB_FULL_STAT_THRESHOLD: usize = 2_000;
const USB_FAST_STAT_LIMIT: usize = 1_000;

enum BridgeLink {
    Usb {
        provider: Arc<FastUsbmuxdProvider>,
        device_name: String,
    },
    WifiDirect {
        provider: Arc<DirectWifiTcpProvider>,
        device_name: String,
    },
    WifiRsd {
        tunnel: Box<WirelessRsdTunnel>,
    },
}

impl BridgeLink {
    fn transport(&self) -> FileBridgeTransport {
        match self {
            Self::Usb { .. } => FileBridgeTransport::Usb,
            Self::WifiDirect { .. } | Self::WifiRsd { .. } => FileBridgeTransport::Wifi,
        }
    }

    fn transport_detail_vi(&self) -> &'static str {
        match self {
            Self::Usb { .. } => "Cáp USB tốc độ cao",
            Self::WifiDirect { .. } => "Wi-Fi trực tiếp tốc độ cao",
            Self::WifiRsd { .. } => "Wi-Fi mã hóa tốc độ cao",
        }
    }

    fn chunk_bytes(&self) -> usize {
        match self {
            Self::Usb { .. } | Self::WifiDirect { .. } => FAST_CHUNK_BYTES,
            Self::WifiRsd { .. } => TUNNEL_CHUNK_BYTES,
        }
    }

    fn download_pipeline_depth(&self) -> usize {
        match self {
            Self::Usb { .. } | Self::WifiDirect { .. } => 3,
            Self::WifiRsd { .. } => 2,
        }
    }

    fn upload_pipeline_depth(&self) -> usize {
        match self {
            Self::Usb { .. } | Self::WifiDirect { .. } => 2,
            Self::WifiRsd { .. } => 2,
        }
    }

    fn device_name(&self) -> &str {
        match self {
            Self::Usb { device_name, .. } | Self::WifiDirect { device_name, .. } => device_name,
            Self::WifiRsd { tunnel } => &tunnel.device_name,
        }
    }

    fn parallel_provider(&self) -> Option<ParallelAfcProvider> {
        match self {
            Self::Usb { provider, .. } => Some(ParallelAfcProvider::Usb(Arc::clone(provider))),
            Self::WifiDirect { provider, .. } => {
                Some(ParallelAfcProvider::WifiDirect(Arc::clone(provider)))
            }
            Self::WifiRsd { .. } => None,
        }
    }

    async fn connect_afc(&mut self) -> Result<AfcClient> {
        match self {
            Self::Usb { provider, .. } => {
                AfcClient::connect(provider.as_ref())
                    .await
                    .map_err(|e| MirraError::Protocol {
                        stage: "file_bridge::afc_usb".into(),
                        message: format!("Không mở được kênh ảnh/tệp USB: {e}"),
                    })
            }
            Self::WifiDirect { provider, .. } => AfcClient::connect(provider.as_ref())
                .await
                .map_err(|e| MirraError::Protocol {
                    stage: "file_bridge::afc_wifi_direct".into(),
                    message: format!("Không mở được kênh ảnh/tệp Wi-Fi trực tiếp: {e}"),
                }),
            Self::WifiRsd { tunnel } => {
                AfcClient::connect_rsd(&mut tunnel.adapter, &mut tunnel.rsd)
                    .await
                    .map_err(|e| MirraError::Protocol {
                        stage: "file_bridge::afc_wifi_rsd".into(),
                        message: format!("Không mở được kênh ảnh/tệp Wi-Fi: {e}"),
                    })
            }
        }
    }

    async fn connect_house_arrest(&mut self, bundle_id: &str) -> Result<AfcClient> {
        let ha = match self {
            Self::Usb { provider, .. } => HouseArrestClient::connect(provider.as_ref())
                .await
                .map_err(|e| MirraError::Protocol {
                    stage: "file_bridge::house_arrest_usb".into(),
                    message: format!("Không mở được chia sẻ tệp ứng dụng qua USB: {e}"),
                })?,
            Self::WifiDirect { provider, .. } => HouseArrestClient::connect(provider.as_ref())
                .await
                .map_err(|e| MirraError::Protocol {
                    stage: "file_bridge::house_arrest_wifi_direct".into(),
                    message: format!("Không mở được chia sẻ tệp ứng dụng qua Wi-Fi trực tiếp: {e}"),
                })?,
            Self::WifiRsd { tunnel } => {
                HouseArrestClient::connect_rsd(&mut tunnel.adapter, &mut tunnel.rsd)
                    .await
                    .map_err(|e| MirraError::Protocol {
                        stage: "file_bridge::house_arrest_wifi_rsd".into(),
                        message: format!("Không mở được chia sẻ tệp ứng dụng qua Wi-Fi: {e}"),
                    })?
            }
        };
        ha.vend_documents(bundle_id)
            .await
            .map_err(|e| MirraError::Protocol {
                stage: "file_bridge::vend_documents".into(),
                message: format!("Ứng dụng '{bundle_id}' không cho phép truy cập thư mục Tệp: {e}"),
            })
    }

    async fn connect_installation_proxy(&mut self) -> Result<InstallationProxyClient> {
        match self {
            Self::Usb { provider, .. } => InstallationProxyClient::connect(provider.as_ref())
                .await
                .map_err(|e| MirraError::Protocol {
                    stage: "file_bridge::install_proxy_usb".into(),
                    message: e.to_string(),
                }),
            Self::WifiDirect { provider, .. } => {
                InstallationProxyClient::connect(provider.as_ref())
                    .await
                    .map_err(|e| MirraError::Protocol {
                        stage: "file_bridge::install_proxy_wifi_direct".into(),
                        message: e.to_string(),
                    })
            }
            Self::WifiRsd { tunnel } => {
                InstallationProxyClient::connect_rsd(&mut tunnel.adapter, &mut tunnel.rsd)
                    .await
                    .map_err(|e| MirraError::Protocol {
                        stage: "file_bridge::install_proxy_wifi_rsd".into(),
                        message: e.to_string(),
                    })
            }
        }
    }
}

#[derive(Clone)]
enum ParallelAfcProvider {
    Usb(Arc<FastUsbmuxdProvider>),
    WifiDirect(Arc<DirectWifiTcpProvider>),
}

impl ParallelAfcProvider {
    async fn connect_afc(&self) -> Result<AfcClient> {
        match self {
            Self::Usb(p) => AfcClient::connect(p.as_ref()).await,
            Self::WifiDirect(p) => AfcClient::connect(p.as_ref()).await,
        }
        .map_err(|e| MirraError::Protocol {
            stage: "file_bridge::parallel_afc".into(),
            message: e.to_string(),
        })
    }

    async fn connect_house_arrest(&self, bundle_id: &str) -> Result<AfcClient> {
        let ha = match self {
            Self::Usb(p) => HouseArrestClient::connect(p.as_ref()).await,
            Self::WifiDirect(p) => HouseArrestClient::connect(p.as_ref()).await,
        }
        .map_err(|e| MirraError::Protocol {
            stage: "file_bridge::parallel_house_arrest".into(),
            message: e.to_string(),
        })?;
        ha.vend_documents(bundle_id)
            .await
            .map_err(|e| MirraError::Protocol {
                stage: "file_bridge::parallel_vend_documents".into(),
                message: e.to_string(),
            })
    }
}

struct WarmBridgeSession {
    mode: FileBridgeTransportMode,
    target_udid: Option<String>,
    link: BridgeLink,
    warm_afc: Option<AfcClient>,
    warm_house_arrest: HashMap<String, AfcClient>,
    last_used: Instant,
}

impl WarmBridgeSession {
    async fn take_or_connect_house_arrest(&mut self, bundle_id: &str) -> Result<AfcClient> {
        if let Some(existing) = self.warm_house_arrest.remove(bundle_id) {
            return Ok(existing);
        }
        self.link.connect_house_arrest(bundle_id).await
    }

    fn return_house_arrest(&mut self, bundle_id: &str, afc: AfcClient) {
        // Keep at most 4 warm app containers to respect iOS `afcd` FD limits
        if self.warm_house_arrest.len() >= 4 && !self.warm_house_arrest.contains_key(bundle_id) {
            if let Some(oldest_key) = self.warm_house_arrest.keys().next().cloned() {
                self.warm_house_arrest.remove(&oldest_key);
            }
        }
        self.warm_house_arrest.insert(bundle_id.to_string(), afc);
    }
}

fn warm_session_pool() -> &'static Mutex<Option<WarmBridgeSession>> {
    static POOL: OnceLock<Mutex<Option<WarmBridgeSession>>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(None))
}

fn warm_session_notify() -> &'static Notify {
    static NOTIFY: OnceLock<Notify> = OnceLock::new();
    NOTIFY.get_or_init(Notify::new)
}

static WARM_SESSION_CHECKED_OUT: AtomicBool = AtomicBool::new(false);

/// Evicts any cached warm File Bridge connection (called on manual Refresh or transport mode switch).
pub async fn invalidate_file_bridge_cache() {
    let mut guard = warm_session_pool().lock().await;
    *guard = None;
}

async fn acquire_warm_session(
    usbmuxd_addr: &str,
    target_udid: Option<&str>,
    mode: FileBridgeTransportMode,
    force_fresh: bool,
) -> Result<WarmBridgeSession> {
    if !force_fresh {
        // Try immediate checkout; if a cancelling background thumbnail worker currently holds
        // the warm session, wait briefly (<= 250ms) for graceful handoff instead of paying a
        // 2-4s cold Wi-Fi RSD reconnect!
        for wait_try in 0..2 {
            let notified = warm_session_notify().notified();
            {
                let mut guard = warm_session_pool().lock().await;
                if let Some(sess) = guard.take() {
                    let same_mode = sess.mode == mode;
                    let same_udid = sess.target_udid.as_deref() == target_udid;
                    if same_mode && same_udid && sess.last_used.elapsed() < WARM_SESSION_TTL {
                        WARM_SESSION_CHECKED_OUT.store(true, Ordering::Release);
                        return Ok(sess);
                    }
                }
            }
            if wait_try == 0 && WARM_SESSION_CHECKED_OUT.load(Ordering::Acquire) {
                let _ = tokio::time::timeout(Duration::from_millis(250), notified).await;
            } else {
                break;
            }
        }
    } else {
        invalidate_file_bridge_cache().await;
    }

    let (link, probed_afc) = open_best_bridge_link(usbmuxd_addr, target_udid, mode).await?;
    WARM_SESSION_CHECKED_OUT.store(true, Ordering::Release);
    Ok(WarmBridgeSession {
        mode,
        target_udid: target_udid.map(ToOwned::to_owned),
        link,
        warm_afc: probed_afc,
        warm_house_arrest: HashMap::new(),
        last_used: Instant::now(),
    })
}

async fn return_warm_session(mut sess: WarmBridgeSession) {
    sess.last_used = Instant::now();
    {
        let mut guard = warm_session_pool().lock().await;
        *guard = Some(sess);
    }
    WARM_SESSION_CHECKED_OUT.store(false, Ordering::Release);
    warm_session_notify().notify_one();
}

/// Connects to the best available iPhone transport respecting `mode` (`Auto`, `Usb`, `Wifi`).
async fn open_best_bridge_link(
    usbmuxd_addr: &str,
    target_udid: Option<&str>,
    mode: FileBridgeTransportMode,
) -> Result<(BridgeLink, Option<AfcClient>)> {
    if matches!(
        mode,
        FileBridgeTransportMode::Auto | FileBridgeTransportMode::Usb
    ) {
        let mux = UsbmuxdClient::new(usbmuxd_addr);
        if let Ok(devs) = mux.list_devices().await {
            let usb_match = devs.into_iter().find(|d| {
                d.connection_type == ConnectionType::Usb
                    && target_udid.map(|u| u == d.udid).unwrap_or(true)
            });
            if let Some(d) = usb_match {
                let provider =
                    Arc::new(FastUsbmuxdProvider::new(usbmuxd_addr, &d.udid, d.device_id));
                let device_name = if let Some(cached) = cached_usb_device_name(&d.udid) {
                    cached
                } else {
                    let queried = query_usb_device_name(provider.as_ref())
                        .await
                        .unwrap_or_else(|| "iPhone".to_string());
                    cache_usb_device_name(&d.udid, &queried);
                    queried
                };
                return Ok((
                    BridgeLink::Usb {
                        provider,
                        device_name,
                    },
                    None,
                ));
            }
        }
        if mode == FileBridgeTransportMode::Usb {
            return Err(MirraError::DeviceNotFound(
                "Chưa thấy iPhone qua cáp USB. Hãy cắm cáp (bấm Tin cậy) hoặc đổi sang Tự động / Wi-Fi."
                    .into(),
            ));
        }
    }

    // Wi-Fi Tier 1: Direct native-OS TCP (`ip:62078`) — zero CdTunnel overhead (~25-45 MB/s)!
    if let Ok((direct, probed_afc)) =
        open_direct_wifi_lockdown_link(usbmuxd_addr, target_udid).await
    {
        return Ok((
            BridgeLink::WifiDirect {
                provider: Arc::new(direct.provider),
                device_name: direct.device_name,
            },
            Some(probed_afc),
        ));
    }

    // Wi-Fi Tier 2: Encrypted CoreDevice RSD tunnel fallback
    match open_wireless_rsd_tunnel(None, target_udid).await {
        Ok(tunnel) => Ok((
            BridgeLink::WifiRsd {
                tunnel: Box::new(tunnel),
            },
            None,
        )),
        Err(e) => Err(MirraError::DeviceNotFound(format!(
            "Chưa kết nối được iPhone qua Wi-Fi. Hãy đảm bảo đã ghép Wi-Fi, cùng mạng và màn hình iPhone đang sáng (hoặc cắm cáp USB). ({e})"
        ))),
    }
}

async fn query_usb_device_name(provider: &dyn IdeviceProvider) -> Option<String> {
    let pf = provider.get_pairing_file().await.ok()?;
    let mut lockdown = LockdownClient::connect(provider).await.ok()?;
    lockdown.start_session(&pf).await.ok()?;
    lockdown
        .get_value(Some("DeviceName"), None)
        .await
        .ok()
        .and_then(|v| v.as_string().map(ToOwned::to_owned))
}

/// Loads device storage info, flattened newest-first `/DCIM` photos & videos (using up to 4
/// parallel AFC workers on USB / Direct Wi-Fi!), and all shareable apps (`UIFileSharingEnabled`).
pub async fn load_file_bridge_overview(
    usbmuxd_addr: &str,
    target_udid: Option<&str>,
    mode: FileBridgeTransportMode,
) -> Result<FileBridgeOverview> {
    let mut sess = acquire_warm_session(usbmuxd_addr, target_udid, mode, true).await?;
    let transport = sess.link.transport();
    let transport_detail_vi = sess.link.transport_detail_vi().to_string();
    let device_name = sess.link.device_name().to_string();

    let mut afc = sess.link.connect_afc().await?;
    let (total_bytes, free_bytes) = match afc.get_device_info().await {
        Ok(info) => (info.total_bytes as u64, info.free_bytes as u64),
        Err(e) => {
            warn!("AFC get_device_info failed: {e}");
            (0, 0)
        }
    };

    // Fetch shareable apps FIRST (~0.2s single RPC) before scanning `/DCIM` so `Ứng dụng` is
    // always populated cleanly even on large Wi-Fi photo libraries.
    let apps = match sess.link.connect_installation_proxy().await {
        Ok(mut proxy) => list_file_sharing_apps(&mut proxy).await,
        Err(e) => {
            warn!("installation_proxy unavailable for app list: {e}");
            Vec::new()
        }
    };

    let (media, afc_healthy) = if let Some(parallel) = sess.link.parallel_provider() {
        (scan_dcim_media_parallel(&mut afc, parallel).await, true)
    } else {
        scan_dcim_media_fast_wifi(&mut afc).await
    };
    if afc_healthy {
        sess.warm_afc = Some(afc);
    }

    info!(
        "File Bridge overview loaded via {} ({}): {} media items, {} shareable apps",
        transport.label_vi(),
        transport_detail_vi,
        media.len(),
        apps.len()
    );

    return_warm_session(sess).await;

    Ok(FileBridgeOverview {
        storage: DeviceStorageInfo {
            total_bytes,
            free_bytes,
            transport,
            transport_detail_vi,
            device_name,
        },
        media,
        apps,
    })
}

async fn scan_dcim_media_parallel(
    afc: &mut AfcClient,
    provider: ParallelAfcProvider,
) -> Vec<MediaItem> {
    let Ok(top_dirs) = afc.list_dir("/DCIM").await else {
        return Vec::new();
    };
    let mut subdirs: Vec<String> = top_dirs
        .into_iter()
        .filter(|d| d != "." && d != ".." && !d.starts_with('.'))
        .collect();
    // Newest Apple DCIM folders first (e.g. 115APPLE -> ... -> 100APPLE)
    subdirs.sort_by(|a, b| b.cmp(a));

    // Phase 1: Fast directory listing across all `/DCIM/*` folders (~5–50 RPCs total, < 50ms on USB)
    let mut raw_entries: Vec<(String, String, mirra_core::MediaKind)> = Vec::new();
    for dir_name in subdirs {
        let subdir = format!("/DCIM/{dir_name}");
        let Ok(mut entries) = afc.list_dir(&subdir).await else {
            continue;
        };
        entries.sort_by(|a, b| b.cmp(a));
        for name in entries {
            if name == "." || name == ".." {
                continue;
            }
            let Some(kind) = classify_media_kind(&name) else {
                continue;
            };
            raw_entries.push((format!("{subdir}/{name}"), name, kind));
        }
    }

    if raw_entries.is_empty() {
        return Vec::new();
    }

    // Decide how many newest items to `get_file_info` upfront:
    // - <= 2,000 items: full stat for every photo/video (~0.7s on USB)
    // - > 2,000 items (e.g. 10k–50k): stat newest 1,000 items in parallel (~0.4s) + lazy tail!
    let stat_limit = if raw_entries.len() <= USB_FULL_STAT_THRESHOLD {
        raw_entries.len()
    } else {
        USB_FAST_STAT_LIMIT.min(raw_entries.len())
    };
    let lazy_tail = raw_entries.split_off(stat_limit);

    // Phase 2: Fan out the upfront `get_file_info` batch across up to 4 parallel AFC workers.
    // Any batch whose worker failed to connect is returned as `Err(chunk)` and recovered on `afc`
    // so we NEVER silently lose 25% of photos!
    let chunk_len = stat_limit.div_ceil(MAX_PARALLEL_DCIM_WORKERS).max(1);
    let sem = Arc::new(Semaphore::new(MAX_PARALLEL_DCIM_WORKERS));
    let mut set = JoinSet::new();
    let mut iter = raw_entries.into_iter();
    loop {
        let chunk: Vec<_> = iter.by_ref().take(chunk_len).collect();
        if chunk.is_empty() {
            break;
        }
        let permit_sem = Arc::clone(&sem);
        let prov = provider.clone();
        set.spawn(async move {
            let Ok(_permit) = permit_sem.acquire_owned().await else {
                return Err(chunk);
            };
            let Ok(mut worker_afc) = prov.connect_afc().await else {
                return Err(chunk);
            };
            let mut out = Vec::with_capacity(chunk.len());
            for (full_path, name, kind) in chunk {
                let Ok(info) = worker_afc.get_file_info(&full_path).await else {
                    continue;
                };
                if info.st_ifmt != "S_IFREG" {
                    continue;
                }
                let modified_unix = info.modified.and_utc().timestamp();
                let modified_label = info.modified.format("%d/%m/%Y %H:%M").to_string();
                out.push(MediaItem {
                    remote_path: full_path,
                    name,
                    size_bytes: info.size as u64,
                    modified_unix,
                    modified_label,
                    kind,
                });
            }
            Ok(out)
        });
    }

    let mut all_items = Vec::with_capacity(stat_limit + lazy_tail.len());
    let mut failed_batches = Vec::new();
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Ok(mut chunk)) => all_items.append(&mut chunk),
            Ok(Err(chunk)) => failed_batches.push(chunk),
            Err(_) => {}
        }
    }
    for chunk in failed_batches {
        for (full_path, name, kind) in chunk {
            let Ok(info) = afc.get_file_info(&full_path).await else {
                continue;
            };
            if info.st_ifmt != "S_IFREG" {
                continue;
            }
            let modified_unix = info.modified.and_utc().timestamp();
            let modified_label = info.modified.format("%d/%m/%Y %H:%M").to_string();
            all_items.push(MediaItem {
                remote_path: full_path,
                name,
                size_bytes: info.size as u64,
                modified_unix,
                modified_label,
                kind,
            });
        }
    }
    sort_media_newest_first(&mut all_items);

    for (full_path, name, kind) in lazy_tail {
        all_items.push(MediaItem {
            remote_path: full_path,
            name,
            size_bytes: 0,
            modified_unix: 0,
            modified_label: String::new(),
            kind,
        });
    }
    all_items
}

/// Fast Wi-Fi RSD `/DCIM` scanner:
/// 1. Lists `/DCIM` and every `/DCIM/10xAPPLE` folder (~5–10 RPCs total, ~0.3s) so ALL photos &
///    videos appear immediately, sorted newest-folder / newest-filename first.
/// 2. Calls `get_file_info` only for the newest `WIFI_FAST_STAT_LIMIT` (150) items (~1.5–2.5s)
///    so Wi-Fi never stalls or times out after 2 minutes on 2,000+ photo libraries.
async fn scan_dcim_media_fast_wifi(afc: &mut AfcClient) -> (Vec<MediaItem>, bool) {
    let Ok(top_dirs) = afc.list_dir("/DCIM").await else {
        return (Vec::new(), false);
    };
    let mut subdirs: Vec<String> = top_dirs
        .into_iter()
        .filter(|d| d != "." && d != ".." && !d.starts_with('.'))
        .collect();
    // Newest Apple DCIM folders first (e.g. 105APPLE -> 104APPLE -> ... -> 100APPLE)
    subdirs.sort_by(|a, b| b.cmp(a));

    let mut raw_entries: Vec<(String, String, mirra_core::MediaKind)> = Vec::new();
    for dir_name in subdirs {
        let subdir = format!("/DCIM/{dir_name}");
        let Ok(mut entries) = afc.list_dir(&subdir).await else {
            continue;
        };
        entries.sort_by(|a, b| b.cmp(a));
        for name in entries {
            if name == "." || name == ".." {
                continue;
            }
            let Some(kind) = classify_media_kind(&name) else {
                continue;
            };
            raw_entries.push((format!("{subdir}/{name}"), name, kind));
        }
    }

    let mut items = Vec::with_capacity(raw_entries.len());
    let mut stat_count = 0usize;
    let mut stat_broken = false;

    for (full_path, name, kind) in raw_entries {
        if !stat_broken && stat_count < WIFI_FAST_STAT_LIMIT {
            match afc.get_file_info(&full_path).await {
                Ok(info) => {
                    if info.st_ifmt != "S_IFREG" {
                        continue;
                    }
                    let modified_unix = info.modified.and_utc().timestamp();
                    let modified_label = info.modified.format("%d/%m/%Y %H:%M").to_string();
                    items.push(MediaItem {
                        remote_path: full_path,
                        name,
                        size_bytes: info.size as u64,
                        modified_unix,
                        modified_label,
                        kind,
                    });
                    stat_count += 1;
                    continue;
                }
                Err(e) => {
                    warn!(
                        "Wi-Fi Fast-Scan get_file_info stopped at item #{stat_count} ({e}); keeping remaining filenames"
                    );
                    stat_broken = true;
                }
            }
        }
        items.push(MediaItem {
            remote_path: full_path,
            name,
            size_bytes: 0,
            modified_unix: 0,
            modified_label: String::new(),
            kind,
        });
    }

    // Sort the detailed newest prefix by exact capture timestamp while preserving newest-filename
    // order for the lazy older tail underneath.
    if stat_count > 1 {
        let prefix_len = stat_count.min(items.len());
        sort_media_newest_first(&mut items[..prefix_len]);
    }
    (items, !stat_broken)
}

fn sort_media_newest_first(items: &mut [MediaItem]) {
    items.sort_by(|a, b| {
        b.modified_unix
            .cmp(&a.modified_unix)
            .then_with(|| b.name.cmp(&a.name))
    });
}

async fn list_file_sharing_apps(proxy: &mut InstallationProxyClient) -> Vec<ShareableApp> {
    let Ok(apps_map) = proxy.get_apps(Some("User"), None).await else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (bundle_id, val) in apps_map {
        let Some(dict) = val.as_dictionary() else {
            continue;
        };
        let sharing_enabled = dict
            .get("UIFileSharingEnabled")
            .and_then(|v| v.as_boolean())
            .unwrap_or(false);
        if !sharing_enabled {
            continue;
        }
        let display_name = dict
            .get("CFBundleDisplayName")
            .and_then(|v| v.as_string())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                dict.get("CFBundleName")
                    .and_then(|v| v.as_string())
                    .filter(|s| !s.trim().is_empty())
            })
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                bundle_id
                    .rsplit('.')
                    .next()
                    .unwrap_or(&bundle_id)
                    .to_string()
            });
        out.push(ShareableApp {
            bundle_id,
            display_name,
        });
    }
    out.sort_by(|a, b| {
        a.display_name
            .to_lowercase()
            .cmp(&b.display_name.to_lowercase())
    });
    out
}

/// Normalizes any relative path inside an app's `House Arrest` container so it is strictly
/// rooted under `/Documents`.
pub fn normalize_documents_path(raw: &str) -> String {
    let trimmed = raw.trim().replace('\\', "/");
    let stripped = trimmed
        .trim_start_matches('/')
        .strip_prefix("Documents")
        .unwrap_or(trimmed.trim_start_matches('/'))
        .trim_start_matches('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in stripped.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            valid => parts.push(valid),
        }
    }
    if parts.is_empty() {
        "/Documents".to_string()
    } else {
        format!("/Documents/{}", parts.join("/"))
    }
}

/// Joins a child name onto a `/Documents/...` base directory safely.
pub fn join_documents_path(parent: &str, child_name: &str) -> Option<String> {
    let clean = sanitize_remote_name(child_name)?;
    let base = normalize_documents_path(parent);
    Some(format!("{base}/{clean}"))
}

/// Lists all files & folders inside an app's `/Documents` (reuses cached HouseArrest session).
pub async fn list_app_documents(
    usbmuxd_addr: &str,
    target_udid: Option<&str>,
    mode: FileBridgeTransportMode,
    bundle_id: &str,
    rel_dir: &str,
) -> Result<Vec<RemoteFileEntry>> {
    let dir_path = normalize_documents_path(rel_dir);
    for attempt in 0..2 {
        let mut sess = acquire_warm_session(usbmuxd_addr, target_udid, mode, attempt > 0).await?;
        let mut afc = match sess.take_or_connect_house_arrest(bundle_id).await {
            Ok(a) => a,
            Err(e) if attempt == 0 => {
                warn!("Warm session house_arrest connect failed ({e}); reconnecting once...");
                continue;
            }
            Err(e) => return Err(e),
        };
        match list_app_documents_on_afc(&mut afc, &dir_path).await {
            Ok(entries) => {
                sess.return_house_arrest(bundle_id, afc);
                return_warm_session(sess).await;
                return Ok(entries);
            }
            Err(e) if attempt == 0 => {
                warn!("Warm session list_app_documents failed ({e}); reconnecting once...");
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

async fn list_app_documents_on_afc(
    afc: &mut AfcClient,
    dir_path: &str,
) -> Result<Vec<RemoteFileEntry>> {
    let names = match afc.list_dir(dir_path).await {
        Ok(list) => list,
        Err(_) if dir_path == "/Documents/Mirra" => {
            // Auto-create the dedicated `/Documents/Mirra` folder on first open so the user
            // always lands in a clean, ready-to-use `Mirra` folder without manual setup.
            let _ = afc.mk_dir(dir_path).await;
            afc.list_dir(dir_path)
                .await
                .map_err(|e| MirraError::Protocol {
                    stage: "file_bridge::list_dir".into(),
                    message: format!("Không đọc được thư mục {dir_path}: {e}"),
                })?
        }
        Err(e) => {
            return Err(MirraError::Protocol {
                stage: "file_bridge::list_dir".into(),
                message: format!("Không đọc được thư mục {dir_path}: {e}"),
            })
        }
    };

    let mut entries = Vec::new();
    for name in names {
        if name == "." || name == ".." || name.starts_with('.') {
            continue;
        }
        let full_path = format!("{dir_path}/{name}");
        let Ok(info) = afc.get_file_info(&full_path).await else {
            continue;
        };
        let is_dir = info.st_ifmt == "S_IFDIR";
        let modified_unix = info.modified.and_utc().timestamp();
        let modified_label = info.modified.format("%d/%m/%Y %H:%M").to_string();
        entries.push(RemoteFileEntry {
            path: full_path,
            name,
            is_dir,
            size_bytes: if is_dir { 0 } else { info.size as u64 },
            modified_unix,
            modified_label,
        });
    }

    entries.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            if a.is_dir {
                a.name.to_lowercase().cmp(&b.name.to_lowercase())
            } else {
                b.modified_unix
                    .cmp(&a.modified_unix)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            }
        })
    });
    Ok(entries)
}

/// Creates a new subfolder inside an app's `/Documents` directory.
pub async fn create_app_folder(
    usbmuxd_addr: &str,
    target_udid: Option<&str>,
    mode: FileBridgeTransportMode,
    bundle_id: &str,
    parent_dir: &str,
    folder_name: &str,
) -> Result<String> {
    let target = join_documents_path(parent_dir, folder_name).ok_or_else(|| {
        MirraError::Other(
            "Tên thư mục không hợp lệ (không được để trống hoặc chứa ký tự đặc biệt).".into(),
        )
    })?;
    for attempt in 0..2 {
        let mut sess = acquire_warm_session(usbmuxd_addr, target_udid, mode, attempt > 0).await?;
        let mut afc = match sess.take_or_connect_house_arrest(bundle_id).await {
            Ok(a) => a,
            Err(e) if attempt == 0 => {
                warn!("Warm session create_app_folder connect failed ({e}); retrying once...");
                continue;
            }
            Err(e) => return Err(e),
        };
        let res = afc.mk_dir(&target).await.map_err(|e| MirraError::Protocol {
            stage: "file_bridge::mk_dir".into(),
            message: format!("Không tạo được thư mục mới: {e}"),
        });
        match res {
            Ok(()) => {
                sess.return_house_arrest(bundle_id, afc);
                return_warm_session(sess).await;
                return Ok(target);
            }
            Err(e) if attempt == 0 => {
                warn!("Warm session create_app_folder failed ({e}); retrying once...");
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// Deletes a file or directory strictly inside an app's `/Documents/...` container.
pub async fn delete_app_entry(
    usbmuxd_addr: &str,
    target_udid: Option<&str>,
    mode: FileBridgeTransportMode,
    bundle_id: &str,
    remote_path: &str,
    is_dir: bool,
) -> Result<()> {
    let clean = normalize_documents_path(remote_path);
    if clean == "/Documents" {
        return Err(MirraError::Other(
            "Không được phép xóa thư mục gốc Documents.".into(),
        ));
    }
    for attempt in 0..2 {
        let mut sess = acquire_warm_session(usbmuxd_addr, target_udid, mode, attempt > 0).await?;
        let mut afc = match sess.take_or_connect_house_arrest(bundle_id).await {
            Ok(a) => a,
            Err(e) if attempt == 0 => {
                warn!("Warm session delete_app_entry connect failed ({e}); retrying once...");
                continue;
            }
            Err(e) => return Err(e),
        };
        let r = if is_dir {
            afc.remove_all(&clean).await
        } else {
            afc.remove(&clean).await
        };
        let res = r.map_err(|e| MirraError::Protocol {
            stage: "file_bridge::delete".into(),
            message: format!("Không xóa được mục đã chọn: {e}"),
        });
        match res {
            Ok(()) => {
                sess.return_house_arrest(bundle_id, afc);
                return_warm_session(sess).await;
                return Ok(());
            }
            Err(e) if attempt == 0 => {
                warn!("Warm session delete_app_entry failed ({e}); retrying once...");
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// Exports selected (or all new) original photos & videos from iPhone `/DCIM` to `dest_dir`.
/// Uses pipelined AFC I/O with overlapped disk writes and up to 3 parallel AFC workers on USB /
/// Direct Wi-Fi for multi-file batches.
#[allow(clippy::too_many_arguments)]
pub async fn export_dcim_media<F>(
    usbmuxd_addr: &str,
    target_udid: Option<&str>,
    mode: FileBridgeTransportMode,
    items: &[MediaItem],
    dest_dir: &Path,
    skip_existing: bool,
    cancel: Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<TransferSummary>
where
    F: FnMut(TransferProgress),
{
    tokio::fs::create_dir_all(dest_dir)
        .await
        .map_err(MirraError::Io)?;
    let mut sess = acquire_warm_session(usbmuxd_addr, target_udid, mode, false).await?;
    let chunk_size = sess.link.chunk_bytes();
    let pipe_depth = sess.link.download_pipeline_depth();
    let parallel_prov = sess.link.parallel_provider();
    let mut afc = match sess.warm_afc.take() {
        Some(existing) => existing,
        None => sess.link.connect_afc().await?,
    };

    let files_total = items.len();
    let bytes_total: u64 = items.iter().map(|i| i.size_bytes).sum();
    let started = Instant::now();
    let mut speed_est = SpeedEstimator::new(started);

    // Offload local skip-existing metadata sweep off the Tokio worker thread!
    let dest_owned = dest_dir.to_path_buf();
    let items_owned: Vec<MediaItem> = items.to_vec();
    let (to_download, mut files_skipped, skipped_bytes) = tokio::task::spawn_blocking(move || {
        let mut pending = Vec::with_capacity(items_owned.len());
        let mut skipped = 0usize;
        let mut s_bytes = 0u64;
        for item in items_owned {
            let safe_name =
                sanitize_remote_name(&item.name).unwrap_or_else(|| "media.bin".to_string());
            let final_path = dest_owned.join(&safe_name);
            if skip_existing && is_already_exported_locally(&final_path, item.size_bytes) {
                skipped += 1;
                s_bytes = s_bytes.saturating_add(item.size_bytes);
            } else {
                pending.push((item, safe_name, final_path));
            }
        }
        (pending, skipped, s_bytes)
    })
    .await
    .map_err(|e| MirraError::Other(format!("Export plan scan error: {e}")))?;

    let mut files_done = files_skipped;
    let mut files_transferred = 0usize;
    let mut bytes_done = skipped_bytes;
    let mut bytes_transferred = 0u64;
    let mut cancelled = false;

    if to_download.len() >= 2 && parallel_prov.is_some() {
        let prov = parallel_prov.unwrap();
        let worker_count = to_download.len().min(MAX_PARALLEL_EXPORT_WORKERS);
        let work_queue = Arc::new(Mutex::new(std::collections::VecDeque::from(to_download)));
        let shared_bytes_done = Arc::new(AtomicU64::new(bytes_done));
        let shared_bytes_tx = Arc::new(AtomicU64::new(0));
        let shared_files_done = Arc::new(AtomicUsize::new(files_done));
        let shared_files_tx = Arc::new(AtomicUsize::new(0));
        let shared_current = Arc::new(std::sync::Mutex::new(String::new()));
        let (prog_tx, mut prog_rx) = tokio::sync::mpsc::channel::<()>(16);

        let mut workers: JoinSet<Result<(Option<AfcClient>, bool)>> = JoinSet::new();
        let mut primary_afc = Some(afc);

        for w_idx in 0..worker_count {
            let q = Arc::clone(&work_queue);
            let prov_c = prov.clone();
            let dest_c = dest_dir.to_path_buf();
            let cancel_c = Arc::clone(&cancel);
            let b_done = Arc::clone(&shared_bytes_done);
            let b_tx = Arc::clone(&shared_bytes_tx);
            let f_done = Arc::clone(&shared_files_done);
            let f_tx = Arc::clone(&shared_files_tx);
            let cur_name = Arc::clone(&shared_current);
            let p_tx = prog_tx.clone();
            let mut local_afc = if w_idx == 0 { primary_afc.take() } else { None };

            workers.spawn(async move {
                let mut client = match local_afc.take() {
                    Some(c) => c,
                    None => match prov_c.connect_afc().await {
                        Ok(c) => c,
                        Err(_) => return Ok((None, false)),
                    },
                };
                let mut was_cancelled = false;
                loop {
                    if cancel_c.load(Ordering::Relaxed) {
                        was_cancelled = true;
                        break;
                    }
                    let next_item = { q.lock().await.pop_front() };
                    let Some((item, safe_name, final_path)) = next_item else {
                        break;
                    };
                    if let Ok(mut guard) = cur_name.lock() {
                        *guard = item.name.clone();
                    }
                    let tmp_path = dest_c.join(format!("{safe_name}.w{w_idx}.mirrapart"));
                    let b_done_cb = Arc::clone(&b_done);
                    let b_tx_cb = Arc::clone(&b_tx);
                    let p_tx_cb = p_tx.clone();
                    let res = fast_stream_afc_to_local(
                        &mut client,
                        &item.remote_path,
                        &tmp_path,
                        item.size_bytes,
                        chunk_size,
                        pipe_depth,
                        &cancel_c,
                        |n| {
                            b_done_cb.fetch_add(n, Ordering::Relaxed);
                            b_tx_cb.fetch_add(n, Ordering::Relaxed);
                            let _ = p_tx_cb.try_send(());
                        },
                    )
                    .await;
                    match res {
                        Ok(true) => {
                            let _ = tokio::fs::remove_file(&final_path).await;
                            tokio::fs::rename(&tmp_path, &final_path)
                                .await
                                .map_err(MirraError::Io)?;
                            f_done.fetch_add(1, Ordering::Relaxed);
                            f_tx.fetch_add(1, Ordering::Relaxed);
                            let _ = p_tx.try_send(());
                        }
                        Ok(false) => {
                            let _ = tokio::fs::remove_file(&tmp_path).await;
                            was_cancelled = true;
                            break;
                        }
                        Err(e) => {
                            let _ = tokio::fs::remove_file(&tmp_path).await;
                            return Err(e);
                        }
                    }
                }
                Ok((Some(client), was_cancelled))
            });
        }
        drop(prog_tx);

        let mut last_emit = Instant::now() - PROGRESS_EMIT_INTERVAL;
        while prog_rx.recv().await.is_some() {
            if last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
                last_emit = Instant::now();
                let bd = shared_bytes_done.load(Ordering::Relaxed);
                let bt = shared_bytes_tx.load(Ordering::Relaxed);
                let fd = shared_files_done.load(Ordering::Relaxed);
                let cur = shared_current.lock().map(|g| g.clone()).unwrap_or_default();
                on_progress(make_progress_ewma(
                    TransferDirection::Download,
                    &cur,
                    fd,
                    files_total,
                    files_skipped,
                    bd,
                    bytes_total,
                    bt,
                    &mut speed_est,
                ));
            }
        }

        let mut first_err: Option<MirraError> = None;
        let mut kept_afc: Option<AfcClient> = None;
        while let Some(joined) = workers.join_next().await {
            match joined {
                Ok(Ok((client_opt, was_c))) => {
                    if was_c {
                        cancelled = true;
                    }
                    if kept_afc.is_none() {
                        kept_afc = client_opt;
                    }
                }
                Ok(Err(e)) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(MirraError::Other(format!("Export worker join: {e}")));
                    }
                }
            }
        }

        files_done = shared_files_done.load(Ordering::Relaxed);
        files_transferred = shared_files_tx.load(Ordering::Relaxed);
        bytes_done = shared_bytes_done.load(Ordering::Relaxed);
        bytes_transferred = shared_bytes_tx.load(Ordering::Relaxed);
        if let Some(err) = first_err {
            return Err(err);
        }
        if let Some(c) = kept_afc {
            sess.warm_afc = Some(c);
            return_warm_session(sess).await;
        }
    } else {
        let mut last_emit = Instant::now() - PROGRESS_EMIT_INTERVAL;
        for (item, safe_name, final_path) in to_download {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
            let tmp_path = dest_dir.join(format!("{safe_name}.mirrapart"));
            let res = fast_stream_afc_to_local(
                &mut afc,
                &item.remote_path,
                &tmp_path,
                item.size_bytes,
                chunk_size,
                pipe_depth,
                &cancel,
                |chunk_bytes| {
                    bytes_done = bytes_done.saturating_add(chunk_bytes);
                    bytes_transferred = bytes_transferred.saturating_add(chunk_bytes);
                    if last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
                        last_emit = Instant::now();
                        on_progress(make_progress_ewma(
                            TransferDirection::Download,
                            &item.name,
                            files_done,
                            files_total,
                            files_skipped,
                            bytes_done,
                            bytes_total,
                            bytes_transferred,
                            &mut speed_est,
                        ));
                    }
                },
            )
            .await;

            match res {
                Ok(true) => {
                    let _ = tokio::fs::remove_file(&final_path).await;
                    tokio::fs::rename(&tmp_path, &final_path)
                        .await
                        .map_err(MirraError::Io)?;
                    files_done += 1;
                    files_transferred += 1;
                }
                Ok(false) => {
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    cancelled = true;
                    break;
                }
                Err(e) => {
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return Err(e);
                }
            }
        }
        // `fast_stream_afc_to_local` closes the remote FD cleanly even on cancel, so keep warm session!
        sess.warm_afc = Some(afc);
        return_warm_session(sess).await;
    }
    let _ = &mut files_skipped;

    on_progress(make_progress_ewma(
        TransferDirection::Download,
        "",
        files_done,
        files_total,
        files_skipped,
        bytes_done,
        bytes_total,
        bytes_transferred,
        &mut speed_est,
    ));

    Ok(TransferSummary {
        direction: TransferDirection::Download,
        files_transferred,
        files_skipped,
        bytes_transferred,
        destination_label: dest_dir.display().to_string(),
        destination_dir: Some(dest_dir.to_path_buf()),
        cancelled,
    })
}

/// Downloads a single file from an app's `/Documents` container to Windows `dest_dir`.
#[allow(clippy::too_many_arguments)]
pub async fn download_app_file<F>(
    usbmuxd_addr: &str,
    target_udid: Option<&str>,
    mode: FileBridgeTransportMode,
    bundle_id: &str,
    remote_path: &str,
    size_bytes: u64,
    dest_dir: &Path,
    cancel: Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<TransferSummary>
where
    F: FnMut(TransferProgress),
{
    tokio::fs::create_dir_all(dest_dir)
        .await
        .map_err(MirraError::Io)?;
    let clean_remote = normalize_documents_path(remote_path);
    let file_name = clean_remote
        .rsplit('/')
        .next()
        .and_then(sanitize_remote_name)
        .unwrap_or_else(|| "file.bin".to_string());

    let mut sess = acquire_warm_session(usbmuxd_addr, target_udid, mode, false).await?;
    let chunk_size = sess.link.chunk_bytes();
    let pipe_depth = sess.link.download_pipeline_depth();
    let mut afc = match sess.take_or_connect_house_arrest(bundle_id).await {
        Ok(a) => a,
        Err(_) => {
            sess = acquire_warm_session(usbmuxd_addr, target_udid, mode, true).await?;
            sess.take_or_connect_house_arrest(bundle_id).await?
        }
    };

    let final_path = dest_dir.join(&file_name);
    let tmp_path = dest_dir.join(format!("{file_name}.mirrapart"));
    let started = Instant::now();
    let mut speed_est = SpeedEstimator::new(started);
    let mut last_emit = Instant::now() - PROGRESS_EMIT_INTERVAL;
    let mut bytes_done = 0u64;

    let res = fast_stream_afc_to_local(
        &mut afc,
        &clean_remote,
        &tmp_path,
        size_bytes,
        chunk_size,
        pipe_depth,
        &cancel,
        |chunk| {
            bytes_done = bytes_done.saturating_add(chunk);
            if last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
                last_emit = Instant::now();
                on_progress(make_progress_ewma(
                    TransferDirection::Download,
                    &file_name,
                    0,
                    1,
                    0,
                    bytes_done,
                    size_bytes.max(bytes_done),
                    bytes_done,
                    &mut speed_est,
                ));
            }
        },
    )
    .await;

    let cancelled = match res {
        Ok(true) => {
            let _ = tokio::fs::remove_file(&final_path).await;
            tokio::fs::rename(&tmp_path, &final_path)
                .await
                .map_err(MirraError::Io)?;
            sess.return_house_arrest(bundle_id, afc);
            return_warm_session(sess).await;
            false
        }
        Ok(false) => {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            sess.return_house_arrest(bundle_id, afc);
            return_warm_session(sess).await;
            true
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(e);
        }
    };

    Ok(TransferSummary {
        direction: TransferDirection::Download,
        files_transferred: usize::from(!cancelled),
        files_skipped: 0,
        bytes_transferred: bytes_done,
        destination_label: dest_dir.display().to_string(),
        destination_dir: Some(dest_dir.to_path_buf()),
        cancelled,
    })
}

/// Uploads one or more local files (or folders, recursively) from Windows into an app's
/// `/Documents` directory on iPhone (`House Arrest`) using pipelined AFC writes and up to 2
/// parallel workers for multi-file batches on USB / Direct Wi-Fi.
#[allow(clippy::too_many_arguments)]
pub async fn upload_files_to_app<F>(
    usbmuxd_addr: &str,
    target_udid: Option<&str>,
    mode: FileBridgeTransportMode,
    bundle_id: &str,
    app_display_name: &str,
    remote_dir: &str,
    local_paths: &[PathBuf],
    cancel: Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<TransferSummary>
where
    F: FnMut(TransferProgress),
{
    let base_remote = normalize_documents_path(remote_dir);
    let local_owned: Vec<PathBuf> = local_paths.to_vec();
    let base_for_scan = base_remote.clone();
    let (dirs_to_create, upload_plan) = tokio::task::spawn_blocking(move || {
        let mut plan: Vec<(PathBuf, String, u64)> = Vec::new();
        let mut dirs: Vec<String> = Vec::new();
        for local in &local_owned {
            collect_upload_plan(local, &base_for_scan, &mut dirs, &mut plan)?;
        }
        Ok::<_, MirraError>((dirs, plan))
    })
    .await
    .map_err(|e| MirraError::Other(format!("Upload plan scan error: {e}")))??;

    if upload_plan.is_empty() {
        return Err(MirraError::Other(
            "Không có tệp hợp lệ nào để gửi sang iPhone.".into(),
        ));
    }

    let mut sess = acquire_warm_session(usbmuxd_addr, target_udid, mode, false).await?;
    let chunk_size = sess.link.chunk_bytes();
    let pipe_depth = sess.link.upload_pipeline_depth();
    let parallel_prov = sess.link.parallel_provider();
    let mut afc = match sess.take_or_connect_house_arrest(bundle_id).await {
        Ok(a) => a,
        Err(_) => {
            sess = acquire_warm_session(usbmuxd_addr, target_udid, mode, true).await?;
            sess.take_or_connect_house_arrest(bundle_id).await?
        }
    };

    ensure_remote_dir_chain(&mut afc, &base_remote).await;

    for remote_subdir in &dirs_to_create {
        if let Err(e) = afc.mk_dir(remote_subdir).await {
            debug!("mk_dir({remote_subdir}) returned {e} (may already exist)");
        }
    }

    let files_total = upload_plan.len();
    let bytes_total: u64 = upload_plan.iter().map(|(_, _, sz)| *sz).sum();
    let started = Instant::now();
    let mut speed_est = SpeedEstimator::new(started);
    let mut files_done = 0usize;
    let mut bytes_done = 0u64;
    let mut cancelled = false;

    if upload_plan.len() >= 2 && parallel_prov.is_some() {
        let prov = parallel_prov.unwrap();
        let worker_count = upload_plan.len().min(MAX_PARALLEL_UPLOAD_WORKERS);
        let work_queue = Arc::new(Mutex::new(std::collections::VecDeque::from(upload_plan)));
        let shared_bytes = Arc::new(AtomicU64::new(0));
        let shared_files = Arc::new(AtomicUsize::new(0));
        let shared_current = Arc::new(std::sync::Mutex::new(String::new()));
        let (prog_tx, mut prog_rx) = tokio::sync::mpsc::channel::<()>(16);

        let mut workers: JoinSet<Result<(Option<AfcClient>, bool)>> = JoinSet::new();
        let mut primary_afc = Some(afc);

        for w_idx in 0..worker_count {
            let q = Arc::clone(&work_queue);
            let prov_c = prov.clone();
            let bundle_c = bundle_id.to_string();
            let cancel_c = Arc::clone(&cancel);
            let b_done = Arc::clone(&shared_bytes);
            let f_done = Arc::clone(&shared_files);
            let cur_name = Arc::clone(&shared_current);
            let p_tx = prog_tx.clone();
            let mut local_afc = if w_idx == 0 { primary_afc.take() } else { None };

            workers.spawn(async move {
                let mut client = match local_afc.take() {
                    Some(c) => c,
                    None => match prov_c.connect_house_arrest(&bundle_c).await {
                        Ok(c) => c,
                        Err(_) => return Ok((None, false)),
                    },
                };
                let mut was_cancelled = false;
                loop {
                    if cancel_c.load(Ordering::Relaxed) {
                        was_cancelled = true;
                        break;
                    }
                    let next_item = { q.lock().await.pop_front() };
                    let Some((local_path, remote_path, _)) = next_item else {
                        break;
                    };
                    let file_label = local_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("file")
                        .to_string();
                    if let Ok(mut guard) = cur_name.lock() {
                        *guard = file_label;
                    }
                    let b_cb = Arc::clone(&b_done);
                    let p_cb = p_tx.clone();
                    let completed = fast_stream_local_to_afc(
                        &mut client,
                        &local_path,
                        &remote_path,
                        chunk_size,
                        pipe_depth,
                        Arc::clone(&cancel_c),
                        move |n| {
                            b_cb.fetch_add(n, Ordering::Relaxed);
                            let _ = p_cb.try_send(());
                        },
                    )
                    .await?;
                    if !completed {
                        let _ = client.remove(&remote_path).await;
                        was_cancelled = true;
                        break;
                    }
                    f_done.fetch_add(1, Ordering::Relaxed);
                    let _ = p_tx.try_send(());
                }
                Ok((Some(client), was_cancelled))
            });
        }
        drop(prog_tx);

        let mut last_emit = Instant::now() - PROGRESS_EMIT_INTERVAL;
        while prog_rx.recv().await.is_some() {
            if last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
                last_emit = Instant::now();
                let bd = shared_bytes.load(Ordering::Relaxed);
                let fd = shared_files.load(Ordering::Relaxed);
                let cur = shared_current.lock().map(|g| g.clone()).unwrap_or_default();
                on_progress(make_progress_ewma(
                    TransferDirection::Upload,
                    &cur,
                    fd,
                    files_total,
                    0,
                    bd,
                    bytes_total,
                    bd,
                    &mut speed_est,
                ));
            }
        }

        let mut first_err: Option<MirraError> = None;
        let mut kept_afc: Option<AfcClient> = None;
        while let Some(joined) = workers.join_next().await {
            match joined {
                Ok(Ok((client_opt, was_c))) => {
                    if was_c {
                        cancelled = true;
                    }
                    if kept_afc.is_none() {
                        kept_afc = client_opt;
                    }
                }
                Ok(Err(e)) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(MirraError::Other(format!("Upload worker join: {e}")));
                    }
                }
            }
        }

        files_done = shared_files.load(Ordering::Relaxed);
        bytes_done = shared_bytes.load(Ordering::Relaxed);
        if let Some(err) = first_err {
            return Err(err);
        }
        if let Some(c) = kept_afc {
            sess.return_house_arrest(bundle_id, c);
            return_warm_session(sess).await;
        }
    } else {
        let mut last_emit = Instant::now() - PROGRESS_EMIT_INTERVAL;
        for (local_path, remote_path, _) in &upload_plan {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
            let file_label = local_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_string();

            let chunk_acc = Arc::new(AtomicU64::new(0));
            let file_completed = {
                let chunk_acc_cb = Arc::clone(&chunk_acc);
                let completed = fast_stream_local_to_afc(
                    &mut afc,
                    local_path,
                    remote_path,
                    chunk_size,
                    pipe_depth,
                    Arc::clone(&cancel),
                    move |chunk| {
                        chunk_acc_cb.fetch_add(chunk, Ordering::Relaxed);
                    },
                );
                // Drive progress polling concurrently with single-file upload via lightweight ticker
                tokio::pin!(completed);
                let mut prog_tick = tokio::time::interval(PROGRESS_EMIT_INTERVAL);
                prog_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        res = &mut completed => break res?,
                        _ = prog_tick.tick() => {
                            let cur_file_bytes = chunk_acc.load(Ordering::Relaxed);
                            if last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
                                last_emit = Instant::now();
                                let total_now = bytes_done.saturating_add(cur_file_bytes);
                                on_progress(make_progress_ewma(
                                    TransferDirection::Upload,
                                    &file_label,
                                    files_done,
                                    files_total,
                                    0,
                                    total_now,
                                    bytes_total,
                                    total_now,
                                    &mut speed_est,
                                ));
                            }
                        }
                    }
                }
            };
            bytes_done = bytes_done.saturating_add(chunk_acc.load(Ordering::Relaxed));

            if !file_completed {
                let _ = afc.remove(remote_path).await;
                cancelled = true;
                break;
            }
            files_done += 1;
        }

        sess.return_house_arrest(bundle_id, afc);
        return_warm_session(sess).await;
    }

    on_progress(make_progress_ewma(
        TransferDirection::Upload,
        "",
        files_done,
        files_total,
        0,
        bytes_done,
        bytes_total,
        bytes_done,
        &mut speed_est,
    ));

    let sub_suffix = base_remote
        .strip_prefix("/Documents")
        .unwrap_or("")
        .trim_start_matches('/');
    let destination_label = if sub_suffix.is_empty() {
        format!("Tệp › Trên iPhone › {app_display_name}")
    } else {
        format!(
            "Tệp › Trên iPhone › {app_display_name} › {}",
            sub_suffix.replace('/', " › ")
        )
    };

    Ok(TransferSummary {
        direction: TransferDirection::Upload,
        files_transferred: files_done,
        files_skipped: 0,
        bytes_transferred: bytes_done,
        destination_label,
        destination_dir: None,
        cancelled,
    })
}

async fn ensure_remote_dir_chain(afc: &mut AfcClient, target: &str) {
    let clean = normalize_documents_path(target);
    let Some(rest) = clean.strip_prefix("/Documents/") else {
        return;
    };
    let mut acc = "/Documents".to_string();
    for seg in rest.split('/').filter(|s| !s.is_empty()) {
        acc.push('/');
        acc.push_str(seg);
        let _ = afc.mk_dir(&acc).await;
    }
}

/// Fetches a lightweight preview image (JPEG/PNG bytes) using the warm AFC connection (~50-120ms on Wi-Fi!).
pub async fn fetch_media_preview_bytes(
    usbmuxd_addr: &str,
    target_udid: Option<&str>,
    mode: FileBridgeTransportMode,
    remote_path: &str,
) -> Result<Vec<u8>> {
    for attempt in 0..2 {
        let mut sess = acquire_warm_session(usbmuxd_addr, target_udid, mode, attempt > 0).await?;
        let mut afc = match sess.warm_afc.take() {
            Some(existing) => existing,
            None => sess.link.connect_afc().await?,
        };
        match fetch_preview_on_afc(&mut afc, remote_path).await {
            Ok(bytes) => {
                sess.warm_afc = Some(afc);
                return_warm_session(sess).await;
                return Ok(bytes);
            }
            Err(MirraError::Other(msg)) => {
                // Non-transport error (e.g. no thumbnail available): keep warm AFC alive!
                sess.warm_afc = Some(afc);
                return_warm_session(sess).await;
                return Err(MirraError::Other(msg));
            }
            Err(e) if attempt == 0 => {
                warn!("Warm AFC preview failed ({e}); reconnecting once...");
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

async fn fetch_preview_on_afc(afc: &mut AfcClient, remote_path: &str) -> Result<Vec<u8>> {
    const MAX_PREVIEW_BYTES: usize = 12 * 1024 * 1024;
    let thumb_dir = format!("/PhotoData/Thumbnails/V2{remote_path}");
    if let Ok(entries) = afc.list_dir(&thumb_dir).await {
        let mut best: Option<(String, usize)> = None;
        for name in entries {
            let lower = name.to_ascii_lowercase();
            if !(lower.ends_with(".jpg") || lower.ends_with(".jpeg") || lower.ends_with(".png")) {
                continue;
            }
            let full = format!("{thumb_dir}/{name}");
            if let Ok(info) = afc.get_file_info(&full).await {
                if info.st_ifmt == "S_IFREG"
                    && info.size > 0
                    && info.size <= 2 * 1024 * 1024
                    && best.as_ref().map(|(_, sz)| info.size > *sz).unwrap_or(true)
                {
                    best = Some((full, info.size));
                }
            }
        }
        if let Some((thumb_path, _)) = best {
            if let Ok(bytes) = read_afc_file_bounded(afc, &thumb_path, 2 * 1024 * 1024).await {
                if !bytes.is_empty() {
                    return Ok(bytes);
                }
            }
        }
    }

    let lower = remote_path.to_ascii_lowercase();
    if lower.ends_with(".jpg") || lower.ends_with(".jpeg") || lower.ends_with(".png") {
        let bytes = read_afc_file_bounded(afc, remote_path, MAX_PREVIEW_BYTES).await?;
        if !bytes.is_empty() {
            return Ok(bytes);
        }
    }

    Err(MirraError::Other(
        "Chưa có ảnh xem trước sẵn trên iPhone cho tệp này — bấm \"Mở ngoài\" để xem trực tiếp bằng ứng dụng Windows."
            .into(),
    ))
}

/// Streams lightweight grid thumbnails (tiny pre-generated iOS JPEG thumbnails ~10–40 KB) for a
/// batch of visible `/DCIM` paths over a single warm AFC session. Calls `on_thumb(remote_path, bytes)`
/// progressively after each tile so grid tiles pop in smoothly one-by-one, and stops immediately
/// if `cancel` is triggered (e.g. user scrolled away or started a file transfer).
pub async fn fetch_media_thumbnails_batch<F>(
    usbmuxd_addr: &str,
    target_udid: Option<&str>,
    mode: FileBridgeTransportMode,
    remote_paths: &[String],
    cancel: Arc<AtomicBool>,
    mut on_thumb: F,
) -> Result<()>
where
    F: FnMut(String, Option<Vec<u8>>),
{
    if remote_paths.is_empty() || cancel.load(Ordering::Relaxed) {
        return Ok(());
    }

    let mut sess = acquire_warm_session(usbmuxd_addr, target_udid, mode, false).await?;
    let mut afc = match sess.warm_afc.take() {
        Some(existing) => existing,
        None => sess.link.connect_afc().await?,
    };
    let mut afc_healthy = true;
    let mut reconnected_once = false;

    for path in remote_paths {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        match fetch_grid_thumb_on_afc(&mut afc, path).await {
            Ok(bytes_opt) => {
                on_thumb(path.clone(), bytes_opt);
            }
            Err(e) if !reconnected_once => {
                warn!("Thumbnail batch AFC error ({e}); reconnecting warm session once...");
                reconnected_once = true;
                match acquire_warm_session(usbmuxd_addr, target_udid, mode, true).await {
                    Ok(mut fresh_sess) => match fresh_sess.link.connect_afc().await {
                        Ok(mut fresh_afc) => {
                            sess = fresh_sess;
                            match fetch_grid_thumb_on_afc(&mut fresh_afc, path).await {
                                Ok(bytes_opt) => {
                                    on_thumb(path.clone(), bytes_opt);
                                    afc = fresh_afc;
                                }
                                Err(_) => {
                                    afc = fresh_afc;
                                    afc_healthy = false;
                                    break;
                                }
                            }
                        }
                        Err(_) => {
                            afc_healthy = false;
                            break;
                        }
                    },
                    Err(_) => {
                        afc_healthy = false;
                        break;
                    }
                }
            }
            Err(_) => {
                afc_healthy = false;
                break;
            }
        }
    }

    if afc_healthy {
        sess.warm_afc = Some(afc);
        return_warm_session(sess).await;
    }
    Ok(())
}

fn is_afc_transport_error(err: &MirraError) -> bool {
    let lower = err.to_string().to_ascii_lowercase();
    lower.contains("socket")
        || lower.contains("eof")
        || lower.contains("timed out")
        || lower.contains("broken pipe")
        || lower.contains("connection reset")
        || lower.contains("connection aborted")
        || lower.contains("closed")
}

/// Ultra-fast grid thumbnail reader (~1–2 RPCs on iOS): tries Apple's tiny pre-generated square
/// thumbnails (`5005.JPG` / `5003.JPG`, ~10–35 KB) directly before falling back to `list_dir`.
/// Returns `Ok(None)` when the device genuinely has no thumbnail for the file (vs `Err` on I/O loss).
async fn fetch_grid_thumb_on_afc(
    afc: &mut AfcClient,
    remote_path: &str,
) -> Result<Option<Vec<u8>>> {
    const MAX_GRID_THUMB_BYTES: usize = 512 * 1024;
    const MAX_RAW_PHOTO_FALLBACK: usize = 3 * 1024 * 1024;
    let thumb_dir = format!("/PhotoData/Thumbnails/V2{remote_path}");

    // Fast path: try the last winning thumbnail variant FIRST (1 RTT instead of 5 failed opens!)
    let pref_idx = PREFERRED_THUMB_VARIANT.load(Ordering::Relaxed) % THUMB_VARIANTS.len();
    for offset in 0..THUMB_VARIANTS.len() {
        let idx = (pref_idx + offset) % THUMB_VARIANTS.len();
        let variant = THUMB_VARIANTS[idx];
        let candidate = format!("{thumb_dir}/{variant}");
        match read_afc_file_bounded(afc, &candidate, MAX_GRID_THUMB_BYTES).await {
            Ok(bytes) if !bytes.is_empty() => {
                if offset != 0 {
                    PREFERRED_THUMB_VARIANT.store(idx, Ordering::Relaxed);
                }
                return Ok(Some(bytes));
            }
            Ok(_) => {}
            Err(e) if is_afc_transport_error(&e) => return Err(e),
            Err(_) => {}
        }
    }

    // Fallback: list thumbnail folder and pick the first small JPEG/PNG without extra stat RPCs
    match afc.list_dir(&thumb_dir).await {
        Ok(entries) => {
            for name in entries {
                let lower = name.to_ascii_lowercase();
                if !(lower.ends_with(".jpg") || lower.ends_with(".jpeg") || lower.ends_with(".png"))
                {
                    continue;
                }
                let full = format!("{thumb_dir}/{name}");
                match read_afc_file_bounded(afc, &full, MAX_GRID_THUMB_BYTES).await {
                    Ok(bytes) if !bytes.is_empty() => return Ok(Some(bytes)),
                    Ok(_) => {}
                    Err(e) if is_afc_transport_error(&e) => return Err(e),
                    Err(_) => {}
                }
            }
        }
        Err(e) => {
            let wrapped = MirraError::Protocol {
                stage: "file_bridge::thumb_list".into(),
                message: e.to_string(),
            };
            if is_afc_transport_error(&wrapped) {
                return Err(wrapped);
            }
        }
    }

    // Final fallback for standalone JPG/PNG photos without a `/PhotoData` thumbnail entry
    let lower = remote_path.to_ascii_lowercase();
    if lower.ends_with(".jpg") || lower.ends_with(".jpeg") || lower.ends_with(".png") {
        match read_afc_file_bounded(afc, remote_path, MAX_RAW_PHOTO_FALLBACK).await {
            Ok(bytes) if !bytes.is_empty() => return Ok(Some(bytes)),
            Ok(_) => {}
            Err(e) if is_afc_transport_error(&e) => return Err(e),
            Err(_) => {}
        }
    }

    Ok(None)
}

/// Downloads a single `/DCIM` photo or video into `%TEMP%\mirra-preview\` so the user can open it
/// in Windows Photos / Media Player.
pub async fn download_media_to_temp(
    usbmuxd_addr: &str,
    target_udid: Option<&str>,
    mode: FileBridgeTransportMode,
    item: &MediaItem,
) -> Result<PathBuf> {
    let cache_dir = std::env::temp_dir().join("mirra-preview");
    std::fs::create_dir_all(&cache_dir).map_err(MirraError::Io)?;
    let safe_name = sanitize_remote_name(&item.name).unwrap_or_else(|| "preview.bin".to_string());
    let final_path = cache_dir.join(&safe_name);
    if is_already_exported_locally(&final_path, item.size_bytes) {
        return Ok(final_path);
    }

    let tmp_path = cache_dir.join(format!("{safe_name}.mirrapart"));
    let mut sess = acquire_warm_session(usbmuxd_addr, target_udid, mode, false).await?;
    let chunk_size = sess.link.chunk_bytes();
    let pipe_depth = sess.link.download_pipeline_depth();
    let mut afc = match sess.warm_afc.take() {
        Some(existing) => existing,
        None => sess.link.connect_afc().await?,
    };
    let cancel = AtomicBool::new(false);
    let res = fast_stream_afc_to_local(
        &mut afc,
        &item.remote_path,
        &tmp_path,
        item.size_bytes,
        chunk_size,
        pipe_depth,
        &cancel,
        |_| {},
    )
    .await;
    match res {
        Ok(true) => {
            if final_path.exists() {
                let _ = std::fs::remove_file(&final_path);
            }
            std::fs::rename(&tmp_path, &final_path).map_err(MirraError::Io)?;
            sess.warm_afc = Some(afc);
            return_warm_session(sess).await;
            Ok(final_path)
        }
        Ok(false) => {
            let _ = std::fs::remove_file(&tmp_path);
            Err(MirraError::Other("Đã hủy tải xem trước.".into()))
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp_path);
            Err(e)
        }
    }
}

async fn read_afc_file_bounded(
    afc: &mut AfcClient,
    remote_path: &str,
    max_bytes: usize,
) -> Result<Vec<u8>> {
    read_afc_file_bounded_fast(afc, remote_path, max_bytes).await
}

fn collect_upload_plan(
    local: &Path,
    remote_parent: &str,
    dirs_to_create: &mut Vec<String>,
    files: &mut Vec<(PathBuf, String, u64)>,
) -> Result<()> {
    let meta = std::fs::metadata(local).map_err(MirraError::Io)?;
    let raw_name = local
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| MirraError::Other("Tên tệp cục bộ không hợp lệ.".into()))?;
    let Some(remote_target) = join_documents_path(remote_parent, raw_name) else {
        return Ok(());
    };

    if meta.is_file() {
        files.push((local.to_path_buf(), remote_target, meta.len()));
    } else if meta.is_dir() {
        dirs_to_create.push(remote_target.clone());
        let rd = std::fs::read_dir(local).map_err(MirraError::Io)?;
        for entry in rd.flatten() {
            collect_upload_plan(&entry.path(), &remote_target, dirs_to_create, files)?;
        }
    }
    Ok(())
}

struct SpeedEstimator {
    started: Instant,
    last_sample_at: Instant,
    last_bytes: u64,
    ewma_mbps: f32,
}

impl SpeedEstimator {
    fn new(started: Instant) -> Self {
        Self {
            started,
            last_sample_at: started,
            last_bytes: 0,
            ewma_mbps: 0.0,
        }
    }

    fn update(&mut self, bytes_transferred: u64) -> f32 {
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.last_sample_at)
            .as_secs_f64();
        if dt >= 0.10 {
            let delta = bytes_transferred.saturating_sub(self.last_bytes);
            let inst = (delta as f64 / (1024.0 * 1024.0) / dt) as f32;
            self.ewma_mbps = if self.ewma_mbps <= 0.01 {
                inst
            } else {
                self.ewma_mbps * 0.65 + inst * 0.35
            };
            self.last_sample_at = now;
            self.last_bytes = bytes_transferred;
        }
        if self.ewma_mbps > 0.01 {
            self.ewma_mbps
        } else {
            let elapsed = self.started.elapsed().as_secs_f64().max(0.05);
            (bytes_transferred as f64 / (1024.0 * 1024.0) / elapsed) as f32
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn make_progress_ewma(
    direction: TransferDirection,
    current_file: &str,
    files_done: usize,
    files_total: usize,
    files_skipped: usize,
    bytes_done: u64,
    bytes_total: u64,
    bytes_transferred: u64,
    speed_est: &mut SpeedEstimator,
) -> TransferProgress {
    let speed_mbps = speed_est.update(bytes_transferred);
    TransferProgress {
        direction,
        current_file: current_file.to_string(),
        files_done,
        files_total,
        files_skipped,
        bytes_done,
        bytes_total,
        speed_mbps,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_documents_paths_and_prevents_root_escape() {
        assert_eq!(normalize_documents_path(""), "/Documents");
        assert_eq!(normalize_documents_path("/"), "/Documents");
        assert_eq!(normalize_documents_path("/Documents"), "/Documents");
        assert_eq!(
            normalize_documents_path("/Documents/Work/../../secret"),
            "/Documents/secret"
        );
        assert_eq!(
            normalize_documents_path("Work\\Sub\\."),
            "/Documents/Work/Sub"
        );
    }

    #[test]
    fn joins_sanitized_child_names_under_documents() {
        assert_eq!(
            join_documents_path("/Documents/Work", "report.pdf"),
            Some("/Documents/Work/report.pdf".to_string())
        );
        assert_eq!(join_documents_path("/Documents", ".."), None);
    }
}
