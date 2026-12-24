//! High-throughput `IdeviceProvider` over local `usbmuxd` (`127.0.0.1:27015`).
//!
//! Solves two major USB File Bridge bottlenecks in `idevice::provider::UsbmuxdProvider`:
//! 1. Enables `TCP_NODELAY` + 4 MiB OS `SO_RCVBUF`/`SO_SNDBUF` on the Windows loopback socket,
//!    eliminating 40–200 ms Nagle + Delayed-ACK stalls during Lockdown/HouseArrest/AFC RPCs.
//! 2. Caches the parsed `PairingFile` in memory (`OnceCell`) so parallel AFC workers and
//!    subsequent House Arrest connections never repeat `ReadPairRecord` IPCs.

use crate::usbmuxd::UsbmuxdClient;
use idevice::pairing_file::PairingFile;
use idevice::provider::IdeviceProvider;
use idevice::{Idevice, IdeviceError};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::OnceCell;

fn device_name_cache() -> &'static Mutex<HashMap<String, String>> {
    static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn cached_usb_device_name(udid: &str) -> Option<String> {
    device_name_cache()
        .lock()
        .ok()
        .and_then(|map| map.get(udid).cloned())
}

pub(crate) fn cache_usb_device_name(udid: &str, name: &str) {
    if let Ok(mut map) = device_name_cache().lock() {
        map.insert(udid.to_string(), name.to_string());
    }
}

#[derive(Debug, Clone)]
pub struct FastUsbmuxdProvider {
    usbmuxd_addr: String,
    udid: String,
    device_id: u32,
    label: String,
    pairing_cache: Arc<OnceCell<PairingFile>>,
}

impl FastUsbmuxdProvider {
    pub fn new(usbmuxd_addr: impl Into<String>, udid: impl Into<String>, device_id: u32) -> Self {
        Self {
            usbmuxd_addr: usbmuxd_addr.into(),
            udid: udid.into(),
            device_id,
            label: "mirra".to_string(),
            pairing_cache: Arc::new(OnceCell::new()),
        }
    }

    pub fn udid(&self) -> &str {
        &self.udid
    }
}

impl IdeviceProvider for FastUsbmuxdProvider {
    fn connect(
        &self,
        port: u16,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<Idevice, IdeviceError>> + Send>> {
        let endpoint = self.usbmuxd_addr.clone();
        let device_id = self.device_id;
        let label = self.label.clone();
        let udid = self.udid.clone();
        Box::pin(async move {
            let client = UsbmuxdClient::new(endpoint);
            let stream = client
                .connect_device_port(device_id, port)
                .await
                .map_err(|e| {
                    IdeviceError::Socket(std::io::Error::other(format!(
                        "FastUsbmuxdProvider connect {device_id}:{port}: {e}"
                    )))
                })?;
            let mut idev = Idevice::new(Box::new(stream), label);
            idev.set_udid(udid);
            Ok(idev)
        })
    }

    fn label(&self) -> &str {
        &self.label
    }

    fn get_pairing_file(
        &self,
    ) -> Pin<Box<dyn Future<Output = std::result::Result<PairingFile, IdeviceError>> + Send>> {
        let endpoint = self.usbmuxd_addr.clone();
        let udid = self.udid.clone();
        let cache = Arc::clone(&self.pairing_cache);
        Box::pin(async move {
            let pf = cache
                .get_or_try_init(|| async {
                    let client = UsbmuxdClient::new(&endpoint);
                    let raw = client.read_pair_record_bytes(&udid).await.map_err(|e| {
                        IdeviceError::Socket(std::io::Error::other(format!(
                            "FastUsbmuxdProvider ReadPairRecord({udid}): {e}"
                        )))
                    })?;
                    PairingFile::from_bytes(&raw)
                })
                .await?;
            Ok(pf.clone())
        })
    }
}
