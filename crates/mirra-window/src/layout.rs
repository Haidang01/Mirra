use mirra_core::{Earpiece, PhoneModel, Point, ResolvedLanguage, ScreenSize};
use winit::window::ResizeDirection;

/// Display orientation of the floating iPhone Pro chassis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhoneOrientation {
    /// Upright portrait (earpiece at top, Volume/Mute on left, Power on right).
    Portrait,
    /// Rotated 90° counter-clockwise (earpiece/Dynamic Island on left, Volume/Mute on bottom, Power on top).
    LandscapeLeft,
    /// Rotated 90° clockwise (earpiece/Dynamic Island on right, Volume/Mute on top, Power on bottom).
    LandscapeRight,
}

impl PhoneOrientation {
    pub fn is_landscape(self) -> bool {
        matches!(self, Self::LandscapeLeft | Self::LandscapeRight)
    }

    /// Shader numeric encoding (`0.0 = Portrait`, `1.0 = LandscapeLeft`, `2.0 = LandscapeRight`).
    pub fn as_shader_f32(self) -> f32 {
        match self {
            Self::Portrait => 0.0,
            Self::LandscapeLeft => 1.0,
            Self::LandscapeRight => 2.0,
        }
    }

    /// Next orientation when the user turns the phone by hand. A landscape video only switches
    /// between the two landscape sides, because an upright frame would squash it.
    pub fn next_manual(self, video_is_landscape: bool) -> Self {
        match self {
            Self::LandscapeRight if video_is_landscape => Self::LandscapeLeft,
            Self::Portrait => Self::LandscapeLeft,
            Self::LandscapeLeft => Self::LandscapeRight,
            Self::LandscapeRight => Self::Portrait,
        }
    }

    /// Orientation to use when the video turns. The video does not tell which way the phone was
    /// turned, so `landscape_side` is the side the user chose last.
    pub fn for_video(self, video_is_landscape: bool, landscape_side: Self) -> Self {
        match (video_is_landscape, self.is_landscape()) {
            (true, false) => landscape_side,
            (false, true) => Self::Portrait,
            _ => self,
        }
    }

    pub fn label(self, lang: ResolvedLanguage) -> &'static str {
        match (self, lang) {
            (Self::Portrait, ResolvedLanguage::Vi) => "Dọc",
            (Self::Portrait, ResolvedLanguage::En) => "Portrait",
            (Self::LandscapeLeft, ResolvedLanguage::Vi) => "Ngang (Trái)",
            (Self::LandscapeLeft, ResolvedLanguage::En) => "Landscape (Left)",
            (Self::LandscapeRight, ResolvedLanguage::Vi) => "Ngang (Phải)",
            (Self::LandscapeRight, ResolvedLanguage::En) => "Landscape (Right)",
        }
    }

    pub fn label_vi(self) -> &'static str {
        self.label(ResolvedLanguage::Vi)
    }
}

/// Shared normalized `[0..1]` canonical portrait layout geometry for the floating iPhone Pro chassis.
/// Used identically by both the WGSL SDF shader (`gpu.rs`) and mouse hit-testing (`lib.rs`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhoneFrameLayout {
    /// Outer metallic chassis bounds in canonical portrait UV `[0..1]`.
    pub body_x0: f32,
    pub body_x1: f32,
    pub body_y0: f32,
    pub body_y1: f32,
    /// Inner OLED screen bounds in canonical portrait UV `[0..1]`.
    pub screen_x0: f32,
    pub screen_x1: f32,
    pub screen_y0: f32,
    pub screen_y1: f32,
    /// Corner radius relative to the width of the screen.
    pub screen_radius: f32,
    /// Window length that a millimeter of the phone takes, where the window is 1 long.
    pub per_mm: f32,
    /// Start and end of the buttons in canonical portrait UV: mute, volume up, volume down.
    pub left: [(f32, f32); 3],
    pub side_button: (f32, f32),
    pub camera_control: Option<(f32, f32)>,
    pub antennas: (f32, f32),
    pub has_home_button: bool,
}

/// The shader draws the ring at the same place.
const HOME_RADIUS_MM: f32 = 5.5;

/// Room around the phone for its buttons and shadow, in millimeters.
const MARGIN: (f32, f32) = (3.0, 2.6);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChassisHit {
    /// Inside the active OLED screen — maps to exact iOS logical coordinates.
    Screen(u32, u32),
    /// Mute / Action hardware switch.
    MuteSwitch,
    /// Volume Up hardware button.
    VolumeUp,
    /// Volume Down hardware button.
    VolumeDown,
    /// Power / Lock hardware button.
    PowerLock,
    /// Round Home button below the screen of an iPhone SE.
    HomeButton,
    /// Subtle top-right close button on the floating frame (appears on hover).
    CloseButton,
    /// Anywhere on the metallic frame / black bezel (used to drag the floating iPhone window).
    BezelDrag,
    /// Transparent area outside the phone silhouette.
    Outside,
}

impl PhoneFrameLayout {
    pub fn new(phone: &PhoneModel) -> Self {
        let width = phone.body.0 + 2.0 * MARGIN.0;
        let height = phone.body.1 + 2.0 * MARGIN.1;
        let body = (MARGIN.0 / width, MARGIN.1 / height);
        let screen = (
            (1.0 - phone.screen.0 / width) / 2.0,
            (1.0 - phone.screen.1 / height) / 2.0,
        );
        let along = |at: f32| body.1 + at * (1.0 - 2.0 * body.1);
        let span = |(start, end): (f32, f32)| (along(start), along(end));
        Self {
            body_x0: body.0,
            body_x1: 1.0 - body.0,
            body_y0: body.1,
            body_y1: 1.0 - body.1,
            screen_x0: screen.0,
            screen_x1: 1.0 - screen.0,
            screen_y0: screen.1,
            screen_y1: 1.0 - screen.1,
            screen_radius: phone.screen_radius / phone.screen.0,
            per_mm: 1.0 / height,
            left: phone.left.map(span),
            side_button: span(phone.side_button),
            camera_control: phone.camera_control.map(span),
            antennas: span(phone.antennas),
            has_home_button: phone.earpiece == Earpiece::Forehead,
        }
    }

    /// Ideal portrait desktop window aspect ratio (`width / height`, ~`0.482`).
    pub fn ideal_portrait_aspect(&self, ios_portrait_w: u32, ios_portrait_h: u32) -> f64 {
        let short = ios_portrait_w.min(ios_portrait_h).max(1) as f64;
        let long = ios_portrait_w.max(ios_portrait_h).max(1) as f64;
        let screen_aspect = short / long;
        let sw = (self.screen_x1 - self.screen_x0) as f64;
        let sh = (self.screen_y1 - self.screen_y0) as f64;
        screen_aspect * (sh / sw)
    }

    /// Ideal desktop window `(width, height)` for a given physical phone length (`long_edge_px`)
    /// and orientation — rotating keeps the exact same 1:1 physical phone size!
    pub fn window_size_for_orientation(
        &self,
        ios_portrait_size: ScreenSize,
        long_edge_px: f64,
        orientation: PhoneOrientation,
    ) -> (f64, f64) {
        let portrait_aspect =
            self.ideal_portrait_aspect(ios_portrait_size.width, ios_portrait_size.height);
        let short_edge_px = (long_edge_px * portrait_aspect).round();
        if orientation.is_landscape() {
            (long_edge_px.round(), short_edge_px)
        } else {
            (short_edge_px, long_edge_px.round())
        }
    }

    /// Transforms window UV `(u, v)` into canonical portrait chassis UV `(pu, pv)`.
    #[inline]
    pub fn to_portrait_uv(u: f32, v: f32, orientation: PhoneOrientation) -> (f32, f32) {
        match orientation {
            PhoneOrientation::Portrait => (u, v),
            PhoneOrientation::LandscapeLeft => (1.0 - v, u),
            PhoneOrientation::LandscapeRight => (v, 1.0 - u),
        }
    }

    /// Maps window pixel `(wx, wy)` inside `(win_w, win_h)` to exact iOS portrait hardware
    /// logical coordinates (matching `UniversalHidServiceClient`'s fixed physical sensor axes).
    pub fn window_to_ios(
        &self,
        wx: f64,
        wy: f64,
        win_w: u32,
        win_h: u32,
        ios_size: ScreenSize,
        orientation: PhoneOrientation,
    ) -> Option<Point> {
        let u = (wx / win_w.max(1) as f64) as f32;
        let v = (wy / win_h.max(1) as f64) as f32;
        let (pu, pv) = Self::to_portrait_uv(u, v, orientation);
        if pu < self.screen_x0 || pu > self.screen_x1 || pv < self.screen_y0 || pv > self.screen_y1
        {
            return None;
        }
        Some(self.window_to_ios_clamped(wx, wy, win_w, win_h, ios_size, orientation))
    }

    /// Maps window pixel `(wx, wy)` to iOS logical coordinates, clamping to screen edges
    /// so live drags that travel past the bezel finish smoothly at the edge instead of snapping back.
    pub fn window_to_ios_clamped(
        &self,
        wx: f64,
        wy: f64,
        win_w: u32,
        win_h: u32,
        ios_size: ScreenSize,
        orientation: PhoneOrientation,
    ) -> Point {
        let u = (wx / win_w.max(1) as f64) as f32;
        let v = (wy / win_h.max(1) as f64) as f32;
        let (pu, pv) = Self::to_portrait_uv(u, v, orientation);
        let sx = ((pu - self.screen_x0) / (self.screen_x1 - self.screen_x0)).clamp(0.0, 1.0) as f64;
        let sy = ((pv - self.screen_y0) / (self.screen_y1 - self.screen_y0)).clamp(0.0, 1.0) as f64;
        let short_w = ios_size.width.min(ios_size.height) as f64;
        let long_h = ios_size.width.max(ios_size.height) as f64;
        Point::new(sx * short_w, sy * long_h)
    }

    /// Maps a point given in iOS points from the top left of the upright picture, as the user sees
    /// it, to iOS portrait hardware coordinates.
    pub fn view_to_ios(view: Point, ios_size: ScreenSize, orientation: PhoneOrientation) -> Point {
        let short = ios_size.width.min(ios_size.height).max(1) as f64;
        let long = ios_size.width.max(ios_size.height).max(1) as f64;
        let (x, y) = (view.x, view.y);
        match orientation {
            PhoneOrientation::Portrait => Point::new(x, y),
            PhoneOrientation::LandscapeLeft => Point::new(short - y, x),
            PhoneOrientation::LandscapeRight => Point::new(y, long - x),
        }
    }

    /// Maps a window pixel to iOS points from the top left of the picture, as the user sees it.
    /// Points on the frame lie outside `0..size`.
    pub fn window_to_view(
        &self,
        (wx, wy): (f64, f64),
        (win_w, win_h): (u32, u32),
        ios_size: ScreenSize,
        orientation: PhoneOrientation,
    ) -> Point {
        let (width, height) = Self::view_size(ios_size, orientation);
        let (left, top) = if orientation.is_landscape() {
            (self.screen_y0 as f64, self.screen_x0 as f64)
        } else {
            (self.screen_x0 as f64, self.screen_y0 as f64)
        };
        let along = |at: f64, window: u32, margin: f64, size: f64| {
            (at / window.max(1) as f64 - margin) / (1.0 - 2.0 * margin) * size
        };
        Point::new(along(wx, win_w, left, width), along(wy, win_h, top, height))
    }

    /// Width and height of the picture in iOS points, as the user sees it.
    pub fn view_size(ios_size: ScreenSize, orientation: PhoneOrientation) -> (f64, f64) {
        let short = ios_size.width.min(ios_size.height).max(1) as f64;
        let long = ios_size.width.max(ios_size.height).max(1) as f64;
        if orientation.is_landscape() {
            (long, short)
        } else {
            (short, long)
        }
    }

    /// Classifies a click at window pixel `(wx, wy)` into OLED Screen, Side Hardware Buttons,
    /// Close Button (always at window top-right), Bezel Drag, or Outside.
    pub fn hit_test(
        &self,
        wx: f64,
        wy: f64,
        win_w: u32,
        win_h: u32,
        orientation: PhoneOrientation,
    ) -> ChassisHit {
        let u = (wx / win_w.max(1) as f64) as f32;
        let v = (wy / win_h.max(1) as f64) as f32;

        // Close button always stays intuitively at window top-right corner
        let (close_cx, close_cy, close_rad, aspect_ref) = if orientation.is_landscape() {
            let inv_aspect = win_h.max(1) as f32 / win_w.max(1) as f32;
            (0.972_f32, 0.058_f32, 0.022_f32, inv_aspect)
        } else {
            let aspect = win_w.max(1) as f32 / win_h.max(1) as f32;
            (0.942_f32, 0.028_f32, 0.022_f32, aspect)
        };
        let (dx_c, dy_c) = if orientation.is_landscape() {
            (u - close_cx, (v - close_cy) * aspect_ref)
        } else {
            ((u - close_cx) * aspect_ref, v - close_cy)
        };
        if (dx_c * dx_c + dy_c * dy_c).sqrt() <= close_rad {
            return ChassisHit::CloseButton;
        }

        // Transform to canonical portrait UV so all 4 buttons, OLED screen, and bezel rotate identically!
        let (pu, pv) = Self::to_portrait_uv(u, v, orientation);

        let is_at = |(start, end): (f32, f32)| {
            // A little longer than drawn, so that small windows can be hit too.
            (start - 0.005..=end + 0.005).contains(&pv)
        };
        // Left side hardware buttons (Mute/Action, Volume Up, Volume Down)
        if pu >= 0.002 && pu <= self.body_x0 + 0.014 {
            let buttons = [
                ChassisHit::MuteSwitch,
                ChassisHit::VolumeUp,
                ChassisHit::VolumeDown,
            ];
            if let Some(i) = self.left.iter().position(|span| is_at(*span)) {
                return buttons[i];
            }
        }

        // Right side Power / Lock button
        if pu >= self.body_x1 - 0.014 && pu <= 0.998 && is_at(self.side_button) {
            return ChassisHit::PowerLock;
        }

        if self.has_home_button {
            let long = win_w.max(win_h).max(1) as f32;
            let short_per_long = win_w.min(win_h) as f32 / long;
            let dx = (pu - 0.5) * short_per_long;
            let dy = pv - (self.screen_y1 + self.body_y1) / 2.0;
            if dx.hypot(dy) <= HOME_RADIUS_MM * self.per_mm {
                return ChassisHit::HomeButton;
            }
        }

        // Active OLED screen
        if pu >= self.screen_x0
            && pu <= self.screen_x1
            && pv >= self.screen_y0
            && pv <= self.screen_y1
        {
            return ChassisHit::Screen(wx as u32, wy as u32);
        }

        // Outer metallic body / black bezel
        if pu >= self.body_x0 && pu <= self.body_x1 && pv >= self.body_y0 && pv <= self.body_y1 {
            return ChassisHit::BezelDrag;
        }

        ChassisHit::Outside
    }

    /// `true` inside the screen rectangle but outside its rounded corners, where the phone shows
    /// only black frame.
    fn is_cut_off_by_screen_corner(
        &self,
        wx: f64,
        wy: f64,
        w: f64,
        h: f64,
        orientation: PhoneOrientation,
    ) -> bool {
        let (side, end) = (self.screen_x0 as f64, self.screen_y0 as f64);
        let (margin_x, margin_y) = if orientation.is_landscape() {
            (end * w, side * h)
        } else {
            (side * w, end * h)
        };
        let radius = f64::from(self.screen_radius) * (w - 2.0 * margin_x).min(h - 2.0 * margin_y);
        let dx = radius - (wx.min(w - wx) - margin_x);
        let dy = radius - (wy.min(h - wy) - margin_y);
        dx > 0.0 && dy > 0.0 && dx.hypot(dy) > radius
    }

    /// Direction to resize in when the user presses at `(wx, wy)`: the four frame corners and
    /// the margin around the frame. Buttons, the screen and the straight bezel never resize.
    pub fn resize_direction(
        &self,
        wx: f64,
        wy: f64,
        win_w: u32,
        win_h: u32,
        orientation: PhoneOrientation,
    ) -> Option<ResizeDirection> {
        let hit = self.hit_test(wx, wy, win_w, win_h, orientation);
        let (w, h) = (win_w as f64, win_h as f64);
        let cut_off = matches!(hit, ChassisHit::Screen(..))
            && self.is_cut_off_by_screen_corner(wx, wy, w, h, orientation);
        if !cut_off && !matches!(hit, ChassisHit::Outside | ChassisHit::BezelDrag) {
            return None;
        }
        let corner = (w.min(h) * 0.12).max(20.0);
        let (left, right) = (wx < corner, wx > w - corner);
        let (top, bottom) = (wy < corner, wy > h - corner);
        match (left, right, top, bottom) {
            (true, _, true, _) => return Some(ResizeDirection::NorthWest),
            (_, true, true, _) => return Some(ResizeDirection::NorthEast),
            (true, _, _, true) => return Some(ResizeDirection::SouthWest),
            (_, true, _, true) => return Some(ResizeDirection::SouthEast),
            _ => {}
        }
        if hit != ChassisHit::Outside {
            return None;
        }
        [
            (wx, ResizeDirection::West),
            (w - wx, ResizeDirection::East),
            (wy, ResizeDirection::North),
            (h - wy, ResizeDirection::South),
        ]
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, direction)| direction)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_screen_center_and_clamps_outside_drags() {
        let layout = PhoneFrameLayout::new(PhoneModel::find(Some("iPhone15,3")));
        let ios = ScreenSize::new(393, 852);
        let center = layout
            .window_to_ios(200.0, 400.0, 400, 800, ios, PhoneOrientation::Portrait)
            .unwrap();
        assert!((center.x - 196.5).abs() < 1.0);
        assert!((center.y - 426.0).abs() < 1.0);

        assert!(layout
            .window_to_ios(200.0, 2.0, 400, 800, ios, PhoneOrientation::Portrait)
            .is_none());
        let clamped =
            layout.window_to_ios_clamped(200.0, 2.0, 400, 800, ios, PhoneOrientation::Portrait);
        assert_eq!(clamped.y, 0.0);
    }

    #[test]
    fn detects_hardware_buttons_close_and_bezel() {
        let layout = PhoneFrameLayout::new(PhoneModel::find(Some("iPhone15,3")));
        assert_eq!(
            layout.hit_test(10.0, 150.0, 400, 800, PhoneOrientation::Portrait),
            ChassisHit::MuteSwitch
        );
        assert_eq!(
            layout.hit_test(10.0, 206.0, 400, 800, PhoneOrientation::Portrait),
            ChassisHit::VolumeUp
        );
        assert_eq!(
            layout.hit_test(10.0, 272.0, 400, 800, PhoneOrientation::Portrait),
            ChassisHit::VolumeDown
        );
        assert_eq!(
            layout.hit_test(390.0, 236.0, 400, 800, PhoneOrientation::Portrait),
            ChassisHit::PowerLock
        );
        assert_eq!(
            layout.hit_test(377.0, 22.0, 400, 800, PhoneOrientation::Portrait),
            ChassisHit::CloseButton
        );
        assert_eq!(
            layout.hit_test(200.0, 16.0, 400, 800, PhoneOrientation::Portrait),
            ChassisHit::BezelDrag
        );
        assert_eq!(
            layout.hit_test(2.0, 2.0, 400, 800, PhoneOrientation::Portrait),
            ChassisHit::Outside
        );
    }

    #[test]
    fn only_an_iphone_se_has_a_home_button() {
        let at_home = |id| {
            let layout = PhoneFrameLayout::new(PhoneModel::find(Some(id)));
            layout.hit_test(200.0, 728.0, 400, 800, PhoneOrientation::Portrait)
        };
        assert_eq!(at_home("iPhone14,6"), ChassisHit::HomeButton);
        assert!(matches!(at_home("iPhone15,3"), ChassisHit::Screen(..)));
    }

    #[test]
    fn corners_and_margin_resize_but_controls_do_not() {
        let layout = PhoneFrameLayout::new(PhoneModel::find(Some("iPhone15,3")));
        let at = |x, y| layout.resize_direction(x, y, 400, 800, PhoneOrientation::Portrait);
        assert_eq!(at(20.0, 14.0), Some(ResizeDirection::NorthWest));
        assert_eq!(at(380.0, 786.0), Some(ResizeDirection::SouthEast));
        assert_eq!(at(20.0, 786.0), Some(ResizeDirection::SouthWest));
        // Black area where the rounded screen corner ends.
        assert_eq!(at(28.0, 26.0), Some(ResizeDirection::NorthWest));
        assert_eq!(at(60.0, 60.0), None);
        assert_eq!(at(4.0, 500.0), Some(ResizeDirection::West));
        assert_eq!(at(396.0, 500.0), Some(ResizeDirection::East));
        assert_eq!(at(200.0, 796.0), Some(ResizeDirection::South));
        // Close button, volume button, bezel (moves the window) and the screen keep their jobs.
        assert_eq!(at(377.0, 22.0), None);
        assert_eq!(at(10.0, 206.0), None);
        assert_eq!(at(200.0, 16.0), None);
        assert_eq!(at(46.0, 752.0), None);
    }

    #[test]
    fn rotates_buttons_and_touch_coords_in_landscape() {
        let layout = PhoneFrameLayout::new(PhoneModel::find(Some("iPhone15,3")));
        let ios = ScreenSize::new(393, 852);

        // LandscapeLeft (800x400): Power button moves to TOP edge around x=236 (pv=0.295, pu=0.975)
        assert_eq!(
            layout.hit_test(236.0, 10.0, 800, 400, PhoneOrientation::LandscapeLeft),
            ChassisHit::PowerLock
        );
        // VolumeUp moves to BOTTOM edge around x=206 (pv=0.258, pu=0.025)
        assert_eq!(
            layout.hit_test(206.0, 390.0, 800, 400, PhoneOrientation::LandscapeLeft),
            ChassisHit::VolumeUp
        );
        // Center of landscape screen maps to center of portrait hardware digitizer
        let center = layout
            .window_to_ios(400.0, 200.0, 800, 400, ios, PhoneOrientation::LandscapeLeft)
            .unwrap();
        assert!((center.x - 196.5).abs() < 1.0);
        assert!((center.y - 426.0).abs() < 1.0);
    }

    #[test]
    fn landscape_sides_send_opposite_touches() {
        let layout = PhoneFrameLayout::new(PhoneModel::find(Some("iPhone15,3")));
        let ios = ScreenSize::new(400, 800);
        let at = |orientation| {
            layout
                .window_to_ios(80.0, 100.0, 800, 400, ios, orientation)
                .unwrap()
        };
        let left = at(PhoneOrientation::LandscapeLeft);
        let right = at(PhoneOrientation::LandscapeRight);
        // Near the left end of the window: the top of the phone, or its bottom.
        assert!(left.x > 300.0 && left.y < 60.0, "{left:?}");
        assert!(right.x < 100.0 && right.y > 740.0, "{right:?}");
        assert!((left.x + right.x - 400.0).abs() < 0.1);
        assert!((left.y + right.y - 800.0).abs() < 0.1);
    }

    #[test]
    fn view_points_agree_with_window_points() {
        let layout = PhoneFrameLayout::new(PhoneModel::find(Some("iPhone15,3")));
        let ios = ScreenSize::new(400, 800);
        for (orientation, win_w, win_h, view_w, view_h) in [
            (PhoneOrientation::Portrait, 400, 800, 400.0, 800.0),
            (PhoneOrientation::LandscapeLeft, 800, 400, 800.0, 400.0),
            (PhoneOrientation::LandscapeRight, 800, 400, 800.0, 400.0),
        ] {
            let (left, top) = if orientation.is_landscape() {
                (layout.screen_y0, layout.screen_x0)
            } else {
                (layout.screen_x0, layout.screen_y0)
            };
            // A quarter from the left and a third from the top of the screen.
            let wx = (left + (1.0 - 2.0 * left) * 0.25) as f64 * win_w as f64;
            let wy = (top + (1.0 - 2.0 * top) / 3.0) as f64 * win_h as f64;
            let touched = layout.window_to_ios_clamped(wx, wy, win_w, win_h, ios, orientation);
            let view = Point::new(view_w * 0.25, view_h / 3.0);
            let mapped = PhoneFrameLayout::view_to_ios(view, ios, orientation);
            let back = layout.window_to_view((wx, wy), (win_w, win_h), ios, orientation);
            assert!((back.x - view.x).abs() < 0.1, "{orientation:?}");
            assert!((back.y - view.y).abs() < 0.1, "{orientation:?}");
            assert!((touched.x - mapped.x).abs() < 0.1, "{orientation:?}");
            assert!((touched.y - mapped.y).abs() < 0.1, "{orientation:?}");
        }
    }

    #[test]
    fn turning_by_hand_never_squashes_a_landscape_video() {
        use PhoneOrientation::{LandscapeLeft, LandscapeRight, Portrait};
        assert_eq!(LandscapeLeft.next_manual(true), LandscapeRight);
        assert_eq!(LandscapeRight.next_manual(true), LandscapeLeft);
        assert_eq!(Portrait.next_manual(false), LandscapeLeft);
        assert_eq!(LandscapeLeft.next_manual(false), LandscapeRight);
        assert_eq!(LandscapeRight.next_manual(false), Portrait);
    }

    #[test]
    fn the_frame_follows_the_video_and_keeps_the_chosen_side() {
        use PhoneOrientation::{LandscapeLeft, LandscapeRight, Portrait};
        assert_eq!(Portrait.for_video(true, LandscapeRight), LandscapeRight);
        assert_eq!(LandscapeRight.for_video(false, LandscapeRight), Portrait);
        // Already turned by hand before the video turned.
        assert_eq!(LandscapeLeft.for_video(true, LandscapeRight), LandscapeLeft);
        assert_eq!(Portrait.for_video(false, LandscapeRight), Portrait);
    }
}
