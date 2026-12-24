mod clipboard;
mod hid_input;
mod offer;
mod rtp_loop;
mod rtp_session;
mod touch_worker;

pub use hid_input::CoreDeviceInputBackend;
pub use offer::{
    build_video_offer_for_mode, CoreDeviceNegotiatorMode, CoreDeviceNegotiatorPreference,
    NegotiatedStreamInfo, PIXEL_FORMAT_420F, PIXEL_FORMAT_420V, PIXEL_FORMAT_444F,
};
pub use rtp_session::{
    start_coredevice_mirror_over_tunnel, start_coredevice_mirror_over_tunnel_with_mode,
    start_coredevice_mirror_session, start_coredevice_mirror_session_with_mode,
    CoreDeviceMirrorSession,
};

use idevice::provider::RsdProvider;
use idevice::services::core_device::hid::{IndigoHidClient, UniversalHidServiceClient};
use idevice::services::rsd::RsdHandshake;
use idevice::tcp::handle::AdapterHandle;
use idevice::{ReadWrite, RemoteXpcClient, RsdService};
use mirra_core::{MirraError, Point, Result};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{watch, Mutex};
use tracing::{info, warn};

/// Bounded compressed HEVC queue budget: max 16 complete AUs and 4 MiB total.
pub(super) const MAX_COMPRESSED_QUEUE_UNITS: usize = 16;
pub(super) const MAX_COMPRESSED_QUEUE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
pub(super) enum LiveTouchCmd {
    Down(Point),
    Move(Point),
    Up(Point),
}

pub(super) const HID_LOCK_TIMEOUT: Duration = Duration::from_millis(800);
pub(super) const HID_SINGLE_OP_TIMEOUT: Duration = Duration::from_millis(1200);
pub(super) const HID_STEP_OP_TIMEOUT: Duration = Duration::from_millis(700);
pub(super) const HID_MOD_LEFT_CONTROL: u64 = 0xE0;
pub(super) const HID_MOD_LEFT_SHIFT: u64 = 0xE1;
pub(super) const HID_MOD_LEFT_GUI: u64 = 0xE3;
pub(super) const CLIPBOARD_RESTORE_IDLE_DELAY: Duration = Duration::from_millis(800);
pub(super) const CLIPBOARD_BACKUP_INLINE_THRESHOLD: i64 = 256 * 1024;
pub(super) const CLIPBOARD_BACKUP_TIMEOUT: Duration = Duration::from_millis(400);
pub(super) const UNICODE_PASTE_SETTLE_DELAY: Duration = Duration::from_millis(25);

pub(super) async fn run_hid_op<T, F>(
    stop_rx: &mut watch::Receiver<bool>,
    timeout: Duration,
    stage: &'static str,
    fut: F,
) -> Result<T>
where
    F: std::future::Future<Output = std::result::Result<T, idevice::IdeviceError>>,
{
    if *stop_rx.borrow() {
        return Err(MirraError::Input(format!(
            "CoreDevice HID {stage}: session closed"
        )));
    }
    tokio::select! {
        biased;
        changed = stop_rx.changed() => {
            if changed.is_err() || *stop_rx.borrow() {
                return Err(MirraError::Input(format!(
                    "CoreDevice HID {stage}: cancelled by transport switch"
                )));
            }
            // Spurious wake where value is still false -> shouldn't happen, fail fast
            Err(MirraError::Input(format!("CoreDevice HID {stage}: cancelled")))
        }
        res = tokio::time::timeout(timeout, fut) => {
            match res {
                Ok(Ok(v)) => Ok(v),
                Ok(Err(e)) => Err(MirraError::Input(format!("CoreDevice HID {stage}: {e}"))),
                Err(_) => Err(MirraError::Input(format!(
                    "CoreDevice HID {stage}: timed out after {}ms",
                    timeout.as_millis()
                ))),
            }
        }
    }
}

/// Acquires an async mutex with both timeout and teardown cancellation.
pub(super) async fn lock_hid<'a, T>(
    mutex: &'a Mutex<T>,
    stop_rx: &mut watch::Receiver<bool>,
    stage: &'static str,
) -> Result<tokio::sync::MutexGuard<'a, T>> {
    if *stop_rx.borrow() {
        return Err(MirraError::Input(format!(
            "CoreDevice HID {stage}: session closed"
        )));
    }
    tokio::select! {
        biased;
        changed = stop_rx.changed() => {
            if changed.is_err() || *stop_rx.borrow() {
                return Err(MirraError::Input(format!(
                    "CoreDevice HID {stage}: lock cancelled by transport switch"
                )));
            }
            Err(MirraError::Input(format!("CoreDevice HID {stage}: lock cancelled")))
        }
        res = tokio::time::timeout(HID_LOCK_TIMEOUT, mutex.lock()) => {
            res.map_err(|_| MirraError::Input(format!(
                "CoreDevice HID {stage}: lock timed out after {}ms",
                HID_LOCK_TIMEOUT.as_millis()
            )))
        }
    }
}

pub(super) async fn wait_until_stopped(stop_rx: &mut watch::Receiver<bool>) {
    loop {
        if *stop_rx.borrow_and_update() {
            return;
        }
        if stop_rx.changed().await.is_err() {
            return;
        }
    }
}

/// In-place HID sub-channel self-healer over the live `AdapterHandle` + `RsdHandshake`.
///
/// When a Wi-Fi hiccup causes a `run_hid_op` timeout (which cancels an XPC future mid-frame and
/// desynchronizes the stateful `uhid`/`indigo` TCP stream), this reconnector transparently opens
/// a fresh HID RSD channel in ~150–250 ms WITHOUT interrupting Video or Audio. Only if in-place
/// HID reopening itself fails repeatedly (indicating a dead `CdTunnel`) does it escalate to a
/// full tunnel reconnect via `stop_on_fatal`.
pub(super) struct HidChannelReconnector {
    rsd: Arc<Mutex<(AdapterHandle, RsdHandshake)>>,
    is_wifi: bool,
    stop_on_fatal: watch::Sender<bool>,
    reopen_failures: AtomicU32,
}

impl HidChannelReconnector {
    pub(super) fn new(
        handle: AdapterHandle,
        handshake: RsdHandshake,
        is_wifi: bool,
        stop_on_fatal: watch::Sender<bool>,
    ) -> Self {
        Self {
            rsd: Arc::new(Mutex::new((handle, handshake))),
            is_wifi,
            stop_on_fatal,
            reopen_failures: AtomicU32::new(0),
        }
    }

    pub(super) fn is_wifi(&self) -> bool {
        self.is_wifi
    }

    pub(super) async fn reopen_uhid(
        &self,
        uhid_slot: &Mutex<UniversalHidServiceClient<Box<dyn ReadWrite + 'static>>>,
        stop_rx: &mut watch::Receiver<bool>,
    ) -> bool {
        if *stop_rx.borrow() {
            return false;
        }
        warn!(
            "CoreDevice HID (`uhid`) timed out or errored; reopening HID channel in-place (video/audio uninterrupted)..."
        );
        let new_uhid = tokio::select! {
            biased;
            _ = stop_rx.changed() => None,
            res = async {
                let mut guard = self.rsd.lock().await;
                let (ref mut handle, ref handshake) = *guard;
                let service_name =
                    UniversalHidServiceClient::<Box<dyn ReadWrite>>::rsd_service_name();
                let port = handshake
                    .services
                    .get(service_name.as_ref())
                    .map(|s| s.port)
                    .ok_or_else(|| format!("RSD service {service_name} not found"))?;
                let stream = tokio::time::timeout(
                    Duration::from_secs(3),
                    handle.connect_to_service_port(port),
                )
                .await
                .map_err(|_| "connect timed out".to_string())?
                .map_err(|e| e.to_string())?;
                let mut xpc = tokio::time::timeout(
                    Duration::from_secs(2),
                    RemoteXpcClient::new(stream),
                )
                .await
                .map_err(|_| "xpc init timed out".to_string())?
                .map_err(|e| e.to_string())?;
                tokio::time::timeout(Duration::from_secs(2), xpc.do_handshake())
                    .await
                    .map_err(|_| "xpc handshake timed out".to_string())?
                    .map_err(|e| e.to_string())?;
                let mut fresh = UniversalHidServiceClient::new(xpc);
                let _ = tokio::time::timeout(
                    Duration::from_millis(800),
                    fresh.list_connected_services(),
                )
                .await;
                Ok::<UniversalHidServiceClient<Box<dyn ReadWrite>>, String>(fresh)
            } => match res {
                Ok(fresh) => Some(fresh),
                Err(e) => {
                    warn!("In-place `uhid` reopen failed: {e}");
                    None
                }
            }
        };

        if let Some(fresh) = new_uhid {
            if let Ok(mut slot) = lock_hid(uhid_slot, stop_rx, "swap_uhid").await {
                *slot = fresh;
                self.reopen_failures.store(0, Ordering::Release);
                info!("CoreDevice HID (`uhid`) self-healed in-place cleanly!");
                return true;
            }
        }
        let fails = self.reopen_failures.fetch_add(1, Ordering::AcqRel) + 1;
        if fails >= 2 && !*stop_rx.borrow() {
            warn!(
                "CoreDevice HID in-place reopen failed {fails}x (tunnel dead) -> escalating to full session reconnect"
            );
            let _ = self.stop_on_fatal.send(true);
            self.reopen_failures.store(0, Ordering::Release);
        }
        false
    }

    pub(super) async fn reopen_indigo(
        &self,
        indigo_slot: &Mutex<Option<IndigoHidClient<Box<dyn ReadWrite + 'static>>>>,
        stop_rx: &mut watch::Receiver<bool>,
    ) -> bool {
        if *stop_rx.borrow() {
            return false;
        }
        warn!(
            "CoreDevice Indigo HID timed out or errored; reopening Indigo channel in-place (video/audio uninterrupted)..."
        );
        let new_indigo = tokio::select! {
            biased;
            _ = stop_rx.changed() => None,
            res = async {
                let mut guard = self.rsd.lock().await;
                let (ref mut handle, ref handshake) = *guard;
                let service_name = IndigoHidClient::<Box<dyn ReadWrite>>::rsd_service_name();
                let port = handshake
                    .services
                    .get(service_name.as_ref())
                    .map(|s| s.port)
                    .ok_or_else(|| format!("RSD service {service_name} not found"))?;
                let stream = tokio::time::timeout(
                    Duration::from_secs(3),
                    handle.connect_to_service_port(port),
                )
                .await
                .map_err(|_| "connect timed out".to_string())?
                .map_err(|e| e.to_string())?;
                let mut xpc = tokio::time::timeout(
                    Duration::from_secs(2),
                    RemoteXpcClient::new(stream),
                )
                .await
                .map_err(|_| "xpc init timed out".to_string())?
                .map_err(|e| e.to_string())?;
                tokio::time::timeout(Duration::from_secs(2), xpc.do_handshake())
                    .await
                    .map_err(|_| "xpc handshake timed out".to_string())?
                    .map_err(|e| e.to_string())?;
                Ok::<IndigoHidClient<Box<dyn ReadWrite>>, String>(IndigoHidClient::new(xpc))
            } => match res {
                Ok(fresh) => Some(fresh),
                Err(e) => {
                    warn!("In-place Indigo HID reopen failed: {e}");
                    None
                }
            }
        };

        if let Some(fresh) = new_indigo {
            if let Ok(mut slot) = lock_hid(indigo_slot, stop_rx, "swap_indigo").await {
                *slot = Some(fresh);
                self.reopen_failures.store(0, Ordering::Release);
                info!("CoreDevice Indigo HID self-healed in-place cleanly!");
                return true;
            }
        }
        let fails = self.reopen_failures.fetch_add(1, Ordering::AcqRel) + 1;
        if fails >= 2 && !*stop_rx.borrow() {
            warn!(
                "CoreDevice Indigo HID in-place reopen failed {fails}x (tunnel dead) -> escalating to full session reconnect"
            );
            let _ = self.stop_on_fatal.send(true);
            self.reopen_failures.store(0, Ordering::Release);
        }
        false
    }
}
