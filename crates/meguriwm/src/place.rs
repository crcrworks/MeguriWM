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
//! scale, though a frame late at times (hence the stand-ins below). Only the look
//! is ever animated, so the frames the core sees, the targets and the retries below
//! are the same as without animations; a retry itself starts no motion, and is
//! placed as without them.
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
//! placed without a motion ([`meguri_core::workspace`]), unless the switch slides
//! it ([`Placer::slide`], [`meguri_core::switch`]), as Hyprland's `workspaces`
//! animations do. Coming in, it moves to its target and is shown off by the slide's
//! offset, and its motion takes it to the target. Going out, it moves to its corner
//! and is shown where it is, and its motion takes its look by the offset, whatever
//! its target does meanwhile (its app lifts it in the corner); its reset then shows
//! it in its corner. A slide that fades also sets the window's alpha every frame,
//! which the reset puts back.
//!
//! While a resize drag goes on ([`Follow::Drag`]), nothing is sent: the windows
//! whose targets change are only shown there, with their companions, and keep their
//! frames, so neither the apps nor the borders have to keep up with the pointer.
//! When it ends ([`Follow::Release`]), they go to their targets as above, but are
//! shown at them meanwhile instead of moving there, until they get there (or
//! [`HOLD`] passes). That goes even when windows do not move with motions (an
//! animation without a duration); only without transforms (`--no-animations`) do
//! they follow the drag with their frames.
//!
//! A window carried by a move drag ([`Follow::Move`]) is not sent either: it is only
//! shown at its target, which follows the pointer at the window's own size, so only
//! its look moves. The other windows are held as for a resize drag: those whose
//! targets change (the tiles closing up where it was) are only shown there, and
//! their apps resize them once it is let go of. The press of the drag holds
//! nothing back of its own (the caller gives none). When it is let go (the pass's
//! `dropped`, whatever drag the same pass starts), it moves from where it is shown
//! to its new target as any window does, or, let go where it floats or without
//! motions, stays shown there until it gets there; the others held move on from
//! where they are shown if their targets change again (with motions), or go there
//! at once.
//! Without transforms, it follows the pointer with its frame. When it is picked up,
//! it comes to the front with its companion right above it ([`Placer::raise`]).
//!
//! The app's resize then shows with the old scale until the reset: a frame too
//! large or too small. With a stand-in thread ([`crate::cover`]), a picture of each
//! window the drag holds is taken, and every frame from then on shows it over the
//! window, at the same rectangle. The picture is of the window as a transform shows
//! it, so the windows the drag holds stay as they are shown until every picture of
//! theirs is taken (or [`PICTURE_PATIENCE`]), and then go to their targets in one
//! frame. A window shown elsewhere already (on its way) holds none back: its
//! picture shows it so anyway, and is not kept to check it by. Once the drag has
//! ended and the window's resize is due, a frame shows the window at a point under
//! its stand-in, and only then is the resize handed to the app. A window just brought on screen shows some frames
//! late, so the window is hidden only once its stand-in has been over it for
//! [`COVER_SETTLE`]. Once the app has resized it, it is shown at its own frame under
//! its stand-in, and the stand-in thread compares pictures of it with the one taken
//! before ([`cover::Paint`]): an app can draw the window some frames after it took
//! its new size. The frame after one finds it drawn, or [`PAINT_PATIENCE`] after
//! the first check, shows the window at its own frame again and takes the stand-in
//! away; without a picture to check it by, the window is shown so once it gets
//! there. A window held again before then keeps the stand-in and the picture of the
//! first drag: what its app drew since is not known.
//!
//! A window its app resizes on its way has a stand-in too, which goes along with it:
//! the scale its frames show it with fits its old size or its new one, not both. The
//! motion starts at once, without waiting for the picture, so that is mostly of the
//! window as a transform shows it. Its resize waits until the window is hidden under
//! the stand-in as above, and once the motion ends, it is held at its target as after
//! a drag. Sent on before it is shown again, it goes on from there with its
//! stand-in. Without motions (an animation without a duration), a resized window is
//! shown at its target at once, held there, and resized under a stand-in the same
//! way: WindowServer moves it at once, but its app resizes it some frames later.
//! A resize waits for its stand-in to be made for [`PICTURE_PATIENCE`] at most, and
//! a window given another sublevel (another layer) takes its stand-in along.

use crate::{
    bridge::{self, Reply, Request, Timing},
    core::Inbox,
    cover,
    observe::app::AppHandle,
};
use meguri_core::{
    Animation, Display, Motion, Pid, Point, Rect, Size, Slide, Target, WindowId, World, border,
    workspace::{display_at, hidden},
};
use meguri_dock::{DockClient, MAX_MOVES, MAX_SHOWN, Move, MoveStatus, Show, WindowUpdate};
use std::{
    collections::{HashMap, HashSet, VecDeque},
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
/// How long the windows a drag holds wait for the pictures of their stand-ins before
/// they are shown at their targets anyway: a picture must be of the window as it is,
/// not as a transform shows it ([`cover::Op::Make`]). Also how long a resize waits
/// for its stand-in to be made before it goes out without one: the stand-in thread
/// was seen to take 500 ms at times, as WindowServer does with other calls then.
const PICTURE_PATIENCE: Duration = Duration::from_millis(100);
/// How long a window that got to its target under its stand-in stays there from its
/// first check while its app has not drawn it ([`cover::Paint`]): then it is shown
/// anyway, as an app that keeps the window looking as before is not told from one
/// slow to draw it.
const PAINT_PATIENCE: Duration = Duration::from_millis(200);
/// A request with the bridge slower than this, from sending it until its reply is
/// taken, is reported ([`Placed::Slow`]): beyond a frame at 144 Hz, with room.
const SLOW: Duration = Duration::from_millis(10);
/// A resize that takes the AX thread longer than this is reported
/// ([`Placed::Resized`]).
const SLOW_RESIZE: Duration = Duration::from_millis(50);

/// A window on its way, and the workspace switch it is part of, if any.
#[derive(Clone, Copy, Debug)]
struct Moving {
    motion: Motion,
    slide: Option<Sliding>,
    /// The bridge set its alpha: frames show it with one until its reset.
    faded: bool,
}

/// A window a workspace switch slides in or out ([`Slide`]).
#[derive(Clone, Copy, Debug)]
struct Sliding {
    /// Its own timing (`workspacesIn` or `workspacesOut`), not the placer's.
    animation: Animation,
    incoming: bool,
    /// Its alpha goes from 0 to 1 coming in, from 1 to 0 going out, from `start`.
    fade: bool,
    start: Instant,
}

impl Moving {
    fn new(motion: Motion) -> Self {
        Self {
            motion,
            slide: None,
            faded: false,
        }
    }

    fn animation(&self, base: &Animation) -> Animation {
        self.slide.map_or(*base, |s| s.animation)
    }

    fn at(&self, base: &Animation, now: Instant) -> Rect {
        self.motion.at(&self.animation(base), now)
    }

    fn done(&self, base: &Animation, now: Instant) -> bool {
        self.motion.done(&self.animation(base), now)
    }

    /// Heads for `to` ([`Motion::retarget`]).
    fn retarget(&mut self, base: &Animation, to: Rect, now: Instant) -> bool {
        let animation = self.animation(base);
        self.motion.retarget(&animation, to, now)
    }

    /// Going out with its workspace: its look heads away from its target.
    fn outgoing(&self) -> bool {
        self.slide.is_some_and(|s| !s.incoming)
    }

    /// Its alpha at `now`, if the bridge is to set it.
    fn alpha(&self, now: Instant) -> Option<f32> {
        match self.slide {
            Some(s) if s.fade => {
                let k = s.animation.progress(s.start, now).clamp(0.0, 1.0) as f32;
                Some(if s.incoming { k } else { 1.0 - k })
            }
            _ => self.faded.then_some(1.0),
        }
    }
}

/// A window's alpha to rest at on its way to another ([`Placer::rest`]), as
/// Hyprland's `fadeSwitch` eases a window's alpha when the focus moves.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fading {
    from: f32,
    to: f32,
    start: Instant,
}

impl Fading {
    fn at(&self, animation: &Animation, now: Instant) -> f32 {
        let k = animation.progress(self.start, now) as f32;
        (self.from + (self.to - self.from) * k).clamp(0.0, 1.0)
    }
}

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
    /// others whose targets change are only shown at theirs, as during a resize.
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
    /// The bridge set its alpha (it slid with a fade before): frames show it, and
    /// its companion, with an alpha of 1 until its reset.
    faded: bool,
}

impl Held {
    /// Where it is shown: where the last frame showed it, or at its own frame `own`
    /// if none has yet (it waits for pictures of stand-ins). One shown at a point
    /// under its stand-in is shown where that is.
    fn at(&self, own: Option<Rect>) -> Rect {
        match self.shown {
            Some((r, ..)) if r == point_in(self.rect) => self.rect,
            Some((r, ..)) => r,
            None => own.unwrap_or(self.rect),
        }
    }
}

/// The stand-in of a held window ([`crate::cover`]).
#[derive(Clone, Copy, Debug)]
struct Cover {
    stand: Stand,
    /// When it was asked for.
    asked: Instant,
    /// Whether the held windows wait for its picture: its window was shown as it is.
    waits: bool,
    /// Whether its picture tells whether its window is drawn: it is of the window as
    /// it was ([`cover::Reply::Made`]).
    checks: bool,
    /// Where the last frame showed the stand-in. Unchanged, nothing is sent.
    shown: Option<Rect>,
    /// The sublevel it has: its window's when it was asked for, then the one its
    /// window was given since, once a frame brought it right above the window again.
    sublevel: i32,
    /// Whether its app drew the window, there under it.
    look: Look,
}

impl Cover {
    fn new(stand: Stand, asked: Instant, waits: bool, sublevel: i32) -> Self {
        Self {
            stand,
            asked,
            waits,
            checks: false,
            shown: None,
            sublevel,
            look: Look::Unchecked,
        }
    }

    /// Whether its window `id` is shown at a point under it at `at`: once it has
    /// been over the window for [`COVER_SETTLE`] while a resize `waits` for that,
    /// and from then on.
    fn hides(&self, waits: bool, at: Instant) -> bool {
        match self.stand {
            Stand::Over(_, since) => waits && at >= since + COVER_SETTLE,
            stand => stand.hides(),
        }
    }

    /// The update that shows it at `rect` over its window `id`: brought right above
    /// it once made, then along with it. `None` if not made, or shown there already.
    /// A window given another `sublevel` meanwhile (another layer: floated, tiled,
    /// moved to or from a special workspace) has it brought right above it again at
    /// that one, which would otherwise order it among the windows of its old layer.
    fn follow(&mut self, id: WindowId, rect: Rect, sublevel: i32) -> Option<WindowUpdate> {
        let w = self.stand.stand_in()?;
        let relayered = self.sublevel != sublevel;
        if self.shown == Some(rect) && !relayered {
            return None;
        }
        self.shown = Some(rect);
        self.sublevel = sublevel;
        let first = matches!(self.stand, Stand::Made(_));
        let show = if relayered || first {
            Show::Above {
                x: rect.origin.x,
                y: rect.origin.y,
                width: rect.size.width.max(1.0),
                height: rect.size.height.max(1.0),
                window: id.0,
            }
        } else {
            show_at(rect)
        };
        Some(WindowUpdate {
            window: w,
            move_to: None,
            show,
            sublevel: (relayered || (first && sublevel != 0)).then_some(sublevel),
        })
    }

    /// Whether the frame that shows it, its window hidden as `hide` says, moves it
    /// on: brings it over the window, or hides the window under it.
    fn advances(&self, hide: bool) -> bool {
        matches!(self.stand, Stand::Made(_)) || hide && !self.stand.hides()
    }

    /// Whether the held windows wait for its picture at `at`.
    fn pictures(&self, at: Instant) -> bool {
        self.waits && matches!(self.stand, Stand::Asked(_)) && at < self.asked + PICTURE_PATIENCE
    }

    /// Whether its window `id`, there under it, may be shown again: its app drew it,
    /// as far as the stand-in thread tells, or it waited [`PAINT_PATIENCE`], or its
    /// picture tells nothing. Otherwise, once `seen` at its own frame of that size
    /// under it (so that a picture of it is of all of it), it is checked once more
    /// unless a check is on its way (`asks` and `ops` as the placer's).
    fn drawn(
        &mut self,
        id: WindowId,
        seen: Option<Size>,
        at: Instant,
        ops: &mut Vec<cover::Op>,
        asks: &mut u64,
        stats: &mut Paints,
    ) -> bool {
        // Not under it, or nothing to check it by: nothing to wait for.
        let Stand::Hidden(stand_in) = self.stand else {
            return true;
        };
        if !self.checks {
            return true;
        }
        let Some(size) = seen else {
            return false;
        };
        let (since, blank) = match self.look {
            Look::Drawn { since } => {
                stats.waited = stats.waited.max(at.saturating_duration_since(since));
                return true;
            }
            Look::Unchecked => (at, false),
            Look::Checking { since, blank, .. } | Look::Undrawn { since, blank } => (since, blank),
        };
        if at >= since + PAINT_PATIENCE {
            stats.unpainted += 1;
            stats.waited = stats.waited.max(at.saturating_duration_since(since));
            return true;
        }
        if !matches!(self.look, Look::Checking { .. }) {
            *asks += 1;
            ops.push(cover::Op::Check {
                id,
                stand_in,
                size: (size.width, size.height),
                ask: *asks,
            });
            self.look = Look::Checking {
                ask: *asks,
                since,
                blank,
            };
        }
        false
    }
}

/// How far a window under its stand-in, there, is from being drawn. `since` is when it
/// was first checked, once a frame showed it there at its own frame; `blank`, whether
/// a check found it empty since.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    /// Not there, or not checked since it got there.
    Unchecked,
    /// The `ask`th check of the stand-in thread is on its way.
    Checking {
        ask: u64,
        since: Instant,
        blank: bool,
    },
    /// A check found it not drawn yet, or could not tell: the next frame checks it
    /// again.
    Undrawn { since: Instant, blank: bool },
    /// A check found it drawn: the next frame shows it.
    Drawn { since: Instant },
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
    /// The companion of `id`, also one ordered out: the frames of a window that
    /// slides in with its workspace show it where the window is before it comes on
    /// screen ([`Placer::keeps_border_out`]).
    fn any_companion(&self, id: WindowId) -> Option<Companion> {
        self.companion(id)
    }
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

    fn any_companion(&self, id: WindowId) -> Option<Companion> {
        self.as_ref()?.any_companion(id)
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
    /// A request with the bridge took longer than [`SLOW`].
    Slow(Slow),
    /// The AX thread took `took` to resize `id` to `frame` (longer than
    /// [`SLOW_RESIZE`]), from handing it the resize until it said so.
    Resized {
        id: WindowId,
        frame: Rect,
        took: Duration,
    },
}

/// What a request with the bridge was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Carried {
    /// A frame of an animation.
    Frame,
    /// Targets, read back (with what they show, when windows animate).
    Place,
    /// Moves only, read back.
    Move,
}

/// Where the time of a slow request with the bridge went.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slow {
    pub carried: Carried,
    pub batch: u64,
    /// Since the first motion of the animation it was sent in, if any.
    pub since: Option<Duration>,
    /// Requests sent before it and not answered yet when it was sent: the thread
    /// handles them first.
    pub ahead: u32,
    /// From sending it until the bridge thread took it, from then until the Dock
    /// answered, and from then until the core took the reply.
    pub queue: Duration,
    pub dock: Duration,
    pub inbox: Duration,
    /// Its entries, those showing a window elsewhere, and those resetting one.
    pub entries: u32,
    pub shown: u32,
    pub resets: u32,
}

impl Slow {
    pub fn total(&self) -> Duration {
        self.queue + self.dock + self.inbox
    }
}

/// Display frames that sent nothing, and what still kept the animation going then.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Idle {
    pub frames: u32,
    /// Held windows shown as they were (waiting to reach their targets).
    pub held: u32,
    /// Stand-ins being made, or over their windows.
    pub covers: u32,
    /// Stand-ins waiting to go.
    pub leaving: u32,
}

/// A request with the bridge thread, for [`Placed::Slow`].
#[derive(Clone, Copy, Debug)]
struct Sending {
    batch: u64,
    sent: Instant,
    ahead: u32,
    entries: u32,
    shown: u32,
    resets: u32,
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
    /// Display frames while windows animated (sent, skipped or idle), those that
    /// sent nothing, and the longest between two of them: a long gap is the core
    /// thread or the display link stalling.
    pub ticks: u32,
    pub idle: Idle,
    pub gap: Duration,
    /// From the first motion until the last frame a window still moved in; the
    /// rest of `took` waited for held windows, stand-ins and resets.
    pub moving: Duration,
    /// A press on a moving window or the bridge going down ended a motion early.
    pub cut: bool,
    pub paints: Paints,
}

/// Checks of windows under their stand-ins, whether their apps drew them
/// ([`cover::Paint`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Paints {
    /// Checks answered, by what they found.
    pub new: u32,
    pub old: u32,
    pub blank: u32,
    pub unsure: u32,
    /// Windows shown without being found drawn: after [`PAINT_PATIENCE`], or
    /// [`HOLD`] after the drag.
    pub unpainted: u32,
    /// The longest a window waited there, under its stand-in, to be shown.
    pub waited: Duration,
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
    /// When `ax_pending` was handed over.
    ax_since: Option<Instant>,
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
    /// until it is let go. A window going onto another of `displays` is resized
    /// too, which sets its position through AX as well: moved by WindowServer
    /// alone, its app puts it back on the display it was on.
    #[allow(clippy::too_many_arguments)]
    fn plan(
        &mut self,
        targets: &[Target],
        displays: &[Display],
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
                    let since = entry.as_ref().and_then(|s| s.ax_since);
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
                                ax_since: since,
                            },
                        );
                        continue;
                    }
                    (1, stale)
                }
            };
            let moved = !same_point(current, t.frame);
            let crosses = moved && {
                let on = |f| display_at(displays, f).map(|d| d.monitor);
                on(current) != on(t.frame)
            };
            let resized = !same_size(current, t.frame) || stale_ax || crosses;
            let s = self.sent.entry(t.id).or_insert(Sent {
                target: t.frame,
                deadline: None,
                attempts: 0,
                gave_up: false,
                reached_at: None,
                ax_pending: None,
                ax_since: None,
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
            s.ax_since = Some(now);
            if s.deadline.is_some() {
                s.deadline = Some(now + AX_PATIENCE);
            }
        }
    }

    /// The AX thread finished resizing `id` to `frame` (whether or not the app
    /// accepted it). The settle time starts now. Returns how long it took since
    /// the resize was handed over.
    fn resized(&mut self, id: WindowId, frame: Rect, now: Instant) -> Option<Duration> {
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

/// The sublevel a window wants ([`Placer::layer`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    /// That of its layer.
    Layer(i32),
    /// The one it has: it is away from its workspace for now (minimized, its app
    /// hidden, on another Space), and comes back in its layer.
    Keep,
    /// None: it is gone or out of scope, and is given 0 back.
    Release,
}

/// The alpha a window wants to rest at ([`Placer::rest`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rest {
    /// This one, from 0 to 1.
    At(f32),
    /// The one it has: it is away from its workspace for now.
    Keep,
    /// None: it is gone or out of scope, and is given 1 back.
    Release,
}

/// Whether a window wants its shadow ([`Placer::shade`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shadow {
    /// Taken away.
    Off,
    /// Its own: also for a window gone or out of scope, given back what was taken.
    On,
    /// As it has it: it is away from its workspace for now.
    Keep,
}

pub struct Placer {
    link: Link,
    /// The bridge is reachable; while not, nothing is planned and passes wait for
    /// [`Reply::Up`].
    up: bool,
    /// The bridge can update windows, which a raise needs ([`Placer::raise`]).
    raises: bool,
    /// The bridge can set the alpha of windows, which a fading slide needs.
    fades: bool,
    /// How the windows of this pass's workspace switches slide ([`Placer::slide`]).
    slides: HashMap<WindowId, Slide>,
    /// The bridge can give windows sublevels ([`Placer::layer`]).
    layers: bool,
    /// The bridge can put companions into their windows' ordering groups
    /// ([`Placer::group`]).
    groups: bool,
    /// The bridge came back: every companion is to go into its window's ordering
    /// group again ([`Placer::take_regroup`]).
    regroup: bool,
    /// Groups the bridge did not apply, per window, with their statuses: warned of
    /// by [`Placer::warn_group_failures`] unless the window is gone.
    group_failures: Vec<(WindowId, MoveStatus)>,
    /// A group the bridge did not apply was warned of.
    group_warned: bool,
    /// The sublevels other than 0 the bridge was asked to give windows, on this
    /// connection: it gives them 0 back when the connection closes.
    sublevels: HashMap<WindowId, i32>,
    /// Windows the bridge refused a sublevel (not managed, or too many layered):
    /// not asked again until they no longer want one, the processes in scope change,
    /// or the bridge comes back.
    unlayered: HashSet<WindowId>,
    /// The alphas other than 1 the bridge was asked to have windows rest at, on this
    /// connection ([`Placer::rest`]): it gives them 1 back when the connection closes.
    opacities: HashMap<WindowId, f32>,
    /// Windows the bridge refused an alpha to rest at (not managed, or too many):
    /// not asked again until they want 1, the processes in scope change, or the
    /// bridge comes back.
    unrested: HashSet<WindowId>,
    /// Windows whose alpha the bridge may have otherwise than `opacities` says: it
    /// refused a change, and kept the alpha it had. They are sent what they want
    /// next, 1 too.
    unknown: HashSet<WindowId>,
    /// The bridge came back, maybe to a Dock started again, which may have left the
    /// alphas the old one set: every window is sent its alpha once, 1 too.
    resend: bool,
    /// How a window's alpha to rest at goes to another (`fadeSwitch`); `None` sets
    /// it at once.
    switch_fade: Option<Animation>,
    /// Windows whose alpha to rest at fades to another: every frame sends it where
    /// the fade has it, and `opacities` follows.
    fadings: HashMap<WindowId, Fading>,
    /// The bridge can take windows' shadows away ([`Placer::shade`]).
    shades: bool,
    /// Windows the bridge was asked to take the shadow of, on this connection: it
    /// gives them their shadow back when the connection closes.
    shaded: HashSet<WindowId>,
    /// Windows the bridge did not take the shadow of (not managed, too many, or
    /// WindowServer's error), which have it still: a shadow is taken only from a
    /// window not in `shaded`. Not asked again until they want it, the processes in
    /// scope change, or the bridge comes back.
    unshaded: HashSet<WindowId>,
    /// A pass is due at once (the bridge came back).
    kick: bool,
    /// Pids last sent to the bridge thread.
    managed: Option<Vec<i32>>,
    schedule: Schedule,
    next_batch: u64,
    /// Moves and updates handed to the bridge thread and not answered yet, in order.
    in_flight: VecDeque<(Sending, Vec<Order>)>,
    /// How windows animate; `None` places them at once.
    animation: Option<Animation>,
    /// How this pass stands to a drag.
    follow: Follow,
    /// The window a move drag let go of in this pass: it goes to its target from
    /// where it is shown.
    dropped: Option<WindowId>,
    motions: HashMap<WindowId, Moving>,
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
    /// Stand-ins and checks asked of the thread so far: an answer to an older ask is
    /// not the one a window waits for.
    asks: u64,
    /// Resizes handed to the apps, for the tests.
    #[cfg(test)]
    resizes: Vec<(WindowId, Rect)>,
    /// The frame with the bridge thread.
    frame: Option<Sending>,
    /// The last display frame while windows animated, for [`Animations::gap`].
    last_tick: Option<Instant>,
    /// Slow requests with the bridge since [`Placer::take_slow`].
    slow: Vec<Placed>,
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
        let fades = dock.hello().can_fade();
        let layers = dock.hello().can_layer();
        let groups = dock.hello().can_group();
        let shades = dock.hello().can_shade();
        Self {
            raises,
            fades,
            layers,
            groups,
            shades,
            ..Self::with_link(Link::Ready(dock), animation)
        }
    }

    fn with_link(link: Link, animation: Option<Animation>) -> Self {
        Self {
            link,
            up: true,
            raises: true,
            fades: true,
            slides: HashMap::new(),
            layers: true,
            groups: true,
            regroup: false,
            group_failures: Vec::new(),
            group_warned: false,
            sublevels: HashMap::new(),
            unlayered: HashSet::new(),
            opacities: HashMap::new(),
            unrested: HashSet::new(),
            unknown: HashSet::new(),
            resend: false,
            switch_fade: None,
            fadings: HashMap::new(),
            shades: true,
            shaded: HashSet::new(),
            unshaded: HashSet::new(),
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
            last_tick: None,
            slow: Vec::new(),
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

    /// Whether windows move with motions of their own: not with an animation without
    /// a duration (animations turned off, or `windowsMove` disabled), which only
    /// shows drags and workspace switches.
    fn moves(&self) -> bool {
        self.animation.is_some_and(|a| !a.duration.is_zero())
    }

    /// Animates with `animation` from now on, if it animates at all. When a spring
    /// changes, active window motions continue from their current frame with the
    /// new timing. Workspace slides keep their own timing.
    pub fn set_animation(&mut self, animation: Animation) {
        self.set_animation_at(animation, Instant::now());
    }

    fn set_animation_at(&mut self, animation: Animation, now: Instant) {
        let Some(old) = self.animation else { return };
        if old.spring != animation.spring && !animation.duration.is_zero() {
            for moving in self.motions.values_mut().filter(|m| m.slide.is_none()) {
                moving.motion.retime(&old, &animation, now);
            }
        }
        self.animation = Some(animation);
    }

    /// Slides `id` as part of a workspace switch, if this pass sends it its corner
    /// (going out) or brings it back from there (coming in). The latest slide given
    /// for a window before the pass counts.
    pub fn slide(&mut self, id: WindowId, slide: Slide) {
        self.slides.insert(id, slide);
    }

    /// Whether the border of `id` stays off screen, `parked` saying whether the
    /// window is parked, or in (or on its way to) its corner. A window sliding with
    /// its workspace has the frames show its border with it: going out, from the
    /// start; coming in, once a frame has shown the border where the window is shown,
    /// and not before, though the window is at its place already, so that the border
    /// does not come on screen around it there.
    pub fn keeps_border_out(&self, id: WindowId, parked: bool) -> bool {
        match self.motions.get(&id).and_then(|m| m.slide) {
            Some(s) if s.incoming => !self.companions.contains_key(&id),
            Some(_) => false,
            None => parked,
        }
    }

    /// Places windows at once from now on (no frame clock).
    pub fn stop_animating(&mut self) {
        self.animation = None;
        self.cut();
        self.drop_covers();
        // No frame ends their fades: the next pass sends what they want.
        self.unknown.extend(self.fadings.drain().map(|(id, _)| id));
    }

    /// Fades a window's alpha to rest at to another as `fade` says (`fadeSwitch`)
    /// from now on, if windows animate at all; `None` sets it at once. Fades under
    /// way take the new timing as they go, and end at the next frame without one.
    pub fn set_switch_fade(&mut self, fade: Option<Animation>) {
        self.switch_fade = fade.filter(|a| !a.duration.is_zero());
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

    /// What a request about to go to the bridge thread carries, sent now.
    fn sending(&self, batch: u64, updates: &[WindowUpdate], entries: usize) -> Sending {
        let (mut shown, mut resets) = (0, 0);
        for u in updates {
            match u.show {
                Show::At { .. } | Show::Faded { .. } | Show::Above { .. } => shown += 1,
                Show::Reset => resets += 1,
                _ => {}
            }
        }
        Sending {
            batch,
            sent: Instant::now(),
            ahead: (self.in_flight.len() + usize::from(self.frame.is_some())) as u32,
            entries: entries as u32,
            shown,
            resets,
        }
    }

    /// Keeps `sending` for [`Placer::take_slow`] if its reply, taken at `now`, came
    /// later than [`SLOW`].
    fn note_reply(&mut self, carried: Carried, sending: &Sending, timing: Timing, now: Instant) {
        if now.saturating_duration_since(sending.sent) < SLOW {
            return;
        }
        self.slow.push(Placed::Slow(Slow {
            carried,
            batch: sending.batch,
            since: self
                .began
                .map(|b| sending.sent.saturating_duration_since(b)),
            ahead: sending.ahead,
            queue: timing.picked.saturating_duration_since(sending.sent),
            dock: timing.answered.saturating_duration_since(timing.picked),
            inbox: now.saturating_duration_since(timing.answered),
            entries: sending.entries,
            shown: sending.shown,
            resets: sending.resets,
        }));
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

    /// Whether windows can be raised now ([`Placer::raise_all`]).
    pub fn raises(&self) -> bool {
        self.up && self.raises
    }

    /// Whether windows can be given sublevels now ([`Placer::layer`]).
    pub fn layers(&self) -> bool {
        self.up && self.layers
    }

    /// As with a bridge that cannot set sublevels, or that can again.
    #[cfg(test)]
    pub fn set_layers(&mut self, layers: bool) {
        self.layers = layers;
    }

    /// Puts each companion (a window, then its companion's) into the ordering group
    /// of its window, right above it ([`Show::Group`]), in one request per
    /// [`MAX_MOVES`]. WindowServer then orders it with the window from then on, also
    /// when it brings the window to the front itself on a click, which would
    /// otherwise take the window past a companion of this process (one that runs an
    /// app) and leave the companion under the window's shadow until it was ordered
    /// over the window again. Nothing waits for the answer: a companion left out (its
    /// window's app not managed, or WindowServer's error; warned of once) is ordered
    /// over its window again when the window is reordered, as without a group.
    pub fn group(&mut self, companions: &[(WindowId, u32)]) {
        if !self.up || !self.groups {
            return;
        }
        for chunk in companions.chunks(MAX_MOVES) {
            let (mut updates, statuses) = self.spare_updates.pop().unwrap_or_default();
            updates.clear();
            updates.extend(chunk.iter().map(|&(id, companion)| WindowUpdate {
                window: companion,
                move_to: None,
                show: Show::Group { window: id.0 },
                sublevel: None,
            }));
            let batch = self.batch();
            if !self.send(Request::Update {
                batch,
                updates,
                verify: false,
                statuses,
            }) {
                return;
            }
        }
    }

    /// Whether the bridge came back since this was last asked: on a new
    /// connection, and maybe to a Dock started again, it may have missed companions
    /// made meanwhile (or forgotten every group), and all are to be grouped again.
    /// Grouping one again changes nothing.
    pub fn take_regroup(&mut self) -> bool {
        std::mem::take(&mut self.regroup)
    }

    /// The sublevel `id` was given, as far as known (0 if none).
    pub fn sublevel(&self, id: WindowId) -> i32 {
        self.sublevels.get(&id).copied().unwrap_or(0)
    }

    /// Gives windows the sublevels they want, each with its companion right above it
    /// at the same sublevel, in one transaction per [`MAX_MOVES`] entries. `ids` are
    /// the windows that may want one, and `want` says which ([`Want`]). Only windows
    /// whose sublevel changes are sent; one released is given 0 back, which also lets
    /// the bridge forget a window that is gone, without its companion (which goes
    /// with it).
    pub fn layer(
        &mut self,
        ids: impl IntoIterator<Item = WindowId>,
        want: impl Fn(WindowId) -> Want,
        companions: &impl Companions,
    ) {
        if !self.layers() {
            return;
        }
        // The window, its sublevel, and whether its companion goes along.
        let mut changes: Vec<(WindowId, i32, bool)> = ids
            .into_iter()
            .filter_map(|id| match want(id) {
                Want::Layer(s) => Some((id, s, true)),
                Want::Keep | Want::Release => None,
            })
            .filter(|&(id, s, _)| self.sublevel(id) != s && !self.unlayered.contains(&id))
            .collect();
        changes.extend(
            self.sublevels
                .keys()
                .filter(|&&id| want(id) == Want::Release)
                .map(|&id| (id, 0, false)),
        );
        self.unlayered.retain(|&id| want(id) != Want::Release);
        if changes.is_empty() {
            return;
        }
        changes.sort_unstable_by_key(|&(id, ..)| id);
        changes.dedup_by_key(|&mut (id, ..)| id);
        // Each window takes up to two entries.
        for chunk in changes.chunks(MAX_MOVES / 2) {
            let (mut updates, statuses) = self.spare_updates.pop().unwrap_or_default();
            updates.clear();
            for &(id, sublevel, along) in chunk {
                updates.push(WindowUpdate {
                    window: id.0,
                    move_to: None,
                    show: Show::Keep,
                    sublevel: Some(sublevel),
                });
                if along && let Some(c) = companions.companion(id) {
                    updates.push(WindowUpdate {
                        window: c.window,
                        move_to: None,
                        show: Show::Over { window: id.0 },
                        sublevel: Some(sublevel),
                    });
                }
                if sublevel == 0 {
                    self.sublevels.remove(&id);
                } else {
                    self.sublevels.insert(id, sublevel);
                }
            }
            let batch = self.batch();
            if !self.send(Request::Update {
                batch,
                updates,
                verify: false,
                statuses,
            }) {
                return;
            }
        }
    }

    /// Whether windows can be given an alpha to rest at now ([`Placer::rest`]).
    pub fn rests(&self) -> bool {
        self.up && self.fades
    }

    /// The alpha `id` was asked to rest at, as far as known (1 if none): mid-fade,
    /// the one the last frame sent.
    pub fn opacity(&self, id: WindowId) -> f32 {
        self.opacities.get(&id).copied().unwrap_or(1.0)
    }

    /// The alpha `id` is to rest at: where its fade goes, else [`Placer::opacity`].
    fn goal(&self, id: WindowId) -> f32 {
        self.fadings
            .get(&id)
            .map_or_else(|| self.opacity(id), |f| f.to)
    }

    /// Has windows rest at the alphas they want ([`Show::Opacity`]): set now, and
    /// given back by the bridge when a fading slide ends. `ids` are the windows that
    /// may want one, and `want` says which ([`Rest`]). Only windows whose alpha
    /// changes are sent, in one transaction per [`MAX_MOVES`] (every window once
    /// after the bridge came back, and a window whose alpha is not known after a
    /// refusal); one released is given 1 back, which also lets the bridge forget a
    /// window that is gone. An alpha that is not finite counts as 1. Companions keep
    /// theirs.
    ///
    /// With a fade (`fadeSwitch`, [`Placer::set_switch_fade`]), a change of a window
    /// whose alpha is known is not sent now: it fades there from where it is, and
    /// the frames send it on the way ([`Placer::frame`]). Windows that go away keep
    /// their last alpha. One released, and every window after the bridge came back,
    /// are set at once.
    pub fn rest(
        &mut self,
        ids: impl IntoIterator<Item = WindowId>,
        want: impl Fn(WindowId) -> Rest,
    ) {
        self.rest_at(ids, want, Instant::now());
    }

    fn rest_at(
        &mut self,
        ids: impl IntoIterator<Item = WindowId>,
        want: impl Fn(WindowId) -> Rest,
        now: Instant,
    ) {
        if !self.rests() {
            return;
        }
        let resend = std::mem::take(&mut self.resend);
        let fades = self.switch_fade.is_some() && self.animation.is_some() && !resend;
        let mut changes: Vec<(WindowId, f32)> = Vec::new();
        for id in ids {
            let a = match want(id) {
                Rest::At(a) if a.is_finite() => a.clamp(0.0, 1.0),
                Rest::At(_) => 1.0,
                Rest::Keep | Rest::Release => continue,
            };
            let unknown = self.unknown.contains(&id);
            if !(resend || self.goal(id) != a || unknown)
                || (a != 1.0 && self.unrested.contains(&id))
            {
                continue;
            }
            let from = self.opacity(id);
            if fades && !unknown && from != a {
                self.fadings.insert(
                    id,
                    Fading {
                        from,
                        to: a,
                        start: now,
                    },
                );
            } else {
                self.fadings.remove(&id);
                changes.push((id, a));
            }
        }
        self.fadings
            .retain(|&id, _| matches!(want(id), Rest::At(_)));
        changes.extend(
            self.opacities
                .keys()
                .chain(&self.unknown)
                .filter(|&&id| want(id) == Rest::Release)
                .map(|&id| (id, 1.0)),
        );
        self.unrested
            .retain(|&id| !matches!(want(id), Rest::Release | Rest::At(1.0)));
        if changes.is_empty() {
            return;
        }
        changes.sort_unstable_by_key(|&(id, _)| id);
        changes.dedup_by_key(|&mut (id, _)| id);
        for chunk in changes.chunks(MAX_MOVES) {
            let (mut updates, statuses) = self.spare_updates.pop().unwrap_or_default();
            updates.clear();
            for &(id, alpha) in chunk {
                updates.push(WindowUpdate {
                    window: id.0,
                    move_to: None,
                    show: Show::Opacity { alpha },
                    sublevel: None,
                });
                self.unknown.remove(&id);
                if alpha == 1.0 {
                    self.opacities.remove(&id);
                } else {
                    self.opacities.insert(id, alpha);
                }
            }
            let batch = self.batch();
            if !self.send(Request::Update {
                batch,
                updates,
                verify: false,
                statuses,
            }) {
                return;
            }
        }
    }

    /// Whether windows can be given and taken their shadow now ([`Placer::shade`]).
    pub fn shades(&self) -> bool {
        self.up && self.shades
    }

    /// Has windows go without their shadow or with it, as they want
    /// ([`Show::Shadow`]). `ids` are the windows that may want it away, and `want`
    /// says ([`Shadow`]); it is also asked of every window whose shadow was taken,
    /// which is given it back when it wants it (also when it is gone, which lets the
    /// bridge forget it). Only changes are sent, in one request per [`MAX_MOVES`].
    pub fn shade(
        &mut self,
        ids: impl IntoIterator<Item = WindowId>,
        want: impl Fn(WindowId) -> Shadow,
    ) {
        if !self.shades() {
            return;
        }
        let mut changes: Vec<(WindowId, bool)> = ids
            .into_iter()
            .filter(|id| {
                !self.shaded.contains(id) && !self.unshaded.contains(id) && want(*id) == Shadow::Off
            })
            .map(|id| (id, false))
            .collect();
        changes.extend(
            self.shaded
                .iter()
                .filter(|&&id| want(id) == Shadow::On)
                .map(|&id| (id, true)),
        );
        self.unshaded.retain(|&id| want(id) != Shadow::On);
        if changes.is_empty() {
            return;
        }
        changes.sort_unstable_by_key(|&(id, _)| id);
        changes.dedup_by_key(|&mut (id, _)| id);
        for chunk in changes.chunks(MAX_MOVES) {
            let (mut updates, statuses) = self.spare_updates.pop().unwrap_or_default();
            updates.clear();
            for &(id, shown) in chunk {
                updates.push(WindowUpdate {
                    window: id.0,
                    move_to: None,
                    show: Show::Shadow { shown },
                    sublevel: None,
                });
                if shown {
                    self.shaded.remove(&id);
                } else {
                    self.shaded.insert(id);
                }
            }
            let batch = self.batch();
            if !self.send(Request::Update {
                batch,
                updates,
                verify: false,
                statuses,
            }) {
                return;
            }
        }
    }

    /// The alpha a fading slide shows `id` with: the slide's, of the one it rests at.
    fn faded(opacities: &HashMap<WindowId, f32>, id: WindowId, alpha: Option<f32>) -> Option<f32> {
        alpha.map(|a| a * opacities.get(&id).copied().unwrap_or(1.0))
    }

    /// The bridge answered updates. A sublevel it refused is taken for 0, and not
    /// asked again while it wants one (`unlayered`). A group it did not apply
    /// ([`Placer::group`]: the window's app no longer managed, the window gone, or
    /// WindowServer's error) is kept for [`Placer::warn_group_failures`]: the
    /// companion is then ordered over its window again only once the window is
    /// reordered.
    fn updates_answered(&mut self, updates: &[WindowUpdate], statuses: &[MoveStatus]) {
        for (u, &status) in updates.iter().zip(statuses) {
            let id = WindowId(u.window);
            if u.sublevel.is_some_and(|s| s != 0)
                && status == MoveStatus::Refused
                && self.sublevels.remove(&id).is_some()
            {
                self.unlayered.insert(id);
            }
            // Refused, the bridge kept the alpha it had, which may be another than 1.
            if let Show::Opacity { alpha } = u.show
                && alpha != 1.0
                && status == MoveStatus::Refused
            {
                self.opacities.remove(&id);
                self.fadings.remove(&id);
                self.unrested.insert(id);
                self.unknown.insert(id);
            }
            // Not taken, the window has its shadow still.
            if u.show == (Show::Shadow { shown: false }) && status != MoveStatus::Moved {
                self.shaded.remove(&id);
                self.unshaded.insert(id);
            }
            if let Show::Group { window } = u.show
                && status != MoveStatus::Moved
                && !self.group_warned
            {
                self.group_failures.push((WindowId(window), status));
            }
        }
    }

    /// Whether a group the bridge did not apply was warned of, for the tests.
    #[cfg(test)]
    pub fn group_warned(&self) -> bool {
        self.group_warned
    }

    /// Warns once, with its status, of a group the bridge did not apply to a window
    /// still `open`. A window that closed between its companion being made and the
    /// group reaching the bridge is refused as one no longer there: nothing went
    /// wrong, and it neither warns nor uses up the one warning.
    pub fn warn_group_failures(&mut self, open: impl Fn(WindowId) -> bool) {
        for (window, status) in self.group_failures.drain(..) {
            if open(window) && !std::mem::replace(&mut self.group_warned, true) {
                eprintln!(
                    "meguriwm: the Dock bridge did not put a border into the ordering group of window {} ({status:?}); a click on such a window can take it over its border for a moment",
                    window.0
                );
            }
        }
    }

    /// Brings `windows` to the front in that order (the last ends up in front), each
    /// with its companion right above it, and its stand-in if it has one on screen,
    /// in one transaction ([`Placer::raise`]).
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
                sublevel: None,
            });
            if let Some(c) = companion {
                updates.push(WindowUpdate {
                    window: c.window,
                    move_to: None,
                    show: Show::Over { window: id.0 },
                    sublevel: None,
                });
            }
            // A stand-in on screen stays over it.
            if let Some(c) = self.covers.get(&id)
                && !matches!(c.stand, Stand::Asked(_) | Stand::Made(_))
                && let Some(w) = c.stand.stand_in()
            {
                updates.push(WindowUpdate {
                    window: w,
                    move_to: None,
                    show: Show::Over { window: id.0 },
                    sublevel: None,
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
        companions: &impl Companions,
        now: Instant,
        follow: Follow,
        dropped: Option<WindowId>,
        press: Option<Point>,
        out: &mut Vec<Placed>,
    ) {
        // Without transforms, a drag moves windows' frames at once. Windows that do
        // not move with motions still follow it by transforms: sending a frame (and
        // a resize) at every move of the pointer is what makes a drag heavy.
        let shows = self.animation.is_some();
        self.follow = if shows { follow } else { Follow::No };
        self.dropped = dropped.filter(|_| shows);
        self.apply_with(world, targets, pids, apps, companions, now, press, out);
        self.follow = Follow::No;
        self.dropped = None;
    }

    #[cfg(test)]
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
        self.apply_with(world, targets, pids, apps, &(), now, press, out);
    }

    /// [`Placer::apply`] with `self.follow` and `self.dropped` set.
    #[allow(clippy::too_many_arguments)]
    fn apply_with(
        &mut self,
        world: &World,
        targets: &[Target],
        pids: &[i32],
        apps: &HashMap<Pid, AppHandle>,
        companions: &impl Companions,
        now: Instant,
        press: Option<Point>,
        out: &mut Vec<Placed>,
    ) {
        self.kick = false;
        if !self.up {
            // The switches of this pass are over by the time it is back.
            self.slides.clear();
            return;
        }
        if self.managed.as_deref() != Some(pids) && self.send(Request::Manage(pids.to_vec())) {
            self.managed = Some(pids.to_vec());
            // A sublevel, alpha or shadow refused for a window not managed may now be
            // given.
            self.unlayered.clear();
            self.unrested.clear();
            self.unshaded.clear();
        }
        let mut sends = std::mem::take(&mut self.sends);
        sends.clear();
        // The carried window is shown with its companion.
        let carried = self
            .follow
            .carried()
            .filter(|id| self.held.contains_key(id) || self.room_for(2));
        // A drag shown by transforms holds every send back until it ends: a resize
        // drag, and a move drag while there is room to show the window it carries
        // (the others close up where it was by their look alone). A window let go
        // of as another is picked up, in the same pass, is sent: the others go as
        // without a drag then. Without transforms, `follow` is `Follow::No`.
        let shows_drag =
            self.follow == Follow::Drag || (carried.is_some() && self.dropped.is_none());
        self.schedule.plan(
            targets,
            world.displays(),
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
                self.hold(world, targets, carried, shows_drag, now);
                self.steer(targets, &sends, &animation, now, |id| {
                    world.window(id).map(|w| w.frame)
                });
                self.animate(world, &sends, &animation, apps, companions, now, out);
            }
            None => self.place(&sends, apps, now, out),
        }
        self.sends = sends;
        self.slides.clear();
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
        let sending = self.sending(batch, &[], moves.len());
        if self.send(Request::Move {
            batch,
            moves,
            statuses,
        }) {
            self.in_flight.push_back((sending, moved));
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
    /// that leaves its frame, and the others are held as for a resize drag
    /// (`dragging`): they close up where it was by their look, and their apps resize
    /// them once it is let go of. Let go itself, it moves from where it is shown to
    /// its target, or, shown there already (or without motions), is let go of as a
    /// resized window is; the others held move on from where they are shown, if
    /// their targets change once more.
    fn hold(
        &mut self,
        world: &World,
        targets: &[Target],
        carried: Option<WindowId>,
        dragging: bool,
        now: Instant,
    ) {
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
            && !self.moves()
            && let Some(h) = self.held.get_mut(&id).filter(|h| h.released.is_none())
            && showable(t.frame)
        {
            // Without motions, it goes there at once, as the end of a resize drag
            // takes windows: shown at its target until it gets there.
            h.rect = t.frame;
            h.released = Some(now);
        }
        if let Some(id) = self.dropped
            && let Some(t) = targets.iter().find(|t| t.id == id)
            && let Some(h) = self.held.get(&id).filter(|h| h.released.is_none())
            && !h.rect.approx_eq(&t.frame, EPSILON)
            && showable(t.frame)
        {
            let from = h.at(world.window(id).map(|w| w.frame));
            self.release_held(id, from, t.frame, now);
        }
        // The others the move drag held, once their targets change again (the
        // window let go of splits one): on from where they are shown.
        if self.dropped.is_some() && self.moves() {
            for t in targets {
                let Some(h) = self.held.get(&t.id).filter(|h| h.released.is_none()) else {
                    continue;
                };
                if Some(t.id) == carried
                    || h.rect.approx_eq(&t.frame, EPSILON)
                    || !showable(t.frame)
                {
                    continue;
                }
                let from = h.at(world.window(t.id).map(|w| w.frame));
                self.release_held(t.id, from, t.frame, now);
            }
        }
        if !dragging {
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
                    if let Some(c) = self.covers.get_mut(&t.id) {
                        c.look = Look::Unchecked;
                    }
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
            // Shown elsewhere, it is pictured so.
            let waits = !self.motions.contains_key(&t.id) && !self.resets.contains(&t.id);
            self.show_held(t.id, t.frame, None);
            self.ask_cover(world, t.id, waits, now);
        }
    }

    /// Asks the stand-in thread for a stand-in of `id`, which the held windows wait
    /// for if it `waits`, unless it has one or there are no stand-ins.
    fn ask_cover(&mut self, world: &World, id: WindowId, waits: bool, now: Instant) {
        let Some(w) = world.window(id) else {
            return;
        };
        if !self.covering || self.covers.contains_key(&id) {
            return;
        }
        let frame = w.frame;
        let sublevel = self.sublevel(id);
        self.asks += 1;
        self.covers.insert(
            id,
            Cover::new(Stand::Asked(self.asks), now, waits, sublevel),
        );
        self.cover_ops.push(cover::Op::Make {
            id,
            ask: self.asks,
            origin: (frame.origin.x, frame.origin.y),
            size: (frame.size.width, frame.size.height),
            scale: crate::border::scale_at(world, frame),
            level: w.level,
        });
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

    /// Whether `id` may have a stand-in: held, or on its way (not with a workspace).
    fn covered(&self, id: WindowId) -> bool {
        self.held.contains_key(&id) || self.motions.get(&id).is_some_and(|m| m.slide.is_none())
    }

    /// Moves `id`, held, on from `from` to `to`: its stand-in goes along, and its
    /// app's drawing is checked anew once it gets there.
    fn release_held(&mut self, id: WindowId, from: Rect, to: Rect, now: Instant) {
        let faded = self.held.remove(&id).is_some_and(|h| h.faded);
        if let Some(c) = self.covers.get_mut(&id) {
            c.look = Look::Unchecked;
        }
        self.motions.insert(
            id,
            Moving {
                faded,
                ..Moving::new(Motion::new(from, to, now))
            },
        );
        self.stats.started += 1;
        self.began.get_or_insert(now);
        self.last_frame = now;
    }

    /// Hands the resize of `s` to the app, or keeps it until the window is hidden
    /// under its stand-in ([`Placer::frame`]): once a drag let go of it, or on its
    /// way.
    fn resize_or_wait(&mut self, s: &Order, apps: &HashMap<Pid, AppHandle>, now: Instant) {
        let waits = s.resized
            && (self.held.get(&s.id).is_some_and(|h| h.released.is_some())
                || self.motions.get(&s.id).is_some_and(|m| m.slide.is_none()))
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

    /// The stand-in thread made the stand-in of `id` it was asked for as `ask`, and
    /// kept its picture to check the window by if it `checks`.
    pub fn cover_made(&mut self, id: WindowId, ask: u64, stand_in: u32, checks: bool) {
        match self.covers.get_mut(&id) {
            Some(c) if c.stand == Stand::Asked(ask) => {
                c.stand = Stand::Made(stand_in);
                c.checks = checks;
            }
            // No longer wanted.
            _ => self.cover_ops.push(cover::Op::Drop {
                stand_in,
                order_out: false,
            }),
        }
    }

    /// The stand-in thread checked `id`, as its `ask`th ask, and found it looking
    /// as `paint` says next to its stand-in: drawn, it is shown again with the next
    /// frame. One found empty before and now as before was drawn since. Not told,
    /// it is checked again.
    pub fn cover_checked(&mut self, id: WindowId, ask: u64, paint: cover::Paint) {
        let Some(c) = self.covers.get_mut(&id) else {
            return;
        };
        let Look::Checking {
            ask: asked,
            since,
            blank,
        } = c.look
        else {
            return;
        };
        if asked != ask {
            return;
        }
        let stats = &mut self.stats.paints;
        match paint {
            cover::Paint::New => stats.new += 1,
            cover::Paint::Old => stats.old += 1,
            cover::Paint::Blank => stats.blank += 1,
            cover::Paint::Unsure => stats.unsure += 1,
        }
        c.look = match paint {
            cover::Paint::New => Look::Drawn { since },
            cover::Paint::Old if blank => Look::Drawn { since },
            cover::Paint::Old | cover::Paint::Unsure => Look::Undrawn { since, blank },
            cover::Paint::Blank => Look::Undrawn { since, blank: true },
        };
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
        let faded = self.motions.remove(&id).is_some_and(|m| m.faded)
            | self.held.get(&id).is_some_and(|h| h.faded);
        self.resets.retain(|r| *r != id);
        self.reset_failures.remove(&id);
        self.held.insert(
            id,
            Held {
                rect,
                released,
                shown: None,
                faded,
            },
        );
    }

    /// Whether the bridge can show one more window elsewhere ([`MAX_SHOWN`]).
    fn room(&self) -> bool {
        self.room_for(1)
    }

    /// Whether the bridge can show `n` more windows elsewhere: a held window can
    /// bring its companion and its stand-in. A slide made room for its companion,
    /// which its first frame brings.
    fn room_for(&self, n: usize) -> bool {
        let coming = self
            .motions
            .iter()
            .filter(|(id, m)| m.slide.is_some() && !self.companions.contains_key(id))
            .count();
        self.motions.len()
            + coming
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
            // Going out, its look heads away from wherever its target is.
            if motion.outgoing() {
                return true;
            }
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
    #[allow(clippy::too_many_arguments)]
    fn animate(
        &mut self,
        world: &World,
        sends: &[Order],
        animation: &Animation,
        apps: &HashMap<Pid, AppHandle>,
        companions: &impl Companions,
        now: Instant,
        out: &mut Vec<Placed>,
    ) {
        if sends.is_empty() {
            return;
        }
        let (mut updates, statuses) = self.spare_updates.pop().unwrap_or_default();
        let mut orders = self.spare_orders.pop().unwrap_or_default();
        // Companion and on-screen stand-in updates for unmoving held sends: appended
        // after `orders`'s entries so `placed()` still indexes `statuses` 1-to-1.
        let mut along = Vec::new();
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
            // A workspace switch slides it in or out instead.
            if jump
                && let Some(&slide) = self.slides.get(&s.id)
                && let Some(update) = self.start_slide(world, s, slide, animation, now)
            {
                updates.push(update);
                orders.push(*s);
                continue;
            }
            // Sliding out already: moving it in its corner changes nothing on screen.
            // A move takes its transform along, so it is shown again where its slide
            // has it, in the same update.
            if jump
                && hidden(s.frame, displays)
                && let Some(motion) = self.motions.get(&s.id).filter(|m| m.outgoing())
            {
                if s.moved {
                    updates.push(WindowUpdate {
                        window: s.id.0,
                        move_to: Some((s.frame.origin.x, s.frame.origin.y)),
                        show: show_with(
                            motion.at(animation, now),
                            Self::faded(&self.opacities, s.id, motion.alpha(now)),
                        ),
                        sublevel: None,
                    });
                    orders.push(*s);
                } else {
                    out.push(s.placed());
                    self.resize(s, apps, now);
                }
                continue;
            }
            if jump {
                let (motion, held) = (self.motions.remove(&s.id), self.held.remove(&s.id));
                if motion.is_some() || held.is_some() || self.resets.contains(&s.id) {
                    if !self.resets.contains(&s.id) {
                        self.resets.push(s.id);
                    }
                    self.reset_failures.remove(&s.id);
                    // Faded, at the alpha it rests at until the reset sets that.
                    let faded = motion.is_some_and(|m| m.faded) || held.is_some_and(|h| h.faded);
                    updates.push(WindowUpdate {
                        window: s.id.0,
                        move_to: s.moved.then_some((s.frame.origin.x, s.frame.origin.y)),
                        show: show_with(s.frame, faded.then(|| self.opacity(s.id))),
                        sublevel: None,
                    });
                    orders.push(*s);
                    continue;
                }
            }
            // The end of a drag takes the windows there at once, as Hyprland does:
            // each is shown at its target until it gets there. So does a resize
            // without motions (animations turned off): WindowServer moves the window
            // at once, but its app resizes it some frames later, so it would show at
            // its new origin with its old size meanwhile, its border with it. And as
            // after a drag, its app resizes it under a stand-in: the scale it is shown
            // with fits its old size or its new one, not both, and the reset that
            // follows its new size comes a frame late at times. The stand-in is not
            // waited for (the window goes there at once), so its picture is mostly of
            // the window as shown there already: one of another size than its own
            // does not tell when its app drew it ([`cover::Reply::Made`]).
            let unmoving =
                !self.moves() && s.resized && s.attempt == 1 && !self.motions.contains_key(&s.id);
            // Held at its target after a drag or a motion, and sent on: it moves on
            // from where it is shown, its stand-in with it.
            if !jump
                && room
                && self.moves()
                && self.follow == Follow::No
                && s.attempt == 1
                && showable(s.frame)
                && let Some(h) = self.held.get(&s.id)
                && h.released.is_some()
                && !h.rect.approx_eq(&s.frame, EPSILON)
            {
                let from = h.at(world.window(s.id).map(|w| w.frame));
                self.release_held(s.id, from, s.frame, now);
            }
            if !jump && (self.follow == Follow::Release || unmoving) && room && showable(s.frame) {
                if let Some(h) = self.held.get_mut(&s.id) {
                    h.rect = s.frame;
                    // Shown there until it gets there, from this send on.
                    if unmoving {
                        h.released = Some(now);
                    }
                } else {
                    self.show_held(s.id, s.frame, Some(now));
                    if unmoving && self.room_for(2) {
                        self.ask_cover(world, s.id, false, now);
                    }
                }
            }
            let rest = self.opacity(s.id);
            if let Some(h) = self.held.get_mut(&s.id) {
                // Shown at the target already: the move changes nothing on screen.
                // One resized without motions is shown there with its companion and
                // stand-in in the same transaction.
                let shown = h.at(world.window(s.id).map(|w| w.frame));
                let changed = unmoving
                    && h.shown
                        .is_none_or(|(r, ..)| r != s.frame && r != point_in(s.frame));
                h.rect = s.frame;
                let faded = h.faded;
                let alpha = faded.then_some(rest);
                self.cover_send(s);
                if !s.moved && !changed {
                    out.push(s.placed());
                    self.resize_or_wait(s, apps, now);
                    continue;
                }
                // Where frames show it: at a point under its stand-in, where it is
                // while pictures are taken, or at its target.
                let rect = match self.covers.get(&s.id) {
                    Some(c) if c.stand.hides() => point_in(s.frame),
                    Some(_) if self.covers.values().any(|c| c.pictures(now)) => shown,
                    _ => s.frame,
                };
                updates.push(WindowUpdate {
                    window: s.id.0,
                    move_to: s.moved.then_some((s.frame.origin.x, s.frame.origin.y)),
                    show: show_with(rect, alpha),
                    sublevel: None,
                });
                orders.push(*s);
                if changed {
                    let c = companions
                        .companion(s.id)
                        .filter(|_| {
                            (self.companions.contains_key(&s.id) || self.room())
                                && updates.len() + along.len() < MAX_MOVES
                        });
                    if let Some(c) = c {
                        along.push(WindowUpdate {
                            window: c.window,
                            move_to: None,
                            show: show_with(
                                border::around(s.frame, c.drawn, c.by),
                                faded.then_some(1.0),
                            ),
                            sublevel: None,
                        });
                        self.companions.insert(s.id, c.window);
                    }
                    if let Some(h) = self.held.get_mut(&s.id) {
                        h.shown = Some((rect, world.window(s.id).map(|w| w.frame.size), c));
                    }
                    let sublevel = self.sublevel(s.id);
                    if updates.len() + along.len() < MAX_MOVES
                        && let Some(cover) = self.covers.get_mut(&s.id)
                        && !matches!(cover.stand, Stand::Asked(_) | Stand::Made(_))
                    {
                        along.extend(cover.follow(s.id, s.frame, sublevel));
                    }
                }
                continue;
            }
            let fresh = !self.motions.contains_key(&s.id);
            let from = match self.motions.get_mut(&s.id) {
                _ if jump => None,
                // Out of its corner again (its app moved it): it goes on from its look
                // as a window does, no longer with its workspace.
                Some(motion) if motion.outgoing() => {
                    let from = motion.at(animation, now);
                    *motion = Moving {
                        faded: motion.faded,
                        ..Moving::new(Motion::new(from, s.frame, now))
                    };
                    self.stats.retargeted += 1;
                    Some(from)
                }
                Some(motion) => {
                    let from = motion.at(animation, now);
                    if motion.retarget(animation, s.frame, now) {
                        self.stats.retargeted += 1;
                    }
                    Some(from)
                }
                // Moves without a duration are placed as without animations; the
                // placer animates for the workspace switches only.
                None if room && s.attempt == 1 && !animation.duration.is_zero() => world
                    .window(s.id)
                    .map(|w| w.frame)
                    .filter(|f| showable(*f))
                    .inspect(|&from| {
                        self.motions
                            .insert(s.id, Moving::new(Motion::new(from, s.frame, now)));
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
            // Its app resizes it under a stand-in, which goes along: the scale its
            // frames show it with fits its old size or its new one, not both, and
            // the frame after its new size shows comes too late at times. The motion
            // does not wait for the stand-in.
            if fresh && from.is_some() && s.resized && self.room_for(2) {
                self.ask_cover(world, s.id, false, now);
            }
            if !s.moved && from.is_none() {
                out.push(s.placed());
                self.resize(s, apps, now);
                continue;
            }
            let alpha = Self::faded(
                &self.opacities,
                s.id,
                self.motions.get(&s.id).and_then(|m| m.alpha(now)),
            );
            // Hidden under its stand-in, it stays so.
            let hidden = self.covers.get(&s.id).is_some_and(|c| c.stand.hides());
            updates.push(WindowUpdate {
                window: s.id.0,
                move_to: s.moved.then_some((s.frame.origin.x, s.frame.origin.y)),
                show: from.map_or(Show::Keep, |r| {
                    show_with(if hidden { point_in(r) } else { r }, alpha)
                }),
                sublevel: None,
            });
            orders.push(*s);
        }
        updates.extend(along);
        if updates.is_empty() {
            self.spare_updates.push((updates, statuses));
            self.spare_orders.push(orders);
            return;
        }
        let batch = self.batch();
        let sending = self.sending(batch, &updates, updates.len());
        if self.send(Request::Update {
            batch,
            updates,
            verify: true,
            statuses,
        }) {
            self.in_flight.push_back((sending, orders));
        } else {
            for s in &orders {
                self.schedule.forget(s.id);
            }
        }
    }

    /// Starts the slide of a window a workspace switch sends to its corner or brings
    /// back from it, and returns the update that moves it and shows it where the
    /// slide begins. `None` when the slide does not apply (it goes the other way, or
    /// changes nothing the bridge can show) or there is no room for the window and
    /// its companion: the window is placed at once then.
    fn start_slide(
        &mut self,
        world: &World,
        s: &Order,
        slide: Slide,
        base: &Animation,
        now: Instant,
    ) -> Option<WindowUpdate> {
        let fade = slide.fade && self.fades;
        if !(fade
            || Slide {
                fade: false,
                ..slide
            }
            .shows())
            || !self.room_for(2)
        {
            return None;
        }
        let displays = world.displays();
        let by = |r: Rect| Rect {
            origin: Point {
                x: r.origin.x + slide.offset.x,
                y: r.origin.y + slide.offset.y,
            },
            size: r.size,
        };
        // Coming in: from off by the offset to its target. Going out: from where it
        // is shown to off by the offset from where it was heading.
        let (from, to) = if slide.incoming {
            if hidden(s.frame, displays) || !showable(s.frame) {
                return None;
            }
            (by(s.frame), s.frame)
        } else {
            if !hidden(s.frame, displays) {
                return None;
            }
            match (self.motions.get(&s.id), self.held.get(&s.id)) {
                (Some(m), _) => (m.at(base, now), by(m.motion.target())),
                (None, Some(h)) => (h.rect, by(h.rect)),
                (None, None) => {
                    let frame = world.window(s.id)?.frame;
                    if hidden(frame, displays) {
                        return None;
                    }
                    (frame, by(frame))
                }
            }
        };
        if !showable(from) || !showable(to) {
            return None;
        }
        let faded = self.motions.get(&s.id).is_some_and(|m| m.faded)
            || self.held.get(&s.id).is_some_and(|h| h.faded)
            || fade;
        self.held.remove(&s.id);
        self.motions.insert(
            s.id,
            Moving {
                motion: Motion::new(from, to, now),
                slide: Some(Sliding {
                    animation: slide.animation,
                    incoming: slide.incoming,
                    fade,
                    start: now,
                }),
                faded,
            },
        );
        self.resets.retain(|id| *id != s.id);
        self.reset_failures.remove(&s.id);
        self.stats.started += 1;
        self.began.get_or_insert(now);
        self.last_frame = now;
        let alpha = Self::faded(
            &self.opacities,
            s.id,
            self.motions.get(&s.id).and_then(|m| m.alpha(now)),
        );
        Some(WindowUpdate {
            window: s.id.0,
            move_to: s.moved.then_some((s.frame.origin.x, s.frame.origin.y)),
            show: show_with(from, alpha),
            sublevel: None,
        })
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
        let now = Instant::now();
        self.stats.ticks += 1;
        if let Some(last) = self.last_tick.replace(now) {
            self.stats.gap = self.stats.gap.max(now.saturating_duration_since(last));
        }
        if !self.motions.is_empty()
            && let Some(began) = self.began
        {
            self.stats.moving = now.saturating_duration_since(began);
        }
        // A resize waiting for a stand-in still not made goes out without it.
        while let Some(&id) = self.waiting.keys().find(|id| {
            self.covers.get(id).is_some_and(|c| {
                matches!(c.stand, Stand::Asked(_)) && at >= c.asked + PICTURE_PATIENCE
            })
        }) {
            self.uncover(id);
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
        let (covers, waiting, sublevels) = (&mut self.covers, &self.waiting, &self.sublevels);
        let sublevel = |id: &WindowId| sublevels.get(id).copied().unwrap_or(0);
        let (cover_ops, asks, paints) =
            (&mut self.cover_ops, &mut self.asks, &mut self.stats.paints);
        let picturing = covers.values().any(|c| c.pictures(at));
        let mut advanced = None;
        // Held windows: shown where they are held, until they get there once the drag
        // has let go of them and their apps drew them, with their stand-ins over
        // them. A window whose resize waits is shown at a point under its stand-in
        // once that has been there for a while. A window, companion or stand-in shown
        // as before at the same scale needs nothing sent.
        let opacities = &self.opacities;
        self.held.retain(|id, h| {
            let now_frame = frame(*id);
            let there = now_frame.is_some_and(|f| f.approx_eq(&h.rect, EPSILON));
            // Shown at its own frame and size by the last frame, which was answered.
            let seen = there
                && h.shown
                    .is_some_and(|(r, size, _)| r == h.rect && size == now_frame.map(|f| f.size));
            let mut cover = covers.get_mut(id);
            if let Some(released) = h.released {
                let late = at >= released + HOLD;
                let seen = now_frame.map(|f| f.size).filter(|_| seen);
                let shown = late
                    || there
                        && cover
                            .as_mut()
                            .is_none_or(|c| c.drawn(*id, seen, at, cover_ops, asks, paints));
                if shown {
                    if late
                        && cover.as_ref().is_some_and(|c| {
                            c.checks
                                && matches!(c.stand, Stand::Hidden(_))
                                && !matches!(c.look, Look::Drawn { .. })
                        })
                    {
                        paints.unpainted += 1;
                    }
                    resets.push(*id);
                    return false;
                }
            }
            if !there && let Some(c) = &mut cover {
                c.look = Look::Unchecked;
            }
            // The windows with stand-ins go elsewhere only once those have their
            // pictures, for a while, and together, as neighbours do.
            if picturing && cover.is_some() {
                return true;
            }
            let c = companions.companion(*id);
            // Once there, it is shown at its frame under its stand-in until it is
            // drawn: a picture of a window shown at a point is not of the window.
            let hide = !(there && h.released.is_some())
                && cover
                    .as_ref()
                    .is_some_and(|c| c.hides(waiting.contains_key(id), at));
            let rect = if hide { point_in(h.rect) } else { h.rect };
            let look = (rect, now_frame.map(|f| f.size), c);
            if h.shown != Some(look) {
                h.shown = Some(look);
                // Faded, at full alpha (the window at the one it rests at).
                let alpha = h.faded.then_some(1.0);
                updates.push(WindowUpdate {
                    window: id.0,
                    move_to: None,
                    show: show_with(rect, Self::faded(opacities, *id, alpha)),
                    sublevel: None,
                });
                if let Some(c) = c {
                    updates.push(WindowUpdate {
                        window: c.window,
                        move_to: None,
                        show: show_with(border::around(h.rect, c.drawn, c.by), alpha),
                        sublevel: None,
                    });
                    shown.insert(*id, c.window);
                }
            }
            // The stand-in comes over the window, then goes along with it.
            if let Some(c) = &mut cover {
                updates.extend(c.follow(*id, h.rect, sublevel(id)));
                if c.advances(hide) {
                    advanced.get_or_insert_with(Vec::new).push(*id);
                }
            }
            true
        });
        // Windows on their way, a stand-in over each that its app resizes, which
        // goes along until it gets there and is then held there as after a drag.
        let mut arrived = Vec::new();
        self.motions.retain(|id, motion| {
            let mut cover = covers.get_mut(id).filter(|_| motion.slide.is_none());
            if motion.done(&animation, at) {
                if cover.is_some() {
                    arrived.push((*id, motion.motion.target(), motion.faded));
                } else {
                    resets.push(*id);
                }
                return false;
            }
            let r = motion.at(&animation, at);
            let alpha = motion.alpha(at);
            let hide = cover
                .as_ref()
                .is_some_and(|c| c.hides(waiting.contains_key(id), at));
            updates.push(WindowUpdate {
                window: id.0,
                move_to: None,
                show: show_with(
                    if hide { point_in(r) } else { r },
                    Self::faded(opacities, *id, alpha),
                ),
                sublevel: None,
            });
            if let Some(c) = &mut cover {
                updates.extend(c.follow(*id, r, sublevel(id)));
                if c.advances(hide) {
                    advanced.get_or_insert_with(Vec::new).push(*id);
                }
            }
            let c = if motion.slide.is_some() {
                companions.any_companion(*id)
            } else {
                companions.companion(*id)
            };
            if let Some(c) = c {
                updates.push(WindowUpdate {
                    window: c.window,
                    move_to: None,
                    show: show_with(border::around(r, c.drawn, c.by), alpha),
                    sublevel: None,
                });
                shown.insert(*id, c.window);
            }
            true
        });
        for (id, rect, faded) in arrived {
            self.held.insert(
                id,
                Held {
                    rect,
                    released: Some(at),
                    shown: None,
                    faded,
                },
            );
        }
        // Stand-ins of windows neither held nor on their way go as those are shown
        // again.
        while let Some(&id) = self.covers.keys().find(|id| !self.covered(**id)) {
            self.uncover(id);
        }
        for (w, leave) in &self.leaving {
            if *leave == Leave::Next {
                updates.push(WindowUpdate {
                    window: *w,
                    move_to: None,
                    show: Show::Away,
                    sublevel: None,
                });
            }
        }
        for id in self.resets.drain(..) {
            let later = frame(id).is_some_and(|f| companions.settle(id, f));
            updates.push(WindowUpdate {
                window: id.0,
                move_to: None,
                show: Show::Reset,
                sublevel: None,
            });
            if let Some(c) = self.companions.remove(&id) {
                if later {
                    self.settling.insert(id, c);
                } else {
                    updates.push(WindowUpdate {
                        window: c,
                        move_to: None,
                        show: Show::Reset,
                        sublevel: None,
                    });
                }
            }
        }
        // Alphas to rest at on their way, in the room the update has left; a fade
        // whose timing is gone ends now.
        if !self.fadings.is_empty() {
            let fade = self.switch_fade.unwrap_or(Animation {
                duration: Duration::ZERO,
                ..animation
            });
            let mut room = MAX_MOVES.saturating_sub(updates.len());
            let opacities = &mut self.opacities;
            self.fadings.retain(|id, f| {
                if room == 0 {
                    return true;
                }
                room -= 1;
                let done = at >= f.start + fade.duration;
                let alpha = if done { f.to } else { f.at(&fade, at) };
                updates.push(WindowUpdate {
                    window: id.0,
                    move_to: None,
                    show: Show::Opacity { alpha },
                    sublevel: None,
                });
                if alpha == 1.0 {
                    opacities.remove(id);
                } else {
                    opacities.insert(*id, alpha);
                }
                !done
            });
        }
        if updates.is_empty() {
            // Only held windows, shown as they were: the clock runs, so the core
            // owes no frame.
            let idle = &mut self.stats.idle;
            idle.frames += 1;
            idle.held += u32::from(!self.held.is_empty());
            idle.covers += u32::from(!self.covers.is_empty());
            idle.leaving += u32::from(!self.leaving.is_empty());
            self.last_frame = Instant::now();
            self.spare_updates.push((updates, statuses));
            return;
        }
        let batch = self.batch();
        let sending = self.sending(batch, &updates, updates.len());
        if self.send(Request::Update {
            batch,
            updates,
            verify: false,
            statuses,
        }) {
            self.frame = Some(sending);
            self.last_frame = sending.sent;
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
            || !self.fadings.is_empty()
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
        // Closing the connection gives every window its sublevel 0, alpha 1 and
        // shadow back.
        self.sublevels.clear();
        self.unlayered.clear();
        self.opacities.clear();
        self.unrested.clear();
        self.unknown.clear();
        self.fadings.clear();
        self.shaded.clear();
        self.unshaded.clear();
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
                self.regroup = true;
                // A new connection: the old one gave every window 0 (alpha 1, its
                // shadow) back when it closed, and a Dock started again knows none.
                self.sublevels.clear();
                self.unlayered.clear();
                self.opacities.clear();
                self.unrested.clear();
                self.unknown.clear();
                self.fadings.clear();
                self.resend = true;
                self.shaded.clear();
                self.unshaded.clear();
            }
            Reply::Moved {
                batch,
                moves,
                statuses,
                timing,
            } => {
                if let Some((sending, orders)) = self.answered(batch) {
                    self.note_reply(Carried::Move, &sending, timing, now);
                    self.placed(&orders, &statuses, apps, now, out);
                    self.spare_orders.push(orders);
                }
                self.spare_moves.push((moves, statuses));
            }
            Reply::Updated {
                batch,
                updates,
                statuses,
                timing,
            } => {
                self.updates_answered(&updates, &statuses);
                // Unanswered entries: the connection went down. Said here too for
                // updates neither placing nor showing a frame (raises, sublevels).
                let down = statuses.len() < updates.len();
                if let Some(sending) = self.frame.filter(|f| f.batch == batch) {
                    self.note_reply(Carried::Frame, &sending, timing, now);
                    self.framed(batch, &updates, &statuses, now);
                } else if let Some((sending, orders)) = self.answered(batch) {
                    self.note_reply(Carried::Place, &sending, timing, now);
                    self.placed(&orders, &statuses, apps, now, out);
                    self.spare_orders.push(orders);
                }
                if down && self.up {
                    self.went_down();
                }
                self.spare_updates.push((updates, statuses));
            }
        }
        self.resize_unblocked(apps, now);
        self.finish(now, out);
    }

    fn answered(&mut self, batch: u64) -> Option<(Sending, Vec<Order>)> {
        let index = self.in_flight.iter().position(|(s, _)| s.batch == batch)?;
        self.in_flight.remove(index)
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
        if let Some(f) = self.frame.take() {
            self.stats.slowest = self
                .stats
                .slowest
                .max(now.saturating_duration_since(f.sent));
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
                (Show::At { .. } | Show::Faded { .. }, MoveStatus::Moved) => {}
                (Show::At { .. } | Show::Faded { .. }, _) => {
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
        self.last_tick = None;
        // Frames that only showed held windows started no motion: no animation,
        // unless windows waited under their stand-ins for their apps to draw them.
        let began = self.began.take();
        if began.is_some() || stats.paints != Paints::default() {
            stats.took = began.map_or(Duration::ZERO, |b| now.saturating_duration_since(b));
            out.push(Placed::Animated(stats));
        }
    }

    /// The requests with the bridge that were slower than [`SLOW`], since the last
    /// call. Kept apart from what passes and replies report, which tests compare.
    pub fn take_slow(&mut self) -> impl Iterator<Item = Placed> + '_ {
        self.slow.drain(..)
    }

    /// The AX thread finished resizing `id` to `frame`: reported if that took
    /// longer than [`SLOW_RESIZE`].
    pub fn resized(&mut self, id: WindowId, frame: Rect, now: Instant) -> Option<Placed> {
        self.schedule
            .resized(id, frame, now)
            .filter(|took| *took >= SLOW_RESIZE)
            .map(|took| Placed::Resized { id, frame, took })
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

/// [`show_at`], with the alpha a fading slide has at the time, if any.
fn show_with(r: Rect, alpha: Option<f32>) -> Show {
    match (show_at(r), alpha) {
        (
            Show::At {
                x,
                y,
                width,
                height,
            },
            Some(alpha),
        ) => Show::Faded {
            x,
            y,
            width,
            height,
            alpha,
        },
        (show, _) => show,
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
    fn a_window_moved_onto_another_display_is_set_through_ax_too() {
        let mut b = Bench::new(&[(A, LEFT)]);
        let display = |n: u32, x| meguri_core::Display {
            id: meguri_core::DisplayId(n),
            monitor: meguri_core::Monitor::named(&n.to_string()),
            name: String::new(),
            bounds: Rect::new(x, 0.0, 1008.0, 400.0),
            visible: Rect::new(x, 0.0, 1008.0, 400.0),
            current_space: None,
            scale: 1.0,
        };
        b.displays = vec![display(1, 0.0), display(2, 1008.0)];
        // Within the display, a move alone.
        let sends = b.pass(0, &[target(A, RIGHT)], false);
        assert!(sends[0].moved && !sends[0].resized);
        // Onto the other one, a move and a resize to the same frame.
        let sends = b.pass(10, &[target(A, LEFT.offset(1008.0, 0.0))], false);
        assert!(sends[0].moved && sends[0].resized);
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
            &[],
            |_| Some(FULL),
            false,
            None,
            t0,
            &mut sends,
            &mut out,
        );
        p.in_flight.push_back((
            Sending {
                batch: 7,
                sent: t0,
                ahead: 0,
                entries: 0,
                shown: 0,
                resets: 0,
            },
            sends,
        ));
        let apps = HashMap::new();
        // A was refused; B was not sent because the bridge went down.
        p.reply(
            Reply::Moved {
                batch: 7,
                moves: Vec::new(),
                statuses: vec![MoveStatus::Refused],
                timing: Timing::at(t0),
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

    #[test]
    fn reloading_a_spring_retimes_a_window_that_changed_targets() {
        use meguri_core::Spring;

        let (mut p, _) = animated();
        let old = Animation::spring(Spring {
            stiffness: 238.1191,
            damping: 24.21279333,
            mass: 1.0,
        });
        let new = Animation::spring(Spring {
            stiffness: 100.0,
            damping: 100.0,
            mass: 1.0,
        });
        let start = Instant::now();
        let goal = Rect::new(200.0, 0.0, 100.0, 100.0);
        let mut motion = Motion::new(
            Rect::new(0.0, 0.0, 100.0, 100.0),
            Rect::new(100.0, 0.0, 100.0, 100.0),
            start,
        );
        assert!(motion.retarget(&old, goal, start + ms(100)));
        let reload = start + ms(200);
        let shown = motion.at(&old, reload);
        let old_end = motion.ends_at(&old);
        p.set_animation_at(old, start);
        p.motions.insert(B, Moving::new(motion));
        p.set_animation_at(new, reload);

        let animation = p.animation.unwrap();
        let moving = &p.motions[&B];
        assert_eq!(moving.at(&animation, reload), shown);
        assert!(!moving.at(&animation, old_end).approx_eq(&goal, EPSILON));
        let end = moving.motion.ends_at(&animation);
        assert!(end > old_end);
        assert_eq!(moving.at(&animation, end), goal);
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
                timing: Timing::at(Instant::now()),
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

    /// A frame whose reply comes later than [`SLOW`] is reported, split into the
    /// time in the bridge thread's queue, with the Dock and in the core's inbox; a
    /// quick one is not. Display frames are counted with the gap between them.
    #[test]
    fn a_slow_frame_is_reported_with_where_its_time_went() {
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
        assert_eq!(p.take_slow().count(), 0, "answered at once");

        p.frame(t0 + Duration::from_millis(100), None, |_| None, &mut ());
        let (batch, updates, _) = update(&rx);
        let sent = p.frame.expect("a frame with the bridge").sent;
        let ms = Duration::from_millis;
        p.reply(
            Reply::Updated {
                batch,
                updates,
                statuses: moved(1),
                timing: Timing {
                    picked: sent + ms(2),
                    answered: sent + ms(30),
                },
            },
            &HashMap::new(),
            sent + ms(31),
            &mut out,
        );
        let slow: Vec<_> = p.take_slow().collect();
        let [Placed::Slow(s)] = slow[..] else {
            panic!("{slow:?}");
        };
        assert_eq!(s.carried, Carried::Frame);
        assert_eq!((s.queue, s.dock, s.inbox), (ms(2), ms(28), ms(1)));
        assert_eq!((s.ahead, s.entries, s.shown, s.resets), (0, 1, 1, 0));
        assert!(s.since.is_some(), "part of the animation");

        p.frame(t0 + Duration::from_millis(107), None, |_| None, &mut ());
        assert_eq!(p.stats.ticks, 2);
        assert!(p.stats.gap > Duration::ZERO);
        assert!(p.stats.moving > Duration::ZERO);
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

    /// [`Placer::apply`] for app 10 with nothing held down, as `follow` says.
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
        p.apply(
            w,
            targets,
            &[10],
            &HashMap::new(),
            &(),
            at,
            follow,
            dropped,
            None,
            &mut Vec::new(),
        );
    }

    fn shows(updates: &[WindowUpdate]) -> Vec<(u32, Show)> {
        updates.iter().map(|u| (u.window, u.show)).collect()
    }

    #[test]
    fn without_motions_a_drag_is_still_shown_by_transforms_and_its_end_goes_at_once() {
        // Animations turned off: windows move without motions, but have a clock.
        let (mut p, rx) = animated();
        p.animation = Some(Animation {
            duration: Duration::ZERO,
            ..Animation::default()
        });
        let w = world(&[(A, LEFT), (B, FULL)]);
        let frames = |id| w.window(id).map(|x| x.frame);
        let t0 = Instant::now();
        // A resize drag sends nothing: A is only shown at its target.
        pass(&mut p, &w, &[target(A, RIGHT)], Follow::Drag, t0);
        assert!(rx.try_recv().is_err(), "nothing is sent while dragging");
        assert!(p.shown_elsewhere(A));
        p.frame(t0, None, frames, &mut ());
        let (batch, updates, _) = update(&rx);
        assert_eq!(shows(&updates), [(A.0, show_at(RIGHT))]);
        answer(&mut p, batch, updates, moved(1), t0);
        // It ends: A moves there, still shown there, without a motion.
        pass(&mut p, &w, &[target(A, RIGHT)], Follow::Release, t0);
        let (batch, updates, verify) = update(&rx);
        assert!(verify);
        assert_eq!(
            updates,
            [WindowUpdate {
                window: A.0,
                move_to: Some((RIGHT.origin.x, RIGHT.origin.y)),
                show: show_at(RIGHT),
                sublevel: None,
            }]
        );
        answer(&mut p, batch, updates, moved(1), t0);
        assert!(p.motions.is_empty(), "no motion");

        // A move drag only shows the window it carries, and sends it nothing.
        let t1 = t0 + ms(7);
        let carried = Rect::new(300.0, 50.0, 500.0, 400.0);
        pass(&mut p, &w, &[target(B, carried)], Follow::Move(B), t1);
        assert!(rx.try_recv().is_err());
        assert!(p.shown_elsewhere(B));
        // Let go of: it goes to its tile at once, shown there until it gets there.
        pass_dropping(&mut p, &w, &[target(B, RIGHT)], Follow::No, Some(B), t1);
        let (batch, updates, _) = update(&rx);
        let b = updates.iter().find(|u| u.window == B.0).unwrap();
        assert_eq!(b.move_to, Some((RIGHT.origin.x, RIGHT.origin.y)));
        assert_eq!(shown(b), RIGHT);
        answer(&mut p, batch, updates, moved(1), t1);
        assert!(!p.motions.contains_key(&B), "no motion");
        assert!(p.held.get(&B).is_some_and(|h| h.released.is_some()));
    }

    #[test]
    fn without_motions_resized_windows_go_there_at_once_and_are_resized_under_stand_ins() {
        let (mut p, rx) = animated();
        p.animation = Some(Animation {
            duration: Duration::ZERO,
            ..Animation::default()
        });
        p.enable_covers();
        let w = world(&[(A, LEFT), (B, RIGHT)]);
        let t0 = Instant::now();
        let narrow = Rect::new(0.0, 0.0, 300.0, 400.0);
        let wide = Rect::new(308.0, 0.0, 700.0, 400.0);
        pass(
            &mut p,
            &w,
            &[target(A, narrow), target(B, wide)],
            Follow::No,
            t0,
        );
        // Both are shown at their targets in the update that moves B: not B at its
        // new origin with its old size until its app resizes it.
        let (batch, updates, _) = update(&rx);
        let a = updates.iter().find(|u| u.window == A.0).unwrap();
        assert_eq!((a.move_to, shown(a)), (None, narrow));
        let b = updates.iter().find(|u| u.window == B.0).unwrap();
        assert_eq!((b.move_to, shown(b)), (Some((308.0, 0.0)), wide));
        let ops = p.take_cover_ops();
        let asks: Vec<(WindowId, u64)> = ops
            .iter()
            .map(|op| match *op {
                cover::Op::Make { id, ask, .. } => (id, ask),
                _ => panic!("{ops:?}"),
            })
            .collect();
        assert_eq!(asks.len(), 2, "stand-ins, not waited for");
        answer(&mut p, batch, updates, moved(2), t0);
        // Their apps resize them once they are hidden under their stand-ins.
        assert!(p.resizes.is_empty());
        for (i, &(id, ask)) in asks.iter().enumerate() {
            p.cover_made(id, ask, STAND_IN + i as u32, false);
        }
        let stand_in = |id| STAND_IN + asks.iter().position(|(w, _)| *w == id).unwrap() as u32;
        let frames = |id| w.window(id).map(|x| x.frame);
        let seen = tick(&mut p, &rx, t0 + ms(7), frames);
        assert!(seen.contains(&(stand_in(A), above(narrow, A))), "{seen:?}");
        assert!(seen.contains(&(stand_in(B), above(wide, B))), "{seen:?}");
        let mut seen = tick(&mut p, &rx, t0 + ms(7) + COVER_SETTLE, frames);
        seen.sort_by_key(|(w, _)| *w);
        assert_eq!(
            seen,
            [
                (A.0, show_at(point_in(narrow))),
                (B.0, show_at(point_in(wide)))
            ]
        );
        let mut resizes = p.resizes.clone();
        resizes.sort_by_key(|(id, _)| id.0);
        assert_eq!(resizes, [(A, narrow), (B, wide)]);
        // There: shown again as the stand-ins go, without a check (their pictures
        // are of the windows as shown at their targets).
        let at = |id| Some(if id == A { narrow } else { wide });
        let seen = tick(&mut p, &rx, t0 + ms(14) + COVER_SETTLE, at);
        assert!(seen.contains(&(A.0, Show::Reset)) && seen.contains(&(B.0, Show::Reset)));
        assert!(!p.animating());
    }

    #[test]
    fn windows_resized_on_their_way_are_resized_under_stand_ins_that_go_along() {
        let (mut p, rx) = animated();
        p.enable_covers();
        let animation = Animation::default();
        let w = world(&[(A, LEFT), (B, RIGHT)]);
        let t0 = Instant::now();
        let narrow = Rect::new(0.0, 0.0, 300.0, 400.0);
        let wide = Rect::new(308.0, 0.0, 700.0, 400.0);
        pass(
            &mut p,
            &w,
            &[target(A, narrow), target(B, wide)],
            Follow::No,
            t0,
        );
        // The motions start at once, without waiting for the stand-ins.
        let asks: Vec<(WindowId, u64)> = p
            .take_cover_ops()
            .iter()
            .map(|op| match *op {
                cover::Op::Make { id, ask, .. } => (id, ask),
                ref op => panic!("{op:?}"),
            })
            .collect();
        assert_eq!(asks.len(), 2);
        let (batch, updates, _) = update(&rx);
        let a = updates.iter().find(|u| u.window == A.0).unwrap();
        assert_eq!((a.move_to, shown(a)), (None, LEFT));
        let b = updates.iter().find(|u| u.window == B.0).unwrap();
        assert_eq!((b.move_to, shown(b)), (Some((308.0, 0.0)), RIGHT));
        answer(&mut p, batch, updates, moved(2), t0);
        // Their resizes wait for the windows to be hidden under them.
        assert!(p.resizes.is_empty());
        assert_eq!(p.waiting.len(), 2);
        for (i, &(id, ask)) in asks.iter().enumerate() {
            p.cover_made(id, ask, STAND_IN + i as u32, false);
        }
        let stand_in = |id| STAND_IN + asks.iter().position(|(w, _)| *w == id).unwrap() as u32;
        let frames = |id| w.window(id).map(|x| x.frame);
        let on_way = |p: &Placer, id, at| p.motions[&id].at(&animation, at);

        // Made: each comes over its window where the motion has it.
        let t1 = t0 + ms(7);
        let (a, b) = (on_way(&p, A, t1), on_way(&p, B, t1));
        let seen = tick(&mut p, &rx, t1, frames);
        assert!(seen.contains(&(A.0, show_at(a))), "{seen:?}");
        assert!(seen.contains(&(stand_in(A), above(a, A))), "{seen:?}");
        assert!(seen.contains(&(stand_in(B), above(b, B))), "{seen:?}");
        // Over them for a while: the windows go to points under them, and their
        // apps resize them; the stand-ins go along.
        for t in [t1 + COVER_SETTLE, t1 + COVER_SETTLE + ms(7)] {
            let (a, b) = (on_way(&p, A, t), on_way(&p, B, t));
            let mut seen = tick(&mut p, &rx, t, frames);
            seen.sort_by_key(|(w, _)| *w);
            let mut want = vec![
                (A.0, show_at(point_in(a))),
                (B.0, show_at(point_in(b))),
                (stand_in(A), show_at(a)),
                (stand_in(B), show_at(b)),
            ];
            want.sort_by_key(|(w, _)| *w);
            assert_eq!(seen, want);
        }
        let mut resizes = p.resizes.clone();
        resizes.sort_by_key(|(id, _)| id.0);
        assert_eq!(resizes, [(A, narrow), (B, wide)]);

        // There: held under its stand-in as after a drag, and shown again as that
        // goes once its app resized it (its picture is of another size: no check).
        let end = t0 + animation.duration;
        p.frame(end, None, frames, &mut ());
        assert!(rx.try_recv().is_err(), "nothing changes on screen");
        assert!(p.motions.is_empty() && p.held.len() == 2);
        let old_b = Rect::new(308.0, 0.0, 500.0, 400.0);
        let a_drawn = |id| Some(if id == A { narrow } else { old_b });
        let seen = tick(&mut p, &rx, end + ms(7), a_drawn);
        assert_eq!(seen.len(), 4, "{seen:?}");
        assert!(seen.contains(&(A.0, Show::Reset)), "{seen:?}");
        assert!(seen.contains(&(stand_in(A), Show::Away)), "{seen:?}");
        assert!(seen.contains(&(B.0, show_at(point_in(wide)))), "{seen:?}");
        assert!(seen.contains(&(stand_in(B), show_at(wide))), "{seen:?}");
        let both = |id| Some(if id == A { narrow } else { wide });
        let seen = tick(&mut p, &rx, end + ms(14), both);
        assert!(seen.contains(&(B.0, Show::Reset)), "{seen:?}");
        assert!(seen.contains(&(stand_in(B), Show::Away)), "{seen:?}");
        assert!(p.covers.is_empty());
    }

    #[test]
    fn a_window_sent_on_under_its_stand_in_goes_on_from_its_target_with_it() {
        let (mut p, rx) = animated();
        p.enable_covers();
        let animation = Animation::default();
        let w = world(&[(A, LEFT)]);
        let t0 = Instant::now();
        let wide = Rect::new(308.0, 0.0, 700.0, 400.0);
        pass(&mut p, &w, &[target(A, wide)], Follow::No, t0);
        let [cover::Op::Make { id: A, ask, .. }] = p.take_cover_ops()[..] else {
            panic!("no stand-in asked for");
        };
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(1), t0);
        p.cover_made(A, ask, STAND_IN, false);
        // Its app has not drawn it at its new size yet.
        let old = |_| Some(Rect::new(308.0, 0.0, 500.0, 400.0));
        tick(&mut p, &rx, t0 + ms(7), old);
        tick(&mut p, &rx, t0 + ms(7) + COVER_SETTLE, old);
        assert_eq!(p.covers[&A].stand, Stand::Hidden(STAND_IN));
        let end = t0 + animation.duration;
        p.frame(end, None, old, &mut ());
        assert!(rx.try_recv().is_err());
        assert_eq!(
            tick(&mut p, &rx, end + ms(7), old),
            [(A.0, show_at(point_in(wide))), (STAND_IN, show_at(wide))]
        );

        // Sent on: it goes on from its target, still hidden, its stand-in with it,
        // and its app resizes it at once.
        let t1 = end + ms(14);
        let further = Rect::new(100.0, 0.0, 600.0, 400.0);
        pass(&mut p, &w, &[target(A, further)], Follow::No, t1);
        assert!(p.motions.contains_key(&A) && !p.held.contains_key(&A));
        assert!(p.take_cover_ops().is_empty(), "the same stand-in");
        let (batch, updates, _) = update(&rx);
        assert_eq!(
            updates,
            [WindowUpdate {
                window: A.0,
                move_to: Some((100.0, 0.0)),
                show: show_at(point_in(wide)),
                sublevel: None,
            }]
        );
        answer(&mut p, batch, updates, moved(1), t1);
        assert_eq!(p.resizes.last(), Some(&(A, further)));
        let t2 = t1 + ms(7);
        let r = p.motions[&A].at(&animation, t2);
        assert_eq!(
            tick(&mut p, &rx, t2, old),
            [(A.0, show_at(point_in(r))), (STAND_IN, show_at(r))]
        );
    }

    #[test]
    fn a_resize_does_not_wait_for_a_stand_in_slow_to_be_made() {
        let (mut p, rx) = animated();
        p.enable_covers();
        let w = world(&[(A, LEFT)]);
        let t0 = Instant::now();
        let wide = Rect::new(308.0, 0.0, 700.0, 400.0);
        pass(&mut p, &w, &[target(A, wide)], Follow::No, t0);
        let [cover::Op::Make { id: A, ask, .. }] = p.take_cover_ops()[..] else {
            panic!("no stand-in asked for");
        };
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(1), t0);
        let frames = |id| w.window(id).map(|x| x.frame);
        tick(&mut p, &rx, t0 + PICTURE_PATIENCE - ms(1), frames);
        assert!(p.resizes.is_empty() && p.waiting.contains_key(&A));
        // Not made in time: its app resizes it without one, which the window goes on
        // without.
        tick(&mut p, &rx, t0 + PICTURE_PATIENCE, frames);
        assert_eq!(p.resizes, [(A, wide)]);
        assert!(p.waiting.is_empty() && p.covers.is_empty());
        p.cover_made(A, ask, STAND_IN, false);
        assert!(matches!(
            p.take_cover_ops()[..],
            [cover::Op::Drop {
                stand_in: STAND_IN,
                order_out: false
            }]
        ));
        assert!(p.motions.contains_key(&A));
    }

    #[test]
    fn a_stand_in_goes_to_the_layer_and_the_front_its_window_goes_to() {
        let (mut p, rx) = animated();
        p.enable_covers();
        let animation = Animation::default();
        let w = world(&[(A, LEFT)]);
        let t0 = Instant::now();
        let wide = Rect::new(308.0, 0.0, 700.0, 400.0);
        pass(&mut p, &w, &[target(A, wide)], Follow::No, t0);
        let [cover::Op::Make { id: A, ask, .. }] = p.take_cover_ops()[..] else {
            panic!("no stand-in asked for");
        };
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(1), t0);
        p.cover_made(A, ask, STAND_IN, false);
        let frames = |id| w.window(id).map(|x| x.frame);
        tick(&mut p, &rx, t0 + ms(7), frames);
        let stand_in = |updates: &[WindowUpdate]| {
            let u = updates.iter().find(|u| u.window == STAND_IN).unwrap();
            (u.show, u.sublevel)
        };

        // Floated on its way: the next frame brings its stand-in right above it at
        // its new sublevel, which would otherwise order it among the tiles.
        p.layer([A], |_| Want::Layer(3), &());
        update(&rx);
        let t1 = t0 + ms(14);
        let r = p.motions[&A].at(&animation, t1);
        p.frame(t1, None, frames, &mut ());
        let (batch, updates, _) = update(&rx);
        assert_eq!(stand_in(&updates), (above(r, A), Some(3)));
        answer(&mut p, batch, updates, moved(2), t1);
        let t2 = t1 + ms(7);
        let r = p.motions[&A].at(&animation, t2);
        p.frame(t2, None, frames, &mut ());
        let (batch, updates, _) = update(&rx);
        assert_eq!(stand_in(&updates), (show_at(r), None));
        answer(&mut p, batch, updates, moved(2), t2);

        // Brought to the front, it has its stand-in right above it.
        p.raise(A, None);
        assert_eq!(
            shows(&update(&rx).1),
            [(A.0, Show::Raise), (STAND_IN, Show::Over { window: A.0 })]
        );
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
                sublevel: None,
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
        p.motions
            .insert(A, Moving::new(Motion::new(FULL, LEFT, t0)));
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
        // B is picked up: nothing is sent. B is only shown where the pointer has it,
        // and A, which takes the area, only shown there.
        let carried = Rect::new(300.0, 50.0, 500.0, 400.0);
        let targets = [target(A, FULL), target(B, carried)];
        pass(&mut p, &w, &targets, Follow::Move(B), t0);
        assert!(rx.try_recv().is_err(), "nothing is sent while carrying");
        assert!(p.motions.is_empty());
        assert!(p.shown_elsewhere(A) && p.shown_elsewhere(B));
        p.frame(t0, None, frames, &mut ());
        let (batch, updates, _) = update(&rx);
        let seen = shows(&updates);
        assert!(seen.contains(&(B.0, show_at(carried))), "{seen:?}");
        assert!(seen.contains(&(A.0, show_at(FULL))), "{seen:?}");
        assert!(updates.iter().all(|u| u.move_to.is_none()));
        answer(&mut p, batch, updates, moved(2), t0);

        // It follows the pointer; nothing is sent to either.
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

        // Let go of over the left of A: it goes into its tile from where it is shown,
        // and A to the right from where it was shown.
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
        let a = updates.iter().find(|u| u.window == A.0).unwrap();
        assert_eq!(a.move_to, Some((RIGHT.origin.x, RIGHT.origin.y)));
        assert_eq!(shown(a), FULL);
        answer(&mut p, batch, updates, moved(2), t1);
        assert!(p.motions.contains_key(&B) && !p.held.contains_key(&B));
        assert!(p.motions.contains_key(&A) && !p.held.contains_key(&A));
        p.frame(t1 + ms(400), None, frames, &mut ());
        let (_, updates, _) = update(&rx);
        let mid = shown(updates.iter().find(|u| u.window == B.0).unwrap());
        assert!(
            mid.origin.x > 0.0 && mid.origin.x < further.origin.x,
            "{mid}"
        );
    }

    #[test]
    fn without_motions_the_windows_a_move_drag_held_go_to_their_targets_at_once() {
        let (mut p, rx) = animated();
        p.animation = Some(Animation {
            duration: Duration::ZERO,
            ..Animation::default()
        });
        let w = world(&[(A, LEFT), (B, RIGHT)]);
        let t0 = Instant::now();
        let carried = Rect::new(300.0, 50.0, 500.0, 400.0);
        pass(
            &mut p,
            &w,
            &[target(A, FULL), target(B, carried)],
            Follow::Move(B),
            t0,
        );
        assert!(
            rx.try_recv().is_err(),
            "A is not resized while B is carried"
        );
        assert!(p.shown_elsewhere(A));
        pass_dropping(
            &mut p,
            &w,
            &[target(A, RIGHT), target(B, LEFT)],
            Follow::No,
            Some(B),
            t0,
        );
        let (_, updates, _) = update(&rx);
        let a = updates.iter().find(|u| u.window == A.0).unwrap();
        assert_eq!(a.move_to, Some((RIGHT.origin.x, RIGHT.origin.y)));
        assert_eq!(shown(a), RIGHT);
        assert!(p.motions.is_empty(), "no motion");
        assert!(p.held.values().all(|h| h.released.is_some()));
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
                sublevel: None,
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
            monitor: meguri_core::Monitor::named("1"),
            name: String::new(),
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
                    sublevel: None,
                },
                WindowUpdate {
                    window: B.0,
                    move_to: Some((LEFT.origin.x, LEFT.origin.y)),
                    show: Show::Keep,
                    sublevel: None,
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
                sublevel: None,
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

    /// The slides of a switch to a higher workspace on the display of [`on_display`]:
    /// the old one goes left, the new one comes from the right, both fading.
    fn slides(fade: bool) -> (Slide, Slide) {
        let slide = |incoming, x| Slide {
            animation: Animation::default(),
            offset: Point { x, y: 0.0 },
            fade,
            incoming,
        };
        (slide(false, -1100.0), slide(true, 1100.0))
    }

    fn faded(u: &WindowUpdate) -> (Rect, f32) {
        match u.show {
            Show::Faded {
                x,
                y,
                width,
                height,
                alpha,
            } => (Rect::new(x, y, width, height), alpha),
            other => panic!("{other:?} is not a faded show"),
        }
    }

    fn by(r: Rect, x: f64) -> Rect {
        Rect::new(r.origin.x + x, r.origin.y, r.size.width, r.size.height)
    }

    #[test]
    fn a_switch_slides_and_fades_the_old_workspace_out_and_the_new_one_in() {
        let (mut p, rx) = animated();
        let t0 = Instant::now();
        let mut out = Vec::new();
        let (outgoing, incoming) = slides(true);
        p.slide(A, outgoing);
        p.slide(B, incoming);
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
        // Both move at once: A to its corner, shown where it was; B to its tile,
        // shown off to the right, transparent.
        let (batch, updates, verify) = update(&rx);
        assert!(verify);
        assert_eq!(updates[0].move_to, Some((CORNER.origin.x, CORNER.origin.y)));
        assert_eq!(faded(&updates[0]), (RIGHT, 1.0));
        assert_eq!(updates[1].move_to, Some((LEFT.origin.x, LEFT.origin.y)));
        assert_eq!(faded(&updates[1]), (by(LEFT, 1100.0), 0.0));
        answer(&mut p, batch, updates, moved(2), t0);
        assert!(p.slides.is_empty(), "a slide is for one pass");
        assert!(
            !p.keeps_border_out(A, true),
            "going out, its border goes with it"
        );
        assert!(
            p.keeps_border_out(B, false),
            "coming in, not until a frame showed it"
        );
        // Its app lifts A in its corner: its target follows, its look does not.
        let lifted = Rect::new(1099.0, 468.0, 500.0, 400.0);
        let w = on_display(&[(A, lifted), (B, LEFT)]);
        let mid = t0 + Duration::from_millis(400);
        p.apply_at(
            &w,
            &[target(A, lifted), target(B, LEFT)],
            &[10],
            &HashMap::new(),
            mid,
            None,
            &mut out,
        );
        assert!(rx.try_recv().is_err(), "nothing to send");
        let k = Animation::default().curve.at(0.5);
        p.frame(mid, None, |id| w.window(id).map(|w| w.frame), &mut ());
        let (batch, updates, _) = update(&rx);
        let (a, alpha_a) = faded(updates.iter().find(|u| u.window == A.0).unwrap());
        let (b, alpha_b) = faded(updates.iter().find(|u| u.window == B.0).unwrap());
        assert!((a.origin.x - (RIGHT.origin.x - 1100.0 * k)).abs() < 1e-6);
        assert!((b.origin.x - (LEFT.origin.x + 1100.0 * (1.0 - k))).abs() < 1e-6);
        assert_eq!(a.size, RIGHT.size);
        assert!((alpha_a - (1.0 - k as f32)).abs() < 1e-6);
        assert!((alpha_b - k as f32).abs() < 1e-6);
        answer(&mut p, batch, updates, moved(2), mid);
        // Done: both are given back their own transforms and alphas.
        let end = t0 + Duration::from_millis(800);
        p.frame(end, None, |id| w.window(id).map(|w| w.frame), &mut ());
        let (batch, updates, _) = update(&rx);
        assert!(updates.iter().all(|u| u.show == Show::Reset), "{updates:?}");
        assert_eq!(updates.len(), 2);
        let done = answer(&mut p, batch, updates, moved(2), end);
        let [Placed::Animated(a)] = done[..] else {
            panic!("{done:?}");
        };
        assert_eq!((a.started, a.cut), (2, false));
    }

    /// A window resting at another alpha than 1 fades to it, not past it: every frame
    /// of a fading slide shows it at the slide's alpha of its own.
    #[test]
    fn a_fading_slide_fades_a_window_to_the_alpha_it_rests_at() {
        let (mut p, rx) = animated();
        let t0 = Instant::now();
        p.rest([B], |id| {
            if id == B {
                Rest::At(0.5)
            } else {
                Rest::Release
            }
        });
        update(&rx);
        let (_, incoming) = slides(true);
        p.slide(B, incoming);
        let w = on_display(&[(B, CORNER)]);
        p.apply_at(
            &w,
            &[target(B, LEFT)],
            &[10],
            &HashMap::new(),
            t0,
            None,
            &mut Vec::new(),
        );
        let (batch, updates, _) = update(&rx);
        assert_eq!(faded(&updates[0]).1, 0.0);
        answer(&mut p, batch, updates, moved(1), t0);
        let mid = t0 + Duration::from_millis(400);
        let w = on_display(&[(B, LEFT)]);
        p.frame(mid, None, |id| w.window(id).map(|w| w.frame), &mut ());
        let (batch, updates, _) = update(&rx);
        let k = Animation::default().curve.at(0.5) as f32;
        assert!((faded(&updates[0]).1 - 0.5 * k).abs() < 1e-6);
        answer(&mut p, batch, updates, moved(1), mid);
        // Focused mid-way: the frames from then on fade it to its new alpha (the
        // bridge sets that only with its reset).
        p.rest([B], |id| {
            if id == B {
                Rest::At(1.0)
            } else {
                Rest::Release
            }
        });
        assert_eq!(shows(&update(&rx).1), [(B.0, Show::Opacity { alpha: 1.0 })]);
        let later = t0 + Duration::from_millis(600);
        p.frame(later, None, |id| w.window(id).map(|w| w.frame), &mut ());
        let (_, updates, _) = update(&rx);
        let k = Animation::default().curve.at(0.75) as f32;
        assert!((faded(&updates[0]).1 - k).abs() < 1e-6);
    }

    /// A window picked up or let go of mid-fade is shown at the alpha it rests at,
    /// not at full alpha, until its reset sets that.
    #[test]
    fn a_window_picked_up_while_it_fades_in_is_held_at_the_alpha_it_rests_at() {
        let (mut p, rx) = animated();
        let t0 = Instant::now();
        p.rest([B], |id| {
            if id == B {
                Rest::At(0.5)
            } else {
                Rest::Release
            }
        });
        update(&rx);
        let (_, incoming) = slides(true);
        p.slide(B, incoming);
        let w = on_display(&[(B, CORNER)]);
        pass(&mut p, &w, &[target(B, LEFT)], Follow::No, t0);
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(1), t0);
        let w = on_display(&[(B, LEFT)]);
        let frames = |id| w.window(id).map(|w| w.frame);
        let mid = t0 + ms(400);
        let carried = Rect::new(300.0, 50.0, 500.0, 400.0);
        pass(&mut p, &w, &[target(B, carried)], Follow::Move(B), mid);
        p.frame(mid, None, frames, &mut ());
        let (batch, updates, _) = update(&rx);
        assert_eq!(faded(&updates[0]), (carried, 0.5));
        answer(&mut p, batch, updates, moved(1), mid);
        pass_dropping(&mut p, &w, &[target(B, LEFT)], Follow::No, Some(B), mid);
        p.frame(mid + ms(7), None, frames, &mut ());
        let (_, updates, _) = update(&rx);
        assert_eq!(faded(&updates[0]).1, 0.5);
    }

    /// With `fadeSwitch`, a new alpha to rest at is not sent at once: the frames fade
    /// the window there from where it is, a change mid-way starts over from there,
    /// and one released is given 1 back at once.
    #[test]
    fn a_window_fades_to_a_new_alpha_to_rest_at() {
        let (mut p, rx) = animated();
        p.set_switch_fade(Some(Animation::default()));
        let only = |rest: Rest| move |id: WindowId| if id == B { rest } else { Rest::Release };
        let none = |_: WindowId| None;
        let t0 = Instant::now();
        let k = |t: f64| Animation::default().curve.at(t) as f32;
        let alpha = |updates: &[WindowUpdate]| match shows(updates)[..] {
            [(w, Show::Opacity { alpha })] if w == B.0 => alpha,
            ref other => panic!("{other:?} is not one alpha of B"),
        };
        p.rest_at([B], only(Rest::At(0.5)), t0);
        assert!(rx.try_recv().is_err(), "the frames send it");
        assert!(p.animating());
        p.frame(t0 + ms(400), None, none, &mut ());
        let (batch, updates, _) = update(&rx);
        let mid = 1.0 - 0.5 * k(0.5);
        assert!((alpha(&updates) - mid).abs() < 1e-6);
        assert!((p.opacity(B) - mid).abs() < 1e-6);
        answer(&mut p, batch, updates, moved(1), t0 + ms(400));
        // The same alpha again changes nothing; back to 1 starts over from here.
        p.rest_at([B], only(Rest::At(0.5)), t0 + ms(400));
        p.rest_at([B], only(Rest::At(1.0)), t0 + ms(400));
        assert!(rx.try_recv().is_err());
        p.frame(t0 + ms(800), None, none, &mut ());
        let (batch, updates, _) = update(&rx);
        assert!((alpha(&updates) - (mid + (1.0 - mid) * k(0.5))).abs() < 1e-6);
        answer(&mut p, batch, updates, moved(1), t0 + ms(800));
        p.frame(t0 + ms(1200), None, none, &mut ());
        let (batch, updates, _) = update(&rx);
        assert_eq!(alpha(&updates), 1.0);
        answer(&mut p, batch, updates, moved(1), t0 + ms(1200));
        assert!(!p.animating() && p.opacity(B) == 1.0);
        // Released mid-fade: 1 at once, and nothing left to fade.
        p.rest_at([B], only(Rest::At(0.5)), t0 + ms(1200));
        p.frame(t0 + ms(1600), None, none, &mut ());
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(1), t0 + ms(1600));
        p.rest_at([B], |_| Rest::Release, t0 + ms(1600));
        assert_eq!(alpha(&update(&rx).1), 1.0);
        assert!(!p.animating());
        // Without animations, at once.
        p.stop_animating();
        p.rest_at([B], only(Rest::At(0.5)), t0 + ms(1600));
        assert_eq!(alpha(&update(&rx).1), 0.5);
    }

    #[test]
    fn a_window_that_goes_away_keeps_its_last_alpha_until_it_returns() {
        let (mut p, rx) = animated();
        p.set_switch_fade(Some(Animation::default()));
        let t0 = Instant::now();
        let mid = t0 + ms(400);
        p.rest_at([B], |_| Rest::At(0.5), t0);
        p.frame(mid, None, |_| None, &mut ());
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(1), mid);
        let alpha = p.opacity(B);
        assert!(alpha > 0.5 && alpha < 1.0);

        p.rest_at([], |_| Rest::Keep, mid);
        let back = t0 + ms(1200);
        p.frame(back, None, |_| None, &mut ());
        assert!(rx.try_recv().is_err());
        assert!(!p.animating());
        assert_eq!(p.opacity(B), alpha);

        p.rest_at([B], |_| Rest::At(0.5), back);
        p.frame(back, None, |_| None, &mut ());
        let (batch, updates, _) = update(&rx);
        assert_eq!(shows(&updates), [(B.0, Show::Opacity { alpha })]);
        answer(&mut p, batch, updates, moved(1), back);
        p.frame(back + ms(800), None, |_| None, &mut ());
        assert_eq!(shows(&update(&rx).1), [(B.0, Show::Opacity { alpha: 0.5 })]);
    }

    /// Windows rest at the alphas they want; only changes go out, one that no longer
    /// wants one (or is gone) gets 1 back, one away keeps its alpha, and one the
    /// bridge refused is not asked again until it wants 1, the processes in scope
    /// change, or the bridge comes back.
    #[test]
    fn windows_rest_at_the_alphas_they_want() {
        let (mut p, rx) = animated();
        let rested = |u: &[WindowUpdate]| -> Vec<(u32, Show)> {
            u.iter().map(|u| (u.window, u.show)).collect()
        };
        let both = |a: Rest, b: Rest| {
            move |id: WindowId| {
                [(A, a), (B, b)]
                    .iter()
                    .find(|w| w.0 == id)
                    .map_or(Rest::Release, |w| w.1)
            }
        };
        let only = |w: WindowId, rest: Rest| {
            move |id: WindowId| if id == w { rest } else { Rest::Release }
        };
        let refuse = |p: &mut Placer, rx: &mpsc::Receiver<Request>| {
            let (batch, updates, _) = update(rx);
            let statuses = vec![MoveStatus::Refused; updates.len()];
            p.reply(
                Reply::Updated {
                    batch,
                    updates,
                    statuses,
                    timing: Timing::at(Instant::now()),
                },
                &HashMap::new(),
                Instant::now(),
                &mut Vec::new(),
            );
        };
        // The focused window at 1 sends nothing; the other goes to its alpha.
        p.rest([A, B], both(Rest::At(1.0), Rest::At(0.8)));
        let (_, updates, verify) = update(&rx);
        assert!(!verify);
        assert_eq!(rested(&updates), [(B.0, Show::Opacity { alpha: 0.8 })]);
        assert_eq!((p.opacity(A), p.opacity(B)), (1.0, 0.8));
        p.rest([A, B], both(Rest::At(1.0), Rest::At(0.8)));
        assert!(rx.try_recv().is_err(), "nothing changed");
        // The focus goes to B.
        p.rest([A, B], both(Rest::At(0.8), Rest::At(1.0)));
        assert_eq!(
            rested(&update(&rx).1),
            [
                (A.0, Show::Opacity { alpha: 0.8 }),
                (B.0, Show::Opacity { alpha: 1.0 })
            ]
        );
        // A is away: it keeps its alpha. Then it is gone: 1 back.
        p.rest([B], both(Rest::Keep, Rest::At(1.0)));
        assert!(rx.try_recv().is_err());
        assert_eq!(p.opacity(A), 0.8);
        p.rest([B], only(B, Rest::At(1.0)));
        assert_eq!(
            rested(&update(&rx).1),
            [(A.0, Show::Opacity { alpha: 1.0 })]
        );
        // Refused: not asked again while it wants another alpha.
        p.rest([B], only(B, Rest::At(0.5)));
        refuse(&mut p, &rx);
        assert_eq!(p.opacity(B), 1.0);
        p.rest([B], only(B, Rest::At(0.5)));
        assert!(rx.try_recv().is_err());
        // Wanting 1, it is sent 1: the bridge kept whatever it had.
        p.rest([B], only(B, Rest::At(1.0)));
        assert_eq!(
            rested(&update(&rx).1),
            [(B.0, Show::Opacity { alpha: 1.0 })]
        );
        p.rest([B], only(B, Rest::At(0.5)));
        assert_eq!(
            rested(&update(&rx).1),
            [(B.0, Show::Opacity { alpha: 0.5 })],
            "wanting 1 asks again"
        );
        // Refused a change, B keeps the alpha it had (0.5): wanting 1, it gets 1,
        // though 1 is what is known of it.
        p.rest([B], only(B, Rest::At(0.7)));
        refuse(&mut p, &rx);
        assert_eq!(p.opacity(B), 1.0);
        p.rest([B], only(B, Rest::At(1.0)));
        assert_eq!(
            rested(&update(&rx).1),
            [(B.0, Show::Opacity { alpha: 1.0 })]
        );
        p.rest([B], only(B, Rest::At(1.0)));
        assert!(rx.try_recv().is_err(), "known again");
        // So with one released.
        p.rest([B], only(B, Rest::At(0.7)));
        refuse(&mut p, &rx);
        p.rest([], only(A, Rest::At(1.0)));
        assert_eq!(
            rested(&update(&rx).1),
            [(B.0, Show::Opacity { alpha: 1.0 })]
        );
        // An alpha that is not a number counts as 1.
        p.rest([B], only(B, Rest::At(f32::NAN)));
        assert!(rx.try_recv().is_err());
        p.rest([B], only(B, Rest::At(0.5)));
        update(&rx);
        // The bridge going down gives every window 1 back: all go out again.
        p.went_down();
        assert_eq!(p.opacity(B), 1.0);
        p.rest([B], only(B, Rest::At(0.5)));
        assert!(rx.try_recv().is_err(), "not while it is down");
        p.reply(Reply::Up, &HashMap::new(), Instant::now(), &mut Vec::new());
        // Back, maybe to a Dock started again: every window goes once, 1 too.
        p.rest([A, B], both(Rest::At(1.0), Rest::At(0.5)));
        assert_eq!(
            rested(&update(&rx).1),
            [
                (A.0, Show::Opacity { alpha: 1.0 }),
                (B.0, Show::Opacity { alpha: 0.5 })
            ]
        );
        p.rest([A, B], both(Rest::At(1.0), Rest::At(0.5)));
        assert!(rx.try_recv().is_err(), "once");
        // Without a bridge that sets alphas, nothing goes.
        p.fades = false;
        p.rest([B], only(B, Rest::At(0.4)));
        assert!(rx.try_recv().is_err());
    }

    /// Windows go without their shadow as they want; only changes go out, one that
    /// wants it again (or is gone) is given it back, one away keeps what it has, and
    /// one the bridge did not take the shadow of is not asked again until it wants
    /// it, the processes in scope change, or the bridge comes back.
    #[test]
    fn windows_go_without_their_shadow_as_they_want() {
        let (mut p, rx) = animated();
        let shadows = |u: &[WindowUpdate]| -> Vec<(u32, Show)> {
            u.iter().map(|u| (u.window, u.show)).collect()
        };
        let off = Show::Shadow { shown: false };
        let on = Show::Shadow { shown: true };
        let both = |a: Shadow, b: Shadow| {
            move |id: WindowId| {
                [(A, a), (B, b)]
                    .iter()
                    .find(|w| w.0 == id)
                    .map_or(Shadow::On, |w| w.1)
            }
        };
        let answer_with = |p: &mut Placer, rx: &mpsc::Receiver<Request>, status| {
            let (batch, updates, _) = update(rx);
            let statuses = vec![status; updates.len()];
            p.reply(
                Reply::Updated {
                    batch,
                    updates,
                    statuses,
                    timing: Timing::at(Instant::now()),
                },
                &HashMap::new(),
                Instant::now(),
                &mut Vec::new(),
            );
        };
        // Everything with its shadow sends nothing.
        p.shade([A, B], both(Shadow::On, Shadow::On));
        assert!(rx.try_recv().is_err());
        p.shade([A, B], both(Shadow::On, Shadow::Off));
        let (_, updates, verify) = update(&rx);
        assert!(!verify);
        assert_eq!(shadows(&updates), [(B.0, off)]);
        p.shade([A, B], both(Shadow::On, Shadow::Off));
        assert!(rx.try_recv().is_err(), "nothing changed");
        p.shade([A, B], both(Shadow::Off, Shadow::On));
        assert_eq!(shadows(&update(&rx).1), [(A.0, off), (B.0, on)]);
        // A is away: it keeps what it has. Then it is gone: its shadow back.
        p.shade([B], both(Shadow::Keep, Shadow::On));
        assert!(rx.try_recv().is_err());
        p.shade([B], both(Shadow::On, Shadow::On));
        assert_eq!(shadows(&update(&rx).1), [(A.0, on)]);
        // Refused: not asked again while it wants it away.
        p.shade([B], both(Shadow::On, Shadow::Off));
        answer_with(&mut p, &rx, MoveStatus::Refused);
        p.shade([B], both(Shadow::On, Shadow::Off));
        assert!(rx.try_recv().is_err());
        // Wanting it, nothing goes: it was never taken. Then it is asked again.
        p.shade([B], both(Shadow::On, Shadow::On));
        assert!(rx.try_recv().is_err());
        p.shade([B], both(Shadow::On, Shadow::Off));
        assert_eq!(shadows(&update(&rx).1), [(B.0, off)]);
        // Not taken for WindowServer's error: as refused.
        p.shade([B], both(Shadow::On, Shadow::On));
        update(&rx);
        p.shade([B], both(Shadow::On, Shadow::Off));
        answer_with(&mut p, &rx, MoveStatus::Failed(1000));
        p.shade([B], both(Shadow::On, Shadow::Off));
        assert!(rx.try_recv().is_err(), "not asked again");
        p.shade([B], both(Shadow::On, Shadow::On));
        assert!(rx.try_recv().is_err(), "it has it");
        // The bridge going down gives every window its shadow back: all go out again.
        p.shade([B], both(Shadow::On, Shadow::Off));
        update(&rx);
        p.went_down();
        p.shade([B], both(Shadow::On, Shadow::Off));
        assert!(rx.try_recv().is_err(), "not while it is down");
        p.reply(Reply::Up, &HashMap::new(), Instant::now(), &mut Vec::new());
        p.shade([A, B], both(Shadow::On, Shadow::Off));
        assert_eq!(shadows(&update(&rx).1), [(B.0, off)], "asked afresh");
        // Without a bridge that takes shadows, nothing goes.
        p.shades = false;
        p.shade([A], both(Shadow::Off, Shadow::Off));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_window_picked_up_while_it_fades_in_is_held_at_full_alpha() {
        let (mut p, rx) = animated();
        let t0 = Instant::now();
        let (_, incoming) = slides(true);
        p.slide(B, incoming);
        let w = on_display(&[(B, CORNER)]);
        pass(&mut p, &w, &[target(B, LEFT)], Follow::No, t0);
        let (batch, updates, _) = update(&rx);
        assert_eq!(faded(&updates[0]).1, 0.0);
        answer(&mut p, batch, updates, moved(1), t0);
        // Picked up mid-way: shown where the pointer has it, no longer see-through.
        let w = on_display(&[(B, LEFT)]);
        let frames = |id| w.window(id).map(|w| w.frame);
        let mid = t0 + ms(400);
        let carried = Rect::new(300.0, 50.0, 500.0, 400.0);
        pass(&mut p, &w, &[target(B, carried)], Follow::Move(B), mid);
        p.frame(mid, None, frames, &mut ());
        let (batch, updates, _) = update(&rx);
        assert_eq!(faded(&updates[0]), (carried, 1.0));
        answer(&mut p, batch, updates, moved(1), mid);
        // Let go of: it goes back from there, still at full alpha until its reset.
        pass_dropping(&mut p, &w, &[target(B, LEFT)], Follow::No, Some(B), mid);
        p.frame(mid + ms(7), None, frames, &mut ());
        let (_, updates, _) = update(&rx);
        assert_eq!(faded(&updates[0]).1, 1.0);
    }

    #[test]
    fn a_window_moved_back_into_its_corner_as_it_slides_out_is_shown_where_its_slide_has_it() {
        let (mut p, rx) = animated();
        let t0 = Instant::now();
        let (outgoing, _) = slides(true);
        p.slide(A, outgoing);
        let w = on_display(&[(A, RIGHT)]);
        pass(&mut p, &w, &[target(A, CORNER)], Follow::No, t0);
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(1), t0);
        // Its app moved it within its corner: it goes back, still shown on its way
        // out, though the move takes its transform along.
        let lifted = Rect::new(1099.0, 468.0, 500.0, 400.0);
        let w = on_display(&[(A, lifted)]);
        // Sent again once it had time to get there.
        let later = t0 + SETTLE + ms(100);
        pass(&mut p, &w, &[target(A, CORNER)], Follow::No, later);
        let (_, updates, _) = update(&rx);
        assert_eq!(updates[0].move_to, Some((CORNER.origin.x, CORNER.origin.y)));
        let k = Animation::default().curve.at(0.75);
        let (r, alpha) = faded(&updates[0]);
        assert!((r.origin.x - (RIGHT.origin.x - 1100.0 * k)).abs() < 1e-6);
        assert!((alpha - (1.0 - k as f32)).abs() < 1e-6);
    }

    /// A slide starts only with room for its companion too, which its first frame
    /// brings.
    #[test]
    fn slides_start_only_with_room_for_their_companions() {
        let (mut p, rx) = animated();
        p.resets
            .extend((0..MAX_SHOWN as u32 - 3).map(|i| WindowId(5000 + i)));
        let (outgoing, _) = slides(false);
        p.slide(A, outgoing);
        p.slide(B, outgoing);
        let w = on_display(&[(A, LEFT), (B, RIGHT)]);
        let targets = [target(A, CORNER), target(B, CORNER)];
        pass(&mut p, &w, &targets, Follow::No, Instant::now());
        let (_, updates, _) = update(&rx);
        assert_eq!(updates.len(), 2);
        assert_eq!(p.motions.len(), 1, "room for one window and its companion");
    }

    #[test]
    fn switching_back_mid_way_slides_in_again_from_the_side() {
        let (mut p, rx) = animated();
        let t0 = Instant::now();
        let mut out = Vec::new();
        let (outgoing, _) = slides(false);
        p.slide(A, outgoing);
        let w = on_display(&[(A, RIGHT)]);
        p.apply_at(
            &w,
            &[target(A, CORNER)],
            &[10],
            &HashMap::new(),
            t0,
            None,
            &mut out,
        );
        let (batch, updates, _) = update(&rx);
        assert_eq!(shown(&updates[0]), RIGHT);
        answer(&mut p, batch, updates, moved(1), t0);
        // Back to its workspace: it comes in from the left, the way it went.
        let w = on_display(&[(A, CORNER)]);
        let mid = t0 + Duration::from_millis(300);
        let back = Slide {
            offset: Point { x: -1100.0, y: 0.0 },
            incoming: true,
            ..outgoing
        };
        p.slide(A, back);
        p.apply_at(
            &w,
            &[target(A, RIGHT)],
            &[10],
            &HashMap::new(),
            mid,
            None,
            &mut out,
        );
        let (_, updates, _) = update(&rx);
        assert_eq!(updates[0].move_to, Some((RIGHT.origin.x, RIGHT.origin.y)));
        assert_eq!(shown(&updates[0]), by(RIGHT, -1100.0));
        assert_eq!(p.motions[&A].motion.target(), RIGHT);
        assert!(!p.motions[&A].outgoing());
    }

    #[test]
    fn a_slide_that_changes_nothing_shown_places_at_once() {
        let (mut p, rx) = animated();
        let t0 = Instant::now();
        let mut out = Vec::new();
        // A fade alone, with a bridge that cannot fade.
        p.fades = false;
        let (outgoing, incoming) = slides(true);
        p.slide(
            A,
            Slide {
                offset: Point { x: 0.0, y: 0.0 },
                ..outgoing
            },
        );
        // A slide that fades too, which goes on without the fade.
        p.slide(B, incoming);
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
        let (_, updates, _) = update(&rx);
        assert_eq!(updates[0].show, Show::Keep);
        assert_eq!(shown(&updates[1]), by(LEFT, 1100.0));
        assert!(!p.motions.contains_key(&A));
        assert_eq!(p.motions[&B].alpha(t0), None);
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
                timing: Timing::at(Instant::now()),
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

    /// Each companion goes into its window's ordering group, in one update per
    /// [`MAX_MOVES`] whose answer nothing waits for (one not applied is warned of,
    /// once); none goes while the bridge is down or cannot group windows. Once the
    /// bridge is back, all are to go again.
    #[test]
    fn companions_go_into_their_windows_ordering_groups() {
        let (mut p, rx) = animated();
        p.group(&[(A, RING), (B, RING + 1)]);
        let (batch, updates, verify) = update(&rx);
        assert!(!verify);
        assert_eq!(
            shows(&updates),
            [
                (RING, Show::Group { window: A.0 }),
                (RING + 1, Show::Group { window: B.0 })
            ]
        );
        assert!(
            updates
                .iter()
                .all(|u| u.move_to.is_none() && u.sublevel.is_none())
        );
        let out = answer(
            &mut p,
            batch,
            updates,
            vec![MoveStatus::Moved; 2],
            Instant::now(),
        );
        assert!(out.is_empty() && p.in_flight.is_empty());
        assert!(!p.group_warned);
        p.group(&[(A, RING), (B, RING + 1)]);
        let (batch, updates, _) = update(&rx);
        let out = answer(
            &mut p,
            batch,
            updates,
            vec![MoveStatus::Moved, MoveStatus::Refused],
            Instant::now(),
        );
        assert!(out.is_empty() && p.in_flight.is_empty());
        assert_eq!(p.group_failures, [(B, MoveStatus::Refused)]);
        p.warn_group_failures(|id| id == B);
        assert!(p.group_warned, "a group not applied is warned of");
        assert!(p.group_failures.is_empty());
        let many: Vec<_> = (0..MAX_MOVES as u32 + 1)
            .map(|i| (WindowId(i + 1), RING + i))
            .collect();
        p.group(&many);
        assert_eq!(update(&rx).1.len(), MAX_MOVES);
        assert_eq!(update(&rx).1.len(), 1);
        p.groups = false;
        p.group(&[(A, RING)]);
        assert!(rx.try_recv().is_err());
        p.groups = true;
        p.went_down();
        p.group(&[(A, RING)]);
        assert!(rx.try_recv().is_err());
        assert!(!p.take_regroup());
        p.reply(Reply::Up, &HashMap::new(), Instant::now(), &mut Vec::new());
        assert!(p.take_regroup(), "back: all go again");
        assert!(!p.take_regroup());
    }

    /// A group refused because its window closed before it reached the bridge is
    /// not warned of and leaves the one warning for a group that went wrong.
    #[test]
    fn a_group_refused_for_a_closed_window_is_not_warned_of() {
        let (mut p, rx) = animated();
        let refuse = |p: &mut Placer, groups: &[(WindowId, u32)]| {
            p.group(groups);
            let (batch, updates, _) = update(&rx);
            let n = updates.len();
            answer(
                p,
                batch,
                updates,
                vec![MoveStatus::Refused; n],
                Instant::now(),
            );
        };
        refuse(&mut p, &[(A, RING)]);
        p.warn_group_failures(|id| id != A);
        assert!(!p.group_warned, "A closed: nothing went wrong");
        assert!(p.group_failures.is_empty());
        refuse(&mut p, &[(B, RING + 1)]);
        p.warn_group_failures(|id| id != A);
        assert!(p.group_warned, "B is open: warned of");
        refuse(&mut p, &[(B, RING + 1)]);
        assert!(p.group_failures.is_empty(), "warned once: no more kept");
    }

    /// Windows get the sublevels they want, each with its companion right above it at
    /// the same sublevel; only changes go out, one that no longer wants one gets 0
    /// back, and one the bridge refused is not asked again until it comes back.
    #[test]
    fn windows_get_the_sublevels_they_want_with_their_companions() {
        let (mut p, rx) = animated();
        let rings = Rings::default();
        let layered = |u: &[WindowUpdate]| -> Vec<(u32, Show, Option<i32>)> {
            u.iter().map(|u| (u.window, u.show, u.sublevel)).collect()
        };
        let both = |a: Want, b: Want| {
            move |id: WindowId| {
                [(A, a), (B, b)]
                    .iter()
                    .find(|w| w.0 == id)
                    .map_or(Want::Release, |w| w.1)
            }
        };
        let only = |w: WindowId, want: Want| {
            move |id: WindowId| if id == w { want } else { Want::Release }
        };
        let answer = |p: &mut Placer, rx: &mpsc::Receiver<Request>, status: Option<MoveStatus>| {
            let (batch, updates, _) = update(rx);
            let statuses = status.map(|s| vec![s; updates.len()]).unwrap_or_default();
            p.reply(
                Reply::Updated {
                    batch,
                    updates,
                    statuses,
                    timing: Timing::at(Instant::now()),
                },
                &HashMap::new(),
                Instant::now(),
                &mut Vec::new(),
            );
        };
        p.layer([A, B], both(Want::Layer(-20), Want::Layer(0)), &rings);
        let (_, updates, verify) = update(&rx);
        assert!(!verify);
        assert_eq!(
            layered(&updates),
            [
                (A.0, Show::Keep, Some(-20)),
                (RING, Show::Over { window: A.0 }, Some(-20))
            ]
        );
        assert_eq!((p.sublevel(A), p.sublevel(B)), (-20, 0));
        // Nothing changed: nothing goes.
        p.layer([A, B], both(Want::Layer(-20), Want::Layer(0)), &rings);
        assert!(rx.try_recv().is_err());
        // A is away (minimized): it keeps its sublevel, and is not given 0 back.
        p.layer([B], both(Want::Keep, Want::Layer(0)), &rings);
        assert!(rx.try_recv().is_err());
        assert_eq!(p.sublevel(A), -20);
        // A floats, B is pinned.
        p.layer([A, B], both(Want::Layer(0), Want::Layer(3)), &rings);
        assert_eq!(
            layered(&update(&rx).1),
            [
                (A.0, Show::Keep, Some(0)),
                (RING, Show::Over { window: A.0 }, Some(0)),
                (B.0, Show::Keep, Some(3))
            ]
        );
        // B left the scope (or is gone): 0 back.
        p.layer([A], only(A, Want::Layer(0)), &rings);
        assert_eq!(layered(&update(&rx).1), [(B.0, Show::Keep, Some(0))]);
        // A, released, goes without its companion, which goes with it.
        p.layer([A], only(A, Want::Layer(-20)), &rings);
        update(&rx);
        p.layer([], only(B, Want::Release), &rings);
        assert_eq!(layered(&update(&rx).1), [(A.0, Show::Keep, Some(0))]);
        // Refused: not asked again while it wants one, until the processes in scope
        // change.
        p.layer([B], only(B, Want::Layer(3)), &rings);
        answer(&mut p, &rx, Some(MoveStatus::Refused));
        assert_eq!(p.sublevel(B), 0);
        p.layer([B], only(B, Want::Layer(3)), &rings);
        assert!(rx.try_recv().is_err());
        p.apply_at(
            &world(&[]),
            &[],
            &[10, 11],
            &HashMap::new(),
            Instant::now(),
            None,
            &mut Vec::new(),
        );
        assert!(matches!(rx.try_recv(), Ok(Request::Manage(_))));
        p.layer([B], only(B, Want::Layer(3)), &rings);
        answer(&mut p, &rx, Some(MoveStatus::Moved));
        assert_eq!(p.sublevel(B), 3);
        // The bridge going down gives every window 0 back: all go out again.
        p.layer([A, B], both(Want::Layer(-20), Want::Layer(3)), &rings);
        update(&rx);
        p.went_down();
        assert_eq!(p.sublevel(A), 0);
        p.up = true;
        p.layer([A, B], both(Want::Layer(-20), Want::Layer(3)), &rings);
        assert_eq!(
            layered(&update(&rx).1),
            [
                (A.0, Show::Keep, Some(-20)),
                (RING, Show::Over { window: A.0 }, Some(-20)),
                (B.0, Show::Keep, Some(3))
            ]
        );
        // So does a new connection, even if the old one was not seen going down
        // (a manage that failed has no answer).
        p.reply(Reply::Up, &HashMap::new(), Instant::now(), &mut Vec::new());
        assert_eq!((p.sublevel(A), p.sublevel(B)), (0, 0));
        p.layer([A, B], both(Want::Layer(-20), Want::Layer(3)), &rings);
        assert_eq!(update(&rx).1.len(), 3);
        // A sublevel the bridge could not send (the connection went down) is a
        // connection gone: nothing more goes until it is back.
        p.layer([A], only(A, Want::Layer(0)), &rings);
        answer(&mut p, &rx, None);
        assert!(!p.layers());
        p.layer([A], only(A, Want::Layer(-20)), &rings);
        assert!(rx.try_recv().is_err());
        p.reply(Reply::Up, &HashMap::new(), Instant::now(), &mut Vec::new());
        // Without a bridge that sets sublevels, nothing goes.
        p.layers = false;
        p.layer([A], only(A, Want::Layer(0)), &rings);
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
        p.motions
            .insert(A, Moving::new(Motion::new(FULL, RIGHT, t0)));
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
            .insert(A, Moving::new(Motion::new(FULL, RIGHT, Instant::now())));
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
        assert_eq!(p.motions[&A].motion.target(), LEFT);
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
        assert_eq!(p.motions[&A].motion.target(), RIGHT);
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
        assert_eq!(p.motions[&A].motion.target(), LEFT);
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

    /// Has a frame at `at` find A at `frame`, its target, under its stand-in, which
    /// asks the stand-in thread to check it, and answers that it looks as `paint`
    /// says.
    fn checked(
        p: &mut Placer,
        rx: &mpsc::Receiver<Request>,
        at: Instant,
        frame: Rect,
        paint: cover::Paint,
    ) {
        p.frame(at, None, |_| Some(frame), &mut ());
        // The first frame to find it there shows it at its own frame under its
        // stand-in, and once that is answered, the next one has it checked.
        if let Ok(request) = rx.try_recv() {
            let Request::Update { batch, updates, .. } = request else {
                panic!("not an update");
            };
            assert_eq!(
                shows(&updates),
                [(A.0, show_at(frame))],
                "not shown before it is checked"
            );
            assert!(p.take_cover_ops().is_empty(), "not checked before");
            let n = updates.len();
            answer(p, batch, updates, moved(n), at);
            p.frame(at, None, |_| Some(frame), &mut ());
            assert!(rx.try_recv().is_err());
        }
        let ops = p.take_cover_ops();
        let [
            cover::Op::Check {
                id: A,
                stand_in: STAND_IN,
                size,
                ask,
            },
        ] = ops[..]
        else {
            panic!("{ops:?}");
        };
        assert_eq!(size, (frame.size.width, frame.size.height));
        p.cover_checked(A, ask, paint);
    }

    /// A placer with stand-ins and A, dragged from FULL to LEFT and let go of at the
    /// time returned, hidden under its stand-in with its resize handed out.
    fn covered() -> (Placer, mpsc::Receiver<Request>, World, Instant) {
        covered_checking(true)
    }

    /// [`covered`], with a stand-in whose picture `checks` the window.
    fn covered_checking(checks: bool) -> (Placer, mpsc::Receiver<Request>, World, Instant) {
        let (mut p, rx) = animated();
        p.enable_covers();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
        p.cover_made(A, 1, STAND_IN, checks);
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
                size: (1008.0, 400.0),
                level: 0,
                ..
            }]
        ));
        // Its picture is of the window as it is: until it is taken, the window stays.
        p.frame(t0, None, at_full, &mut ());
        assert!(rx.try_recv().is_err());

        // Made: the next frame shows the window at its target with the stand-in
        // over it, at the same rectangle, and from then on it goes along.
        p.cover_made(A, 1, STAND_IN, true);
        let t1 = t0 + ms(7);
        assert_eq!(
            tick(&mut p, &rx, t1, at_full),
            [(A.0, show_at(LEFT)), (STAND_IN, above(LEFT, A))]
        );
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

        // The app resized it: once the stand-in thread finds it drawn, it is shown at
        // its own frame as the stand-in goes, in one transaction, and the stand-in is
        // destroyed once that is answered.
        checked(&mut p, &rx, t2, NARROW, cover::Paint::New);
        assert_eq!(
            tick(&mut p, &rx, t2 + ms(7), |_| Some(NARROW)),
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
    fn a_window_whose_stand_in_takes_long_is_shown_at_its_target_without_it() {
        let (mut p, rx) = animated();
        p.enable_covers();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
        p.frame(t0 + PICTURE_PATIENCE - ms(1), None, |_| Some(FULL), &mut ());
        assert!(rx.try_recv().is_err());
        assert_eq!(
            tick(&mut p, &rx, t0 + PICTURE_PATIENCE, |_| Some(FULL)),
            [(A.0, show_at(LEFT))]
        );
        // Then it comes over the window as any other.
        p.cover_made(A, 1, STAND_IN, true);
        assert_eq!(
            tick(&mut p, &rx, t0 + PICTURE_PATIENCE + ms(7), |_| Some(FULL)),
            [(STAND_IN, above(LEFT, A))]
        );
    }

    #[test]
    fn the_windows_a_drag_holds_go_to_their_targets_together_once_pictured() {
        let (mut p, rx) = animated();
        p.enable_covers();
        let w = world(&[(A, LEFT), (B, RIGHT)]);
        let frames = |id| w.window(id).map(|x| x.frame);
        let t0 = Instant::now();
        let narrow = Rect::new(0.0, 0.0, 300.0, 400.0);
        let wide = Rect::new(308.0, 0.0, 700.0, 400.0);
        let targets = [target(A, narrow), target(B, wide)];
        pass(&mut p, &w, &targets, Follow::Drag, t0);
        assert_eq!(p.take_cover_ops().len(), 2);
        // B shown at its target over A, or A at its own next to B, would show
        // neither layout: both wait for the other's picture.
        p.cover_made(A, 1, STAND_IN, true);
        p.frame(t0 + ms(7), None, frames, &mut ());
        assert!(rx.try_recv().is_err(), "A waits for B's picture");
        p.cover_made(B, 2, STAND_IN + 1, true);
        let mut seen = tick(&mut p, &rx, t0 + ms(14), frames);
        seen.sort_by_key(|(w, _)| *w);
        assert_eq!(
            seen,
            [
                (A.0, show_at(narrow)),
                (B.0, show_at(wide)),
                (STAND_IN, above(narrow, A)),
                (STAND_IN + 1, above(wide, B)),
            ]
        );
    }

    #[test]
    fn a_window_let_go_of_before_the_pictures_stays_where_it_is_shown() {
        let (mut p, rx) = animated();
        p.enable_covers();
        let w = world(&[(A, LEFT), (B, RIGHT)]);
        let t0 = Instant::now();
        let narrow = Rect::new(0.0, 0.0, 300.0, 400.0);
        let wide = Rect::new(308.0, 0.0, 700.0, 400.0);
        let targets = [target(A, narrow), target(B, wide)];
        pass(&mut p, &w, &targets, Follow::Drag, t0);
        p.take_cover_ops();
        // Let go at once: B moves to its target's origin, but is shown where it was
        // until the pictures are taken, as A is.
        pass(&mut p, &w, &targets, Follow::Release, t0 + ms(7));
        let (_, updates, _) = update(&rx);
        let b = updates.iter().find(|u| u.window == B.0).unwrap();
        assert_eq!(b.move_to, Some((wide.origin.x, wide.origin.y)));
        assert_eq!(shown(b), RIGHT);
        assert!(updates.iter().all(|u| u.window != A.0), "A only resizes");
    }

    #[test]
    fn a_window_on_its_way_holds_no_window_back_for_its_picture() {
        let (mut p, rx) = animated();
        p.enable_covers();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        pass(&mut p, &w, &[target(A, LEFT)], Follow::No, t0);
        let (batch, updates, _) = update(&rx);
        answer(&mut p, batch, updates, moved(1), t0);
        assert!(p.motions.contains_key(&A));
        // Its picture shows it as its motion does, and is not kept: the drag shows
        // it at its target at once.
        let t1 = t0 + ms(100);
        pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t1);
        assert!(p.covers.get(&A).is_some_and(|c| !c.waits));
        assert_eq!(
            tick(&mut p, &rx, t1, |_| Some(LEFT)),
            [(A.0, show_at(NARROW))]
        );
    }

    #[test]
    fn the_windows_a_move_drag_let_go_of_before_their_pictures_go_on_from_their_frames() {
        let (mut p, rx) = animated();
        p.enable_covers();
        let w = world(&[(A, LEFT), (B, RIGHT)]);
        let frames = |id| w.window(id).map(|x| x.frame);
        let t0 = Instant::now();
        // B is picked up: it follows the pointer, and A waits for its picture.
        let carried = Rect::new(300.0, 50.0, 500.0, 400.0);
        pass(
            &mut p,
            &w,
            &[target(A, FULL), target(B, carried)],
            Follow::Move(B),
            t0,
        );
        assert_eq!(tick(&mut p, &rx, t0, frames), [(B.0, show_at(carried))]);
        // Let go of at once: A goes to its tile from where it is, never shown FULL.
        pass_dropping(
            &mut p,
            &w,
            &[target(A, RIGHT), target(B, LEFT)],
            Follow::No,
            Some(B),
            t0 + ms(7),
        );
        let (_, updates, _) = update(&rx);
        let a = updates.iter().find(|u| u.window == A.0).unwrap();
        assert_eq!(shown(a), LEFT);
        let b = updates.iter().find(|u| u.window == B.0).unwrap();
        assert_eq!(shown(b), carried);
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
        p.cover_made(A, 1, STAND_IN, true);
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
        p.cover_made(A, 1, STAND_IN, true);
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
        p.frame(t0 + HOLD, None, |_| Some(FULL), &mut ());
        assert_eq!(p.stats.paints.unpainted, 1, "not found drawn");
        let (batch, updates, _) = update(&rx);
        assert_eq!(
            shows(&updates),
            [(STAND_IN, Show::Away), (A.0, Show::Reset)]
        );
        answer(&mut p, batch, updates, moved(2), t0 + HOLD);
        assert!(!p.animating());
    }

    #[test]
    fn a_window_without_a_picture_to_check_it_by_is_shown_once_there() {
        let (mut p, rx, _, t0) = covered_checking(false);
        assert_eq!(
            tick(&mut p, &rx, t0 + COVER_SETTLE + ms(7), |_| Some(LEFT)),
            [(STAND_IN, Show::Away), (A.0, Show::Reset)]
        );
        assert!(
            p.take_cover_ops()
                .iter()
                .all(|op| !matches!(op, cover::Op::Check { .. }))
        );
    }

    #[test]
    fn a_window_a_check_cannot_tell_of_is_checked_again() {
        let (mut p, rx, _, t0) = covered();
        let t1 = t0 + COVER_SETTLE + ms(7);
        checked(&mut p, &rx, t1, LEFT, cover::Paint::Blank);
        // Found empty, and then as before: drawn since, whatever check came between.
        checked(&mut p, &rx, t1 + ms(7), LEFT, cover::Paint::Unsure);
        p.frame(t1 + ms(14), None, |_| Some(LEFT), &mut ());
        assert!(rx.try_recv().is_err(), "not shown yet");
        let ops = p.take_cover_ops();
        let [cover::Op::Check { ask, .. }] = ops[..] else {
            panic!("{ops:?}");
        };
        p.cover_checked(A, ask, cover::Paint::Old);
        let paints = p.stats.paints;
        assert_eq!((paints.blank, paints.unsure, paints.old), (1, 1, 1));
        assert_eq!(
            tick(&mut p, &rx, t1 + ms(21), |_| Some(LEFT)),
            [(STAND_IN, Show::Away), (A.0, Show::Reset)]
        );
    }

    #[test]
    fn a_window_its_app_has_yet_to_draw_stays_under_its_stand_in() {
        let (mut p, rx, _, t0) = covered();
        let t1 = t0 + COVER_SETTLE + ms(7);
        checked(&mut p, &rx, t1, LEFT, cover::Paint::Old);
        // Checked again with each frame, one check at a time.
        p.frame(t1 + ms(7), None, |_| Some(LEFT), &mut ());
        assert!(rx.try_recv().is_err());
        let ops = p.take_cover_ops();
        let [cover::Op::Check { ask, .. }] = ops[..] else {
            panic!("{ops:?}");
        };
        p.frame(t1 + ms(14), None, |_| Some(LEFT), &mut ());
        assert!(p.take_cover_ops().is_empty(), "one on its way");
        // An answer to an older ask is not the one it waits for.
        p.cover_checked(A, ask - 1, cover::Paint::New);
        p.frame(t1 + ms(21), None, |_| Some(LEFT), &mut ());
        assert!(rx.try_recv().is_err());
        p.cover_checked(A, ask, cover::Paint::New);
        p.frame(t1 + ms(28), None, |_| Some(LEFT), &mut ());
        let (_, updates, _) = update(&rx);
        assert_eq!(
            shows(&updates),
            [(STAND_IN, Show::Away), (A.0, Show::Reset)]
        );
        let paints = p.stats.paints;
        assert_eq!((paints.new, paints.old, paints.unpainted), (1, 1, 0));
        assert_eq!(paints.waited, ms(28));
    }

    #[test]
    fn a_window_found_empty_and_then_as_before_was_drawn_since() {
        let (mut p, rx, _, t0) = covered();
        let t1 = t0 + COVER_SETTLE + ms(7);
        checked(&mut p, &rx, t1, LEFT, cover::Paint::Blank);
        checked(&mut p, &rx, t1 + ms(7), LEFT, cover::Paint::Old);
        assert_eq!(
            tick(&mut p, &rx, t1 + ms(14), |_| Some(LEFT)),
            [(STAND_IN, Show::Away), (A.0, Show::Reset)]
        );
    }

    #[test]
    fn a_window_its_app_does_not_draw_anew_is_shown_after_a_while() {
        let (mut p, rx, _, t0) = covered();
        let t1 = t0 + COVER_SETTLE + ms(7);
        checked(&mut p, &rx, t1, LEFT, cover::Paint::Old);
        checked(
            &mut p,
            &rx,
            t1 + PAINT_PATIENCE - ms(1),
            LEFT,
            cover::Paint::Old,
        );
        p.frame(t1 + PAINT_PATIENCE, None, |_| Some(LEFT), &mut ());
        let (_, updates, _) = update(&rx);
        assert_eq!(
            shows(&updates),
            [(STAND_IN, Show::Away), (A.0, Show::Reset)]
        );
        assert_eq!(p.stats.paints.unpainted, 1);
        assert_eq!(p.stats.paints.waited, PAINT_PATIENCE);
    }

    #[test]
    fn a_window_that_leaves_its_target_is_checked_anew_when_back() {
        let (mut p, rx, _, t0) = covered();
        let t1 = t0 + COVER_SETTLE + ms(7);
        assert_eq!(
            tick(&mut p, &rx, t1, |_| Some(LEFT)),
            [(A.0, show_at(LEFT))]
        );
        p.frame(t1, None, |_| Some(LEFT), &mut ());
        let ops = p.take_cover_ops();
        let [cover::Op::Check { ask, .. }] = ops[..] else {
            panic!("{ops:?}");
        };
        // Its app moved it on: what the check finds no longer counts, and the wait
        // starts over once it is back.
        assert_eq!(
            tick(&mut p, &rx, t1 + ms(7), |_| Some(NARROW)),
            [(A.0, show_at(point_in(LEFT)))]
        );
        p.cover_checked(A, ask, cover::Paint::New);
        checked(&mut p, &rx, t1 + ms(14), LEFT, cover::Paint::Old);
        p.frame(
            t1 + ms(14) + PAINT_PATIENCE - ms(1),
            None,
            |_| Some(LEFT),
            &mut (),
        );
        assert!(rx.try_recv().is_err(), "the wait started over");
    }

    #[test]
    fn the_bridge_going_down_takes_the_stand_ins_away_from_here() {
        let (mut p, rx, _, t0) = covered();
        drop(rx);
        p.frame(t0 + HOLD, None, |_| Some(LEFT), &mut ());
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
        checked(&mut p, &rx, t1, LEFT, cover::Paint::New);
        assert_eq!(
            tick(&mut p, &rx, t1 + ms(7), |_| Some(LEFT)),
            [(STAND_IN, Show::Away), (A.0, Show::Reset)]
        );

        // A drag that moves it holds it again, and its resize for the old target no
        // longer goes.
        let (mut p, rx) = animated();
        p.enable_covers();
        let w = world(&[(A, FULL)]);
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
        p.cover_made(A, 1, STAND_IN, true);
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
        assert!(
            matches!(p.take_cover_ops()[..], [cover::Op::Make { id: B, .. }]),
            "B is resized under a stand-in on its way"
        );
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
        p.cover_made(A, 1, STAND_IN, true);
        assert_eq!(
            p.take_cover_ops(),
            [cover::Op::Drop {
                stand_in: STAND_IN,
                order_out: false
            }]
        );
        p.cover_made(A, 2, STAND_IN + 1, true);
        assert_eq!(p.covers[&A].stand, Stand::Made(STAND_IN + 1));
    }

    #[test]
    fn without_motions_a_resize_shows_the_companion_and_stand_in_in_the_same_update() {
        let (mut p, rx) = animated();
        p.set_animation(Animation {
            duration: Duration::ZERO,
            ..Animation::default()
        });
        p.enable_covers();
        let mut rings = Rings::default();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        // Give A a non-zero sublevel so the initial stand-in Above carries it.
        p.layer([A], |_| Want::Layer(-20), &rings);
        update(&rx);

        // First resize: window and its companion move to LEFT in one UPDATE.
        let mut out = Vec::new();
        p.apply_with(
            &w,
            &[target(A, LEFT)],
            &[],
            &HashMap::new(),
            &rings,
            t0,
            None,
            &mut out,
        );
        assert!(matches!(rx.try_recv(), Ok(Request::Manage(_))));
        let (batch, updates, verify) = update(&rx);
        assert!(verify);
        assert_eq!(
            shows(&updates),
            [
                (A.0, show_at(LEFT)),
                (RING, show_at(border::around(LEFT, FULL.size, 2.0))),
            ]
        );
        answer(&mut p, batch, updates, moved(2), t0);

        // Stand-in arrives: brought above A with A's sublevel.
        let [cover::Op::Make { id: A, ask, .. }] = p.take_cover_ops()[..] else {
            panic!("no stand-in asked for");
        };
        p.cover_made(A, ask, STAND_IN, false);
        p.frame(t0 + ms(7), None, |_| Some(FULL), &mut rings);
        let (batch, updates, _) = update(&rx);
        let stand_in = updates.iter().find(|u| u.window == STAND_IN).unwrap();
        assert_eq!(
            (stand_in.show, stand_in.sublevel),
            (above(LEFT, A), Some(-20))
        );
        let n = updates.len();
        answer(&mut p, batch, updates, moved(n), t0 + ms(7));

        // Consecutive resize while stand-in is on screen: window, companion and
        // stand-in all jump to NARROW in one UPDATE.
        p.apply_with(
            &w,
            &[target(A, NARROW)],
            &[],
            &HashMap::new(),
            &rings,
            t0 + ms(14),
            None,
            &mut out,
        );
        let (_, updates, verify) = update(&rx);
        assert!(verify);
        assert_eq!(
            shows(&updates),
            [
                (A.0, show_at(NARROW)),
                (RING, show_at(border::around(NARROW, FULL.size, 2.0))),
                (STAND_IN, show_at(NARROW)),
            ]
        );
    }
}
