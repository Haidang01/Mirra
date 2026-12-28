//! Publishes this PC as a Bluetooth LE HID device through the Windows GATT server.
//!
//! Follows the service layout of IceScreen Touch (`HidPeripheral.cs`), Copyright (c) 2026
//! Shin-plaster, MIT License (see `LICENSE-IceScreenTouch`). All Bluetooth calls run on one thread, in order.

use super::battery::{Charge, Follower};
use super::keep_awake::{KeepAwake, KeepAwakeTimer};
use super::notifications::{Listener, PhoneNotifications};
use super::reports;
use mirra_core::{MirraError, Result};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info, warn};
use windows::core::{IUnknown, Interface, GUID, HRESULT, HSTRING};
use windows::Devices::Bluetooth::GenericAttributeProfile::*;
use windows::Devices::Bluetooth::{
    BluetoothAdapter, BluetoothError, BluetoothLEDevice, BluetoothLEPreferredConnectionParameters,
    BluetoothLEPreferredConnectionParametersRequest,
};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::{DataWriter, IBuffer};

/// How often a subscriber that is not paired yet is checked again.
const PAIRING_RECHECK: Duration = Duration::from_secs(2);
/// How often Windows is asked whether it still offers our services. It drops them when Bluetooth
/// is switched off or the PC sleeps.
const HEALTH_CHECK: Duration = Duration::from_secs(3);
const REPORT_IDS: [u8; 4] = [
    reports::MOUSE_REPORT,
    reports::TOUCH_REPORT,
    reports::CONSUMER_REPORT,
    reports::KEYBOARD_REPORT,
];

enum Command {
    Send {
        report_id: u8,
        payload: Vec<u8>,
        done: oneshot::Sender<Result<()>>,
    },
    SubscribersChanged,
    HealthCheck,
}

/// Handle to the Bluetooth thread. Dropping it stops advertising.
pub struct HidPeripheral {
    commands: mpsc::Sender<Command>,
    connected: Arc<AtomicBool>,
    phone_id: Arc<Mutex<Option<String>>>,
    charge: Charge,
}

fn bluetooth_error(e: windows::core::Error) -> MirraError {
    MirraError::Input(format!("Bluetooth: {e}"))
}

fn check(error: windows::core::Result<BluetoothError>, what: &str) -> Result<()> {
    match error.map_err(bluetooth_error)? {
        BluetoothError::Success => Ok(()),
        e => Err(MirraError::Input(format!(
            "Bluetooth: {what} failed (error {})",
            e.0
        ))),
    }
}

/// Full 128-bit form of a 16-bit Bluetooth UUID.
pub(super) fn uuid(short: u16) -> GUID {
    GUID::from_u128(((short as u128) << 96) | 0x0000_0000_0000_1000_8000_0080_5F9B_34FB)
}

pub(super) fn buffer(bytes: &[u8]) -> windows::core::Result<IBuffer> {
    let writer = DataWriter::new()?;
    writer.WriteBytes(bytes)?;
    writer.DetachBuffer()
}

impl HidPeripheral {
    /// Publishes the services and starts advertising. Blocks for a moment while Windows does so.
    pub fn start(keep_awake: KeepAwake, notifications: PhoneNotifications) -> Result<Self> {
        let (commands, inbox) = mpsc::channel(64);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let connected = Arc::new(AtomicBool::new(false));
        let thread_connected = Arc::clone(&connected);
        let phone_id = Arc::<Mutex<Option<String>>>::default();
        let thread_phone_id = Arc::clone(&phone_id);
        let charge = Charge::default();
        let thread_charge = charge.clone();
        // Weak, so that the event handlers do not keep the thread's inbox open.
        let events = commands.downgrade();
        let timer = commands.downgrade();
        std::thread::Builder::new()
            .name("bluetooth-health".into())
            .spawn(move || loop {
                std::thread::sleep(HEALTH_CHECK);
                match timer.upgrade() {
                    Some(commands) => _ = commands.try_send(Command::HealthCheck),
                    None => break,
                }
            })?;
        std::thread::Builder::new()
            .name("bluetooth-hid".into())
            .spawn(move || match Server::publish(events) {
                Ok(server) => {
                    let _ = ready_tx.send(Ok(()));
                    server.run(
                        inbox,
                        &thread_connected,
                        &thread_phone_id,
                        &thread_charge,
                        &keep_awake,
                        &notifications,
                    );
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            })?;
        ready_rx
            .recv_timeout(Duration::from_secs(15))
            .map_err(|_| MirraError::Input("Bluetooth: Windows did not answer in time".into()))??;
        Ok(Self {
            commands,
            connected,
            phone_id,
            charge,
        })
    }

    /// Bluetooth address of the phone that listens to touch reports.
    pub fn phone_id(&self) -> Option<String> {
        self.phone_id
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Percent of the phone that listens to touch reports.
    pub fn phone_battery(&self) -> Option<u8> {
        self.charge.percent().filter(|_| self.is_connected())
    }

    /// `true` while a paired phone listens to touch reports.
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    pub async fn send(&self, report_id: u8, payload: Vec<u8>) -> Result<()> {
        let (done, sent) = oneshot::channel();
        let command = Command::Send {
            report_id,
            payload,
            done,
        };
        self.commands
            .send(command)
            .await
            .map_err(|_| MirraError::Input("Bluetooth: control thread stopped".into()))?;
        match tokio::time::timeout(Duration::from_millis(800), sent).await {
            Ok(Ok(result)) => result,
            _ => Err(MirraError::Input(
                "Bluetooth: the phone did not take the input in time".into(),
            )),
        }
    }
}

struct Phone {
    paired: bool,
    checked_at: Instant,
    // Dropping these would end the fast connection.
    _fast: Option<(
        BluetoothLEDevice,
        BluetoothLEPreferredConnectionParametersRequest,
    )>,
}

struct Server {
    providers: Vec<GattServiceProvider>,
    reports: Vec<(u8, GattLocalCharacteristic)>,
    phones: HashMap<String, Phone>,
    /// Last known connection interval, in steps of 1.25 ms. Windows keeps an iPhone that went out
    /// of reach as a listener, with an interval of zero.
    interval: Option<u16>,
    events: mpsc::WeakSender<Command>,
}

impl Drop for Server {
    fn drop(&mut self) {
        for provider in &self.providers {
            let _ = provider.StopAdvertising();
        }
    }
}

impl Server {
    fn publish(events: mpsc::WeakSender<Command>) -> Result<Self> {
        let adapter = BluetoothAdapter::GetDefaultAsync()
            .and_then(|op| op.get())
            .map_err(|_| MirraError::Input("Bluetooth is off or missing on this PC".into()))?;
        if !adapter
            .IsPeripheralRoleSupported()
            .map_err(bluetooth_error)?
        {
            return Err(MirraError::Input(
                "This PC's Bluetooth cannot act as a mouse or keyboard (no LE peripheral role)"
                    .into(),
            ));
        }

        let mut server = Self {
            providers: Vec::new(),
            reports: Vec::new(),
            phones: HashMap::new(),
            interval: None,
            events: events.clone(),
        };
        // Best effort: most HID hosts expect a battery level.
        if let Err(e) = server.publish_battery() {
            debug!("Bluetooth battery service skipped: {e}");
        }
        server.publish_hid(&events)?;
        for provider in &server.providers {
            advertising(true)
                .and_then(|parameters| provider.StartAdvertisingWithParameters(&parameters))
                .map_err(bluetooth_error)?;
        }
        Ok(server)
    }

    fn create_provider(service: u16, name: &'static str) -> Result<GattServiceProvider> {
        let result = GattServiceProvider::CreateAsync(uuid(service))
            .and_then(|op| op.get())
            .map_err(bluetooth_error)?;
        check(result.Error(), name)?;
        let provider = result.ServiceProvider().map_err(bluetooth_error)?;
        provider
            .AdvertisementStatusChanged(&TypedEventHandler::new(
                move |_, args: &Option<GattServiceProviderAdvertisementStatusChangedEventArgs>| {
                    if let Some(args) = args {
                        match args.Status()? {
                            GattServiceProviderAdvertisementStatus::Started
                            | GattServiceProviderAdvertisementStatus::StartedWithoutAllAdvertisementData => {
                                info!("Bluetooth {name}: visible to the iPhone")
                            }
                            // Windows also reports this, without an error, while it restarts
                            // advertising for the next service.
                            GattServiceProviderAdvertisementStatus::Aborted
                                if args.Error()? != BluetoothError::Success => warn!(
                                "Bluetooth {name}: stopped by Windows (error {}); another app may be using it",
                                args.Error()?.0
                            ),
                            _ => debug!("Bluetooth {name}: not advertising"),
                        }
                    }
                    Ok(())
                },
            ))
            .map_err(bluetooth_error)?;
        Ok(provider)
    }

    fn create_characteristic(
        provider: &GattServiceProvider,
        id: u16,
        properties: GattCharacteristicProperties,
        value: Option<&[u8]>,
        encrypted: bool,
    ) -> Result<GattLocalCharacteristic> {
        let create = || -> windows::core::Result<GattLocalCharacteristicResult> {
            let p = GattLocalCharacteristicParameters::new()?;
            p.SetCharacteristicProperties(properties)?;
            if let Some(value) = value {
                p.SetStaticValue(&buffer(value)?)?;
            }
            if encrypted {
                p.SetReadProtectionLevel(GattProtectionLevel::EncryptionRequired)?;
                p.SetWriteProtectionLevel(GattProtectionLevel::EncryptionRequired)?;
            }
            provider
                .Service()?
                .CreateCharacteristicAsync(uuid(id), &p)?
                .get()
        };
        let result = create().map_err(bluetooth_error)?;
        check(result.Error(), "publishing a characteristic")?;
        result.Characteristic().map_err(bluetooth_error)
    }

    fn publish_battery(&mut self) -> Result<()> {
        let battery = Self::create_provider(0x180F, "battery")?;
        Self::create_characteristic(
            &battery,
            0x2A19,
            GattCharacteristicProperties::Read,
            Some(&[100]),
            false,
        )?;
        self.providers.push(battery);
        Ok(())
    }

    fn publish_hid(&mut self, events: &mpsc::WeakSender<Command>) -> Result<()> {
        use GattCharacteristicProperties as P;
        let hid = Self::create_provider(0x1812, "touch and keyboard")?;
        Self::create_characteristic(&hid, 0x2A4A, P::Read, Some(&reports::HID_INFORMATION), true)?;
        Self::create_characteristic(&hid, 0x2A4B, P::Read, Some(&reports::report_map()), true)?;
        // Control point and protocol mode: accepted, but only the report protocol is supported.
        let control =
            Self::create_characteristic(&hid, 0x2A4C, P::WriteWithoutResponse, None, true)?;
        accept_writes(&control).map_err(bluetooth_error)?;
        let mode = Self::create_characteristic(
            &hid,
            0x2A4E,
            P::Read | P::WriteWithoutResponse,
            None,
            true,
        )?;
        accept_writes(&mode).map_err(bluetooth_error)?;
        answer_reads(&mode, vec![1]).map_err(bluetooth_error)?;

        for id in REPORT_IDS {
            let report =
                Self::create_characteristic(&hid, 0x2A4D, P::Read | P::Notify, None, true)?;
            // Reads always see an idle report, so no other device can read what is being typed.
            answer_reads(&report, reports::idle(id)).map_err(bluetooth_error)?;
            let events = events.clone();
            report
                .SubscribedClientsChanged(&TypedEventHandler::new(move |_, _| {
                    if let Some(events) = events.upgrade() {
                        let _ = events.try_send(Command::SubscribersChanged);
                    }
                    Ok(())
                }))
                .map_err(bluetooth_error)?;
            let reference = || -> windows::core::Result<GattLocalDescriptorResult> {
                let p = GattLocalDescriptorParameters::new()?;
                p.SetStaticValue(&buffer(&[id, 0x01])?)?;
                p.SetReadProtectionLevel(GattProtectionLevel::EncryptionRequired)?;
                report.CreateDescriptorAsync(uuid(0x2908), &p)?.get()
            };
            check(
                reference().map_err(bluetooth_error)?.Error(),
                "publishing a report reference",
            )?;
            self.reports.push((id, report));
        }
        self.providers.push(hid);
        Ok(())
    }

    /// Whether Windows still offers the touch and keyboard service.
    fn is_published(&self) -> bool {
        self.providers.last().is_some_and(|hid| {
            matches!(
                hid.AdvertisementStatus(),
                Ok(GattServiceProviderAdvertisementStatus::Started
                    | GattServiceProviderAdvertisementStatus::StartedWithoutAllAdvertisementData)
            )
        })
    }

    /// Announcing takes radio time from the PC's own Bluetooth mouse and keyboard, so it stops
    /// while the iPhone is connected. The services stay available to the iPhone.
    fn announce(&mut self, on: bool) {
        let update = advertising(on).and_then(|parameters| {
            self.providers
                .iter()
                .try_for_each(|p| update_advertising(p, &parameters))
        });
        match update {
            Ok(()) => debug!(
                "Bluetooth control: announcing {}",
                if on { "on" } else { "off" }
            ),
            // Older Windows cannot change it and simply keeps announcing.
            Err(e) => debug!("Bluetooth control: announcing not changed: {e}"),
        }
    }

    /// Offers the services again. A paired iPhone then connects by itself.
    fn republish(&mut self) {
        let events = self.events.clone();
        // Windows refuses a second copy, so the old one goes first.
        *self = Self {
            providers: Vec::new(),
            reports: Vec::new(),
            phones: HashMap::new(),
            interval: None,
            events: events.clone(),
        };
        match Self::publish(events) {
            Ok(server) => {
                *self = server;
                info!("Bluetooth control: available again");
            }
            Err(e) => debug!("Bluetooth is not back yet: {e}"),
        }
    }

    fn run(
        mut self,
        mut inbox: mpsc::Receiver<Command>,
        connected: &AtomicBool,
        phone_id: &Mutex<Option<String>>,
        charge: &Charge,
        keep_awake: &KeepAwake,
        notifications: &PhoneNotifications,
    ) {
        let mut listener: Option<Listener> = None;
        let mut follower: Option<Follower> = None;
        let mut missed_checks = 0;
        let mut awake = KeepAwakeTimer::new(Instant::now());
        while let Some(command) = inbox.blocking_recv() {
            match command {
                Command::Send {
                    report_id,
                    payload,
                    done,
                } => {
                    awake.input_sent(Instant::now());
                    let _ = done.send(self.send(report_id, &payload));
                }
                Command::SubscribersChanged => {}
                Command::HealthCheck => {
                    self.check_interval();
                    if listener.is_none() && !self.is_out_of_reach() {
                        listener = self
                            .phone(reports::TOUCH_REPORT)
                            .and_then(|phone| device_id(&phone).ok())
                            .and_then(|id| notifications.listen(id));
                    }
                    if follower.is_none() && !self.is_out_of_reach() {
                        follower = self
                            .phone(reports::TOUCH_REPORT)
                            .and_then(|phone| device_id(&phone).ok())
                            .and_then(|id| charge.follow(id));
                    }
                    if self.is_published() || self.phone(reports::TOUCH_REPORT).is_some() {
                        missed_checks = 0;
                    } else {
                        // Once can be Windows restarting its advertising.
                        missed_checks += 1;
                        if missed_checks == 2 {
                            warn!("Bluetooth control: lost, waiting for Bluetooth to come back");
                        }
                        if missed_checks >= 2 {
                            self.republish();
                        }
                    }
                    let mirroring = connected.load(Ordering::Relaxed) && keep_awake.is_mirroring();
                    if awake.is_due(Instant::now(), mirroring) {
                        if let Err(e) = self.touch_shift() {
                            debug!("Bluetooth control: keep-awake signal not sent: {e}");
                        }
                    }
                }
            }
            let phone = self.phone(reports::TOUCH_REPORT);
            if phone.is_none() {
                self.interval = None;
            }
            let now = phone.is_some() && !self.is_out_of_reach();
            // Windows names it "BluetoothLE#BluetoothLE<this PC>-<the phone>".
            *phone_id.lock().unwrap_or_else(PoisonError::into_inner) = phone
                .and_then(|phone| device_id(&phone).ok())
                .and_then(|id| Some(id.to_string().rsplit_once('-')?.1.to_string()));
            if connected.swap(now, Ordering::Relaxed) != now {
                if !now {
                    listener = None;
                    follower = None;
                    // The next connection has to ask for the fast interval again.
                    self.phones.clear();
                }
                self.announce(!now);
                info!(
                    "Bluetooth control: iPhone {}",
                    if now { "connected" } else { "disconnected" }
                );
            }
        }
    }

    /// The paired phone that subscribed last; input never goes to more than one device.
    fn phone(&mut self, report_id: u8) -> Option<GattSubscribedClient> {
        let report = &self.reports.iter().find(|(id, _)| *id == report_id)?.1;
        let clients: Vec<_> = report.SubscribedClients().ok()?.into_iter().collect();
        clients
            .into_iter()
            .rev()
            .find(|client| device_id(client).is_ok_and(|id| self.is_paired(&id)))
    }

    fn is_paired(&mut self, id: &HSTRING) -> bool {
        let key = id.to_string();
        if let Some(phone) = self.phones.get(&key) {
            if phone.paired || phone.checked_at.elapsed() < PAIRING_RECHECK {
                return phone.paired;
            }
        }
        let look_up = || -> windows::core::Result<(bool, BluetoothLEDevice)> {
            let device = BluetoothLEDevice::FromIdAsync(id)?.get()?;
            let paired = device.DeviceInformation()?.Pairing()?.IsPaired()?;
            Ok((paired, device))
        };
        let (paired, fast) = match look_up() {
            Ok((true, device)) => {
                // Shorter connection interval for less delay. Windows 11 only.
                let request = BluetoothLEPreferredConnectionParameters::ThroughputOptimized()
                    .and_then(|p| device.RequestPreferredConnectionParameters(&p));
                (true, request.ok().map(|r| (device, r)))
            }
            Ok((false, _)) => (false, None),
            Err(e) => {
                debug!("Bluetooth pairing check failed: {e}");
                (false, None)
            }
        };
        self.phones.insert(
            key,
            Phone {
                paired,
                checked_at: Instant::now(),
                _fast: fast,
            },
        );
        paired
    }

    fn is_out_of_reach(&self) -> bool {
        self.interval == Some(0)
    }

    /// The phone decides how often it listens, whatever we asked for.
    fn check_interval(&mut self) {
        if self.phones.is_empty() {
            // Looked up anew after this; until then nothing is known.
            return;
        }
        let interval = self.phones.values().find_map(|phone| {
            let (device, _) = phone._fast.as_ref()?;
            let units = device.GetConnectionParameters().ok()?.ConnectionInterval();
            units.ok()
        });
        if interval == self.interval {
            return;
        }
        self.interval = interval;
        match interval {
            Some(0) => info!("Bluetooth control: the iPhone is out of reach"),
            Some(steps) => info!(
                "Bluetooth control: the iPhone listens every {} ms",
                f32::from(steps) * 1.25
            ),
            None => {}
        }
    }

    /// Presses Shift alone. It types nothing, but iOS counts it as use of the phone.
    fn touch_shift(&mut self) -> Result<()> {
        let id = reports::KEYBOARD_REPORT;
        let pressed = self.send(id, &reports::keyboard(reports::LEFT_SHIFT, 0));
        // A lost release would leave Shift down.
        self.send(id, &reports::idle(id))
            .or_else(|_| self.send(id, &reports::idle(id)))?;
        debug!("Bluetooth control: keep-awake signal sent");
        pressed
    }

    fn send(&mut self, report_id: u8, payload: &[u8]) -> Result<()> {
        let phone = self
            .phone(report_id)
            .ok_or_else(|| MirraError::Input("Bluetooth: no paired iPhone is connected".into()))?;
        let report = &self
            .reports
            .iter()
            .find(|(id, _)| *id == report_id)
            .ok_or_else(|| MirraError::Input("Bluetooth: unknown report".into()))?
            .1;
        let status = buffer(payload)
            .and_then(|b| report.NotifyValueForSubscribedClientAsync(&b, &phone))
            .and_then(|op| op.get())
            .and_then(|r| r.Status())
            .map_err(bluetooth_error)?;
        if status == GattCommunicationStatus::Success {
            Ok(())
        } else {
            Err(MirraError::Input(format!(
                "Bluetooth: the iPhone did not receive the input (status {})",
                status.0
            )))
        }
    }
}

fn device_id(client: &GattSubscribedClient) -> windows::core::Result<HSTRING> {
    client.Session()?.DeviceId()?.Id()
}

fn advertising(on: bool) -> windows::core::Result<GattServiceProviderAdvertisingParameters> {
    let parameters = GattServiceProviderAdvertisingParameters::new()?;
    parameters.SetIsConnectable(on)?;
    parameters.SetIsDiscoverable(on)?;
    Ok(parameters)
}

/// `GattServiceProvider.UpdateAdvertisingParameters`, which this version of the `windows` crate
/// does not have yet. Fails on Windows versions without it.
fn update_advertising(
    provider: &GattServiceProvider,
    parameters: &GattServiceProviderAdvertisingParameters,
) -> windows::core::Result<()> {
    const PROVIDER_2: GUID = GUID::from_u128(0x9ef531a9_cf12_59a3_a81c_362f4aabaacf);
    /// First method after the three of `IUnknown` and the three of `IInspectable`.
    const UPDATE: usize = 6;
    type Update = unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT;

    let mut raw = std::ptr::null_mut();
    // SAFETY: `query` returns an owned pointer to the asked interface, released by `_owner`. Its
    // method table is fixed by the interface id, and both pointers outlive the call.
    unsafe {
        provider.query(&PROVIDER_2, &mut raw).ok()?;
        let _owner = IUnknown::from_raw(raw);
        let methods = *raw.cast::<*const *const c_void>();
        let update: Update = std::mem::transmute(*methods.add(UPDATE));
        update(raw, parameters.as_raw()).ok()
    }
}

fn answer_reads(ch: &GattLocalCharacteristic, value: Vec<u8>) -> windows::core::Result<()> {
    ch.ReadRequested(&TypedEventHandler::new(
        move |_, args: &Option<GattReadRequestedEventArgs>| {
            if let Some(args) = args {
                let deferral = args.GetDeferral()?;
                let answered = args
                    .GetRequestAsync()
                    .and_then(|op| op.get())
                    .and_then(|request| request.RespondWithValue(&buffer(&value)?));
                deferral.Complete()?;
                answered?;
            }
            Ok(())
        },
    ))?;
    Ok(())
}

fn accept_writes(ch: &GattLocalCharacteristic) -> windows::core::Result<()> {
    ch.WriteRequested(&TypedEventHandler::new(
        move |_, args: &Option<GattWriteRequestedEventArgs>| {
            if let Some(args) = args {
                let deferral = args.GetDeferral()?;
                let answered = args
                    .GetRequestAsync()
                    .and_then(|op| op.get())
                    .and_then(|r| {
                        if r.Option()? == GattWriteOption::WriteWithResponse {
                            r.Respond()?;
                        }
                        Ok(())
                    });
                deferral.Complete()?;
                answered?;
            }
            Ok(())
        },
    ))?;
    Ok(())
}
