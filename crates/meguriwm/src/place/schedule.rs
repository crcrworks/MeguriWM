//! Which targets to send and when to look again: settling, retries, giving up, and
//! holding sends back while the button is down.

use super::{EPSILON, Placed};
use meguri_core::{Display, Pid, Rect, Target, WindowId, workspace::display_at};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

pub(super) const SETTLE: Duration = Duration::from_millis(500);
/// One AX call may block for a second on a hung app (`MESSAGING_TIMEOUT`).
const AX_PATIENCE: Duration = Duration::from_secs(2);
const ATTEMPTS: u32 = 3;
const DRAG_POLL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Order {
    pub(super) pid: Pid,
    pub(super) id: WindowId,
    pub(super) frame: Rect,
    /// Where the window was as the pass planned it.
    pub(super) from: Rect,
    pub(super) moved: bool,
    pub(super) resized: bool,
    pub(super) attempt: u32,
    /// No send of the schedule: a resize drag that pauses ([`super::DRAG_IDLE`]) has
    /// the app resize the window where the drag holds it, once moved there.
    pub(super) paused: bool,
}

impl Order {
    pub(super) fn placed(&self) -> Placed {
        Placed::Sent {
            id: self.id,
            frame: self.frame,
            moved: self.moved,
            resized: self.resized,
            attempt: self.attempt,
        }
    }

    pub(super) fn origin(&self) -> Option<(f64, f64)> {
        self.moved
            .then_some((self.frame.origin.x, self.frame.origin.y))
    }
}

#[derive(Debug)]
pub(super) struct Sent {
    target: Rect,
    /// When the window must have reached the target; `None` while nothing is
    /// awaited (reached, given up, or held back by a drag).
    deadline: Option<Instant>,
    attempts: u32,
    gave_up: bool,
    reached_at: Option<Instant>,
    /// The frame last handed to the AX thread, until it reports it done. A newer
    /// target must be handed over too, even if the window already has it, or the
    /// older request would still land.
    ax_pending: Option<Rect>,
    ax_since: Option<Instant>,
    /// The width it was told to shrink from, for this target; and whether its app
    /// keeping it wider was reported ([`Placed::MinWidth`]).
    shrunk_from: Option<f64>,
    min_reported: bool,
}

impl Sent {
    fn new(target: Rect) -> Self {
        Self {
            target,
            deadline: None,
            attempts: 0,
            gave_up: false,
            reached_at: None,
            ax_pending: None,
            ax_since: None,
            shrunk_from: None,
            min_reported: false,
        }
    }
}

impl Sent {
    /// Its app keeps it `current` wide, wider than `t` though told to shrink to it:
    /// [`Placed::MinWidth`], once per target.
    fn report_min(&mut self, t: &Target, current: Rect, out: &mut Vec<Placed>) {
        if !self.min_reported
            && self
                .shrunk_from
                .is_some_and(|b| t.frame.size.width < b - EPSILON)
            && current.size.width > t.frame.size.width + 2.0
        {
            self.min_reported = true;
            out.push(Placed::MinWidth {
                id: t.id,
                width: current.size.width,
            });
        }
    }
}

/// Pure: the caller supplies frames, the mouse state and the time.
#[derive(Debug, Default)]
pub(super) struct Schedule {
    pub(super) sent: HashMap<WindowId, Sent>,
    drag_check: Option<Instant>,
}

impl Schedule {
    /// A window going onto another of `displays` is resized too, which sets its
    /// position through AX as well: moved by WindowServer alone, its app puts it back
    /// on the display it was on.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn plan(
        &mut self,
        targets: &[Target],
        displays: &[Display],
        frame: impl Fn(WindowId) -> Option<Rect>,
        dragging: bool,
        // `meguriwm.resize.live`: a drag resizes its windows as it moves, so its
        // steps are not held back.
        live: bool,
        swiping: &impl Fn(WindowId) -> bool,
        carried: Option<WindowId>,
        now: Instant,
        sends: &mut Vec<Order>,
        out: &mut Vec<Placed>,
    ) {
        self.sent
            .retain(|id, _| targets.iter().any(|t| t.id == *id));
        self.drag_check = None;
        for t in targets {
            let current = frame(t.id).filter(|_| carried != Some(t.id));
            let Some(current) = current else {
                self.pause(t.id);
                continue;
            };
            // A swipe holds its tape's windows back as a drag does.
            let dragging = dragging || swiping(t.id);
            // Only a drag's steps go at once: a pass without one lands its windows
            // as any other does.
            let live = live && dragging;
            let Some((attempt, stale_ax)) = self.attempt(t, current, dragging, live, now, out)
            else {
                continue;
            };
            let moved = !same_point(current, t.frame);
            let crosses = moved && {
                let on = |f| display_at(displays, f).map(|d| d.monitor);
                on(current) != on(t.frame)
            };
            // Live, every step goes to the app as a resize: the origin with it, not by
            // a move of the WindowServer the app would not know of.
            let resized = !same_size(current, t.frame) || stale_ax || crosses || live;
            let s = self.sent.entry(t.id).or_insert_with(|| Sent::new(t.frame));
            if !s.target.approx_eq(&t.frame, EPSILON) {
                s.shrunk_from = None;
                s.min_reported = false;
            }
            s.target = t.frame;
            s.deadline = Some(now + SETTLE);
            s.attempts = attempt;
            s.gave_up = false;
            s.reached_at = None;
            sends.push(Order {
                pid: t.pid,
                id: t.id,
                frame: t.frame,
                from: current,
                moved,
                resized,
                attempt,
                paused: false,
            });
        }
    }

    /// The attempt `t` is sent as, and whether an older resize of another frame is
    /// still with the AX thread; `None` if it is not sent in this pass.
    fn attempt(
        &mut self,
        t: &Target,
        current: Rect,
        dragging: bool,
        live: bool,
        now: Instant,
        out: &mut Vec<Placed>,
    ) -> Option<(u32, bool)> {
        let reached = current.approx_eq(&t.frame, EPSILON);
        let entry = self.sent.get_mut(&t.id);
        if let Some(s) = entry.filter(|s| s.target.approx_eq(&t.frame, EPSILON)) {
            if reached {
                s.reached_at.get_or_insert(now);
                s.deadline = None;
                // Narrow enough: a later width (its app's, or the user's) is no
                // minimum of this target.
                s.shrunk_from = None;
                return None;
            }
            // Left the target. After a stay of SETTLE that is someone else's doing
            // (the user moved it), which gets fresh attempts; sooner, the app put it
            // back and the attempts go on.
            if s.reached_at.take().is_some_and(|at| now >= at + SETTLE) {
                s.attempts = 0;
                s.gave_up = false;
            }
            // Told to shrink, and done with it, its app kept it wider: as narrow as
            // it goes. Not while a drag holds it, nor for a size its app chose. Only
            // once it is seen narrower than it was: until then the frame may be the
            // one from before the resize. One that does not shrink at all is told
            // as it is given up.
            if !dragging
                && s.ax_pending.is_none()
                && s.shrunk_from
                    .is_some_and(|b| current.size.width < b - EPSILON)
            {
                s.report_min(t, current, out);
            }
            if s.gave_up || s.deadline.is_some_and(|d| now < d) {
                return None;
            }
            if s.attempts >= ATTEMPTS {
                if !dragging && s.ax_pending.is_none() {
                    s.report_min(t, current, out);
                }
                s.gave_up = true;
                s.deadline = None;
                out.push(Placed::GaveUp {
                    id: t.id,
                    target: t.frame,
                    frame: current,
                });
                return None;
            }
            if dragging && !live {
                s.deadline = None;
                self.drag_check = Some(now + DRAG_POLL);
                return None;
            }
            return Some((s.attempts + 1, false));
        }
        let s = self.sent.get_mut(&t.id);
        let (pending, since) = s
            .as_ref()
            .map_or((None, None), |s| (s.ax_pending, s.ax_since));
        let stale = pending.is_some_and(|p| !p.approx_eq(&t.frame, EPSILON));
        if dragging && !live && !(reached && !stale) {
            // Not recorded as sent, so it goes out once the drag ends.
            if let Some(s) = s {
                s.deadline = None;
            }
            self.drag_check = Some(now + DRAG_POLL);
            return None;
        }
        if reached && !stale {
            self.sent.insert(
                t.id,
                Sent {
                    reached_at: Some(now),
                    ax_pending: pending,
                    ax_since: since,
                    ..Sent::new(t.frame)
                },
            );
            return None;
        }
        Some((1, stale))
    }

    fn pause(&mut self, id: WindowId) {
        if let Some(s) = self.sent.get_mut(&id) {
            s.deadline = None;
        }
    }

    /// Whether `frame` is still the target of `id`: a resize decided before a move
    /// completed is dropped if the layout moved on meanwhile.
    pub(super) fn target(&self, id: WindowId) -> Option<Rect> {
        self.sent.get(&id).map(|s| s.target)
    }

    pub(super) fn is_target(&self, id: WindowId, frame: Rect) -> bool {
        self.sent
            .get(&id)
            .is_some_and(|s| s.target.approx_eq(&frame, EPSILON))
    }

    /// `id`, sent as `frame`, settles from `at` at the earliest: a pass held back for
    /// a plate ([`super::defer`]) goes only then, and a pass late meanwhile (the core
    /// stalled with WindowServer) must not send it again.
    pub(super) fn settle_from(&mut self, id: WindowId, frame: Rect, at: Instant) {
        if let Some(s) = self.sent.get_mut(&id)
            && s.target.approx_eq(&frame, EPSILON)
            && let Some(deadline) = s.deadline
        {
            s.deadline = Some(deadline.max(at + SETTLE));
        }
    }

    /// The AX thread is to give `id` `frame`, from `before_w` wide (`None`: not from
    /// a width this target was planned at, as a drag's pause).
    pub(super) fn resize_requested(
        &mut self,
        id: WindowId,
        frame: Rect,
        before_w: Option<f64>,
        now: Instant,
    ) {
        if let Some(s) = self.sent.get_mut(&id) {
            if let Some(b) = before_w
                && s.target.approx_eq(&frame, EPSILON)
                && frame.size.width < b - EPSILON
            {
                s.shrunk_from = Some(b);
            }
            s.ax_pending = Some(frame);
            s.ax_since = Some(now);
            if s.deadline.is_some() {
                s.deadline = Some(now + AX_PATIENCE);
            }
        }
    }

    /// Whether or not the app accepted it, the settle time starts now.
    pub(super) fn resized(&mut self, id: WindowId, frame: Rect, now: Instant) -> Option<Duration> {
        let s = self.sent.get_mut(&id)?;
        if !s.ax_pending.is_some_and(|p| p.approx_eq(&frame, EPSILON)) {
            return None;
        }
        s.ax_pending = None;
        if s.deadline.is_some() && s.target.approx_eq(&frame, EPSILON) {
            s.deadline = Some(now + SETTLE);
        }
        s.ax_since
            .take()
            .map(|since| now.saturating_duration_since(since))
    }

    /// Forgets that `id` was sent: the send did not go out (the bridge failed), so
    /// it is not the window's attempt.
    pub(super) fn forget(&mut self, id: WindowId) {
        let Some(s) = self.sent.get_mut(&id) else {
            return;
        };
        if s.ax_pending.is_some() {
            // An earlier resize may still be queued; keep it known, and make the
            // next pass treat the target as new.
            s.target = Rect::new(f64::NAN, f64::NAN, 0.0, 0.0);
            s.deadline = None;
        } else {
            self.sent.remove(&id);
        }
    }

    /// When the next pass is needed without an event. Every deadline left by a
    /// pass lies after it, so this never asks for a pass right away again.
    pub(super) fn wake(&self) -> Option<Instant> {
        self.sent
            .values()
            .filter_map(|s| s.deadline)
            .chain(self.drag_check)
            .min()
    }
}

fn same_point(a: Rect, b: Rect) -> bool {
    (a.origin.x - b.origin.x).abs() <= EPSILON && (a.origin.y - b.origin.y).abs() <= EPSILON
}

fn same_size(a: Rect, b: Rect) -> bool {
    (a.size.width - b.size.width).abs() <= EPSILON
        && (a.size.height - b.size.height).abs() <= EPSILON
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::place::tests::{A, B, FULL, LEFT, RIGHT, target};

    struct Bench {
        schedule: Schedule,
        displays: Vec<Display>,
        frames: HashMap<WindowId, Rect>,
        t0: Instant,
        out: Vec<Placed>,
    }

    impl Bench {
        fn new(frames: &[(WindowId, Rect)]) -> Self {
            Self {
                schedule: Schedule::default(),
                displays: Vec::new(),
                frames: frames.iter().copied().collect(),
                t0: Instant::now(),
                out: Vec::new(),
            }
        }

        fn at(&self, ms: u64) -> Instant {
            self.t0 + Duration::from_millis(ms)
        }

        fn pass(&mut self, ms: u64, targets: &[Target], dragging: bool) -> Vec<Order> {
            let mut sends = Vec::new();
            self.out.clear();
            let now = self.at(ms);
            let frames = &self.frames;
            self.schedule.plan(
                targets,
                &self.displays,
                |id| frames.get(&id).copied(),
                dragging,
                false,
                &|_| false,
                None,
                now,
                &mut sends,
                &mut self.out,
            );
            sends
        }

        fn wake_ms(&self) -> Option<u64> {
            self.schedule
                .wake()
                .map(|w| w.duration_since(self.t0).as_millis() as u64)
        }

        fn gave_up(&self) -> bool {
            self.out.iter().any(|p| matches!(p, Placed::GaveUp { .. }))
        }
    }

    #[test]
    fn a_target_is_sent_once_then_again_after_settling_and_given_up_after_three() {
        let mut b = Bench::new(&[(A, FULL)]);
        let t = [target(A, LEFT)];
        let sends = b.pass(0, &t, false);
        assert_eq!(sends.len(), 1);
        assert!(!sends[0].moved && sends[0].resized && sends[0].attempt == 1);
        assert!(b.pass(100, &t, false).is_empty(), "settling");
        assert_eq!(b.wake_ms(), Some(500));
        assert_eq!(b.pass(500, &t, false)[0].attempt, 2);
        assert_eq!(b.pass(1000, &t, false)[0].attempt, 3);
        assert!(b.pass(1500, &t, false).is_empty());
        assert!(b.gave_up());
        assert_eq!(b.wake_ms(), None);
        assert_eq!(b.pass(2000, &[target(A, RIGHT)], false)[0].attempt, 1);
    }

    #[test]
    fn a_window_put_back_soon_keeps_its_attempts_and_one_moved_after_staying_gets_fresh_ones() {
        let mut b = Bench::new(&[(A, FULL)]);
        let t = [target(A, LEFT)];
        assert_eq!(b.pass(0, &t, false)[0].attempt, 1);
        // Reached, then put back by its app before SETTLE: the attempts go on.
        b.frames.insert(A, LEFT);
        assert!(b.pass(100, &t, false).is_empty());
        b.frames.insert(A, FULL);
        assert_eq!(b.pass(500, &t, false)[0].attempt, 2);
        assert_eq!(b.pass(1000, &t, false)[0].attempt, 3);
        // Reached and left alone past SETTLE: moving it is someone else's doing.
        b.frames.insert(A, LEFT);
        assert!(b.pass(1200, &t, false).is_empty());
        b.frames.insert(A, FULL);
        assert_eq!(b.pass(2000, &t, false)[0].attempt, 1);
    }

    #[test]
    fn a_window_moved_onto_another_display_is_set_through_ax_too() {
        let mut b = Bench::new(&[(A, LEFT)]);
        let display = |n: u32, x| Display {
            id: meguri_core::DisplayId(n),
            monitor: meguri_core::Monitor::named(&n.to_string()),
            name: String::new(),
            bounds: Rect::new(x, 0.0, 1008.0, 400.0),
            visible: Rect::new(x, 0.0, 1008.0, 400.0),
            current_space: None,
            scale: 1.0,
            fullscreen_space: false,
        };
        b.displays = vec![display(1, 0.0), display(2, 1008.0)];
        let sends = b.pass(0, &[target(A, RIGHT)], false);
        assert!(sends[0].moved && !sends[0].resized);
        let sends = b.pass(10, &[target(A, LEFT.offset(1008.0, 0.0))], false);
        assert!(sends[0].moved && sends[0].resized);
    }

    #[test]
    fn a_drag_holds_old_and_new_targets_back_and_polls_instead_of_spinning() {
        let mut b = Bench::new(&[(A, LEFT), (B, FULL)]);
        let t = [target(A, LEFT), target(B, FULL)];
        assert!(b.pass(0, &t, false).is_empty());
        // The user drags A long after it settled, and B gets a new target.
        b.frames.insert(A, Rect::new(300.0, 200.0, 500.0, 400.0));
        let t = [target(A, LEFT), target(B, RIGHT)];
        assert!(b.pass(5000, &t, true).is_empty());
        assert_eq!(b.wake_ms(), Some(5050));
        assert!(b.pass(5050, &t, true).is_empty());
        assert_eq!(b.wake_ms(), Some(5100), "every pass leaves a later wake");
        let sends = b.pass(5100, &t, false);
        assert_eq!(sends.len(), 2);
        assert!(sends.iter().all(|s| s.moved && s.attempt == 1));
    }

    #[test]
    fn the_settle_time_counts_from_the_end_of_the_resize() {
        let mut b = Bench::new(&[(A, FULL)]);
        let t = [target(A, LEFT)];
        b.pass(0, &t, false);
        b.schedule.resize_requested(A, LEFT, None, b.at(0));
        assert_eq!(b.wake_ms(), Some(2000));
        assert!(b.pass(600, &t, false).is_empty());
        assert_eq!(
            b.schedule.resized(A, LEFT, b.at(800)),
            Some(Duration::from_millis(800)),
            "how long the resize took"
        );
        assert_eq!(b.wake_ms(), Some(1300));
        assert!(b.pass(1000, &t, false).is_empty());
        assert_eq!(b.pass(1300, &t, false)[0].attempt, 2);
    }

    #[test]
    fn a_newer_target_overrides_a_resize_still_on_the_ax_thread() {
        // A is full; B opens, so A should go left. Before the AX thread resizes it,
        // B closes and A's target is full again, which it still has.
        let mut b = Bench::new(&[(A, FULL)]);
        b.pass(0, &[target(A, LEFT)], false);
        b.schedule.resize_requested(A, LEFT, None, b.at(0));
        let sends = b.pass(20, &[target(A, FULL)], false);
        assert_eq!(sends.len(), 1, "the stale left resize must be replaced");
        assert!(!sends[0].moved && sends[0].resized);
        b.schedule.resize_requested(A, FULL, None, b.at(20));
        // The stale request finishing does not clear the newer one.
        b.schedule.resized(A, LEFT, b.at(25));
        assert_eq!(b.wake_ms(), Some(2020));
        b.schedule.resized(A, FULL, b.at(30));
        assert_eq!(b.wake_ms(), Some(530));
        assert!(b.pass(40, &[target(A, FULL)], false).is_empty());
        assert_eq!(b.wake_ms(), None);
    }

    #[test]
    fn a_failed_send_is_not_an_attempt() {
        let mut b = Bench::new(&[(A, FULL), (B, FULL)]);
        let t = [target(A, LEFT), target(B, RIGHT)];
        assert_eq!(b.pass(0, &t, false).len(), 2);
        b.schedule.forget(B);
        let sends = b.pass(10, &t, false);
        assert_eq!(sends.len(), 1);
        assert_eq!((sends[0].id, sends[0].attempt), (B, 1));
    }

    #[test]
    fn windows_that_left_the_targets_are_forgotten() {
        let mut b = Bench::new(&[(A, FULL), (B, FULL)]);
        b.pass(0, &[target(A, LEFT), target(B, RIGHT)], false);
        b.pass(10, &[target(A, FULL)], false);
        assert!(!b.schedule.sent.contains_key(&B));
        assert_eq!(b.wake_ms(), None, "A already has its target");
    }

    fn min_widths(b: &Bench) -> Vec<(WindowId, f64)> {
        b.out
            .iter()
            .filter_map(|p| match *p {
                Placed::MinWidth { id, width } => Some((id, width)),
                _ => None,
            })
            .collect()
    }

    /// A told to shrink from FULL to LEFT, its app done with that.
    fn shrunk(before: Option<f64>) -> Bench {
        let mut b = Bench::new(&[(A, FULL)]);
        let sends = b.pass(0, &[target(A, LEFT)], false);
        assert_eq!(sends[0].from, FULL);
        b.schedule.resize_requested(A, LEFT, before, b.at(0));
        assert!(b.pass(5, &[target(A, LEFT)], false).is_empty());
        assert!(min_widths(&b).is_empty(), "with the AX thread still");
        b.schedule.resized(A, LEFT, b.at(10));
        b
    }

    #[test]
    fn a_window_kept_wider_than_told_is_as_narrow_as_it_goes_once() {
        let mut b = shrunk(Some(FULL.size.width));
        b.frames.insert(A, Rect::new(0.0, 0.0, 700.0, 400.0));
        let t = [target(A, LEFT)];
        b.pass(20, &t, false);
        assert_eq!(min_widths(&b), [(A, 700.0)]);
        for ms in [30, 510, 1020] {
            b.pass(ms, &t, false);
            assert!(min_widths(&b).is_empty(), "once per target ({ms})");
        }
        // A new target that shrinks it again may find it so again.
        let narrower = Rect::new(0.0, 0.0, 300.0, 400.0);
        b.pass(1100, &[target(A, narrower)], false);
        b.schedule
            .resize_requested(A, narrower, Some(700.0), b.at(1100));
        b.schedule.resized(A, narrower, b.at(1110));
        b.frames.insert(A, Rect::new(0.0, 0.0, 600.0, 400.0));
        b.pass(1120, &[target(A, narrower)], false);
        assert_eq!(min_widths(&b), [(A, 600.0)]);
    }

    #[test]
    fn a_frame_still_as_wide_as_before_the_resize_is_no_minimum_until_given_up() {
        // The resize is done, but the frame seen is the one from before it.
        let mut b = shrunk(Some(FULL.size.width));
        let t = [target(A, LEFT)];
        b.pass(20, &t, false);
        assert!(min_widths(&b).is_empty(), "the frame may be stale");
        for ms in [510, 1010] {
            assert_eq!(b.pass(ms, &t, false).len(), 1, "sent again at {ms}");
            assert!(min_widths(&b).is_empty(), "{ms}");
        }
        // Never narrower at all: as narrow as it goes, told as it is given up.
        b.pass(1510, &t, false);
        assert!(b.gave_up());
        assert_eq!(min_widths(&b), [(A, FULL.size.width)]);
    }

    #[test]
    fn a_window_grown_after_reaching_its_target_is_no_minimum() {
        let mut b = shrunk(Some(FULL.size.width));
        let t = [target(A, LEFT)];
        b.frames.insert(A, LEFT);
        b.pass(20, &t, false);
        assert!(min_widths(&b).is_empty());
        // Its app (or the user) widens it later: not a refusal of the shrink.
        b.frames.insert(A, Rect::new(0.0, 0.0, 700.0, 400.0));
        for ms in [600, 1200, 1800, 2400] {
            b.pass(ms, &t, false);
            assert!(min_widths(&b).is_empty(), "{ms}");
        }
    }

    #[test]
    fn a_window_slightly_off_or_grown_is_not_at_its_minimum() {
        let mut b = shrunk(Some(FULL.size.width));
        b.frames.insert(A, Rect::new(0.0, 0.0, 501.5, 400.0));
        b.pass(20, &[target(A, LEFT)], false);
        assert!(min_widths(&b).is_empty(), "within its steps");
        // Grown: no shrink to reject.
        let mut b = Bench::new(&[(A, LEFT)]);
        b.pass(0, &[target(A, FULL)], false);
        b.schedule
            .resize_requested(A, FULL, Some(LEFT.size.width), b.at(0));
        b.schedule.resized(A, FULL, b.at(10));
        b.pass(20, &[target(A, FULL)], false);
        assert!(min_widths(&b).is_empty());
    }

    #[test]
    fn a_minimum_is_not_told_during_a_drag_nor_for_a_size_not_asked_by_a_target() {
        let mut b = shrunk(Some(FULL.size.width));
        b.frames.insert(A, Rect::new(0.0, 0.0, 700.0, 400.0));
        b.pass(20, &[target(A, LEFT)], true);
        assert!(min_widths(&b).is_empty(), "a drag holds it");
        b.pass(30, &[target(A, LEFT)], false);
        assert_eq!(min_widths(&b), [(A, 700.0)], "once it ends");
        // A pause's resize (or none at all) tells nothing of a minimum.
        let mut b = shrunk(None);
        b.frames.insert(A, Rect::new(0.0, 0.0, 700.0, 400.0));
        b.pass(20, &[target(A, LEFT)], false);
        assert!(min_widths(&b).is_empty());
    }

    #[test]
    fn a_swiped_window_is_held_back_as_a_dragged_one() {
        let mut b = Bench::new(&[(A, FULL), (B, FULL)]);
        let t = [target(A, LEFT), target(B, RIGHT)];
        let mut sends = Vec::new();
        let frames = b.frames.clone();
        b.schedule.plan(
            &t,
            &b.displays,
            |id| frames.get(&id).copied(),
            false,
            false,
            &|id| id == A,
            None,
            b.at(0),
            &mut sends,
            &mut b.out,
        );
        let ids: Vec<WindowId> = sends.iter().map(|s| s.id).collect();
        assert_eq!(ids, [B]);
        assert_eq!(b.wake_ms(), Some(50), "polled as a drag");
    }
}
