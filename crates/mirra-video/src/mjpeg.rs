use async_trait::async_trait;
use futures_util::StreamExt;
use mirra_core::{
    FrameMeta, MediaId, MirraError, PixelFormat, PooledBytes, Result, SessionState,
    TelemetryTracker, TimestampProvenance, VideoFrame, VideoSource,
};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tracing::{info, warn};
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

/// SIMD-accelerated pure-Rust JPEG -> RGBA8 decoder using `zune-jpeg`.
pub fn decode_jpeg_to_rgba(jpeg_bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(jpeg_bytes, options);
    let pixels = decoder
        .decode()
        .map_err(|e| MirraError::Video(format!("JPEG decode failed: {e:?}")))?;
    let info = decoder
        .info()
        .ok_or_else(|| MirraError::Video("JPEG missing dimensions".into()))?;
    Ok((info.width as u32, info.height as u32, pixels))
}

/// Low-latency WDA MJPEG stream consumer with automatic reconnect self-healing.
/// Parses SOI (`0xFF 0xD8`) .. EOI (`0xFF 0xD9`) directly out of the multipart stream.
pub struct MjpegVideoSource {
    stream_url: String,
    telemetry: TelemetryTracker,
}

impl MjpegVideoSource {
    pub fn new(stream_url: impl Into<String>, telemetry: TelemetryTracker) -> Self {
        Self {
            stream_url: stream_url.into(),
            telemetry,
        }
    }
}

#[async_trait]
impl VideoSource for MjpegVideoSource {
    fn backend_name(&self) -> &'static str {
        "WDA MJPEG (zune-jpeg SIMD)"
    }

    async fn run(
        self: Box<Self>,
        tx: watch::Sender<Option<VideoFrame>>,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<()> {
        let client = reqwest::Client::builder()
            .tcp_nodelay(true)
            .connect_timeout(Duration::from_secs(3))
            .build()
            .map_err(|e| MirraError::Video(e.to_string()))?;

        let mut seq: u64 = 0;
        let mut backoff_ms: u64 = 250;
        let mut consecutive_failures: u32 = 0;
        const MAX_CONSECUTIVE_FAILURES: u32 = 6;
        const CHUNK_READ_TIMEOUT: Duration = Duration::from_secs(10);
        let started = Instant::now();
        self.telemetry
            .set_timestamp_provenance(TimestampProvenance::HostMonotonic);

        loop {
            if *shutdown.borrow() {
                break;
            }

            info!("Connecting to WDA MJPEG stream at {}", self.stream_url);
            match client.get(&self.stream_url).send().await {
                Ok(resp) if resp.status().is_success() => {
                    backoff_ms = 250;
                    consecutive_failures = 0;
                    let mut got_first_frame = false;
                    let mut byte_stream = resp.bytes_stream();
                    let mut buf: Vec<u8> = Vec::with_capacity(256 * 1024);

                    loop {
                        tokio::select! {
                            _ = shutdown.changed() => {
                                if *shutdown.borrow() {
                                    return Ok(());
                                }
                            }
                            chunk_res = tokio::time::timeout(CHUNK_READ_TIMEOUT, byte_stream.next()) => {
                                let chunk = match chunk_res {
                                    Ok(c) => c,
                                    Err(_) => {
                                        let msg = format!("MJPEG stream stalled (no frame data for {}s)", CHUNK_READ_TIMEOUT.as_secs());
                                        warn!("{msg}");
                                        self.telemetry.record_error(msg);
                                        break;
                                    }
                                };
                                match chunk {
                                    Some(Ok(bytes)) => {
                                        buf.extend_from_slice(&bytes);
                                        // Extract all complete JPEG frames in buffer, keeping only latest if burst arrives
                                        let mut latest_frame: Option<Vec<u8>> = None;
                                        while let Some(frame_bytes) = extract_next_jpeg(&mut buf) {
                                            if latest_frame.is_some() {
                                                self.telemetry.record_compressed_drop();
                                            }
                                            latest_frame = Some(frame_bytes);
                                        }
                                        // Guard against unbounded garbage growth
                                        if buf.len() > 8 * 1024 * 1024 {
                                            buf.clear();
                                        }

                                        if let Some(jpeg) = latest_frame {
                                            let encoded_len = jpeg.len();
                                            self.telemetry.record_ingress();
                                            let t0 = Instant::now();
                                            match decode_jpeg_to_rgba(&jpeg) {
                                                Ok((w, h, rgba)) => {
                                                    if !got_first_frame {
                                                        got_first_frame = true;
                                                        self.telemetry.set_state(SessionState::Streaming);
                                                    }
                                                    let decoded_at = Instant::now();
                                                    let decode_ms = decoded_at.duration_since(t0).as_secs_f32() * 1000.0;
                                                    seq += 1;
                                                    self.telemetry.record_frame(w, h, encoded_len, decode_ms);
                                                    let frame = VideoFrame {
                                                        width: w,
                                                        height: h,
                                                        stride: 0,
                                                        format: PixelFormat::Rgba8,
                                                        pts_us: started.elapsed().as_micros() as u64,
                                                        frame_seq: seq,
                                                        meta: FrameMeta {
                                                            id: MediaId::new(0, seq),
                                                            pts_provenance: TimestampProvenance::HostMonotonic,
                                                            source_timestamp: None,
                                                            ntp_media_time_us: None,
                                                            ingress_at: Some(t0),
                                                            decoded_at: Some(decoded_at),
                                                            is_keyframe: true,
                                                            color_range: mirra_core::ColorRange::Full,
                                                        },
                                                        data: PooledBytes::from_vec(rgba),
                                                    };
                                                    let _ = tx.send(Some(frame));
                                                }
                                                Err(e) => {
                                                    warn!("Skipping corrupt MJPEG frame: {e}");
                                                    self.telemetry.record_compressed_drop();
                                                }
                                            }
                                        }
                                    }
                                    Some(Err(e)) => {
                                        warn!("MJPEG stream error: {e}");
                                        self.telemetry.record_error(e.to_string());
                                        break;
                                    }
                                    None => {
                                        warn!("MJPEG stream closed by peer; attempting reconnect");
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
                Ok(resp) => {
                    let msg = format!("MJPEG HTTP status {}", resp.status());
                    warn!("{msg}");
                    self.telemetry.record_error(msg);
                }
                Err(e) => {
                    warn!("MJPEG connect failed ({}): {e}", self.stream_url);
                    self.telemetry.record_error(e.to_string());
                }
            }

            consecutive_failures += 1;
            if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                let msg = format!(
                    "WDA MJPEG reconnect budget exhausted after {consecutive_failures} consecutive failures"
                );
                warn!("{msg}");
                self.telemetry.record_error(msg.clone());
                self.telemetry.set_state(SessionState::Error);
                return Err(MirraError::Video(msg));
            }
            self.telemetry.record_reconnect();
            self.telemetry.set_state(SessionState::Recovering);
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        break;
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {
                    backoff_ms = (backoff_ms * 2).min(3000);
                }
            }
        }

        Ok(())
    }
}

/// Finds and extracts the first complete JPEG (`0xFF 0xD8` .. `0xFF 0xD9`) from `buf`.
pub fn extract_next_jpeg(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    let soi = buf.windows(2).position(|w| w == [0xFF, 0xD8])?;
    if soi > 0 {
        buf.drain(..soi);
    }
    let eoi_rel = buf[2..].windows(2).position(|w| w == [0xFF, 0xD9])?;
    let end = 2 + eoi_rel + 2;
    let frame = buf[..end].to_vec();
    buf.drain(..end);
    Some(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_jpeg_from_multipart_stream() {
        let mut buf = b"--BoundaryString\r\nContent-Type: image/jpeg\r\n\r\n\xFF\xD8\x01\x02\x03\xFF\xD9trailing".to_vec();
        let frame = extract_next_jpeg(&mut buf).unwrap();
        assert_eq!(frame, vec![0xFF, 0xD8, 0x01, 0x02, 0x03, 0xFF, 0xD9]);
        assert_eq!(buf, b"trailing");
    }
}
