//! Turning the phone around with the mouse to look at it from all sides.

use std::f32::consts::{PI, TAU};
use std::time::{Duration, Instant};

/// Dragging over the short side of the phone turns it by this much.
const PER_SHORT_SIDE: f32 = 0.9 * PI;
/// Far enough to see the ends of the phone. Further, left and right would change places.
const MAX_PITCH: f32 = 0.48 * PI;
/// How fast it swings back to the front.
const SPRING: f32 = 11.0;
/// From the eye to the glass in millimeters, the same as in the shader.
const EYE: f32 = 520.0;
/// Too small to see.
const FLAT: f32 = 0.002;
/// Between two pictures while it swings back.
pub(crate) const STEP: Duration = Duration::from_millis(8);

/// What the shader needs to know.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Pose {
    /// Turned to the right and downwards, in radians.
    pub yaw: f32,
    pub pitch: f32,
}

impl Pose {
    /// 0 for the phone seen from the front, 1 once its sides show.
    pub fn depth(self) -> f32 {
        smooth(self.yaw.sin().hypot(self.pitch.sin()) / 0.22).max(smooth(-self.yaw.cos()))
    }

    /// How much smaller to draw the phone so that all of it stays in the window: the corners of a
    /// tilted phone reach further, and its near end looks larger.
    pub fn zoom(self, solid: &Solid) -> f32 {
        let (yaw_sin, yaw_cos) = self.yaw.sin_cos();
        let (pitch_sin, pitch_cos) = self.pitch.sin_cos();
        let front = solid.thickness / 2.0;
        let corner = (solid.half.0 - solid.radius, solid.half.1 - solid.radius);
        let mut zoom = 1.0_f32;
        for z in [front, -front - solid.bump] {
            // Around the round corners.
            for step in 0..16 {
                let (sin, cos) = (TAU * step as f32 / 16.0).sin_cos();
                let x = corner.0.copysign(cos) + solid.radius * cos;
                let y = corner.1.copysign(sin) + solid.radius * sin;
                let (x, z) = (x * yaw_cos + z * yaw_sin, z * yaw_cos - x * yaw_sin);
                let (y, z) = (y * pitch_cos + z * pitch_sin, z * pitch_cos - y * pitch_sin);
                let near = EYE / (EYE + front - z);
                zoom = zoom
                    .min(solid.window.0 / (x * near).abs().max(1.0))
                    .min(solid.window.1 / (y * near).abs().max(1.0));
            }
        }
        zoom
    }
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// The phone as it stands in its window before it turns, in millimeters.
pub(crate) struct Solid {
    pub half: (f32, f32),
    pub radius: f32,
    pub thickness: f32,
    /// How far the cameras stand out.
    pub bump: f32,
    /// Half the size of the window.
    pub window: (f32, f32),
}

#[derive(Debug)]
pub(crate) struct Turn {
    /// While the mouse is held, or where it was let go.
    pose: Pose,
    cursor: (f64, f64),
    released: Option<Instant>,
}

impl Turn {
    /// Grabs the phone, which may still swing back from an earlier `turn`.
    pub fn grab(turn: Option<&Self>, cursor: (f64, f64), now: Instant) -> Self {
        let front = Pose {
            yaw: 0.0,
            pitch: 0.0,
        };
        Self {
            pose: turn.and_then(|t| t.pose(now)).unwrap_or(front),
            cursor,
            released: None,
        }
    }

    pub fn is_held(&self) -> bool {
        self.released.is_none()
    }

    /// `short_side` is that of the window, in the same unit as the cursor.
    pub fn drag(&mut self, cursor: (f64, f64), short_side: f64) {
        if !self.is_held() {
            return;
        }
        let per_pixel = f64::from(PER_SHORT_SIDE) / short_side.max(1.0);
        self.pose.yaw += ((cursor.0 - self.cursor.0) * per_pixel) as f32;
        let pitch = self.pose.pitch + ((cursor.1 - self.cursor.1) * per_pixel) as f32;
        self.pose.pitch = pitch.clamp(-MAX_PITCH, MAX_PITCH);
        self.cursor = cursor;
    }

    pub fn release(&mut self, now: Instant) {
        if self.is_held() {
            // The shorter way back to the front.
            self.pose.yaw -= (self.pose.yaw / TAU).round() * TAU;
            self.released = Some(now);
        }
    }

    /// `None` once the phone is back.
    pub fn pose(&self, now: Instant) -> Option<Pose> {
        let Some(released) = self.released else {
            return Some(self.pose);
        };
        let t = SPRING * now.saturating_duration_since(released).as_secs_f32();
        let left = (1.0 + t) * (-t).exp();
        let (yaw, pitch) = (self.pose.yaw * left, self.pose.pitch * left);
        (yaw.abs().max(pitch.abs()) > FLAT).then_some(Pose { yaw, pitch })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_mouse_and_swings_back() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let mut turn = Turn::grab(None, (100.0, 100.0), start);
        assert_eq!(turn.pose(start).unwrap().depth(), 0.0);
        turn.drag((300.0, 50.0), 400.0);
        let held = turn.pose(after(5_000)).unwrap();
        assert!(held.yaw > 1.0 && held.pitch < 0.0);
        turn.release(after(5_000));
        assert_eq!(turn.pose(after(5_000)), Some(held));
        let later = turn.pose(after(5_150)).unwrap();
        assert!(later.yaw < held.yaw && later.yaw > 0.0);
        assert_eq!(turn.pose(after(6_200)), None);
        // The mouse no longer moves it.
        turn.drag((900.0, 50.0), 400.0);
        assert_eq!(turn.pose(after(5_150)), Some(later));
    }

    #[test]
    fn goes_all_the_way_around_and_takes_the_short_way_back() {
        let now = Instant::now();
        let mut turn = Turn::grab(None, (0.0, 0.0), now);
        turn.drag((800.0, 9_000.0), 400.0);
        let pose = turn.pose(now).unwrap();
        assert!(pose.yaw > 1.5 * PI);
        assert_eq!(pose.pitch, MAX_PITCH);
        turn.release(now);
        let yaw = turn.pose(now).unwrap().yaw;
        assert!(yaw < 0.0 && yaw > -PI / 2.0);
    }

    #[test]
    fn always_fits_in_the_window() {
        let solid = |half: (f32, f32)| Solid {
            half,
            radius: 12.0,
            thickness: 7.9,
            bump: 4.1,
            window: (half.0 + 3.0, half.1 + 3.0),
        };
        let pose = |yaw: f32, pitch: f32| Pose { yaw, pitch };
        for solid in [solid((38.8, 80.4)), solid((80.4, 38.8))] {
            assert_eq!(pose(0.0, 0.0).zoom(&solid), 1.0);
            for step in 0..400 {
                let zoom = pose(step as f32 * 0.31, step as f32 * 0.17).zoom(&solid);
                assert!((0.4..=1.0).contains(&zoom), "{zoom}");
            }
        }
        // Lying on its side, a phone tilted both ways reaches over the top.
        let lying = solid((80.4, 38.8));
        assert!(pose(0.7, -0.17).zoom(&lying) < 0.95);
    }

    #[test]
    fn can_be_grabbed_on_its_way_back() {
        let now = Instant::now();
        let mut turn = Turn::grab(None, (0.0, 0.0), now);
        turn.drag((100.0, 0.0), 400.0);
        turn.release(now);
        let later = now + Duration::from_millis(100);
        let again = Turn::grab(Some(&turn), (7.0, 7.0), later);
        assert!(again.is_held());
        assert_eq!(again.pose(later), turn.pose(later));
    }
}
