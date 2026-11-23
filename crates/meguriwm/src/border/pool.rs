//! Border overlays kept for the next window once theirs closes: a Core Animation
//! overlay costs 10 to 100 times a CPU one to make and destroy, and making many slowed
//! all of WindowServer down (`docs/design/gpu-decorations.md` §1.2).

use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

/// How long a released overlay waits before it is lent again: the bridge can still
/// send a `RESET` for the closed window's companion on the next frame, which would
/// reach the overlay once it is the next window's (as `cover.rs`'s overlays wait).
pub(super) const LINGER: Duration = Duration::from_millis(100);
/// Sizes this close need no reshape: the ring is laid out to the overlay's own size,
/// so a pooled one half a point off drew a ring half a point off the window's edge.
pub(super) const SAME_SIZE: f64 = 0.01;

pub(super) fn same_size(a: (f64, f64), b: (f64, f64)) -> bool {
    (a.0 - b.0).abs() < SAME_SIZE && (a.1 - b.1).abs() < SAME_SIZE
}

/// Released overlays, by the backing scale they were made for, until [`LINGER`] has
/// passed since their release.
pub(super) struct Quarantine<T> {
    dying: VecDeque<(Instant, f64, T)>,
    linger: Duration,
}

impl<T> Default for Quarantine<T> {
    fn default() -> Self {
        Self::new(LINGER)
    }
}

impl<T> Quarantine<T> {
    pub(super) fn new(linger: Duration) -> Self {
        Self {
            dying: VecDeque::new(),
            linger,
        }
    }

    pub(super) fn hold(&mut self, scale: f64, item: T, now: Instant) {
        self.dying.push_back((now, scale, item));
    }

    /// The ones whose wait is over, with their scales, the first released first.
    pub(super) fn release(&mut self, now: Instant) -> Vec<(f64, T)> {
        let over = self
            .dying
            .iter()
            .take_while(|(since, ..)| now.saturating_duration_since(*since) >= self.linger)
            .count();
        self.dying
            .drain(..over)
            .map(|(_, scale, item)| (scale, item))
            .collect()
    }

    /// When [`Quarantine::release`] next has one.
    pub(super) fn next_release(&self) -> Option<Instant> {
        self.dying.front().map(|(since, ..)| *since + self.linger)
    }
}

/// At most this many kept per scale; one more is dropped.
pub(super) const CAP: usize = 16;
/// This many of the last returned stay however long they wait.
pub(super) const WARM: usize = 4;
/// Beyond [`WARM`], one waiting longer goes.
pub(super) const TTL: Duration = Duration::from_secs(60);

/// Overlays by the backing scale they were made for, the last returned lent first.
pub(super) struct BorderPool<T> {
    idle: HashMap<i64, Vec<(T, Instant)>>,
    cap: usize,
    warm: usize,
    ttl: Duration,
}

impl<T> Default for BorderPool<T> {
    fn default() -> Self {
        Self::new(CAP, WARM, TTL)
    }
}

/// Scales that differ by less than a thousandth are one.
fn key(scale: f64) -> i64 {
    (scale * 1000.0).round() as i64
}

impl<T> BorderPool<T> {
    pub(super) fn new(cap: usize, warm: usize, ttl: Duration) -> Self {
        Self {
            idle: HashMap::new(),
            cap,
            warm: warm.min(cap),
            ttl,
        }
    }

    pub(super) fn take(&mut self, scale: f64) -> Option<T> {
        let idle = self.idle.get_mut(&key(scale))?;
        let (item, _) = idle.pop()?;
        Some(item)
    }

    /// Keeps `item`, or gives it back to be dropped when the pool for its scale is full.
    pub(super) fn give(&mut self, scale: f64, item: T, now: Instant) -> Option<T> {
        let idle = self.idle.entry(key(scale)).or_default();
        if idle.len() >= self.cap {
            return Some(item);
        }
        idle.push((item, now));
        None
    }

    /// The ones to drop: kept longer than the TTL and not among the [`WARM`] last
    /// returned of their scale.
    pub(super) fn expire(&mut self, now: Instant) -> Vec<T> {
        let mut gone = Vec::new();
        for idle in self.idle.values_mut() {
            let old = idle.len().saturating_sub(self.warm);
            let stale = idle[..old]
                .iter()
                .take_while(|(_, since)| now.saturating_duration_since(*since) >= self.ttl)
                .count();
            gone.extend(idle.drain(..stale).map(|(item, _)| item));
        }
        self.idle.retain(|_, idle| !idle.is_empty());
        gone
    }

    /// When [`BorderPool::expire`] next has one to drop.
    pub(super) fn next_expiry(&self) -> Option<Instant> {
        self.idle
            .values()
            .filter(|idle| idle.len() > self.warm)
            .map(|idle| idle[0].1 + self.ttl)
            .min()
    }

    #[cfg(test)]
    pub(super) fn len(&self, scale: f64) -> usize {
        self.idle.get(&key(scale)).map_or(0, Vec::len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_size_within_a_hundredth_of_a_point_needs_no_reshape() {
        assert!(same_size((300.0, 200.0), (300.005, 199.995)));
        assert!(
            !same_size((300.0, 200.0), (300.5, 200.0)),
            "half a point reshapes"
        );
        assert!(!same_size((300.0, 200.0), (300.0, 199.98)));
    }

    #[test]
    fn a_released_overlay_waits_before_it_can_be_lent_again() {
        let mut q = Quarantine::default();
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(q.next_release(), None);
        q.hold(2.0, 'a', t0);
        q.hold(1.0, 'b', t0 + ms(30));
        assert_eq!(q.next_release(), Some(t0 + LINGER));
        assert_eq!(q.release(t0 + ms(99)), [], "the bridge may still reset it");
        assert_eq!(q.release(t0 + ms(100)), [(2.0, 'a')]);
        assert_eq!(q.next_release(), Some(t0 + ms(130)));
        assert_eq!(q.release(t0 + ms(500)), [(1.0, 'b')]);
        assert_eq!(q.next_release(), None);
    }

    #[test]
    fn the_last_returned_is_lent_first_and_only_for_its_scale() {
        let mut pool = BorderPool::default();
        let now = Instant::now();
        assert_eq!(pool.take(2.0), None::<u32>);
        assert_eq!(pool.give(2.0, 1, now), None);
        assert_eq!(pool.give(2.0, 2, now), None);
        assert_eq!(pool.give(1.0, 3, now), None);
        assert_eq!(pool.take(1.0004), Some(3), "the same scale");
        assert_eq!(pool.take(1.0), None);
        assert_eq!(pool.take(2.0), Some(2));
        assert_eq!(pool.take(2.0), Some(1));
        assert_eq!(pool.take(2.0), None);
    }

    #[test]
    fn a_full_pool_gives_back_what_it_cannot_keep() {
        let mut pool = BorderPool::new(2, 1, TTL);
        let now = Instant::now();
        assert_eq!(pool.give(2.0, 1, now), None);
        assert_eq!(pool.give(2.0, 2, now), None);
        assert_eq!(pool.give(2.0, 3, now), Some(3));
        assert_eq!(pool.give(1.0, 4, now), None, "another scale has room");
        assert_eq!(pool.len(2.0), 2);
    }

    #[test]
    fn idle_ones_beyond_the_warm_go_after_the_ttl() {
        let mut pool = BorderPool::new(16, 2, Duration::from_secs(60));
        let t0 = Instant::now();
        let s = Duration::from_secs;
        for (i, at) in [0, 10, 20, 30, 40].into_iter().enumerate() {
            assert_eq!(pool.give(2.0, i, t0 + s(at)), None);
        }
        assert_eq!(pool.next_expiry(), Some(t0 + s(60)));
        assert_eq!(pool.expire(t0 + s(59)), Vec::<usize>::new());
        assert_eq!(pool.expire(t0 + s(75)), [0, 1]);
        assert_eq!(pool.next_expiry(), Some(t0 + s(80)));
        // The two returned last stay, however old.
        assert_eq!(pool.expire(t0 + s(3600)), [2]);
        assert_eq!(pool.len(2.0), 2);
        assert_eq!(pool.next_expiry(), None);
        assert_eq!(pool.take(2.0), Some(4));
    }
}
