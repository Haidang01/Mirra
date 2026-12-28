//! Controls the iPhone over Bluetooth: the PC acts as a touch screen and keyboard.
//!
//! Works without iOS 27, Developer Mode or an app on the phone. On the iPhone, the PC must be
//! paired and Settings > Accessibility > Zoom must be on; iOS ignores the touch screen otherwise.

#[cfg(target_os = "windows")]
mod airplay_beacon;
#[cfg(target_os = "windows")]
mod ancs;
#[cfg(target_os = "windows")]
mod battery;
#[cfg(target_os = "windows")]
mod keep_awake;
#[cfg(target_os = "windows")]
mod notifications;
#[cfg(target_os = "windows")]
mod peripheral;
pub mod reports;

#[cfg(target_os = "windows")]
pub use airplay_beacon::AirPlayBeacon;
#[cfg(target_os = "windows")]
pub use ancs::PhoneNotification;
#[cfg(target_os = "windows")]
pub use backend::BluetoothInputBackend;
#[cfg(target_os = "windows")]
pub use keep_awake::KeepAwake;
#[cfg(target_os = "windows")]
pub use notifications::{NotificationSink, PhoneNotifications};

#[cfg(target_os = "windows")]
mod backend {
    use super::keep_awake::KeepAwake;
    use super::notifications::PhoneNotifications;
    use super::peripheral::HidPeripheral;
    use super::reports::{self, Contact, AXIS_MAX, LEFT_SHIFT};
    use async_trait::async_trait;
    use mirra_core::vietnamese::{char_to_hid_usage, search_keys, vietnamese_char_for_mode};
    use mirra_core::{
        HardwareButton, InputBackend, KeyAction, MirraError, Point, Result, ScreenSize,
        TelemetryTracker, VietnameseInputMode,
    };
    use std::sync::RwLock;
    use std::time::{Duration, Instant};
    use tracing::debug;

    const LEFT_CONTROL: u8 = 0x01;
    const LEFT_COMMAND: u8 = 0x08;
    /// Time between two positions of a generated swipe.
    const STEP: Duration = Duration::from_millis(12);
    const KEY_HOLD: Duration = Duration::from_millis(12);
    const BUTTON_HOLD: Duration = Duration::from_millis(60);
    const SPACE: u8 = 0x2C;
    const ENTER: u8 = 0x28;
    const KEY_A: u8 = 0x04;
    /// The iPhone's animations: to the Home Screen, opening the search, showing what it found.
    const GOING_HOME: Duration = Duration::from_millis(700);
    const OPENING_SEARCH: Duration = Duration::from_millis(700);
    const SEARCHING: Duration = Duration::from_millis(900);

    pub struct BluetoothInputBackend {
        peripheral: HidPeripheral,
        size: ScreenSize,
        telemetry: TelemetryTracker,
        vietnamese: RwLock<VietnameseInputMode>,
        keep_awake: KeepAwake,
        notifications: PhoneNotifications,
        /// Two searches at once would mix their letters.
        searching: tokio::sync::Mutex<()>,
    }

    impl BluetoothInputBackend {
        /// Makes the PC visible to the iPhone. `size` is the phone's portrait size in points.
        pub fn start(size: ScreenSize, telemetry: TelemetryTracker) -> Result<Self> {
            let keep_awake = KeepAwake::default();
            let notifications = PhoneNotifications::default();
            Ok(Self {
                peripheral: HidPeripheral::start(keep_awake.clone(), notifications.clone())?,
                size,
                telemetry,
                vietnamese: RwLock::new(VietnameseInputMode::Vni),
                keep_awake,
                notifications,
                searching: tokio::sync::Mutex::default(),
            })
        }

        /// Give it the AirPlay status to stop the iPhone from locking while it mirrors.
        pub fn keep_awake(&self) -> KeepAwake {
            self.keep_awake.clone()
        }

        /// Give it somewhere to show the iPhone's notifications; otherwise they are not read.
        pub fn notifications(&self) -> PhoneNotifications {
            self.notifications.clone()
        }

        async fn send(&self, report_id: u8, payload: Vec<u8>) -> Result<()> {
            let start = Instant::now();
            self.peripheral.send(report_id, payload).await?;
            let taken = start.elapsed();
            self.telemetry
                .record_input_rtt(taken.as_secs_f32() * 1000.0);
            debug!(
                "Bluetooth: report {report_id} sent in {} ms",
                taken.as_millis()
            );
            Ok(())
        }

        async fn touch(&self, points: &[Point], down: bool) -> Result<()> {
            let contacts: Vec<Contact> = (0..)
                .zip(points)
                .map(|(id, p)| contact(id, *p, self.size, down))
                .collect();
            let report = reports::touch(&contacts);
            match self.send(reports::TOUCH_REPORT, report.clone()).await {
                // A lost lift would leave the finger down on the phone.
                Err(_) if !down => self.send(reports::TOUCH_REPORT, report).await,
                result => result,
            }
        }

        async fn swipe(&self, path: impl Iterator<Item = Vec<Point>>) -> Result<()> {
            let mut last: Vec<Point> = Vec::new();
            let mut result = Ok(());
            let mut next = tokio::time::Instant::now();
            for points in path {
                last = points;
                result = self.touch(&last, true).await;
                if result.is_err() {
                    break;
                }
                next += STEP;
                tokio::time::sleep_until(next).await;
            }
            let lifted = self.touch(&last, false).await;
            result.and(lifted)
        }

        async fn key(&self, modifiers: u8, key: u8) -> Result<()> {
            let pressed = self
                .send(reports::KEYBOARD_REPORT, reports::keyboard(modifiers, key))
                .await;
            tokio::time::sleep(KEY_HOLD).await;
            let idle = || reports::idle(reports::KEYBOARD_REPORT);
            // A lost release would repeat the key forever.
            if self.send(reports::KEYBOARD_REPORT, idle()).await.is_err() {
                self.send(reports::KEYBOARD_REPORT, idle()).await?;
            }
            pressed
        }

        async fn consumer(&self, usage: u16) -> Result<()> {
            let pressed = self
                .send(reports::CONSUMER_REPORT, reports::consumer(usage))
                .await;
            tokio::time::sleep(BUTTON_HOLD).await;
            if self
                .send(reports::CONSUMER_REPORT, reports::consumer(0))
                .await
                .is_err()
            {
                self.send(reports::CONSUMER_REPORT, reports::consumer(0))
                    .await?;
            }
            pressed
        }
    }

    fn contact(id: u8, p: Point, size: ScreenSize, down: bool) -> Contact {
        let axis = |v: f64, len: u32| {
            ((v / len.max(1) as f64).clamp(0.0, 1.0) * AXIS_MAX as f64).round() as u16
        };
        Contact {
            id,
            x: axis(p.x, size.width),
            y: axis(p.y, size.height),
            down,
        }
    }

    fn between(a: Point, b: Point, t: f64) -> Point {
        Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
    }

    #[async_trait]
    impl InputBackend for BluetoothInputBackend {
        fn backend_name(&self) -> &'static str {
            "Bluetooth touch"
        }

        async fn connect(&self) -> Result<()> {
            Ok(())
        }

        async fn health_check(&self) -> Result<bool> {
            Ok(self.peripheral.is_connected())
        }

        async fn screen_size(&self) -> Result<ScreenSize> {
            Ok(self.size)
        }

        fn is_connected(&self) -> Option<bool> {
            Some(self.peripheral.is_connected())
        }

        fn phone_id(&self) -> Option<String> {
            self.peripheral.phone_id()
        }

        fn phone_battery(&self) -> Option<u8> {
            self.peripheral.phone_battery()
        }

        fn supports_live_touch(&self) -> bool {
            true
        }

        fn phone_composes_text(&self) -> bool {
            true
        }

        fn vietnamese_input_mode(&self) -> VietnameseInputMode {
            self.vietnamese
                .read()
                .map(|mode| *mode)
                .unwrap_or(VietnameseInputMode::Vni)
        }

        fn set_vietnamese_input_mode(&self, mode: VietnameseInputMode) {
            if let Ok(mut current) = self.vietnamese.write() {
                *current = mode;
            }
        }

        async fn touch_down(&self, point: Point) -> Result<()> {
            self.telemetry.record_touch_down();
            self.touch(&[point], true).await
        }

        async fn touch_move(&self, point: Point) -> Result<()> {
            self.touch(&[point], true).await
        }

        async fn touch_up(&self, point: Point) -> Result<()> {
            self.touch(&[point], false).await
        }

        async fn tap(&self, point: Point) -> Result<()> {
            self.swipe(std::iter::repeat_n(vec![point], 4)).await
        }

        async fn drag(&self, from: Point, to: Point, duration_ms: u64) -> Result<()> {
            let steps = (duration_ms / STEP.as_millis() as u64).max(4);
            self.swipe((0..=steps).map(|i| vec![between(from, to, i as f64 / steps as f64)]))
                .await
        }

        async fn pinch(&self, center: Point, scale: f64, _velocity: f64) -> Result<()> {
            // Two fingers side by side; the wider distance always fits on the screen.
            let widest = self.size.width as f64 * 0.35;
            let (start, end) = if scale >= 1.0 {
                (widest / scale, widest)
            } else {
                (widest, widest * scale.max(0.1))
            };
            let x = center.x.clamp(widest, self.size.width as f64 - widest);
            const STEPS: u32 = 20;
            self.swipe((0..=STEPS).map(|i| {
                let half = start + (end - start) * i as f64 / STEPS as f64;
                vec![
                    Point::new(x - half, center.y),
                    Point::new(x + half, center.y),
                ]
            }))
            .await
        }

        async fn type_text(&self, text: &str) -> Result<()> {
            let mode = self.vietnamese_input_mode();
            let mut skipped = 0;
            for ch in text.chars() {
                let keys =
                    vietnamese_char_for_mode(ch, mode).map_or_else(|| ch.to_string(), Into::into);
                for key in keys.chars() {
                    match char_to_hid_usage(key) {
                        Some((usage, shift)) => {
                            self.key(if shift { LEFT_SHIFT } else { 0 }, usage).await?
                        }
                        None => skipped += 1,
                    }
                }
            }
            if skipped > 0 {
                return Err(MirraError::Input(format!(
                    "Bluetooth keyboard cannot type {skipped} of these characters"
                )));
            }
            Ok(())
        }

        async fn send_key_action(&self, action: KeyAction) -> Result<bool> {
            let (modifiers, key) = match action {
                KeyAction::ArrowRight => (0, 0x4F),
                KeyAction::ArrowLeft => (0, 0x50),
                KeyAction::ArrowDown => (0, 0x51),
                KeyAction::ArrowUp => (0, 0x52),
                KeyAction::Delete => (0, 0x4C),
                KeyAction::Tab => (0, 0x2B),
                KeyAction::SelectAll => (LEFT_COMMAND, 0x04),
                KeyAction::Copy => (LEFT_COMMAND, 0x06),
                KeyAction::Paste => (LEFT_COMMAND, 0x19),
                KeyAction::Cut => (LEFT_COMMAND, 0x1B),
                KeyAction::Undo => (LEFT_COMMAND, 0x1D),
                KeyAction::Redo => (LEFT_COMMAND | LEFT_SHIFT, 0x1D),
                KeyAction::NextKeyboard => (LEFT_CONTROL, 0x2C),
            };
            self.key(modifiers, key).await?;
            Ok(true)
        }

        async fn press_button(&self, button: HardwareButton) -> Result<()> {
            const MENU: u16 = 0x40;
            match button {
                HardwareButton::Home => self.consumer(MENU).await,
                HardwareButton::AppSwitcher => {
                    self.consumer(MENU).await?;
                    tokio::time::sleep(BUTTON_HOLD).await;
                    self.consumer(MENU).await
                }
                HardwareButton::VolumeUp => self.consumer(0xE9).await,
                HardwareButton::VolumeDown => self.consumer(0xEA).await,
                HardwareButton::Mute => self.consumer(0xE2).await,
                HardwareButton::Lock => self.consumer(0x30).await,
            }
        }

        async fn pause_media(&self) -> Result<bool> {
            // Not Play/Pause (0xCD), which would start the music of an iPhone that is silent.
            const PAUSE: u16 = 0xB1;
            if !self.peripheral.is_connected() {
                return Ok(false);
            }
            self.consumer(PAUSE).await?;
            Ok(true)
        }

        async fn open_by_search(&self, text: &str) -> Result<bool> {
            // A locked iPhone could take the keys for its passcode.
            if !self.peripheral.is_connected() || !self.keep_awake.is_mirroring() {
                return Ok(false);
            }
            let keys = search_keys(text, self.vietnamese_input_mode());
            if keys.is_empty() {
                return Ok(false);
            }
            let _alone = self.searching.lock().await;
            debug!("Bluetooth: opening something with the iPhone's search");
            // From the Home Screen, so that a search that does not open cannot leave the keys in
            // the text field of an app, where Enter may send them.
            self.press_button(HardwareButton::Home).await?;
            tokio::time::sleep(GOING_HOME).await;
            self.key(LEFT_COMMAND, SPACE).await?;
            tokio::time::sleep(OPENING_SEARCH).await;
            // Replaces what was searched last time.
            self.key(LEFT_COMMAND, KEY_A).await?;
            for (usage, shift) in keys.chars().filter_map(char_to_hid_usage) {
                self.key(if shift { LEFT_SHIFT } else { 0 }, usage).await?;
            }
            tokio::time::sleep(SEARCHING).await;
            self.key(0, ENTER).await?;
            Ok(true)
        }

        async fn get_clipboard(&self) -> Result<String> {
            Err(MirraError::Input(
                "Bluetooth cannot read the iPhone clipboard".into(),
            ))
        }

        async fn set_clipboard(&self, _text: &str) -> Result<()> {
            Err(MirraError::Input(
                "Bluetooth cannot write the iPhone clipboard".into(),
            ))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn maps_points_to_the_touch_axes() {
            let size = ScreenSize::new(400, 800);
            let c = contact(1, Point::new(200.0, 800.0), size, true);
            assert_eq!((c.id, c.x, c.y, c.down), (1, 5000, 10_000, true));
            let outside = contact(0, Point::new(-5.0, 900.0), size, false);
            assert_eq!((outside.x, outside.y), (0, 10_000));
        }
    }
}
