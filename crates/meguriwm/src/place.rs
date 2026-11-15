//! Puts tiled windows at their targets: the position through the Dock bridge
//! (WindowServer moves the window; the app needs not cooperate), then the size
//! through the app's AX thread. The bridge runs on its own thread ([`bridge`]); a
//! window's resize is handed to the AX thread only once the bridge reports it moved,
//! so the window is at its new origin first. The AX thread also tells the app that
//! origin right before the size, since the app has not seen the move
//! (`examples/move_resize.rs`: without that, a window grown after moving up is cut
//! at the bottom of the screen; with it, 20 of 20, also with the app's main thread
//! stalled).
//!
//! With animations, the window's look moves and its frame does not: WindowServer
//! shows it at a rectangle by scaling its current buffer there with its transform
//! (the bridge's `UPDATE`). A send moves the window to its target's origin and shows
//! it where it was, in one transaction, so nothing jumps; the resize follows as
//! above. Every display frame ([`Placer::frame`]) then shows each moving window
//! where its [`Motion`] has it, and once the motion ends, resets the transform: the
//! window is then shown at its own frame, which by then is the target unless the app
//! is still resizing. Frames never touch AX or the app, and the bridge reads the
//! windows' current sizes itself, so a resize landing mid-way only changes the
//! scale. Only the look is ever animated, so the frames the core sees, the targets
//! and the retries below are the same as without animations; a retry itself starts
//! no motion, and is placed as without them.
//!
//! A window can have a companion: a window of this process drawn around it (its
//! border, [`crate::border`]). Every frame shows the companion with its window, in
//! the same update, scaled as the window is so that it keeps to the window's edge.
//! When a window is reset, its companion is put back around the window's own frame
//! on the companion's own connection ([`Companions::settle`]); once that is done
//! ([`Placer::companion_settled`]), the next frame resets the companion too, which
//! changes nothing on screen but has the bridge forget it as shown. Resetting it
//! before would show it at its old frame for a moment.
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
//!
//! A window parked in a corner by a workspace switch, or brought back from it, is
//! placed without a motion ([`meguri_core::workspace`]).
//!
//! While a resize drag goes on ([`Follow::Drag`]), nothing is sent: the windows
//! whose targets change are only shown there, with their companions, and keep their
//! frames, so neither the apps nor the borders have to keep up with the pointer.
//! When it ends ([`Follow::Release`]), they go to their targets as above, but are
//! shown at them meanwhile instead of moving there, until they get there (or
//! [`HOLD`] passes). Without animations they follow the drag with their frames.
//!
//! A window carried by a move drag ([`Follow::Move`]) is not sent either: it is only
//! shown at its target, which follows the pointer at the window's own size, so only
//! its look moves. The other windows are placed as without a drag, and the press of
//! the drag holds nothing back (the caller gives none). When it is let go (the
//! pass's `dropped`, whatever drag the same pass starts), it moves from where it is
//! shown to its new target as any window does, or, let go where it floats, stays
//! shown there until it gets there.
//! Without animations, it follows the pointer with its frame. When it is picked up,
//! it comes to the front with its companion right above it ([`Placer::raise`]).
//!
//! The app's resize then shows with the old scale until the reset: a frame too
//! large or too small. With a stand-in thread ([`crate::cover`]), a picture of each
//! window the drag holds is taken, and every frame from then on shows it over the
//! window, at the same rectangle. Once the drag has ended and the window's resize is
//! due, a frame shows the window at a point under its stand-in, and only then is the
//! resize handed to the app. The frame that shows the window at its own frame again
//! takes the stand-in away. A window just brought on screen shows some frames late,
//! so the window is hidden only once its stand-in has been over it for
//! [`COVER_SETTLE`].

use crate::{
    bridge::{self, Reply, Request},
    core::Inbox,
    cover,
    observe::app::AppHandle,
};
use meguri_core::{
    Animation, Motion, Pid, Point, Rect, Size, Target, WindowId, World, border, workspace::hidden,
};
use meguri_dock::{DockClient, MAX_SHOWN, Move, MoveStatus, Show, WindowUpdate};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, mpsc},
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
/// A wakeup this close to its deadline counts as due: run-loop timers can fire a
/// little early, and a due check that misses would wait for the next event.
const DUE_TOLERANCE: Duration = Duration::from_millis(1);
/// How long frames may stop while windows move before the core shows them itself.
const CLOCK_SLACK: Duration = Duration::from_millis(50);
/// Resets of one window the bridge could not apply (one query can miss a window
/// that is still there) before it is left as it is.
const RESET_ATTEMPTS: u32 = 3;
/// How long a window is shown at its target after a drag, if it does not get there
/// (its app keeps another size, or is slow): then it is shown at its own frame.
const HOLD: Duration = SETTLE;
/// How long a stand-in is over its window before the window may be hidden under
/// it: a window just ordered in shows a few frames later, and hiding the window
/// before would leave a hole (`docs/development/animation.md`).
const COVER_SETTLE: Duration = Duration::from_millis(50);

/// How a pass stands to a drag ([`Placer::apply`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Follow {
    #[default]
    No,
    /// A resize drag goes on: windows are only shown at their targets.
    Drag,
    /// The resize drag just ended: windows go to their targets without a motion,
    /// shown there until they get there.
    Release,
    /// A move drag carries this window: it is only shown at its target, and the
    /// others are placed as without a drag.
    Move(WindowId),
}

impl Follow {
    /// The window a move drag carries.
    fn carried(self) -> Option<WindowId> {
        match self {
            Follow::Move(id) => Some(id),
            _ => None,
        }
    }
}

/// A window shown at a rectangle without a motion: while a drag resizes or carries
/// it, and after, until it gets there.
#[derive(Clone, Copy, Debug)]
struct Held {
    rect: Rect,
    /// When the drag ended; `None` while it goes on.
    released: Option<Instant>,
    /// What the last frame showed: the rectangle, the window's size it was scaled
    /// from (the bridge reads it), and the companion. Unchanged, nothing is sent.
    shown: Option<(Rect, Option<Size>, Option<Companion>)>,
}

/// The stand-in of a held window ([`crate::cover`]).
#[derive(Clone, Copy, Debug)]
struct Cover {
    stand: Stand,
    /// Where the last frame showed the stand-in. Unchanged, nothing is sent.
    shown: Option<Rect>,
}

/// How far a stand-in is. The frames bring it over its window, show it with the
/// window, and take it away, each in the transaction that shows the window: only
/// there do two processes' windows change together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stand {
    /// Asked of the stand-in thread, as its `ask`th.
    Asked(u64),
    /// Made, off screen: the next frame brings it over the window.
    Made(u32),
    /// The frame `batch` brings it over the window.
    Coming(u32, u64),
    /// Over the window since the frame that brought it was answered.
    Over(u32, Instant),
    /// The frame `batch` shows the window at a point under it.
    Hiding(u32, u64),
    /// The window is shown at a point under it: its resize may go to the app.
    Hidden(u32),
}

impl Stand {
    fn stand_in(self) -> Option<u32> {
        match self {
            Stand::Asked(_) => None,
            Stand::Made(w)
            | Stand::Coming(w, _)
            | Stand::Over(w, _)
            | Stand::Hiding(w, _)
            | Stand::Hidden(w) => Some(w),
        }
    }

    /// Whether the window is shown at a point under it, or a frame on its way shows
    /// it there.
    fn hides(self) -> bool {
        matches!(self, Stand::Hiding(..) | Stand::Hidden(_))
    }
}

/// A stand-in taken away: the next frame orders it out along with whatever shows
/// its window again, and once that is answered, it is destroyed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leave {
    /// Until the next frame goes out.
    Next,
    /// Until the frame `batch` is answered.
    Answer(u64),
}

/// A window of this process that goes along with a placed window (its border).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Companion {
    pub window: u32,
    /// The size of the window it was last drawn around, and how far it reaches out
    /// on every side.
    pub drawn: Size,
    pub by: f64,
}

/// The companions of placed windows.
pub trait Companions {
    /// The companion of `id`, if it has one that is shown.
    fn companion(&self, id: WindowId) -> Option<Companion>;
    /// `id` is being shown at its own frame `frame` again: put its companion back
    /// around that frame. Returns whether that is reported later
    /// ([`Placer::companion_settled`]); if not, the companion is reset at once.
    fn settle(&mut self, id: WindowId, frame: Rect) -> bool;
}

/// No companions.
impl Companions for () {
    fn companion(&self, _: WindowId) -> Option<Companion> {
        None
    }

    fn settle(&mut self, _: WindowId, _: Rect) -> bool {
        false
    }
}

/// The companions there are, if any.
impl<C: Companions> Companions for Option<C> {
    fn companion(&self, id: WindowId) -> Option<Companion> {
        self.as_ref()?.companion(id)
    }

    fn settle(&mut self, id: WindowId, frame: Rect) -> bool {
        self.as_mut().is_some_and(|c| c.settle(id, frame))
    }
}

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
    /// Animations ran until every window was shown at its own frame again.
    Animated(Animations),
}

/// What animations did, from the first motion until every window was reset.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Animations {
    /// Motions started, and motions that changed course on the way.
    pub started: u32,
    pub retargeted: u32,
    /// Frames sent, and display frames skipped because the last frame was still with
    /// the bridge.
    pub frames: u32,
    pub skipped: u32,
    /// The longest a frame took, from sending it until the bridge answered.
    pub slowest: Duration,
    pub took: Duration,
    /// A press on a moving window or the bridge going down ended a motion early.
    pub cut: bool,
}

/// A send decided by [`Schedule::plan`]: what to do to one window.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Order {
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
    /// `carried` is a window shown where a drag carries it: nothing is sent to it
    /// until it is let go.
    #[allow(clippy::too_many_arguments)]
    fn plan(
        &mut self,
        targets: &[Target],
        frame: impl Fn(WindowId) -> Option<Rect>,
        dragging: bool,
        carried: Option<WindowId>,
        now: Instant,
        sends: &mut Vec<Order>,
        out: &mut Vec<Placed>,
    ) {
        self.sent
            .retain(|id, _| targets.iter().any(|t| t.id == *id));
        self.drag_check = None;
        for t in targets {
            if carried == Some(t.id) {
                if let Some(s) = self.sent.get_mut(&t.id) {
                    s.deadline = None;
                }
                continue;
            }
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
            sends.push(Order {
                pid: t.pid,
                id: t.id,
                frame: t.frame,
                moved,
                resized,
                attempt,
            });
        }
    }

    /// Whether `frame` is still the target of `id`: a resize decided before a move
    /// completed is dropped if the layout moved on meanwhile.
    fn is_target(&self, id: WindowId, frame: Rect) -> bool {
        self.sent
            .get(&id)
            .is_some_and(|s| s.target.approx_eq(&frame, EPSILON))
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
    link: Link,
    /// The bridge is reachable; while not, nothing is planned and passes wait for
    /// [`Reply::Up`].
    up: bool,
    /// The bridge can update windows, which a raise needs ([`Placer::raise`]).
    raises: bool,
    /// A pass is due at once (the bridge came back).
    kick: bool,
    /// Pids last sent to the bridge thread.
    managed: Option<Vec<i32>>,
    schedule: Schedule,
    next_batch: u64,
    /// Moves and updates handed to the bridge thread and not answered yet, in order.
    in_flight: VecDeque<(u64, Vec<Order>)>,
    /// How windows animate; `None` places them at once.
    animation: Option<Animation>,
    /// How this pass stands to a drag.
    follow: Follow,
    /// The window a move drag let go of in this pass: it goes to its target from
    /// where it is shown.
    dropped: Option<WindowId>,
    motions: HashMap<WindowId, Motion>,
    /// Windows shown at a rectangle while a drag resizes or carries them, and after
    /// it until they get there.
    held: HashMap<WindowId, Held>,
    /// Windows shown elsewhere whose motion ended; the next frame resets them.
    resets: Vec<WindowId>,
    /// Resets the bridge could not apply yet, per window (or companion).
    reset_failures: HashMap<WindowId, u32>,
    /// Companions the bridge shows elsewhere, per window: reset once the window is.
    companions: HashMap<WindowId, u32>,
    /// Companions of windows that were reset, until they are back around them.
    settling: HashMap<WindowId, u32>,
    /// Whether held windows get stand-ins ([`Placer::enable_covers`]).
    covering: bool,
    covers: HashMap<WindowId, Cover>,
    /// Resizes that wait for their window to be under its stand-in.
    waiting: HashMap<WindowId, Order>,
    /// Resizes no longer waiting, handed to the apps by [`Placer::resize_unblocked`].
    unblocked: Vec<Order>,
    /// Stand-ins of windows shown again, until they go.
    leaving: Vec<(u32, Leave)>,
    /// What the stand-in thread is to do ([`Placer::take_cover_ops`]).
    cover_ops: Vec<cover::Op>,
    /// Stand-ins asked of the thread so far: an answer to an older ask is not the
    /// one a window waits for.
    asks: u64,
    /// Resizes handed to the apps, for the tests.
    #[cfg(test)]
    resizes: Vec<(WindowId, Rect)>,
    /// The frame with the bridge thread: its batch and when it was sent.
    frame: Option<(u64, Instant)>,
    /// When a frame was last sent or a motion last started.
    last_frame: Instant,
    /// The animations since every window was last shown at its own frame.
    stats: Animations,
    began: Option<Instant>,
    // Reused buffers.
    sends: Vec<Order>,
    spare_orders: Vec<Vec<Order>>,
    spare_moves: Vec<(Vec<Move>, Vec<MoveStatus>)>,
    spare_updates: Vec<(Vec<WindowUpdate>, Vec<MoveStatus>)>,
}

enum Link {
    /// Connected and checked; the thread starts with the core.
    Ready(DockClient),
    Running(mpsc::Sender<Request>),
    Gone,
}

impl Placer {
    /// `dock` must have passed [`bridge::check`], and, with an `animation`, be able
    /// to update windows ([`meguri_dock::DockInfo::can_update`]).
    pub fn new(dock: DockClient, animation: Option<Animation>) -> Self {
        let raises = dock.hello().can_update();
        Self {
            raises,
            ..Self::with_link(Link::Ready(dock), animation)
        }
    }

    fn with_link(link: Link, animation: Option<Animation>) -> Self {
        Self {
            link,
            up: true,
            raises: true,
            kick: false,
            managed: None,
            schedule: Schedule::default(),
            next_batch: 0,
            in_flight: VecDeque::new(),
            animation,
            follow: Follow::No,
            dropped: None,
            motions: HashMap::new(),
            held: HashMap::new(),
            resets: Vec::new(),
            reset_failures: HashMap::new(),
            companions: HashMap::new(),
            settling: HashMap::new(),
            covering: false,
            covers: HashMap::new(),
            waiting: HashMap::new(),
            unblocked: Vec::new(),
            leaving: Vec::new(),
            cover_ops: Vec::new(),
            asks: 0,
            #[cfg(test)]
            resizes: Vec::new(),
            frame: None,
            last_frame: Instant::now(),
            stats: Animations::default(),
            began: None,
            sends: Vec::new(),
            spare_orders: Vec::new(),
            spare_moves: Vec::new(),
            spare_updates: Vec::new(),
        }
    }

    /// A placer without a bridge, for tests of the reply handling.
    #[cfg(test)]
    fn detached(animation: Option<Animation>) -> Self {
        Self::with_link(Link::Gone, animation)
    }

    /// A placer without animations whose bridge thread is `bridge`, for tests
    /// elsewhere in the crate.
    #[cfg(test)]
    pub(crate) fn linked(bridge: mpsc::Sender<Request>) -> Self {
        Self::with_link(Link::Running(bridge), None)
    }

    /// Starts the bridge thread, which replies through `inbox`.
    pub fn start(&mut self, inbox: Arc<Inbox>) -> std::io::Result<()> {
        if let Link::Ready(dock) = std::mem::replace(&mut self.link, Link::Gone) {
            self.link = Link::Running(bridge::spawn(dock, inbox)?);
        }
        Ok(())
    }

    pub fn animates(&self) -> bool {
        self.animation.is_some()
    }

    /// Animates with `animation` from now on, if it animates at all. Motions under
    /// way take its timing as they go.
    pub fn set_animation(&mut self, animation: Animation) {
        if self.animation.is_some() {
            self.animation = Some(animation);
        }
    }

    /// Places windows at once from now on (no frame clock).
    pub fn stop_animating(&mut self) {
        self.animation = None;
        self.cut();
        self.drop_covers();
    }

    /// Covers held windows with stand-ins from now on: the core has a stand-in
    /// thread, which takes [`Placer::take_cover_ops`].
    pub fn enable_covers(&mut self) {
        self.covering = true;
    }

    /// No more stand-ins: the thread is gone. The ones the bridge shows still go
    /// with it, so that it no longer counts them as shown.
    pub fn disable_covers(&mut self) {
        self.covering = false;
        let covered: Vec<WindowId> = self.covers.keys().copied().collect();
        for id in covered {
            self.uncover(id);
        }
        self.cover_ops.clear();
    }

    /// What the stand-in thread is to do since last asked.
    pub fn take_cover_ops(&mut self) -> Vec<cover::Op> {
        std::mem::take(&mut self.cover_ops)
    }

    fn send(&mut self, request: Request) -> bool {
        let sent = match &self.link {
            Link::Running(tx) => tx.send(request).is_ok(),
            _ => false,
        };
        if !sent && !matches!(self.link, Link::Gone) {
            eprintln!("meguriwm: the Dock bridge thread is gone; windows are no longer placed");
            self.link = Link::Gone;
        }
        if !sent {
            self.went_down();
        }
        sent
    }

    fn batch(&mut self) -> u64 {
        self.next_batch += 1;
        self.next_batch
    }

    /// Brings `id` to the front of its level, with its companion right above it, in
    /// one transaction: Hyprland raises the window a drag picks up.
    /// [`meguri_sys::process::focus_window`] makes it key, but may leave it where it
    /// is among the windows of an app already in front. A window no longer on screen
    /// by then (minimized, or hidden with its app) is left out by the bridge, so
    /// nothing waits for the answer.
    pub fn raise(&mut self, id: WindowId, companion: Option<Companion>) {
        self.raise_all(&[(id, companion)]);
    }

    /// Brings `windows` to the front in that order (the last ends up in front), each
    /// with its companion right above it, in one transaction ([`Placer::raise`]).
    pub fn raise_all(&mut self, windows: &[(WindowId, Option<Companion>)]) {
        if !self.up || !self.raises || windows.is_empty() {
            return;
        }
        let (mut updates, statuses) = self.spare_updates.pop().unwrap_or_default();
        updates.clear();
        for &(id, companion) in windows {
            updates.push(WindowUpdate {
                window: id.0,
                move_to: None,
                show: Show::Raise,
            });
            if let Some(c) = companion {
                updates.push(WindowUpdate {
                    window: c.window,
                    move_to: None,
                    show: Show::Over { window: id.0 },
                });
            }
        }
        let batch = self.batch();
        self.send(Request::Update {
            batch,
            updates,
            verify: false,
            statuses,
        });
    }

    /// Sends the targets that windows have not reached. `pids` are the processes in
    /// scope; nothing outside them is ever moved (the bridge checks again).
    ///
    /// Without animations, windows that only change size are resized at once; the
    /// others once the bridge reports their move ([`Placer::reply`]). With them,
    /// every window moves and is shown where it was, in one update; it is resized
    /// once that is back, and the frames ([`Placer::frame`]) take it to the target.
    /// `follow` says how the pass stands to a drag: during a resize, windows are
    /// only shown at their targets, and when it ends, they go there without a
    /// motion, as Hyprland's follow a drag; a move drag shows only the window it
    /// carries. `dropped` is the window a move drag let go of since the last pass,
    /// even if another drag began since. `press` is the pointer while the left
    /// button is held for someone else's drag (an app's, or one of its windows'):
    /// sends wait for its release.
    #[allow(clippy::too_many_arguments)]
    pub fn apply(
        &mut self,
        world: &World,
        targets: &[Target],
        pids: &[i32],
        apps: &HashMap<Pid, AppHandle>,
        now: Instant,
        follow: Follow,
        dropped: Option<WindowId>,
        press: Option<Point>,
        out: &mut Vec<Placed>,
    ) {
        self.follow = follow;
        self.dropped = dropped;
        self.apply_at(world, targets, pids, apps, now, press, out);
        self.follow = Follow::No;
        self.dropped = None;
    }

    /// [`Placer::apply`] with `self.follow` and `self.dropped` set.
    #[allow(clippy::too_many_arguments)]
    fn apply_at(
        &mut self,
        world: &World,
        targets: &[Target],
        pids: &[i32],
        apps: &HashMap<Pid, AppHandle>,
        now: Instant,
        press: Option<Point>,
        out: &mut Vec<Placed>,
    ) {
        self.kick = false;
        if !self.up {
            return;
        }
        if self.managed.as_deref() != Some(pids) && self.send(Request::Manage(pids.to_vec())) {
            self.managed = Some(pids.to_vec());
        }
        let mut sends = std::mem::take(&mut self.sends);
        sends.clear();
        // A resize drag shown by transforms holds every send back until it ends; a
        // move drag only the window it carries, while there is room to show it.
        let shows_drag = self.follow == Follow::Drag && self.animation.is_some();
        // The carried window is shown with its companion.
        let carried = self.follow.carried().filter(|id| {
            self.animation.is_some() && (self.held.contains_key(id) || self.room_for(2))
        });
        self.schedule.plan(
            targets,
            |id| world.window(id).map(|w| w.frame),
            press.is_some() || shows_drag,
            carried,
            now,
            &mut sends,
            out,
        );
        match self.animation {
            Some(animation) => {
                if let Some(press) = press {
                    self.release(press, &animation, now, |id| {
                        world.window(id).map(|w| w.frame)
                    });
                }
                self.hold(world, targets, carried, now);
                self.steer(targets, &sends, &animation, now, |id| {
                    world.window(id).map(|w| w.frame)
                });
                self.animate(world, &sends, &animation, apps, now, out);
            }
            None => self.place(&sends, apps, now, out),
        }
        self.sends = sends;
        self.resize_unblocked(apps, now);
    }

    /// Moves windows at once, then resizes them ([`Placer::reply`]).
    fn place(
        &mut self,
        sends: &[Order],
        apps: &HashMap<Pid, AppHandle>,
        now: Instant,
        out: &mut Vec<Placed>,
    ) {
        let (mut moves, statuses) = self.spare_moves.pop().unwrap_or_default();
        let mut moved = self.spare_orders.pop().unwrap_or_default();
        moves.clear();
        moved.clear();
        for s in sends {
            if s.moved {
                moves.push(Move {
                    window: s.id.0,
                    x: s.frame.origin.x,
                    y: s.frame.origin.y,
                });
                moved.push(*s);
            } else {
                out.push(s.placed());
                self.resize(s, apps, now);
            }
        }
        if moves.is_empty() {
            self.spare_moves.push((moves, statuses));
            self.spare_orders.push(moved);
            return;
        }
        let batch = self.batch();
        if self.send(Request::Move {
            batch,
            moves,
            statuses,
        }) {
            self.in_flight.push_back((batch, moved));
        } else {
            for s in &moved {
                self.schedule.forget(s.id);
            }
        }
    }

    /// Ends the motions of windows under `press`, the pointer while the left button
    /// is held: one may be a drag, which moves the window itself, and a window shown
    /// where its motion has it would not follow the mouse. A window is under the
    /// pointer if its frame (`frame`) or where it is shown at `at` contains it. A
    /// press anywhere else, as in another app, leaves the motions alone.
    fn release(
        &mut self,
        press: Point,
        animation: &Animation,
        at: Instant,
        frame: impl Fn(WindowId) -> Option<Rect>,
    ) {
        let resets = &mut self.resets;
        let stats = &mut self.stats;
        self.motions.retain(|id, motion| {
            let under = motion.at(animation, at).contains(press)
                || frame(*id).is_some_and(|f| f.contains(press));
            if under {
                resets.push(*id);
                stats.cut = true;
            }
            !under
        });
    }

    /// Keeps the windows a drag resizes shown at their targets. During the drag, a
    /// window whose target is not its frame is held there (one on its way stops
    /// there); once it ends, the held windows are let go of, and are shown at their
    /// own frames again once they get there ([`Placer::frame`]). Windows that left
    /// the targets are shown at their own frames again.
    ///
    /// The window a move drag carries (`carried`) is held at its target too, once
    /// that leaves its frame, and the others are let go of. Let go itself, it moves
    /// from where it is shown to its target, or, shown there already, is let go of
    /// as a resized window is.
    fn hold(&mut self, world: &World, targets: &[Target], carried: Option<WindowId>, now: Instant) {
        let resets = &mut self.resets;
        self.held.retain(|id, _| {
            let kept = targets.iter().any(|t| t.id == *id);
            if !kept {
                resets.push(*id);
            }
            kept
        });
        if let Some(id) = carried
            && let Some(t) = targets.iter().find(|t| t.id == id)
        {
            match self.held.get_mut(&id) {
                Some(h) => {
                    h.rect = t.frame;
                    h.released = None;
                }
                None => {
                    let moved = world
                        .window(id)
                        .is_some_and(|w| !w.frame.approx_eq(&t.frame, EPSILON));
                    if moved && showable(t.frame) {
                        self.show_held(id, t.frame, None);
                    }
                }
            }
        }
        if let Some(id) = self.dropped
            && let Some(t) = targets.iter().find(|t| t.id == id)
            && let Some(h) = self.held.get(&id).filter(|h| h.released.is_none())
            && !h.rect.approx_eq(&t.frame, EPSILON)
            && showable(t.frame)
        {
            let from = h.rect;
            self.held.remove(&id);
            self.motions.insert(id, Motion::new(from, t.frame, now));
            self.stats.started += 1;
            self.began.get_or_insert(now);
            self.last_frame = now;
        }
        if self.follow != Follow::Drag {
            for (id, h) in &mut self.held {
                if carried != Some(*id) {
                    h.released.get_or_insert(now);
                }
            }
            return;
        }
        let displays = world.displays();
        for t in targets {
            if let Some(h) = self.held.get_mut(&t.id) {
                // Held again once this drag moves it (its stand-in goes along); one
                // the last drag let go of goes on to its reset meanwhile. A resize
                // waiting for its old target no longer goes.
                if !h.rect.approx_eq(&t.frame, EPSILON) {
                    h.rect = t.frame;
                    h.released = None;
                    self.waiting.remove(&t.id);
                }
                continue;
            }
            let Some(w) = world.window(t.id) else {
                continue;
            };
            let frame = w.frame;
            // Only windows the drag moves are held: one whose target was sent (on
            // its way, resized slowly, or given up) is left to its placement. A
            // window parked or coming back waits for the drag to end.
            if frame.approx_eq(&t.frame, EPSILON)
                || self.schedule.is_target(t.id, t.frame)
                || !showable(t.frame)
                || hidden(t.frame, displays)
                || hidden(frame, displays)
                || !self.room_for(2 + usize::from(self.covering))
            {
                continue;
            }
            self.show_held(t.id, t.frame, None);
            if self.covering && !self.covers.contains_key(&t.id) {
                self.covers.insert(
                    t.id,
                    Cover {
                        stand: Stand::Asked(self.asks + 1),
                        shown: None,
                    },
                );
                self.asks += 1;
                self.cover_ops.push(cover::Op::Make {
                    id: t.id,
                    ask: self.asks,
                    origin: (frame.origin.x, frame.origin.y),
                    scale: crate::border::scale_at(world, frame),
                    level: w.level,
                });
            }
        }
    }

    /// The window is no longer to be covered: its stand-in goes (with the next
    /// frame, which shows the window again, if it was sent over it), and a resize
    /// waiting for it goes out.
    fn uncover(&mut self, id: WindowId) {
        if let Some(order) = self.waiting.remove(&id) {
            self.unblocked.push(order);
        }
        let Some(c) = self.covers.remove(&id) else {
            return;
        };
        match c.stand {
            // Destroyed when it is made.
            Stand::Asked(_) => {}
            Stand::Made(w) => self.cover_ops.push(cover::Op::Drop {
                stand_in: w,
                order_out: false,
            }),
            Stand::Coming(w, _) | Stand::Over(w, _) | Stand::Hiding(w, _) | Stand::Hidden(w) => {
                self.leaving.push((w, Leave::Next));
            }
        }
    }

    /// Takes every stand-in away at once, without the bridge: the windows are shown
    /// at their own frames (the bridge went down) or no longer animate.
    fn drop_covers(&mut self) {
        let ops = &mut self.cover_ops;
        for (_, c) in self.covers.drain() {
            if let Some(w) = c.stand.stand_in() {
                ops.push(cover::Op::Drop {
                    stand_in: w,
                    order_out: !matches!(c.stand, Stand::Made(_)),
                });
            }
        }
        for (w, _) in self.leaving.drain(..) {
            ops.push(cover::Op::Drop {
                stand_in: w,
                order_out: true,
            });
        }
        self.unblocked
            .extend(self.waiting.drain().map(|(_, order)| order));
    }

    /// A send to a held window that does not resize: the stand-in has nothing to
    /// cover.
    fn cover_send(&mut self, s: &Order) {
        if !s.resized && self.covers.contains_key(&s.id) {
            self.uncover(s.id);
        }
    }

    /// Hands the resize of `s` to the app, or keeps it until the window is hidden
    /// under its stand-in ([`Placer::frame`]).
    fn resize_or_wait(&mut self, s: &Order, apps: &HashMap<Pid, AppHandle>, now: Instant) {
        let waits = s.resized
            && self.held.get(&s.id).is_some_and(|h| h.released.is_some())
            && self
                .covers
                .get(&s.id)
                .is_some_and(|c| !matches!(c.stand, Stand::Hidden(_)));
        if waits {
            self.waiting.insert(s.id, *s);
        } else {
            self.resize(s, apps, now);
        }
    }

    /// The stand-in thread made the stand-in of `id` it was asked for as `ask`.
    pub fn cover_made(&mut self, id: WindowId, ask: u64, stand_in: u32) {
        match self.covers.get_mut(&id) {
            Some(c) if c.stand == Stand::Asked(ask) => c.stand = Stand::Made(stand_in),
            // No longer wanted.
            _ => self.cover_ops.push(cover::Op::Drop {
                stand_in,
                order_out: false,
            }),
        }
    }

    /// The stand-in of `id` asked for as `ask` could not be made: the window goes
    /// uncovered.
    pub fn cover_failed(&mut self, id: WindowId, ask: u64) {
        if self
            .covers
            .get(&id)
            .is_some_and(|c| c.stand == Stand::Asked(ask))
        {
            self.uncover(id);
        }
    }

    /// Hands the apps the resizes that no longer wait for a stand-in, if they are
    /// still the targets.
    pub fn resize_unblocked(&mut self, apps: &HashMap<Pid, AppHandle>, now: Instant) {
        for s in std::mem::take(&mut self.unblocked) {
            if self.schedule.is_target(s.id, s.frame) {
                self.resize(&s, apps, now);
            }
        }
    }

    /// Shows `id` at `rect` from the next frame on, instead of where its motion has
    /// it, or of a reset still owed.
    fn show_held(&mut self, id: WindowId, rect: Rect, released: Option<Instant>) {
        self.motions.remove(&id);
        self.resets.retain(|r| *r != id);
        self.reset_failures.remove(&id);
        self.held.insert(
            id,
            Held {
                rect,
                released,
                shown: None,
            },
        );
    }

    /// Whether the bridge can show one more window elsewhere ([`MAX_SHOWN`]).
    fn room(&self) -> bool {
        self.room_for(1)
    }

    /// Whether the bridge can show `n` more windows elsewhere: a held window can
    /// bring its companion and its stand-in.
    fn room_for(&self, n: usize) -> bool {
        self.motions.len()
            + self.held.len()
            + self.resets.len()
            + self.companions.len()
            + self.settling.len()
            + self.covers.len()
            + self.leaving.len()
            + n
            <= MAX_SHOWN
    }

    /// Ends the motions of windows that left the targets. A motion whose target
    /// changed while its window already has it (`frame`) heads there without a send.
    /// A target that was not sent for another reason (held back while the button is
    /// down) is not the window's yet: its motion keeps heading where the window is.
    fn steer(
        &mut self,
        targets: &[Target],
        sends: &[Order],
        animation: &Animation,
        now: Instant,
        frame: impl Fn(WindowId) -> Option<Rect>,
    ) {
        let resets = &mut self.resets;
        let stats = &mut self.stats;
        self.motions.retain(|id, motion| {
            let Some(t) = targets.iter().find(|t| t.id == *id) else {
                resets.push(*id);
                return false;
            };
            let there = frame(*id).is_some_and(|f| f.approx_eq(&t.frame, EPSILON));
            if there
                && !sends.iter().any(|s| s.id == *id)
                && motion.retarget(animation, t.frame, now)
            {
                stats.retargeted += 1;
            }
            true
        });
    }

    /// Sends the orders as one verified update: each window moves to its target's
    /// origin and is shown where it is now (its frame, or where its motion has it),
    /// and its motion heads for the target. A send of the same target again (the
    /// window did not stay there: the app refused the size or put it back) starts no
    /// new motion, so a correction is not animated once more, and the window is
    /// placed as without animations. So are the windows past [`MAX_SHOWN`] animated
    /// ones.
    fn animate(
        &mut self,
        world: &World,
        sends: &[Order],
        animation: &Animation,
        apps: &HashMap<Pid, AppHandle>,
        now: Instant,
        out: &mut Vec<Placed>,
    ) {
        if sends.is_empty() {
            return;
        }
        let (mut updates, statuses) = self.spare_updates.pop().unwrap_or_default();
        let mut orders = self.spare_orders.pop().unwrap_or_default();
        updates.clear();
        orders.clear();
        let displays = world.displays();
        for s in sends {
            let room = self.room();
            // Parking a window or bringing it back from its corner (a workspace
            // switch) is instant, as in rift: a motion would cross the screen. One
            // still on its way is shown at its target at once, at its own scale, and
            // reset by the next frame.
            let jump = hidden(s.frame, displays)
                || world
                    .window(s.id)
                    .is_some_and(|w| hidden(w.frame, displays));
            if jump
                && (self.motions.remove(&s.id).is_some() | self.held.remove(&s.id).is_some()
                    || self.resets.contains(&s.id))
            {
                if !self.resets.contains(&s.id) {
                    self.resets.push(s.id);
                }
                self.reset_failures.remove(&s.id);
                updates.push(WindowUpdate {
                    window: s.id.0,
                    move_to: s.moved.then_some((s.frame.origin.x, s.frame.origin.y)),
                    show: show_at(s.frame),
                });
                orders.push(*s);
                continue;
            }
            // The end of a drag takes the windows there at once, as Hyprland does:
            // each is shown at its target until it gets there.
            if !jump && self.follow == Follow::Release && room && showable(s.frame) {
                if let Some(h) = self.held.get_mut(&s.id) {
                    h.rect = s.frame;
                } else {
                    self.show_held(s.id, s.frame, Some(now));
                }
            }
            if let Some(h) = self.held.get_mut(&s.id) {
                // Shown at the target already: the move changes nothing on screen.
                h.rect = s.frame;
                self.cover_send(s);
                if !s.moved {
                    out.push(s.placed());
                    self.resize_or_wait(s, apps, now);
                    continue;
                }
                let hidden = self.covers.get(&s.id).is_some_and(|c| c.stand.hides());
                updates.push(WindowUpdate {
                    window: s.id.0,
                    move_to: Some((s.frame.origin.x, s.frame.origin.y)),
                    show: show_at(if hidden { point_in(s.frame) } else { s.frame }),
                });
                orders.push(*s);
                continue;
            }
            let from = match self.motions.get_mut(&s.id) {
                _ if jump => None,
                Some(motion) => {
                    let from = motion.at(animation, now);
                    if motion.retarget(animation, s.frame, now) {
                        self.stats.retargeted += 1;
                    }
                    Some(from)
                }
                None if room && s.attempt == 1 => world
                    .window(s.id)
                    .map(|w| w.frame)
                    .filter(|f| showable(*f))
                    .inspect(|&from| {
                        self.motions.insert(s.id, Motion::new(from, s.frame, now));
                        self.stats.started += 1;
                        self.began.get_or_insert(now);
                        self.last_frame = now;
                    }),
                None => None,
            };
            if from.is_some() {
                // Its frames show it again; a reset still owed would undo the first.
                self.resets.retain(|id| *id != s.id);
                self.reset_failures.remove(&s.id);
            }
            if !s.moved && from.is_none() {
                out.push(s.placed());
                self.resize(s, apps, now);
                continue;
            }
            updates.push(WindowUpdate {
                window: s.id.0,
                move_to: s.moved.then_some((s.frame.origin.x, s.frame.origin.y)),
                show: from.map_or(Show::Keep, show_at),
            });
            orders.push(*s);
        }
        if updates.is_empty() {
            self.spare_updates.push((updates, statuses));
            self.spare_orders.push(orders);
            return;
        }
        let batch = self.batch();
        if self.send(Request::Update {
            batch,
            updates,
            verify: true,
            statuses,
        }) {
            self.in_flight.push_back((batch, orders));
        } else {
            for s in &orders {
                self.schedule.forget(s.id);
            }
        }
    }

    /// Shows every moving window where its motion has it at `at` (when the display
    /// shows the frame), with its companion, and resets the windows whose motion
    /// ended, in one update. A tick while the last frame is still with the bridge is
    /// skipped; the next one shows where the windows are by then. `press` and
    /// `frame` are as for [`Placer::release`].
    pub fn frame(
        &mut self,
        at: Instant,
        press: Option<Point>,
        frame: impl Fn(WindowId) -> Option<Rect>,
        companions: &mut impl Companions,
    ) {
        let Some(animation) = self.animation else {
            return;
        };
        if !self.up || !self.animating() {
            return;
        }
        if self.frame.is_some() {
            self.stats.skipped += 1;
            return;
        }
        if let Some(press) = press {
            self.release(press, &animation, at, &frame);
        }
        let (mut updates, statuses) = self.spare_updates.pop().unwrap_or_default();
        updates.clear();
        let (resets, shown) = (&mut self.resets, &mut self.companions);
        let (covers, waiting) = (&mut self.covers, &self.waiting);
        let mut advanced = None;
        // Held windows: shown where they are held, until they get there once the drag
        // has let go of them, with their stand-ins over them. A window whose resize
        // waits is shown at a point under its stand-in once that has been there
        // for a while. A window, companion or stand-in shown as before at the same
        // scale needs nothing sent.
        self.held.retain(|id, h| {
            let now_frame = frame(*id);
            let there = now_frame.is_some_and(|f| f.approx_eq(&h.rect, EPSILON));
            if h.released.is_some_and(|r| there || at >= r + HOLD) {
                resets.push(*id);
                return false;
            }
            let c = companions.companion(*id);
            let mut cover = covers.get_mut(id);
            let hide = cover.as_ref().is_some_and(|c| match c.stand {
                Stand::Over(_, since) => waiting.contains_key(id) && at >= since + COVER_SETTLE,
                stand => stand.hides(),
            });
            let rect = if hide { point_in(h.rect) } else { h.rect };
            let look = (rect, now_frame.map(|f| f.size), c);
            if h.shown != Some(look) {
                h.shown = Some(look);
                updates.push(WindowUpdate {
                    window: id.0,
                    move_to: None,
                    show: show_at(rect),
                });
                if let Some(c) = c {
                    updates.push(WindowUpdate {
                        window: c.window,
                        move_to: None,
                        show: show_at(border::around(h.rect, c.drawn, c.by)),
                    });
                    shown.insert(*id, c.window);
                }
            }
            // The stand-in comes over the window, then goes along with it.
            if let Some(c) = &mut cover
                && let Some(w) = c.stand.stand_in()
                && c.shown != Some(h.rect)
            {
                let show = match c.stand {
                    Stand::Made(_) => Show::Above {
                        x: h.rect.origin.x,
                        y: h.rect.origin.y,
                        width: h.rect.size.width.max(1.0),
                        height: h.rect.size.height.max(1.0),
                        window: id.0,
                    },
                    _ => show_at(h.rect),
                };
                updates.push(WindowUpdate {
                    window: w,
                    move_to: None,
                    show,
                });
                c.shown = Some(h.rect);
            }
            if let Some(c) = cover
                && (matches!(c.stand, Stand::Made(_)) || hide && !c.stand.hides())
            {
                advanced.get_or_insert_with(Vec::new).push(*id);
            }
            true
        });
        self.motions.retain(|id, motion| {
            if motion.done(&animation, at) {
                resets.push(*id);
                return false;
            }
            let r = motion.at(&animation, at);
            updates.push(WindowUpdate {
                window: id.0,
                move_to: None,
                show: show_at(r),
            });
            if let Some(c) = companions.companion(*id) {
                updates.push(WindowUpdate {
                    window: c.window,
                    move_to: None,
                    show: show_at(border::around(r, c.drawn, c.by)),
                });
                shown.insert(*id, c.window);
            }
            true
        });
        // Stand-ins of windows no longer held go as those are shown again.
        while let Some(&id) = self.covers.keys().find(|id| !self.held.contains_key(id)) {
            self.uncover(id);
        }
        for (w, leave) in &self.leaving {
            if *leave == Leave::Next {
                updates.push(WindowUpdate {
                    window: *w,
                    move_to: None,
                    show: Show::Away,
                });
            }
        }
        for id in self.resets.drain(..) {
            let later = frame(id).is_some_and(|f| companions.settle(id, f));
            updates.push(WindowUpdate {
                window: id.0,
                move_to: None,
                show: Show::Reset,
            });
            if let Some(c) = self.companions.remove(&id) {
                if later {
                    self.settling.insert(id, c);
                } else {
                    updates.push(WindowUpdate {
                        window: c,
                        move_to: None,
                        show: Show::Reset,
                    });
                }
            }
        }
        if updates.is_empty() {
            // Only held windows, shown as they were: the clock runs, so the core
            // owes no frame.
            self.last_frame = Instant::now();
            self.spare_updates.push((updates, statuses));
            return;
        }
        let batch = self.batch();
        let sent = Instant::now();
        if self.send(Request::Update {
            batch,
            updates,
            verify: false,
            statuses,
        }) {
            self.frame = Some((batch, sent));
            self.last_frame = sent;
            self.stats.frames += 1;
            for id in advanced.into_iter().flatten() {
                if let Some(c) = self.covers.get_mut(&id) {
                    c.stand = match c.stand {
                        Stand::Made(w) => Stand::Coming(w, batch),
                        Stand::Over(w, _) => Stand::Hiding(w, batch),
                        stand => stand,
                    };
                }
            }
            for (_, leave) in &mut self.leaving {
                if *leave == Leave::Next {
                    *leave = Leave::Answer(batch);
                }
            }
        }
    }

    /// Moves the windows to `targets` (their origins only), read back, and then has
    /// the bridge thread end the process with `code`. Used when stopping, for the
    /// parked windows. Returns false if the bridge thread is gone; nothing is moved
    /// then.
    pub fn quit(&mut self, targets: &[Target], code: i32) -> bool {
        let moves = targets
            .iter()
            .map(|t| Move {
                window: t.id.0,
                x: t.frame.origin.x,
                y: t.frame.origin.y,
            })
            .collect();
        match &self.link {
            Link::Running(tx) => tx.send(Request::Quit { moves, code }).is_ok(),
            _ => false,
        }
    }

    /// Whether frames are owed: a window moves, is held, or waits for its reset.
    pub fn animating(&self) -> bool {
        !self.motions.is_empty()
            || !self.held.is_empty()
            || !self.resets.is_empty()
            || !self.covers.is_empty()
            || !self.leaving.is_empty()
    }

    /// Whether a held window changed size since it was last shown (`frame` gives
    /// the frames): it is shown at the old scale until the next frame, so that frame
    /// should go out now rather than at the next display frame. That is how a drag's
    /// end lands, when the app resizes the window.
    pub fn held_resized(&self, frame: impl Fn(WindowId) -> Option<Rect>) -> bool {
        self.held.iter().any(|(id, h)| {
            h.shown
                .is_some_and(|(_, size, _)| size != frame(*id).map(|f| f.size))
        })
    }

    /// Whether `id` is shown elsewhere than its frame, or will be until its reset
    /// goes out: its companion must not follow its frame meanwhile.
    pub fn shown_elsewhere(&self, id: WindowId) -> bool {
        self.motions.contains_key(&id) || self.held.contains_key(&id) || self.resets.contains(&id)
    }

    /// The companion of `id` is back around it ([`Companions::settle`]): the next
    /// frame resets it, unless `id` moves again, whose frames show it again.
    pub fn companion_settled(&mut self, id: WindowId) {
        if let Some(c) = self.settling.remove(&id) {
            if self.motions.contains_key(&id) || self.held.contains_key(&id) {
                self.companions.insert(id, c);
            } else {
                self.resets.push(WindowId(c));
            }
        }
    }

    /// When frames are owed without the display link, which stops when its display
    /// sleeps or goes away: [`CLOCK_SLACK`] after the last frame. While the link
    /// runs, every frame moves this later. Nothing while a frame is with the bridge
    /// (its reply wakes the core).
    pub fn frame_deadline(&self) -> Option<Instant> {
        (self.animation.is_some() && self.up && self.frame.is_none() && self.animating())
            .then(|| self.last_frame + CLOCK_SLACK)
    }

    /// Ends every motion and hold: the windows are reset by the next frame.
    fn cut(&mut self) {
        if !self.motions.is_empty() {
            self.stats.cut = true;
        }
        self.resets.extend(self.motions.drain().map(|(id, _)| id));
        self.resets.extend(self.held.drain().map(|(id, _)| id));
    }

    /// The bridge is unreachable. Its connection is gone or going, and the bridge
    /// resets every window a connection showed elsewhere when it closes.
    fn went_down(&mut self) {
        self.up = false;
        if self.animating() {
            self.stats.cut = true;
        }
        self.motions.clear();
        self.held.clear();
        self.resets.clear();
        self.reset_failures.clear();
        self.companions.clear();
        self.settling.clear();
        self.drop_covers();
        self.frame = None;
    }

    fn resize(&mut self, s: &Order, apps: &HashMap<Pid, AppHandle>, now: Instant) {
        #[cfg(test)]
        if s.resized {
            self.resizes.push((s.id, s.frame));
        }
        if s.resized
            && let Some(app) = apps.get(&s.pid)
        {
            app.resize(s.id, s.frame);
            self.schedule.resize_requested(s.id, s.frame, now);
        }
    }

    /// Takes a reply of the bridge thread: resizes the windows that moved (after
    /// the move, so the window is at the new origin; a window that did not move
    /// keeps its old origin, and growing it there could push it off the screen).
    /// Moves the bridge could not send are forgotten as sent, so they go out afresh
    /// once it is back: the failure is not the window's attempt. A window that could
    /// not move or be shown ends its motion.
    pub fn reply(
        &mut self,
        reply: Reply,
        apps: &HashMap<Pid, AppHandle>,
        now: Instant,
        out: &mut Vec<Placed>,
    ) {
        match reply {
            Reply::Up => {
                self.up = true;
                self.kick = true;
            }
            Reply::Moved {
                batch,
                moves,
                statuses,
            } => {
                if let Some(orders) = self.answered(batch) {
                    self.placed(&orders, &statuses, apps, now, out);
                    self.spare_orders.push(orders);
                }
                self.spare_moves.push((moves, statuses));
            }
            Reply::Updated {
                batch,
                updates,
                statuses,
            } => {
                if self.frame.is_some_and(|(b, _)| b == batch) {
                    self.framed(batch, &updates, &statuses, now);
                } else if let Some(orders) = self.answered(batch) {
                    self.placed(&orders, &statuses, apps, now, out);
                    self.spare_orders.push(orders);
                }
                self.spare_updates.push((updates, statuses));
            }
        }
        self.resize_unblocked(apps, now);
        self.finish(now, out);
    }

    fn answered(&mut self, batch: u64) -> Option<Vec<Order>> {
        let index = self.in_flight.iter().position(|(b, _)| *b == batch)?;
        self.in_flight.remove(index).map(|(_, orders)| orders)
    }

    fn placed(
        &mut self,
        orders: &[Order],
        statuses: &[MoveStatus],
        apps: &HashMap<Pid, AppHandle>,
        now: Instant,
        out: &mut Vec<Placed>,
    ) {
        for (i, s) in orders.iter().enumerate() {
            match statuses.get(i) {
                None => self.schedule.forget(s.id),
                Some(MoveStatus::Moved) => {
                    out.push(s.placed());
                    if self.schedule.is_target(s.id, s.frame) {
                        self.resize_or_wait(s, apps, now);
                    }
                }
                Some(&status) => {
                    out.push(Placed::MoveFailed { id: s.id, status });
                    if self.motions.remove(&s.id).is_some() | self.held.remove(&s.id).is_some() {
                        self.resets.push(s.id);
                    }
                }
            }
        }
        if statuses.len() < orders.len() {
            // Down until the thread reconnects and says so.
            self.went_down();
        }
    }

    /// The bridge showed a frame. A window it could not show (gone, or its app
    /// left the scope) is reset, which the bridge allows for what it showed. A reset
    /// it could not apply goes out again with the next frames, up to
    /// [`RESET_ATTEMPTS`]; one it refused (not shown by this connection, nor in
    /// scope) does not.
    fn framed(
        &mut self,
        batch: u64,
        updates: &[WindowUpdate],
        statuses: &[MoveStatus],
        now: Instant,
    ) {
        if let Some((_, sent)) = self.frame.take() {
            self.stats.slowest = self.stats.slowest.max(now.saturating_duration_since(sent));
        }
        let mut refused = None;
        let mut stayed = None;
        for (u, status) in updates.iter().zip(statuses) {
            let id = WindowId(u.window);
            match (u.show, status) {
                // A stand-in that did not come leaves its window shown at a point.
                (Show::Above { window, .. }, status) => {
                    if *status != MoveStatus::Moved {
                        refused.get_or_insert_with(Vec::new).push(WindowId(window));
                    }
                }
                // Destroyed once answered; one the bridge did not take away is
                // ordered out first.
                (Show::Away, MoveStatus::Moved) => {}
                (Show::Away, _) => stayed.get_or_insert_with(Vec::new).push(u.window),
                (Show::At { .. }, MoveStatus::Moved) => {}
                (Show::At { .. }, _) => {
                    if self.motions.remove(&id).is_some() | self.held.remove(&id).is_some() {
                        self.resets.push(id);
                    } else if let Some((&covered, _)) = self
                        .covers
                        .iter()
                        .find(|(_, c)| c.stand.stand_in() == Some(u.window))
                    {
                        refused.get_or_insert_with(Vec::new).push(covered);
                    }
                }
                (_, MoveStatus::Moved | MoveStatus::Refused) => {
                    self.reset_failures.remove(&id);
                }
                (_, MoveStatus::NotApplied | MoveStatus::Failed(_)) => {
                    let failures = self.reset_failures.entry(id).or_insert(0);
                    *failures += 1;
                    if *failures < RESET_ATTEMPTS {
                        self.resets.push(id);
                    } else {
                        self.reset_failures.remove(&id);
                    }
                }
            }
        }
        // Windows now hidden under their stand-ins may be resized. Stand-ins taken
        // away are destroyed.
        let refused = refused.unwrap_or_default();
        let (waiting, unblocked) = (&mut self.waiting, &mut self.unblocked);
        for (id, c) in &mut self.covers {
            if refused.contains(id) {
                continue;
            }
            match c.stand {
                Stand::Coming(w, b) if b == batch => c.stand = Stand::Over(w, now),
                Stand::Hiding(w, b) if b == batch => {
                    c.stand = Stand::Hidden(w);
                    unblocked.extend(waiting.remove(id));
                }
                _ => {}
            }
        }
        for id in refused {
            self.uncover(id);
        }
        let ops = &mut self.cover_ops;
        let stayed = stayed.unwrap_or_default();
        self.leaving.retain(|&(w, leave)| {
            let gone = leave == Leave::Answer(batch);
            if gone {
                ops.push(cover::Op::Drop {
                    stand_in: w,
                    order_out: stayed.contains(&w),
                });
            }
            !gone
        });
        if statuses.len() < updates.len() {
            self.went_down();
        }
    }

    /// Reports the animations once every window is shown at its own frame again.
    fn finish(&mut self, now: Instant, out: &mut Vec<Placed>) {
        if self.animating() || self.frame.is_some() {
            return;
        }
        let mut stats = std::mem::take(&mut self.stats);
        // Frames that only showed held windows started no motion: no animation.
        if let Some(began) = self.began.take() {
            stats.took = now.saturating_duration_since(began);
            out.push(Placed::Animated(stats));
        }
    }

    /// The AX thread finished resizing `id` to `frame`.
    pub fn resized(&mut self, id: WindowId, frame: Rect, now: Instant) {
        self.schedule.resized(id, frame, now);
    }

    /// When the next pass should run without an event: a settle time ends or a drag
    /// holds sends back. Nothing while the bridge is down: its return wakes the core.
    pub fn next_wake(&self, now: Instant) -> Option<Instant> {
        if !self.up {
            return None;
        }
        if self.kick {
            return Some(now);
        }
        self.schedule.wake()
    }

    /// Whether a pass is due at `now`.
    pub fn due(&self, now: Instant) -> bool {
        self.next_wake(now)
            .is_some_and(|at| at <= now + DUE_TOLERANCE)
    }

    /// Whether frames are owed at `now` without the display link.
    pub fn frame_due(&self, now: Instant) -> bool {
        self.frame_deadline()
            .is_some_and(|at| at <= now + DUE_TOLERANCE)
    }
}

/// Whether a frame can be shown: a positive, finite size at a finite origin.
fn showable(r: Rect) -> bool {
    [r.origin.x, r.origin.y, r.size.width, r.size.height]
        .iter()
        .all(|v| v.is_finite())
        && r.size.width > 0.0
        && r.size.height > 0.0
}

/// Shows a window at `r`. A curve that overshoots could take a shrinking size
/// below zero; it is kept at a point at least.
fn show_at(r: Rect) -> Show {
    Show::At {
        x: r.origin.x,
        y: r.origin.y,
        width: r.size.width.max(1.0),
        height: r.size.height.max(1.0),
    }
}

/// A point at the centre of `r`: a window shown there is hidden under a stand-in at
/// `r`, also after its app resizes it (the scale grows by the same factor).
fn point_in(r: Rect) -> Rect {
    let c = r.center();
    Rect::new(c.x - 0.5, c.y - 0.5, 1.0, 1.0)
}

impl Order {
    fn placed(&self) -> Placed {
        Placed::Sent {
            id: self.id,
            frame: self.frame,
            moved: self.moved,
            resized: self.resized,
            attempt: self.attempt,
        }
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

        fn pass(&mut self, ms: u64, targets: &[Target], dragging: bool) -> Vec<Order> {
            let mut sends = Vec::new();
            self.out.clear();
            let now = self.at(ms);
            let frames = &self.frames;
            self.schedule.plan(
                targets,
                |id| frames.get(&id).copied(),
                dragging,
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
    fn moves_the_bridge_could_not_send_wait_for_it_to_come_back() {
        let mut p = Placer::detached(None);
        let t0 = Instant::now();
        let mut sends = Vec::new();
        let mut out = Vec::new();
        p.schedule.plan(
            &[target(A, RIGHT), target(B, RIGHT)],
            |_| Some(FULL),
            false,
            None,
            t0,
            &mut sends,
            &mut out,
        );
        p.in_flight.push_back((7, sends));
        let apps = HashMap::new();
        // A was refused; B was not sent because the bridge went down.
        p.reply(
            Reply::Moved {
                batch: 7,
                moves: Vec::new(),
                statuses: vec![MoveStatus::Refused],
            },
            &apps,
            t0,
            &mut out,
        );
        assert_eq!(
            out,
            [Placed::MoveFailed {
                id: A,
                status: MoveStatus::Refused
            }]
        );
        assert!(!p.schedule.sent.contains_key(&B), "not B's attempt");
        assert!(p.in_flight.is_empty());
        assert_eq!(p.next_wake(t0), None, "no passes until the bridge is back");
        p.reply(Reply::Up, &apps, t0, &mut out);
        assert!(p.due(t0));
    }

    /// A placer that animates, with the requests it sends to the bridge thread.
    fn animated() -> (Placer, mpsc::Receiver<Request>) {
        let (tx, rx) = mpsc::channel();
        let mut p = Placer::with_link(Link::Running(tx), Some(Animation::default()));
        p.managed = Some(vec![10]);
        (p, rx)
    }

    /// A world of app 10 with windows at `frames`.
    fn world(frames: &[(WindowId, Rect)]) -> World {
        use meguri_core::{ActivationPolicy, AppInfo, Event, ServerWindow, WindowTags};
        let mut w = World::new();
        w.apply(Event::AppLaunched {
            app: AppInfo {
                pid: Pid(10),
                bundle_id: None,
                name: "App".into(),
                policy: ActivationPolicy::Regular,
                hidden: false,
            },
            initial: false,
        });
        w.apply(Event::WindowsListed(
            frames.iter().map(|(id, _)| *id).collect(),
        ));
        w.take_reads();
        w.apply(Event::ServerWindows {
            windows: frames
                .iter()
                .map(|&(id, bounds)| ServerWindow {
                    id,
                    pid: Pid(10),
                    bounds,
                    level: 0,
                    alpha: 1.0,
                    parent: None,
                    tags: WindowTags(WindowTags::DOCUMENT | WindowTags::TILE_CAPABLE),
                    on_screen: true,
                    title: None,
                })
                .collect(),
            titles: false,
        });
        for (id, frame) in frames {
            assert_eq!(w.window(*id).map(|w| w.frame), Some(*frame));
        }
        w
    }

    fn update(rx: &mpsc::Receiver<Request>) -> (u64, Vec<WindowUpdate>, bool) {
        match rx.try_recv() {
            Ok(Request::Update {
                batch,
                updates,
                verify,
                ..
            }) => (batch, updates, verify),
            Ok(_) => panic!("not an update"),
            Err(e) => panic!("no request: {e}"),
        }
    }

    fn answer(
        p: &mut Placer,
        batch: u64,
        updates: Vec<WindowUpdate>,
        statuses: Vec<MoveStatus>,
        at: Instant,
    ) -> Vec<Placed> {
        let mut out = Vec::new();
        p.reply(
            Reply::Updated {
                batch,
                updates,
                statuses,
            },
            &HashMap::new(),
            at,
            &mut out,
        );
        out
    }

    fn moved(n: usize) -> Vec<MoveStatus> {
        vec![MoveStatus::Moved; n]
    }

    fn shown(u: &WindowUpdate) -> Rect {
        match u.show {
            Show::At {
                x,
                y,
                width,
                height,
            } => Rect::new(x, y, width, height),
            other => panic!("{other:?} is not a show"),
        }
    }

    #[test]
    fn a_motion_moves_the_window_shows_it_where_it_was_and_frames_take_it_there() {
        let (mut p, rx) = animated();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        let mut out = Vec::new();
        p.apply_at(
            &w,
            &[target(A, RIGHT)],
            &[10],
            &HashMap::new(),
            t0,
            None,
            &mut out,
        );
        let (batch, updates, verify) = update(&rx);
        assert!(verify, "the move is read back before the resize");
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].move_to, Some((RIGHT.origin.x, RIGHT.origin.y)));
        assert_eq!(shown(&updates[0]), FULL);
        assert!(p.animating());
        let placed = answer(&mut p, batch, updates, moved(1), t0);
        assert!(matches!(
            placed[..],
            [Placed::Sent {
                id: A,
                moved: true,
                resized: true,
                ..
            }]
        ));

        // Half way in time, the curve is well past half way.
        p.frame(t0 + Duration::from_millis(400), None, |_| None, &mut ());
        let (batch, updates, verify) = update(&rx);
        assert!(!verify);
        let mid = shown(&updates[0]);
        let k = Animation::default().curve.at(0.5);
        assert!((mid.origin.x - RIGHT.origin.x * k).abs() < 1e-6, "{mid}");
        assert!(mid.size.width < FULL.size.width && mid.size.width > RIGHT.size.width);
        assert!(answer(&mut p, batch, updates, moved(1), t0).is_empty());

        // At the end, the window is shown at its own frame again.
        p.frame(t0 + Duration::from_millis(800), None, |_| None, &mut ());
        let (batch, updates, _) = update(&rx);
        assert_eq!(updates[0].show, Show::Reset);
        assert!(!p.animating());
        let done = answer(
            &mut p,
            batch,
            updates,
            moved(1),
            t0 + Duration::from_millis(801),
        );
        let [Placed::Animated(a)] = done[..] else {
            panic!("{done:?}");
        };
        assert_eq!(
            (a.started, a.retargeted, a.frames, a.skipped, a.cut),
            (1, 0, 2, 0, false)
        );
        assert_eq!(a.took, Duration::from_millis(801));
        assert_eq!(p.frame_deadline(), None);
    }

    /// [`Placer::apply_at`] for app 10 with nothing held down, as `follow` says.
    fn pass(p: &mut Placer, w: &World, targets: &[Target], follow: Follow, at: Instant) {
        pass_dropping(p, w, targets, follow, None, at);
    }

    /// A pass that a move drag's end let `dropped` go in.
    fn pass_dropping(
        p: &mut Placer,
        w: &World,
        targets: &[Target],
        follow: Follow,
        dropped: Option<WindowId>,
        at: Instant,
    ) {
        p.follow = follow;
        p.dropped = dropped;
        p.apply_at(
            w,
            targets,
            &[10],
            &HashMap::new(),
            at,
            None,
            &mut Vec::new(),
        );
        p.follow = Follow::No;
        p.dropped = None;
    }

    fn shows(updates: &[WindowUpdate]) -> Vec<(u32, Show)> {
        updates.iter().map(|u| (u.window, u.show)).collect()
    }

    #[test]
    fn a_drag_only_shows_windows_at_their_targets_and_its_end_sends_them_there() {
        let (mut p, rx) = animated();
        let mut rings = Rings::default();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
        assert!(rx.try_recv().is_err(), "nothing is sent while dragging");
        assert!(p.shown_elsewhere(A) && p.animating());
        p.frame(t0, None, |_| Some(FULL), &mut rings);
        let (batch, updates, verify) = update(&rx);
        assert!(!verify);
        assert_eq!(
            shows(&updates),
            [
                (A.0, show_at(LEFT)),
                (RING, show_at(border::around(LEFT, FULL.size, 2.0)))
            ]
        );
        assert!(updates.iter().all(|u| u.move_to.is_none()));
        answer(&mut p, batch, updates, moved(2), t0);
        // Shown as before: nothing goes out.
        let t1 = t0 + Duration::from_millis(7);
        p.frame(t1, None, |_| Some(FULL), &mut rings);
        assert!(rx.try_recv().is_err());

        // The drag goes on: the window is shown at the new target.
        pass(&mut p, &w, &[target(A, RIGHT)], Follow::Drag, t1);
        assert!(rx.try_recv().is_err());
        p.frame(t1, None, |_| Some(FULL), &mut rings);
        let (batch, updates, _) = update(&rx);
        assert_eq!(shows(&updates)[0], (A.0, show_at(RIGHT)));
        answer(&mut p, batch, updates, moved(2), t1);

        // It ends: the window moves there, still shown there, and is resized.
        let t2 = t1 + Duration::from_millis(7);
        pass(&mut p, &w, &[target(A, RIGHT)], Follow::Release, t2);
        let (batch, updates, verify) = update(&rx);
        assert!(verify);
        assert_eq!(
            updates,
            [WindowUpdate {
                window: A.0,
                move_to: Some((RIGHT.origin.x, RIGHT.origin.y)),
                show: show_at(RIGHT),
            }]
        );
        let placed = answer(&mut p, batch, updates, moved(1), t2);
        assert!(matches!(
            placed[..],
            [Placed::Sent {
                id: A,
                moved: true,
                resized: true,
                attempt: 1,
                ..
            }]
        ));
        assert!(p.motions.is_empty(), "no motion");
        // Moved, not resized yet: shown at the target, scaled from its new size.
        let moved_there = Rect::new(RIGHT.origin.x, 0.0, FULL.size.width, 400.0);
        p.frame(t2, None, |_| Some(moved_there), &mut rings);
        assert!(rx.try_recv().is_err(), "the same size: shown as before");
        let half = Rect::new(RIGHT.origin.x, 0.0, 700.0, 400.0);
        p.frame(t2, None, |_| Some(half), &mut rings);
        let (batch, updates, _) = update(&rx);
        assert_eq!(shows(&updates)[0], (A.0, show_at(RIGHT)));
        answer(&mut p, batch, updates, moved(2), t2);
        // There: shown at its own frame, and its companion settles around it.
        p.frame(t2, None, |_| Some(RIGHT), &mut rings);
        let (batch, updates, _) = update(&rx);
        assert_eq!(shows(&updates), [(A.0, Show::Reset)]);
        assert_eq!(rings.settled, [(A, RIGHT)]);
        let done = answer(&mut p, batch, updates, moved(1), t2);
        assert!(done.is_empty(), "a drag is no animation: {done:?}");
        assert!(!p.shown_elsewhere(A));
    }

    #[test]
    fn the_end_of_a_drag_takes_windows_there_at_once_even_unseen_and_lets_go_after_a_while() {
        let (mut p, rx) = animated();
        let w = world(&[(A, FULL), (B, RIGHT)]);
        let t0 = Instant::now();
        // Pressed, dragged and let go within one pass: B only grows where it is.
        let wide = Rect::new(RIGHT.origin.x, 0.0, 600.0, 400.0);
        pass(
            &mut p,
            &w,
            &[target(A, LEFT), target(B, wide)],
            Follow::Release,
            t0,
        );
        assert!(rx.try_recv().is_err(), "B is resized, A only shrinks");
        assert!(p.shown_elsewhere(A) && p.shown_elsewhere(B));
        assert!(p.motions.is_empty());
        p.frame(t0, None, |id| w.window(id).map(|w| w.frame), &mut ());
        let (batch, updates, _) = update(&rx);
        let mut seen = shows(&updates);
        seen.sort_by_key(|(window, _)| *window);
        assert_eq!(seen, [(A.0, show_at(LEFT)), (B.0, show_at(wide))]);
        answer(&mut p, batch, updates, moved(2), t0);
        // A gets there; B's app keeps its size, and B is let go of after HOLD.
        let there = |id| (id == A).then_some(LEFT).or(Some(RIGHT));
        p.frame(t0 + Duration::from_millis(7), None, there, &mut ());
        let (batch, updates, _) = update(&rx);
        assert_eq!(shows(&updates), [(A.0, Show::Reset)]);
        answer(&mut p, batch, updates, moved(1), t0);
        assert!(p.shown_elsewhere(B));
        p.frame(t0 + HOLD, None, there, &mut ());
        let (_, updates, _) = update(&rx);
        assert_eq!(shows(&updates), [(B.0, Show::Reset)]);
        assert!(!p.animating());
    }

    #[test]
    fn a_held_window_resized_by_its_app_asks_for_a_frame_at_once() {
        let (mut p, rx) = animated();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
        assert!(
            !p.held_resized(|_| Some(FULL)),
            "not shown yet: the clock shows it"
        );
        p.frame(t0, None, |_| Some(FULL), &mut ());
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(1), t0);
        assert!(!p.held_resized(|_| Some(FULL)));
        assert!(p.held_resized(|_| Some(LEFT)));
        assert!(p.held_resized(|_| None), "gone");
    }

    #[test]
    fn a_drag_stops_motions_and_drops_windows_that_leave_the_targets() {
        let (mut p, rx) = animated();
        let w = world(&[(A, FULL), (B, RIGHT)]);
        let t0 = Instant::now();
        p.motions.insert(A, Motion::new(FULL, LEFT, t0));
        pass(
            &mut p,
            &w,
            &[target(A, RIGHT), target(B, RIGHT)],
            Follow::Drag,
            t0,
        );
        assert!(p.motions.is_empty() && p.held.contains_key(&A));
        assert!(!p.held.contains_key(&B), "B stays where it is");
        // A closes during the drag: shown at its own frame again.
        pass(&mut p, &w, &[target(B, RIGHT)], Follow::Drag, t0);
        assert!(p.held.is_empty() && p.resets == [A]);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn without_animations_a_drag_moves_the_windows() {
        let (tx, rx) = mpsc::channel();
        let mut p = Placer::with_link(Link::Running(tx), None);
        p.managed = Some(vec![10]);
        let w = world(&[(A, FULL)]);
        pass(
            &mut p,
            &w,
            &[target(A, RIGHT)],
            Follow::Drag,
            Instant::now(),
        );
        assert!(matches!(rx.try_recv(), Ok(Request::Move { .. })));
        assert!(!p.shown_elsewhere(A));
    }

    #[test]
    fn a_carried_window_is_only_shown_where_the_pointer_has_it_and_goes_on_from_there() {
        let (mut p, rx) = animated();
        let w = world(&[(A, LEFT), (B, RIGHT)]);
        let frames = |id| w.window(id).map(|x| x.frame);
        let t0 = Instant::now();
        // B is picked up: A takes the area as any window goes there; B is only shown
        // where the pointer has it.
        let carried = Rect::new(300.0, 50.0, 500.0, 400.0);
        let targets = [target(A, FULL), target(B, carried)];
        pass(&mut p, &w, &targets, Follow::Move(B), t0);
        let (batch, updates, verify) = update(&rx);
        assert!(verify);
        assert_eq!(shows(&updates), [(A.0, show_at(LEFT))]);
        answer(&mut p, batch, updates, moved(1), t0);
        assert!(p.motions.contains_key(&A) && !p.motions.contains_key(&B));
        assert!(p.shown_elsewhere(B));
        p.frame(t0, None, frames, &mut ());
        let (batch, updates, _) = update(&rx);
        assert!(shows(&updates).contains(&(B.0, show_at(carried))));
        assert!(updates.iter().all(|u| u.move_to.is_none()));
        answer(&mut p, batch, updates, moved(2), t0);

        // It follows the pointer; nothing is sent to it.
        let t1 = t0 + ms(7);
        let further = Rect::new(200.0, 60.0, 500.0, 400.0);
        pass(
            &mut p,
            &w,
            &[target(A, FULL), target(B, further)],
            Follow::Move(B),
            t1,
        );
        assert!(rx.try_recv().is_err());
        p.frame(t1, None, frames, &mut ());
        let (batch, updates, _) = update(&rx);
        assert!(shows(&updates).contains(&(B.0, show_at(further))));
        answer(&mut p, batch, updates, moved(2), t1);

        // Let go of over the left of A: it goes into its tile from where it is shown.
        pass_dropping(
            &mut p,
            &w,
            &[target(A, RIGHT), target(B, LEFT)],
            Follow::No,
            Some(B),
            t1,
        );
        let (batch, updates, _) = update(&rx);
        let b = updates.iter().find(|u| u.window == B.0).unwrap();
        assert_eq!(b.move_to, Some((LEFT.origin.x, LEFT.origin.y)));
        assert_eq!(shown(b), further);
        answer(&mut p, batch, updates, moved(2), t1);
        assert!(p.motions.contains_key(&B) && !p.held.contains_key(&B));
        p.frame(t1 + ms(400), None, frames, &mut ());
        let (_, updates, _) = update(&rx);
        let mid = shown(updates.iter().find(|u| u.window == B.0).unwrap());
        assert!(
            mid.origin.x > 0.0 && mid.origin.x < further.origin.x,
            "{mid}"
        );
    }

    #[test]
    fn a_window_let_go_where_it_floats_is_shown_there_until_it_gets_there() {
        let (mut p, rx) = animated();
        let w = world(&[(A, LEFT)]);
        let t0 = Instant::now();
        let carried = Rect::new(300.0, 50.0, 500.0, 400.0);
        pass(&mut p, &w, &[target(A, carried)], Follow::Move(A), t0);
        assert!(rx.try_recv().is_err());
        pass_dropping(&mut p, &w, &[target(A, carried)], Follow::No, Some(A), t0);
        let (batch, updates, _) = update(&rx);
        assert_eq!(
            updates,
            [WindowUpdate {
                window: A.0,
                move_to: Some((carried.origin.x, carried.origin.y)),
                show: show_at(carried),
            }]
        );
        answer(&mut p, batch, updates, moved(1), t0);
        assert!(p.motions.is_empty(), "no motion");
        p.frame(t0, None, |_| Some(carried), &mut ());
        let (_, updates, _) = update(&rx);
        assert_eq!(shows(&updates), [(A.0, Show::Reset)]);
    }

    /// Let go of and another window picked up in the same pass (or a lost release
    /// before the next press): the window let go of still goes from where it was
    /// shown, and the other is carried.
    #[test]
    fn a_window_let_go_as_another_is_picked_up_goes_on_from_where_it_was_shown() {
        let (mut p, rx) = animated();
        let w = world(&[(A, LEFT), (B, RIGHT)]);
        let frames = |id| w.window(id).map(|x| x.frame);
        let t0 = Instant::now();
        let carried = Rect::new(300.0, 50.0, 500.0, 400.0);
        pass(
            &mut p,
            &w,
            &[target(A, LEFT), target(B, carried)],
            Follow::Move(B),
            t0,
        );
        p.frame(t0, None, frames, &mut ());
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(1), t0);
        let lifted = Rect::new(100.0, 60.0, 495.0, 600.0);
        pass_dropping(
            &mut p,
            &w,
            &[target(A, lifted), target(B, LEFT)],
            Follow::Move(A),
            Some(B),
            t0,
        );
        let (_, updates, _) = update(&rx);
        let b = updates.iter().find(|u| u.window == B.0).unwrap();
        assert_eq!(b.move_to, Some((LEFT.origin.x, LEFT.origin.y)));
        assert_eq!(shown(b), carried);
        assert!(updates.iter().all(|u| u.window != A.0), "A is carried");
        assert!(p.motions.contains_key(&B) && p.held.contains_key(&A));
    }

    /// The bridge shows a carried window only with room for its companion too.
    #[test]
    fn a_window_is_carried_by_its_look_only_with_room_for_its_companion() {
        let (mut p, rx) = animated();
        let w = world(&[(A, LEFT)]);
        let carried = Rect::new(300.0, 50.0, 500.0, 400.0);
        // All but one place taken.
        p.resets
            .extend((0..MAX_SHOWN as u32 - 1).map(|i| WindowId(5000 + i)));
        pass(
            &mut p,
            &w,
            &[target(A, carried)],
            Follow::Move(A),
            Instant::now(),
        );
        assert!(!p.held.contains_key(&A));
        let (_, updates, verify) = update(&rx);
        assert!(verify, "sent as without a drag");
        assert_eq!(
            updates[0].move_to,
            Some((carried.origin.x, carried.origin.y))
        );
    }

    #[test]
    fn a_window_pressed_to_move_is_not_held_until_it_leaves_its_frame() {
        let (mut p, rx) = animated();
        let w = world(&[(A, LEFT)]);
        pass(
            &mut p,
            &w,
            &[target(A, LEFT)],
            Follow::Move(A),
            Instant::now(),
        );
        assert!(rx.try_recv().is_err());
        assert!(!p.animating());
    }

    #[test]
    fn without_animations_a_carried_window_follows_with_its_frame() {
        let (tx, rx) = mpsc::channel();
        let mut p = Placer::with_link(Link::Running(tx), None);
        p.managed = Some(vec![10]);
        let w = world(&[(A, LEFT)]);
        let carried = Rect::new(300.0, 50.0, 500.0, 400.0);
        pass(
            &mut p,
            &w,
            &[target(A, carried)],
            Follow::Move(A),
            Instant::now(),
        );
        let Ok(Request::Move { moves, .. }) = rx.try_recv() else {
            panic!("not a move");
        };
        assert_eq!(
            moves,
            [Move {
                window: A.0,
                x: carried.origin.x,
                y: carried.origin.y
            }]
        );
        assert!(!p.shown_elsewhere(A));
    }

    /// `world` on a display of 1100×500 points, whose corner parks windows at
    /// [`CORNER`].
    fn on_display(frames: &[(WindowId, Rect)]) -> World {
        use meguri_core::{Display, DisplayId, Event, SpaceId};
        let mut w = world(frames);
        w.apply(Event::DisplaysChanged(vec![Display {
            id: DisplayId(1),
            bounds: Rect::new(0.0, 0.0, 1100.0, 500.0),
            visible: Rect::new(0.0, 0.0, 1100.0, 500.0),
            current_space: Some(SpaceId(1)),
            scale: 1.0,
        }]));
        w
    }

    const CORNER: Rect = Rect::new(1099.0, 499.0, 500.0, 400.0);

    #[test]
    fn windows_parked_or_coming_back_from_their_corner_move_without_a_motion() {
        let (mut p, rx) = animated();
        let t0 = Instant::now();
        let mut out = Vec::new();
        let w = on_display(&[(A, RIGHT), (B, CORNER)]);
        p.apply_at(
            &w,
            &[target(A, CORNER), target(B, LEFT)],
            &[10],
            &HashMap::new(),
            t0,
            None,
            &mut out,
        );
        let (_, updates, verify) = update(&rx);
        assert!(verify);
        assert_eq!(
            updates,
            [
                WindowUpdate {
                    window: A.0,
                    move_to: Some((CORNER.origin.x, CORNER.origin.y)),
                    show: Show::Keep,
                },
                WindowUpdate {
                    window: B.0,
                    move_to: Some((LEFT.origin.x, LEFT.origin.y)),
                    show: Show::Keep,
                },
            ]
        );
        assert!(!p.animating());
    }

    #[test]
    fn a_window_parked_on_its_way_is_shown_there_at_once_and_reset() {
        let (mut p, rx) = animated();
        let t0 = Instant::now();
        let mut out = Vec::new();
        let w = on_display(&[(A, LEFT)]);
        p.apply_at(
            &w,
            &[target(A, RIGHT)],
            &[10],
            &HashMap::new(),
            t0,
            None,
            &mut out,
        );
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(1), t0);
        assert!(p.shown_elsewhere(A));
        // Half way there, its workspace is hidden.
        let w = on_display(&[(A, RIGHT)]);
        let mid = t0 + Duration::from_millis(400);
        p.apply_at(
            &w,
            &[target(A, CORNER)],
            &[10],
            &HashMap::new(),
            mid,
            None,
            &mut out,
        );
        let (batch, updates, _) = update(&rx);
        assert_eq!(
            updates,
            [WindowUpdate {
                window: A.0,
                move_to: Some((CORNER.origin.x, CORNER.origin.y)),
                show: show_at(CORNER),
            }]
        );
        answer(&mut p, batch, updates, moved(1), mid);
        // The next frame gives it back its own transform; no motion is left.
        p.frame(
            mid + Duration::from_millis(7),
            None,
            |_| Some(CORNER),
            &mut (),
        );
        let (batch, updates, _) = update(&rx);
        assert_eq!(updates[0].show, Show::Reset);
        let done = answer(&mut p, batch, updates, moved(1), mid);
        assert!(!p.animating());
        let [Placed::Animated(a)] = done[..] else {
            panic!("{done:?}");
        };
        assert_eq!((a.started, a.cut), (1, false));
    }

    /// Companions that record what the placer asked of them.
    #[derive(Default)]
    struct Rings {
        settled: Vec<(WindowId, Rect)>,
    }

    const RING: u32 = 900;

    impl Companions for Rings {
        fn companion(&self, id: WindowId) -> Option<Companion> {
            (id == A).then_some(Companion {
                window: RING,
                drawn: FULL.size,
                by: 2.0,
            })
        }

        fn settle(&mut self, id: WindowId, frame: Rect) -> bool {
            self.settled.push((id, frame));
            id == A
        }
    }

    /// A window picked up comes to the front with its companion right above it, in
    /// one update whose answer nothing waits for. Without a bridge that updates,
    /// nothing goes.
    #[test]
    fn a_raise_brings_the_window_forward_with_its_companion() {
        let (mut p, rx) = animated();
        p.raise(A, Rings::default().companion(A));
        let (batch, updates, verify) = update(&rx);
        assert!(!verify);
        assert_eq!(
            shows(&updates),
            [(A.0, Show::Raise), (RING, Show::Over { window: A.0 })]
        );
        assert!(updates.iter().all(|u| u.move_to.is_none()));
        let mut out = Vec::new();
        let statuses = vec![MoveStatus::NotApplied, MoveStatus::Moved];
        p.reply(
            Reply::Updated {
                batch,
                updates,
                statuses,
            },
            &HashMap::new(),
            Instant::now(),
            &mut out,
        );
        assert!(out.is_empty() && !p.animating() && p.in_flight.is_empty());
        p.raise(B, None);
        assert_eq!(shows(&update(&rx).1), [(B.0, Show::Raise)]);
        p.raises = false;
        p.raise(A, None);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_companion_is_shown_with_its_window_and_reset_with_it_after_settling() {
        let (mut p, rx) = animated();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        let mut out = Vec::new();
        p.apply_at(
            &w,
            &[target(A, RIGHT)],
            &[10],
            &HashMap::new(),
            t0,
            None,
            &mut out,
        );
        let (batch, updates, _) = update(&rx);
        assert_eq!(
            updates.len(),
            1,
            "the start leaves the companion where it is"
        );
        answer(&mut p, batch, updates, moved(1), t0);

        let mut rings = Rings::default();
        let at = t0 + Duration::from_millis(400);
        p.frame(at, None, |_| Some(RIGHT), &mut rings);
        let (batch, updates, _) = update(&rx);
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[1].window, RING);
        assert_eq!(updates[1].move_to, None);
        let window = shown(&updates[0]);
        assert_eq!(shown(&updates[1]), border::around(window, FULL.size, 2.0));
        assert!(p.shown_elsewhere(A) && rings.settled.is_empty());
        // A companion the bridge could not show changes nothing for its window.
        let statuses = vec![MoveStatus::Moved, MoveStatus::Refused];
        assert!(answer(&mut p, batch, updates, statuses, at).is_empty());
        assert!(p.shown_elsewhere(A));

        // The last frame resets the window and has its companion settle around the
        // window's frame; the companion is reset once it has.
        let end = t0 + Duration::from_millis(800);
        p.frame(end, None, |_| Some(RIGHT), &mut rings);
        let (batch, updates, _) = update(&rx);
        assert_eq!(rings.settled, [(A, RIGHT)]);
        assert_eq!(
            updates
                .iter()
                .map(|u| (u.window, u.show))
                .collect::<Vec<_>>(),
            [(A.0, Show::Reset)]
        );
        assert!(!p.shown_elsewhere(A));
        answer(&mut p, batch, updates, moved(1), end);
        assert!(!p.animating(), "nothing owed until the companion settled");
        p.companion_settled(A);
        assert!(p.animating());
        let next = end + Duration::from_millis(7);
        // Frames are those of windows the world knows; a companion is none.
        p.frame(next, None, |id| (id == A).then_some(RIGHT), &mut rings);
        let (batch, updates, _) = update(&rx);
        assert_eq!(
            updates
                .iter()
                .map(|u| (u.window, u.show))
                .collect::<Vec<_>>(),
            [(RING, Show::Reset)]
        );
        answer(&mut p, batch, updates, moved(1), next);
        assert!(!p.animating());
        assert!(p.companions.is_empty() && p.settling.is_empty());
        assert_eq!(
            rings.settled.len(),
            1,
            "a companion's reset settles nothing"
        );
    }

    #[test]
    fn a_companion_settled_while_its_window_moves_again_is_left_to_the_motion() {
        let (mut p, _rx) = animated();
        let t0 = Instant::now();
        p.settling.insert(A, RING);
        p.motions.insert(A, Motion::new(FULL, RIGHT, t0));
        p.companion_settled(A);
        assert!(p.resets.is_empty());
        assert_eq!(p.companions.get(&A), Some(&RING));
        // A window without a companion that settles later has it reset at once.
        p.motions.clear();
        p.companions.insert(B, RING + 1);
        p.resets.push(B);
        let mut rings = Rings::default();
        p.frame(t0, None, |_| Some(LEFT), &mut rings);
        assert!(!p.companions.contains_key(&B) && p.settling.is_empty());
    }

    #[test]
    fn a_companion_reset_the_bridge_could_not_apply_goes_out_again() {
        let (mut p, rx) = animated();
        let mut rings = Rings::default();
        let t0 = Instant::now();
        p.companions.insert(A, RING);
        p.resets.push(A);
        p.frame(t0, None, |_| Some(RIGHT), &mut rings);
        let (batch, updates, _) = update(&rx);
        assert_eq!(updates.len(), 1, "the companion waits for its settling");
        answer(&mut p, batch, updates, moved(1), t0);
        p.companion_settled(A);
        p.frame(t0 + Duration::from_millis(7), None, |_| None, &mut rings);
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, vec![MoveStatus::NotApplied], t0);
        assert_eq!(p.resets, [WindowId(RING)]);
        p.frame(t0 + Duration::from_millis(14), None, |_| None, &mut rings);
        let (_, updates, _) = update(&rx);
        assert_eq!(
            updates
                .iter()
                .map(|u| (u.window, u.show))
                .collect::<Vec<_>>(),
            [(RING, Show::Reset)]
        );
        assert_eq!(rings.settled, [(A, RIGHT)], "only windows are settled");
    }

    #[test]
    fn the_bridge_going_down_forgets_the_companions_it_showed() {
        let (mut p, _rx) = animated();
        p.companions.insert(A, RING);
        p.settling.insert(B, RING + 1);
        p.motions
            .insert(A, Motion::new(FULL, RIGHT, Instant::now()));
        p.went_down();
        assert!(p.companions.is_empty() && p.settling.is_empty() && !p.shown_elsewhere(A));
    }

    #[test]
    fn a_new_target_on_the_way_starts_from_where_the_window_is_shown() {
        let (mut p, rx) = animated();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        let mut out = Vec::new();
        p.apply_at(
            &w,
            &[target(A, RIGHT)],
            &[10],
            &HashMap::new(),
            t0,
            None,
            &mut out,
        );
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(1), t0);
        let t1 = t0 + Duration::from_millis(300);
        let here = p.motions[&A].at(&Animation::default(), t1);
        p.apply_at(
            &w,
            &[target(A, LEFT)],
            &[10],
            &HashMap::new(),
            t1,
            None,
            &mut out,
        );
        let (_, updates, _) = update(&rx);
        // The world still has A at FULL, whose origin LEFT shares: no move.
        assert_eq!(updates[0].move_to, None);
        assert_eq!(shown(&updates[0]), here);
        assert_eq!(p.motions[&A].target(), LEFT);
        assert_eq!(p.stats.retargeted, 1);
    }

    #[test]
    fn a_tick_waits_for_the_last_frame_and_frames_are_owed_without_the_clock() {
        let (mut p, rx) = animated();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        let mut out = Vec::new();
        p.apply_at(
            &w,
            &[target(A, RIGHT)],
            &[10],
            &HashMap::new(),
            t0,
            None,
            &mut out,
        );
        update(&rx);
        assert_eq!(p.frame_deadline(), Some(t0 + CLOCK_SLACK));
        p.frame(t0 + Duration::from_millis(7), None, |_| None, &mut ());
        let (batch, updates, _) = update(&rx);
        assert_eq!(p.frame_deadline(), None, "the reply wakes the core");
        p.frame(t0 + Duration::from_millis(14), None, |_| None, &mut ());
        assert!(rx.try_recv().is_err());
        assert_eq!(p.stats.skipped, 1);
        answer(&mut p, batch, updates, moved(1), t0);
        assert!(p.frame_deadline().is_some());
    }

    #[test]
    fn windows_that_leave_the_targets_and_a_drag_end_their_motions() {
        let (mut p, rx) = animated();
        let w = world(&[(A, FULL), (B, FULL)]);
        let t0 = Instant::now();
        let mut out = Vec::new();
        let both = [target(A, LEFT), target(B, RIGHT)];
        p.apply_at(&w, &both, &[10], &HashMap::new(), t0, None, &mut out);
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(2), t0);
        // B leaves the layout: reset by the next frame; A goes on.
        p.apply_at(&w, &both[..1], &[10], &HashMap::new(), t0, None, &mut out);
        assert!(rx.try_recv().is_err(), "A has its target already");
        p.frame(t0 + Duration::from_millis(7), None, |_| None, &mut ());
        let (batch, updates, _) = update(&rx);
        assert_eq!(updates.len(), 2);
        assert!(
            updates
                .iter()
                .any(|u| u.window == B.0 && u.show == Show::Reset)
        );
        assert!(
            updates
                .iter()
                .any(|u| u.window == A.0 && matches!(u.show, Show::At { .. }))
        );
        answer(&mut p, batch, updates, moved(2), t0);
        // A press elsewhere (another app) leaves A alone; one on A ends its motion
        // at once, wherever A is shown or is.
        let t = t0 + Duration::from_millis(14);
        let away = Point {
            x: 2000.0,
            y: 2000.0,
        };
        p.frame(t, Some(away), |_| Some(LEFT), &mut ());
        let (batch, updates, _) = update(&rx);
        assert!(matches!(
            updates[..],
            [WindowUpdate {
                show: Show::At { .. },
                ..
            }]
        ));
        assert!(!p.stats.cut);
        answer(&mut p, batch, updates, moved(1), t);
        let on = Point { x: 10.0, y: 10.0 };
        p.frame(t, Some(on), |_| None, &mut ());
        let (_, updates, _) = update(&rx);
        assert_eq!(updates.len(), 1);
        assert_eq!((updates[0].window, updates[0].show), (A.0, Show::Reset));
        assert!(p.stats.cut && !p.animating());
    }

    #[test]
    fn a_window_that_could_not_move_or_be_shown_is_reset() {
        let (mut p, rx) = animated();
        let w = world(&[(A, FULL), (B, FULL)]);
        let t0 = Instant::now();
        let mut out = Vec::new();
        let both = [target(A, LEFT), target(B, RIGHT)];
        p.apply_at(&w, &both, &[10], &HashMap::new(), t0, None, &mut out);
        let (batch, updates, _) = update(&rx);
        let b = updates.iter().position(|u| u.window == B.0).unwrap();
        let mut statuses = moved(2);
        statuses[b] = MoveStatus::NotApplied;
        let placed = answer(&mut p, batch, updates, statuses, t0);
        assert!(placed.contains(&Placed::MoveFailed {
            id: B,
            status: MoveStatus::NotApplied
        }));
        assert_eq!(p.resets, [B]);
        p.frame(t0 + Duration::from_millis(7), None, |_| None, &mut ());
        let (batch, updates, _) = update(&rx);
        let a = updates.iter().position(|u| u.window == A.0).unwrap();
        let mut statuses = moved(2);
        statuses[a] = MoveStatus::Refused;
        answer(&mut p, batch, updates, statuses, t0);
        assert!(p.motions.is_empty());
        assert_eq!(p.resets, [A], "reset through what the bridge showed");
    }

    #[test]
    fn the_bridge_going_down_drops_every_motion() {
        let (mut p, rx) = animated();
        let w = world(&[(A, FULL), (B, FULL)]);
        let t0 = Instant::now();
        let mut out = Vec::new();
        p.apply_at(
            &w,
            &[target(A, LEFT), target(B, RIGHT)],
            &[10],
            &HashMap::new(),
            t0,
            None,
            &mut out,
        );
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(2), t0);
        p.frame(t0 + Duration::from_millis(7), None, |_| None, &mut ());
        let (batch, updates, _) = update(&rx);
        // Only the first window was shown before the connection broke.
        let done = answer(&mut p, batch, updates, moved(1), t0);
        assert!(!p.animating() && !p.up);
        assert!(matches!(
            done[..],
            [Placed::Animated(Animations { cut: true, .. })]
        ));
        assert_eq!(p.frame_deadline(), None);
    }

    #[test]
    fn past_the_shown_limit_windows_are_placed_without_a_motion() {
        let (mut p, rx) = animated();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        for i in 0..MAX_SHOWN as u32 {
            p.resets.push(WindowId(1000 + i));
        }
        let mut out = Vec::new();
        p.apply_at(
            &w,
            &[target(A, RIGHT)],
            &[10],
            &HashMap::new(),
            t0,
            None,
            &mut out,
        );
        let (_, updates, _) = update(&rx);
        assert_eq!(updates[0].show, Show::Keep);
        assert_eq!(updates[0].move_to, Some((RIGHT.origin.x, RIGHT.origin.y)));
        assert!(p.motions.is_empty());
    }

    #[test]
    fn a_target_sent_again_is_placed_without_a_new_motion() {
        let (mut p, rx) = animated();
        // The app refuses the size and stays where it was.
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        let mut out = Vec::new();
        let t = [target(A, RIGHT)];
        p.apply_at(&w, &t, &[10], &HashMap::new(), t0, None, &mut out);
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(1), t0);
        let end = t0 + Duration::from_millis(800);
        p.frame(end, None, |_| None, &mut ());
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(1), end);
        assert!(!p.animating());
        let later = t0 + Duration::from_secs(5);
        p.apply_at(&w, &t, &[10], &HashMap::new(), later, None, &mut out);
        let (_, updates, verify) = update(&rx);
        assert!(verify);
        assert_eq!(updates[0].move_to, Some((RIGHT.origin.x, RIGHT.origin.y)));
        assert_eq!(updates[0].show, Show::Keep, "a correction is not animated");
        assert!(!p.animating());
        assert_eq!(p.stats.started, 0);
    }

    #[test]
    fn a_target_held_back_by_a_press_does_not_steer_the_motion() {
        let (mut p, rx) = animated();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        let mut out = Vec::new();
        p.apply_at(
            &w,
            &[target(A, RIGHT)],
            &[10],
            &HashMap::new(),
            t0,
            None,
            &mut out,
        );
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(1), t0);
        // The window is at the target's origin now; a press away from it holds back
        // the next target, which the window does not have.
        let w = world(&[(A, RIGHT)]);
        let away = Point {
            x: 2000.0,
            y: 2000.0,
        };
        let t1 = t0 + Duration::from_millis(100);
        p.apply_at(
            &w,
            &[target(A, LEFT)],
            &[10],
            &HashMap::new(),
            t1,
            Some(away),
            &mut out,
        );
        assert!(rx.try_recv().is_err(), "held back");
        assert_eq!(p.motions[&A].target(), RIGHT);
        assert_eq!(p.stats.retargeted, 0);
        // A target the window already has (the app took that frame itself) needs no
        // send: the motion heads there.
        let w = world(&[(A, LEFT)]);
        p.apply_at(
            &w,
            &[target(A, LEFT)],
            &[10],
            &HashMap::new(),
            t1,
            None,
            &mut out,
        );
        assert!(rx.try_recv().is_err(), "nothing to send");
        assert_eq!(p.motions[&A].target(), LEFT);
        assert_eq!(p.stats.retargeted, 1);
    }

    #[test]
    fn a_reset_the_bridge_could_not_apply_goes_out_again_a_few_times() {
        let (mut p, rx) = animated();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        let mut out = Vec::new();
        p.apply_at(
            &w,
            &[target(A, RIGHT)],
            &[10],
            &HashMap::new(),
            t0,
            None,
            &mut out,
        );
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(1), t0);
        let mut at = t0 + Duration::from_millis(800);
        for (i, status) in [MoveStatus::NotApplied, MoveStatus::Failed(-1)]
            .into_iter()
            .enumerate()
        {
            p.frame(at, None, |_| None, &mut ());
            let (batch, updates, _) = update(&rx);
            assert_eq!((updates[0].window, updates[0].show), (A.0, Show::Reset));
            assert!(answer(&mut p, batch, updates, vec![status], at).is_empty());
            assert_eq!(p.resets, [A], "try {}", i + 1);
            at += Duration::from_millis(7);
        }
        p.frame(at, None, |_| None, &mut ());
        let (batch, updates, _) = update(&rx);
        assert_eq!(updates[0].show, Show::Reset);
        let done = answer(&mut p, batch, updates, vec![MoveStatus::NotApplied], at);
        assert!(matches!(done[..], [Placed::Animated(_)]), "{done:?}");
        assert!(!p.animating() && p.reset_failures.is_empty());

        // A reset the bridge refused (it did not show the window) is not retried.
        p.resets.push(B);
        p.frame(at, None, |_| None, &mut ());
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, vec![MoveStatus::Refused], at);
        assert!(!p.animating() && p.reset_failures.is_empty());
    }

    #[test]
    fn a_resize_after_a_move_is_dropped_when_the_target_moved_on() {
        let mut b = Bench::new(&[(A, FULL)]);
        b.pass(0, &[target(A, RIGHT)], false);
        assert!(b.schedule.is_target(A, RIGHT));
        b.pass(10, &[target(A, LEFT)], false);
        assert!(!b.schedule.is_target(A, RIGHT));
    }

    #[test]
    fn windows_that_left_the_targets_are_forgotten() {
        let mut b = Bench::new(&[(A, FULL), (B, FULL)]);
        b.pass(0, &[target(A, LEFT), target(B, RIGHT)], false);
        b.pass(10, &[target(A, FULL)], false);
        assert!(!b.schedule.sent.contains_key(&B));
        assert_eq!(b.wake_ms(), None, "A already has its target");
    }

    const STAND_IN: u32 = 700;
    const NARROW: Rect = Rect::new(0.0, 0.0, 400.0, 400.0);

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn above(r: Rect, window: WindowId) -> Show {
        Show::Above {
            x: r.origin.x,
            y: r.origin.y,
            width: r.size.width,
            height: r.size.height,
            window: window.0,
        }
    }

    /// Has the next frame go out at `at`, answers it as shown, and returns what it
    /// showed.
    fn tick(
        p: &mut Placer,
        rx: &mpsc::Receiver<Request>,
        at: Instant,
        frame: impl Fn(WindowId) -> Option<Rect>,
    ) -> Vec<(u32, Show)> {
        p.frame(at, None, frame, &mut ());
        let (batch, updates, _) = update(rx);
        let seen = shows(&updates);
        let n = updates.len();
        answer(p, batch, updates, moved(n), at);
        seen
    }

    /// A placer with stand-ins and A, dragged from FULL to LEFT and let go of at the
    /// time returned, hidden under its stand-in with its resize handed out.
    fn covered() -> (Placer, mpsc::Receiver<Request>, World, Instant) {
        let (mut p, rx) = animated();
        p.enable_covers();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
        p.cover_made(A, 1, STAND_IN);
        tick(&mut p, &rx, t0, |_| Some(FULL));
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Release, t0);
        tick(&mut p, &rx, t0 + COVER_SETTLE, |_| Some(FULL));
        assert_eq!(p.covers[&A].stand, Stand::Hidden(STAND_IN));
        assert!(p.waiting.is_empty());
        p.take_cover_ops();
        (p, rx, w, t0)
    }

    #[test]
    fn a_window_resized_after_a_drag_is_hidden_under_its_stand_in_first() {
        let (mut p, rx) = animated();
        p.enable_covers();
        let w = world(&[(A, FULL)]);
        let at_full = |_| Some(FULL);
        let t0 = Instant::now();
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
        assert!(matches!(
            p.take_cover_ops()[..],
            [cover::Op::Make {
                id: A,
                origin: (0.0, 0.0),
                level: 0,
                ..
            }]
        ));
        assert_eq!(tick(&mut p, &rx, t0, at_full), [(A.0, show_at(LEFT))]);

        // Made: the next frame brings it over the window, at the same rectangle, and
        // from then on it goes along.
        p.cover_made(A, 1, STAND_IN);
        let t1 = t0 + ms(7);
        assert_eq!(tick(&mut p, &rx, t1, at_full), [(STAND_IN, above(LEFT, A))]);
        pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t1);
        assert_eq!(
            tick(&mut p, &rx, t1, at_full),
            [(A.0, show_at(NARROW)), (STAND_IN, show_at(NARROW))]
        );

        // Let go: the resize waits for the window to be hidden under the stand-in,
        // once that has been over it for a while.
        pass(&mut p, &w, &[target(A, NARROW)], Follow::Release, t1);
        assert!(rx.try_recv().is_err(), "only resized");
        assert!(p.waiting.contains_key(&A));
        p.frame(t1 + COVER_SETTLE - ms(1), None, at_full, &mut ());
        assert!(rx.try_recv().is_err(), "the stand-in may not show yet");
        assert!(p.resizes.is_empty());
        let t2 = t1 + COVER_SETTLE;
        p.frame(t2, None, at_full, &mut ());
        let (batch, updates, _) = update(&rx);
        assert_eq!(shows(&updates), [(A.0, show_at(point_in(NARROW)))]);
        assert!(p.resizes.is_empty(), "not before the window is hidden");
        answer(&mut p, batch, updates, moved(1), t2);
        assert_eq!(p.resizes, [(A, NARROW)]);

        // The app resized it: it is shown at its own frame as the stand-in goes, in
        // one transaction, and the stand-in is destroyed once that is answered.
        assert_eq!(
            tick(&mut p, &rx, t2, |_| Some(NARROW)),
            [(STAND_IN, Show::Away), (A.0, Show::Reset)]
        );
        assert_eq!(
            p.take_cover_ops(),
            [cover::Op::Drop {
                stand_in: STAND_IN,
                order_out: false
            }]
        );
        assert!(!p.animating());
    }

    #[test]
    fn a_window_without_a_stand_in_is_resized_and_stays_shown() {
        let (mut p, rx) = animated();
        p.enable_covers();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
        p.take_cover_ops();
        // Let go before the stand-in is made: the resize waits for it, until it
        // cannot be made.
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Release, t0);
        assert!(p.waiting.contains_key(&A));
        assert!(p.resizes.is_empty());
        p.cover_failed(A, 1);
        p.resize_unblocked(&HashMap::new(), t0);
        assert!(p.waiting.is_empty() && p.unblocked.is_empty());
        assert_eq!(p.resizes, [(A, LEFT)]);
        assert_eq!(
            tick(&mut p, &rx, t0, |_| Some(FULL)),
            [(A.0, show_at(LEFT))]
        );
        // Made after all: destroyed at once.
        p.cover_made(A, 1, STAND_IN);
        assert_eq!(
            p.take_cover_ops(),
            [cover::Op::Drop {
                stand_in: STAND_IN,
                order_out: false
            }]
        );
    }

    #[test]
    fn a_stand_in_the_bridge_refuses_is_ordered_out_from_here() {
        let (mut p, rx) = animated();
        p.enable_covers();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
        p.take_cover_ops();
        p.cover_made(A, 1, STAND_IN);
        p.frame(t0, None, |_| Some(FULL), &mut ());
        let (batch, updates, _) = update(&rx);
        assert_eq!(
            shows(&updates),
            [(A.0, show_at(LEFT)), (STAND_IN, above(LEFT, A))]
        );
        let refused = vec![MoveStatus::Moved, MoveStatus::Refused];
        answer(&mut p, batch, updates, refused, t0);
        // The window is not covered: its resize goes out at once, and the next frame
        // takes the stand-in away, which the bridge refuses too.
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Release, t0);
        assert!(p.waiting.is_empty());
        p.frame(t0, None, |_| Some(FULL), &mut ());
        let (batch, updates, _) = update(&rx);
        assert_eq!(shows(&updates), [(STAND_IN, Show::Away)]);
        answer(&mut p, batch, updates, vec![MoveStatus::Refused], t0);
        assert_eq!(
            p.take_cover_ops(),
            [cover::Op::Drop {
                stand_in: STAND_IN,
                order_out: true
            }]
        );
    }

    #[test]
    fn a_new_drag_keeps_a_hidden_window_hidden_and_its_stand_in_goes_along() {
        let (mut p, rx, w, t0) = covered();
        let t1 = t0 + COVER_SETTLE + ms(7);
        pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t1);
        assert_eq!(
            tick(&mut p, &rx, t1, |_| Some(LEFT)),
            [
                (A.0, show_at(point_in(NARROW))),
                (STAND_IN, show_at(NARROW))
            ]
        );
        assert!(p.take_cover_ops().is_empty(), "the same stand-in");
    }

    #[test]
    fn a_hidden_window_its_app_does_not_resize_is_shown_again_after_a_while() {
        let (mut p, rx, _, t0) = covered();
        p.frame(t0 + HOLD - ms(1), None, |_| Some(FULL), &mut ());
        assert!(rx.try_recv().is_err());
        assert_eq!(
            tick(&mut p, &rx, t0 + HOLD, |_| Some(FULL)),
            [(STAND_IN, Show::Away), (A.0, Show::Reset)]
        );
        assert!(!p.animating());
    }

    #[test]
    fn the_bridge_going_down_takes_the_stand_ins_away_from_here() {
        let (mut p, rx, _, t0) = covered();
        drop(rx);
        p.frame(t0 + COVER_SETTLE, None, |_| Some(LEFT), &mut ());
        assert_eq!(
            p.take_cover_ops(),
            [cover::Op::Drop {
                stand_in: STAND_IN,
                order_out: true
            }]
        );
        assert!(!p.animating());
    }

    #[test]
    fn stand_ins_the_bridge_shows_go_with_it_when_their_thread_is_gone() {
        let (mut p, rx, _, t0) = covered();
        p.disable_covers();
        assert!(p.take_cover_ops().is_empty());
        assert_eq!(
            tick(&mut p, &rx, t0 + COVER_SETTLE + ms(7), |_| Some(FULL)),
            [(A.0, show_at(LEFT)), (STAND_IN, Show::Away)]
        );
    }

    #[test]
    fn held_windows_shown_as_before_owe_no_frame_while_the_clock_runs() {
        let (mut p, rx) = animated();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
        tick(&mut p, &rx, t0, |_| Some(FULL));
        p.last_frame -= CLOCK_SLACK * 2;
        assert!(p.frame_due(Instant::now()));
        // A display frame that has nothing to send still is one.
        p.frame(t0, None, |_| Some(FULL), &mut ());
        assert!(rx.try_recv().is_err());
        assert!(!p.frame_due(Instant::now()), "no frames owed");
        assert!(p.frame_deadline().is_some(), "until the clock stops");
    }

    #[test]
    fn a_drag_holds_again_only_the_windows_it_moves() {
        // A let go of by the last drag, and hidden: a drag that leaves it where it is
        // does not keep it from its reset.
        let (mut p, rx, w, t0) = covered();
        let t1 = t0 + COVER_SETTLE + ms(7);
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t1);
        assert!(p.held[&A].released.is_some());
        assert_eq!(
            tick(&mut p, &rx, t1, |_| Some(LEFT)),
            [(STAND_IN, Show::Away), (A.0, Show::Reset)]
        );

        // A drag that moves it holds it again, and its resize for the old target no
        // longer goes.
        let (mut p, rx) = animated();
        p.enable_covers();
        let w = world(&[(A, FULL)]);
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
        p.cover_made(A, 1, STAND_IN);
        tick(&mut p, &rx, t0, |_| Some(FULL));
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Release, t0);
        assert!(p.waiting.contains_key(&A));
        pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t0 + ms(7));
        assert!(p.waiting.is_empty() && p.held[&A].released.is_none());
        assert_eq!(
            tick(&mut p, &rx, t0 + COVER_SETTLE, |_| Some(FULL)),
            [(A.0, show_at(NARROW)), (STAND_IN, show_at(NARROW))]
        );
        assert!(
            p.resizes.is_empty(),
            "nothing goes to the app during a drag"
        );
    }

    #[test]
    fn a_drag_leaves_windows_it_does_not_move_to_their_placement() {
        let (mut p, rx) = animated();
        p.enable_covers();
        // B was sent RIGHT and is not there yet (its app is slow, or keeps another
        // size).
        let wide = Rect::new(RIGHT.origin.x, 0.0, 600.0, 400.0);
        let w = world(&[(A, FULL), (B, wide)]);
        let t0 = Instant::now();
        pass(
            &mut p,
            &w,
            &[target(A, FULL), target(B, RIGHT)],
            Follow::No,
            t0,
        );
        while rx.try_recv().is_ok() {}
        assert!(p.motions.contains_key(&B));
        // A drag that moves only A holds only A.
        pass(
            &mut p,
            &w,
            &[target(A, LEFT), target(B, RIGHT)],
            Follow::Drag,
            t0,
        );
        assert!(p.held.contains_key(&A) && !p.held.contains_key(&B));
        assert!(p.motions.contains_key(&B), "B goes on");
        assert!(matches!(
            p.take_cover_ops()[..],
            [cover::Op::Make { id: A, .. }]
        ));
    }

    #[test]
    fn an_answer_to_an_older_ask_is_not_the_stand_in() {
        let (mut p, rx) = animated();
        p.enable_covers();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        // Dragged and back, and let go of before the stand-in is made.
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
        pass(&mut p, &w, &[target(A, FULL)], Follow::Drag, t0);
        pass(&mut p, &w, &[target(A, FULL)], Follow::Release, t0);
        assert_eq!(tick(&mut p, &rx, t0, |_| Some(FULL)), [(A.0, Show::Reset)]);
        assert!(p.covers.is_empty());
        // Dragged again: a new stand-in is asked for.
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
        assert!(matches!(
            p.take_cover_ops()[..],
            [
                cover::Op::Make { id: A, .. },
                cover::Op::Make { id: A, ask: 2, .. }
            ] | [cover::Op::Make { id: A, ask: 2, .. }]
        ));
        p.cover_failed(A, 1);
        p.cover_made(A, 1, STAND_IN);
        assert_eq!(
            p.take_cover_ops(),
            [cover::Op::Drop {
                stand_in: STAND_IN,
                order_out: false
            }]
        );
        p.cover_made(A, 2, STAND_IN + 1);
        assert_eq!(p.covers[&A].stand, Stand::Made(STAND_IN + 1));
    }
}
