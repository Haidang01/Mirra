use async_trait::async_trait;
use mirra_core::{
    FrameMeta, MediaId, PixelFormat, Point, PooledBytes, Result, SessionState, TelemetryTracker,
    TimestampProvenance, VideoFrame, VideoSource,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Synthetic 60fps interactive iPhone frame generator for offline demos, GPU benchmarking,
/// and testing mouse/drag/keyboard coordinate mapping without a physical iPhone attached.
pub struct MockVideoSource {
    width: u32,
    height: u32,
    target_fps: u32,
    last_touch: Arc<Mutex<Option<Point>>>,
    telemetry: TelemetryTracker,
}

impl MockVideoSource {
    pub fn new(
        width: u32,
        height: u32,
        target_fps: u32,
        last_touch: Arc<Mutex<Option<Point>>>,
        telemetry: TelemetryTracker,
    ) -> Self {
        Self {
            width,
            height,
            target_fps: target_fps.clamp(15, 120),
            last_touch,
            telemetry,
        }
    }
}

#[async_trait]
impl VideoSource for MockVideoSource {
    fn backend_name(&self) -> &'static str {
        "Mock 60fps Interactive Simulator"
    }

    async fn run(
        self: Box<Self>,
        tx: watch::Sender<Option<VideoFrame>>,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<()> {
        let frame_interval = Duration::from_secs_f64(1.0 / self.target_fps as f64);
        let started = Instant::now();
        let mut seq: u64 = 0;

        self.telemetry
            .set_timestamp_provenance(TimestampProvenance::Synthetic);
        self.telemetry.set_state(SessionState::Streaming);

        loop {
            if *shutdown.borrow() {
                break;
            }

            let t0 = Instant::now();
            self.telemetry.record_ingress();
            let elapsed_sec = started.elapsed().as_secs_f32();
            let touch = self.last_touch.lock().ok().and_then(|g| *g);
            let pixels = render_mock_iphone_frame(self.width, self.height, elapsed_sec, touch);
            let decoded_at = Instant::now();
            let decode_ms = decoded_at.duration_since(t0).as_secs_f32() * 1000.0;

            seq += 1;
            self.telemetry
                .record_frame(self.width, self.height, pixels.len() / 12, decode_ms);

            let frame = VideoFrame {
                width: self.width,
                height: self.height,
                stride: 0,
                format: PixelFormat::Rgba8,
                pts_us: started.elapsed().as_micros() as u64,
                frame_seq: seq,
                meta: FrameMeta {
                    id: MediaId::new(0, seq),
                    pts_provenance: TimestampProvenance::Synthetic,
                    source_timestamp: None,
                    ntp_media_time_us: None,
                    ingress_at: Some(t0),
                    decoded_at: Some(decoded_at),
                    is_keyframe: true,
                    color_range: mirra_core::ColorRange::Full,
                },
                data: PooledBytes::from_vec(pixels),
            };
            let _ = tx.send(Some(frame));

            let sleep_for = frame_interval.saturating_sub(t0.elapsed());
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
                _ = tokio::time::sleep(sleep_for) => {}
            }
        }

        Ok(())
    }
}

fn render_mock_iphone_frame(
    width: u32,
    height: u32,
    time_s: f32,
    last_touch: Option<Point>,
) -> Vec<u8> {
    let mut data = vec![0u8; (width * height * 4) as usize];
    let phase = (time_s * 0.9).sin() * 0.5 + 0.5;
    let w_f = width as f32;
    let h_f = height as f32;

    // Animated Dynamic Island pill & glass cards simulating an iOS Home Screen
    let island_x0 = (width as f32 * 0.34) as u32;
    let island_x1 = (width as f32 * 0.66) as u32;
    let island_y0 = 14u32;
    let island_y1 = 40u32;

    // Animated dock bar near bottom
    let dock_y0 = (height as f32 * 0.87) as u32;
    let dock_y1 = (height as f32 * 0.96) as u32;
    let dock_x0 = (width as f32 * 0.06) as u32;
    let dock_x1 = (width as f32 * 0.94) as u32;

    // Moving latency-test bar
    let bar_x = ((time_s * 180.0) as u32) % width.max(1);

    for y in 0..height {
        let ny = y as f32 / h_f;
        for x in 0..width {
            let nx = x as f32 / w_f;
            let idx = ((y * width + x) * 4) as usize;

            // Deep iOS-style animated wallpaper gradient
            let mut r = (22.0 + 48.0 * nx + 55.0 * phase * (1.0 - ny)).min(255.0) as u8;
            let mut g = (30.0 + 95.0 * (1.0 - ny) + 35.0 * (1.0 - phase)).min(255.0) as u8;
            let mut b = (78.0 + 145.0 * (1.0 - nx * 0.4) + 30.0 * ny).min(255.0) as u8;

            // App icon grid (4 columns x 4 rows)
            if y > 90 && y < 440 {
                let gx = (x.saturating_sub(24)) % 88;
                let gy = (y.saturating_sub(90)) % 88;
                if x >= 24 && x < width.saturating_sub(24) && gx < 60 && gy < 60 {
                    let col = (x - 24) / 88;
                    let row = (y - 90) / 88;
                    r = ((col * 55 + 70) % 240) as u8;
                    g = ((row * 45 + 110) % 240) as u8;
                    b = (((col + row) * 40 + 160) % 255) as u8;
                }
            }

            // Frosted Dock background
            if x >= dock_x0 && x <= dock_x1 && y >= dock_y0 && y <= dock_y1 {
                r = r.saturating_add(45);
                g = g.saturating_add(45);
                b = b.saturating_add(55);
            }

            // Dynamic Island
            if x >= island_x0 && x <= island_x1 && y >= island_y0 && y <= island_y1 {
                r = 10;
                g = 12;
                b = 16;
            }

            // Smooth latency sweep indicator band (middle-lower area)
            if y >= 500 && y <= 516 && x.abs_diff(bar_x) < 18 {
                r = 80;
                g = 245;
                b = 185;
            }

            // Interactive touch ripple feedback when user clicks/drags on desktop window
            if let Some(pt) = last_touch {
                let dx = x as f32 - pt.x as f32;
                let dy = y as f32 - pt.y as f32;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist < 24.0 && dist > 16.0 {
                    r = 255;
                    g = 235;
                    b = 90;
                } else if dist <= 6.0 {
                    r = 255;
                    g = 110;
                    b = 95;
                }
            }

            data[idx] = r;
            data[idx + 1] = g;
            data[idx + 2] = b;
            data[idx + 3] = 255;
        }
    }

    data
}
