use async_trait::async_trait;
use mirra_core::{HardwareButton, InputBackend, Point, Result, ScreenSize, TelemetryTracker};
use std::sync::{Arc, Mutex};
use tracing::info;

#[derive(Debug, Clone)]
pub enum MockInputEvent {
    Tap(Point),
    Drag {
        from: Point,
        to: Point,
        duration_ms: u64,
    },
    Pinch {
        center: Point,
        scale: f64,
    },
    TypeText(String),
    Button(HardwareButton),
    ClipboardSet(String),
}

/// Interactive mock input backend for offline testing, demos, and visual ripple feedback.
pub struct MockInputBackend {
    size: ScreenSize,
    clipboard: Mutex<String>,
    last_touch: Arc<Mutex<Option<Point>>>,
    history: Arc<Mutex<Vec<MockInputEvent>>>,
    telemetry: TelemetryTracker,
}

impl MockInputBackend {
    pub fn new(
        size: ScreenSize,
        last_touch: Arc<Mutex<Option<Point>>>,
        telemetry: TelemetryTracker,
    ) -> Self {
        Self {
            size,
            clipboard: Mutex::new("Hello from Mirra Mock iPhone".to_string()),
            last_touch,
            history: Arc::new(Mutex::new(Vec::new())),
            telemetry,
        }
    }

    pub fn history(&self) -> Vec<MockInputEvent> {
        self.history.lock().map(|h| h.clone()).unwrap_or_default()
    }

    fn record(&self, ev: MockInputEvent) {
        self.telemetry.record_input_rtt(1.2);
        if let Ok(mut h) = self.history.lock() {
            h.push(ev);
        }
    }
}

#[async_trait]
impl InputBackend for MockInputBackend {
    fn backend_name(&self) -> &'static str {
        "Mock Input Simulator"
    }

    fn supports_clipboard(&self) -> bool {
        true
    }

    fn supports_unicode_text(&self) -> bool {
        true
    }

    async fn connect(&self) -> Result<()> {
        Ok(())
    }

    async fn health_check(&self) -> Result<bool> {
        Ok(true)
    }

    async fn screen_size(&self) -> Result<ScreenSize> {
        Ok(self.size)
    }

    async fn tap(&self, point: Point) -> Result<()> {
        info!("[Mock] Tap ({:.1}, {:.1})", point.x, point.y);
        if let Ok(mut guard) = self.last_touch.lock() {
            *guard = Some(point);
        }
        self.record(MockInputEvent::Tap(point));
        Ok(())
    }

    async fn drag(&self, from: Point, to: Point, duration_ms: u64) -> Result<()> {
        info!(
            "[Mock] Drag ({:.1},{:.1}) -> ({:.1},{:.1}) in {duration_ms}ms",
            from.x, from.y, to.x, to.y
        );
        if let Ok(mut guard) = self.last_touch.lock() {
            *guard = Some(to);
        }
        self.record(MockInputEvent::Drag {
            from,
            to,
            duration_ms,
        });
        Ok(())
    }

    async fn pinch(&self, center: Point, scale: f64, _velocity: f64) -> Result<()> {
        info!(
            "[Mock] Pinch at ({:.1},{:.1}) scale={scale:.2}",
            center.x, center.y
        );
        self.record(MockInputEvent::Pinch { center, scale });
        Ok(())
    }

    async fn type_text(&self, text: &str) -> Result<()> {
        info!("[Mock] Type text ({} chars)", text.chars().count());
        self.record(MockInputEvent::TypeText(text.to_string()));
        Ok(())
    }

    async fn press_button(&self, button: HardwareButton) -> Result<()> {
        info!("[Mock] Hardware button: {:?}", button);
        self.record(MockInputEvent::Button(button));
        Ok(())
    }

    async fn get_clipboard(&self) -> Result<String> {
        Ok(self.clipboard.lock().map(|c| c.clone()).unwrap_or_default())
    }

    async fn set_clipboard(&self, text: &str) -> Result<()> {
        if let Ok(mut c) = self.clipboard.lock() {
            *c = text.to_string();
        }
        self.record(MockInputEvent::ClipboardSet(text.to_string()));
        Ok(())
    }
}
