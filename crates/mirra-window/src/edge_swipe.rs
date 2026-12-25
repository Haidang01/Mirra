//! Swipes from the edges of the phone: back, Home, Notification Center.
//!
//! iOS only takes them when the finger comes down right at the edge. That is a few pixels wide in
//! the window, so a press near an edge, or on the frame next to it, waits until the mouse shows
//! where it is going. All points are in iOS points of the picture as the user sees it.

use mirra_core::Point;
use std::time::{Duration, Instant};

/// A press that stays still this long is a normal touch, so holding things near an edge works.
pub(crate) const HOLD: Duration = Duration::from_millis(250);
/// Time the finger takes for the part that the mouse did not do.
pub(crate) const FINISH_MS: u64 = 70;
const REACH: f64 = 24.0;
/// Shortest swipe that is finished for the user.
const SHORTEST: f64 = 30.0;
/// The user stopped before letting go: a swipe up then means the app switcher.
const STOPPED: Duration = Duration::from_millis(120);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Move {
    /// Not clear yet.
    Wait,
    /// The finger comes down at `from` and goes to `to`.
    Begin {
        from: Point,
        to: Point,
    },
    Continue(Point),
    /// A normal touch, or a drag of the window when the press was on the frame.
    NotASwipe,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Release {
    /// The mouse never moved.
    Tap,
    Lift(Point),
    /// Swipe on from `from` to `to`, then lift.
    Finish {
        from: Point,
        to: Point,
    },
}

pub(crate) struct EdgePress {
    /// Window pixel of the click.
    pub clicked_at: (f64, f64),
    start: Point,
    size: (f64, f64),
    reach: f64,
    slop: f64,
    began: Instant,
    edge: Option<Edge>,
    furthest: f64,
    last_move: Instant,
}

impl EdgePress {
    /// `None` when the press is not near an edge. `per_pixel` is how many points one pixel of the
    /// window covers: in a small window the reach has to be wider.
    pub fn new(
        clicked_at: (f64, f64),
        start: Point,
        size: (f64, f64),
        per_pixel: f64,
        now: Instant,
    ) -> Option<Self> {
        let press = Self {
            clicked_at,
            start,
            size,
            reach: REACH.max(10.0 * per_pixel),
            slop: 3.0 * per_pixel,
            began: now,
            edge: None,
            furthest: 0.0,
            last_move: now,
        };
        // The frame above the screen is the handle to move the window.
        let is_handle = start.y < 0.0;
        (!is_handle && press.near_edges().next().is_some()).then_some(press)
    }

    pub fn is_on_frame(&self) -> bool {
        let (w, h) = self.size;
        !(0.0..=w).contains(&self.start.x) || !(0.0..=h).contains(&self.start.y)
    }

    pub fn is_swiping(&self) -> bool {
        self.edge.is_some()
    }

    pub fn is_held(&self, now: Instant) -> bool {
        self.edge.is_none() && now.duration_since(self.began) >= HOLD
    }

    pub fn moved(&mut self, to: Point, now: Instant) -> Move {
        if let Some(edge) = self.edge {
            self.last_move = now;
            self.furthest = self.furthest.max(self.depth(edge, to));
            return Move::Continue(self.inside(to));
        }
        let (dx, dy) = (to.x - self.start.x, to.y - self.start.y);
        if dx.hypot(dy) < self.slop {
            return Move::Wait;
        }
        let along = |edge| match edge {
            Edge::Left | Edge::Right => dy.abs(),
            Edge::Top | Edge::Bottom => dx.abs(),
        };
        let Some(edge) = self
            .near_edges()
            .find(|edge| self.depth(*edge, to) > along(*edge))
        else {
            return Move::NotASwipe;
        };
        self.edge = Some(edge);
        self.last_move = now;
        self.furthest = self.depth(edge, to);
        let (w, h) = self.size;
        let mut from = self.inside(self.start);
        match edge {
            Edge::Left => from.x = 1.0,
            Edge::Right => from.x = w - 1.0,
            Edge::Top => from.y = 1.0,
            Edge::Bottom => from.y = h - 1.0,
        }
        Move::Begin {
            from,
            to: self.inside(to),
        }
    }

    pub fn released(&self, at: Point, now: Instant) -> Release {
        let Some(edge) = self.edge else {
            return Release::Tap;
        };
        let depth = self.depth(edge, at);
        let from = self.inside(at);
        let turned_back = depth < self.furthest * 0.8;
        let stopped = now.duration_since(self.last_move) >= STOPPED;
        if depth < SHORTEST || turned_back || stopped {
            return Release::Lift(from);
        }
        let (w, h) = self.size;
        let mut to = from;
        match edge {
            Edge::Left => to.x = to.x.max(w * 0.65),
            Edge::Right => to.x = to.x.min(w * 0.35),
            Edge::Bottom => to.y = to.y.min(h * 0.5),
            Edge::Top => {}
        }
        if to == from {
            Release::Lift(from)
        } else {
            Release::Finish { from, to }
        }
    }

    fn near_edges(&self) -> impl Iterator<Item = Edge> + '_ {
        let (w, h) = self.size;
        [
            (Edge::Left, self.start.x),
            (Edge::Right, w - self.start.x),
            (Edge::Bottom, h - self.start.y),
            (Edge::Top, self.start.y),
        ]
        .into_iter()
        .filter(|(_, distance)| *distance <= self.reach)
        .map(|(edge, _)| edge)
    }

    /// How far `to` is into the screen, seen from where the press began.
    fn depth(&self, edge: Edge, to: Point) -> f64 {
        match edge {
            Edge::Left => to.x - self.start.x,
            Edge::Right => self.start.x - to.x,
            Edge::Top => to.y - self.start.y,
            Edge::Bottom => self.start.y - to.y,
        }
    }

    fn inside(&self, p: Point) -> Point {
        Point::new(
            p.x.clamp(1.0, self.size.0 - 1.0),
            p.y.clamp(1.0, self.size.1 - 1.0),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (f64, f64) = (430.0, 932.0);

    fn press(x: f64, y: f64) -> Option<EdgePress> {
        EdgePress::new((x, y), Point::new(x, y), SIZE, 1.0, Instant::now())
    }

    fn after(ms: u64) -> Instant {
        Instant::now() + Duration::from_millis(ms)
    }

    #[test]
    fn a_press_near_an_edge_starts_right_at_it() {
        for (start, to, from) in [
            ((15.0, 400.0), (40.0, 405.0), (1.0, 400.0)),
            ((420.0, 400.0), (390.0, 405.0), (429.0, 400.0)),
            ((200.0, 915.0), (205.0, 880.0), (200.0, 931.0)),
            ((200.0, 10.0), (200.0, 60.0), (200.0, 1.0)),
            // On the frame next to the screen.
            ((-8.0, 400.0), (20.0, 400.0), (1.0, 400.0)),
            ((200.0, 940.0), (200.0, 900.0), (200.0, 931.0)),
        ] {
            let mut press = press(start.0, start.1).unwrap();
            assert_eq!(
                press.moved(Point::new(to.0, to.1), Instant::now()),
                Move::Begin {
                    from: Point::new(from.0, from.1),
                    to: Point::new(to.0, to.1)
                }
            );
        }
    }

    #[test]
    fn other_presses_stay_normal() {
        assert!(press(200.0, 400.0).is_none());
        // The frame above the screen moves the window.
        assert!(press(200.0, -8.0).is_none());
        // Scrolling along the edge.
        let mut along = press(10.0, 400.0).unwrap();
        assert_eq!(
            along.moved(Point::new(14.0, 440.0), Instant::now()),
            Move::NotASwipe
        );
        // A key at the edge of the keyboard: small shakes do not matter.
        let mut key = press(15.0, 700.0).unwrap();
        assert_eq!(
            key.moved(Point::new(16.0, 701.0), Instant::now()),
            Move::Wait
        );
        assert_eq!(
            key.released(Point::new(16.0, 701.0), Instant::now()),
            Release::Tap
        );
        assert!(!key.is_held(Instant::now()));
        assert!(key.is_held(after(300)));
    }

    #[test]
    fn a_corner_goes_by_the_direction() {
        let mut up = press(12.0, 920.0).unwrap();
        assert!(
            matches!(up.moved(Point::new(14.0, 880.0), Instant::now()), Move::Begin { from, .. } if from.y == 931.0)
        );
        let mut right = press(12.0, 920.0).unwrap();
        assert!(
            matches!(right.moved(Point::new(50.0, 918.0), Instant::now()), Move::Begin { from, .. } if from.x == 1.0)
        );
    }

    #[test]
    fn a_short_swipe_is_finished_unless_the_user_stops_or_turns_back() {
        let swipe = |points: &[(f64, f64)]| {
            let mut press = press(10.0, 400.0).unwrap();
            for (x, y) in points {
                press.moved(Point::new(*x, *y), Instant::now());
            }
            press
        };
        let at = Point::new(80.0, 400.0);
        assert_eq!(
            swipe(&[(40.0, 400.0), (80.0, 400.0)]).released(at, Instant::now()),
            Release::Finish {
                from: at,
                to: Point::new(430.0 * 0.65, 400.0)
            }
        );
        assert_eq!(
            swipe(&[(40.0, 400.0), (80.0, 400.0)]).released(at, after(300)),
            Release::Lift(at)
        );
        assert_eq!(
            swipe(&[(200.0, 400.0), (80.0, 400.0)]).released(at, Instant::now()),
            Release::Lift(at)
        );
    }
}
