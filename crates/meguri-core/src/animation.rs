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

/// A damped spring from 0 to 1, as hyprutils' `SSpringCurve` and `advanceSpring`
/// (`src/animation/Spring.cpp`) move a value: a mass on a spring with damping,
/// released at 0 toward 1. Its speed does not depend on the animation's `speed`;
/// it settles once it is within [`SPRING_EPSILON`] of 1 and as slow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub stiffness: f64,
    pub damping: f64,
    pub mass: f64,
}

/// hyprutils' `valueEpsilon` and `velocityEpsilon`.
pub const SPRING_EPSILON: f64 = 0.001;
/// A spring that has not settled by then is taken for settled.
const SPRING_LIMIT: Duration = Duration::from_secs(30);

impl Spring {
    /// The value and its velocity (per second) `t` seconds after it was at 0 with
    /// velocity `v0`. This is the closed form `advanceSpring` steps by, so stepping
    /// it frame by frame, as hyprutils does, comes to the same.
    pub fn at(&self, v0: f64, t: f64) -> (f64, f64) {
        if t <= 0.0 {
            return (0.0, v0);
        }
        let mass = self.mass.max(0.0001);
        let stiffness = self.stiffness.max(0.0001);
        let damping = self.damping.max(0.0);
        let x0 = -1.0;
        let omega0 = stiffness.sqrt() / mass.sqrt();
        let gamma = (0.5 * damping) / mass;
        let e = (-gamma * t).exp();
        if gamma < omega0 {
            let ratio = gamma / omega0;
            let omegad = omega0 * ((1.0 - ratio) * (1.0 + ratio)).sqrt();
            let phase = omegad * t;
            let (sin, cos) = phase.sin_cos();
            let s = if phase == 0.0 {
                e * t
            } else {
                e * sin / omegad
            };
            let x = x0 * (e * cos) + (v0 + gamma * x0) * s;
            let v = v0 * (e * cos - gamma * s) - omega0 * (omega0 * s) * x0;
            return (1.0 + x, v);
        }
        if gamma - omega0 <= omega0 * 0.0001 {
            let b = v0 + gamma * x0;
            let s = e * t;
            return (1.0 + e * x0 + b * s, e * v0 - (gamma * s) * b);
        }
        // Scale the roots by gamma to avoid squaring large rates. Use the
        // product of the roots for the slow rate to avoid subtracting nearly
        // equal numbers when damping dominates stiffness.
        let ratio = omega0 / gamma;
        let root = ((1.0 - ratio) * (1.0 + ratio)).sqrt();
        let slow = -omega0 * (ratio / (1.0 + root));
        let delta = 2.0 * root;
        let gap_time = gamma * t * delta;
        let es = (slow * t).exp();
        // The difference of the two exponentials divided by the rate gap.
        // Use exp_m1 when the exponentials are nearly equal and scale by time
        // when the gap is close to zero.
        let difference = -(-gap_time).exp_m1();
        let s = if gap_time == 0.0 {
            es * t
        } else if gap_time < 1.0 {
            es * t * (difference / gap_time)
        } else {
            es * difference / gamma / delta
        };
        let velocity = v0 - slow * x0;
        let ef = es * (-gap_time).exp();
        (
            1.0 + x0 * es + velocity * s,
            x0 * slow * es + velocity * (ef + slow * s),
        )
    }

    /// How long it takes from 0 with velocity `v0` to settle, to the millisecond.
    pub fn settles(&self, v0: f64) -> Duration {
        let limit = SPRING_LIMIT.as_millis() as u64;
        (1..=limit)
            .find(|&ms| {
                let (x, v) = self.at(v0, ms as f64 / 1000.0);
                (1.0 - x).abs() <= SPRING_EPSILON && v.abs() <= SPRING_EPSILON
            })
            .map_or(SPRING_LIMIT, Duration::from_millis)
    }
}

/// How windows animate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Animation {
    /// With a spring, how long it takes to settle from rest.
    pub duration: Duration,
    pub curve: Bezier,
    /// Moves along this spring instead of the curve.
    pub spring: Option<Spring>,
}

impl Default for Animation {
    /// Hyprland's built-in `windowsMove`: 800 ms along `default`.
    fn default() -> Self {
        Self {
            duration: Duration::from_millis(800),
            curve: Bezier::DEFAULT,
            spring: None,
        }
    }
}

impl Animation {
    /// Along `spring`, over the time it takes to settle from rest.
    pub fn spring(spring: Spring) -> Self {
        Self {
            duration: spring.settles(0.0),
            curve: Bezier::DEFAULT,
            spring: Some(spring),
        }
    }

    /// Progress of a value that started at `start` at rest, eased: 0 then, 1 once
    /// the duration has passed. Along a spring, it may go past 1 on the way.
    pub fn progress(&self, start: Instant, now: Instant) -> f64 {
        if self.duration.is_zero() {
            return 1.0;
        }
        let spent = now.saturating_duration_since(start);
        if let Some(spring) = self.spring {
            return if spent >= self.duration {
                1.0
            } else {
                spring.at(0.0, spent.as_secs_f64()).0
            };
        }
        self.curve
            .at(spent.as_secs_f64() / self.duration.as_secs_f64())
    }

    /// The spring it moves along, if it animates at all.
    fn springs(&self) -> Option<Spring> {
        self.spring.filter(|_| !self.duration.is_zero())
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
    /// Along a spring, the velocity it started with (of the way from `from` to
    /// `to`, per second), and how long it then takes to settle; 0 from rest.
    velocity: f64,
    settle: Duration,
}

impl<T: Lerp> Track<T> {
    fn new(from: T, to: T, start: Instant) -> Self {
        Self {
            from,
            to,
            start,
            velocity: 0.0,
            settle: Duration::ZERO,
        }
    }

    /// Its progress at `now`, and its velocity along a spring.
    fn progress(&self, animation: &Animation, now: Instant) -> (f64, f64) {
        match animation.springs() {
            Some(spring) => {
                let spent = now.saturating_duration_since(self.start);
                if spent >= self.lasts(animation) {
                    (1.0, 0.0)
                } else {
                    spring.at(self.velocity, spent.as_secs_f64())
                }
            }
            None => (animation.progress(self.start, now), 0.0),
        }
    }

    /// How long it takes from its start.
    fn lasts(&self, animation: &Animation) -> Duration {
        if self.velocity != 0.0 && animation.springs().is_some() {
            self.settle
        } else {
            animation.duration
        }
    }

    fn at(&self, animation: &Animation, now: Instant) -> T {
        self.from.lerp(self.to, self.progress(animation, now).0)
    }

    /// Heads for `to` from where it is. Along a spring still on its way, it keeps
    /// its velocity, as hyprutils keeps that of a vector (`operator=`: the scale of
    /// the velocity is 1 for a value that is not a number).
    fn retarget(&mut self, animation: &Animation, to: T, now: Instant) -> bool {
        if self.to.same(to) {
            return false;
        }
        self.restart(animation, animation, to, now);
        true
    }

    fn restart(&mut self, old: &Animation, new: &Animation, to: T, now: Instant) {
        let (k, velocity) = self.progress(old, now);
        self.from = self.from.lerp(self.to, k);
        self.to = to;
        self.start = now;
        if let Some(spring) = new.springs().filter(|_| velocity != 0.0) {
            self.velocity = velocity;
            self.settle = spring.settles(velocity);
        } else {
            self.velocity = 0.0;
            self.settle = Duration::ZERO;
        }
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
            origin: Track::new(from.origin, to.origin, now),
            size: Track::new(from.size, to.size, now),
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

    /// Continue from the frame shown at `now` using a new animation.
    pub fn retime(&mut self, old: &Animation, new: &Animation, now: Instant) {
        self.origin.restart(old, new, self.origin.to, now);
        self.size.restart(old, new, self.size.to, now);
    }

    /// When the last value reaches its goal.
    pub fn ends_at(&self, animation: &Animation) -> Instant {
        (self.origin.start + self.origin.lasts(animation))
            .max(self.size.start + self.size.lasts(animation))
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

    const EASY: Spring = Spring {
        stiffness: 238.1191,
        damping: 24.21279333,
        mass: 1.0,
    };

    /// hyprutils' `advanceSpring` as it is written, one step of `dt` from `value` at
    /// `velocity`.
    fn step(s: &Spring, value: f64, velocity: f64, dt: f64) -> (f64, f64) {
        let (mass, stiffness, damping) = (s.mass, s.stiffness, s.damping);
        let displacement = value - 1.0;
        let omega0 = (stiffness / mass).sqrt();
        let gamma = damping / (2.0 * mass);
        if gamma < omega0 {
            let omegad = (omega0 * omega0 - gamma * gamma).sqrt();
            let e = (-gamma * dt).exp();
            let (sin, cos) = ((omegad * dt).sin(), (omegad * dt).cos());
            let nd = e * (displacement * cos + (velocity + gamma * displacement) / omegad * sin);
            let nv = e
                * (velocity * cos
                    - (gamma * velocity + omega0 * omega0 * displacement) / omegad * sin);
            return (1.0 + nd, nv);
        }
        if (gamma - omega0).abs() <= omega0.max(1.0) * 0.0001 {
            let e = (-gamma * dt).exp();
            let b = velocity + gamma * displacement;
            return (
                1.0 + e * (displacement + b * dt),
                e * (velocity - gamma * b * dt),
            );
        }
        let root = (gamma * gamma - omega0 * omega0).sqrt();
        let (r1, r2) = (-gamma + root, -gamma - root);
        let a = (velocity - r2 * displacement) / (r1 - r2);
        let b = displacement - a;
        let (e1, e2) = ((r1 * dt).exp(), (r2 * dt).exp());
        (1.0 + a * e1 + b * e2, a * r1 * e1 + b * r2 * e2)
    }

    #[test]
    fn a_spring_stepped_frame_by_frame_comes_where_its_closed_form_has_it() {
        for spring in [
            EASY,
            Spring {
                stiffness: 100.0,
                damping: 10.0,
                mass: 1.0,
            },
            Spring {
                stiffness: 100.0,
                damping: 40.0,
                mass: 1.0,
            },
            // Critically damped: 2 sqrt(100).
            Spring {
                stiffness: 100.0,
                damping: 20.0,
                mass: 1.0,
            },
        ] {
            let (mut x, mut v) = (0.0, 0.0);
            let dt = 1.0 / 144.0;
            for i in 1..=144 {
                (x, v) = step(&spring, x, v, dt);
                let (cx, cv) = spring.at(0.0, i as f64 * dt);
                assert!(
                    (x - cx).abs() < 1e-9 && (v - cv).abs() < 1e-6,
                    "{spring:?} at {i}"
                );
            }
        }
    }

    #[test]
    fn a_spring_lasts_until_it_settles_and_may_overshoot() {
        let a = Animation::spring(EASY);
        assert_eq!(a.duration, EASY.settles(0.0));
        let (x, v) = EASY.at(0.0, a.duration.as_secs_f64());
        assert!((1.0 - x).abs() <= SPRING_EPSILON && v.abs() <= SPRING_EPSILON);
        let (x, v) = EASY.at(0.0, a.duration.as_secs_f64() - 0.001);
        assert!((1.0 - x).abs() > SPRING_EPSILON || v.abs() > SPRING_EPSILON);
        // Underdamped (damping 24 < 2 sqrt(238)): past 1 on the way.
        let t0 = Instant::now();
        let most = (0..a.duration.as_millis() as u64)
            .map(|t| a.progress(t0, ms(t0, t)))
            .fold(0.0, f64::max);
        assert!(most > 1.0);
        assert_eq!(a.progress(t0, t0 + a.duration), 1.0);
    }

    #[test]
    fn springs_with_extreme_finite_parameters_produce_finite_samples() {
        let heavily_damped = Spring {
            stiffness: 250.0,
            damping: 1e200,
            mass: 1.0,
        };
        let (x, v) = heavily_damped.at(0.0, 0.016);
        assert_eq!(x, 0.0);
        assert!((v / 2.5e-198 - 1.0).abs() < 1e-12);

        for spring in [
            heavily_damped,
            Spring {
                stiffness: f64::MAX,
                damping: 1.0,
                mass: 0.75,
            },
            Spring {
                stiffness: f64::MAX,
                damping: 2.0 * f64::MAX.sqrt(),
                mass: 1.0,
            },
        ] {
            for t in [1e-155, 0.016, 1.0] {
                let (x, v) = spring.at(1.0, t);
                assert!(x.is_finite() && v.is_finite(), "{spring:?} at {t}");
            }
        }

        let slow = Spring {
            stiffness: 1.0,
            damping: 4e155,
            mass: 1e308,
        };
        let (x, v) = slow.at(1e156, 0.016);
        assert!((x / 1.6e154 - 1.0).abs() < 1e-12);
        assert!((v / 1e156 - 1.0).abs() < 1e-12);
    }

    #[test]
    fn a_motion_along_a_spring_keeps_its_velocity_for_a_new_goal() {
        let a = Animation::spring(EASY);
        let t0 = Instant::now();
        let from = Rect::new(0.0, 0.0, 400.0, 300.0);
        let to = Rect::new(800.0, 0.0, 400.0, 300.0);
        let mut m = Motion::new(from, to, t0);
        assert_eq!(m.ends_at(&a), t0 + a.duration);
        let mid = ms(t0, 100);
        let here = m.at(&a, mid);
        let (_, v) = EASY.at(0.0, 0.1);
        assert!(m.retarget(&a, Rect::new(1600.0, 0.0, 400.0, 300.0), mid));
        assert_eq!(m.at(&a, mid), here);
        // It goes on with the velocity it had, of the new way.
        let next = m.at(&a, ms(t0, 101)).origin.x;
        let (k, _) = EASY.at(v, 0.001);
        assert!((next - (here.origin.x + (1600.0 - here.origin.x) * k)).abs() < 1e-9);
        assert_eq!(m.ends_at(&a), mid + EASY.settles(v));
        assert_eq!(m.at(&a, mid + EASY.settles(v)).origin.x, 1600.0);
        // The size did not change: it keeps its own way, from rest.
        assert_eq!(m.at(&a, mid).size, from.size);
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
