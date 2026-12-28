//! Follows the iPhone's charge over the Bluetooth connection that carries the touches.

use super::notifications::succeeded;
use super::peripheral::uuid;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tracing::{debug, info, warn};
use windows::core::{Error, Result, HSTRING};
use windows::Devices::Bluetooth::GenericAttributeProfile::*;
use windows::Devices::Bluetooth::{BluetoothCacheMode, BluetoothLEDevice};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::{DataReader, IBuffer};
use windows::Win32::Foundation::E_FAIL;

const SERVICE: u16 = 0x180F;
const LEVEL: u16 = 0x2A19;
/// How often to try again while the iPhone does not answer.
const RETRY: Duration = Duration::from_secs(20);
/// The iPhone tells about changes by itself. This is for one that got lost.
const READ_AGAIN: Duration = Duration::from_secs(300);

/// Percent, once the iPhone has told it.
#[derive(Clone, Default)]
pub(super) struct Charge(Arc<Mutex<Option<u8>>>);

impl Charge {
    pub(super) fn percent(&self) -> Option<u8> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, percent: Option<u8>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = percent;
    }

    /// Starts following the connected iPhone.
    pub(super) fn follow(&self, device: HSTRING) -> Option<Follower> {
        // Of the phone before.
        self.set(None);
        let (stop, stopped) = mpsc::channel();
        let charge = self.clone();
        std::thread::Builder::new()
            .name("bluetooth-battery".into())
            .spawn(move || {
                let mut is_first_try = true;
                loop {
                    let wait = match Link::open(&device, &charge) {
                        Ok(link) => {
                            info!("iPhone battery: connected");
                            link.keep_reading(&charge, &stopped)
                        }
                        Err(e) => {
                            if is_first_try {
                                debug!("iPhone battery not readable yet: {e}");
                            }
                            stopped.recv_timeout(RETRY)
                        }
                    };
                    is_first_try = false;
                    if wait != Err(RecvTimeoutError::Timeout) {
                        return;
                    }
                }
            })
            .inspect_err(|e| warn!("iPhone battery unavailable: {e}"))
            .ok()?;
        Some(Follower { _stop: stop })
    }
}

/// Dropping it ends the reading, without waiting for it.
pub(super) struct Follower {
    _stop: Sender<()>,
}

struct Link {
    service: GattDeviceService,
    level: GattCharacteristic,
    _device: BluetoothLEDevice,
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.service.Close();
    }
}

impl Link {
    fn open(device: &HSTRING, charge: &Charge) -> Result<Self> {
        let device = BluetoothLEDevice::FromIdAsync(device)?.get()?;
        let found = device
            .GetGattServicesForUuidWithCacheModeAsync(uuid(SERVICE), BluetoothCacheMode::Uncached)?
            .get()?;
        succeeded(found.Status()?, "looking for the battery")?;
        let service = found
            .Services()?
            .into_iter()
            .next()
            .ok_or_else(|| Error::new(E_FAIL, "the battery is not offered"))?;
        let found = service
            .GetCharacteristicsForUuidWithCacheModeAsync(uuid(LEVEL), BluetoothCacheMode::Uncached)?
            .get()?;
        succeeded(found.Status()?, "looking for the charge")?;
        let level = found
            .Characteristics()?
            .into_iter()
            .next()
            .ok_or_else(|| Error::new(E_FAIL, "the charge is missing"))?;
        let link = Self {
            service,
            level,
            _device: device,
        };
        charge.set(Some(link.read()?));

        let heard = charge.clone();
        link.level.ValueChanged(&TypedEventHandler::new(
            move |_, args: &Option<GattValueChangedEventArgs>| {
                if let Some(args) = args {
                    heard.set(Some(percent(&args.CharacteristicValue()?)?));
                }
                Ok(())
            },
        ))?;
        let told = link
            .level
            .WriteClientCharacteristicConfigurationDescriptorAsync(
                GattClientCharacteristicConfigurationDescriptorValue::Notify,
            )?
            .get()?;
        // Reading now and then is enough.
        if let Err(e) = succeeded(told, "subscribing to the charge") {
            debug!("iPhone battery: {e}");
        }
        Ok(link)
    }

    fn read(&self) -> Result<u8> {
        let answer = self
            .level
            .ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached)?
            .get()?;
        succeeded(answer.Status()?, "reading the charge")?;
        percent(&answer.Value()?)
    }

    /// Returns when asked to stop, or with `Timeout` when the iPhone stopped answering.
    fn keep_reading(
        &self,
        charge: &Charge,
        stopped: &mpsc::Receiver<()>,
    ) -> std::result::Result<(), RecvTimeoutError> {
        loop {
            stopped_or_timeout(stopped)?;
            match self.read() {
                Ok(percent) => charge.set(Some(percent)),
                Err(e) => {
                    debug!("iPhone battery: {e}");
                    return Err(RecvTimeoutError::Timeout);
                }
            }
        }
    }
}

/// `Ok` once it is time to read again.
fn stopped_or_timeout(stopped: &mpsc::Receiver<()>) -> std::result::Result<(), RecvTimeoutError> {
    match stopped.recv_timeout(READ_AGAIN) {
        Err(RecvTimeoutError::Timeout) => Ok(()),
        _ => Err(RecvTimeoutError::Disconnected),
    }
}

fn percent(value: &IBuffer) -> Result<u8> {
    let percent = DataReader::FromBuffer(value)?.ReadByte()?;
    if percent > 100 {
        return Err(Error::new(E_FAIL, "not a charge"));
    }
    Ok(percent)
}

#[cfg(test)]
mod tests {
    use super::super::peripheral::buffer;
    use super::*;

    #[test]
    fn only_takes_a_percentage() {
        assert_eq!(percent(&buffer(&[78]).unwrap()).unwrap(), 78);
        assert!(percent(&buffer(&[101]).unwrap()).is_err());
        assert!(percent(&buffer(&[]).unwrap()).is_err());
    }

    /// Needs an iPhone that is connected to this PC over Bluetooth. Only reads.
    #[test]
    #[ignore = "needs a connected iPhone"]
    fn reads_the_charge_of_the_connected_iphone() {
        use windows::Devices::Bluetooth::BluetoothConnectionStatus;
        use windows::Devices::Enumeration::DeviceInformation;
        let connected = BluetoothLEDevice::GetDeviceSelectorFromConnectionStatus(
            BluetoothConnectionStatus::Connected,
        )
        .unwrap();
        let devices = DeviceInformation::FindAllAsyncAqsFilter(&connected)
            .unwrap()
            .get()
            .unwrap();
        let charge = Charge::default();
        let _followers: Vec<_> = devices
            .into_iter()
            .map(|device| charge.follow(device.Id().unwrap()))
            .collect();
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while charge.percent().is_none() && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(200));
        }
        println!("charge: {:?}", charge.percent());
        assert!(charge.percent().is_some());
    }
}
