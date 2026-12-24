use async_trait::async_trait;
use base64::Engine;
use mirra_core::{
    HardwareButton, InputBackend, MirraError, Point, Result, ScreenSize, TelemetryTracker,
};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tokio::sync::RwLock;
use tracing::debug;

/// Low-latency WebDriverAgent (WDA) input backend using persistent HTTP keep-alive
/// and W3C WebDriver Actions API (works identically over USB `usbmuxd` forward or Wi-Fi LAN).
pub struct WdaInputBackend {
    base_url: String,
    client: reqwest::Client,
    session_id: RwLock<Option<String>>,
    cached_size: RwLock<Option<ScreenSize>>,
    telemetry: TelemetryTracker,
}

impl WdaInputBackend {
    pub fn new(base_url: impl Into<String>, telemetry: TelemetryTracker) -> Result<Self> {
        let normalized = base_url.into().trim_end_matches('/').to_string();
        if normalized.starts_with("http://")
            && !normalized.starts_with("http://127.0.0.1")
            && !normalized.starts_with("http://localhost")
            && !normalized.starts_with("http://[::1]")
        {
            tracing::warn!(
                "WDA endpoint uses plaintext HTTP over LAN ({normalized}); prefer USB loopback forwarding on untrusted networks"
            );
        }
        let client = reqwest::Client::builder()
            .tcp_nodelay(true)
            .pool_max_idle_per_host(4)
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|e| MirraError::Wda(e.to_string()))?;

        Ok(Self {
            base_url: normalized,
            client,
            session_id: RwLock::new(None),
            cached_size: RwLock::new(None),
            telemetry,
        })
    }

    async fn ensure_session(&self) -> Result<String> {
        if let Some(id) = self.session_id.read().await.clone() {
            return Ok(id);
        }

        // First try reading active sessionId from GET /status
        let status_url = format!("{}/status", self.base_url);
        if let Ok(resp) = self.client.get(&status_url).send().await {
            if let Ok(body) = resp.json::<Value>().await {
                if let Some(id) = body.get("sessionId").and_then(|v| v.as_str()) {
                    if !id.is_empty() {
                        *self.session_id.write().await = Some(id.to_string());
                        return Ok(id.to_string());
                    }
                }
            }
        }

        // Otherwise create a new WDA session
        let create_url = format!("{}/session", self.base_url);
        let resp = self
            .client
            .post(&create_url)
            .json(&json!({ "capabilities": {} }))
            .send()
            .await
            .map_err(|e| MirraError::Wda(format!("POST /session failed: {e}")))?;

        let body: Value = resp
            .json()
            .await
            .map_err(|e| MirraError::Wda(format!("invalid /session JSON: {e}")))?;

        let id = body
            .get("sessionId")
            .and_then(|v| v.as_str())
            .or_else(|| body.pointer("/value/sessionId").and_then(|v| v.as_str()))
            .ok_or_else(|| MirraError::Wda(format!("missing sessionId in WDA response: {body}")))?
            .to_string();

        *self.session_id.write().await = Some(id.clone());
        Ok(id)
    }

    async fn post_json(&self, path: &str, payload: Value) -> Result<Value> {
        let start = Instant::now();
        let url = format!("{}{}", self.base_url, path);
        let resp = self
            .client
            .post(&url)
            .json(&payload)
            .send()
            .await
            .map_err(|e| MirraError::Wda(format!("POST {path} failed: {e}")))?;

        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .unwrap_or_else(|_| json!({ "status": status.as_u16() }));

        self.telemetry
            .record_input_rtt(start.elapsed().as_secs_f32() * 1000.0);

        if !status.is_success() {
            // Invalidate session if WDA says session died
            if status.as_u16() == 404 {
                *self.session_id.write().await = None;
            }
            return Err(MirraError::Wda(format!("HTTP {status} on {path}: {body}")));
        }

        Ok(body)
    }
}

#[async_trait]
impl InputBackend for WdaInputBackend {
    fn backend_name(&self) -> &'static str {
        "WebDriverAgent (XCUITest)"
    }

    fn supports_clipboard(&self) -> bool {
        true
    }

    fn supports_unicode_text(&self) -> bool {
        true
    }

    async fn connect(&self) -> Result<()> {
        let _ = self.ensure_session().await?;
        let _ = self.screen_size().await?;
        Ok(())
    }

    async fn health_check(&self) -> Result<bool> {
        let url = format!("{}/status", self.base_url);
        let ok = self
            .client
            .get(&url)
            .timeout(Duration::from_millis(800))
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false);
        Ok(ok)
    }

    async fn screen_size(&self) -> Result<ScreenSize> {
        if let Some(sz) = *self.cached_size.read().await {
            return Ok(sz);
        }
        let sid = self.ensure_session().await?;
        let url = format!("{}/session/{sid}/window/size", self.base_url);
        let body: Value = self
            .client
            .get(&url)
            .send()
            .await
            .map_err(|e| MirraError::Wda(format!("GET window/size failed: {e}")))?
            .json()
            .await
            .map_err(|e| MirraError::Wda(format!("invalid window/size JSON: {e}")))?;

        let w = body
            .pointer("/value/width")
            .and_then(|v| v.as_u64())
            .unwrap_or(390) as u32;
        let h = body
            .pointer("/value/height")
            .and_then(|v| v.as_u64())
            .unwrap_or(844) as u32;
        let sz = ScreenSize::new(w, h);
        *self.cached_size.write().await = Some(sz);
        Ok(sz)
    }

    async fn tap(&self, point: Point) -> Result<()> {
        let sid = self.ensure_session().await?;
        let x = point.x.round() as i64;
        let y = point.y.round() as i64;
        debug!("WDA tap ({x}, {y})");

        let payload = json!({
            "actions": [{
                "type": "pointer",
                "id": "finger1",
                "parameters": { "pointerType": "touch" },
                "actions": [
                    { "type": "pointerMove", "duration": 0, "x": x, "y": y },
                    { "type": "pointerDown", "button": 0 },
                    { "type": "pause", "duration": 25 },
                    { "type": "pointerUp", "button": 0 }
                ]
            }]
        });

        self.post_json(&format!("/session/{sid}/actions"), payload)
            .await?;
        Ok(())
    }

    async fn drag(&self, from: Point, to: Point, duration_ms: u64) -> Result<()> {
        let sid = self.ensure_session().await?;
        let dur = duration_ms.clamp(40, 1500);
        debug!(
            "WDA drag ({:.0},{:.0}) -> ({:.0},{:.0}) in {dur}ms",
            from.x, from.y, to.x, to.y
        );

        let payload = json!({
            "actions": [{
                "type": "pointer",
                "id": "finger1",
                "parameters": { "pointerType": "touch" },
                "actions": [
                    { "type": "pointerMove", "duration": 0, "x": from.x.round() as i64, "y": from.y.round() as i64 },
                    { "type": "pointerDown", "button": 0 },
                    { "type": "pointerMove", "duration": dur, "x": to.x.round() as i64, "y": to.y.round() as i64 },
                    { "type": "pointerUp", "button": 0 }
                ]
            }]
        });

        self.post_json(&format!("/session/{sid}/actions"), payload)
            .await?;
        Ok(())
    }

    async fn pinch(&self, center: Point, scale: f64, _velocity: f64) -> Result<()> {
        let sid = self.ensure_session().await?;
        let base_offset = 60.0_f64;
        let target_offset = (base_offset * scale).clamp(15.0, 220.0);

        let f1_start = (center.x - base_offset, center.y);
        let f2_start = (center.x + base_offset, center.y);
        let f1_end = (center.x - target_offset, center.y);
        let f2_end = (center.x + target_offset, center.y);

        let payload = json!({
            "actions": [
                {
                    "type": "pointer",
                    "id": "finger1",
                    "parameters": { "pointerType": "touch" },
                    "actions": [
                        { "type": "pointerMove", "duration": 0, "x": f1_start.0.round() as i64, "y": f1_start.1.round() as i64 },
                        { "type": "pointerDown", "button": 0 },
                        { "type": "pointerMove", "duration": 220, "x": f1_end.0.round() as i64, "y": f1_end.1.round() as i64 },
                        { "type": "pointerUp", "button": 0 }
                    ]
                },
                {
                    "type": "pointer",
                    "id": "finger2",
                    "parameters": { "pointerType": "touch" },
                    "actions": [
                        { "type": "pointerMove", "duration": 0, "x": f2_start.0.round() as i64, "y": f2_start.1.round() as i64 },
                        { "type": "pointerDown", "button": 0 },
                        { "type": "pointerMove", "duration": 220, "x": f2_end.0.round() as i64, "y": f2_end.1.round() as i64 },
                        { "type": "pointerUp", "button": 0 }
                    ]
                }
            ]
        });

        self.post_json(&format!("/session/{sid}/actions"), payload)
            .await?;
        Ok(())
    }

    async fn type_text(&self, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let sid = self.ensure_session().await?;
        // Split into Unicode scalar strings so Vietnamese / emoji work cleanly via WDA keys
        let chars: Vec<String> = text.chars().map(|c| c.to_string()).collect();
        self.post_json(
            &format!("/session/{sid}/wda/keys"),
            json!({ "value": chars }),
        )
        .await?;
        Ok(())
    }

    async fn press_button(&self, button: HardwareButton) -> Result<()> {
        match button {
            HardwareButton::Home => {
                self.post_json("/wda/homescreen", json!({})).await?;
            }
            HardwareButton::AppSwitcher => {
                let sz = self
                    .screen_size()
                    .await
                    .unwrap_or(ScreenSize::new(390, 844));
                self.drag(
                    Point::new(sz.width as f64 * 0.5, sz.height as f64 - 2.0),
                    Point::new(sz.width as f64 * 0.5, sz.height as f64 * 0.55),
                    500,
                )
                .await?;
            }
            HardwareButton::Lock => {
                self.post_json("/wda/lock", json!({})).await?;
            }
            HardwareButton::VolumeUp => {
                let sid = self.ensure_session().await?;
                self.post_json(
                    &format!("/session/{sid}/wda/pressButton"),
                    json!({ "name": "volumeUp" }),
                )
                .await?;
            }
            HardwareButton::VolumeDown => {
                let sid = self.ensure_session().await?;
                self.post_json(
                    &format!("/session/{sid}/wda/pressButton"),
                    json!({ "name": "volumeDown" }),
                )
                .await?;
            }
            HardwareButton::Mute => {
                // WDA has no dedicated silent-switch endpoint; best-effort volumeDown tap
                let sid = self.ensure_session().await?;
                let _ = self
                    .post_json(
                        &format!("/session/{sid}/wda/pressButton"),
                        json!({ "name": "volumeDown" }),
                    )
                    .await;
            }
        }
        Ok(())
    }

    async fn get_clipboard(&self) -> Result<String> {
        let sid = self.ensure_session().await?;
        let resp = self
            .post_json(
                &format!("/session/{sid}/wda/getPasteboard"),
                json!({ "contentType": "plaintext" }),
            )
            .await?;

        let b64 = resp
            .get("value")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| MirraError::Wda(format!("clipboard base64 decode: {e}")))?;
        Ok(String::from_utf8_lossy(&bytes).to_string())
    }

    async fn set_clipboard(&self, text: &str) -> Result<()> {
        let sid = self.ensure_session().await?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
        self.post_json(
            &format!("/session/{sid}/wda/setPasteboard"),
            json!({
                "contentType": "plaintext",
                "content": encoded
            }),
        )
        .await?;
        Ok(())
    }
}
