//! A new goal restarts from the current value with the full duration; the same goal
//! changes nothing (hyprutils `CGenericAnimatedVariable::operator=`).

use crate::geometry::{Point, Rect, Size};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bezier {
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
}

impl Bezier {
    pub const DEFAULT: Bezier = Bezier::new(0.0, 0.75, 0.15, 1.0);

    /// x is clamped to 0..=1 so the curve stays a function of time.
    pub const fn new(x1: f64, y1: f64, x2: f64, y2: f64) -> Self {
        Self {
            x1: x1.clamp(0.0, 1.0),
            y1,
            x2: x2.clamp(0.0, 1.0),
            y2,
        }
    }

    pub fn at(&self, x: f64) -> f64 {
        if x.is_nan() || x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }
        cubic(self.y1, self.y2, self.solve(x))
    }

    /// Hyprland looks this up in 255 baked points; solving (Newton, then bisection)
    /// agrees within their spacing.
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

fn cubic(p1: f64, p2: f64, t: f64) -> f64 {
    let u = 1.0 - t;
    3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t
}

fn slope(p1: f64, p2: f64, t: f64) -> f64 {
    let u = 1.0 - t;
    3.0 * u * u * p1 + 6.0 * u * t * (p2 - p1) + 3.0 * t * t * (1.0 - p2)
}

/// hyprutils' `SSpringCurve`: its speed does not depend on the animation's `speed`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub stiffness: f64,
    pub damping: f64,
    pub mass: f64,
}

pub const SPRING_EPSILON: f64 = 0.001;
const SPRING_LIMIT: Duration = Duration::from_secs(30);

impl Spring {
    /// The closed form `advanceSpring` steps by, so it matches hyprutils stepping
    /// frame by frame.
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Animation {
    /// With a spring, how long it takes to settle from rest.
    pub duration: Duration,
    pub curve: Bezier,
    pub spring: Option<Spring>,
}

impl Default for Animation {
    fn default() -> Self {
        Self {
            duration: Duration::from_millis(800),
            curve: Bezier::DEFAULT,
            spring: None,
        }
    }
}

impl Animation {
    pub fn spring(spring: Spring) -> Self {
        Self {
            duration: spring.settles(0.0),
            curve: Bezier::DEFAULT,
            spring: Some(spring),
        }
    }

    /// Along a spring, it may go past 1 on the way.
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

    fn springs(&self) -> Option<Spring> {
        self.spring.filter(|_| !self.duration.is_zero())
    }
}

trait Lerp: Copy {
    fn lerp(self, to: Self, k: f64) -> Self;
    fn same(self, other: Self) -> bool;
}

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

    /// Along a spring still on its way, it keeps its velocity, as hyprutils does for a
    /// vector (`operator=`: the scale of the velocity is 1 for a value that is not a number).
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

    pub fn at(&self, animation: &Animation, now: Instant) -> Rect {
        Rect {
            origin: self.origin.at(animation, now),
            size: self.size.at(animation, now),
        }
    }

    pub fn target(&self) -> Rect {
        Rect {
            origin: self.origin.to,
            size: self.size.to,
        }
    }

    pub fn retarget(&mut self, animation: &Animation, to: Rect, now: Instant) -> bool {
        let origin = self.origin.retarget(animation, to.origin, now);
        let size = self.size.retarget(animation, to.size, now);
        origin || size
    }

    pub fn retime(&mut self, old: &Animation, new: &Animation, now: Instant) {
        self.origin.restart(old, new, self.origin.to, now);
        self.size.restart(old, new, self.size.to, now);
    }

    pub fn ends_at(&self, animation: &Animation) -> Instant {
        (self.origin.start + self.origin.lasts(animation))
            .max(self.size.start + self.size.lasts(animation))
    }

    pub fn done(&self, animation: &Animation, now: Instant) -> bool {
        now >= self.ends_at(animation)
    }
}

/// The camera of a scrolling workspace by default: critically damped (ratio 1),
/// as Niri's.
pub const DEFAULT_CAMERA_SPRING: Spring = Spring {
    stiffness: 800.0,
    damping: 56.568_542_494_923_804, // 2 * sqrt(800)
    mass: 1.0,
};

/// Closer than this to its goal, a camera's velocity is not divided by the distance:
/// the spring starts from where it is as from its goal, pushed by the velocity alone.
const CAMERA_NEAR: f64 = 0.5;
/// Slower than this (points per second), a camera close to its goal just lands there.
const CAMERA_STILL: f64 = 1.0;
/// At rest once its spring holds no more energy than this far from its goal holds
/// still: a damped spring only loses energy, so it never gets farther again.
const CAMERA_REST: f64 = 0.1;

/// One scalar camera on a spring, in points and points per second, so that a new
/// goal keeps the velocity it moves at whatever the distance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraSpring {
    from: f64,
    to: f64,
    /// The velocity per second as a share of `to - from` (`Spring::at` moves from 0
    /// to 1), not clamped: a fast start near the goal is a large share.
    v0_norm: f64,
    /// Near its goal, the velocity it was pushed with, in points per second.
    impulse: f64,
    start: Instant,
    settle: Duration,
    spring: Spring,
}

impl CameraSpring {
    pub fn start(from: f64, to: f64, v_phys: f64, spring: Spring, now: Instant) -> Self {
        let mut camera = Self {
            from,
            to,
            v0_norm: 0.0,
            impulse: 0.0,
            start: now,
            settle: Duration::ZERO,
            spring,
        };
        // What is not a number settles at once on what is, never on NaN.
        if !(from.is_finite() && to.is_finite() && v_phys.is_finite()) {
            let at = [to, from]
                .into_iter()
                .find(|x| x.is_finite())
                .unwrap_or(0.0);
            camera.from = at;
            camera.to = at;
            return camera;
        }
        let distance = to - from;
        if distance.abs() >= CAMERA_NEAR {
            camera.v0_norm = v_phys / distance;
        } else if v_phys.abs() > CAMERA_STILL {
            camera.impulse = v_phys;
        } else {
            return camera;
        }
        camera.settle = camera.settles();
        camera
    }

    /// The camera and its velocity in points per second; at its goal and still once settled.
    pub fn sample(&self, now: Instant) -> (f64, f64) {
        let spent = now.saturating_duration_since(self.start);
        if spent >= self.settle {
            return (self.to, 0.0);
        }
        self.at(spent.as_secs_f64())
    }

    /// From where it is and as fast as it moves now, so a new goal shows no step in
    /// either.
    pub fn retarget(&mut self, new_to: f64, now: Instant) {
        let (x, v) = self.sample(now);
        *self = Self::start(x, new_to, v, self.spring, now);
    }

    pub fn done(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= self.settle
    }

    pub fn ends_at(&self) -> Instant {
        self.start + self.settle
    }

    pub fn target(&self) -> f64 {
        self.to
    }

    pub fn from(&self) -> f64 {
        self.from
    }

    pub fn spring(&self) -> Spring {
        self.spring
    }

    fn at(&self, t: f64) -> (f64, f64) {
        if self.impulse != 0.0 {
            // The spring is linear in its start: the way from `from` at rest, plus
            // the response to the push alone (`t e^(-gamma t)` times it when
            // critically damped).
            let (k, vk) = self.spring.at(0.0, t);
            let (k1, vk1) = self.spring.at(1.0, t);
            let distance = self.to - self.from;
            return (
                self.from + distance * k + self.impulse * (k1 - k),
                distance * vk + self.impulse * (vk1 - vk),
            );
        }
        let distance = self.to - self.from;
        let (k, vk) = self.spring.at(self.v0_norm, t);
        (self.from + distance * k, distance * vk)
    }

    /// The first millisecond its energy is down to that of resting [`CAMERA_REST`]
    /// away: found by halving, as the energy of a damped spring never grows. Measured
    /// in points, so a fast start of a short way does not count as settled while it
    /// still swings far.
    fn settles(&self) -> Duration {
        let mass = self.spring.mass.max(0.0001);
        let stiffness = self.spring.stiffness.max(0.0001);
        let rest = stiffness * CAMERA_REST * CAMERA_REST;
        let calm = |ms: u64| {
            let (x, v) = self.at(ms as f64 / 1000.0);
            let off = x - self.to;
            stiffness * off * off + mass * v * v <= rest
        };
        let limit = SPRING_LIMIT.as_millis() as u64;
        if !calm(limit) {
            return SPRING_LIMIT;
        }
        let (mut lo, mut hi) = (0, limit);
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if calm(mid) {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        Duration::from_millis(hi)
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
        let next = m.at(&a, ms(t0, 101)).origin.x;
        let (k, _) = EASY.at(v, 0.001);
        assert!((next - (here.origin.x + (1600.0 - here.origin.x) * k)).abs() < 1e-9);
        assert_eq!(m.ends_at(&a), mid + EASY.settles(v));
        assert_eq!(m.at(&a, mid + EASY.settles(v)).origin.x, 1600.0);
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
    fn camera_derivative_matches(c: &CameraSpring, t0: Instant, at_ms: f64) {
        let t = t0 + Duration::from_secs_f64(at_ms / 1000.0);
        let dt = Duration::from_micros(10);
        let (_, v) = c.sample(t);
        let (x0, _) = c.sample(t - dt);
        let (x1, _) = c.sample(t + dt);
        let numeric = (x1 - x0) / (2.0 * dt.as_secs_f64());
        assert!(
            (numeric - v).abs() <= 1e-3 * v.abs().max(100.0),
            "at {at_ms} ms: {numeric} vs {v}"
        );
    }

    #[test]
    fn the_default_camera_spring_is_critically_damped() {
        let s = DEFAULT_CAMERA_SPRING;
        assert!((s.damping - 2.0 * (s.stiffness * s.mass).sqrt()).abs() < 1e-9);
    }

    #[test]
    fn a_camera_starts_with_the_velocity_it_is_given_and_lands_on_its_goal() {
        let t0 = Instant::now();
        for v in [0.0, 3000.0, -3000.0, 40_000.0] {
            let c = CameraSpring::start(100.0, 1100.0, v, DEFAULT_CAMERA_SPRING, t0);
            let (x, v0) = c.sample(t0);
            assert_eq!(x, 100.0);
            assert!((v0 - v).abs() < 1e-9, "{v0} vs {v}");
            for ms in [1.0, 16.0, 50.0, 120.0] {
                camera_derivative_matches(&c, t0, ms);
            }
            assert!(c.done(c.ends_at()) && !c.done(c.ends_at() - Duration::from_millis(1)));
            let (x, v) = c.sample(c.ends_at() - Duration::from_millis(1));
            assert!((x - 1100.0).abs() < 0.5 && v.abs() < 30.0, "{x} {v}");
            assert_eq!(c.sample(c.ends_at()), (1100.0, 0.0));
            assert_eq!((c.from(), c.target()), (100.0, 1100.0));
        }
    }

    #[test]
    fn a_camera_given_what_is_not_a_number_settles_on_what_is() {
        let t0 = Instant::now();
        for (from, to, v, at) in [
            (f64::NAN, 100.0, 0.0, 100.0),
            (0.0, f64::INFINITY, 500.0, 0.0),
            (0.0, 100.0, f64::NAN, 100.0),
            (f64::NAN, f64::NAN, f64::NAN, 0.0),
        ] {
            let c = CameraSpring::start(from, to, v, DEFAULT_CAMERA_SPRING, t0);
            assert!(c.done(t0));
            assert_eq!(c.sample(t0), (at, 0.0));
            assert_eq!(c.sample(ms(t0, 50)), (at, 0.0));
        }
    }

    #[test]
    fn a_camera_thrown_away_from_its_goal_turns_back() {
        let t0 = Instant::now();
        let c = CameraSpring::start(0.0, 1000.0, -5000.0, DEFAULT_CAMERA_SPRING, t0);
        let (x, v) = c.sample(ms(t0, 3));
        assert!(x < 0.0 && v < 0.0, "{x} {v}");
        let lowest = (0..300)
            .map(|t| c.sample(ms(t0, t)).0)
            .fold(f64::INFINITY, f64::min);
        assert!(lowest < 0.0);
        assert_eq!(c.sample(c.ends_at()).0, 1000.0);
    }

    #[test]
    fn a_new_goal_keeps_the_cameras_position_and_velocity_in_points() {
        let t0 = Instant::now();
        let mut c = CameraSpring::start(0.0, 1000.0, 0.0, DEFAULT_CAMERA_SPRING, t0);
        let mid = ms(t0, 40);
        let (x, v) = c.sample(mid);
        assert!(v > 100.0);
        for goal in [5000.0, x + 0.2, -3000.0] {
            let mut d = c;
            d.retarget(goal, mid);
            let (x2, v2) = d.sample(mid);
            assert!((x2 - x).abs() < 1e-9, "{goal}");
            assert!((v2 - v).abs() < 1e-6 * v.abs(), "{goal}: {v2} vs {v}");
            camera_derivative_matches(&d, mid, 0.5);
            assert_eq!(d.sample(d.ends_at()).0, goal);
        }
        c.retarget(2000.0, mid);
        assert_eq!(c.from(), x);
    }

    #[test]
    fn a_push_at_the_goal_overshoots_and_comes_back() {
        let t0 = Instant::now();
        let c = CameraSpring::start(500.0, 500.0, 2000.0, DEFAULT_CAMERA_SPRING, t0);
        assert_eq!(c.sample(t0), (500.0, 2000.0));
        let gamma = DEFAULT_CAMERA_SPRING.damping / 2.0;
        for t in [5u64, 20, 35, 80] {
            let s = t as f64 / 1000.0;
            let (x, _) = c.sample(ms(t0, t));
            let expected = 500.0 + 2000.0 * s * (-gamma * s).exp();
            assert!((x - expected).abs() < 1e-6, "{t}: {x} vs {expected}");
            camera_derivative_matches(&c, t0, t as f64);
        }
        assert!(!c.done(ms(t0, 100)));
        assert_eq!(c.sample(c.ends_at()), (500.0, 0.0));
        // A little way off still starts where it is.
        let c = CameraSpring::start(500.3, 500.0, -2000.0, DEFAULT_CAMERA_SPRING, t0);
        assert_eq!(c.sample(t0).0, 500.3);
        assert!(c.sample(ms(t0, 20)).0 < 500.0);
    }

    #[test]
    fn a_camera_at_rest_near_its_goal_is_already_there() {
        let t0 = Instant::now();
        let c = CameraSpring::start(500.2, 500.0, 0.5, DEFAULT_CAMERA_SPRING, t0);
        assert!(c.done(t0));
        assert_eq!(c.sample(t0), (500.0, 0.0));
        let c = CameraSpring::start(f64::NAN, 10.0, 100.0, DEFAULT_CAMERA_SPRING, t0);
        assert_eq!(c.sample(t0), (10.0, 0.0));
    }

    #[test]
    fn a_fast_start_over_a_short_way_does_not_settle_before_it_swings_back() {
        let t0 = Instant::now();
        // 5000 pt/s over 1 pt is 5000 times the way per second.
        let c = CameraSpring::start(0.0, 1.0, 5000.0, DEFAULT_CAMERA_SPRING, t0);
        let farthest = (0..200)
            .map(|t| c.sample(ms(t0, t)).0)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(farthest > 50.0, "{farthest}");
        assert!(c.ends_at() > ms(t0, 150));
        for t in 0..400 {
            let at = c.ends_at() + Duration::from_millis(t);
            let (x, v) = c.at(at.duration_since(t0).as_secs_f64());
            assert!(
                (x - 1.0).abs() <= CAMERA_REST + 1e-9 && v.abs() < 3.0,
                "{t}"
            );
        }
    }
}
