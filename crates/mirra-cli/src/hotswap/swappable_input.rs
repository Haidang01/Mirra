use async_trait::async_trait;
use mirra_core::{
    HardwareButton, InputBackend, KeyAction, Point, Result, ScreenSize, VietnameseInputMode,
};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::watch;

const SWAP_INPUT_SINGLE_TIMEOUT: Duration = Duration::from_millis(1600);
const SWAP_INPUT_GESTURE_TIMEOUT: Duration = Duration::from_millis(4500);

/// Thread-safe hot-swappable `InputBackend` proxy so the open GPU mirror window can switch
/// seamlessly between USB CoreDevice HID and Wi-Fi CoreDevice HID without restarting,
/// while enforcing monotonic generation barriers and instant cancellation of in-flight
/// requests when the underlying transport drops (Phase 2 / T02 / T04 / A14).
pub struct SwappableInputBackend {
    inner: RwLock<Arc<dyn InputBackend>>,
    generation: AtomicU64,
    recovering: AtomicBool,
    vietnamese_mode: AtomicU8,
    gen_tx: watch::Sender<u64>,
}

impl SwappableInputBackend {
    pub fn new(initial: Arc<dyn InputBackend>) -> Self {
        let initial_mode = initial.vietnamese_input_mode().to_u8();
        let (gen_tx, _rx) = watch::channel(1u64);
        Self {
            inner: RwLock::new(initial),
            generation: AtomicU64::new(1),
            recovering: AtomicBool::new(false),
            vietnamese_mode: AtomicU8::new(initial_mode),
            gen_tx,
        }
    }

    #[allow(dead_code)]
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Marks the transport as currently switching/recovering and bumps the cancellation
    /// generation so any in-flight HID call blocked on the dead transport aborts immediately.
    pub fn begin_recovery(&self) -> u64 {
        self.recovering.store(true, Ordering::Release);
        let next_gen = self
            .generation
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        let _ = self.gen_tx.send(next_gen);
        next_gen
    }

    pub fn swap(&self, next: Arc<dyn InputBackend>) -> u64 {
        let mode = VietnameseInputMode::from_u8(self.vietnamese_mode.load(Ordering::Acquire));
        next.set_vietnamese_input_mode(mode);
        if let Ok(mut guard) = self.inner.write() {
            *guard = next;
        }
        self.recovering.store(false, Ordering::Release);
        let next_gen = self
            .generation
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        let _ = self.gen_tx.send(next_gen);
        next_gen
    }

    fn current(&self) -> Arc<dyn InputBackend> {
        self.inner
            .read()
            .expect("SwappableInputBackend lock poisoned")
            .clone()
    }

    /// Executes an HID call on the currently active backend, racing against both transport
    /// recovery/swap cancellation (`gen_tx`) and a hard upper timeout.
    async fn run_guarded<T, F, Fut>(
        &self,
        stage: &'static str,
        timeout: Duration,
        op: F,
    ) -> Result<T>
    where
        F: FnOnce(Arc<dyn InputBackend>) -> Fut,
        Fut: std::future::Future<Output = Result<T>>,
    {
        if self.recovering.load(Ordering::Acquire) {
            return Err(mirra_core::MirraError::Input(format!(
                "HID {stage} skipped while switching USB/Wi-Fi transport"
            )));
        }
        let mut gen_rx = self.gen_tx.subscribe();
        let start_gen = *gen_rx.borrow();
        let backend = self.current();

        tokio::select! {
            biased;
            changed = gen_rx.changed() => {
                if changed.is_err() || *gen_rx.borrow() != start_gen {
                    return Err(mirra_core::MirraError::Input(format!(
                        "HID {stage} cancelled by transport hot-swap"
                    )));
                }
                Err(mirra_core::MirraError::Input(format!("HID {stage} cancelled")))
            }
            res = tokio::time::timeout(timeout, op(backend)) => {
                match res {
                    Ok(inner) => inner,
                    Err(_) => Err(mirra_core::MirraError::Input(format!(
                        "HID {stage} timed out after {}ms",
                        timeout.as_millis()
                    ))),
                }
            }
        }
    }
}

#[async_trait]
impl InputBackend for SwappableInputBackend {
    fn backend_name(&self) -> &'static str {
        "CoreDevice HID 120Hz [Auto USB/Wi-Fi]"
    }

    async fn connect(&self) -> Result<()> {
        self.run_guarded("connect", SWAP_INPUT_SINGLE_TIMEOUT, |b| async move {
            b.connect().await
        })
        .await
    }

    async fn health_check(&self) -> Result<bool> {
        if self.recovering.load(Ordering::Acquire) {
            return Ok(false);
        }
        self.run_guarded("health_check", SWAP_INPUT_SINGLE_TIMEOUT, |b| async move {
            b.health_check().await
        })
        .await
    }

    async fn screen_size(&self) -> Result<ScreenSize> {
        self.current().screen_size().await
    }

    async fn tap(&self, point: Point) -> Result<()> {
        self.run_guarded("tap", SWAP_INPUT_SINGLE_TIMEOUT, move |b| async move {
            b.tap(point).await
        })
        .await
    }

    fn supports_live_touch(&self) -> bool {
        self.current().supports_live_touch()
    }

    fn is_connected(&self) -> Option<bool> {
        self.current().is_connected()
    }

    fn phone_composes_text(&self) -> bool {
        self.current().phone_composes_text()
    }

    fn supports_clipboard(&self) -> bool {
        self.current().supports_clipboard()
    }

    fn supports_unicode_text(&self) -> bool {
        self.current().supports_unicode_text()
    }

    fn vietnamese_input_mode(&self) -> VietnameseInputMode {
        VietnameseInputMode::from_u8(self.vietnamese_mode.load(Ordering::Acquire))
    }

    fn set_vietnamese_input_mode(&self, mode: VietnameseInputMode) {
        self.vietnamese_mode.store(mode.to_u8(), Ordering::Release);
        self.current().set_vietnamese_input_mode(mode);
    }

    async fn touch_down(&self, point: Point) -> Result<()> {
        self.run_guarded(
            "touch_down",
            SWAP_INPUT_SINGLE_TIMEOUT,
            move |b| async move { b.touch_down(point).await },
        )
        .await
    }

    async fn touch_move(&self, point: Point) -> Result<()> {
        self.run_guarded(
            "touch_move",
            SWAP_INPUT_SINGLE_TIMEOUT,
            move |b| async move { b.touch_move(point).await },
        )
        .await
    }

    async fn touch_up(&self, point: Point) -> Result<()> {
        self.run_guarded("touch_up", SWAP_INPUT_SINGLE_TIMEOUT, move |b| async move {
            b.touch_up(point).await
        })
        .await
    }

    async fn drag(&self, from: Point, to: Point, duration_ms: u64) -> Result<()> {
        self.run_guarded("drag", SWAP_INPUT_GESTURE_TIMEOUT, move |b| async move {
            b.drag(from, to, duration_ms).await
        })
        .await
    }

    async fn pinch(&self, center: Point, scale: f64, velocity: f64) -> Result<()> {
        self.run_guarded("pinch", SWAP_INPUT_GESTURE_TIMEOUT, move |b| async move {
            b.pinch(center, scale, velocity).await
        })
        .await
    }

    async fn type_text(&self, text: &str) -> Result<()> {
        let owned = text.to_string();
        self.run_guarded(
            "type_text",
            SWAP_INPUT_GESTURE_TIMEOUT,
            move |b| async move { b.type_text(&owned).await },
        )
        .await
    }

    async fn send_key_action(&self, action: KeyAction) -> Result<bool> {
        self.run_guarded(
            "send_key_action",
            SWAP_INPUT_SINGLE_TIMEOUT,
            move |b| async move { b.send_key_action(action).await },
        )
        .await
    }

    async fn press_button(&self, button: HardwareButton) -> Result<()> {
        self.run_guarded(
            "press_button",
            SWAP_INPUT_SINGLE_TIMEOUT,
            move |b| async move { b.press_button(button).await },
        )
        .await
    }

    async fn get_clipboard(&self) -> Result<String> {
        self.run_guarded("get_clipboard", SWAP_INPUT_SINGLE_TIMEOUT, |b| async move {
            b.get_clipboard().await
        })
        .await
    }

    async fn set_clipboard(&self, text: &str) -> Result<()> {
        let owned = text.to_string();
        self.run_guarded(
            "set_clipboard",
            SWAP_INPUT_SINGLE_TIMEOUT,
            move |b| async move { b.set_clipboard(&owned).await },
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirra_core::TelemetryTracker;
    use mirra_input::MockInputBackend;
    use std::sync::Mutex;

    struct HangingDeadUsbBackend;

    #[async_trait]
    impl InputBackend for HangingDeadUsbBackend {
        fn backend_name(&self) -> &'static str {
            "HangingDeadUsbTest"
        }
        async fn connect(&self) -> Result<()> {
            std::future::pending().await
        }
        async fn health_check(&self) -> Result<bool> {
            std::future::pending().await
        }
        async fn screen_size(&self) -> Result<ScreenSize> {
            Ok(ScreenSize::new(393, 852))
        }
        async fn tap(&self, _point: Point) -> Result<()> {
            std::future::pending().await
        }
        async fn drag(&self, _from: Point, _to: Point, _duration_ms: u64) -> Result<()> {
            std::future::pending().await
        }
        async fn pinch(&self, _center: Point, _scale: f64, _velocity: f64) -> Result<()> {
            std::future::pending().await
        }
        async fn type_text(&self, _text: &str) -> Result<()> {
            std::future::pending().await
        }
        async fn press_button(&self, _button: HardwareButton) -> Result<()> {
            std::future::pending().await
        }
        async fn get_clipboard(&self) -> Result<String> {
            std::future::pending().await
        }
        async fn set_clipboard(&self, _text: &str) -> Result<()> {
            std::future::pending().await
        }
    }

    #[test]
    fn swappable_input_backend_bumps_monotonic_generation_on_swap() {
        let tel = TelemetryTracker::new();
        let touch = Arc::new(Mutex::new(None));
        let b1: Arc<dyn InputBackend> = Arc::new(MockInputBackend::new(
            ScreenSize::new(393, 852),
            Arc::clone(&touch),
            tel.clone(),
        ));
        let b2: Arc<dyn InputBackend> =
            Arc::new(MockInputBackend::new(ScreenSize::new(393, 852), touch, tel));
        let swappable = SwappableInputBackend::new(b1);
        assert_eq!(swappable.generation(), 1);
        let gen2 = swappable.swap(b2);
        assert_eq!(gen2, 2);
        assert_eq!(swappable.generation(), 2);
    }

    #[tokio::test]
    async fn usb_unplug_cancels_hanging_hid_call_and_recovers_all_inputs_on_wifi() {
        let tel = TelemetryTracker::new();
        let touch = Arc::new(Mutex::new(None));
        let dead_usb: Arc<dyn InputBackend> = Arc::new(HangingDeadUsbBackend);
        let live_wifi: Arc<dyn InputBackend> =
            Arc::new(MockInputBackend::new(ScreenSize::new(393, 852), touch, tel));
        let swappable = Arc::new(SwappableInputBackend::new(dead_usb));

        // 1. Start a tap() that blocks indefinitely on the dead USB socket
        let s1 = Arc::clone(&swappable);
        let inflight = tokio::spawn(async move { s1.tap(Point::new(100.0, 200.0)).await });
        tokio::time::sleep(Duration::from_millis(25)).await;

        // 2. USB unplug triggers begin_recovery() -> in-flight tap must abort immediately
        let t0 = std::time::Instant::now();
        swappable.begin_recovery();
        let aborted = tokio::time::timeout(Duration::from_millis(250), inflight)
            .await
            .expect("in-flight dead-USB HID call must cancel on begin_recovery")
            .unwrap();
        assert!(aborted.is_err());
        assert!(t0.elapsed() < Duration::from_millis(200));

        // 3. During recovery, calls fail fast instead of blocking
        assert!(swappable.press_button(HardwareButton::Home).await.is_err());

        // 4. After Wi-Fi reconnect swaps backend, tap/drag/pinch/type_text/press_button all work!
        swappable.swap(live_wifi);
        swappable.tap(Point::new(120.0, 300.0)).await.unwrap();
        swappable
            .drag(Point::new(50.0, 400.0), Point::new(250.0, 400.0), 80)
            .await
            .unwrap();
        swappable
            .pinch(Point::new(196.0, 426.0), 1.5, 1.0)
            .await
            .unwrap();
        swappable.type_text("hello").await.unwrap();
        swappable.press_button(HardwareButton::Home).await.unwrap();
        swappable.press_button(HardwareButton::Lock).await.unwrap();
    }
}
