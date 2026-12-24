use mirra_core::{Point, ScreenSize};

/// Pixel rectangle of the fitted iPhone video inside the desktop window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Maps desktop window pointer positions into logical iOS screen coordinates while
/// preserving aspect ratio (letterbox / pillarbox).
#[derive(Debug, Clone, Copy)]
pub struct CoordinateMapper {
    window_width: f64,
    window_height: f64,
    frame_width: f64,
    frame_height: f64,
    ios_logical_size: ScreenSize,
}

impl CoordinateMapper {
    pub fn new(
        window_width: u32,
        window_height: u32,
        frame_width: u32,
        frame_height: u32,
        ios_logical_size: ScreenSize,
    ) -> Self {
        Self {
            window_width: window_width.max(1) as f64,
            window_height: window_height.max(1) as f64,
            frame_width: frame_width.max(1) as f64,
            frame_height: frame_height.max(1) as f64,
            ios_logical_size,
        }
    }

    pub fn viewport_rect(&self) -> ViewportRect {
        let win_aspect = self.window_width / self.window_height;
        let frame_aspect = self.frame_width / self.frame_height;

        if win_aspect > frame_aspect {
            // Pillarbox (bars left & right)
            let height = self.window_height;
            let width = height * frame_aspect;
            let x = (self.window_width - width) * 0.5;
            ViewportRect {
                x,
                y: 0.0,
                width,
                height,
            }
        } else {
            // Letterbox (bars top & bottom)
            let width = self.window_width;
            let height = width / frame_aspect;
            let y = (self.window_height - height) * 0.5;
            ViewportRect {
                x: 0.0,
                y,
                width,
                height,
            }
        }
    }

    /// Converts a desktop window pixel `(win_x, win_y)` into iOS logical point `(ios_x, ios_y)`.
    /// Returns `None` if the cursor is outside the active phone viewport (in black letterbox bars).
    pub fn window_to_ios(&self, win_x: f64, win_y: f64) -> Option<Point> {
        let vp = self.viewport_rect();
        if win_x < vp.x || win_x > vp.x + vp.width || win_y < vp.y || win_y > vp.y + vp.height {
            return None;
        }
        let norm_x = ((win_x - vp.x) / vp.width).clamp(0.0, 1.0);
        let norm_y = ((win_y - vp.y) / vp.height).clamp(0.0, 1.0);

        Some(Point::new(
            norm_x * self.ios_logical_size.width as f64,
            norm_y * self.ios_logical_size.height as f64,
        ))
    }

    /// Returns normalized UV scale/offset for GPU shader aspect-preserving rendering.
    pub fn ndc_scale(&self) -> (f32, f32) {
        let vp = self.viewport_rect();
        (
            (vp.width / self.window_width) as f32,
            (vp.height / self.window_height) as f32,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_center_and_rejects_pillarbox_margins() {
        // Wide desktop window 1000x1000 displaying 9:18 portrait phone (logical 400x800)
        let mapper = CoordinateMapper::new(1000, 1000, 900, 1800, ScreenSize::new(400, 800));
        let vp = mapper.viewport_rect();
        assert!((vp.width - 500.0).abs() < 0.01);
        assert!((vp.x - 250.0).abs() < 0.01);

        // Outside left pillarbox bar -> None
        assert!(mapper.window_to_ios(100.0, 500.0).is_none());

        // Exact center -> (200, 400)
        let center = mapper.window_to_ios(500.0, 500.0).unwrap();
        assert!((center.x - 200.0).abs() < 0.01);
        assert!((center.y - 400.0).abs() < 0.01);
    }
}
