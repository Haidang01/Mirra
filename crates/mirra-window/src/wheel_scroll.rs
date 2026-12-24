//! Turns the mouse wheel into one finger that stays down and follows the wheel, instead of a
//! separate swipe per notch: those queue up, and a click after them has to wait for all.

use mirra_core::{InputBackend, Point, Result, ScreenSize};
use std::time::{Duration, Instant};

pub(crate) const STEP: Duration = Duration::from_millis(10);
/// How long the finger rests after the last notch. Resting first also stops iOS from adding
/// momentum, so the page stays where the wheel left it.
const REST: Duration = Duration::from_millis(70);
/// iOS takes a shorter movement for a tap.
const SMALLEST_SCROLL: f64 = 12.0;
const FASTEST_STEP: f64 = 60.0;
/// Room for a step, and away from the edges, where iOS has its own gestures.
const MARGIN: f64 = 90.0;

pub(crate) struct WheelScroll {
    start: Point,
    screen: ScreenSize,
    left: Point,
    finger: Option<Point>,
    last_notch: Instant,
}

impl WheelScroll {
    /// `by` is how far the finger moves, in points of the screen as the phone is held upright.
    pub fn new(at: Point, by: Point, screen: ScreenSize, now: Instant) -> Self {
        let inside = |value: f64, size: u32| {
            let margin = MARGIN.min(f64::from(size) / 2.0);
            value.clamp(margin, f64::from(size) - margin)
        };
        Self {
            start: Point::new(inside(at.x, screen.width), inside(at.y, screen.height)),
            screen,
            left: by,
            finger: None,
            last_notch: now,
        }
    }

    pub fn add(&mut self, by: Point, now: Instant) {
        // Turning the wheel back takes effect at once.
        for (left, by) in [(&mut self.left.x, by.x), (&mut self.left.y, by.y)] {
            *left = if *left * by < 0.0 { by } else { *left + by };
        }
        self.last_notch = now;
    }

    /// Moves the finger one step. `false` when the scroll is over; the finger is then up.
    pub async fn step(&mut self, input: &dyn InputBackend, now: Instant) -> Result<bool> {
        let distance = self.left.x.hypot(self.left.y);
        let resting = now.duration_since(self.last_notch) >= REST;
        let Some(finger) = self.finger else {
            if distance >= SMALLEST_SCROLL {
                self.finger = Some(self.start);
                input.touch_down(self.start).await?;
                return Ok(true);
            }
            return Ok(!resting);
        };
        if distance < 0.5 {
            if resting {
                self.lift(input).await?;
            }
            return Ok(!resting);
        }
        let share = ((distance * 0.4).clamp(4.0, FASTEST_STEP) / distance).min(1.0);
        let to = Point::new(
            finger.x + self.left.x * share,
            finger.y + self.left.y * share,
        );
        if !self.is_inside(to) {
            // Out of room: put the finger down again where it started.
            self.lift(input).await?;
            return Ok(true);
        }
        self.move_to(input, to).await?;
        Ok(true)
    }

    /// Ends the scroll now because something else has to be sent.
    pub async fn finish(&mut self, input: &dyn InputBackend) -> Result<()> {
        if self.finger.is_none() && self.left.x.hypot(self.left.y) >= SMALLEST_SCROLL {
            self.finger = Some(self.start);
            input.touch_down(self.start).await?;
        }
        if let Some(finger) = self.finger {
            let inside = |value: f64, size: u32| value.clamp(5.0, f64::from(size) - 5.0);
            let to = Point::new(
                inside(finger.x + self.left.x, self.screen.width),
                inside(finger.y + self.left.y, self.screen.height),
            );
            self.move_to(input, to).await?;
        }
        self.lift(input).await
    }

    /// The whole scroll as one swipe, for phones that only take finished gestures.
    pub fn as_swipe(&self) -> (Point, Point) {
        let inside = |value: f64, size: u32| value.clamp(5.0, f64::from(size) - 5.0);
        let to = Point::new(
            inside(self.start.x + self.left.x, self.screen.width),
            inside(self.start.y + self.left.y, self.screen.height),
        );
        (self.start, to)
    }

    pub async fn lift(&mut self, input: &dyn InputBackend) -> Result<()> {
        match self.finger.take() {
            Some(finger) => input.touch_up(finger).await,
            None => Ok(()),
        }
    }

    async fn move_to(&mut self, input: &dyn InputBackend, to: Point) -> Result<()> {
        if let Some(finger) = self.finger.replace(to) {
            self.left.x -= to.x - finger.x;
            self.left.y -= to.y - finger.y;
        }
        input.touch_move(to).await
    }

    fn is_inside(&self, p: Point) -> bool {
        (5.0..=f64::from(self.screen.width) - 5.0).contains(&p.x)
            && (5.0..=f64::from(self.screen.height) - 5.0).contains(&p.y)
    }
}
