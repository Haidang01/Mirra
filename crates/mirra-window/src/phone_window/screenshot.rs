use super::PhoneWindow;
use chrono::Local;
use tracing::{info, warn};

impl PhoneWindow {
    pub(crate) fn save_screenshot(&self) -> Option<String> {
        let Some(frame) = &self.last_frame else {
            warn!("No frame available to save screenshot");
            return None;
        };
        let out_dir = mirra_core::platform_paths::screenshots_dir();
        if let Err(e) = std::fs::create_dir_all(&out_dir) {
            warn!(
                "Failed to create screenshots directory {}: {e}",
                out_dir.display()
            );
            return None;
        }
        let out_path = out_dir.join(format!(
            "mirra-screenshot-{}.png",
            Local::now().format("%Y%m%d-%H%M%S")
        ));
        let filename = out_path.display().to_string();
        let rgba_owned;
        let rgba_slice: &[u8] = match frame.format {
            mirra_core::PixelFormat::Rgba8 => &frame.data,
            mirra_core::PixelFormat::Nv12 => {
                rgba_owned = nv12_to_rgba8(
                    &frame.data,
                    frame.width,
                    frame.height,
                    frame.nv12_row_stride(),
                    frame.meta.color_range,
                );
                &rgba_owned
            }
        };
        match image::save_buffer(
            &out_path,
            rgba_slice,
            frame.width,
            frame.height,
            image::ColorType::Rgba8,
        ) {
            Ok(()) => {
                info!("Saved screenshot to {filename}");
                Some(filename)
            }
            Err(e) => {
                warn!("Failed to save screenshot: {e}");
                None
            }
        }
    }
}

pub(super) fn nv12_to_rgba8(
    nv12: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    color_range: mirra_core::ColorRange,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let st = stride.max(width) as usize;
    let y_len = st * h;
    let mut out = vec![255u8; w * h * 4];
    if nv12.len() < y_len + (st * (h / 2)) {
        return out;
    }
    let is_limited = color_range == mirra_core::ColorRange::Limited;
    let uv_plane = &nv12[y_len..];
    for y in 0..h {
        let y_row = y * st;
        let uv_row = (y / 2) * st;
        for x in 0..w {
            let y_raw = nv12[y_row + x] as f32 / 255.0;
            let uv_idx = uv_row + (x & !1);
            let u_raw = uv_plane[uv_idx] as f32 / 255.0;
            let v_raw = uv_plane[uv_idx + 1] as f32 / 255.0;
            let (y_val, u, v) = if is_limited {
                (
                    (y_raw - (16.0 / 255.0)) * (255.0 / 219.0),
                    (u_raw - (128.0 / 255.0)) * (255.0 / 224.0),
                    (v_raw - (128.0 / 255.0)) * (255.0 / 224.0),
                )
            } else {
                (y_raw, u_raw - 0.5, v_raw - 0.5)
            };
            let r = (y_val + 1.5748 * v).clamp(0.0, 1.0);
            let g = (y_val - 0.187324 * u - 0.468124 * v).clamp(0.0, 1.0);
            let b = (y_val + 1.8556 * u).clamp(0.0, 1.0);
            let dst = (y * w + x) * 4;
            out[dst] = (r * 255.0).round() as u8;
            out[dst + 1] = (g * 255.0).round() as u8;
            out[dst + 2] = (b * 255.0).round() as u8;
            out[dst + 3] = 255;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_strided_256b_aligned_nv12_to_rgba8_without_row_skew() {
        let (w, h, stride) = (16u32, 8u32, 256u32);
        let st = stride as usize;
        let y_len = st * h as usize;
        let uv_len = st * (h as usize / 2);
        let mut nv12 = vec![0u8; y_len + uv_len];
        // Fill visible area with neutral bright gray (Y=200, U=128, V=128) and poison padding
        for y in 0..h as usize {
            nv12[y * st..y * st + w as usize].fill(200);
            nv12[y * st + w as usize..(y + 1) * st].fill(0x11);
        }
        for y in 0..(h as usize / 2) {
            let base = y_len + y * st;
            nv12[base..base + w as usize].fill(128);
            nv12[base + w as usize..base + st].fill(0xFF);
        }
        let rgba = nv12_to_rgba8(&nv12, w, h, stride, mirra_core::ColorRange::Full);
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        for px in rgba.chunks_exact(4) {
            assert!((px[0] as i32 - 200).abs() <= 2);
            assert!((px[1] as i32 - 200).abs() <= 2);
            assert!((px[2] as i32 - 200).abs() <= 2);
            assert_eq!(px[3], 255);
        }
    }

    #[test]
    fn converts_bt709_limited_range_420v_pure_black_and_white_accurately() {
        let (w, h, stride) = (4u32, 4u32, 4u32);
        let mut nv12 = vec![128u8; (w * h * 3 / 2) as usize];
        // Top half Y=16 (limited pure black), bottom half Y=235 (limited pure white), U=V=128
        nv12[..8].fill(16);
        nv12[8..16].fill(235);
        let rgba = nv12_to_rgba8(&nv12, w, h, stride, mirra_core::ColorRange::Limited);
        for px in rgba[..8 * 4].chunks_exact(4) {
            assert_eq!(px, &[0, 0, 0, 255], "420v Y=16 must map to pure OLED black");
        }
        for px in rgba[8 * 4..].chunks_exact(4) {
            assert_eq!(
                px,
                &[255, 255, 255, 255],
                "420v Y=235 must map to pure white"
            );
        }
    }
}
