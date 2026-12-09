//! Places windows through the Dock bridge: moves their frames, has their apps resize
//! them, and shows them elsewhere by transforms while they animate or a drag has them.

mod attrs;
mod camera;
mod clip;
mod defer;
mod frame;
mod motion;
mod peek;
mod schedule;
mod stand_in;
#[cfg(test)]
mod tests;
mod viewport;

pub use attrs::{Rest, Shadow, Want};
pub use motion::Follow;

use crate::{
    bridge::{self, Reply, Request, Timing},
    core::Inbox,
    observe::app::AppHandle,
};
use attrs::Attrs;
use camera::Cam;
use clip::Episode;
use meguri_core::{
    Animation, Pid, Point, Rect, ScrollHint, ScrollingCamera, Size, Slide, Target, WindowId,
    Workspace, World,
};
use meguri_dock::{DockClient, MAX_CLIPPED, Move, MoveStatus, Show, WindowUpdate};
use motion::{Held, Moving};
use schedule::{Order, Schedule};
use stand_in::StandIns;
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

/// Fractional frames from WindowServer count as reached within this.
const EPSILON: f64 = 1.0;
/// Run-loop timers fire a little early; a missed due check waits for the next event.
const DUE_TOLERANCE: Duration = Duration::from_millis(1);
const CLOCK_SLACK: Duration = Duration::from_millis(50);
/// One query can miss a window that is still there.
const RESET_ATTEMPTS: u32 = 3;
const HOLD: Duration = schedule::SETTLE;
/// Beyond a frame at 144 Hz, with room ([`Placed::Slow`]).
const SLOW: Duration = Duration::from_millis(10);
const SLOW_RESIZE: Duration = Duration::from_millis(50);
/// A drag whose windows stayed where it holds them this long has their apps resized
/// there, once (`docs/design/non-stretch-resize.md`, 3.2): a drag sends nothing to
/// the apps while it moves, which would make it heavy.
pub(super) const DRAG_IDLE: Duration = Duration::from_millis(150);

/// A window of this process that goes along with a placed window (its border).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Companion {
    pub window: u32,
    /// The size of the window it was last drawn around, and how far it reaches out
    /// on every side.
    pub drawn: Size,
    pub by: f64,
    /// The corner radius of the window it goes around (points).
    pub radius: f64,
    /// When true (Core Animation border), the painter compensates the ring for Dock's
    /// scale so the border stays `by` points wide on every side instead of stretching
    /// with `border::around`.
    pub unstretched: bool,
}

impl Companion {
    /// Visual rectangle Dock should scale this companion to around `shown`.
    pub fn frame(&self, shown: Rect) -> Rect {
        if self.unstretched {
            meguri_core::border::outset(shown, self.by)
        } else {
            meguri_core::border::around(shown, self.drawn, self.by)
        }
    }
}

pub trait Companions {
    fn companion(&self, id: WindowId) -> Option<Companion>;
    /// The companion of `id`, also one ordered out: the frames of a window that
    /// slides in with its workspace show it where the window is before it comes on
    /// screen ([`Placer::keeps_border_out`]).
    fn any_companion(&self, id: WindowId) -> Option<Companion> {
        self.companion(id)
    }
    /// Tells the companion of `id` that Dock is showing its window at `shown`.
    /// `scaled_window` is `Some(own)` when Dock scales the window itself from `own` to
    /// `shown` (non-clipped motions), or `None` when the window keeps its circular
    /// corner radius (clipped episodes and outlines).
    fn fit(&mut self, _id: WindowId, _shown: Size, _scaled_window: Option<Size>) {}
    /// `id` is being shown at its own frame `frame` again: put its companion back
    /// around that frame first; resetting the companion before would show it at its
    /// old frame for a moment. Returns whether that is reported later
    /// ([`Placer::companion_settled`]); if not, the companion is reset at once.
    fn settle(&mut self, id: WindowId, frame: Rect) -> bool;
}

impl Companions for () {
    fn companion(&self, _: WindowId) -> Option<Companion> {
        None
    }

    fn settle(&mut self, _: WindowId, _: Rect) -> bool {
        false
    }
}

impl<C: Companions> Companions for Option<C> {
    fn companion(&self, id: WindowId) -> Option<Companion> {
        self.as_ref()?.companion(id)
    }

    fn any_companion(&self, id: WindowId) -> Option<Companion> {
        self.as_ref()?.any_companion(id)
    }

    fn fit(&mut self, id: WindowId, shown: Size, scaled_window: Option<Size>) {
        if let Some(c) = self.as_mut() {
            c.fit(id, shown, scaled_window);
        }
    }

    fn settle(&mut self, id: WindowId, frame: Rect) -> bool {
        self.as_mut().is_some_and(|c| c.settle(id, frame))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Placed {
    Sent {
        id: WindowId,
        frame: Rect,
        moved: bool,
        resized: bool,
        attempt: u32,
    },
    GaveUp {
        id: WindowId,
        target: Rect,
        frame: Rect,
    },
    MoveFailed {
        id: WindowId,
        status: MoveStatus,
    },
    Animated(Animations),
    Slow(Slow),
    Resized {
        id: WindowId,
        frame: Rect,
        took: Duration,
    },
    /// Its app kept `id` `width` wide when told to make it narrower: as narrow as it
    /// goes. Once per target.
    MinWidth {
        id: WindowId,
        width: f64,
    },
}

/// What the placer can show besides moving frames: windows elsewhere by transforms
/// (an animation and a bridge that updates windows), and windows cut to a rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlacerCaps {
    pub can_transform: bool,
    pub can_clip: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Carried {
    Frame,
    Place,
    Move,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slow {
    pub carried: Carried,
    pub batch: u64,
    pub since: Option<Duration>,
    pub ahead: u32,
    /// From sending it until the bridge thread took it, from then until the Dock
    /// answered, and from then until the core took the reply.
    pub queue: Duration,
    pub dock: Duration,
    pub inbox: Duration,
    pub entries: u32,
    pub shown: u32,
    pub resets: u32,
}

impl Slow {
    pub fn total(&self) -> Duration {
        self.queue + self.dock + self.inbox
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Idle {
    pub frames: u32,
    pub held: u32,
    pub covers: u32,
    pub leaving: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Animations {
    pub started: u32,
    pub retargeted: u32,
    /// Frames sent, and display frames skipped because the last frame was still with
    /// the bridge.
    pub frames: u32,
    pub skipped: u32,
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Paints {
    pub new: u32,
    pub old: u32,
    pub blank: u32,
    pub unsure: u32,
    /// Windows shown without being found drawn: after [`stand_in::PAINT_PATIENCE`], or
    /// [`HOLD`] after the drag.
    pub unpainted: u32,
    pub waited: Duration,
}

/// What a pass of [`Placer::apply`] places, and the drag it shows.
pub struct Placing<'a, C> {
    pub world: &'a World,
    pub targets: &'a [Target],
    /// The processes in scope; nothing outside them is ever moved (the bridge checks
    /// again).
    pub pids: &'a [i32],
    pub apps: &'a HashMap<Pid, AppHandle>,
    pub companions: &'a C,
    pub now: Instant,
    pub follow: Follow,
    /// The window a move drag let go of since the last pass, even if another drag
    /// began since: it goes to its target from where it is shown.
    pub dropped: Option<WindowId>,
    /// The pointer while the left button is held for someone else's drag (an app's,
    /// or one of its windows'): sends wait for its release.
    pub press: Option<Point>,
    /// The tiles of scrolling workspaces, and the cameras of those shown.
    pub scroll_hints: &'a BTreeMap<WindowId, ScrollHint>,
    pub cameras: &'a [ScrollingCamera],
}

#[derive(Clone, Copy, Debug)]
struct Sending {
    batch: u64,
    sent: Instant,
    ahead: u32,
    entries: u32,
    shown: u32,
    resets: u32,
    /// Entries from here on are viewport clips ([`viewport::ClipRole`]).
    clips_from: u32,
}

enum Link {
    Ready(DockClient),
    Running(mpsc::Sender<Request>),
    Gone,
}

pub struct Placer {
    link: Link,
    /// The bridge is reachable; while not, nothing is planned and passes wait for
    /// [`Reply::Up`].
    up: bool,
    /// What the bridge can do: update windows (a raise needs it), set their alphas
    /// (a fading slide too), sublevels, ordering groups and shadows.
    raises: bool,
    fades: bool,
    layers: bool,
    groups: bool,
    shades: bool,
    /// `can_clip`: windows whose size changes are shown clipped at their own size,
    /// not scaled ([`clip`]), and windows cut by a viewport are clipped to it.
    caps: PlacerCaps,
    /// Clipped, a resize drag shows only the borders where it has the windows, which
    /// stay as they are until it ends.
    outline: bool,
    /// `meguriwm.resize.scale` (or `--no-clip`): windows whose size changes are shown
    /// scaled, as when the bridge cannot clip them. The clips of cameras and viewports
    /// are still wanted, so the bridge's capability is what `caps.can_clip` says.
    scale_resizes: bool,
    /// `meguriwm.resize.live`: resize dragged windows through AX on every pointer update.
    live_resize: bool,
    /// The pass at hand shows a resize drag in live mode ([`Placer::live_resize`]).
    live_dragging: bool,
    regroup: bool,
    /// A pass is due at once (the bridge came back).
    kick: bool,
    managed: Option<Vec<i32>>,
    attrs: Attrs,
    switch_fade: Option<Animation>,
    schedule: Schedule,
    next_batch: u64,
    /// Moves and updates handed to the bridge thread and not answered yet, in order.
    in_flight: VecDeque<(Sending, Vec<Order>, Vec<viewport::ClipRole>)>,
    animation: Option<Animation>,
    slides: HashMap<WindowId, Slide>,
    motions: HashMap<WindowId, Moving>,
    /// Windows shown at a rectangle while a drag resizes or carries them, and after
    /// it until they get there.
    held: HashMap<WindowId, Held>,
    /// Windows shown elsewhere whose motion ended; the next frame resets them.
    resets: Vec<WindowId>,
    reset_failures: HashMap<WindowId, u32>,
    /// Companions the bridge shows elsewhere, per window: reset once the window is.
    companions: HashMap<WindowId, u32>,
    /// Companions of windows that were reset, until they are back around them.
    settling: HashMap<WindowId, u32>,
    stand_ins: StandIns,
    /// The windows shown clipped while their size changes, until their reset.
    episodes: HashMap<WindowId, Episode>,
    /// [`clip::UNMOVING_SHRINK_WAITS_FOR_STAND_IN`], which tests change.
    unmoving_shrink_waits: bool,
    /// A pass without motions that grows a window, held back until that window's
    /// plate is seen ([`defer`]), and since when.
    deferred: Vec<Order>,
    deferred_since: Option<Instant>,
    /// The windows of that pass resized without motions, whose episodes began as it
    /// was held back: neither held nor shown elsewhere yet.
    early: HashSet<WindowId>,
    #[cfg(test)]
    resizes: Vec<(WindowId, Rect)>,
    /// Resizes of drags' pauses ([`Order::paused`]).
    #[cfg(test)]
    paused: Vec<(WindowId, Rect)>,
    /// The frame with the bridge, and the viewport clips at its end.
    frame: Option<(Sending, Vec<viewport::ClipRole>)>,
    /// Viewport clips: wanted (the display's bounds, and its backing scale), as the
    /// bridge has them (sent), refused at that rectangle, and failed so far.
    viewport: HashMap<WindowId, viewport::Viewport>,
    viewport_sent: HashMap<WindowId, Rect>,
    viewport_refused: HashMap<WindowId, Option<Rect>>,
    viewport_failures: HashMap<WindowId, u32>,
    /// Windows whose companions the bridge shows clipped with them: the companion, and
    /// the rectangle it is clipped to.
    companion_clips: HashMap<WindowId, (u32, Rect)>,
    /// The cameras of scrolling workspaces, and the windows their frames show.
    cameras: HashMap<Workspace, Cam>,
    camera_shown: HashSet<WindowId>,
    /// Tiles peeking in at rest whose frames are parked (`ScrollHint::peek_transform`):
    /// wanted shown at their place (and display), as the bridge shows them, and those
    /// it refused there ([`peek`]).
    peeking: HashMap<WindowId, peek::Peek>,
    peeking_shown: HashMap<WindowId, peek::Shown>,
    peeking_refused: HashMap<WindowId, (Rect, Rect, bool)>,
    /// How often the bridge could not apply the show of a tile peeking in.
    peeking_failures: HashMap<WindowId, u32>,
    /// The displays of the last pass: whether a window's frame is parked.
    displays: Vec<meguri_core::Display>,
    last_tick: Option<Instant>,
    slow: Vec<Placed>,
    last_frame: Instant,
    stats: Animations,
    began: Option<Instant>,
    // Reused buffers.
    sends: Vec<Order>,
    spare_orders: Vec<Vec<Order>>,
    spare_moves: Vec<(Vec<Move>, Vec<MoveStatus>)>,
    spare_updates: Vec<(Vec<WindowUpdate>, Vec<MoveStatus>)>,
}

impl Placer {
    /// `dock` must have passed [`bridge::check`], and, with an `animation`, be able
    /// to update windows ([`meguri_dock::DockInfo::can_update`]). `no_clip` shows
    /// resizes scaled, as without [`meguri_dock::DockInfo::can_clip`], and no window
    /// cut to a viewport either. `drag_outline` shows only the borders while a resize
    /// drag goes on, when clipping. [`Placer::set_scale_resizes`] takes the clip of
    /// resizes alone away, as `meguriwm.resize.scale` does.
    pub fn new(
        dock: DockClient,
        animation: Option<Animation>,
        no_clip: bool,
        drag_outline: bool,
    ) -> Self {
        let hello = dock.hello();
        if !hello.can_clip() && !no_clip && hello.can_update() {
            eprintln!(
                "meguriwm: the Dock bridge cannot clip windows (capability bit 7); using scaled resizes"
            );
        }
        let clips = hello.can_clip() && !no_clip;
        let mut p = Self {
            raises: hello.can_update(),
            fades: hello.can_fade(),
            layers: hello.can_layer(),
            groups: hello.can_group(),
            shades: hello.can_shade(),
            outline: drag_outline,
            scale_resizes: no_clip,
            ..Self::with_link(Link::Ready(dock), animation)
        };
        p.caps.can_clip = clips && p.raises;
        p
    }

    fn with_link(link: Link, animation: Option<Animation>) -> Self {
        Self {
            link,
            up: true,
            raises: true,
            fades: true,
            layers: true,
            groups: true,
            shades: true,
            caps: PlacerCaps {
                can_transform: animation.is_some(),
                can_clip: false,
            },
            outline: false,
            scale_resizes: false,
            live_resize: false,
            live_dragging: false,
            regroup: false,
            kick: false,
            managed: None,
            attrs: Attrs::default(),
            switch_fade: None,
            schedule: Schedule::default(),
            next_batch: 0,
            in_flight: VecDeque::new(),
            animation,
            slides: HashMap::new(),
            motions: HashMap::new(),
            held: HashMap::new(),
            resets: Vec::new(),
            reset_failures: HashMap::new(),
            companions: HashMap::new(),
            settling: HashMap::new(),
            stand_ins: StandIns::default(),
            episodes: HashMap::new(),
            unmoving_shrink_waits: clip::UNMOVING_SHRINK_WAITS_FOR_STAND_IN,
            deferred: Vec::new(),
            deferred_since: None,
            early: HashSet::new(),
            #[cfg(test)]
            resizes: Vec::new(),
            #[cfg(test)]
            paused: Vec::new(),
            frame: None,
            viewport: HashMap::new(),
            viewport_sent: HashMap::new(),
            viewport_refused: HashMap::new(),
            viewport_failures: HashMap::new(),
            companion_clips: HashMap::new(),
            cameras: HashMap::new(),
            camera_shown: HashSet::new(),
            peeking: HashMap::new(),
            peeking_shown: HashMap::new(),
            peeking_refused: HashMap::new(),
            peeking_failures: HashMap::new(),
            displays: Vec::new(),
            last_tick: None,
            slow: Vec::new(),
            last_frame: Instant::now(),
            stats: Animations::default(),
            began: None,
            sends: Vec::new(),
            spare_orders: Vec::new(),
            spare_moves: Vec::new(),
            spare_updates: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn linked(bridge: mpsc::Sender<Request>) -> Self {
        Self::with_link(Link::Running(bridge), None)
    }

    #[cfg(test)]
    pub(crate) fn with_scaled_resizes(mut self, scaled: bool) -> Self {
        self.scale_resizes = scaled;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_clips(mut self, clips: bool) -> Self {
        self.caps.can_clip = clips;
        // A placer without clips shows its resizes scaled.
        self.scale_resizes = !clips;
        self
    }

    pub fn caps(&self) -> PlacerCaps {
        self.caps
    }

    #[cfg(test)]
    pub(crate) fn with_outline(mut self, outline: bool) -> Self {
        self.outline = outline;
        self
    }

    /// `meguriwm.resize.scale`: resizes shown clipped at their own sizes from now on,
    /// or scaled. A window being shown clipped is reset, its stand-ins and plate with
    /// it, so that its resize goes on as a scaled one; turning clipping back on lets
    /// the next resize of a window begin clipped.
    pub fn set_scale_resizes(&mut self, scaled: bool) {
        if scaled && !self.scale_resizes {
            self.end_episodes();
        }
        self.scale_resizes = scaled;
    }

    /// `meguriwm.resize.drag_outline`: a resize drag shown by its borders alone from
    /// now on, or again by its windows. A drag going on keeps the way it began: one
    /// shown by its border alone never shows the window, so turning that on would
    /// leave it where it was.
    pub fn set_drag_outline(&mut self, outline: bool) {
        self.outline = outline;
    }

    /// `meguriwm.resize.live`: resize the actual windows of a resize drag through AX
    /// on every pointer update, without a transform, clip or outline standing in for
    /// them. A drag going on when the setting changes has its proxies dropped by the
    /// next live pass ([`Placer::clear_drag_proxies`]), which then sends it the new
    /// way.
    pub fn set_live_resize(&mut self, live: bool) {
        self.live_resize = live;
    }

    /// Drops what a drag going on has standing in for its windows (`targets`: the
    /// windows it holds): what is shown elsewhere for them, their clips, stand-ins,
    /// plates and the resizes waiting for those. Each is reset to its own frame, and
    /// the pass then sends it as it is. Whatever was waiting for those goes now, not
    /// by their stand-ins. Windows elsewhere (a move drag's, a workspace's slide) are
    /// left alone.
    fn clear_drag_proxies(&mut self, targets: &[Target]) {
        let ids: Vec<WindowId> = targets
            .iter()
            .map(|t| t.id)
            .filter(|id| {
                self.held.contains_key(id)
                    || self.motions.contains_key(id)
                    || self.episodes.contains_key(id)
                    || self.early.contains(id)
            })
            .collect();
        for id in ids {
            let shown = self.held.remove(&id).is_some()
                | self.motions.remove(&id).is_some()
                | self.episodes.remove(&id).is_some();
            self.early.remove(&id);
            self.stand_ins.uncover(id);
            self.stand_ins.unplate(id);
            self.stand_ins.unchecked(id);
            // A resize waiting for a stand-in or a plate no longer goes: the drag's
            // own target is sent instead.
            self.stand_ins.forget_wait(id);
            // A viewport's clip is owed again after the reset.
            self.unclipped(id);
            if shown && !self.resets.contains(&id) {
                self.resets.push(id);
            }
        }
    }

    /// The orders a pass held back for a plate keeps for `targets` go: their episodes,
    /// stand-ins and plates with them, and they are not the windows' attempts. The
    /// pass at hand sends those windows its own way instead. Orders for other windows
    /// stay held back, their plates still owed.
    fn clear_deferred(&mut self, targets: &[Target]) {
        let held = |id: &WindowId| targets.iter().any(|t| t.id == *id);
        let before = self.deferred.len();
        let mut dropped = Vec::new();
        self.deferred.retain(|o| {
            let keep = !held(&o.id);
            if !keep {
                dropped.push(o.id);
            }
            keep
        });
        if self.deferred.len() != before {
            // Noted as theirs no longer: the pass at hand plans them afresh.
            for id in dropped {
                self.schedule.forget(id);
            }
        }
        for t in targets {
            if self.early.remove(&t.id) {
                self.stand_ins.unhold_seen(t.id);
                self.stand_ins.uncover(t.id);
                self.stand_ins.unplate(t.id);
                self.episodes.remove(&t.id);
            }
        }
        if self.deferred.is_empty() {
            // Nothing waits any more: the next pass is due at once (`kick`), not at
            // the plate's deadline.
            self.deferred_since = None;
        }
    }

    /// Every window shown clipped is reset by the next frame, so that its resize goes
    /// on as a scaled one (`meguriwm.resize.scale`) or as a plain placement.
    fn end_episodes(&mut self) {
        let ids: Vec<WindowId> = self.episodes.keys().copied().collect();
        for id in ids {
            self.stand_ins.uncover(id);
            self.stand_ins.unplate(id);
            // A window still held (a drag going on) was shown clipped, and the reset
            // puts it back at its own frame: shown as the drag has it no longer, so
            // the frame after the reset shows it again. Its episode goes here, before
            // the reset is sent, so [`Placer::reset_shown`] cannot tell by it.
            if let Some(h) = self.held.get_mut(&id) {
                h.shown = None;
            }
            // A viewport's clip is owed again after the reset.
            self.unclipped(id);
            self.resets.push(id);
        }
        self.episodes.clear();
    }

    /// Whether a window whose size changes is shown clipped at its own size: the
    /// bridge can clip it, and the config asks for it.
    pub(super) fn clips_resizes(&self) -> bool {
        self.caps.can_clip && !self.scale_resizes
    }

    pub fn start(&mut self, inbox: Arc<Inbox>) -> std::io::Result<()> {
        if let Link::Ready(dock) = std::mem::replace(&mut self.link, Link::Gone) {
            self.link = Link::Running(bridge::spawn(dock, inbox)?);
        }
        Ok(())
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

    fn spare_update(&mut self) -> (Vec<WindowUpdate>, Vec<MoveStatus>) {
        let (mut updates, statuses) = self.spare_updates.pop().unwrap_or_default();
        updates.clear();
        (updates, statuses)
    }

    fn sending(
        &self,
        batch: u64,
        updates: &[WindowUpdate],
        entries: usize,
        clips_from: usize,
    ) -> Sending {
        let (mut shown, mut resets) = (0, 0);
        for u in &updates[..clips_from.min(updates.len())] {
            match u.show {
                Show::At { .. } | Show::Faded { .. } | Show::Above { .. } | Show::Below { .. } => {
                    shown += 1
                }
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
            clips_from: clips_from as u32,
        }
    }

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

    pub fn apply(&mut self, pass: Placing<'_, impl Companions>, out: &mut Vec<Placed>) {
        let Placing {
            world,
            targets,
            pids,
            apps,
            companions,
            now,
            follow,
            dropped,
            press,
            scroll_hints,
            cameras,
        } = pass;
        self.kick = false;
        self.live_dragging = false;
        if !self.up {
            // The switches of this pass are over by the time it is back.
            self.slides.clear();
            return;
        }
        self.refresh_viewport(world, cameras, scroll_hints);
        self.track_cameras(world, cameras, scroll_hints, now);
        if self.managed.as_deref() != Some(pids) && self.send(Request::Manage(pids.to_vec())) {
            self.managed = Some(pids.to_vec());
            self.attrs.rescoped();
        }
        // Live resize sends each step of a resize drag to the app at once. It has no
        // proxy to hold, and no pass to defer for a plate: a stand-in would hide the
        // window the app is resizing. The step the drag ends on is a live one too.
        // A move drag keeps the way it is shown, whether carrying a window or
        // closing up around it. Read before the drag is dropped below: without
        // transforms it still goes through the app, its origin with the size.
        let live_drag = self.live_resize && matches!(follow, Follow::Drag | Follow::Release);
        self.live_dragging = live_drag;
        // Without transforms, a drag moves windows' frames at once. Windows that do
        // not move with motions still follow it by transforms: sending a frame (and
        // a resize) at every move of the pointer is what makes a drag heavy.
        let (follow, dropped) = match self.animation {
            Some(_) => (follow, dropped),
            None => (Follow::No, None),
        };
        let mut sends = std::mem::take(&mut self.sends);
        sends.clear();
        let carried = follow
            .carried()
            .filter(|id| self.held.contains_key(id) || self.room_for(2));
        // A drag shown by transforms holds every send back until it ends: a resize
        // drag, and a move drag while there is room to show the window it carries
        // (the others close up where it was by their look alone). A window let go
        // of as another is picked up, in the same pass, is sent: the others go as
        // without a drag then.
        let shows_drag = follow == Follow::Drag || (carried.is_some() && dropped.is_none());
        if live_drag {
            // A pass held back for the plate of one of these windows is over: the app
            // resizes it as the drag goes, so nothing waits for it.
            self.clear_deferred(targets);
            self.clear_drag_proxies(targets);
        }
        let frame = |id| world.window(id).map(|w| w.frame);
        // A swipe shows its tape by the camera alone: its windows are sent once it
        // lets go.
        let swiped = match follow {
            Follow::Scroll(ws) => self.cameras.get(&ws).filter(|c| c.scroll.is_some()),
            _ => None,
        };
        let swiping = |id| swiped.is_some_and(|c| c.has(id));
        self.schedule.plan(
            targets,
            world.displays(),
            frame,
            press.is_some() || shows_drag,
            live_drag,
            &swiping,
            carried,
            now,
            &mut sends,
            out,
        );
        match self.animation {
            Some(animation) => {
                if let Some(press) = press {
                    self.release(press, &animation, now, frame);
                }
                let drag = motion::Drag {
                    carried,
                    dropped,
                    shown: shows_drag,
                };
                if !live_drag {
                    self.hold(world, targets, companions, drag, now);
                    if shows_drag {
                        self.resize_paused(world, companions, now);
                    }
                }
                self.steer(world, targets, &sends, &animation, now, frame);
                let still = follow == Follow::No
                    && dropped.is_none()
                    && press.is_none()
                    && self.slides.is_empty();
                if !live_drag {
                    self.defer_growth(world, companions, &mut sends, still, now);
                }
                let mut pass = motion::Pass {
                    world,
                    apps,
                    companions,
                    animation,
                    follow,
                    now,
                    out,
                };
                self.animate(&sends, &mut pass);
            }
            None => self.place(&sends, apps, now, out),
        }
        self.send_viewport(&frame, companions);
        self.sends = sends;
        self.slides.clear();
        self.resize_unblocked(apps, now);
    }

    /// Without animations: moves the windows, and resizes those that only resize.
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
            // A live drag's resize goes to the app, its origin with it. One that only
            // moves (a neighbour shifting, not resizing) goes as any other move.
            if self.live_dragging && s.resized {
                out.push(s.placed());
                self.resize(s, apps, now);
            } else if s.moved {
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
        let sending = self.sending(batch, &[], moves.len(), 0);
        if self.send(Request::Move {
            batch,
            moves,
            statuses,
        }) {
            self.in_flight.push_back((sending, moved, Vec::new()));
        } else {
            for s in &moved {
                self.schedule.forget(s.id);
            }
        }
    }

    fn resize(&mut self, s: &Order, apps: &HashMap<Pid, AppHandle>, now: Instant) {
        #[cfg(test)]
        if s.resized && s.paused {
            self.paused.push((s.id, s.frame));
        } else if s.resized {
            self.resizes.push((s.id, s.frame));
        }
        if s.resized
            && let Some(e) = self.episodes.get_mut(&s.id)
        {
            e.refresh(self.stand_ins.plate_seen(s.id));
            e.tell(s.frame.size, now);
        }
        if s.resized
            && let Some(app) = apps.get(&s.pid)
        {
            app.resize(s.id, s.frame);
            // Also a pause's: the app reports the latest frame it was given.
            let before = (!s.paused).then_some(s.from.size.width);
            self.schedule.resize_requested(s.id, s.frame, before, now);
        }
    }

    /// The episode of `id`, stretched or not by how far its plate got.
    fn episode(&mut self, id: WindowId) -> Option<Episode> {
        let viewport = self
            .caps
            .can_clip
            .then(|| self.viewport_wanted(id))
            .flatten();
        let e = self.episodes.get_mut(&id)?;
        e.refresh(self.stand_ins.plate_seen(id));
        e.viewport = viewport;
        Some(*e)
    }

    /// A window let go of, or on its way, is resized only once its stand-in hides it
    /// (or, clipped, has its picture or is seen, and its plate is seen while it is
    /// stretched).
    fn resize_or_wait(&mut self, s: &Order, apps: &HashMap<Pid, AppHandle>, now: Instant) {
        let waits = s.resized
            && (self.held.get(&s.id).is_some_and(|h| h.released.is_some())
                || self.motions.get(&s.id).is_some_and(|m| m.slide.is_none())
                // A slide shown clipped.
                || self.episodes.contains_key(&s.id))
            && self.stand_ins.blocks(s.id, now);
        if waits {
            self.stand_ins.wait(*s);
        } else {
            self.resize(s, apps, now);
        }
    }

    pub fn resize_unblocked(&mut self, apps: &HashMap<Pid, AppHandle>, now: Instant) {
        for s in self.stand_ins.take_unblocked() {
            // A drag's pause: only while the drag still holds the window there.
            let current = if s.paused {
                self.held
                    .get(&s.id)
                    .is_some_and(|h| h.released.is_none() && h.rect.approx_eq(&s.frame, EPSILON))
            } else {
                self.schedule.is_target(s.id, s.frame)
            };
            if current {
                self.resize(&s, apps, now);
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

    /// When frames are owed without the display link, which stops when its display
    /// sleeps or goes away: [`CLOCK_SLACK`] after the last frame. While the link
    /// runs, every frame moves this later. Nothing while a frame is with the bridge
    /// (its reply wakes the core).
    pub fn frame_deadline(&self) -> Option<Instant> {
        (self.animation.is_some() && self.up && self.frame.is_none() && self.animating())
            .then(|| self.last_frame + CLOCK_SLACK)
    }

    /// The bridge is unreachable. Its connection is gone or going, and the bridge
    /// resets every window a connection showed elsewhere when it closes, and gives
    /// every window its sublevel 0, alpha 1 and shadow back.
    fn went_down(&mut self) {
        self.up = false;
        self.attrs.forget();
        if self.animating() {
            self.stats.cut = true;
        }
        self.motions.clear();
        self.held.clear();
        self.resets.clear();
        self.reset_failures.clear();
        self.companions.clear();
        self.settling.clear();
        self.stand_ins.drop_all();
        self.episodes.clear();
        self.drop_deferred();
        self.frame = None;
        self.forget_clips();
        self.drop_cameras();
        self.forget_peeks();
    }

    /// Starts showing `id` clipped from `from` to `to` while its size changes, asking
    /// for a stand-in (and a plate if it grows) when covers are enabled; a drag asks
    /// only for the plate. Returns false (falling back to scaled showing) without a
    /// bridge that clips, when size is unchanged, under a scaled stand-in, or without
    /// room for its clips, stand-in or plate.
    #[allow(clippy::too_many_arguments)]
    fn start_episode(
        &mut self,
        world: &World,
        id: WindowId,
        from: Rect,
        to: Rect,
        companion: Option<Companion>,
        begin: Begin,
        now: Instant,
    ) -> bool {
        if !self.clips_resizes() {
            return false;
        }
        if self.episodes.contains_key(&id) {
            return true;
        }
        let Some(own) = world.window(id).map(|w| w.frame) else {
            return false;
        };
        let radius = companion.map_or(clip::FALLBACK_RADIUS, |c| c.radius);
        let scale = crate::border::scale_at(world, own);
        let e = Episode::new(from, own.size, to, radius, scale, self.moves());
        let e = match begin {
            Begin::OnWay => e,
            Begin::Held { .. } => e.held(self.moves()),
            Begin::Still | Begin::Early => e.held(self.moves()).still(),
        };
        let covers = usize::from(self.stand_ins.enabled());
        // The window, its stand-in, and its plate if it grows; begun early, the
        // window is held only once its pass goes.
        let slots =
            1 + covers + covers * usize::from(e.grows.any()) + usize::from(begin == Begin::Early);
        if !clip::resizes(own.size, to.size)
            || !showable(from)
            || self.stand_ins.has(id)
            // The window, and its stand-in and plate with covers, for every episode;
            // and the windows cut by viewports, with their companions on a camera.
            || (self.episodes.len() + 1) * (1 + 2 * covers)
                + self.viewport_sent.len()
                + 2 * self.camera_shown.len()
                + 2 * self.peeking_shown.len()
                > MAX_CLIPPED
            || !self.room_for(slots)
        {
            return false;
        }
        self.episodes.insert(id, e);
        let picture = !matches!(begin, Begin::Held { picture: false });
        self.ask_clipped_cover(world, id, companion.is_none(), picture, now);
        true
    }

    /// Resizes the windows that moved only after the move: one that did not keeps its old
    /// origin, and growing it there could push it off the screen. The AX thread tells the
    /// app the origin right before the size, as the app has not seen the move
    /// (`examples/move_resize.rs`: without that, a window grown after moving up is cut at
    /// the bottom of the screen; with it, 20 of 20, also with the app's main thread
    /// stalled). Moves the bridge could not send are forgotten as sent: the failure is not
    /// the window's attempt.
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
                // A new connection: the old one gave everything back when it closed.
                self.attrs.reconnected();
                self.forget_clips();
                self.drop_cameras();
                self.forget_peeks();
            }
            Reply::Moved {
                batch,
                moves,
                statuses,
                timing,
            } => {
                if let Some((sending, orders, _)) = self.answered(batch) {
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
                self.attrs.answered(&updates, &statuses);
                // Unanswered entries: the connection went down. Said here too for
                // updates neither placing nor showing a frame (raises, sublevels).
                let down = statuses.len() < updates.len();
                if let Some(sending) = self
                    .frame
                    .as_ref()
                    .map(|f| f.0)
                    .filter(|f| f.batch == batch)
                {
                    self.note_reply(Carried::Frame, &sending, timing, now);
                    self.framed(batch, &updates, &statuses, now);
                } else if let Some((sending, orders, roles)) = self.answered(batch) {
                    self.note_reply(Carried::Place, &sending, timing, now);
                    let from = (sending.clips_from as usize).min(updates.len());
                    self.placed(
                        &orders,
                        &statuses[..from.min(statuses.len())],
                        apps,
                        now,
                        out,
                    );
                    self.peeks_answered(&updates[..from], &statuses[..from.min(statuses.len())]);
                    let tail = statuses.get(from..).unwrap_or(&[]);
                    self.viewport_answered(&roles, tail);
                    self.spare_orders.push(orders);
                }
                if down && self.up {
                    self.went_down();
                }
                self.spare_updates.push((updates, statuses));
            }
        }
        self.resize_unblocked(apps, now);
        // A plate the bridge refused lets the pass held back go.
        self.kick_deferred(now);
        self.finish(now, out);
    }

    fn answered(&mut self, batch: u64) -> Option<(Sending, Vec<Order>, Vec<viewport::ClipRole>)> {
        let index = self.in_flight.iter().position(|(s, ..)| s.batch == batch)?;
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
                    if self.camera_shown.contains(&s.id) {
                        self.unclipped(s.id);
                    }
                }
            }
        }
        if statuses.len() < orders.len() {
            self.went_down();
        }
    }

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
        let paused = self
            .held
            .iter()
            .filter(|(id, h)| self.episodes.contains_key(id) && h.pauses())
            .filter_map(|(_, h)| h.moved_at)
            .map(|at| at + DRAG_IDLE)
            .min();
        self.schedule
            .wake()
            .into_iter()
            .chain(paused)
            .chain(self.deferred_deadline())
            .min()
    }

    pub fn due(&self, now: Instant) -> bool {
        self.next_wake(now)
            .is_some_and(|at| at <= now + DUE_TOLERANCE)
    }

    pub fn frame_due(&self, now: Instant) -> bool {
        self.frame_deadline()
            .is_some_and(|at| at <= now + DUE_TOLERANCE)
    }
}

/// How an episode begins: on its way (a motion), held where a drag has its window
/// (pictured at once as it lets go, or only once it pauses), held at its target by a
/// resize without motions ([`Episode::still`]), or as that before its pass goes,
/// held back for a plate ([`defer`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Begin {
    OnWay,
    Held { picture: bool },
    Still,
    Early,
}

fn showable(r: Rect) -> bool {
    [r.origin.x, r.origin.y, r.size.width, r.size.height]
        .iter()
        .all(|v| v.is_finite())
        && r.size.width > 0.0
        && r.size.height > 0.0
}

/// An overshooting curve could take a shrinking size below zero.
fn show_at(r: Rect) -> Show {
    Show::At {
        x: r.origin.x,
        y: r.origin.y,
        width: r.size.width.max(1.0),
        height: r.size.height.max(1.0),
    }
}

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
