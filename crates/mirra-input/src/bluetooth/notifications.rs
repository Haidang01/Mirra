//! Reads the iPhone's notifications over the Bluetooth connection that carries the touches.
//!
//! The iPhone only allows it while "Share System Notifications" is on for this PC in its
//! Bluetooth settings. Texts are handed on and never logged.

use super::ancs::{Conversation, PhoneNotification, Step};
use super::peripheral::buffer;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tracing::{debug, info, warn};
use windows::core::{Error, Result, GUID, HSTRING};
use windows::Devices::Bluetooth::GenericAttributeProfile::*;
use windows::Devices::Bluetooth::{BluetoothCacheMode, BluetoothLEDevice};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::DataReader;
use windows::Win32::Foundation::{E_ACCESSDENIED, E_FAIL};

const SERVICE: GUID = GUID::from_u128(0x7905F431_B5CE_4E99_A40F_4B1E122D00D0);
const NOTIFICATION_SOURCE: GUID = GUID::from_u128(0x9FBF120D_6301_42D9_8C58_25E699A21DBD);
const CONTROL_POINT: GUID = GUID::from_u128(0x69D1D8F3_45E1_49A8_9821_9BBDFDAAD9D9);
const DATA_SOURCE: GUID = GUID::from_u128(0x22EAC6E9_24D6_4BB5_BE44_B36ACE7C7BFB);

/// How often to try again while the iPhone does not share its notifications.
const RETRY: Duration = Duration::from_secs(15);
const ANSWER_TIME: Duration = Duration::from_secs(4);
const IDLE: Duration = Duration::from_secs(3600);

/// Where the iPhone's notifications go. Called from a background thread.
pub trait NotificationSink: Send + Sync {
    /// Whether the user wants notifications now. While `false` no text is read from the iPhone.
    fn is_wanted(&self) -> bool;
    fn show(&self, notification: &PhoneNotification);
    /// The notification was read or removed on the iPhone.
    fn remove(&self, id: u32);
}

/// Tells the Bluetooth thread where notifications go.
#[derive(Clone, Default)]
pub struct PhoneNotifications(Arc<OnceLock<Arc<dyn NotificationSink>>>);

impl PhoneNotifications {
    pub fn deliver_to(&self, sink: Arc<dyn NotificationSink>) {
        let _ = self.0.set(sink);
    }

    /// Starts reading from the connected iPhone. `None` if nobody asked for notifications.
    pub(super) fn listen(&self, device: HSTRING) -> Option<Listener> {
        let sink = Arc::clone(self.0.get()?);
        let (events, inbox) = mpsc::channel();
        let sender = events.clone();
        std::thread::Builder::new()
            .name("bluetooth-notifications".into())
            .spawn(move || listen(&device, &sender, &inbox, &*sink))
            .inspect_err(|e| warn!("iPhone notifications unavailable: {e}"))
            .ok()?;
        Some(Listener(events))
    }
}

enum Event {
    Announced(Vec<u8>),
    Answered(Vec<u8>),
    Stop,
}

/// Dropping it stops reading. Does not wait, because Bluetooth calls can take long to give up.
pub(super) struct Listener(Sender<Event>);

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.0.send(Event::Stop);
    }
}

fn listen(
    device: &HSTRING,
    events: &Sender<Event>,
    inbox: &mpsc::Receiver<Event>,
    sink: &dyn NotificationSink,
) {
    let mut is_first_try = true;
    let link = loop {
        match Link::open(device, events) {
            Ok(link) => break link,
            Err(e) if is_first_try => info!(
                "iPhone notifications are not shared ({e}). On the iPhone: Settings > Bluetooth > (i) next to this PC > Share System Notifications"
            ),
            Err(e) => debug!("iPhone notifications still not shared: {e}"),
        }
        is_first_try = false;
        // Announcements of a link that only half worked are of no use.
        let retry_at = std::time::Instant::now() + RETRY;
        loop {
            let left = retry_at.saturating_duration_since(std::time::Instant::now());
            match inbox.recv_timeout(left) {
                Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => break,
            }
        }
    };
    info!("iPhone notifications: connected");

    let mut talk = Conversation::default();
    loop {
        let patience = if talk.is_waiting() { ANSWER_TIME } else { IDLE };
        let mut steps = match inbox.recv_timeout(patience) {
            Ok(Event::Announced(packet)) => talk.announced(&packet, sink.is_wanted()),
            Ok(Event::Answered(packet)) => talk.answered(&packet),
            Err(RecvTimeoutError::Timeout) => talk.unanswered(),
            Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => return,
        };
        // A refused question leads to the next one, so the list can grow while it is handled.
        while !steps.is_empty() {
            for step in std::mem::take(&mut steps) {
                match step {
                    Step::Show(notification) => sink.show(&notification),
                    Step::Remove(id) => sink.remove(id),
                    Step::Ask(question) => {
                        if let Err(e) = link.ask(&question) {
                            debug!("iPhone notifications: question refused: {e}");
                            steps.extend(talk.unanswered());
                        }
                    }
                }
            }
        }
    }
}

/// Subscription to the notification service of one iPhone.
struct Link {
    service: GattDeviceService,
    control: GattCharacteristic,
    // Windows stops delivering when these are dropped.
    _sources: [GattCharacteristic; 2],
    _device: BluetoothLEDevice,
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.service.Close();
    }
}

impl Link {
    fn open(device: &HSTRING, events: &Sender<Event>) -> Result<Self> {
        let device = BluetoothLEDevice::FromIdAsync(device)?.get()?;
        let found = device
            .GetGattServicesForUuidWithCacheModeAsync(SERVICE, BluetoothCacheMode::Uncached)?
            .get()?;
        succeeded(found.Status()?, "looking for the service")?;
        let services = found.Services()?;
        if services.Size()? == 0 {
            return Err(Error::new(E_FAIL, "the service is not offered"));
        }
        let service = services.GetAt(0)?;
        let characteristic = |id| {
            let found = service
                .GetCharacteristicsForUuidWithCacheModeAsync(id, BluetoothCacheMode::Uncached)?
                .get()?;
            succeeded(found.Status()?, "looking for a characteristic")?;
            let found = found.Characteristics()?;
            if found.Size()? == 0 {
                return Err(Error::new(E_FAIL, "a characteristic is missing"));
            }
            found.GetAt(0)
        };
        let control = characteristic(CONTROL_POINT)?;
        // Answers first: announcements start as soon as the second one is on.
        let answers = characteristic(DATA_SOURCE)?;
        subscribe(&answers, events, Event::Answered)?;
        let announcements = characteristic(NOTIFICATION_SOURCE)?;
        subscribe(&announcements, events, Event::Announced)?;
        Ok(Self {
            control,
            _sources: [answers, announcements],
            _device: device,
            service,
        })
    }

    fn ask(&self, question: &[u8]) -> Result<()> {
        let result = self
            .control
            .WriteValueWithResultAsync(&buffer(question)?)?
            .get()?;
        succeeded(result.Status()?, "asking")
    }
}

fn subscribe(
    source: &GattCharacteristic,
    events: &Sender<Event>,
    wrap: fn(Vec<u8>) -> Event,
) -> Result<()> {
    let events = events.clone();
    source.ValueChanged(&TypedEventHandler::new(
        move |_, args: &Option<GattValueChangedEventArgs>| {
            if let Some(args) = args {
                let value = args.CharacteristicValue()?;
                let mut bytes = vec![0; value.Length()? as usize];
                DataReader::FromBuffer(&value)?.ReadBytes(&mut bytes)?;
                let _ = events.send(wrap(bytes));
            }
            Ok(())
        },
    ))?;
    let status = source
        .WriteClientCharacteristicConfigurationDescriptorAsync(
            GattClientCharacteristicConfigurationDescriptorValue::Notify,
        )?
        .get()?;
    succeeded(status, "subscribing")
}

pub(super) fn succeeded(status: GattCommunicationStatus, what: &str) -> Result<()> {
    match status {
        GattCommunicationStatus::Success => Ok(()),
        GattCommunicationStatus::AccessDenied => {
            Err(Error::new(E_ACCESSDENIED, format!("{what}: access denied")))
        }
        status => Err(Error::new(E_FAIL, format!("{what}: status {}", status.0))),
    }
}
