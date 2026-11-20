//! Borders around the windows of the apps in scope, as Hyprland draws them
//! ([`meguri_core::border`]). Each window gets an overlay of this process
//! ([`meguri_sys::overlay`]): a transparent window its frame grown by the width,
//! holding the ring, on the window's Space, ordered right above it at its level and
//! sublevel.
//! Clicks pass through it. Tiled and floating windows have one; windows that are
//! minimized, hidden, in native fullscreen, off screen or parked by a workspace
//! switch ([`meguri_core::workspace`]) have theirs ordered out, at alpha 0.
//!
//! Once made, the bridge puts the overlay into its window's ordering group
//! ([`crate::place::Placer::group`]), and WindowServer orders it along with the
//! window from then on. When a window is clicked, WindowServer brings it to the front
//! of its level and sublevel itself, past every window there of a process that runs
//! an app, as meguriwm does (an NSApplication): without the group, the window went
//! over its overlay until the core ordered the overlay back (1 to 6 ms later), and a
//! frame composited in between showed the ring under the window's shadow, darker.
//! WindowServer also orders an overlay in with its window when it raises the window,
//! hidden or not; one hidden stays unseen at alpha 0. An app that orders its window
//! itself (as when it opens a popup menu, brings the window to the front or adds a
//! child window) still takes it over its overlay until the core orders the overlay
//! back (the window was reordered: `restack`).
//!
//! The core keeps what each border should be ([`Borders`]) and a thread of its own
//! draws and places them (the painter). Its WindowServer calls block for several
//! milliseconds while WindowServer is busy, as when a window opens (making an
//! overlay took up to 13 ms, reading a corner radius up to 7.5 ms, drawing up to
//! 6.7 ms in `tools/fixture/tile_e2e.py`), and the core must not miss frames.
//!
//! At rest, an overlay follows its window's frame as WindowServer reports it: a
//! move moves it, a resize reshapes it at its new origin, which also moves its
//! transform, and redraws it; what it shows stays frozen until then. That trails the
//! window by the round trip of the notice (a frame or two during a drag). While the
//! placer shows a window elsewhere ([`crate::place`]), the bridge shows the overlay
//! with it in the same transaction instead ([`Companions`]), and the overlay keeps
//! the frame it had; its ring is then scaled as the window is.
//!
//! The app resizes its window on the way (the placer asks for the target frame as
//! the motion starts), and from then on WindowServer scales the window from its new
//! size and the overlay from its old one, so their corners would part. The painter
//! then draws the ring's corners again for the window's new size, within the
//! overlay's frame ([`meguri_core::border::ring`]): elliptical where the window is
//! scaled unevenly, as the window's own corners are then. Only the pixels change,
//! a frame or two after the resize. Reshaping an overlay or making one instead gives
//! it new pixels, and WindowServer took up to 500 ms for that while apps resized
//! their windows, holding back the painter and, at times, the app's resize itself
//! (`tools/fixture/tile_e2e.py`).
//!
//! When the window is reset, the painter puts the overlay around the window's frame
//! again ([`Companions::settle`]). The bridge's scaling is still on it then, so if
//! that reshapes it, the painter holds back its screen updates until the overlay is
//! placed: on screen, that waits for a display refresh (8 ms at 144 Hz, against
//! 1.2 to 1.6 ms without, `examples/border.rs`), once for everything sent together.
//!
//! A change of focus fades the colours; an overlay is redrawn only when a component
//! changes by a step of 8 bits. Overlays are recoloured, and their corners redrawn,
//! by drawing the band of the ring apart and copying it over the old one
//! ([`Overlay::redraw`]): WindowServer composites an overlay from its pixels as they
//! are, and a frame composited between clearing the ring and stroking it again showed
//! no border. Fades are drawn as they are when the display shows the frame, and a
//! pass of observations in between draws none from an earlier time.

use crate::{
    core::Inbox,
    place::{Companion, Companions},
};
use meguri_core::{
    Color, Fade, Manage, Pid, Rect, Size, Style, WindowId, World,
    border::{outset, ring},
};
use meguri_sys::{
    overlay::{Order, Overlay, Overlays, Ring, Transaction},
    skylight::{self, ConnectionId},
    thread::{Qos, set_current_qos},
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

/// The corner radius used when WindowServer does not give one (JankyBorders' 9).
const FALLBACK_RADIUS: f64 = 9.0;
/// Fractional frames from WindowServer count as the same within this.
const EPSILON: f64 = 0.5;
/// How long fades may stop before the core ticks them itself (the display link
/// stops while its display sleeps).
const TICK_SLACK: Duration = Duration::from_millis(50);

/// What the painter does to the border of a window, in the order sent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Op {
    /// Makes the overlay around `frame` in `color`, ordered out, with the window's
    /// corner radius. Answered with [`Reply::Made`] or [`Reply::Failed`], with the
    /// same `make`.
    Make {
        id: WindowId,
        make: u64,
        frame: Rect,
        scale: f64,
        color: Color,
    },
    /// Orders it right above the window at `level` and `sublevel`, first moving it
    /// to the window's Space if `space`. With `show`, it was not shown (made, or
    /// hidden by [`Op::Hide`]): it is set to alpha 1 too.
    Raise {
        id: WindowId,
        level: i32,
        sublevel: i32,
        space: bool,
        show: bool,
    },
    /// Orders it out at alpha 0: it stays in its window's ordering group, and
    /// WindowServer may order it in again along with the window, unseen.
    Hide {
        id: WindowId,
    },
    /// Puts it around `frame` at its own frame, whatever the bridge last showed it
    /// as; redrawn in `color` if that or the size changed. With `settle`, answered
    /// with [`Reply::Settled`] (also when there is no overlay).
    Place {
        id: WindowId,
        frame: Rect,
        color: Color,
        settle: bool,
    },
    Recolor {
        id: WindowId,
        color: Color,
    },
    /// Draws its corners again for a window whose buffer is `window`, keeping its
    /// frame: the bridge shows it scaled from that frame, and the window from
    /// `window`.
    Curve {
        id: WindowId,
        window: Size,
    },
    Release {
        id: WindowId,
    },
}

/// What the painter tells the core.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// `make` is that of the [`Op::Make`] answered.
    Made {
        id: WindowId,
        make: u64,
        window: u32,
    },
    Failed {
        id: WindowId,
        make: u64,
    },
    /// The overlay is back around its window ([`Op::Place`] with `settle`).
    Settled {
        id: WindowId,
    },
}

/// The borders as the core wants them; the painter makes them so.
pub struct Borders {
    painter: Option<mpsc::Sender<Vec<Op>>>,
    /// Ops of this pass, sent together.
    ops: Vec<Op>,
    style: Style,
    borders: HashMap<WindowId, Border>,
    /// Windows whose overlay could not be made; tried again once they come back.
    failed: HashSet<WindowId>,
    warned: bool,
    /// The time fades were last drawn for: the display frame's, which is ahead of
    /// the passes of observations in between. Fades are never drawn for a time before
    /// it ([`Borders::at`]).
    last_tick: Instant,
    /// Borders whose overlay is made and not yet in its window's ordering group.
    ungrouped: Vec<WindowId>,
    /// The [`Op::Make`]s sent so far: an answer to one but the last of a window's
    /// is not about the border it has now.
    makes: u64,
}

struct Border {
    /// The [`Op::Make`] of its overlay.
    make: u64,
    /// The overlay, once the painter made it.
    window: Option<u32>,
    /// The window frame it was last put around.
    around: Rect,
    /// The window size its corners are drawn for: `around`'s, unless the window was
    /// resized while the placer showed it elsewhere.
    curved: Size,
    scale: f64,
    level: i32,
    sublevel: i32,
    shown: bool,
    fade: Fade,
    /// The colour last sent.
    sent: [u8; 4],
}

impl Borders {
    /// Starts the painter, which answers through `inbox`. Fails if the thread or
    /// its WindowServer connection cannot be had.
    pub fn spawn(style: Style, inbox: Arc<Inbox>) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let width = style.width;
        thread::Builder::new()
            .name("meguri-borders".into())
            .spawn(move || {
                // Overlays stay on the thread that made them.
                let Some(overlays) = Overlays::new() else {
                    let _ = ready_tx.send(false);
                    return;
                };
                let _ = ready_tx.send(true);
                let cid = overlays.connection();
                Painter {
                    overlays,
                    cid,
                    width,
                    painted: HashMap::new(),
                    inbox,
                }
                .run(rx);
            })?;
        if !ready_rx.recv().unwrap_or(false) {
            return Err(std::io::Error::other(
                "no WindowServer connection for the border windows",
            ));
        }
        Ok(Self {
            painter: Some(tx),
            ops: Vec::new(),
            style,
            borders: HashMap::new(),
            failed: HashSet::new(),
            warned: false,
            last_tick: Instant::now(),
            ungrouped: Vec::new(),
            makes: 0,
        })
    }

    /// Borders whose painter is the receiver, without fades, for tests here and
    /// elsewhere in the crate.
    #[cfg(test)]
    pub(crate) fn detached() -> (Self, mpsc::Receiver<Vec<Op>>) {
        let (tx, rx) = mpsc::channel();
        let mut borders = Self {
            painter: Some(tx),
            ops: Vec::new(),
            style: Style::default(),
            borders: HashMap::new(),
            failed: HashSet::new(),
            warned: false,
            last_tick: Instant::now(),
            ungrouped: Vec::new(),
            makes: 0,
        };
        borders.stop_fading();
        (borders, rx)
    }

    /// Colours the borders, and fades between colours, as these say from now on:
    /// each border fades to its new colour at the next update.
    pub fn set_colors(&mut self, active: Color, inactive: Color, fade: meguri_core::Animation) {
        self.style.active = active;
        self.style.inactive = inactive;
        self.style.fade = fade;
    }

    /// Changes colours at once from now on (no frame clock).
    pub fn stop_fading(&mut self) {
        self.style.fade.duration = Duration::ZERO;
    }

    /// Brings the borders in line with the world. `in_scope` tells the apps whose
    /// windows have one; `away` the windows the placer shows elsewhere, whose
    /// border must not follow their frame; `parked` the windows of hidden
    /// workspaces, whose border is ordered out; `restack` the windows that were
    /// reordered, shown again or moved to another Space, whose border is put back
    /// above them; `sublevel` the sublevel each window was given, which its border
    /// takes too. Fades start, and are drawn, at `now`, or at the time they were last
    /// drawn for if that is later ([`Borders::at`]).
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        world: &World,
        in_scope: impl Fn(Pid) -> bool,
        away: impl Fn(WindowId) -> bool,
        parked: impl Fn(WindowId) -> bool,
        sublevel: impl Fn(WindowId) -> i32,
        dock_layered: bool,
        restack: &[WindowId],
        now: Instant,
    ) {
        let now = self.at(now);
        let ops = &mut self.ops;
        self.borders.retain(|&id, _| {
            let alive = world.window(id).is_some();
            if !alive {
                ops.push(Op::Release { id });
            }
            alive
        });
        self.failed.retain(|id| world.window(*id).is_some());
        let focused = world.focused_window();
        for w in world.windows() {
            let id = w.id;
            let wanted = in_scope(w.pid)
                && matches!(world.manage(id), Some(Manage::Tile | Manage::Float(_)))
                && !parked(id);
            if !wanted {
                self.failed.remove(&id);
                if let Some(b) = self.borders.get_mut(&id)
                    && b.shown
                {
                    self.ops.push(Op::Hide { id });
                    b.shown = false;
                }
                continue;
            }
            let goal = if focused == Some(id) {
                self.style.active
            } else {
                self.style.inactive
            };
            let scale = scale_at(world, w.frame);
            let away = away(id);
            // A window that moved to a display of another scale gets a new overlay.
            if !away && self.borders.get(&id).is_some_and(|b| b.scale != scale) {
                self.borders.remove(&id);
                self.ops.push(Op::Release { id });
            }
            if !self.borders.contains_key(&id) {
                if self.failed.contains(&id) {
                    continue;
                }
                // Like a new Hyprland border, it fades in from transparent.
                let fade = Fade::new(Color::TRANSPARENT, goal, now);
                let color = fade.at(&self.style.fade, now);
                let make = self.makes;
                self.makes += 1;
                self.ops.push(Op::Make {
                    id,
                    make,
                    frame: w.frame,
                    scale,
                    color,
                });
                self.borders.insert(
                    id,
                    Border {
                        make,
                        window: None,
                        around: w.frame,
                        curved: w.frame.size,
                        scale,
                        level: 0,
                        sublevel: 0,
                        shown: false,
                        fade,
                        sent: color.quantized(),
                    },
                );
            }
            let Some(b) = self.borders.get_mut(&id) else {
                continue;
            };
            b.fade.set(&self.style.fade, goal, now);
            if !away && !b.around.approx_eq(&w.frame, EPSILON) {
                b.around = w.frame;
                b.curved = w.frame.size;
                let color = b.fade.at(&self.style.fade, now);
                b.sent = color.quantized();
                self.ops.push(Op::Place {
                    id,
                    frame: w.frame,
                    color,
                    settle: false,
                });
            }
            if away && !b.curved.approx_eq(&w.frame.size, EPSILON) {
                b.curved = w.frame.size;
                self.ops.push(Op::Curve {
                    id,
                    window: w.frame.size,
                });
            }
            let restacked = restack.contains(&id);
            let sublevel = sublevel(id);
            // When the bridge layers shown companions with their windows
            // (`Placer::layer`), a sublevel change alone already moved this border
            // in that transaction; raising it from here too would race with it.
            let sublevel_from_here = b.sublevel != sublevel
                && !(dock_layered && b.shown && b.window.is_some());
            if !b.shown || b.level != w.level || sublevel_from_here || restacked {
                // A new overlay is on the current Space, which need not be the
                // window's; a window can also change Spaces.
                self.ops.push(Op::Raise {
                    id,
                    level: w.level,
                    sublevel,
                    space: !b.shown || restacked,
                    show: !b.shown,
                });
                b.shown = true;
                b.level = w.level;
                b.sublevel = sublevel;
            } else {
                b.sublevel = sublevel;
            }
        }
        self.tick(now);
    }

    /// Recolours the fades at `now` (when the display shows the frame, for a display
    /// frame), and sends what this pass asked for.
    pub fn tick(&mut self, now: Instant) {
        let now = self.at(now);
        for (&id, b) in &mut self.borders {
            let color = b.fade.at(&self.style.fade, now);
            let q = color.quantized();
            if q != b.sent {
                b.sent = q;
                self.ops.push(Op::Recolor { id, color });
            }
        }
        self.last_tick = now;
        self.flush();
    }

    /// The time to draw fades for at `now`: not before the one they were last drawn
    /// for. A display frame draws them as they are when the display shows it, ahead
    /// of `Instant::now()`, and a pass of observations in between would otherwise draw
    /// them from earlier, taking each colour back a step until the next frame: with a
    /// frame and a pass every frame, a border fading in went 182, 164, 195, 182, 205
    /// (`meguriwm run` on a 60 Hz display).
    fn at(&self, now: Instant) -> Instant {
        now.max(self.last_tick)
    }

    fn flush(&mut self) {
        if self.ops.is_empty() {
            return;
        }
        let ops = std::mem::take(&mut self.ops);
        if let Some(painter) = &self.painter
            && painter.send(ops).is_err()
        {
            eprintln!(
                "meguriwm: the border thread is gone; borders no longer follow their windows"
            );
            self.painter = None;
        }
    }

    /// Takes an answer of the painter (other than [`Reply::Settled`], which is
    /// the placer's). One about an overlay released meanwhile is dropped: that
    /// overlay is already gone on the painter too. The window may have another
    /// border already, made again for a display of another scale: the answer to its
    /// first [`Op::Make`] is not about it.
    pub fn answer(&mut self, reply: Reply) {
        match reply {
            Reply::Made { id, make, window } => {
                if let Some(b) = self.borders.get_mut(&id)
                    && b.make == make
                {
                    b.window = Some(window);
                    self.ungrouped.push(id);
                }
            }
            Reply::Failed { id, make } => {
                if self.borders.get(&id).is_none_or(|b| b.make != make) {
                    return;
                }
                self.borders.remove(&id);
                self.failed.insert(id);
                if !std::mem::replace(&mut self.warned, true) {
                    eprintln!("meguriwm: could not create a border window; some windows have none");
                }
            }
            Reply::Settled { .. } => {}
        }
    }

    /// Takes the borders to put into their windows' ordering groups
    /// ([`crate::place::Placer::group`]): each window with its overlay.
    pub fn take_ungrouped(&mut self) -> Vec<(WindowId, u32)> {
        let borders = &self.borders;
        self.ungrouped
            .drain(..)
            .filter_map(|id| Some((id, borders.get(&id)?.window?)))
            .collect()
    }

    /// Whether there are borders to put into groups ([`Borders::take_ungrouped`]).
    pub fn has_ungrouped(&self) -> bool {
        !self.ungrouped.is_empty()
    }

    /// Puts every border into its window's ordering group again: the bridge is back,
    /// on a new connection, and may have missed the ones made meanwhile. Grouping one
    /// again changes nothing.
    pub fn regroup(&mut self) {
        self.ungrouped.clear();
        self.ungrouped.extend(
            self.borders
                .iter()
                .filter(|(_, b)| b.window.is_some())
                .map(|(&id, _)| id),
        );
    }

    /// Whether a colour is still on its way: frames are owed.
    pub fn fading(&self) -> bool {
        self.borders
            .values()
            .any(|b| b.sent != b.fade.goal().quantized())
    }

    /// When fades are owed without the display link.
    pub fn tick_deadline(&self) -> Option<Instant> {
        self.fading().then(|| self.last_tick + TICK_SLACK)
    }
}

impl Companions for Borders {
    fn companion(&self, id: WindowId) -> Option<Companion> {
        self.any_companion(id)
            .filter(|_| self.borders.get(&id).is_some_and(|b| b.shown))
    }

    fn any_companion(&self, id: WindowId) -> Option<Companion> {
        let b = self.borders.get(&id)?;
        let window = b.window?;
        (b.around.size.width > 0.0 && b.around.size.height > 0.0).then_some(Companion {
            window,
            drawn: b.around.size,
            by: self.style.width,
        })
    }

    fn settle(&mut self, id: WindowId, frame: Rect) -> bool {
        let now = self.at(Instant::now());
        let Some(b) = self.borders.get_mut(&id) else {
            return false;
        };
        b.around = frame;
        b.curved = frame.size;
        let color = b.fade.at(&self.style.fade, now);
        b.sent = color.quantized();
        self.ops.push(Op::Place {
            id,
            frame,
            color,
            settle: true,
        });
        true
    }
}

/// The scale of the display that holds the centre of `frame` (the first display's
/// if none does).
pub(crate) fn scale_at(world: &World, frame: Rect) -> f64 {
    let displays = world.displays();
    displays
        .iter()
        .find(|d| d.bounds.contains(frame.center()))
        .or(displays.first())
        .map_or(1.0, |d| d.scale)
}

/// The border thread: makes, draws and places the overlays.
struct Painter {
    overlays: Overlays,
    /// The connection windows are read with.
    cid: ConnectionId,
    width: f64,
    painted: HashMap<WindowId, Painted>,
    inbox: Arc<Inbox>,
}

struct Painted {
    overlay: Overlay,
    /// The window frame it is shaped for.
    around: Rect,
    /// The window size its corners are drawn for.
    curved: Size,
    radius: f64,
    /// The colour drawn.
    color: Color,
}

/// What the painter does to everything sent together, once it has drawn it all.
///
/// The first draw into an overlay after it was reshaped (or ordered and moved)
/// waits, holding its drawing lock (`SLSDeviceLock`, through
/// `CGSWindowUpdateBackingStoreData` and `SLSConnectionSynchronizeSLSCATransaction`),
/// until WindowServer has applied what this connection committed before. Right
/// after a commit, while apps resized their windows, that took 500 ms, and the apps'
/// resizes and the core's reads waited as long: in `tools/fixture/tile_e2e.py`, the
/// second of two overlays placed one after the other (each committing its own
/// transaction) waited 500 ms in 12 of 40 batches that reshaped two, the first
/// never. So the painter draws everything first and commits once. A draw right
/// after the commit of the previous batch can still wait (1 run of 39).
/// Committing synchronously (`SLSTransactionCommit` with 1) instead made commits
/// take up to 50 ms and did not stop the 500 ms waits.
#[derive(Default)]
struct Burst {
    /// The placements and orderings, committed after the draws; made when first
    /// needed (a recolour alone needs none).
    tx: Option<Transaction>,
    /// Creation replies sent once any accompanying raise has committed.
    made: Vec<Reply>,
    /// Borders to answer [`Reply::Settled`] for once placed.
    settled: Vec<WindowId>,
    /// Overlays released after the commit, which may still name them.
    released: Vec<Painted>,
}

impl Burst {
    fn tx(&mut self, overlays: &Overlays) -> Option<&Transaction> {
        if self.tx.is_none() {
            self.tx = overlays.transaction();
        }
        self.tx.as_ref()
    }
}

impl Painter {
    fn run(mut self, rx: mpsc::Receiver<Vec<Op>>) {
        // Borders move along with the windows the core animates.
        set_current_qos(Qos::UserInteractive);
        let mut ops = Vec::new();
        while let Ok(first) = rx.recv() {
            ops.clear();
            ops.extend(first);
            ops.extend(rx.try_iter().flatten());
            let reshapes_shown = ops.iter().any(|op| match op {
                Op::Place {
                    id,
                    frame,
                    settle: true,
                    ..
                } => self
                    .painted
                    .get(id)
                    .is_some_and(|p| !p.around.size.approx_eq(&frame.size, EPSILON)),
                _ => false,
            });
            let _guard = meguri_sys::overlay::lock_overlays();
            let hold = reshapes_shown.then(|| self.overlays.hold_updates());
            // Every draw comes before the one transaction of everything sent together
            // (see `Burst`).
            let mut burst = Burst::default();
            for (i, op) in ops.iter().enumerate() {
                if !superseded(op, &ops[i + 1..]) {
                    self.apply(*op, &mut burst);
                }
            }
            if let Some(tx) = burst.tx {
                tx.commit();
            }
            drop(hold);
            drop(burst.released);
            drop(_guard);
            for reply in burst.made {
                self.inbox.border(reply);
            }
            for id in burst.settled {
                self.inbox.border(Reply::Settled { id });
            }
        }
    }

    fn apply(&mut self, op: Op, burst: &mut Burst) {
        match op {
            Op::Make {
                id,
                make,
                frame,
                scale,
                color,
            } => {
                let made = self
                    .overlays
                    .create(cg(outset(frame, self.width)), scale)
                    .map(|overlay| Painted {
                        overlay,
                        around: frame,
                        curved: frame.size,
                        radius: skylight::corner_radius(self.cid, id.0).unwrap_or(FALLBACK_RADIUS),
                        color,
                    });
                let reply = match made {
                    Some(p) => {
                        p.overlay.draw(p.ring(self.width));
                        let window = p.overlay.id();
                        self.painted.insert(id, p);
                        Reply::Made { id, make, window }
                    }
                    None => Reply::Failed { id, make },
                };
                burst.made.push(reply);
            }
            Op::Raise {
                id,
                level,
                sublevel,
                space,
                show,
            } => {
                let Some(p) = self.painted.get_mut(&id) else {
                    return;
                };
                if space && let Some(&s) = skylight::window_spaces(self.cid, id.0).first() {
                    self.overlays.move_to_space(p.overlay.id(), s);
                }
                if let Some(tx) = burst.tx(&self.overlays) {
                    tx.set_level(p.overlay.id(), level);
                    tx.set_sublevel(p.overlay.id(), sublevel);
                    tx.order(p.overlay.id(), Order::Above, id.0);
                    if show {
                        tx.set_alpha(p.overlay.id(), 1.0);
                    }
                }
            }
            Op::Hide { id } => {
                if let Some(p) = self.painted.get(&id)
                    && let Some(tx) = burst.tx(&self.overlays)
                {
                    tx.set_alpha(p.overlay.id(), 0.0);
                    tx.order(p.overlay.id(), Order::Out, 0);
                }
            }
            Op::Place {
                id,
                frame,
                color,
                settle,
            } => {
                if let Some(p) = self.painted.get_mut(&id) {
                    place(burst.tx(&self.overlays), p, self.width, frame, color);
                }
                if settle {
                    burst.settled.push(id);
                }
            }
            Op::Recolor { id, color } => {
                if let Some(p) = self.painted.get_mut(&id) {
                    p.redraw(self.width, color, p.curved);
                }
            }
            Op::Curve { id, window } => {
                if let Some(p) = self.painted.get_mut(&id) {
                    p.redraw(self.width, p.color, window);
                }
            }
            Op::Release { id } => {
                burst.released.extend(self.painted.remove(&id));
            }
        }
    }
}

impl Painted {
    /// The ring as it is to be drawn.
    fn ring(&self, width: f64) -> Ring {
        let (rect, radius) = ring(self.around.size, width, self.radius, self.curved);
        Ring {
            rect: cg(rect),
            radius: CGSize::new(radius.width, radius.height),
            width,
            color: self.color.components(),
        }
    }

    /// Draws the ring again in `color` with its corners for a window whose buffer is
    /// `window`, if either changed.
    fn redraw(&mut self, width: f64, color: Color, window: Size) {
        if color.quantized() == self.color.quantized() && window.approx_eq(&self.curved, EPSILON) {
            return;
        }
        let last = self.ring(width);
        self.color = color;
        self.curved = window;
        let ring = self.ring(width);
        // On screen or not: a full draw would show no ring for a frame composited
        // between its clear and its stroke.
        self.overlay.redraw(ring, last);
    }
}

/// Whether `op` draws what an op of `later` draws over: the painter fell behind, and
/// skips it. A recolour is drawn over by a later recolour or placement of the same
/// border; corners, by later corners or a placement (which draws its own).
fn superseded(op: &Op, later: &[Op]) -> bool {
    match op {
        Op::Recolor { id, .. } => later
            .iter()
            .any(|l| matches!(l, Op::Recolor { id: l, .. } | Op::Place { id: l, .. } if l == id)),
        Op::Curve { id, .. } => later
            .iter()
            .any(|l| matches!(l, Op::Curve { id: l, .. } | Op::Place { id: l, .. } if l == id)),
        _ => false,
    }
}

/// Puts the overlay around `frame`, reshaped and redrawn if the size changed, and
/// shown at its own frame.
fn place(tx: Option<&Transaction>, p: &mut Painted, width: f64, frame: Rect, color: Color) {
    let to = cg(outset(frame, width));
    if !p.around.size.approx_eq(&frame.size, EPSILON) {
        if !p.overlay.reshape(to) {
            return;
        }
        p.around = frame;
        p.curved = frame.size;
        p.color = color;
        p.overlay.draw(p.ring(width));
    } else {
        p.around = frame;
        p.redraw(width, color, frame.size);
    }
    if let Some(tx) = tx {
        tx.move_to(p.overlay.id(), to.origin);
        tx.reset_transform(p.overlay.id(), to);
    }
}

fn cg(r: Rect) -> CGRect {
    CGRect::new(
        CGPoint::new(r.origin.x, r.origin.y),
        CGSize::new(r.size.width, r.size.height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use meguri_core::{
        ActivationPolicy, AppInfo, Display, DisplayId, Event, ServerNotice, ServerWindow, SpaceId,
        WindowTags,
    };

    const ID: WindowId = WindowId(7);
    const PID: Pid = Pid(10);
    const OLD: Rect = Rect::new(0.0, 30.0, 600.0, 400.0);
    /// Where the window is headed: the app resizes it as the motion starts.
    const NEW: Rect = Rect::new(300.0, 30.0, 300.0, 400.0);

    fn world() -> World {
        let mut world = World::new();
        world.apply(Event::DisplaysChanged(vec![Display {
            id: DisplayId(1),
            monitor: meguri_core::Monitor::named("1"),
            name: String::new(),
            bounds: Rect::new(0.0, 0.0, 1000.0, 630.0),
            visible: Rect::new(0.0, 30.0, 1000.0, 600.0),
            current_space: Some(SpaceId(3)),
            scale: 2.0,
        }]));
        world.apply(Event::AppLaunched {
            app: AppInfo {
                pid: PID,
                bundle_id: Some("dev.meguri.fixture".into()),
                name: "fixture".into(),
                policy: ActivationPolicy::Regular,
                hidden: false,
            },
            initial: true,
        });
        world.apply(Event::InitialAppsListed);
        at(&mut world, OLD);
        world
    }

    /// WindowServer reports the window at `frame`.
    fn at(world: &mut World, frame: Rect) {
        world.apply(Event::ServerWindows {
            windows: vec![ServerWindow {
                id: ID,
                pid: PID,
                bounds: frame,
                level: 0,
                alpha: 1.0,
                parent: None,
                tags: WindowTags(WindowTags::DOCUMENT | WindowTags::TILE_CAPABLE),
                on_screen: true,
                title: None,
            }],
            titles: false,
        });
    }

    fn borders() -> (Borders, mpsc::Receiver<Vec<Op>>) {
        Borders::detached()
    }

    /// What one pass sends, with the window shown elsewhere or not.
    fn pass(b: &mut Borders, rx: &mpsc::Receiver<Vec<Op>>, world: &World, away: bool) -> Vec<Op> {
        b.update(
            world,
            |_| true,
            |_| away,
            |_| false,
            |_| 0,
            false,
            &[],
            Instant::now(),
        );
        rx.try_iter().flatten().collect()
    }

    fn curves(ops: &[Op]) -> Vec<Size> {
        ops.iter()
            .filter_map(|op| match op {
                Op::Curve { window, .. } => Some(*window),
                _ => None,
            })
            .collect()
    }

    fn places(ops: &[Op]) -> Vec<(Rect, bool)> {
        ops.iter()
            .filter_map(|op| match op {
                Op::Place { frame, settle, .. } => Some((*frame, *settle)),
                _ => None,
            })
            .collect()
    }

    /// A parked window has its border ordered out at alpha 0 ([`Op::Hide`]); once
    /// the window is back, the border is ordered over it again at alpha 1 (`show`).
    #[test]
    fn a_parked_window_has_its_border_ordered_out_until_it_is_back() {
        let (mut b, rx) = borders();
        let mut world = world();
        let made = pass(&mut b, &rx, &world, false);
        assert!(
            made.iter()
                .any(|op| matches!(op, Op::Raise { show: true, .. })),
            "{made:?}"
        );
        b.answer(Reply::Made {
            id: ID,
            make: 0,
            window: 100,
        });
        assert!(b.companion(ID).is_some());
        let parked = |b: &mut Borders, world: &World, yes: bool| {
            b.update(
                world,
                |_| true,
                |_| false,
                |_| yes,
                |_| 0,
                false,
                &[],
                Instant::now(),
            );
            rx.try_iter().flatten().collect::<Vec<_>>()
        };
        assert_eq!(parked(&mut b, &world, true), [Op::Hide { id: ID }]);
        // Ordered out, it is no companion to raise with the window; a window that
        // slides in still finds it.
        assert!(b.companion(ID).is_none());
        assert_eq!(b.any_companion(ID).map(|c| c.window), Some(100));
        // Parked in the corner: nothing follows it there.
        at(&mut world, Rect::new(999.0, 629.0, 600.0, 400.0));
        assert_eq!(parked(&mut b, &world, true), []);
        // Back at its frame: shown again where it was, at alpha 1, without a redraw.
        at(&mut world, OLD);
        let back = parked(&mut b, &world, false);
        assert!(
            matches!(
                back[..],
                [Op::Raise {
                    id: ID,
                    space: true,
                    show: true,
                    ..
                }]
            ),
            "{back:?}"
        );
        // Shown: nothing more until it is hidden again.
        assert_eq!(parked(&mut b, &world, false), []);
        assert_eq!(parked(&mut b, &world, true), [Op::Hide { id: ID }]);
        assert!(
            matches!(
                parked(&mut b, &world, false)[..],
                [Op::Raise { show: true, .. }]
            ),
            "shown again after a second hide"
        );
    }

    /// A border goes into its window's ordering group once its overlay is made, and
    /// stays there while it is hidden and shown again; all go again once the bridge
    /// is back. One released before is not grouped.
    #[test]
    fn a_border_is_grouped_with_its_window_once_made() {
        let (mut b, rx) = borders();
        let world = world();
        pass(&mut b, &rx, &world, false);
        assert!(!b.has_ungrouped(), "not made yet");
        b.answer(Reply::Made {
            id: ID,
            make: 0,
            window: 100,
        });
        assert_eq!(b.take_ungrouped(), [(ID, 100)]);
        assert!(!b.has_ungrouped());
        let parked = |b: &mut Borders, yes: bool| {
            b.update(
                &world,
                |_| true,
                |_| false,
                |_| yes,
                |_| 0,
                false,
                &[],
                Instant::now(),
            );
            rx.try_iter().flatten().collect::<Vec<_>>()
        };
        assert_eq!(parked(&mut b, true), [Op::Hide { id: ID }]);
        assert!(matches!(parked(&mut b, false)[..], [Op::Raise { .. }]));
        assert!(!b.has_ungrouped(), "still in the group");
        b.regroup();
        assert_eq!(b.take_ungrouped(), [(ID, 100)]);
        // Made, then gone before it was grouped.
        b.answer(Reply::Made {
            id: ID,
            make: 0,
            window: 100,
        });
        b.borders.clear();
        assert!(b.take_ungrouped().is_empty());
        b.answer(Reply::Made {
            id: ID,
            make: 0,
            window: 101,
        });
        assert!(!b.has_ungrouped(), "released before it was made");
    }

    /// A window reordered (a click on it, which WindowServer raises) only has its
    /// border ordered over it again, on its Space: no redraw, no fade.
    #[test]
    fn a_window_reordered_only_has_its_border_ordered_over_it_again() {
        let (mut b, rx) = borders();
        let world = world();
        pass(&mut b, &rx, &world, false);
        b.answer(Reply::Made {
            id: ID,
            make: 0,
            window: 100,
        });
        assert!(pass(&mut b, &rx, &world, false).is_empty());
        b.update(
            &world,
            |_| true,
            |_| false,
            |_| false,
            |_| 0,
            false,
            &[ID],
            Instant::now(),
        );
        let ops: Vec<_> = rx.try_iter().flatten().collect();
        assert_eq!(
            ops,
            [Op::Raise {
                id: ID,
                level: 0,
                sublevel: 0,
                space: true,
                show: false,
            }]
        );
    }

    /// A border takes the sublevel its window was given, and is ordered above it again
    /// when that changes.
    #[test]
    fn a_border_goes_to_the_sublevel_of_its_window() {
        let (mut b, rx) = borders();
        let world = world();
        let layered = |b: &mut Borders, sublevel: i32| {
            b.update(
                &world,
                |_| true,
                |_| false,
                |_| false,
                |_| sublevel,
                false,
                &[],
                Instant::now(),
            );
            rx.try_iter()
                .flatten()
                .filter_map(|op| match op {
                    Op::Raise { sublevel, show, .. } => Some((sublevel, show)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(layered(&mut b, -20), [(-20, true)]);
        assert_eq!(layered(&mut b, -20), []);
        // Shown already: only ordered.
        assert_eq!(layered(&mut b, 0), [(0, false)]);
    }

    /// When the bridge already updates shown companions' sublevels with their
    /// windows, a sublevel change alone does not send a duplicate `Op::Raise` from
    /// the painter, while hidden/unmade/restacked borders still do.
    #[test]
    fn a_border_layered_by_the_bridge_is_not_raised_again_from_here() {
        let (mut b, rx) = borders();
        let world = world();
        let update = |b: &mut Borders, sublevel: i32, restack: &[WindowId]| {
            b.update(
                &world,
                |_| true,
                |_| false,
                |_| false,
                |_| sublevel,
                true,
                restack,
                Instant::now(),
            );
            rx.try_iter()
                .flatten()
                .filter_map(|op| match op {
                    Op::Raise { sublevel, show, .. } => Some((sublevel, show)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        // First time (not shown yet): raised by painter.
        assert_eq!(update(&mut b, -20, &[]), [(-20, true)]);
        // Still unmade (bridge could not layer it yet): sublevel change still raises.
        assert_eq!(update(&mut b, 0, &[]), [(0, false)]);
        b.answer(Reply::Made {
            id: ID,
            make: 0,
            window: 100,
        });
        // Shown and made: bridge layers it, so no duplicate raise from painter.
        assert_eq!(update(&mut b, -20, &[]), []);
        assert_eq!(update(&mut b, 1, &[]), []);
        // Restacked: still raised with its latest tracked sublevel.
        assert_eq!(update(&mut b, 1, &[ID]), [(1, false)]);
    }

    #[test]
    fn a_window_resized_on_its_way_gets_its_corners_drawn_for_its_new_size() {
        let mut world = world();
        let (mut b, rx) = borders();
        let made = pass(&mut b, &rx, &world, false);
        assert!(matches!(made[0], Op::Make { frame: OLD, .. }));
        b.answer(Reply::Made {
            id: ID,
            make: 0,
            window: 100,
        });

        // The motion starts: the border keeps its frame, scaled with the window.
        assert!(pass(&mut b, &rx, &world, true).is_empty());
        let shown = b.companion(ID).expect("shown with the window");
        assert_eq!(shown.drawn, OLD.size);

        // The app resized the window: only the corners are drawn again, once.
        at(&mut world, NEW);
        let ops = pass(&mut b, &rx, &world, true);
        assert_eq!(curves(&ops), [NEW.size]);
        assert!(places(&ops).is_empty());
        assert!(pass(&mut b, &rx, &world, true).is_empty());
        assert_eq!(b.companion(ID).map(|c| c.drawn), Some(OLD.size));

        // Reset: put around the window's frame again, and nothing more after.
        assert!(b.settle(ID, NEW));
        b.flush();
        assert_eq!(
            places(&rx.try_iter().flatten().collect::<Vec<_>>()),
            [(NEW, true)]
        );
        assert!(pass(&mut b, &rx, &world, false).is_empty());
    }

    #[test]
    fn a_window_that_only_moves_on_its_way_keeps_its_corners() {
        let mut world = world();
        let (mut b, rx) = borders();
        pass(&mut b, &rx, &world, false);
        at(&mut world, Rect::new(50.0, 30.0, 600.0, 400.0));
        assert!(curves(&pass(&mut b, &rx, &world, true)).is_empty());
    }

    #[test]
    fn a_window_resized_back_on_its_way_gets_its_corners_back() {
        let mut world = world();
        let (mut b, rx) = borders();
        pass(&mut b, &rx, &world, false);
        at(&mut world, NEW);
        assert_eq!(curves(&pass(&mut b, &rx, &world, true)), [NEW.size]);
        // Sent on its way back before it got there: the app takes the old size again.
        at(&mut world, OLD);
        assert_eq!(curves(&pass(&mut b, &rx, &world, true)), [OLD.size]);
    }

    fn releases(ops: &[Op]) -> usize {
        ops.iter()
            .filter(|op| matches!(op, Op::Release { id: ID }))
            .count()
    }

    /// A window that closes has its border released once, whether it was shown, in a
    /// hidden workspace (ordered out), or shown elsewhere by the placer.
    #[test]
    fn a_closed_window_has_its_border_released_once() {
        for (away, parked) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut world = world();
            let (mut b, rx) = borders();
            let pass = |b: &mut Borders, world: &World| {
                b.update(
                    world,
                    |_| true,
                    |_| away,
                    |_| parked,
                    |_| 0,
                    false,
                    &[],
                    Instant::now(),
                );
                rx.try_iter().flatten().collect::<Vec<_>>()
            };
            // Made while shown, then hidden or shown elsewhere.
            b.update(
                &world,
                |_| true,
                |_| false,
                |_| false,
                |_| 0,
                false,
                &[],
                Instant::now(),
            );
            b.answer(Reply::Made {
                id: ID,
                make: 0,
                window: 100,
            });
            rx.try_iter().for_each(drop);
            pass(&mut b, &world);
            world.apply(Event::Server {
                notice: ServerNotice::Destroyed,
                id: ID,
            });
            let ops = pass(&mut b, &world);
            assert_eq!(releases(&ops), 1, "away {away} parked {parked}: {ops:?}");
            assert!(b.any_companion(ID).is_none());
            assert!(pass(&mut b, &world).is_empty());
        }
    }

    /// A window that moves to a display of another scale gets a new overlay, the old
    /// one released first; not while the placer shows it elsewhere.
    #[test]
    fn a_window_on_a_display_of_another_scale_gets_a_new_overlay() {
        let mut world = world();
        let (mut b, rx) = borders();
        pass(&mut b, &rx, &world, false);
        b.answer(Reply::Made {
            id: ID,
            make: 0,
            window: 100,
        });
        world.apply(Event::DisplaysChanged(vec![Display {
            id: DisplayId(1),
            monitor: meguri_core::Monitor::named("1"),
            name: String::new(),
            bounds: Rect::new(0.0, 0.0, 1000.0, 630.0),
            visible: Rect::new(0.0, 30.0, 1000.0, 600.0),
            current_space: Some(SpaceId(3)),
            scale: 1.0,
        }]));
        assert_eq!(releases(&pass(&mut b, &rx, &world, true)), 0);
        let ops = pass(&mut b, &rx, &world, false);
        let release = ops
            .iter()
            .position(|op| matches!(op, Op::Release { id: ID }));
        let make = ops
            .iter()
            .position(|op| matches!(op, Op::Make { id: ID, scale, .. } if *scale == 1.0));
        assert!(
            matches!((release, make), (Some(r), Some(m)) if r < m),
            "{ops:?}"
        );
        assert_eq!(releases(&ops), 1);
    }

    /// A window moved to a display of another scale before the painter answered its
    /// first make: the answer to that make, failed or made, is not about the border
    /// made again, which still gets its overlay, is grouped and released once the
    /// window goes.
    #[test]
    fn an_answer_to_a_make_before_the_window_changed_scales_is_dropped() {
        let mut world = world();
        let (mut b, rx) = borders();
        pass(&mut b, &rx, &world, false);
        world.apply(Event::DisplaysChanged(vec![Display {
            id: DisplayId(1),
            monitor: meguri_core::Monitor::named("1"),
            name: String::new(),
            bounds: Rect::new(0.0, 0.0, 1000.0, 630.0),
            visible: Rect::new(0.0, 30.0, 1000.0, 600.0),
            current_space: Some(SpaceId(3)),
            scale: 1.0,
        }]));
        let ops = pass(&mut b, &rx, &world, false);
        assert!(
            ops.iter().any(|op| matches!(
                op,
                Op::Make {
                    id: ID,
                    make: 1,
                    ..
                }
            )),
            "{ops:?}"
        );
        for failed in [true, false] {
            b.answer(if failed {
                Reply::Failed { id: ID, make: 0 }
            } else {
                Reply::Made {
                    id: ID,
                    make: 0,
                    window: 100,
                }
            });
            assert!(b.borders.contains_key(&ID) && !b.failed.contains(&ID));
            assert!(!b.has_ungrouped());
        }
        b.answer(Reply::Made {
            id: ID,
            make: 1,
            window: 101,
        });
        assert_eq!(b.take_ungrouped(), [(ID, 101)]);
        world.apply(Event::Server {
            notice: ServerNotice::Destroyed,
            id: ID,
        });
        assert_eq!(releases(&pass(&mut b, &rx, &world, false)), 1);
        // The make it answers failed: the window is not tried again until it goes.
        let mut world = self::world();
        let (mut b, rx) = borders();
        pass(&mut b, &rx, &world, false);
        b.answer(Reply::Failed { id: ID, make: 0 });
        assert!(!b.borders.contains_key(&ID) && b.failed.contains(&ID));
        assert!(pass(&mut b, &rx, &world, false).is_empty());
        world.apply(Event::Server {
            notice: ServerNotice::Destroyed,
            id: ID,
        });
        pass(&mut b, &rx, &world, false);
        assert!(b.failed.is_empty());
    }

    #[test]
    fn a_redraw_drawn_over_later_in_the_same_batch_is_skipped() {
        let id = ID;
        let window = NEW.size;
        let color = Color::TRANSPARENT;
        let ops = [
            Op::Curve { id, window },
            Op::Recolor { id, color },
            Op::Curve { id, window },
            Op::Place {
                id,
                frame: NEW,
                color,
                settle: true,
            },
        ];
        let kept: Vec<_> = ops
            .iter()
            .enumerate()
            .filter(|(i, op)| !superseded(op, &ops[i + 1..]))
            .map(|(_, op)| *op)
            .collect();
        assert_eq!(kept, [ops[3]]);
    }

    /// A display frame draws a fade as it is when the display shows the frame, ahead
    /// of the pass of observations that comes before the next frame: that pass draws
    /// none from its own, earlier time, so the colour never goes back.
    #[test]
    fn a_pass_between_frames_does_not_take_a_fade_back() {
        let world = world();
        let (mut b, rx) = borders();
        let style = Style::default();
        b.set_colors(style.active, style.inactive, style.fade);
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let update = |b: &mut Borders, now| {
            b.update(&world, |_| true, |_| false, |_| false, |_| 0, false, &[], now);
        };
        let alphas = |ops: Vec<Op>| -> Vec<u8> {
            ops.iter()
                .filter_map(|op| match op {
                    Op::Make { color, .. } | Op::Recolor { color, .. } => {
                        Some(color.quantized()[3])
                    }
                    _ => None,
                })
                .collect()
        };
        // It fades in from transparent as it is made.
        update(&mut b, t0);
        assert_eq!(alphas(rx.try_iter().flatten().collect()), [0]);
        b.tick(t0 + ms(100));
        let frame = alphas(rx.try_iter().flatten().collect());
        assert_eq!(frame.len(), 1);
        update(&mut b, t0 + ms(50));
        assert_eq!(
            alphas(rx.try_iter().flatten().collect()),
            [],
            "the pass drew the fade from before the frame"
        );
        b.tick(t0 + ms(116));
        let next = alphas(rx.try_iter().flatten().collect());
        assert!(
            next.iter().all(|&a| a >= frame[0]),
            "{frame:?} then {next:?}"
        );
    }
}
