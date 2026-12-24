use super::clipboard::SavedClipboardState;
use super::{
    lock_hid, run_hid_op, HidChannelReconnector, LiveTouchCmd, HID_MOD_LEFT_CONTROL,
    HID_MOD_LEFT_GUI, HID_MOD_LEFT_SHIFT, HID_SINGLE_OP_TIMEOUT, HID_STEP_OP_TIMEOUT,
};
use async_trait::async_trait;
use idevice::services::core_device::hid::{
    ButtonState, IndigoHidClient, TouchscreenContact, UniversalHidServiceClient,
};
use idevice::services::core_device::{
    DataInclusionPolicy, PasteboardServiceClient, GENERAL_PASTEBOARD,
};
use idevice::ReadWrite;
use mirra_core::{
    char_to_hid_usage, vietnamese_char_for_mode, HardwareButton, InputBackend, KeyAction,
    MirraError, Point, Result, ScreenSize, TelemetryTracker, VietnameseInputMode,
};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch, Mutex};
use tracing::{debug, info, warn};

#[derive(Debug, Clone, PartialEq, Eq)]
enum TextRun {
    AsciiHid(String),
    UnicodePaste(String),
}

/// Zero-WDA Native CoreDevice Input Backend (`dtuhidd` via `UniversalHidServiceClient` +
/// `IndigoHidClient`) with a dedicated strict-FIFO live-touch worker, in-place HID self-healing,
/// and transport-switch cancellation.
pub struct CoreDeviceInputBackend {
    pub(super) screen_size: ScreenSize,
    pub(super) uhid: Arc<Mutex<UniversalHidServiceClient<Box<dyn ReadWrite>>>>,
    pub(super) indigo: Arc<Mutex<Option<IndigoHidClient<Box<dyn ReadWrite>>>>>,
    pub(super) reconnector: Arc<HidChannelReconnector>,
    pub(super) pasteboard: Arc<Mutex<Option<PasteboardServiceClient<Box<dyn ReadWrite>>>>>,
    pub(super) pasteboard_available: bool,
    pub(super) vietnamese_mode: AtomicU8,
    pub(super) saved_clipboard: Arc<StdMutex<SavedClipboardState>>,
    pub(super) unicode_drop_warned: AtomicBool,
    pub(super) touch_tx: mpsc::UnboundedSender<LiveTouchCmd>,
    pub(super) stop_rx: watch::Receiver<bool>,
    pub(super) telemetry: TelemetryTracker,
}

impl CoreDeviceInputBackend {
    /// Converts logical screen coordinates `(0..width, 0..height)` into `mainTouchscreen`'s
    /// normalized 16-bit HID digitizer coordinate space `(0..65535, 0..65535)`.
    pub(super) fn to_hid_xy_with_size(screen_size: ScreenSize, point: Point) -> (u16, u16) {
        let nx = (point.x / screen_size.width.max(1) as f64).clamp(0.0, 1.0);
        let ny = (point.y / screen_size.height.max(1) as f64).clamp(0.0, 1.0);
        ((nx * 65535.0).round() as u16, (ny * 65535.0).round() as u16)
    }

    fn to_hid_xy(&self, point: Point) -> (u16, u16) {
        Self::to_hid_xy_with_size(self.screen_size, point)
    }

    fn is_stopped(&self) -> bool {
        *self.stop_rx.borrow()
    }
}

#[async_trait]
impl InputBackend for CoreDeviceInputBackend {
    fn backend_name(&self) -> &'static str {
        "CoreDevice Native HID 120Hz (Zero-WDA)"
    }

    async fn connect(&self) -> Result<()> {
        Ok(())
    }

    async fn health_check(&self) -> Result<bool> {
        Ok(!self.is_stopped())
    }

    async fn screen_size(&self) -> Result<ScreenSize> {
        Ok(self.screen_size)
    }

    async fn tap(&self, point: Point) -> Result<()> {
        let t0 = Instant::now();
        let (x, y) = self.to_hid_xy(point);
        debug!(
            "CoreDevice HID tap logical=({:.1},{:.1}) -> hid16=({x},{y})",
            point.x, point.y
        );
        let mut stop_rx = self.stop_rx.clone();
        let res = {
            let mut uhid = lock_hid(&self.uhid, &mut stop_rx, "tap").await?;
            run_hid_op(&mut stop_rx, HID_SINGLE_OP_TIMEOUT, "tap", uhid.tap(x, y)).await
        };
        if let Err(err) = res {
            if !self.is_stopped() {
                self.reconnector.reopen_uhid(&self.uhid, &mut stop_rx).await;
            }
            return Err(err);
        }
        self.telemetry
            .record_input_rtt(t0.elapsed().as_secs_f32() * 1000.0);
        Ok(())
    }

    fn supports_live_touch(&self) -> bool {
        true
    }

    fn supports_clipboard(&self) -> bool {
        self.pasteboard_available
    }

    fn supports_unicode_text(&self) -> bool {
        true
    }

    fn vietnamese_input_mode(&self) -> VietnameseInputMode {
        VietnameseInputMode::from_u8(self.vietnamese_mode.load(Ordering::Acquire))
    }

    fn set_vietnamese_input_mode(&self, mode: VietnameseInputMode) {
        self.vietnamese_mode.store(mode.to_u8(), Ordering::Release);
        info!("CoreDevice Vietnamese input mode set to {:?}", mode);
    }

    async fn touch_down(&self, point: Point) -> Result<()> {
        if self.is_stopped() {
            return Err(MirraError::Input("HID session closed".into()));
        }
        self.touch_tx
            .send(LiveTouchCmd::Down(point))
            .map_err(|_| MirraError::Input("live touch worker stopped".into()))
    }

    async fn touch_move(&self, point: Point) -> Result<()> {
        if self.is_stopped() {
            return Err(MirraError::Input("HID session closed".into()));
        }
        self.touch_tx
            .send(LiveTouchCmd::Move(point))
            .map_err(|_| MirraError::Input("live touch worker stopped".into()))
    }

    async fn touch_up(&self, point: Point) -> Result<()> {
        if self.is_stopped() {
            return Err(MirraError::Input("HID session closed".into()));
        }
        self.touch_tx
            .send(LiveTouchCmd::Up(point))
            .map_err(|_| MirraError::Input("live touch worker stopped".into()))
    }

    async fn drag(&self, from: Point, to: Point, duration_ms: u64) -> Result<()> {
        let t0 = Instant::now();
        let h = self.screen_size.height.max(1) as f64;

        // Bottom Home Indicator swipe:
        // - Fast swipe up (< 320ms)  -> Single Home (exit app to Home Screen)
        // - Swipe up & hold (>= 320ms) -> Double Home (open App Switcher)
        if from.y >= h * 0.90 && (from.y - to.y) >= h * 0.10 {
            if duration_ms >= 320 {
                info!("Bottom Home-bar swipe-and-hold ({duration_ms}ms) -> opening App Switcher");
                self.press_button(HardwareButton::AppSwitcher).await?;
            } else {
                info!("Bottom Home-bar fast swipe ({duration_ms}ms) -> triggering native iOS Home");
                self.press_button(HardwareButton::Home).await?;
            }
            self.telemetry
                .record_input_rtt(t0.elapsed().as_secs_f32() * 1000.0);
            return Ok(());
        }

        let (x1, y1) = self.to_hid_xy(from);
        let (x2, y2) = self.to_hid_xy(to);
        let steps = ((duration_ms / 16).clamp(6, 30)) as u32;
        let delay = (duration_ms / steps as u64).clamp(6, 25);
        let total_timeout = Duration::from_millis((duration_ms + 1500).clamp(1800, 4000));

        let mut stop_rx = self.stop_rx.clone();
        let res = {
            let mut uhid = lock_hid(&self.uhid, &mut stop_rx, "drag").await?;
            run_hid_op(
                &mut stop_rx,
                total_timeout,
                "drag",
                uhid.drag(x1, y1, x2, y2, steps, delay),
            )
            .await
        };
        if let Err(err) = res {
            if !self.is_stopped() {
                self.reconnector.reopen_uhid(&self.uhid, &mut stop_rx).await;
            }
            return Err(err);
        }
        self.telemetry
            .record_input_rtt(t0.elapsed().as_secs_f32() * 1000.0);
        Ok(())
    }

    async fn pinch(&self, center: Point, scale: f64, _velocity: f64) -> Result<()> {
        let t0 = Instant::now();
        let start_off = 55.0_f64;
        let end_off = (start_off * scale).clamp(15.0, 180.0);
        let steps = 10u32;

        let mut stop_rx = self.stop_rx.clone();
        let mut uhid = lock_hid(&self.uhid, &mut stop_rx, "pinch").await?;
        for i in 0..=steps {
            let t = i as f64 / steps as f64;
            let off = start_off + (end_off - start_off) * t;
            let (x1, y1) = self.to_hid_xy(Point::new(center.x - off, center.y));
            let (x2, y2) = self.to_hid_xy(Point::new(center.x + off, center.y));
            let c1 = TouchscreenContact {
                identity: 0,
                touching: true,
                x: x1,
                y: y1,
            };
            let c2 = TouchscreenContact {
                identity: 1,
                touching: true,
                x: x2,
                y: y2,
            };
            run_hid_op(
                &mut stop_rx,
                HID_STEP_OP_TIMEOUT,
                "pinch",
                uhid.send_multitouch(&[c1, c2], None),
            )
            .await?;
            tokio::select! {
                biased;
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        return Err(MirraError::Input("CoreDevice HID pinch: cancelled".into()));
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(14)) => {}
            }
        }
        let (rx1, ry1) = self.to_hid_xy(Point::new(center.x - end_off, center.y));
        let (rx2, ry2) = self.to_hid_xy(Point::new(center.x + end_off, center.y));
        let release = [
            TouchscreenContact {
                identity: 0,
                touching: false,
                x: rx1,
                y: ry1,
            },
            TouchscreenContact {
                identity: 1,
                touching: false,
                x: rx2,
                y: ry2,
            },
        ];
        run_hid_op(
            &mut stop_rx,
            HID_STEP_OP_TIMEOUT,
            "pinch_release",
            uhid.send_multitouch(&release, None),
        )
        .await?;
        self.telemetry
            .record_input_rtt(t0.elapsed().as_secs_f32() * 1000.0);
        Ok(())
    }

    async fn type_text(&self, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let mut stop_rx = self.stop_rx.clone();
        let mode = self.vietnamese_input_mode();
        let runs = split_text_into_runs(text, mode);

        for run in runs {
            if *stop_rx.borrow() {
                return Err(MirraError::Input(
                    "CoreDevice HID type_text: cancelled".into(),
                ));
            }
            match run {
                TextRun::AsciiHid(ascii) => {
                    let mut indigo_guard =
                        lock_hid(&self.indigo, &mut stop_rx, "type_text").await?;
                    let Some(indigo) = indigo_guard.as_mut() else {
                        return Err(MirraError::Input("IndigoHidClient not connected".into()));
                    };
                    send_ascii_hid_run(indigo, &mut stop_rx, &ascii).await?;
                }
                TextRun::UnicodePaste(unicode) => {
                    if self.pasteboard_available {
                        self.paste_unicode_run(&unicode).await?;
                    } else {
                        if !self.unicode_drop_warned.swap(true, Ordering::AcqRel) {
                            warn!(
                                "CoreDevice PasteboardService unavailable; non-ASCII Vietnamese/Unicode characters cannot be injected via raw HID"
                            );
                        }
                        // Best-effort fallback: still send any ASCII characters in the segment.
                        let ascii_fallback: String = unicode
                            .chars()
                            .filter(|c| char_to_hid_usage(*c).is_some())
                            .collect();
                        if !ascii_fallback.is_empty() {
                            let mut indigo_guard =
                                lock_hid(&self.indigo, &mut stop_rx, "type_text_fallback").await?;
                            if let Some(indigo) = indigo_guard.as_mut() {
                                send_ascii_hid_run(indigo, &mut stop_rx, &ascii_fallback).await?;
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    async fn send_key_action(&self, action: KeyAction) -> Result<bool> {
        let mut stop_rx = self.stop_rx.clone();
        let res = {
            let mut indigo_guard = lock_hid(&self.indigo, &mut stop_rx, "send_key_action").await?;
            let Some(indigo) = indigo_guard.as_mut() else {
                return Err(MirraError::Input("IndigoHidClient not connected".into()));
            };
            let (modifiers, usage) = key_action_to_hid(action);
            send_indigo_key_combo(indigo, &mut stop_rx, modifiers, usage).await
        };
        if let Err(err) = res {
            if !self.is_stopped() {
                self.reconnector
                    .reopen_indigo(&self.indigo, &mut stop_rx)
                    .await;
            }
            return Err(err);
        }
        Ok(true)
    }

    async fn press_button(&self, button: HardwareButton) -> Result<()> {
        let mut stop_rx = self.stop_rx.clone();
        let res = async {
            let mut indigo_guard = lock_hid(&self.indigo, &mut stop_rx, "press_button").await?;
            let Some(indigo) = indigo_guard.as_mut() else {
                return Err(MirraError::Input("IndigoHidClient not connected".into()));
            };

            if button == HardwareButton::Home {
                info!("CoreDevice HID Home -> sending Indigo Consumer Menu (0x0C/0x40)");
                run_hid_op(
                    &mut stop_rx,
                    HID_SINGLE_OP_TIMEOUT,
                    "home_down",
                    indigo.send_button(0x0C, 0x40, ButtonState::Down),
                )
                .await?;
                tokio::time::sleep(Duration::from_millis(45)).await;
                run_hid_op(
                    &mut stop_rx,
                    HID_SINGLE_OP_TIMEOUT,
                    "home_up",
                    indigo.send_button(0x0C, 0x40, ButtonState::Up),
                )
                .await?;
                return Ok(());
            }

            if button == HardwareButton::AppSwitcher {
                info!("CoreDevice HID AppSwitcher -> sending double Indigo Home (0x0C/0x40 x2)");
                for i in 0..2 {
                    run_hid_op(
                        &mut stop_rx,
                        HID_SINGLE_OP_TIMEOUT,
                        "appswitch_down",
                        indigo.send_button(0x0C, 0x40, ButtonState::Down),
                    )
                    .await?;
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    run_hid_op(
                        &mut stop_rx,
                        HID_SINGLE_OP_TIMEOUT,
                        "appswitch_up",
                        indigo.send_button(0x0C, 0x40, ButtonState::Up),
                    )
                    .await?;
                    if i == 0 {
                        tokio::time::sleep(Duration::from_millis(90)).await;
                    }
                }
                return Ok(());
            }

            // Consumer Page 0x0C: VolUp = 0xE9, VolDown = 0xEA, Power/Lock = 0x30
            let (page, code) = match button {
                HardwareButton::Home | HardwareButton::AppSwitcher => (0x0Cu64, 0x40u64),
                HardwareButton::VolumeUp => (0x0Cu64, 0xE9u64),
                HardwareButton::VolumeDown => (0x0Cu64, 0xEAu64),
                HardwareButton::Mute => (0x0Cu64, 0xE2u64),
                HardwareButton::Lock => (0x0Cu64, 0x30u64),
            };
            run_hid_op(
                &mut stop_rx,
                HID_SINGLE_OP_TIMEOUT,
                "button_down",
                indigo.send_button(page, code, ButtonState::Down),
            )
            .await?;
            tokio::time::sleep(Duration::from_millis(40)).await;
            run_hid_op(
                &mut stop_rx,
                HID_SINGLE_OP_TIMEOUT,
                "button_up",
                indigo.send_button(page, code, ButtonState::Up),
            )
            .await
        }
        .await;
        if let Err(err) = res {
            if !self.is_stopped() {
                self.reconnector
                    .reopen_indigo(&self.indigo, &mut stop_rx)
                    .await;
            }
            return Err(err);
        }
        Ok(())
    }

    async fn get_clipboard(&self) -> Result<String> {
        if !self.pasteboard_available {
            return Ok(String::new());
        }
        self.cancel_pending_clipboard_restore();
        let mut stop_rx = self.stop_rx.clone();
        let mut pb_guard = lock_hid(&self.pasteboard, &mut stop_rx, "get_clipboard").await?;
        let Some(pb) = pb_guard.as_mut() else {
            return Ok(String::new());
        };
        let snap = run_hid_op(
            &mut stop_rx,
            HID_SINGLE_OP_TIMEOUT,
            "get_clipboard",
            pb.get_with_policy(
                GENERAL_PASTEBOARD,
                DataInclusionPolicy::Threshold(1024 * 1024),
            ),
        )
        .await?;
        Ok(snap.text().unwrap_or_default())
    }

    async fn set_clipboard(&self, text: &str) -> Result<()> {
        if !self.pasteboard_available {
            return Ok(());
        }
        self.cancel_pending_clipboard_restore();
        let mut stop_rx = self.stop_rx.clone();
        let mut pb_guard = lock_hid(&self.pasteboard, &mut stop_rx, "set_clipboard").await?;
        let Some(pb) = pb_guard.as_mut() else {
            return Ok(());
        };
        run_hid_op(
            &mut stop_rx,
            HID_SINGLE_OP_TIMEOUT,
            "set_clipboard",
            pb.set_text(text, GENERAL_PASTEBOARD),
        )
        .await
    }
}

async fn send_ascii_hid_run(
    indigo: &mut IndigoHidClient<Box<dyn ReadWrite>>,
    stop_rx: &mut watch::Receiver<bool>,
    ascii: &str,
) -> Result<()> {
    for ch in ascii.chars() {
        if *stop_rx.borrow() {
            return Err(MirraError::Input(
                "CoreDevice HID type_text: cancelled".into(),
            ));
        }
        if let Some((usage, shift)) = char_to_hid_usage(ch) {
            if shift {
                run_hid_op(
                    stop_rx,
                    HID_STEP_OP_TIMEOUT,
                    "key_shift_down",
                    indigo.send_keyboard(HID_MOD_LEFT_SHIFT, ButtonState::Down),
                )
                .await?;
            }
            let key_res = async {
                run_hid_op(
                    stop_rx,
                    HID_STEP_OP_TIMEOUT,
                    "key_down",
                    indigo.send_keyboard(usage as u64, ButtonState::Down),
                )
                .await?;
                tokio::time::sleep(Duration::from_millis(8)).await;
                run_hid_op(
                    stop_rx,
                    HID_STEP_OP_TIMEOUT,
                    "key_up",
                    indigo.send_keyboard(usage as u64, ButtonState::Up),
                )
                .await
            }
            .await;
            if shift {
                let _ = run_hid_op(
                    stop_rx,
                    HID_STEP_OP_TIMEOUT,
                    "key_shift_up",
                    indigo.send_keyboard(HID_MOD_LEFT_SHIFT, ButtonState::Up),
                )
                .await;
            }
            key_res?;
        }
    }
    Ok(())
}

pub(super) async fn send_indigo_key_combo(
    indigo: &mut IndigoHidClient<Box<dyn ReadWrite>>,
    stop_rx: &mut watch::Receiver<bool>,
    modifiers: &[u64],
    usage: u64,
) -> Result<()> {
    for &m in modifiers {
        run_hid_op(
            stop_rx,
            HID_STEP_OP_TIMEOUT,
            "key_mod_down",
            indigo.send_keyboard(m, ButtonState::Down),
        )
        .await?;
    }
    if !modifiers.is_empty() {
        tokio::time::sleep(Duration::from_millis(12)).await;
    }

    let key_res = async {
        run_hid_op(
            stop_rx,
            HID_STEP_OP_TIMEOUT,
            "key_combo_down",
            indigo.send_keyboard(usage, ButtonState::Down),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(15)).await;
        run_hid_op(
            stop_rx,
            HID_STEP_OP_TIMEOUT,
            "key_combo_up",
            indigo.send_keyboard(usage, ButtonState::Up),
        )
        .await
    }
    .await;

    if !modifiers.is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
        for &m in modifiers.iter().rev() {
            let _ = run_hid_op(
                stop_rx,
                HID_STEP_OP_TIMEOUT,
                "key_mod_up",
                indigo.send_keyboard(m, ButtonState::Up),
            )
            .await;
        }
    }
    key_res
}

fn key_action_to_hid(action: KeyAction) -> (&'static [u64], u64) {
    match action {
        KeyAction::ArrowRight => (&[], 0x4F),
        KeyAction::ArrowLeft => (&[], 0x50),
        KeyAction::ArrowDown => (&[], 0x51),
        KeyAction::ArrowUp => (&[], 0x52),
        KeyAction::Delete => (&[], 0x4C),
        KeyAction::Tab => (&[], 0x2B),
        KeyAction::SelectAll => (&[HID_MOD_LEFT_GUI], 0x04),
        KeyAction::Copy => (&[HID_MOD_LEFT_GUI], 0x06),
        KeyAction::Paste => (&[HID_MOD_LEFT_GUI], 0x19),
        KeyAction::Cut => (&[HID_MOD_LEFT_GUI], 0x1B),
        KeyAction::Undo => (&[HID_MOD_LEFT_GUI], 0x1D),
        KeyAction::Redo => (&[HID_MOD_LEFT_GUI, HID_MOD_LEFT_SHIFT], 0x1D),
        KeyAction::NextKeyboard => (&[HID_MOD_LEFT_CONTROL], 0x2C),
    }
}

fn is_control_key_char(ch: char) -> bool {
    matches!(ch, '\u{0008}' | '\n' | '\r' | '\t')
}

/// Splits text into ordered `AsciiHid` and `UnicodePaste` runs according to the active
/// `VietnameseInputMode`:
/// - In `Vni` / `Telex` modes, all 134 Vietnamese accented characters are transcoded into
///   native ASCII HID keystrokes so iOS composes them directly with zero `dtpasteboardd` popups;
///   only non-Vietnamese Unicode (e.g. emoji, CJK) falls back to `UnicodePaste`.
/// - In `Pasteboard` mode, printable segments containing any non-ASCII character are kept intact
///   as a single `UnicodePaste` run while control keys (`\u{0008}`, `\n`, `\r`, `\t`) stay on HID.
fn split_text_into_runs(text: &str, mode: VietnameseInputMode) -> Vec<TextRun> {
    if mode != VietnameseInputMode::Pasteboard {
        let mut runs: Vec<TextRun> = Vec::new();
        for ch in text.chars() {
            if char_to_hid_usage(ch).is_some() {
                if let Some(TextRun::AsciiHid(prev)) = runs.last_mut() {
                    prev.push(ch);
                } else {
                    runs.push(TextRun::AsciiHid(ch.to_string()));
                }
            } else if let Some(seq) = vietnamese_char_for_mode(ch, mode) {
                if let Some(TextRun::AsciiHid(prev)) = runs.last_mut() {
                    prev.push_str(seq);
                } else {
                    runs.push(TextRun::AsciiHid(seq.to_string()));
                }
            } else if let Some(TextRun::UnicodePaste(prev)) = runs.last_mut() {
                prev.push(ch);
            } else {
                runs.push(TextRun::UnicodePaste(ch.to_string()));
            }
        }
        return runs;
    }

    let mut runs: Vec<TextRun> = Vec::new();
    let mut printable_buf = String::new();
    let mut printable_has_unicode = false;

    let flush_printable = |runs: &mut Vec<TextRun>, buf: &mut String, has_unicode: &mut bool| {
        if buf.is_empty() {
            return;
        }
        let seg = std::mem::take(buf);
        if *has_unicode {
            runs.push(TextRun::UnicodePaste(seg));
        } else if let Some(TextRun::AsciiHid(prev)) = runs.last_mut() {
            prev.push_str(&seg);
        } else {
            runs.push(TextRun::AsciiHid(seg));
        }
        *has_unicode = false;
    };

    for ch in text.chars() {
        if is_control_key_char(ch) {
            flush_printable(&mut runs, &mut printable_buf, &mut printable_has_unicode);
            if let Some(TextRun::AsciiHid(prev)) = runs.last_mut() {
                prev.push(ch);
            } else {
                runs.push(TextRun::AsciiHid(ch.to_string()));
            }
        } else {
            if char_to_hid_usage(ch).is_none() {
                printable_has_unicode = true;
            }
            printable_buf.push(ch);
        }
    }
    flush_printable(&mut runs, &mut printable_buf, &mut printable_has_unicode);
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_ascii_and_vietnamese_runs_preserving_control_keys_for_hid() {
        // VNI mode: Vietnamese transcodes to pure HID ASCII with zero Pasteboard runs
        assert_eq!(
            split_text_into_runs("\u{0008}\u{0008}ươ", VietnameseInputMode::Vni),
            vec![TextRun::AsciiHid("\u{0008}\u{0008}u7o7".into())]
        );
        assert_eq!(
            split_text_into_runs("Xin chào Việt Nam\n", VietnameseInputMode::Vni),
            vec![TextRun::AsciiHid("Xin cha2o Vie65t Nam\n".into())]
        );
        // Non-Vietnamese emoji still falls back to UnicodePaste
        assert_eq!(
            split_text_into_runs("Chào 😀", VietnameseInputMode::Vni),
            vec![
                TextRun::AsciiHid("Cha2o ".into()),
                TextRun::UnicodePaste("😀".into()),
            ]
        );
        // Telex mode: transcodes to Telex HID ASCII
        assert_eq!(
            split_text_into_runs("tiếng việt", VietnameseInputMode::Telex),
            vec![TextRun::AsciiHid("tieesng vieejt".into())]
        );
        // Pasteboard mode: preserves full Unicode segments + HID control keys
        assert_eq!(
            split_text_into_runs("hello world\n", VietnameseInputMode::Pasteboard),
            vec![TextRun::AsciiHid("hello world\n".into())]
        );
        assert_eq!(
            split_text_into_runs("\u{0008}\u{0008}ươ", VietnameseInputMode::Pasteboard),
            vec![
                TextRun::AsciiHid("\u{0008}\u{0008}".into()),
                TextRun::UnicodePaste("ươ".into()),
            ]
        );
        assert_eq!(
            split_text_into_runs("xin chào bạn\n", VietnameseInputMode::Pasteboard),
            vec![
                TextRun::UnicodePaste("xin chào bạn".into()),
                TextRun::AsciiHid("\n".into()),
            ]
        );
        assert_eq!(
            split_text_into_runs("abc\u{0008}ế\tdef", VietnameseInputMode::Pasteboard),
            vec![
                TextRun::AsciiHid("abc\u{0008}".into()),
                TextRun::UnicodePaste("ế".into()),
                TextRun::AsciiHid("\tdef".into()),
            ]
        );
    }

    #[test]
    fn maps_key_actions_to_expected_usb_hid_combos() {
        assert_eq!(
            key_action_to_hid(KeyAction::Paste),
            (&[HID_MOD_LEFT_GUI][..], 0x19)
        );
        assert_eq!(
            key_action_to_hid(KeyAction::Copy),
            (&[HID_MOD_LEFT_GUI][..], 0x06)
        );
        assert_eq!(
            key_action_to_hid(KeyAction::SelectAll),
            (&[HID_MOD_LEFT_GUI][..], 0x04)
        );
        assert_eq!(
            key_action_to_hid(KeyAction::Redo),
            (&[HID_MOD_LEFT_GUI, HID_MOD_LEFT_SHIFT][..], 0x1D)
        );
        assert_eq!(key_action_to_hid(KeyAction::ArrowLeft), (&[][..], 0x50));
        assert_eq!(key_action_to_hid(KeyAction::Delete), (&[][..], 0x4C));
    }
}
