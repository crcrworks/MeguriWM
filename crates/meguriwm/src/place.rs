//! Puts tiled windows at their targets: the position through the Dock bridge
//! (WindowServer moves the window; the app needs not cooperate), then the size
//! through the app's AX thread. The move goes first and is synchronous, so the
//! window is at its new origin before the resize; the AX thread tells the app that
//! origin right before the size, since the app has not seen the move
//! (`examples/move_resize.rs`: without that, a window grown after moving up is cut
//! at the bottom of the screen; with it, 20 of 20, also with the app's main thread
//! stalled).
//!
//! When to send is decided by [`Schedule`], which does no I/O:
//! - Each target is sent once. The frame changes the window reports right after are
//!   taken as ours for [`SETTLE`], counted from the AX thread finishing the resize
//!   when there is one. If the window still differs afterwards (the app put it back,
//!   refused a size, or the user dragged it), the target is sent again, at most
//!   [`ATTEMPTS`] times.
//! - The count starts over only once the window has stayed at the target for
//!   [`SETTLE`], so an app that keeps putting its window back cannot make this loop.
//! - Nothing is sent while the left mouse button is held, so a drag is not fought.

use crate::observe::app::AppHandle;
use meguri_core::{Pid, Rect, Target, WindowId, World};
use meguri_dock::{
    BUILD_ID, DockClient, Error, MAX_MANAGED, MAX_MOVES, Move, MoveOptions, MoveStatus,
};
use meguri_sys::input;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// How long the frame changes after sending a target count as its own, and how
/// long a window must stay at its target before its attempts start over.
const SETTLE: Duration = Duration::from_millis(500);
/// How long a resize may take on the AX thread before the target counts as unmet.
/// One AX call may block for a second on a hung app (`MESSAGING_TIMEOUT`).
const AX_PATIENCE: Duration = Duration::from_secs(2);
/// Sends of one target before the window's own frame is accepted.
const ATTEMPTS: u32 = 3;
/// Fractional frames from WindowServer count as reached within this.
const EPSILON: f64 = 1.0;
/// Re-check interval while a drag holds sends back.
const DRAG_POLL: Duration = Duration::from_millis(50);
/// Delay before reconnecting to the Dock bridge after an IPC failure.
const RECONNECT: Duration = Duration::from_secs(1);
/// A wakeup this close to its deadline counts as due: run-loop timers can fire a
/// little early, and a due check that misses would wait for the next event.
const DUE_TOLERANCE: Duration = Duration::from_millis(1);

/// What a placement pass did, for the output.
#[derive(Clone, Debug, PartialEq)]
pub enum Placed {
    /// The target was sent. `attempt` counts sends of the same target.
    Sent {
        id: WindowId,
        frame: Rect,
        moved: bool,
        resized: bool,
        attempt: u32,
    },
    /// The window did not reach the target after every attempt; its own frame stands
    /// until the target changes.
    GaveUp {
        id: WindowId,
        target: Rect,
        frame: Rect,
    },
    /// The Dock bridge refused or failed a move.
    MoveFailed { id: WindowId, status: MoveStatus },
}

/// A send decided by [`Schedule::plan`].
#[derive(Clone, Copy, Debug, PartialEq)]
struct Send {
    pid: Pid,
    id: WindowId,
    frame: Rect,
    moved: bool,
    resized: bool,
    attempt: u32,
}

#[derive(Debug)]
struct Sent {
    target: Rect,
    /// When the window must have reached the target; `None` while nothing is
    /// awaited (reached, given up, or held back by a drag).
    deadline: Option<Instant>,
    attempts: u32,
    gave_up: bool,
    /// Since when the window has been at the target, as far as passes saw.
    reached_at: Option<Instant>,
    /// The frame last handed to the AX thread, until it reports it done. A newer
    /// target must be handed over too, even if the window already has it, or the
    /// older request would still land.
    ax_pending: Option<Rect>,
}

/// Which targets to send and when to look again. Pure: the caller supplies frames,
/// the mouse state and the time.
#[derive(Debug, Default)]
struct Schedule {
    sent: HashMap<WindowId, Sent>,
    /// A drag held a send back; look again then.
    drag_check: Option<Instant>,
}

impl Schedule {
    /// Decides the sends for `targets`. `frame` gives a window's current frame.
    fn plan(
        &mut self,
        targets: &[Target],
        frame: impl Fn(WindowId) -> Option<Rect>,
        dragging: bool,
        now: Instant,
        sends: &mut Vec<Send>,
        out: &mut Vec<Placed>,
    ) {
        self.sent
            .retain(|id, _| targets.iter().any(|t| t.id == *id));
        self.drag_check = None;
        for t in targets {
            let Some(current) = frame(t.id) else {
                if let Some(s) = self.sent.get_mut(&t.id) {
                    s.deadline = None;
                }
                continue;
            };
            let reached = current.approx_eq(&t.frame, EPSILON);
            let (attempt, stale_ax) = match self.sent.get_mut(&t.id) {
                Some(s) if s.target.approx_eq(&t.frame, EPSILON) => {
                    if reached {
                        s.reached_at.get_or_insert(now);
                        s.deadline = None;
                        continue;
                    }
                    // Left the target. After a stay of SETTLE that is someone else's
                    // doing (the user moved it), which gets fresh attempts; sooner,
                    // the app put it back and the attempts go on.
                    if s.reached_at.take().is_some_and(|at| now >= at + SETTLE) {
                        s.attempts = 0;
                        s.gave_up = false;
                    }
                    if s.gave_up || s.deadline.is_some_and(|d| now < d) {
                        continue;
                    }
                    if s.attempts >= ATTEMPTS {
                        s.gave_up = true;
                        s.deadline = None;
                        out.push(Placed::GaveUp {
                            id: t.id,
                            target: t.frame,
                            frame: current,
                        });
                        continue;
                    }
                    if dragging {
                        s.deadline = None;
                        self.drag_check = Some(now + DRAG_POLL);
                        continue;
                    }
                    (s.attempts + 1, false)
                }
                entry => {
                    let pending = entry.as_ref().and_then(|s| s.ax_pending);
                    let stale = pending.is_some_and(|p| !p.approx_eq(&t.frame, EPSILON));
                    if dragging && !(reached && !stale) {
                        // Not recorded as sent, so it goes out once the drag ends.
                        if let Some(s) = entry {
                            s.deadline = None;
                        }
                        self.drag_check = Some(now + DRAG_POLL);
                        continue;
                    }
                    if reached && !stale {
                        self.sent.insert(
                            t.id,
                            Sent {
                                target: t.frame,
                                deadline: None,
                                attempts: 0,
                                gave_up: false,
                                reached_at: Some(now),
                                ax_pending: pending,
                            },
                        );
                        continue;
                    }
                    (1, stale)
                }
            };
            let moved = !same_point(current, t.frame);
            let resized = !same_size(current, t.frame) || stale_ax;
            let s = self.sent.entry(t.id).or_insert(Sent {
                target: t.frame,
                deadline: None,
                attempts: 0,
                gave_up: false,
                reached_at: None,
                ax_pending: None,
            });
            s.target = t.frame;
            s.deadline = Some(now + SETTLE);
            s.attempts = attempt;
            s.gave_up = false;
            s.reached_at = None;
            sends.push(Send {
                pid: t.pid,
                id: t.id,
                frame: t.frame,
                moved,
                resized,
                attempt,
            });
            out.push(Placed::Sent {
                id: t.id,
                frame: t.frame,
                moved,
                resized,
                attempt,
            });
        }
    }

    /// The resize of `id` to `frame` was handed to the AX thread.
    fn resize_requested(&mut self, id: WindowId, frame: Rect, now: Instant) {
        if let Some(s) = self.sent.get_mut(&id) {
            s.ax_pending = Some(frame);
            if s.deadline.is_some() {
                s.deadline = Some(now + AX_PATIENCE);
            }
        }
    }

    /// The AX thread finished resizing `id` to `frame` (whether or not the app
    /// accepted it). The settle time starts now.
    fn resized(&mut self, id: WindowId, frame: Rect, now: Instant) {
        let Some(s) = self.sent.get_mut(&id) else {
            return;
        };
        if s.ax_pending.is_some_and(|p| p.approx_eq(&frame, EPSILON)) {
            s.ax_pending = None;
            if s.deadline.is_some() && s.target.approx_eq(&frame, EPSILON) {
                s.deadline = Some(now + SETTLE);
            }
        }
    }

    /// Forgets that `id` was sent: the send did not go out (the bridge failed), so
    /// it is not the window's attempt.
    fn forget(&mut self, id: WindowId) {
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
    fn wake(&self) -> Option<Instant> {
        self.sent
            .values()
            .filter_map(|s| s.deadline)
            .chain(self.drag_check)
            .min()
    }
}

pub struct Placer {
    dock: Option<DockClient>,
    reconnect_at: Option<Instant>,
    /// Pids the bridge was last told it may move windows of.
    managed: Vec<i32>,
    limit_warned: bool,
    schedule: Schedule,
    // Reused per pass.
    wanted: Vec<i32>,
    sends: Vec<Send>,
    moves: Vec<Move>,
    statuses: Vec<MoveStatus>,
    unmoved: Vec<WindowId>,
}

impl Placer {
    pub fn new(dock: DockClient) -> Self {
        Self {
            dock: Some(dock),
            reconnect_at: None,
            managed: Vec::new(),
            limit_warned: false,
            schedule: Schedule::default(),
            wanted: Vec::new(),
            sends: Vec::new(),
            moves: Vec::new(),
            statuses: Vec::new(),
            unmoved: Vec::new(),
        }
    }

    /// The connection to the bridge, reconnecting after a failure once
    /// [`RECONNECT`] has passed. A new connection manages nothing until told.
    fn dock(&mut self, now: Instant) -> Option<&mut DockClient> {
        if self.dock.is_none() && self.reconnect_at.is_none_or(|at| now >= at) {
            match DockClient::connect().and_then(check_bridge) {
                Ok(client) => {
                    eprintln!("meguriwm: reconnected to the Dock bridge");
                    self.dock = Some(client);
                    self.managed.clear();
                    self.reconnect_at = None;
                }
                Err(e) => {
                    if self.reconnect_at.is_none() {
                        eprintln!(
                            "meguriwm: Dock bridge unavailable: {e}; retrying every {RECONNECT:?}"
                        );
                    }
                    self.reconnect_at = Some(now + RECONNECT);
                }
            }
        }
        self.dock.as_mut()
    }

    fn drop_dock(&mut self, now: Instant, what: &str, e: Error) {
        if self.dock.take().is_some() {
            eprintln!("meguriwm: Dock bridge {what}: {e}; windows stay put until it is back");
        }
        self.reconnect_at = Some(now + RECONNECT);
    }

    /// Tells the bridge which processes' windows it may move, when that changed.
    /// Dock itself is left out (the bridge refuses it), and at most [`MAX_MANAGED`]
    /// are sent; windows of the others are then refused.
    fn sync_managed(&mut self, pids: &[i32], now: Instant) -> bool {
        let Some(dock_pid) = self.dock(now).map(|d| d.hello().process.pid) else {
            return false;
        };
        self.wanted.clear();
        self.wanted
            .extend(pids.iter().copied().filter(|&p| p > 0 && p != dock_pid));
        if self.wanted.len() > MAX_MANAGED {
            if !self.limit_warned {
                eprintln!(
                    "meguriwm: {} processes in scope; windows of only {MAX_MANAGED} are placed",
                    self.wanted.len()
                );
                self.limit_warned = true;
            }
            self.wanted.truncate(MAX_MANAGED);
        }
        if self.managed == self.wanted {
            return true;
        }
        let Some(dock) = self.dock.as_mut() else {
            return false;
        };
        match dock.manage(&self.wanted) {
            Ok(()) => {
                self.managed.clone_from(&self.wanted);
                true
            }
            Err(e) => {
                self.drop_dock(now, "MANAGE", e);
                false
            }
        }
    }

    /// Sends the targets that windows have not reached. `pids` are the processes in
    /// scope; nothing outside them is ever moved (the bridge checks again).
    pub fn apply(
        &mut self,
        world: &World,
        targets: &[Target],
        pids: &[i32],
        apps: &HashMap<Pid, AppHandle>,
        now: Instant,
        out: &mut Vec<Placed>,
    ) {
        if !self.sync_managed(pids, now) {
            return;
        }
        let mut sends = std::mem::take(&mut self.sends);
        sends.clear();
        let first = out.len();
        self.schedule.plan(
            targets,
            |id| world.window(id).map(|w| w.frame),
            input::left_button_down(),
            now,
            &mut sends,
            out,
        );
        self.moves.clear();
        self.unmoved.clear();
        self.moves
            .extend(sends.iter().filter(|s| s.moved).map(|s| Move {
                window: s.id.0,
                x: s.frame.origin.x,
                y: s.frame.origin.y,
            }));
        if !self.moves.is_empty() {
            self.send_moves(now, first, out);
        }
        // After the moves: the window must already be at the new origin. A window
        // that did not move keeps its old origin, and growing it there could push it
        // off the screen, so it is not resized either.
        for s in sends.iter().filter(|s| s.resized) {
            if self.unmoved.contains(&s.id) {
                continue;
            }
            if let Some(app) = apps.get(&s.pid) {
                app.resize(s.id, s.frame);
                self.schedule.resize_requested(s.id, s.frame, now);
            }
        }
        self.sends = sends;
    }

    /// The AX thread finished resizing `id` to `frame`.
    pub fn resized(&mut self, id: WindowId, frame: Rect, now: Instant) {
        self.schedule.resized(id, frame, now);
    }

    /// Sends the queued moves; windows that did not move go to `self.unmoved`. When
    /// the bridge fails, the windows not yet moved are forgotten as sent (and their
    /// `Sent` lines from `first` on dropped), so they are sent afresh once it is
    /// back: the failure is not the window's attempt.
    fn send_moves(&mut self, now: Instant, first: usize, out: &mut Vec<Placed>) {
        let moves = std::mem::take(&mut self.moves);
        let mut statuses = std::mem::take(&mut self.statuses);
        let mut unmoved = std::mem::take(&mut self.unmoved);
        let mut result = Ok(());
        let mut done = 0;
        if let Some(dock) = self.dock(now) {
            for chunk in moves.chunks(MAX_MOVES) {
                result = dock.move_windows(chunk, MoveOptions::default(), &mut statuses);
                if result.is_err() {
                    break;
                }
                done += chunk.len();
                for (status, m) in statuses.iter().zip(chunk) {
                    if *status != MoveStatus::Moved {
                        unmoved.push(WindowId(m.window));
                        out.push(Placed::MoveFailed {
                            id: WindowId(m.window),
                            status: *status,
                        });
                    }
                }
            }
        } else {
            result = Err(Error::Precondition("not connected".into()));
        }
        if done < moves.len() {
            let unsent = &moves[done..];
            for m in unsent {
                unmoved.push(WindowId(m.window));
                self.schedule.forget(WindowId(m.window));
            }
            let mut index = 0;
            out.retain(|p| {
                let keep = index < first
                    || !matches!(p, Placed::Sent { id, .. }
                        if unsent.iter().any(|m| m.window == id.0));
                index += 1;
                keep
            });
        }
        self.moves = moves;
        self.statuses = statuses;
        self.unmoved = unmoved;
        if let Err(e) = result {
            self.drop_dock(now, "MOVE", e);
        }
    }

    /// When the next pass should run without an event: a settle time ends, a drag
    /// holds sends back, or the bridge may be reconnected.
    pub fn next_wake(&self) -> Option<Instant> {
        if self.dock.is_none() {
            // Everything waits for the bridge.
            return self.reconnect_at;
        }
        self.schedule.wake()
    }

    /// Whether a pass is due at `now`.
    pub fn due(&self, now: Instant) -> bool {
        self.next_wake().is_some_and(|at| at <= now + DUE_TOLERANCE)
    }
}

/// Accepts a bridge connection only if it runs this build and can move windows.
pub fn check_bridge(client: DockClient) -> meguri_dock::Result<DockClient> {
    let info = client.hello();
    if info.build_id != BUILD_ID {
        return Err(Error::BuildMismatch {
            running: info.build_id.clone(),
            expected: BUILD_ID,
        });
    }
    if !info.can_move() {
        return Err(Error::Precondition(
            "the Dock bridge could not resolve the SkyLight move functions".into(),
        ));
    }
    Ok(client)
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

    const A: WindowId = WindowId(1);
    const B: WindowId = WindowId(2);
    const LEFT: Rect = Rect::new(0.0, 0.0, 500.0, 400.0);
    const RIGHT: Rect = Rect::new(508.0, 0.0, 500.0, 400.0);
    const FULL: Rect = Rect::new(0.0, 0.0, 1008.0, 400.0);

    fn target(id: WindowId, frame: Rect) -> Target {
        Target {
            id,
            pid: Pid(10),
            frame,
        }
    }

    /// Runs passes against a world of frames, with time in ms from `t0`.
    struct Bench {
        schedule: Schedule,
        frames: HashMap<WindowId, Rect>,
        t0: Instant,
        out: Vec<Placed>,
    }

    impl Bench {
        fn new(frames: &[(WindowId, Rect)]) -> Self {
            Self {
                schedule: Schedule::default(),
                frames: frames.iter().copied().collect(),
                t0: Instant::now(),
                out: Vec::new(),
            }
        }

        fn at(&self, ms: u64) -> Instant {
            self.t0 + Duration::from_millis(ms)
        }

        fn pass(&mut self, ms: u64, targets: &[Target], dragging: bool) -> Vec<Send> {
            let mut sends = Vec::new();
            self.out.clear();
            let now = self.at(ms);
            let frames = &self.frames;
            self.schedule.plan(
                targets,
                |id| frames.get(&id).copied(),
                dragging,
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
    fn a_drag_holds_sends_back_and_polls_instead_of_spinning() {
        let mut b = Bench::new(&[(A, LEFT)]);
        let t = [target(A, LEFT)];
        assert!(b.pass(0, &t, false).is_empty());
        // The user drags A long after it settled.
        b.frames.insert(A, Rect::new(300.0, 200.0, 500.0, 400.0));
        assert!(b.pass(5000, &t, true).is_empty());
        assert_eq!(b.wake_ms(), Some(5050));
        assert!(b.pass(5050, &t, true).is_empty());
        assert_eq!(b.wake_ms(), Some(5100), "every pass leaves a later wake");
        let sends = b.pass(5100, &t, false);
        assert_eq!(sends.len(), 1);
        assert!(sends[0].moved && !sends[0].resized && sends[0].attempt == 1);
    }

    #[test]
    fn new_targets_also_wait_for_the_drag() {
        let mut b = Bench::new(&[(A, FULL)]);
        assert!(b.pass(0, &[target(A, FULL)], false).is_empty());
        assert!(b.pass(10, &[target(A, LEFT)], true).is_empty());
        assert_eq!(b.wake_ms(), Some(60));
        let sends = b.pass(60, &[target(A, LEFT)], false);
        assert_eq!(sends.len(), 1);
        assert_eq!(sends[0].attempt, 1);
    }

    #[test]
    fn an_app_that_keeps_putting_its_window_back_runs_out_of_attempts() {
        let mut b = Bench::new(&[(A, FULL)]);
        let t = [target(A, LEFT)];
        let mut sent = 0;
        let mut ms = 0;
        while ms < 10_000 && !b.gave_up() {
            // Each send reaches the target; the app restores its frame 300 ms later.
            let sends = b.pass(ms, &t, false);
            sent += sends.len();
            if !sends.is_empty() {
                b.frames.insert(A, LEFT);
                b.pass(ms + 5, &t, false);
                b.frames.insert(A, FULL);
            }
            ms += 300;
        }
        assert!(b.gave_up(), "gave up within 10 s");
        assert_eq!(sent, 3);
    }

    #[test]
    fn a_window_moved_away_after_staying_gets_fresh_attempts() {
        let mut b = Bench::new(&[(A, FULL)]);
        let t = [target(A, LEFT)];
        for (i, ms) in [0, 500, 1000].into_iter().enumerate() {
            assert_eq!(b.pass(ms, &t, false)[0].attempt, i as u32 + 1);
        }
        b.frames.insert(A, LEFT);
        assert!(b.pass(1200, &t, false).is_empty());
        b.frames.insert(A, FULL);
        assert_eq!(b.pass(2000, &t, false)[0].attempt, 1);
    }

    #[test]
    fn the_settle_time_counts_from_the_end_of_the_resize() {
        let mut b = Bench::new(&[(A, FULL)]);
        let t = [target(A, LEFT)];
        b.pass(0, &t, false);
        b.schedule.resize_requested(A, LEFT, b.at(0));
        assert_eq!(b.wake_ms(), Some(2000));
        // A slow app: the AX thread finishes after 800 ms.
        assert!(b.pass(600, &t, false).is_empty());
        b.schedule.resized(A, LEFT, b.at(800));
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
        b.schedule.resize_requested(A, LEFT, b.at(0));
        let sends = b.pass(20, &[target(A, FULL)], false);
        assert_eq!(sends.len(), 1, "the stale left resize must be replaced");
        assert!(!sends[0].moved && sends[0].resized);
        b.schedule.resize_requested(A, FULL, b.at(20));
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
}
