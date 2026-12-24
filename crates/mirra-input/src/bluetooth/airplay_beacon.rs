//! Tells nearby iPhones over Bluetooth where the AirPlay receiver is.
//!
//! Many company and guest networks drop the multicast packets AirPlay uses to find receivers.
//! With this beacon the iPhone learns the address over Bluetooth and calls it directly.

use mirra_core::{AirPlayLink, AirPlayStatus, MirraError, Result};
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::sync::mpsc;
use std::time::Duration;
use tokio::sync::watch;
use tracing::{debug, info, warn};
use windows::core::Result as WinResult;
use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementPublisher, BluetoothLEAdvertisementPublisherStatus,
    BluetoothLEAdvertisementPublisherStatusChangedEventArgs, BluetoothLEManufacturerData,
};
use windows::Foundation::TypedEventHandler;

const APPLE: u16 = 0x004C;
/// How often the PC's address and the AirPlay connection are checked.
const CHECK: Duration = Duration::from_secs(2);

/// Broadcasts until dropped, except while an iPhone is mirroring: it takes radio time from the
/// PC's own Bluetooth mouse and keyboard.
pub struct AirPlayBeacon {
    _stop: mpsc::Sender<()>,
}

impl AirPlayBeacon {
    /// `port` is the TCP port of the AirPlay receiver.
    pub fn start(port: u16, status: watch::Receiver<AirPlayStatus>) -> Result<Self> {
        let (stop, stopped) = mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("airplay-beacon".into())
            .spawn(move || {
                let mut current: Option<(Ipv4Addr, BluetoothLEAdvertisementPublisher)> = None;
                loop {
                    let is_mirroring = status.borrow().link == AirPlayLink::Live;
                    let address = if is_mirroring { None } else { lan_address() };
                    // Windows ends the broadcast when Bluetooth is switched off or the PC sleeps.
                    if current.as_ref().is_some_and(|(_, p)| has_ended(p)) {
                        current = None;
                    }
                    if current.as_ref().map(|(a, _)| *a) != address {
                        if let Some((_, old)) = current.take() {
                            let _ = old.Stop();
                            debug!("AirPlay beacon paused");
                        }
                        current = address.and_then(|a| match broadcast(a, port) {
                            Ok(publisher) => Some((a, publisher)),
                            Err(e) => {
                                debug!("AirPlay beacon failed: {e}");
                                None
                            }
                        });
                    }
                    if stopped.recv_timeout(CHECK) != Err(mpsc::RecvTimeoutError::Timeout) {
                        break;
                    }
                }
                if let Some((_, publisher)) = current {
                    let _ = publisher.Stop();
                }
            })
            .map_err(MirraError::Io)?;
        Ok(Self { _stop: stop })
    }
}

fn has_ended(publisher: &BluetoothLEAdvertisementPublisher) -> bool {
    matches!(
        publisher.Status(),
        Err(_)
            | Ok(BluetoothLEAdvertisementPublisherStatus::Stopped
                | BluetoothLEAdvertisementPublisherStatus::Aborted)
    )
}

/// The PC's address on the network that carries its internet traffic.
fn lan_address() -> Option<Ipv4Addr> {
    // Connecting a UDP socket only picks the route, it sends nothing.
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

/// Apple "AirPlay target" record: type, length, flags (port included), seed, address, port.
fn payload(address: Ipv4Addr, port: u16) -> Vec<u8> {
    let mut data = vec![0x09, 0x08, 0x13, 0x30];
    data.extend(address.octets());
    data.extend(port.to_be_bytes());
    data
}

fn broadcast(address: Ipv4Addr, port: u16) -> WinResult<BluetoothLEAdvertisementPublisher> {
    let publisher = BluetoothLEAdvertisementPublisher::new()?;
    let data = super::peripheral::buffer(&payload(address, port))?;
    publisher
        .Advertisement()?
        .ManufacturerData()?
        .Append(&BluetoothLEManufacturerData::Create(APPLE, &data)?)?;
    publisher.StatusChanged(&TypedEventHandler::new(
        move |_, args: &Option<BluetoothLEAdvertisementPublisherStatusChangedEventArgs>| {
            if let Some(args) = args {
                match args.Status()? {
                    BluetoothLEAdvertisementPublisherStatus::Started => {
                        info!("AirPlay beacon on Bluetooth: {address}:{port}")
                    }
                    BluetoothLEAdvertisementPublisherStatus::Aborted => {
                        warn!(
                            "AirPlay beacon stopped by Windows (error {})",
                            args.Error()?.0
                        )
                    }
                    status => debug!("AirPlay beacon status {}", status.0),
                }
            }
            Ok(())
        },
    ))?;
    publisher.Start()?;
    Ok(publisher)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_matches_the_apple_tv_format() {
        assert_eq!(
            payload(Ipv4Addr::new(192, 168, 1, 253), 7000),
            [0x09, 0x08, 0x13, 0x30, 0xC0, 0xA8, 0x01, 0xFD, 0x1B, 0x58]
        );
    }
}
