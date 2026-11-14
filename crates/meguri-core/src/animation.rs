//! Animated window frames, as Hyprland animates `windowsMove`: the origin and the
//! size are two values, each eased from where it was to its goal along a cubic
//! bezier over a fixed duration. A new goal starts that value over from where it is
//! now, with the full duration; the same goal again changes nothing
//! (`hyprutils` `CGenericAnimatedVariable::operator=`).
//!
//! The defaults are Hyprland's built-in ones: speed 8 on the `global` node, which
//! `windowsMove` inherits (`AnimationTree.cpp`), so 800 ms, along the curve
//! `default`, (0, 0.75) (0.15, 1) (hyprutils `DEFAULTBEZIERPOINTS`,
//! `src/animation/AnimationManager.cpp`).
//!
//! Nothing here touches a window: the platform layer shows each frame.

use crate::geometry::{Point, Rect, Size};
use std::time::{Duration, Instant};

/// A cubic bezier from (0, 0) to (1, 1) with two control points, as an easing
/// curve: progress in time (x) to progress in value (y).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bezier {
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
}

impl Bezier {
    /// Hyprland's `default` curve.
    pub const DEFAULT: Bezier = Bezier::new(0.0, 0.75, 0.15, 1.0);

    /// The control points' x must lie in 0..=1, so that the curve is a function of
    /// time; they are clamped there.
    pub const fn new(x1: f64, y1: f64, x2: f64, y2: f64) -> Self {
        Self {
            x1: x1.clamp(0.0, 1.0),
            y1,
            x2: x2.clamp(0.0, 1.0),
            y2,
        }
    }

    /// The value at time `x` (0 at the start, 1 at the end; clamped).
    pub fn at(&self, x: f64) -> f64 {
        if x.is_nan() || x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }
        cubic(self.y1, self.y2, self.solve(x))
    }

    /// The curve parameter whose x is `x`. Hyprland looks it up in 255 baked points;
    /// this solves it (Newton, then bisection), which agrees within their spacing.
    fn solve(&self, x: f64) -> f64 {
        const EPSILON: f64 = 1e-7;
        let mut t = x;
        for _ in 0..8 {
            let error = cubic(self.x1, self.x2, t) - x;
            if error.abs() < EPSILON {
                return t.clamp(0.0, 1.0);
            }
            let slope = slope(self.x1, self.x2, t);
            if slope.abs() < 1e-6 {
                break;
            }
            t -= error / slope;
        }
        // x(t) rises monotonically on 0..=1 since the control points' x lie there.
        let (mut lo, mut hi) = (0.0, 1.0);
        t = x;
        for _ in 0..64 {
            if cubic(self.x1, self.x2, t) < x {
                lo = t;
            } else {
                hi = t;
            }
            if hi - lo < EPSILON {
                break;
            }
            t = (lo + hi) / 2.0;
        }
        t
    }
}

/// One coordinate of the curve at `t`, with end points 0 and 1.
fn cubic(p1: f64, p2: f64, t: f64) -> f64 {
    let u = 1.0 - t;
    3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t
}

fn slope(p1: f64, p2: f64, t: f64) -> f64 {
    let u = 1.0 - t;
    3.0 * u * u * p1 + 6.0 * u * t * (p2 - p1) + 3.0 * t * t * (1.0 - p2)
}

/// How windows animate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Animation {
    pub duration: Duration,
    pub curve: Bezier,
}

impl Default for Animation {
    /// Hyprland's built-in `windowsMove`: 800 ms along `default`.
    fn default() -> Self {
        Self {
            duration: Duration::from_millis(800),
            curve: Bezier::DEFAULT,
        }
    }
}

impl Animation {
    /// Progress of a value that started at `start`, eased: 0 then, 1 once the
    /// duration has passed.
    pub fn progress(&self, start: Instant, now: Instant) -> f64 {
        if self.duration.is_zero() {
            return 1.0;
        }
        let spent = now.saturating_duration_since(start).as_secs_f64();
        self.curve.at(spent / self.duration.as_secs_f64())
    }
}

/// Values a [`Track`] can ease between.
trait Lerp: Copy {
    fn lerp(self, to: Self, k: f64) -> Self;
    fn same(self, other: Self) -> bool;
}

/// Goals closer than this count as the same goal.
const SAME_GOAL: f64 = 0.01;

impl Lerp for Point {
    fn lerp(self, to: Self, k: f64) -> Self {
        Point {
            x: self.x + (to.x - self.x) * k,
            y: self.y + (to.y - self.y) * k,
        }
    }

    fn same(self, other: Self) -> bool {
        (self.x - other.x).abs() <= SAME_GOAL && (self.y - other.y).abs() <= SAME_GOAL
    }
}

impl Lerp for Size {
    fn lerp(self, to: Self, k: f64) -> Self {
        Size {
            width: self.width + (to.width - self.width) * k,
            height: self.height + (to.height - self.height) * k,
        }
    }

    fn same(self, other: Self) -> bool {
        (self.width - other.width).abs() <= SAME_GOAL
            && (self.height - other.height).abs() <= SAME_GOAL
    }
}

/// One value on its way from `from` to `to`, since `start`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Track<T> {
    from: T,
    to: T,
    start: Instant,
}

impl<T: Lerp> Track<T> {
    fn at(&self, animation: &Animation, now: Instant) -> T {
        self.from.lerp(self.to, animation.progress(self.start, now))
    }

    fn retarget(&mut self, animation: &Animation, to: T, now: Instant) -> bool {
        if self.to.same(to) {
            return false;
        }
        self.from = self.at(animation, now);
        self.to = to;
        self.start = now;
        true
    }
}

/// A window's frame on its way to a target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    origin: Track<Point>,
    size: Track<Size>,
}

impl Motion {
    pub fn new(from: Rect, to: Rect, now: Instant) -> Self {
        Self {
            origin: Track {
                from: from.origin,
                to: to.origin,
                start: now,
            },
            size: Track {
                from: from.size,
                to: to.size,
                start: now,
            },
        }
    }

    /// The frame to show at `now`.
    pub fn at(&self, animation: &Animation, now: Instant) -> Rect {
        Rect {
            origin: self.origin.at(animation, now),
            size: self.size.at(animation, now),
        }
    }

    /// Where it is going.
    pub fn target(&self) -> Rect {
        Rect {
            origin: self.origin.to,
            size: self.size.to,
        }
    }

    /// Heads for `to` from where it is at `now`. The origin and the size start over
    /// only if their own goal changed. Returns whether either did.
    pub fn retarget(&mut self, animation: &Animation, to: Rect, now: Instant) -> bool {
        let origin = self.origin.retarget(animation, to.origin, now);
        let size = self.size.retarget(animation, to.size, now);
        origin || size
    }

    /// When the last value reaches its goal.
    pub fn ends_at(&self, animation: &Animation) -> Instant {
        self.origin.start.max(self.size.start) + animation.duration
    }

    pub fn done(&self, animation: &Animation, now: Instant) -> bool {
        now >= self.ends_at(animation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn the_default_curve_is_hyprlands() {
        let c = Bezier::DEFAULT;
        assert_eq!(
            (c.at(-1.0), c.at(0.0), c.at(1.0), c.at(2.0)),
            (0.0, 0.0, 1.0, 1.0)
        );
        // At t = 0.5 the curve is at x = 0.18125, y = 0.78125.
        assert!((c.at(0.18125) - 0.78125).abs() < 1e-6);
        let mut last = 0.0;
        for i in 1..=1000 {
            let y = c.at(i as f64 / 1000.0);
            assert!(y >= last, "rises at {i}");
            last = y;
        }
        // Hyprland's baked lookup at x = 0.5, from its 255 points: within 1e-3.
        let baked = {
            let points: Vec<(f64, f64)> = (1..=255)
                .map(|i| {
                    let t = i as f64 / 255.0;
                    (cubic(0.0, 0.15, t), cubic(0.75, 1.0, t))
                })
                .collect();
            let j = points.iter().position(|p| p.0 >= 0.5).unwrap();
            let (a, b) = (points[j - 1], points[j]);
            a.1 + (b.1 - a.1) * (0.5 - a.0) / (b.0 - a.0)
        };
        assert!((c.at(0.5) - baked).abs() < 1e-3);
    }

    #[test]
    fn a_linear_curve_is_the_identity() {
        let c = Bezier::new(0.25, 0.25, 0.75, 0.75);
        for i in 0..=20 {
            let x = i as f64 / 20.0;
            assert!((c.at(x) - x).abs() < 1e-6, "{x}");
        }
    }

    #[test]
    fn the_defaults_are_800_ms_along_the_default_curve() {
        let a = Animation::default();
        assert_eq!(a.duration, Duration::from_millis(800));
        assert_eq!(a.curve, Bezier::DEFAULT);
    }

    #[test]
    fn a_motion_eases_from_its_start_to_its_target() {
        let a = Animation::default();
        let t0 = Instant::now();
        let from = Rect::new(0.0, 0.0, 400.0, 300.0);
        let to = Rect::new(800.0, 100.0, 200.0, 300.0);
        let m = Motion::new(from, to, t0);
        assert_eq!(m.at(&a, t0), from);
        assert_eq!(m.at(&a, ms(t0, 800)), to);
        assert!(m.done(&a, ms(t0, 800)) && !m.done(&a, ms(t0, 799)));
        let mid = m.at(&a, ms(t0, 400));
        let k = a.curve.at(0.5);
        assert!((mid.origin.x - 800.0 * k).abs() < 1e-9);
        assert!((mid.size.width - (400.0 - 200.0 * k)).abs() < 1e-9);
        assert_eq!(mid.size.height, 300.0);
        assert_eq!(m.target(), to);
    }

    #[test]
    fn a_new_goal_starts_over_from_where_it_is_and_the_same_goal_changes_nothing() {
        let a = Animation::default();
        let t0 = Instant::now();
        let from = Rect::new(0.0, 0.0, 400.0, 300.0);
        let to = Rect::new(800.0, 0.0, 400.0, 300.0);
        let mut m = Motion::new(from, to, t0);
        assert!(!m.retarget(&a, to, ms(t0, 300)));
        assert_eq!(m.ends_at(&a), ms(t0, 800));
        let here = m.at(&a, ms(t0, 300));
        let next = Rect::new(800.0, 0.0, 200.0, 300.0);
        // Only the size changed: it starts over; the origin keeps its own timeline.
        assert!(m.retarget(&a, next, ms(t0, 300)));
        assert_eq!(m.at(&a, ms(t0, 300)), here);
        assert_eq!(m.ends_at(&a), ms(t0, 1100));
        assert_eq!(m.at(&a, ms(t0, 800)).origin, next.origin);
        assert!(m.at(&a, ms(t0, 800)).size.width > 200.0);
        assert_eq!(m.at(&a, ms(t0, 1100)), next);
    }

    #[test]
    fn a_zero_duration_jumps_to_the_target() {
        let a = Animation {
            duration: Duration::ZERO,
            ..Animation::default()
        };
        let t0 = Instant::now();
        let to = Rect::new(10.0, 10.0, 10.0, 10.0);
        let m = Motion::new(Rect::new(0.0, 0.0, 5.0, 5.0), to, t0);
        assert_eq!(m.at(&a, t0), to);
        assert!(m.done(&a, t0));
    }
}
