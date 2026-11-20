//! The core thread: owns the [`World`], applies observations in batches, lists the
//! windows on the current Spaces and re-reads the windows that changed from
//! WindowServer. When tiling is on, it then runs commands, lays out and places the
//! windows ([`Tiler`]), draws their borders ([`crate::border`]), covers windows
//! resized at the end of a resize drag with stand-ins ([`crate::cover`]), and while windows
//! move or borders fade, shows a frame of them for every display frame ([`clock`]).
//! It never calls AX, so no app can stall it.

use crate::{
    border::{self, Borders},
    bridge,
    clock::{Clock, Screen},
    config,
    cover::{self, Covers},
    observe::{
        app::AppHandle,
        runloop::{Mailbox, Timer, Waker},
    },
    place::{Companions, Follow, Placed, Placer, Rest, Shadow, Want},
    query::{History, Snapshot},
    session::Saver,
};
use meguri_core::{
    Change, Command, Effect, Event, FollowSettings, Grab, Hover, Hovered, Layer, Manage, Monitor,
    Observation, Pid, Point, Reads, Rect, ServerNotice, ServerWindow, Stacked, Style, Switch,
    Tiling, WindowId, WindowTags, World, floats_to_raise, in_front_at, workspace::hidden,
};
use meguri_sys::{
    display, input, overlay, process,
    skylight::{
        self, ATTRIBUTE_ON_SCREEN, ConnectionId, MAX_NOTIFICATION_WINDOWS, QUERY_TITLES, Query,
        WindowRecord,
    },
    thread::{Qos, set_current_qos},
};
use objc2_core_foundation::{CFRunLoop, CFRunLoopTimer, CGPoint};
use std::{
    collections::HashMap,
    ffi::c_void,
    fmt,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// The least time between two layouts that follow a drag: a frame at 144 Hz. Hyprland
/// paces drags by its fastest display; a mouse reports up to 1000 times a second.
const DRAG_PACE: Duration = Duration::from_micros(6_944);

/// Delay before retrying a WindowServer call that failed: one frame at 144 Hz,
/// doubling per consecutive failure up to [`RETRY_MAX`]. Every batch honours it, so
/// a stream of events cannot turn a failing call into one attempt per event.
const RETRY_BASE: Duration = Duration::from_millis(7);
const RETRY_MAX: Duration = Duration::from_secs(1);

/// Who produced an event. App observers tag theirs with the generation of the
/// observer, so events from a replaced or stopped observer are dropped (late events
/// after termination, pid reuse).
#[derive(Clone, Copy, Debug)]
enum Source {
    Platform,
    App { pid: Pid, generation: u64 },
}

enum Input {
    Event(Event),
    /// A command for `subject`, or for the focused window when `None`.
    Command {
        command: Command,
        subject: Option<WindowId>,
    },
    /// A drag with the mouse: Option + the left button moves, the right one resizes.
    Drag(Drag),
    /// The pointer moved with no button held, to `at` over `under` (the window
    /// WindowServer found there, if any).
    Pointer {
        at: Point,
        under: Option<WindowId>,
    },
    /// An app thread finished resizing a window to `frame`.
    Resized {
        id: WindowId,
        frame: Rect,
    },
    /// The Dock bridge thread answered.
    Bridge(bridge::Reply),
    /// The border thread answered.
    Border(border::Reply),
    /// The stand-in thread answered.
    Cover(cover::Reply),
    /// The focus thread could not focus a window.
    FocusFailed {
        id: WindowId,
        reason: String,
    },
    /// The focus thread focused a window it was to report ([`Tiler::focus_and_raise`]).
    Focused {
        id: WindowId,
    },
    /// A display is about to change ([`Inbox::displays_changing`]).
    DisplaysChanging,
    /// Stop: put the parked windows back, then exit with `code`.
    Quit {
        code: i32,
    },
    /// The config was loaded again: lay out, border and animate as it says.
    Configure(Box<config::Settings>),
    /// The config asks what the state is (`hl.get_*`): answered at the end of the
    /// batch, after the commands sent before it.
    Query(mpsc::Sender<Arc<Snapshot>>),
}

/// A drag with the mouse: the window under the press follows the pointer until the
/// release, moved or resized as the press grabbed it ([`Tiling::begin_drag`]).
/// Points are global top-left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Drag {
    Press(Grab, Point),
    Move(Point),
    Release(Point),
}

struct Stamped {
    at: Instant,
    source: Source,
    input: Input,
}

/// The core thread's queue. Any thread may send; the core drains it in one batch per
/// wakeup.
pub struct Inbox(Mailbox<Stamped>);

impl Inbox {
    /// Sends a fact from a platform-wide source (workspace, WindowServer, timers).
    pub fn event(&self, event: Event) {
        self.push(Source::Platform, event);
    }

    /// A display is about to change: nothing is laid out until the displays settle.
    pub fn displays_changing(&self) {
        self.0.send(Stamped {
            at: Instant::now(),
            source: Source::Platform,
            input: Input::DisplaysChanging,
        });
    }

    /// Sends a fact from the app observer with the given generation.
    pub fn app_event(&self, pid: Pid, generation: u64, event: Event) {
        self.push(Source::App { pid, generation }, event);
    }

    /// Sends a command (from a key binding or the command input). Ignored unless
    /// tiling is on.
    pub fn command(&self, command: Command, subject: Option<WindowId>) {
        self.0.send(Stamped {
            at: Instant::now(),
            source: Source::Platform,
            input: Input::Command { command, subject },
        });
    }

    /// Sends a step of a drag. Ignored unless tiling is on.
    pub fn drag(&self, drag: Drag) {
        self.0.send(Stamped {
            at: Instant::now(),
            source: Source::Platform,
            input: Input::Drag(drag),
        });
    }

    /// The pointer moved with no button held, to `at` over the window `under` (0 for
    /// none). Ignored unless tiling is on.
    pub fn pointer(&self, at: Point, under: u32) {
        self.0.send(Stamped {
            at: Instant::now(),
            source: Source::Platform,
            input: Input::Pointer {
                at,
                under: (under != 0).then_some(WindowId(under)),
            },
        });
    }

    /// Reports, from the app observer with the given generation, that a resize asked
    /// for with [`AppHandle::resize`] was carried out (or failed).
    pub fn resized(&self, pid: Pid, generation: u64, id: WindowId, frame: Rect) {
        self.0.send(Stamped {
            at: Instant::now(),
            source: Source::App { pid, generation },
            input: Input::Resized { id, frame },
        });
    }

    /// An answer of the Dock bridge thread.
    pub fn bridge(&self, reply: bridge::Reply) {
        self.0.send(Stamped {
            at: Instant::now(),
            source: Source::Platform,
            input: Input::Bridge(reply),
        });
    }

    /// An answer of the border thread.
    pub fn border(&self, reply: border::Reply) {
        self.0.send(Stamped {
            at: Instant::now(),
            source: Source::Platform,
            input: Input::Border(reply),
        });
    }

    /// An answer of the stand-in thread.
    pub fn cover(&self, reply: cover::Reply) {
        self.0.send(Stamped {
            at: Instant::now(),
            source: Source::Platform,
            input: Input::Cover(reply),
        });
    }

    /// The focus thread focused `id`, as it was to report.
    pub fn focused(&self, id: WindowId) {
        self.0.send(Stamped {
            at: Instant::now(),
            source: Source::Platform,
            input: Input::Focused { id },
        });
    }

    /// The focus thread could not focus `id`.
    pub fn focus_failed(&self, id: WindowId, reason: String) {
        self.0.send(Stamped {
            at: Instant::now(),
            source: Source::Platform,
            input: Input::FocusFailed { id, reason },
        });
    }

    /// New settings from the config. Ignored unless tiling is on.
    pub fn configure(&self, settings: config::Settings) {
        self.0.send(Stamped {
            at: Instant::now(),
            source: Source::Platform,
            input: Input::Configure(Box::new(settings)),
        });
    }

    /// Asks what the state is: `reply` gets a [`Snapshot`] once the inputs sent
    /// before this one (the commands of the config among them) have been handled.
    pub fn query(&self, reply: mpsc::Sender<Arc<Snapshot>>) {
        self.0.send(Stamped {
            at: Instant::now(),
            source: Source::Platform,
            input: Input::Query(reply),
        });
    }

    /// Asks the core to stop: it puts the parked windows back and exits with `code`.
    pub fn quit(&self, code: i32) {
        self.0.send(Stamped {
            at: Instant::now(),
            source: Source::Platform,
            input: Input::Quit { code },
        });
    }

    fn push(&self, source: Source, event: Event) {
        self.0.send(Stamped {
            at: Instant::now(),
            source,
            input: Input::Event(event),
        });
    }
}

/// One WindowServer call of a batch, for diagnostics.
#[derive(Clone, Copy, Debug)]
pub struct Call {
    /// Windows listed, or windows asked for by a query.
    pub windows: usize,
    pub took: Duration,
    pub outcome: Outcome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Outcome {
    Ok,
    /// A query returned fewer windows than it counted.
    Incomplete,
    Failed,
}

impl Call {
    /// Two calls of a batch reported as one: their windows and times add up, and the
    /// worse outcome counts.
    fn and(self, other: Option<Call>) -> Call {
        let Some(other) = other else {
            return self;
        };
        Call {
            windows: self.windows + other.windows,
            took: self.took + other.took,
            outcome: self.outcome.max(other.outcome),
        }
    }
}

/// Timing of one batch, for diagnostics.
#[derive(Clone, Copy, Debug)]
pub struct BatchStats {
    pub inputs: usize,
    /// Inputs dropped because their app observer was replaced or stopped.
    pub stale: usize,
    /// From the oldest input being queued until the batch started.
    pub queue_delay: Duration,
    /// Reading the current Spaces and listing their windows.
    pub listing: Option<Call>,
    /// The batched read of windows.
    pub query: Option<Call>,
    /// Running commands, laying out and handing the placements to the Dock bridge
    /// and AX threads (their work is not included).
    pub layout: Option<Duration>,
    /// From the batch starting until changes were ready for the output.
    pub processing: Duration,
}

/// What tiling did in a batch, for the output.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Command {
        command: Command,
        subject: Option<WindowId>,
        effect: Effect,
    },
    /// A Space shows another workspace, or a special one opened or closed on it
    /// (after a command, or because a window of it was focused).
    Workspace(Switch),
    /// Stopping: the parked windows put back where their workspace has them.
    Unparked(usize),
    /// A drag began on this window, or found none to move or resize under the press.
    DragBegan(Grab, Option<WindowId>),
    /// The drag of this window ended.
    DragEnded(WindowId, Grab),
    /// The pointer went over this window, so it is focused
    /// ([`meguri_core::hover`]).
    FollowedMouse(WindowId),
    /// Focusing a window (after a focus command, picked up by a move, or under the
    /// pointer) failed.
    FocusFailed {
        id: WindowId,
        reason: String,
    },
    Placed(Placed),
    /// The pointer was moved here, as the focus went to another display or window
    /// by a command.
    Warped(Point),
    /// The pointer went onto this display, which is focused now.
    MonitorFocused(meguri_core::Monitor),
    /// The set of displays changed: nothing is laid out until it settles.
    DisplaysSettling,
    /// The displays settled, and are taken in.
    DisplaysSettled,
}

impl BatchStats {
    pub fn failed(&self) -> bool {
        [self.listing, self.query]
            .iter()
            .any(|call| call.is_some_and(|c| c.outcome != Outcome::Ok))
    }
}

/// Consumer of the core's results. Runs on the core thread.
pub trait Output: Send + 'static {
    fn batch(&mut self, world: &World, changes: &[Change], actions: &[Action], stats: &BatchStats);
}

/// Tiling for the windows of the apps in the scope: the layout and the placer that
/// moves and resizes them.
pub struct Tiler {
    pub tiling: Tiling,
    pub placer: Placer,
    /// Set while an app in scope is frontmost: only then do key bindings act (and
    /// swallow their keys). Read by the key tap without locking.
    pub keys_active: Arc<AtomicBool>,
    /// Commands that came before the initial sync; they run right after it.
    early: Vec<(Command, Option<WindowId>)>,
    /// Drags that came while the displays settled, to run once they have.
    early_drags: Vec<Drag>,
    /// Where the pointer of the drag in progress went, until it is laid out.
    drag_to: Option<Point>,
    /// When a drag was last laid out.
    dragged_at: Option<Instant>,
    /// A drag's step was laid out in this batch: its frame goes out with it.
    show_drag: bool,
    /// Set by the drag tap while the left button is down for a press it swallowed
    /// (a move, or a press during another drag), until the button comes up: the
    /// placer is not to take it for an app's drag and hold its sends back.
    left_ours: Arc<AtomicBool>,
    /// The focus thread; without it, windows are focused on the core thread.
    focuser: Option<Focuser>,
    /// The window raised as it was picked up, whose focus the focus thread is to
    /// report: it is raised again then ([`Tiler::focus_and_raise`]).
    reraise: Option<WindowId>,
    /// Stopping: where the parked windows go, and the exit code.
    stopping: Option<(Vec<meguri_core::Target>, i32)>,
    /// The screen whose display link the frame clock becomes, when windows animate.
    screen: Option<Screen>,
    /// How the windows in scope are bordered; `None` for no borders. The borders
    /// themselves are made on the core thread (their windows stay there).
    border: Option<Style>,
    /// The config changed the layout's settings: lay out again.
    reconfigured: bool,
    /// What the pointer did, for focusing the window under it.
    hover: Hover,
    /// Windows to raise through their app's thread, to make them key within an app
    /// already in front ([`AppHandle::raise`]). The core hands them on.
    raise_in_app: Vec<(Pid, WindowId)>,
    /// Whether moving the pointer can focus a window, as the config says: the input
    /// thread reports the pointer's moves only then. Read without locking.
    pub follows: Arc<AtomicBool>,
    /// Saves the workspaces as they change, and when stopping; `None` saves nothing.
    pub saver: Option<Saver>,
    /// Whether the pointer is really moved where the layout puts it
    /// ([`Tiling::take_warp`]): not while the layout reads a pointer of its own, as
    /// tests give it, so that a test leaves the mouse where it is.
    pub warps: bool,
    /// Whether there is more than one display, so the pointer can focus another.
    several: bool,
    /// How workspace switches animate.
    switching: meguri_core::switch::Settings,
    /// How opaque the focused window and the others are.
    opacity: config::Opacity,
    /// Whether windows have their shadow, unless a rule takes it
    /// (`decoration.shadow.enabled`).
    shadows: bool,
    /// What had the focus, for the config's queries.
    history: History,
    /// The focused monitor observed at the end of the previous batch.
    observed_monitor: Option<Monitor>,
    /// Called once the windows are first laid out (the config's `hyprland.start`).
    pub on_start: Option<Box<dyn FnOnce() + Send>>,
    /// Called when a different monitor gets focus (the config's `monitor.focused`).
    pub on_monitor_focused: Option<Box<dyn Fn(Monitor) + Send>>,
}

impl Tiler {
    /// `screen` is needed if `placer` animates.
    pub fn new(
        tiling: Tiling,
        placer: Placer,
        keys_active: Arc<AtomicBool>,
        left_ours: Arc<AtomicBool>,
        screen: Option<Screen>,
        border: Option<Style>,
    ) -> Self {
        Self {
            tiling,
            placer,
            keys_active,
            early: Vec::new(),
            early_drags: Vec::new(),
            drag_to: None,
            dragged_at: None,
            show_drag: false,
            left_ours,
            focuser: None,
            reraise: None,
            stopping: None,
            screen,
            border,
            reconfigured: false,
            hover: Hover::default(),
            raise_in_app: Vec::new(),
            follows: Arc::new(AtomicBool::new(false)),
            saver: None,
            warps: true,
            several: false,
            switching: meguri_core::switch::Settings::default(),
            opacity: config::Opacity::default(),
            shadows: true,
            history: History::default(),
            observed_monitor: None,
            on_start: None,
            on_monitor_focused: None,
        }
    }

    fn observe_focus(&mut self, world: &World) {
        self.history.observe(world, &self.tiling);
        let monitor = self
            .tiling
            .focused_monitor()
            .filter(|m| self.tiling.monitors().any(|laid_out| laid_out == *m));
        let previous = std::mem::replace(&mut self.observed_monitor, monitor);
        if monitor != previous
            && let Some(monitor) = monitor
            && let Some(notify) = &self.on_monitor_focused
        {
            notify(monitor);
        }
    }

    /// Has the focused window and the others as opaque as `opacity` says, from the
    /// next pass ([`Tiler::rest_windows`]).
    pub fn set_opacity(&mut self, opacity: config::Opacity) {
        self.opacity = opacity;
    }

    /// Has windows go with or without their shadow as `shadows` says, from the next
    /// pass ([`Tiler::shade_windows`]).
    pub fn set_shadows(&mut self, shadows: config::Shadows) {
        self.shadows = shadows.enabled;
        self.tiling.set_shadow_rules(shadows.rules);
    }

    /// Animates workspace switches as `settings` say.
    pub fn set_switching(&mut self, settings: meguri_core::switch::Settings) {
        self.switching = settings;
    }

    /// Has the placer slide the windows of a switch, as Hyprland's `workspaces`
    /// animations move the workspaces: the one shown before goes out, the one shown
    /// now comes in, on their display.
    fn slide(&mut self, world: &World, shift: meguri_core::Shift) {
        let Some(to) = shift.to.number() else {
            return;
        };
        if !self.placer.animates() {
            return;
        }
        let Some(display) = world.displays().iter().find(|d| d.monitor == shift.monitor) else {
            return;
        };
        let (incoming, outgoing) = self.switching.slides(
            shift.from,
            to,
            display.bounds.size,
            &self.tiling.facts(shift.to),
            self.tiling.existing(shift.monitor),
        );
        let from = meguri_core::Workspace::numbered(shift.from);
        for (ws, slide) in [(from, outgoing), (shift.to, incoming)] {
            if let Some(slide) = slide {
                for id in self.tiling.windows_of(ws) {
                    self.placer.slide(id, slide);
                }
            }
        }
    }

    /// Has the placer slide the windows of the special workspaces that open and
    /// close in `switches`, as Hyprland's `specialWorkspace` animations move them.
    /// A special workspace closed for another takes the style of the one opening.
    fn slide_specials(&mut self, world: &World, switches: &[Switch]) {
        if !self.placer.animates() {
            return;
        }
        for switch in switches {
            let (Switch::Shown(monitor, ws) | Switch::Closed(monitor, ws)) = *switch;
            if ws.as_special().is_none() {
                continue;
            }
            let Some(display) = world.displays().iter().find(|d| d.monitor == monitor) else {
                continue;
            };
            let incoming = matches!(switch, Switch::Shown(..));
            let styled = if incoming {
                ws
            } else {
                switches
                    .iter()
                    .find_map(|s| match *s {
                        Switch::Shown(m, opened)
                            if m == monitor && opened.as_special().is_some() =>
                        {
                            Some(opened)
                        }
                        _ => None,
                    })
                    .unwrap_or(ws)
            };
            let Some(slide) =
                self.switching
                    .special(incoming, display.bounds.size, &self.tiling.facts(styled))
            else {
                continue;
            };
            for id in self.tiling.windows_of(ws) {
                self.placer.slide(id, slide);
            }
        }
    }

    /// Focuses the window under the pointer as `settings` say.
    pub fn set_follow(&mut self, settings: FollowSettings) {
        self.hover.set_settings(settings);
        self.report_moves();
    }

    /// Has workspaces and the focus behave across displays as `settings` say.
    pub fn set_monitors(&mut self, settings: meguri_core::MonitorSettings) {
        self.tiling.set_monitors(settings);
        self.report_moves();
    }

    /// Has the pointer's moves reported when they can focus a window or a display
    /// (only with another display to go to).
    fn report_moves(&self) {
        let wanted = self.hover.settings().wants_moves()
            || (self.several && self.tiling.monitor_settings().mouse_focuses);
        self.follows.store(wanted, Ordering::Relaxed);
    }

    /// There are `count` displays.
    fn displays_seen(&mut self, count: usize) {
        if self.several != (count > 1) {
            self.several = count > 1;
            self.report_moves();
        }
    }

    /// The pointer went through `moves` (when, where, over which window); the last
    /// one focuses the window in scope under it, if the config says so. Not while a
    /// drag goes on (Hyprland keeps the focus while a button is held), not while an
    /// app that is not a regular one is in front, and not a window of a hidden
    /// workspace (in its corner, or on its way there). The window under the pointer
    /// is the one in front as Hyprland has them ([`in_front_at`]).
    fn follow_mouse(
        &mut self,
        world: &World,
        moves: &[(Instant, Point, Option<WindowId>)],
        actions: &mut Vec<Action>,
    ) {
        let mut moved = false;
        for &(at, to, _) in moves {
            moved |= self.hover.moved(to, at);
        }
        let Some(&(_, at, under)) = moves.last() else {
            return;
        };
        if self.stopping.is_some() {
            return;
        }
        // The display under the pointer is focused, even while a drag goes on.
        if self.tiling.pointer_moved(world, at)
            && let Some(m) = self.tiling.focused_monitor()
        {
            actions.push(Action::MonitorFocused(m));
        }
        if !moved || !self.hover.settings().wants_moves() || self.tiling.dragging().is_some() {
            return;
        }
        // A launcher, Control Center or an authentication dialog in front keeps
        // the keyboard (as Hyprland keeps it on a layer that holds it): moving the
        // pointer over a tile would close it.
        if world
            .frontmost()
            .and_then(|pid| world.app(pid))
            .is_some_and(|a| a.info.policy != meguri_core::ActivationPolicy::Regular)
        {
            return;
        }
        let tiling = &self.tiling;
        let hovered = |id: WindowId| {
            let w = world.window(id)?;
            tiling.workspace_of(id)?;
            // Under a special workspace open, as Hyprland's hit test passes it over.
            if tiling.is_parked(id) || hidden(w.frame, world.displays()) || tiling.under_special(id)
            {
                return None;
            }
            Some(Hovered {
                id,
                floating: !tiling.is_tiled(id),
                frame: w.frame,
            })
        };
        // Without sublevels, a tile raised in front of a floating window (clicked,
        // or focused within the app in front, which raises it) stays there until the
        // floating window is raised again (`Core::keep_floats_in_front`); meanwhile
        // WindowServer finds the tile under the pointer over the floating window.
        // Focusing it there would bring it in front again once the floating window
        // was raised, and the focus would go back and forth between them while the
        // pointer moves. So it is with a floating window in front of a pinned one.
        // With sublevels, no tile comes in front, and WindowServer's window is the
        // one shown there (frames hold points a window does not show: its rounded
        // corners, its part on a display whose Space it is not on).
        let raises = self.placer.raises() && !self.placer.layers();
        let stacked = |id: WindowId| {
            let w = world.window(id)?;
            Some(Stacked {
                id,
                frame: w.frame,
                layer: layer(tiling, id),
                level: w.level,
            })
        };
        let under = under.and_then(hovered).and_then(|u| {
            if !raises {
                return Some(u);
            }
            let shown = tiling.floating().filter(|&id| {
                id != u.id
                    && hovered(id).is_some()
                    && world
                        .window(id)
                        .is_some_and(|w| w.on_screen && !w.minimized())
            });
            hovered(in_front_at(at, stacked(u.id)?, shown.filter_map(stacked))?)
        });
        // A popup key (a Chromium bubble, which closes as its window gets the focus
        // back) counts as the focus of the window it opened from, as Hyprland's do.
        // Until the key window is read, what it belongs to is not known: deciding
        // then would take a popup's window for another one.
        if world.focus_unread() {
            return;
        }
        let focused = world.focused_toplevel();
        // Without `follow_mouse = 1`, only going between a tile and a floating
        // window focuses; with a popup key, nothing does, as Hyprland changes no
        // focus while a popup holds the pointer.
        if self.hover.settings().mode != meguri_core::FollowMouse::Follow
            && focused != world.focused_window()
        {
            return;
        }
        let pick = self
            .hover
            .decide(at, under, focused, |id| hovered(id).map(|h| h.floating));
        if let Some(id) = pick {
            actions.push(Action::FollowedMouse(id));
            self.focus(world, id, actions);
        }
    }

    /// When the drag's last pointer position may be laid out: [`DRAG_PACE`] after
    /// the one before, or `now` if there was none.
    fn drag_wake(&self, now: Instant) -> Option<Instant> {
        self.drag_to?;
        Some(self.dragged_at.map_or(now, |at| at + DRAG_PACE))
    }

    /// Lays out the drag's last pointer position, if one is waiting and it is time
    /// (or `now` regardless, for the release). Returns whether the layout changed.
    /// A window a move picks up is focused (and so raised), as in Hyprland.
    fn follow_drag(
        &mut self,
        world: &World,
        now: Instant,
        regardless: bool,
        companions: &impl Companions,
        actions: &mut Vec<Action>,
    ) -> bool {
        let Some(at) = self.drag_to else {
            return false;
        };
        if !regardless && self.drag_wake(now).is_some_and(|wake| now < wake) {
            return false;
        }
        self.drag_to = None;
        self.dragged_at = Some(now);
        let relayout = self.tiling.drag_to(world, at) == Effect::Relayout;
        // Hyprland focuses and raises the window it drags.
        if let Some(id) = self.tiling.take_picked_up() {
            self.focus_and_raise(world, id, companions, actions);
        }
        relayout
    }

    /// Focuses `id`, on the focus thread if there is one. A failure goes to the
    /// output. That makes it key, but a window of the app already in front stays
    /// where it is among the windows ([`Tiler::focus_and_raise`] brings it forward).
    fn focus(&mut self, world: &World, id: WindowId, actions: &mut Vec<Action>) {
        self.reraise = None;
        self.request_focus(world, id, false, actions);
    }

    /// Focuses `id` and brings it to the front, with its companion right above it
    /// ([`Placer::raise`]). The raise goes out at once, and again once the focus
    /// thread has focused it: an app brought to the front may stack its windows
    /// meanwhile. Not again if another focus came first, or once the window is no
    /// longer carried.
    fn focus_and_raise(
        &mut self,
        world: &World,
        id: WindowId,
        companions: &impl Companions,
        actions: &mut Vec<Action>,
    ) {
        if self.request_focus(world, id, true, actions) {
            self.reraise = Some(id);
        } else {
            self.reraise = None;
        }
        self.placer.raise(id, companions.companion(id));
    }

    /// The focus thread focused `id`, as [`Tiler::focus_and_raise`] asked.
    fn focused(&mut self, id: WindowId, companions: &impl Companions) {
        if self.reraise == Some(id) {
            self.reraise = None;
            if self.tiling.carrying() == Some(id) {
                self.placer.raise(id, companions.companion(id));
            }
        }
    }

    /// Focuses `id` on the focus thread, which reports it if `report`; returns
    /// whether it went there. Without the thread, focuses it here (the report would
    /// come before anything else, so there is none).
    fn request_focus(
        &mut self,
        world: &World,
        id: WindowId,
        report: bool,
        actions: &mut Vec<Action>,
    ) -> bool {
        let Some(w) = world.window(id) else {
            return false;
        };
        // Within the app in front (or the app of the window key now, as far as it is
        // known: a focus asked for may not have come yet), WindowServer's focus
        // leaves its key window as it is; the app's own thread raises it (AX). The
        // focus is the one the pointer decides from (a popup's is its window's), so
        // that what was asked for is told apart from it the same way.
        let focused = world.focused_toplevel();
        let key_app = self
            .hover
            .focused(focused)
            .and_then(|f| world.window(f))
            .map(|k| k.pid);
        if world.frontmost() == Some(w.pid) || key_app == Some(w.pid) {
            self.raise_in_app.push((w.pid, id));
        }
        self.hover.focusing(id, focused);
        self.tiling.focus_asked(id);
        if self
            .focuser
            .as_ref()
            .is_some_and(|f| f.0.send((w.pid, id, report)).is_ok())
        {
            return true;
        }
        if let Err(reason) = process::focus_window(w.pid.0, id.0) {
            self.tiling.focus_failed(id);
            self.hover.failed(id);
            actions.push(Action::FocusFailed { id, reason });
        }
        false
    }

    /// Gives every window in scope the sublevel of its layer ([`Layer::sublevel`]),
    /// as the bridge can: tiles go below the floating windows, which so stay in front
    /// of them whatever raises them, and pinned windows above. A tile a move drag
    /// carries goes with the floating windows, as Hyprland floats the tile it drags.
    /// Only the windows whose sublevel changes are sent, each with its companion. A
    /// window away from its workspace (minimized, its app hidden, on another Space)
    /// keeps its sublevel, so that it comes back behind the floating windows; one
    /// gone or out of scope is given 0 back. Not when stopping: closing the bridge's
    /// connection gives every window 0 back.
    fn layer_windows(&mut self, world: &World, companions: &impl Companions) {
        if self.stopping.is_some() || !self.placer.layers() {
            return;
        }
        let Tiler { tiling, placer, .. } = self;
        let carried = tiling.carrying();
        let want = |id: WindowId| {
            let Some(w) = world.window(id) else {
                return Want::Release;
            };
            if tiling.workspace_of(id).is_none() {
                return if tiling.is_away(id) && tiling.in_scope(world, w.pid) {
                    Want::Keep
                } else {
                    Want::Release
                };
            }
            let layer = layer(tiling, id);
            let layer = if carried == Some(id) {
                layer.max(Layer::Floating)
            } else {
                layer
            };
            Want::Layer(layer.sublevel())
        };
        let ids = world
            .windows()
            .map(|w| w.id)
            .filter(|&id| tiling.workspace_of(id).is_some());
        placer.layer(ids, want, companions);
    }

    /// Has every window in scope rest at the alpha of its focus, as the bridge can
    /// ([`Placer::rest`]): the focused window at `decoration.active_opacity`, the
    /// others at `decoration.inactive_opacity`, as Hyprland has them. The focus is
    /// that of the toplevel, so that a popup open leaves its window as it is. Only
    /// the windows whose alpha changes are sent. A window away from its workspace
    /// (minimized, its app hidden, on another Space) keeps its alpha, so that it
    /// comes back at it, as it keeps its sublevel; one gone, out of scope or no
    /// longer tiled or floating is given 1 back. Not when stopping: closing the
    /// bridge's connection gives every window 1 back.
    fn rest_windows(&mut self, world: &World) {
        if self.stopping.is_some() || !self.placer.rests() {
            return;
        }
        let Tiler {
            tiling,
            placer,
            opacity,
            ..
        } = self;
        let focused = world.focused_toplevel();
        let want = |id: WindowId| {
            let Some(w) = world.window(id) else {
                return Rest::Release;
            };
            // Away, a window is not tiled or floating either: asked first.
            if tiling.workspace_of(id).is_none() {
                return if tiling.is_away(id) && tiling.in_scope(world, w.pid) {
                    Rest::Keep
                } else {
                    Rest::Release
                };
            }
            if !tiling.in_scope(world, w.pid)
                || !matches!(world.manage(id), Some(Manage::Tile | Manage::Float(_)))
            {
                return Rest::Release;
            }
            Rest::At(if focused == Some(id) {
                opacity.active
            } else {
                opacity.inactive
            })
        };
        let ids = world
            .windows()
            .map(|w| w.id)
            .filter(|&id| tiling.workspace_of(id).is_some());
        placer.rest(ids, want);
    }

    /// Has every window in scope go without its shadow when `decoration.shadow.enabled`
    /// is false or a rule says (`no_shadow` of a window rule matching it now, else of
    /// a workspace rule matching its workspace), as the bridge can
    /// ([`Placer::shade`]). The focus the rules match is that of the toplevel, as for
    /// the opacity. Only changes are sent. A window away from its workspace keeps
    /// what it has, as it keeps its alpha; one gone, out of scope or no longer tiled
    /// or floating is given its shadow back. Not when stopping: closing the bridge's
    /// connection gives every window its shadow back.
    fn shade_windows(&mut self, world: &World) {
        if self.stopping.is_some() || !self.placer.shades() {
            return;
        }
        let Tiler {
            tiling,
            placer,
            shadows,
            ..
        } = self;
        let focused = world.focused_toplevel();
        let want = |id: WindowId| {
            let Some(w) = world.window(id) else {
                return Shadow::On;
            };
            if tiling.workspace_of(id).is_none() {
                return if tiling.is_away(id) && tiling.in_scope(world, w.pid) {
                    Shadow::Keep
                } else {
                    Shadow::On
                };
            }
            if !tiling.in_scope(world, w.pid)
                || !matches!(world.manage(id), Some(Manage::Tile | Manage::Float(_)))
            {
                return Shadow::On;
            }
            if !*shadows || tiling.no_shadow(world, id, focused) {
                Shadow::Off
            } else {
                Shadow::On
            }
        };
        let ids = world
            .windows()
            .map(|w| w.id)
            .filter(|&id| tiling.workspace_of(id).is_some());
        placer.shade(ids, want);
    }

    /// Ends the drag in progress, if any.
    fn end_drag(&mut self, world: &World, actions: &mut Vec<Action>) -> Option<(WindowId, Grab)> {
        self.drag_to = None;
        self.dragged_at = None;
        let (id, grab) = self.tiling.end_drag(world)?;
        actions.push(Action::DragEnded(id, grab));
        Some((id, grab))
    }

    /// The pointer while the left button is held for someone else's drag.
    fn press(&self) -> Option<Point> {
        if self.left_ours.load(Ordering::Acquire) {
            return None;
        }
        input::left_button_press().map(|p| Point { x: p.x, y: p.y })
    }

    /// Pids of the running apps in scope: the only ones whose windows are placed.
    /// With `own` (borders or stand-ins), this process too: the bridge shows those
    /// along with their windows.
    fn pids(&self, world: &World, own: bool) -> Vec<i32> {
        let mut pids: Vec<i32> = world
            .apps()
            .filter(|a| self.tiling.scope().contains(&a.info))
            .map(|a| a.info.pid.0)
            .collect();
        if own {
            pids.push(std::process::id() as i32);
        }
        pids.sort_unstable();
        pids
    }
}

/// How the placer follows the drags after a batch ([`Follow`]): `dragging` and
/// `carrying` are the drag in progress, `released` the one the batch ended. A
/// resize drag is only shown until it ends; then the windows go there at once. A
/// move shows the window it carries, and the window it lets go of goes to its target
/// from where it is shown, also when a drag began in the same batch (the second
/// value).
fn follow(
    dragging: Option<(WindowId, Grab)>,
    carrying: Option<WindowId>,
    released: Option<(WindowId, Grab)>,
) -> (Follow, Option<WindowId>) {
    let follow = match (dragging, carrying) {
        (_, Some(id)) => Follow::Move(id),
        (Some((_, Grab::Resize)), _) => Follow::Drag,
        (Some((_, Grab::Move)), None) => Follow::No,
        (None, _) => match released {
            Some((_, Grab::Resize)) => Follow::Release,
            _ => Follow::No,
        },
    };
    let dropped = released.and_then(|(id, grab)| (grab == Grab::Move).then_some(id));
    (follow, dropped)
}

/// Where `id`, a window in scope, belongs in front to back order.
fn layer(tiling: &Tiling, id: WindowId) -> Layer {
    match (tiling.is_tiled(id), tiling.in_special(id)) {
        (true, false) => Layer::Tile,
        (true, true) => Layer::SpecialTile,
        _ if tiling.is_pinned(id) => Layer::Pinned,
        (false, false) => Layer::Floating,
        (false, true) => Layer::SpecialFloating,
    }
}

/// Focuses windows off the core thread: activating an app that is not frontmost
/// takes tens of milliseconds (`process::focus_window`; 30 ms for the fixture, 1 to
/// 5 ms once it is frontmost), in which the core would show no frame. Only the last
/// of the requests waiting is carried out. Failures come back through the inbox,
/// and so does the focus of a request to report it. A request carries the pid and
/// the window, and whether to report.
type FocusRequest = (Pid, WindowId, bool);

struct Focuser(mpsc::Sender<FocusRequest>);

impl Focuser {
    fn spawn(inbox: Arc<Inbox>) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel::<FocusRequest>();
        thread::Builder::new()
            .name("meguri-focus".into())
            .spawn(move || {
                set_current_qos(Qos::UserInteractive);
                while let Ok(mut next) = rx.recv() {
                    while let Ok(later) = rx.try_recv() {
                        next = later;
                    }
                    let (pid, id, report) = next;
                    match process::focus_window(pid.0, id.0) {
                        Ok(()) if report => inbox.focused(id),
                        Ok(()) => {}
                        Err(reason) => inbox.focus_failed(id, reason),
                    }
                }
            })?;
        Ok(Self(tx))
    }
}

/// Pacing of one kind of WindowServer call after failures. The first failure of a
/// streak and the recovery are logged; the attempts in between are not.
#[derive(Debug, Default)]
struct Backoff {
    failures: u32,
    until: Option<Instant>,
}

impl Backoff {
    fn ready(&self, now: Instant) -> bool {
        self.until.is_none_or(|until| now >= until)
    }

    /// How long until an owed retry may run.
    fn wait(&self, now: Instant) -> Duration {
        self.until
            .map_or(RETRY_BASE, |until| until.saturating_duration_since(now))
    }

    fn fail(&mut self, now: Instant, what: fmt::Arguments<'_>) {
        if self.failures == 0 {
            eprintln!("meguriwm: {what}; retrying");
        }
        self.failures = self.failures.saturating_add(1);
        let delay = RETRY_BASE.saturating_mul(1 << (self.failures - 1).min(8));
        self.until = Some(now + delay.min(RETRY_MAX));
    }

    fn succeed(&mut self, what: &str) {
        if self.failures > 0 {
            eprintln!(
                "meguriwm: {what} recovered after {} failed attempts",
                self.failures
            );
        }
        *self = Self::default();
    }
}

/// The windows WindowServer sends per-window notifications for.
#[derive(Debug, Default)]
struct Subscription {
    /// The last request failed; it is sent again once `backoff` allows.
    failed: bool,
    backoff: Backoff,
    limit_warned: bool,
}

struct Core {
    cid: ConnectionId,
    world: World,
    apps: HashMap<Pid, AppHandle>,
    next_generation: u64,
    inbox: Option<Arc<Inbox>>,
    /// The inputs of the batch being drained; kept to swap with the inbox's queue.
    inputs: Vec<Stamped>,
    retry: Option<Timer>,
    listing: Backoff,
    query: Backoff,
    subscription: Subscription,
    spaces_warned: bool,
    tiler: Option<Tiler>,
    borders: Option<Borders>,
    covers: Option<Covers>,
    /// Runs while windows animate or borders fade.
    clock: Option<Clock>,
    /// Display changes held back while the set of displays settles.
    settling: Settling,
    output: Box<dyn Output>,
}

/// How long the set of displays has to stay the same before a change of it is
/// taken in. Unplugging a display, macOS shows a stand-in display for about 1.6
/// seconds, almost 2 seconds after.
const SETTLE: Duration = Duration::from_secs(3);

/// Display lists held back while the set of displays (their UUIDs) changes, so
/// workspaces never go to a display only there for a moment. A list with the same
/// set as the world's goes in at once (another Space, another arrangement), unless
/// a change began ([`Settling::begin`]): then everything waits until the displays
/// stay the same for [`SETTLE`].
#[derive(Default)]
struct Settling {
    /// When the wait ends, and the displays to take in then (`None` while none
    /// came since the change began).
    held: Option<(Instant, Option<Vec<meguri_core::Display>>)>,
    /// Whether the first displays have gone in. Not whether any are there: after
    /// every display went away, the next ones wait as any change does.
    seen: bool,
}

impl Settling {
    /// A display is about to change: holds everything for [`SETTLE`] from now.
    /// Returns whether nothing was held before.
    fn begin(&mut self, now: Instant) -> bool {
        let fresh = self.held.is_none();
        let displays = self.held.take().and_then(|(_, d)| d);
        self.held = Some((now + SETTLE, displays));
        fresh
    }

    /// Takes in the displays now: returns them if they go in at once.
    fn offer(
        &mut self,
        now: Instant,
        current: &[meguri_core::Display],
        displays: Vec<meguri_core::Display>,
    ) -> Option<Vec<meguri_core::Display>> {
        let set = |ds: &[meguri_core::Display]| {
            let mut set: Vec<_> = ds.iter().map(|d| d.monitor).collect();
            set.sort_unstable();
            set
        };
        let now_set = set(&displays);
        // The first displays seen go in at once.
        if !self.seen || (self.held.is_none() && set(current) == now_set) {
            self.seen = true;
            self.held = None;
            return Some(displays);
        }
        let due = match &self.held {
            Some((due, held)) if set(held.as_deref().unwrap_or(current)) == now_set => *due,
            _ => now + SETTLE,
        };
        self.held = Some((due, Some(displays)));
        None
    }

    /// Once the displays have stayed the same long enough: `Some` with the ones
    /// held, if any came.
    fn due(&mut self, now: Instant) -> Option<Option<Vec<meguri_core::Display>>> {
        if self.held.as_ref().is_some_and(|(due, _)| *due <= now) {
            return self.held.take().map(|(_, d)| d);
        }
        None
    }

    fn deadline(&self) -> Option<Instant> {
        self.held.as_ref().map(|(due, _)| *due)
    }
}

/// Starts the core thread and returns its inbox. Without a tiler the core only
/// observes.
pub fn spawn(
    cid: ConnectionId,
    tiler: Option<Tiler>,
    output: Box<dyn Output>,
) -> std::io::Result<Arc<Inbox>> {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("meguri-core".into())
        .spawn(move || run(cid, tiler, output, ready_tx))?;
    ready_rx
        .recv()
        .map_err(|_| std::io::Error::other("core thread exited during setup"))
}

fn run(
    cid: ConnectionId,
    tiler: Option<Tiler>,
    output: Box<dyn Output>,
    ready: mpsc::SyncSender<Arc<Inbox>>,
) {
    // PoC 4: utility QoS misses frames under load; default or higher does not.
    set_current_qos(Qos::UserInteractive);
    let core = Box::into_raw(Box::new(Core {
        cid,
        world: World::new(),
        apps: HashMap::new(),
        next_generation: 0,
        inbox: None,
        inputs: Vec::new(),
        retry: None,
        listing: Backoff::default(),
        query: Backoff::default(),
        subscription: Subscription::default(),
        spaces_warned: false,
        tiler,
        settling: Settling::default(),
        borders: None,
        covers: None,
        clock: None,
        output,
    }));
    // SAFETY: the core lives for the rest of the process; it is never freed.
    let Some(waker) = (unsafe { Waker::install(core.cast(), perform) }) else {
        return;
    };
    // SAFETY: as above.
    let retry = unsafe { Timer::install(core.cast(), fire) };
    if retry.is_none() {
        eprintln!(
            "meguriwm: could not create the retry timer; failed calls wait for the next event"
        );
    }
    let inbox = Arc::new(Inbox(Mailbox::new(waker)));
    // SAFETY: no callback can run before the run loop does.
    unsafe {
        (*core).inbox = Some(inbox.clone());
        (*core).retry = retry;
        if let Some(tiler) = &mut (*core).tiler {
            if let Err(e) = tiler.placer.start(inbox.clone()) {
                eprintln!("meguriwm: could not start the Dock bridge thread: {e}");
            }
            match Focuser::spawn(inbox.clone()) {
                Ok(focuser) => tiler.focuser = Some(focuser),
                Err(e) => eprintln!(
                    "meguriwm: could not start the focus thread ({e}); windows are focused on the core thread"
                ),
            }
            if tiler.placer.animates() {
                match tiler.screen.take() {
                    Some(screen) => {
                        (*core).clock = Some(objc2::rc::autoreleasepool(|_| {
                            Clock::install(&screen, core.cast(), tick)
                        }));
                    }
                    None => {
                        eprintln!(
                            "meguriwm: no screen to take frames from; windows are placed without animations"
                        );
                        tiler.placer.stop_animating();
                    }
                }
            }
            // The placer makes stand-ins for drags whenever it shows them by
            // transforms, with or without motions.
            if tiler.placer.animates() {
                if overlay::capture_allowed() {
                    match Covers::spawn(inbox.clone()) {
                        Ok(covers) => {
                            tiler.placer.enable_covers();
                            (*core).covers = Some(covers);
                        }
                        Err(e) => eprintln!("meguriwm: no stand-ins: {e}"),
                    }
                } else {
                    eprintln!(
                        "meguriwm: no Screen Recording access; a window resized with the mouse may show at the wrong size for a frame when let go"
                    );
                }
            }
            if let Some(style) = tiler.border {
                match Borders::spawn(style, inbox.clone()) {
                    Ok(mut borders) => {
                        // Without frames, colours change at once.
                        if (*core).clock.is_none() {
                            borders.stop_fading();
                        }
                        (*core).borders = Some(borders);
                    }
                    Err(e) => eprintln!("meguriwm: no borders: {e}"),
                }
            }
        }
    }
    if ready.send(inbox).is_ok() {
        CFRunLoop::run();
    }
}

impl Core {
    fn drain(&mut self) {
        let Some(inbox) = self.inbox.clone() else {
            return;
        };
        let mut inputs = std::mem::take(&mut self.inputs);
        inbox.0.take_into(&mut inputs);
        if inputs.is_empty() && !self.has_pending_work() {
            self.inputs = inputs;
            // A timer that fired a little early still leaves its work owed.
            self.arm_retry(Instant::now());
            return;
        }
        let begin = Instant::now();
        let queue_delay = inputs
            .iter()
            .map(|s| s.at)
            .min()
            .map_or(Duration::ZERO, |at| begin.saturating_duration_since(at));
        let count = inputs.len();
        // The pointer moving alone (up to 1000 times a second) only decides what
        // to focus.
        if inputs
            .iter()
            .all(|s| matches!(s.input, Input::Pointer { .. }))
            && !self.has_pending_work()
        {
            let moves: Vec<_> = inputs
                .drain(..)
                .filter_map(|s| match s.input {
                    Input::Pointer { at, under } => Some((s.at, at, under)),
                    _ => None,
                })
                .collect();
            self.inputs = inputs;
            let mut actions = Vec::new();
            let live = self.live();
            if let Some(tiler) = self.tiler.as_mut()
                && live
            {
                tiler.follow_mouse(&self.world, &moves, &mut actions);
                tiler.observe_focus(&self.world);
            }
            self.raise_in_apps();
            if !actions.is_empty() {
                let stats = BatchStats {
                    inputs: count,
                    stale: 0,
                    queue_delay,
                    listing: None,
                    query: None,
                    layout: None,
                    processing: begin.elapsed(),
                };
                self.output.batch(&self.world, &[], &actions, &stats);
            }
            self.arm_retry(Instant::now());
            return;
        }
        let mut stale = 0;
        let mut changes = Vec::new();
        let mut commands = Vec::new();
        let mut drags = Vec::new();
        let mut moves = Vec::new();
        let mut actions = Vec::new();
        let mut restack = Vec::new();
        let mut quit = None;
        let mut queries = Vec::new();
        for Stamped {
            source,
            input,
            at: stamp,
        } in inputs.drain(..)
        {
            if !self.is_current(source) {
                stale += 1;
                continue;
            }
            match input {
                Input::Event(event) => {
                    self.route(&event, &inbox);
                    // A window raised, shown again or moved to another Space needs its
                    // border put back above it; the world only re-reads it.
                    if let Event::Server {
                        notice:
                            ServerNotice::Reordered
                            | ServerNotice::OrderedIn
                            | ServerNotice::AddedToSpace,
                        id,
                    } = event
                    {
                        restack.push(id);
                    }
                    match event {
                        Event::DisplaysChanged(displays) => {
                            let held = self.settling.held.is_some();
                            match self.settling.offer(begin, self.world.displays(), displays) {
                                Some(displays) => changes
                                    .extend(self.world.apply(Event::DisplaysChanged(displays))),
                                None if !held => actions.push(Action::DisplaysSettling),
                                None => {}
                            }
                        }
                        event => changes.extend(self.world.apply(event)),
                    }
                }
                Input::Command { command, subject } => commands.push((command, subject)),
                Input::DisplaysChanging => {
                    if self.settling.begin(begin) {
                        actions.push(Action::DisplaysSettling);
                    }
                }
                Input::Drag(drag) => drags.push(drag),
                Input::Pointer { at, under } => moves.push((stamp, at, under)),
                Input::Resized { id, frame } => {
                    if let Some(tiler) = &mut self.tiler
                        && let Some(slow) = tiler.placer.resized(id, frame, Instant::now())
                    {
                        actions.push(Action::Placed(slow));
                    }
                }
                Input::Bridge(reply) => {
                    if let Some(tiler) = self.tiler.as_mut() {
                        let mut placed = Vec::new();
                        tiler
                            .placer
                            .reply(reply, &self.apps, Instant::now(), &mut placed);
                        actions.extend(placed.into_iter().map(Action::Placed));
                        actions.extend(tiler.placer.take_slow().map(Action::Placed));
                    }
                }
                Input::Border(border::Reply::Settled { id }) => {
                    if let Some(tiler) = self.tiler.as_mut() {
                        tiler.placer.companion_settled(id);
                    }
                }
                Input::Border(reply) => {
                    if let Some(borders) = &mut self.borders {
                        borders.answer(reply);
                    }
                }
                Input::Cover(reply) => {
                    if let Some(tiler) = self.tiler.as_mut() {
                        match reply {
                            cover::Reply::Made {
                                id,
                                ask,
                                stand_in,
                                checks,
                            } => {
                                tiler.placer.cover_made(id, ask, stand_in, checks);
                            }
                            cover::Reply::Failed { id, ask } => {
                                if let Some(covers) = &mut self.covers {
                                    covers.failed();
                                }
                                tiler.placer.cover_failed(id, ask);
                            }
                            cover::Reply::Checked { id, ask, paint } => {
                                tiler.placer.cover_checked(id, ask, paint);
                            }
                        }
                    }
                }
                Input::FocusFailed { id, reason } => {
                    if let Some(tiler) = self.tiler.as_mut() {
                        tiler.tiling.focus_failed(id);
                        tiler.hover.failed(id);
                        if tiler.reraise == Some(id) {
                            tiler.reraise = None;
                        }
                    }
                    actions.push(Action::FocusFailed { id, reason });
                }
                Input::Focused { id } => {
                    if let Some(tiler) = self.tiler.as_mut() {
                        tiler.focused(id, &self.borders);
                    }
                }
                Input::Quit { code } => {
                    quit.get_or_insert(code);
                }
                Input::Configure(settings) => self.configure(*settings),
                Input::Query(reply) => queries.push(reply),
            }
        }
        self.inputs = inputs;
        if let Some(displays) = self.settling.due(begin) {
            if let Some(displays) = displays {
                changes.extend(self.world.apply(Event::DisplaysChanged(displays)));
            }
            actions.push(Action::DisplaysSettled);
            // What macOS moved meanwhile is laid out again.
            if let Some(tiler) = &mut self.tiler {
                tiler.reconfigured = true;
            }
        }
        if let Some(tiler) = &mut self.tiler {
            tiler.displays_seen(self.world.displays().len());
        }
        let listing = self.list(begin, &mut changes);
        let reads = if self.query.ready(begin) {
            self.world.take_reads()
        } else {
            Reads::default()
        };
        // Subscribe before reading, so that a change right after the read of a
        // tracked window still notifies.
        self.subscribe(begin);
        let mark = changes.len();
        let mut query = self.read_server(reads, begin, &mut changes);
        self.subscribe(begin);
        // Windows the read added were not subscribed while they were read; read them
        // once more now that they are, so a change in between is not missed. This
        // costs a query only when windows appear, where subscribing to every
        // candidate before the read would cost a request for each menu or tooltip.
        let added: Vec<WindowId> = changes[mark..]
            .iter()
            .filter_map(|c| match c {
                Change::WindowAdded(id) => Some(*id),
                _ => None,
            })
            .collect();
        if !added.is_empty() && self.query.ready(begin) {
            let again = Reads {
                ids: added,
                titles: false,
            };
            let second = self.read_server(again, begin, &mut changes);
            query = query.map(|q| q.and(second)).or(second);
        }
        let layout = self.tile(&changes, commands, drags, &mut actions);
        if layout.is_some()
            && let Some(start) = self.tiler.as_mut().and_then(|t| t.on_start.take())
        {
            start();
        }
        if layout.is_some()
            && quit.is_none()
            && let Some(tiler) = self.tiler.as_mut()
            && let Some(saver) = tiler.saver.as_mut()
        {
            saver.update(&tiler.tiling, &self.world);
        }
        let live = self.live();
        if let Some(tiler) = self.tiler.as_mut()
            && live
        {
            tiler.follow_mouse(&self.world, &moves, &mut actions);
        }
        self.raise_in_apps();
        let now = Instant::now();
        self.rest_windows();
        if let Some(tiler) = self.tiler.as_mut()
            && (std::mem::take(&mut tiler.show_drag)
                || tiler.placer.frame_due(now)
                || tiler
                    .placer
                    .held_resized(|id| self.world.window(id).map(|w| w.frame)))
        {
            self.show_frame(now);
        }
        self.flush_covers(now);
        self.layer_windows();
        self.shade_windows();
        self.update_borders(&restack, now);
        self.keep_floats_in_front(&restack, &changes, &actions);
        self.sync_clock();
        if let Some(tiler) = &self.tiler {
            let active = self.world.is_synced()
                && self
                    .world
                    .frontmost()
                    .is_some_and(|pid| tiler.tiling.in_scope(&self.world, pid));
            tiler.keys_active.store(active, Ordering::Relaxed);
        }
        self.arm_retry(Instant::now());
        let stats = BatchStats {
            inputs: count,
            stale,
            queue_delay,
            listing,
            query,
            layout,
            processing: begin.elapsed(),
        };
        // After the pointer had its say on the focus.
        if let Some(tiler) = self.tiler.as_mut() {
            tiler.observe_focus(&self.world);
        }
        if !queries.is_empty() {
            let snapshot = Arc::new(match &self.tiler {
                Some(tiler) => Snapshot::new(&self.world, &tiler.tiling, &tiler.history),
                None => Snapshot::displays(&self.world),
            });
            for reply in queries {
                let _ = reply.send(snapshot.clone());
            }
        }
        if let Some(code) = quit {
            self.quit(code, &mut actions);
        }
        self.output.batch(&self.world, &changes, &actions, &stats);
        if let Some(code) = quit {
            self.exit(code);
        }
    }

    /// Takes the settings of a config loaded again. The border width stays as it
    /// started, and animations cannot start without frames from the start (they
    /// need a restart): gaps, border colours and fades, and the animations' timing
    /// change at once, and so does turning them off.
    fn configure(&mut self, settings: config::Settings) {
        let Some(tiler) = &mut self.tiler else {
            return;
        };
        tiler.tiling.set_gaps(settings.gaps, settings.rules);
        tiler.tiling.set_special(settings.special);
        tiler.tiling.set_window_rules(settings.window_rules);
        tiler.set_follow(settings.follow);
        tiler.set_monitors(settings.monitors);
        tiler.tiling.set_bindings(settings.bindings);
        tiler.set_switching(settings.workspaces);
        tiler.set_opacity(settings.opacity);
        tiler.placer.set_switch_fade(settings.switch_fade);
        tiler.set_shadows(settings.shadows);
        tiler.reconfigured = true;
        // Turned off, windows move as without animations, though frames still come.
        tiler
            .placer
            .set_animation(settings.animation.unwrap_or(meguri_core::Animation {
                duration: Duration::ZERO,
                ..meguri_core::Animation::default()
            }));
        if let (Some(borders), Some(style)) = (&mut self.borders, settings.border) {
            let fade = if self.clock.is_some() {
                style.fade
            } else {
                meguri_core::Animation {
                    duration: Duration::ZERO,
                    ..style.fade
                }
            };
            borders.set_colors(style.active, style.inactive, fade);
        }
    }

    /// Works out where the parked windows go when stopping. Nothing is placed from
    /// now on.
    fn quit(&mut self, code: i32, actions: &mut Vec<Action>) {
        let Some(tiler) = &mut self.tiler else {
            return;
        };
        let targets = if self.world.is_synced() {
            if let Some(saver) = tiler.saver.as_mut() {
                saver.finish(&tiler.tiling, &self.world);
            }
            tiler.tiling.unparked(&self.world)
        } else {
            Vec::new()
        };
        actions.push(Action::Unparked(targets.len()));
        tiler.stopping = Some((targets, code));
    }

    /// Ends the process, through the bridge thread when windows go back: it moves
    /// them and exits once that is done.
    fn exit(&mut self, code: i32) -> ! {
        if let Some(tiler) = &mut self.tiler
            && let Some((targets, code)) = tiler.stopping.take()
            && tiler.placer.quit(&targets, code)
        {
            // The bridge thread exits the process; wait for it here.
            loop {
                thread::park();
            }
        }
        crate::run::exit(code)
    }

    /// Runs the commands and drags, then lays out and places windows when something
    /// could have changed the layout or a placement is due. Waits for the initial
    /// sync, so the first layout sees every window; commands from before it wait
    /// too (drags from before it are dropped).
    fn tile(
        &mut self,
        changes: &[Change],
        mut commands: Vec<(Command, Option<WindowId>)>,
        mut drags: Vec<Drag>,
        actions: &mut Vec<Action>,
    ) -> Option<Duration> {
        let cid = self.cid;
        let tiler = self.tiler.as_mut()?;
        if !self.world.is_synced() {
            tiler.early.append(&mut commands);
            return None;
        }
        // Nor while the displays settle: what is on them is about to change. The
        // drags wait too, so a button let go meanwhile still ends its drag; of the
        // moves in a row, only the last.
        if self.settling.held.is_some() {
            tiler.early.append(&mut commands);
            for drag in drags {
                match (tiler.early_drags.last_mut(), drag) {
                    (Some(last @ Drag::Move(_)), Drag::Move(_)) => *last = drag,
                    _ => tiler.early_drags.push(drag),
                }
            }
            return None;
        }
        if !tiler.early.is_empty() {
            commands.splice(0..0, tiler.early.drain(..));
        }
        if !tiler.early_drags.is_empty() {
            drags.splice(0..0, tiler.early_drags.drain(..));
        }
        let begin = Instant::now();
        let due = tiler.placer.due(begin);
        let mut relayout =
            std::mem::take(&mut tiler.reconfigured) || changes.iter().any(Change::lays_out);
        // Pointer moves alone wait for the drag's pace: a mouse reports up to 1000
        // times a second, and the layout follows at most once a display frame.
        let moves = commands.is_empty() && drags.iter().all(|d| matches!(d, Drag::Move(_)));
        if moves && let Some(&Drag::Move(at)) = drags.last() {
            tiler.drag_to = Some(at);
        }
        let drag_due = tiler.drag_wake(begin).is_some_and(|at| at <= begin);
        if moves && !relayout && !due && !drag_due {
            return None;
        }
        if !commands.is_empty() || !drags.is_empty() {
            // Commands act on the layout the user sees, so bring it up to date first.
            tiler.tiling.update(&self.world);
            relayout = false;
        }
        let mut stale = false;
        let mut released = None;
        let mut commanded_focus = false;
        for (command, subject) in commands {
            // A command acts on what the ones before it in this batch left: a window a
            // switch just parked takes none.
            if stale {
                tiler.tiling.update(&self.world);
                stale = false;
            }
            // Floating or tiling a window ends its drag first, as in Hyprland.
            if matches!(command, Command::Float(_))
                && let Some(ended) = tiler.end_drag(&self.world, actions)
            {
                released = Some(ended);
                tiler.tiling.update(&self.world);
            }
            let effect = tiler.tiling.command(&self.world, command, subject);
            actions.push(Action::Command {
                command,
                subject,
                effect,
            });
            let to_focus = match effect {
                Effect::Relayout | Effect::Switched(None) => {
                    relayout = true;
                    stale = true;
                    None
                }
                Effect::Switched(Some(id)) => {
                    relayout = true;
                    stale = true;
                    Some(id)
                }
                Effect::Focus(id) => Some(id),
                Effect::None => None,
            };
            if let Some(id) = to_focus {
                tiler.focus(&self.world, id, actions);
                commanded_focus = true;
            }
        }
        for &drag in &drags {
            if stale {
                tiler.tiling.update(&self.world);
                stale = false;
            }
            match drag {
                Drag::Press(grab, at) => {
                    if let Some(ended) = tiler.end_drag(&self.world, actions) {
                        released = Some(ended);
                        tiler.tiling.update(&self.world);
                    }
                    let own = std::process::id() as i32;
                    let began = skylight::window_at(cid, CGPoint::new(at.x, at.y), own)
                        .map(WindowId)
                        .filter(|&id| tiler.tiling.begin_drag(&self.world, grab, id, at));
                    actions.push(Action::DragBegan(grab, began));
                }
                Drag::Move(at) => tiler.drag_to = Some(at),
                Drag::Release(at) => {
                    if tiler.tiling.dragging().is_some() {
                        tiler.drag_to = Some(at);
                        if tiler.follow_drag(
                            &self.world,
                            Instant::now(),
                            true,
                            &self.borders,
                            actions,
                        ) {
                            relayout = true;
                            stale = true;
                        }
                    }
                    if let Some(ended) = tiler.end_drag(&self.world, actions) {
                        released = Some(ended);
                        // A window let go of joins its tree or workspace there.
                        if ended.1 == Grab::Move {
                            relayout = true;
                            stale = true;
                        }
                    }
                }
            }
        }
        if tiler.follow_drag(&self.world, Instant::now(), false, &self.borders, actions) {
            relayout = true;
        }
        // The bridge shows the borders and stand-ins too.
        let pids = tiler.pids(&self.world, self.borders.is_some() || self.covers.is_some());
        if relayout {
            tiler.tiling.update(&self.world);
        }
        // The focus the rules want: back from a window opened quietly, or to one
        // opened behind in a workspace switched to. Not over a focus a command of
        // this batch gave.
        if let Some(id) = tiler.tiling.take_focus()
            && !commanded_focus
        {
            tiler.focus(&self.world, id, actions);
        }
        let switches = tiler.tiling.take_switches();
        for shift in tiler.tiling.take_shifts() {
            tiler.slide(&self.world, shift);
        }
        tiler.slide_specials(&self.world, &switches);
        // A special workspace opened comes in front of the numbered one under it
        // before its windows come back from their corner, so they show over it at
        // once (and the pinned windows over them).
        for switch in &switches {
            if let Switch::Shown(_, ws) = switch
                && ws.as_special().is_some()
            {
                let raise: Vec<_> = tiler
                    .tiling
                    .special_windows(*ws)
                    .into_iter()
                    .map(|id| (id, self.borders.companion(id)))
                    .collect();
                tiler.placer.raise_all(&raise);
            }
        }
        actions.extend(switches.into_iter().map(Action::Workspace));
        if let Some(at) = tiler.tiling.take_warp(&self.world)
            && (!tiler.warps || display::warp_pointer(CGPoint::new(at.x, at.y)))
        {
            actions.push(Action::Warped(at));
        }
        let (follow, dropped) = follow(tiler.tiling.dragging(), tiler.tiling.carrying(), released);
        let targets = tiler.tiling.targets();
        let mut placed = Vec::new();
        let press = tiler.press();
        tiler.placer.apply(
            &self.world,
            targets,
            &pids,
            &self.apps,
            &self.borders,
            Instant::now(),
            follow,
            dropped,
            press,
            &mut placed,
        );
        actions.extend(placed.into_iter().map(Action::Placed));
        // Show a drag's step now rather than at the next display frame.
        tiler.show_drag = matches!(follow, Follow::Drag | Follow::Move(_));
        Some(begin.elapsed())
    }

    /// When a waiting drag position is due, once the world is synced.
    fn drag_wake(&self, now: Instant) -> Option<Instant> {
        self.tiler
            .as_ref()
            .filter(|_| self.live())
            .and_then(|t| t.drag_wake(now))
    }

    fn placement_due(&self, now: Instant) -> bool {
        self.live() && self.tiler.as_ref().is_some_and(|t| t.placer.due(now))
    }

    /// Whether the world is synced and its displays settled: only then is anything
    /// laid out, placed or focused.
    fn live(&self) -> bool {
        self.world.is_synced() && self.settling.held.is_none()
    }

    fn has_pending_work(&self) -> bool {
        let now = Instant::now();
        self.settling.deadline().is_some_and(|at| at <= now)
            || self.world.wants_listing()
            || self.world.has_pending_reads()
            || self.subscription.failed
            || self.placement_due(now)
            || self.drag_wake(now).is_some_and(|at| at <= now)
            || self.tiler.as_ref().is_some_and(|t| t.placer.frame_due(now))
            || self
                .borders
                .as_ref()
                .and_then(Borders::tick_deadline)
                .is_some_and(|at| at <= now)
    }

    /// A display frame: shows the moving windows where they are at `at`, when the
    /// display shows the frame.
    fn frame(&mut self, at: Instant) {
        self.show_frame(at);
        self.flush_covers(Instant::now());
        if let Some(borders) = &mut self.borders {
            borders.tick(at);
        }
        self.sync_clock();
        self.arm_retry(Instant::now());
    }

    fn show_frame(&mut self, at: Instant) {
        let Some(tiler) = &mut self.tiler else {
            return;
        };
        let press = tiler.press();
        let world = &self.world;
        let frame = |id| world.window(id).map(|w: &meguri_core::Window| w.frame);
        tiler.placer.frame(at, press, frame, &mut self.borders);
    }

    /// Hands the stand-in thread what the placer asked of it, and the apps the
    /// resizes that no longer wait for a stand-in.
    fn flush_covers(&mut self, now: Instant) {
        let Some(tiler) = &mut self.tiler else {
            return;
        };
        tiler.placer.resize_unblocked(&self.apps, now);
        let ops = tiler.placer.take_cover_ops();
        if let Some(covers) = &mut self.covers
            && !covers.send(ops)
        {
            self.covers = None;
            tiler.placer.disable_covers();
            tiler.placer.resize_unblocked(&self.apps, now);
        }
    }

    /// See [`update_borders`].
    fn update_borders(&mut self, restack: &[WindowId], now: Instant) {
        if let (Some(borders), Some(tiler)) = (&mut self.borders, &mut self.tiler) {
            update_borders(borders, tiler, &self.world, restack, now);
        }
    }

    /// Has the windows in scope rest at the alphas of their focus, once the world is
    /// synced ([`Tiler::rest_windows`]).
    fn rest_windows(&mut self) {
        if let Some(tiler) = self.tiler.as_mut()
            && self.world.is_synced()
        {
            tiler.rest_windows(&self.world);
        }
    }

    /// Has the windows in scope go with or without their shadow, once the world is
    /// synced ([`Tiler::shade_windows`]).
    fn shade_windows(&mut self) {
        if let Some(tiler) = self.tiler.as_mut()
            && self.world.is_synced()
        {
            tiler.shade_windows(&self.world);
        }
    }

    /// Gives the windows in scope the sublevels of their layers, once the world is
    /// synced ([`Tiler::layer_windows`]).
    fn layer_windows(&mut self) {
        if let Some(tiler) = self.tiler.as_mut()
            && self.world.is_synced()
        {
            tiler.layer_windows(&self.world, &self.borders);
        }
    }

    /// Brings the floating windows a tile came in front of to the front again, the
    /// windows of a special workspace open that one under it came in front of, and
    /// the pinned windows a floating one came in front of, as Hyprland always has
    /// them. Looked at when a tile was raised, shown again or moved to a Space (a
    /// click, a focus, its app activated), a tile's frame changed, a window came, a
    /// window was floated, tiled, pinned or unpinned, a drag ended (a tile carried was
    /// raised), or the world was first synced; while a window is pinned or a special
    /// workspace is open, also when a floating window was raised or its frame changed
    /// (one coming back with its workspace may be in front of it). That reads the
    /// windows' order from WindowServer once. Not while a drag goes on, or when
    /// stopping, and not while the windows have the sublevels of their layers
    /// (`Core::layer_windows`), which keep them in that order.
    fn keep_floats_in_front(
        &mut self,
        restack: &[WindowId],
        changes: &[Change],
        actions: &[Action],
    ) {
        let Some(tiler) = &self.tiler else {
            return;
        };
        if tiler.placer.layers() {
            return;
        }
        let tiling = &tiler.tiling;
        let world = &self.world;
        // A tile that moved or grew (a swap, a close, a drop, a resize) may now
        // overlap a floating window; not while the left button is held for an app's
        // drag, which moves it at every event.
        let dragged = tiler.press().is_some();
        // With a window pinned, a floating window may come in front of it, or it
        // behind one: when one of them was raised or moved over the other. Others
        // cannot get out of order, and are not looked at.
        let pinned: Vec<Rect> = tiling
            .pinned()
            .filter_map(|id| world.window(id).map(|w| w.frame))
            .collect();
        let near_pinned = |id: WindowId| {
            if pinned.is_empty() || tiling.is_tiled(id) || tiling.workspace_of(id).is_none() {
                return false;
            }
            let Some(frame) = world.window(id).map(|w| w.frame) else {
                return false;
            };
            if tiling.is_pinned(id) {
                world.windows().any(|o| {
                    o.id != id
                        && !tiling.is_tiled(o.id)
                        && !tiling.is_pinned(o.id)
                        && tiling.workspace_of(o.id).is_some()
                        && o.frame.intersects(&frame)
                })
            } else {
                pinned.iter().any(|p| p.intersects(&frame))
            }
        };
        // With a special workspace open on its display, any window may come in
        // front of it.
        let under_open = |id: WindowId| {
            tiling
                .workspace_of(id)
                .and_then(|ws| tiling.monitor_of(ws))
                .is_some_and(|m| tiling.open_special(m).is_some())
        };
        let below = |id: WindowId| tiling.is_tiled(id) || near_pinned(id) || under_open(id);
        let looked_at = restack.iter().any(|&id| below(id))
            || changes.iter().any(|c| match c {
                Change::WindowAdded(_) | Change::Synced => true,
                Change::WindowFrame(id) => below(*id) && !dragged,
                _ => false,
            })
            || actions.iter().any(|a| {
                matches!(
                    a,
                    Action::Command {
                        command: Command::Float(_) | Command::Pin(_),
                        effect: Effect::Relayout,
                        ..
                    } | Action::DragEnded(..)
                )
            });
        if !looked_at
            || !world.is_synced()
            || tiling.dragging().is_some()
            || tiler.stopping.is_some()
        {
            return;
        }
        let in_scope = |id: WindowId| {
            let w = world.window(id)?;
            tiling.workspace_of(id)?;
            if !w.on_screen
                || w.minimized()
                || tiling.is_parked(id)
                || hidden(w.frame, world.displays())
            {
                return None;
            }
            Some(Stacked {
                id,
                frame: w.frame,
                layer: layer(tiling, id),
                level: w.level,
            })
        };
        // Only a floating window needs a tile to be raised over it.
        if !world
            .windows()
            .any(|w| in_scope(w.id).is_some_and(|s| s.layer != Layer::Tile))
        {
            return;
        }
        let mut spaces: Vec<u64> = world
            .displays()
            .iter()
            .filter_map(|d| d.current_space.map(|s| s.0))
            .collect();
        spaces.sort_unstable();
        spaces.dedup();
        let Some(ids) = skylight::list_windows(self.cid, &spaces) else {
            return;
        };
        let order: Vec<Stacked> = ids
            .into_iter()
            .filter_map(|id| in_scope(WindowId(id)))
            .collect();
        let raise: Vec<_> = floats_to_raise(&order)
            .into_iter()
            .map(|id| (id, self.borders.companion(id)))
            .collect();
        if let Some(tiler) = self.tiler.as_mut() {
            tiler.placer.raise_all(&raise);
        }
    }

    /// Hands the app threads the windows to raise for a focus within their app
    /// ([`Tiler::request_focus`]).
    fn raise_in_apps(&mut self) {
        let Some(tiler) = &mut self.tiler else {
            return;
        };
        for (pid, id) in tiler.raise_in_app.drain(..) {
            if let Some(handle) = self.apps.get(&pid) {
                handle.raise(id);
            }
        }
    }

    /// Runs the frame clock exactly while frames are owed.
    fn sync_clock(&self) {
        if let (Some(clock), Some(tiler)) = (&self.clock, &self.tiler) {
            clock.run(
                tiler.placer.animating() || self.borders.as_ref().is_some_and(Borders::fading),
            );
        }
    }

    /// Schedules the next attempt at work a batch left owed.
    fn arm_retry(&self, now: Instant) {
        let Some(retry) = &self.retry else {
            return;
        };
        let owed = [
            (self.world.wants_listing(), &self.listing),
            (self.world.has_pending_reads(), &self.query),
            (self.subscription.failed, &self.subscription.backoff),
        ];
        let placement = self
            .tiler
            .as_ref()
            .filter(|_| self.live())
            .and_then(|t| t.placer.next_wake(now))
            .into_iter()
            .chain(self.drag_wake(now))
            .chain(self.settling.deadline())
            .min()
            .map(|at| at.saturating_duration_since(now));
        let frames = self
            .tiler
            .as_ref()
            .and_then(|t| t.placer.frame_deadline())
            .into_iter()
            .chain(self.borders.as_ref().and_then(Borders::tick_deadline))
            .min()
            .map(|at| at.saturating_duration_since(now));
        if let Some(wait) = owed
            .iter()
            .filter(|(owed, _)| *owed)
            .map(|(_, backoff)| backoff.wait(now))
            .chain(placement)
            .chain(frames)
            .min()
        {
            retry.arm(wait);
        }
    }

    fn is_current(&self, source: Source) -> bool {
        match source {
            Source::Platform => true,
            Source::App { pid, generation } => self
                .apps
                .get(&pid)
                .is_some_and(|handle| handle.generation() == generation),
        }
    }

    /// Side effects of an event on the observer threads.
    fn route(&mut self, event: &Event, inbox: &Arc<Inbox>) {
        match event {
            Event::AppLaunched { app, .. } => {
                // The startup listing and the launch notification can both report
                // an app; the world merges them and only the first starts observing.
                if self.world.app(app.pid).is_none() {
                    self.observe(app.pid, inbox);
                }
            }
            Event::AppActivated(pid) => {
                // An app that could not be observed (hung, or AX not up in time)
                // gets another attempt when the user switches to it.
                let failed = matches!(
                    self.world.app(*pid).map(|a| &a.observation),
                    Some(Observation::Failed(_))
                );
                if failed && !self.apps.contains_key(pid) {
                    self.observe(*pid, inbox);
                } else if let Some(handle) = self.apps.get(pid) {
                    // Until it answers, the app's focused window is the one it had
                    // when last in front ([`World::focus_confirmed`]).
                    handle.read_focus();
                }
            }
            // The observer thread exits after reporting a failure.
            Event::AppObservationFailed { pid, .. } => {
                self.apps.remove(pid);
            }
            Event::AppTerminated(pid) => {
                if let Some(handle) = self.apps.remove(pid) {
                    handle.stop();
                }
            }
            // AX only lists windows on the active Spaces; attach title observers to
            // the ones that just became visible.
            Event::ActiveSpaceChanged => {
                for handle in self.apps.values() {
                    handle.rescan();
                }
            }
            _ => {}
        }
    }

    fn observe(&mut self, pid: Pid, inbox: &Arc<Inbox>) {
        self.next_generation += 1;
        match AppHandle::spawn(pid, self.next_generation, inbox.clone()) {
            Ok(handle) => {
                if let Some(old) = self.apps.insert(pid, handle) {
                    old.stop();
                }
            }
            Err(e) => inbox.event(Event::AppObservationFailed {
                pid,
                reason: format!("spawn observer thread: {e}"),
            }),
        }
    }

    /// Replaces the WindowServer notification set when the tracked windows changed,
    /// or when the previous request failed and its retry is due.
    fn subscribe(&mut self, now: Instant) {
        let tracked = self.world.take_subscription();
        let sub = &self.subscription;
        let retry = sub.failed && sub.backoff.ready(now);
        let Some(mut ids) =
            tracked.or_else(|| retry.then(|| self.world.windows().map(|w| w.id).collect()))
        else {
            return;
        };
        if ids.len() > MAX_NOTIFICATION_WINDOWS {
            // Keep the windows layouts act on; the rest only lose notifications.
            ids.sort_by_key(|&id| {
                !matches!(self.world.manage(id), Some(Manage::Tile | Manage::Float(_)))
            });
            if !self.subscription.limit_warned {
                self.subscription.limit_warned = true;
                eprintln!(
                    "meguriwm: {} windows exceed the {MAX_NOTIFICATION_WINDOWS}-window \
                     notification limit; unmanaged windows beyond it get no notifications",
                    ids.len()
                );
            }
            ids.truncate(MAX_NOTIFICATION_WINDOWS);
        }
        let ids: Vec<u32> = ids.iter().map(|id| id.0).collect();
        let sub = &mut self.subscription;
        let e = skylight::request_window_notifications(self.cid, &ids);
        if e == 0 {
            sub.failed = false;
            sub.backoff.succeed("SLSRequestNotificationsForWindows");
        } else {
            sub.failed = true;
            sub.backoff.fail(
                now,
                format_args!(
                    "SLSRequestNotificationsForWindows ({} windows) returned {e}",
                    ids.len()
                ),
            );
        }
    }

    /// Lists the windows on the current Spaces when the world asks for it. The world
    /// reads the unknown ones in the same batch.
    fn list(&mut self, now: Instant, changes: &mut Vec<Change>) -> Option<Call> {
        if !self.world.wants_listing() || !self.listing.ready(now) {
            return None;
        }
        self.world.take_listing();
        let begin = Instant::now();
        // Read here rather than taken from the world's displays, so a retry also
        // retries reading a Space that could not be read.
        let displays = display::active_displays(self.cid);
        let mut spaces: Vec<u64> = displays.iter().filter_map(|d| d.current_space).collect();
        spaces.sort_unstable();
        spaces.dedup();
        let unread = displays
            .iter()
            .filter(|d| d.current_space.is_none())
            .count();
        // Without any Space the listing would be empty and still complete the sync.
        let result = if unread > 0 && spaces.is_empty() {
            None
        } else {
            skylight::list_windows(self.cid, &spaces)
        };
        let took = begin.elapsed();
        let Some(ids) = result else {
            self.world.request_listing();
            self.listing.fail(
                now,
                format_args!(
                    "listing the windows on the current Spaces failed ({} displays, \
                     {unread} without a readable current Space)",
                    displays.len()
                ),
            );
            return Some(Call {
                windows: 0,
                took,
                outcome: Outcome::Failed,
            });
        };
        self.listing
            .succeed("listing the windows on the current Spaces");
        if unread > 0 && !self.spaces_warned {
            self.spaces_warned = true;
            eprintln!(
                "meguriwm: {unread} of {} displays have no readable current Space; their \
                 windows are found only when they join a Space",
                displays.len()
            );
        }
        let windows = ids.len();
        changes.extend(self.world.apply(Event::WindowsListed(
            ids.into_iter().map(WindowId).collect(),
        )));
        Some(Call {
            windows,
            took,
            outcome: Outcome::Ok,
        })
    }

    /// Reads every window of `reads` in one WindowServer query.
    fn read_server(
        &mut self,
        reads: Reads,
        now: Instant,
        changes: &mut Vec<Change>,
    ) -> Option<Call> {
        if reads.ids.is_empty() {
            return None;
        }
        let ids: Vec<u32> = reads.ids.iter().map(|id| id.0).collect();
        let flags = if reads.titles { QUERY_TITLES } else { 0 };
        let begin = Instant::now();
        let result = skylight::query_windows(self.cid, &ids, flags);
        let took = begin.elapsed();
        let outcome = match &result {
            Some(q) if q.complete => {
                self.query.succeed("SLSWindowQueryWindows");
                Outcome::Ok
            }
            Some(q) => {
                self.query.fail(
                    now,
                    format_args!(
                        "SLSWindowQueryWindows returned fewer windows than it counted \
                         ({} for {} ids)",
                        q.records.len(),
                        ids.len()
                    ),
                );
                Outcome::Incomplete
            }
            None => {
                self.query.fail(
                    now,
                    format_args!("SLSWindowQueryWindows failed for {} windows", ids.len()),
                );
                Outcome::Failed
            }
        };
        apply_read(&mut self.world, reads, result, changes);
        Some(Call {
            windows: ids.len(),
            took,
            outcome,
        })
    }
}

/// Applies one batched read. Only a complete read reports windows as missing: after
/// a failed read (`None`) every id goes back for a retry, and after an incomplete one
/// the records apply and the ids it left out go back.
fn apply_read(world: &mut World, reads: Reads, result: Option<Query>, changes: &mut Vec<Change>) {
    let Some(Query { records, complete }) = result else {
        world.retry_reads(reads);
        return;
    };
    let Reads { ids, titles } = reads;
    let mut found: Vec<u32> = records.iter().map(|r| r.id).collect();
    found.sort_unstable();
    let missing: Vec<WindowId> = ids
        .into_iter()
        .filter(|id| found.binary_search(&id.0).is_err())
        .collect();
    changes.extend(world.apply(Event::ServerWindows {
        windows: records.into_iter().map(server_window).collect(),
        titles,
    }));
    if missing.is_empty() {
        return;
    }
    if complete {
        changes.extend(world.apply(Event::ServerWindowsMissing(missing)));
    } else {
        world.retry_reads(Reads {
            ids: missing,
            titles,
        });
    }
}

fn server_window(r: WindowRecord) -> ServerWindow {
    ServerWindow {
        id: WindowId(r.id),
        pid: Pid(r.pid),
        bounds: Rect::new(
            r.bounds.origin.x,
            r.bounds.origin.y,
            r.bounds.size.width,
            r.bounds.size.height,
        ),
        level: r.level,
        alpha: r.alpha,
        parent: (r.parent != 0).then_some(WindowId(r.parent)),
        tags: WindowTags(r.tags),
        on_screen: r.attributes & ATTRIBUTE_ON_SCREEN != 0,
        title: r.title,
    }
}

fn drain_or_abort(info: *mut c_void) {
    // SAFETY: `info` is the leaked core, only ever touched on this thread, and run
    // loop callbacks never overlap.
    let core = unsafe { &mut *info.cast::<Core>() };
    if catch_unwind(AssertUnwindSafe(|| core.drain())).is_err() {
        // The world may be half-updated; continuing would act on a wrong model.
        std::process::abort();
    }
}

unsafe extern "C-unwind" fn perform(info: *mut c_void) {
    drain_or_abort(info);
}

unsafe extern "C-unwind" fn fire(_timer: *mut CFRunLoopTimer, info: *mut c_void) {
    drain_or_abort(info);
}

unsafe fn tick(info: *mut c_void, at: Instant) {
    // SAFETY: as in `drain_or_abort`; the display link fires on the same run loop.
    let core = unsafe { &mut *info.cast::<Core>() };
    if catch_unwind(AssertUnwindSafe(|| core.frame(at))).is_err() {
        std::process::abort();
    }
}

/// Borders the windows in scope once the world is synced, and draws their fades.
/// Then puts the borders made since into their windows' ordering groups, and every
/// border again once the bridge is back ([`Placer::take_regroup`]): while it is
/// down, nothing is sent, and none waits.
fn update_borders(
    borders: &mut Borders,
    tiler: &mut Tiler,
    world: &World,
    restack: &[WindowId],
    now: Instant,
) {
    tiler
        .placer
        .warn_group_failures(|id| world.window(id).is_some());
    if world.is_synced() {
        let tiler = &*tiler;
        borders.update(
            world,
            |pid| tiler.tiling.in_scope(world, pid),
            |id| tiler.placer.shown_elsewhere(id),
            // Parked, or still in (or already in) the corner on the way; as its
            // slide with its workspace has it, if it slides.
            |id| {
                let parked = tiler.tiling.is_parked(id)
                    || world
                        .window(id)
                        .is_some_and(|w| hidden(w.frame, world.displays()));
                tiler.placer.keeps_border_out(id, parked)
            },
            |id| tiler.placer.sublevel(id),
            tiler.placer.layers(),
            restack,
            now,
        );
    } else {
        borders.tick(now);
    }
    if tiler.placer.take_regroup() {
        borders.regroup();
    }
    if borders.has_ungrouped() {
        tiler.placer.group(&borders.take_ungrouped());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meguri_core::{ActivationPolicy, AppInfo};
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};

    /// A tiler with one tile (window 1 of app 10) on a display, with what it asks of
    /// its focus thread and bridge thread.
    struct Rig {
        tiler: Tiler,
        world: World,
        focuses: mpsc::Receiver<FocusRequest>,
        requests: mpsc::Receiver<bridge::Request>,
    }

    fn carrying_tiler() -> Rig {
        use meguri_core::{
            Display, DisplayId, Event, Rect, Scope, ServerWindow, Settings, SpaceId,
        };
        let mut world = World::new();
        world.apply(Event::DisplaysChanged(vec![Display {
            id: DisplayId(1),
            monitor: meguri_core::Monitor::named("1"),
            name: String::new(),
            bounds: Rect::new(0.0, 0.0, 1000.0, 630.0),
            visible: Rect::new(0.0, 30.0, 1000.0, 600.0),
            current_space: Some(SpaceId(7)),
            scale: 1.0,
        }]));
        world.apply(Event::AppLaunched {
            app: AppInfo {
                pid: Pid(10),
                bundle_id: Some("dev.meguri.fixture".into()),
                name: "Fixture".into(),
                policy: ActivationPolicy::Regular,
                hidden: false,
            },
            initial: true,
        });
        world.apply(Event::InitialAppsListed);
        world.apply(Event::ServerWindows {
            windows: vec![ServerWindow {
                id: WindowId(1),
                pid: Pid(10),
                bounds: Rect::new(0.0, 30.0, 1000.0, 600.0),
                level: 0,
                alpha: 1.0,
                parent: None,
                tags: WindowTags(STANDARD),
                on_screen: true,
                title: None,
            }],
            titles: true,
        });
        let tiling = Tiling::new(
            Scope::bundles(["dev.meguri.fixture".to_owned()]),
            Settings::default(),
        );
        let (bridge, requests) = mpsc::channel();
        let mut tiler = Tiler::new(
            tiling,
            Placer::linked(bridge),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            None,
            None,
        );
        let (focus, focuses) = mpsc::channel();
        tiler.focuser = Some(Focuser(focus));
        tiler.tiling.update(&world);
        Rig {
            tiler,
            world,
            focuses,
            requests,
        }
    }

    fn raised(requests: &mpsc::Receiver<bridge::Request>) -> Vec<u32> {
        requests
            .try_iter()
            .filter_map(|r| match r {
                bridge::Request::Update { updates, .. } => Some(updates),
                _ => None,
            })
            .flatten()
            .filter(|u| u.show == meguri_dock::Show::Raise)
            .map(|u| u.window)
            .collect()
    }

    /// The windows each border was sent to be grouped with, as (border, window).
    fn grouped(requests: &mpsc::Receiver<bridge::Request>) -> Vec<(u32, u32)> {
        requests
            .try_iter()
            .filter_map(|r| match r {
                bridge::Request::Update { updates, .. } => Some(updates),
                _ => None,
            })
            .flatten()
            .filter_map(|u| match u.show {
                meguri_dock::Show::Group { window } => Some((u.window, window)),
                _ => None,
            })
            .collect()
    }

    /// A border goes into its window's ordering group in the pass after the painter
    /// made it, once; every border goes again once the bridge is back, as the core
    /// takes its replies.
    #[test]
    fn borders_are_grouped_once_made_and_again_once_the_bridge_is_back() {
        let Rig {
            mut tiler,
            mut world,
            requests,
            ..
        } = carrying_tiler();
        // Listed and read: synced.
        world.take_listing();
        world.take_reads();
        world.apply(meguri_core::Event::ActiveSpaceChanged);
        assert!(world.is_synced());
        let (mut borders, _painter) = Borders::detached();
        let pass = |borders: &mut Borders, tiler: &mut Tiler| {
            update_borders(borders, tiler, &world, &[], Instant::now());
            grouped(&requests)
        };
        assert_eq!(pass(&mut borders, &mut tiler), [], "not made yet");
        borders.answer(border::Reply::Made {
            id: WindowId(1),
            make: 0,
            window: 100,
        });
        assert_eq!(pass(&mut borders, &mut tiler), [(100, 1)]);
        assert_eq!(pass(&mut borders, &mut tiler), []);
        tiler.placer.reply(
            bridge::Reply::Up,
            &HashMap::new(),
            Instant::now(),
            &mut Vec::new(),
        );
        assert_eq!(pass(&mut borders, &mut tiler), [(100, 1)], "back");
        assert_eq!(pass(&mut borders, &mut tiler), []);
    }

    /// A group the bridge refused is warned of in the next pass only if its window
    /// is still in the world: one that closed before the group got there is not.
    #[test]
    fn a_refused_group_is_warned_of_only_for_a_window_still_there() {
        let Rig {
            mut tiler, world, ..
        } = carrying_tiler();
        assert!(world.window(WindowId(1)).is_some() && world.window(WindowId(9)).is_none());
        let (mut borders, _painter) = Borders::detached();
        let refused = |tiler: &mut Tiler, window: u32| {
            tiler.placer.reply(
                bridge::Reply::Updated {
                    batch: 0,
                    updates: vec![meguri_dock::WindowUpdate {
                        window: 100,
                        move_to: None,
                        show: meguri_dock::Show::Group { window },
                        sublevel: None,
                    }],
                    statuses: vec![meguri_dock::MoveStatus::Refused],
                    timing: bridge::Timing::at(Instant::now()),
                },
                &HashMap::new(),
                Instant::now(),
                &mut Vec::new(),
            );
        };
        refused(&mut tiler, 9);
        update_borders(&mut borders, &mut tiler, &world, &[], Instant::now());
        assert!(!tiler.placer.group_warned(), "window 9 is gone");
        refused(&mut tiler, 1);
        update_borders(&mut borders, &mut tiler, &world, &[], Instant::now());
        assert!(tiler.placer.group_warned(), "window 1 is there");
    }

    /// Focusing another window of the app in front, or of the app of the window
    /// asked for last, also raises it through the app's thread.
    #[test]
    fn a_window_of_the_app_in_front_is_raised_through_the_app() {
        use meguri_core::{Event, ServerWindow};
        let Rig {
            mut tiler,
            mut world,
            focuses,
            ..
        } = carrying_tiler();
        world.apply(Event::ServerWindows {
            windows: vec![ServerWindow {
                id: WindowId(2),
                pid: Pid(10),
                bounds: Rect::new(0.0, 30.0, 500.0, 600.0),
                level: 0,
                alpha: 1.0,
                parent: None,
                tags: WindowTags(STANDARD),
                on_screen: true,
                title: None,
            }],
            titles: true,
        });
        let mut actions = Vec::new();
        // No app in front: WindowServer's focus is enough.
        tiler.focus(&world, WindowId(2), &mut actions);
        assert_eq!(focuses.try_recv(), Ok((Pid(10), WindowId(2), false)));
        // 2 counts as key until its focus comes: its app's other window is raised.
        tiler.focus(&world, WindowId(1), &mut actions);
        assert_eq!(
            std::mem::take(&mut tiler.raise_in_app),
            [(Pid(10), WindowId(1))]
        );
        world.apply(Event::AppActivated(Pid(10)));
        tiler.focus(&world, WindowId(2), &mut actions);
        assert_eq!(tiler.raise_in_app, [(Pid(10), WindowId(2))]);
    }

    /// The pointer moving over a window in scope focuses it, and only once until the
    /// focus changes; over no window, or with following off, it focuses nothing.
    #[test]
    fn the_pointer_focuses_the_window_in_scope_under_it() {
        let Rig {
            mut tiler,
            world,
            focuses,
            ..
        } = carrying_tiler();
        tiler.set_follow(FollowSettings::default());
        assert!(tiler.follows.load(Ordering::Relaxed));
        let id = WindowId(1);
        let t = Instant::now();
        let to = |x: f64, under| (t, Point { x, y: 300.0 }, under);
        let mut actions = Vec::new();
        tiler.follow_mouse(
            &world,
            &[to(100.0, Some(id)), to(101.0, Some(id))],
            &mut actions,
        );
        assert_eq!(actions, [Action::FollowedMouse(id)]);
        assert_eq!(focuses.try_recv(), Ok((Pid(10), id, false)));
        tiler.follow_mouse(&world, &[to(102.0, Some(id))], &mut actions);
        // Over a window out of scope (a menu, another app's window) nothing is.
        tiler.follow_mouse(
            &world,
            &[to(103.0, Some(WindowId(99))), to(104.0, None)],
            &mut actions,
        );
        assert_eq!(actions.len(), 1);
        assert!(focuses.try_recv().is_err());
        tiler.set_follow(FollowSettings {
            mode: meguri_core::FollowMouse::Separate,
            ..FollowSettings::default()
        });
        // With one display, moves focus nothing; with two, the display under the
        // pointer.
        assert!(!tiler.follows.load(Ordering::Relaxed));
        tiler.displays_seen(2);
        assert!(tiler.follows.load(Ordering::Relaxed));
        tiler.set_monitors(meguri_core::MonitorSettings {
            mouse_focuses: false,
            ..meguri_core::MonitorSettings::default()
        });
        assert!(!tiler.follows.load(Ordering::Relaxed));
    }

    #[test]
    fn monitor_focus_is_reported_once_per_change() {
        let Rig {
            mut tiler,
            mut world,
            ..
        } = carrying_tiler();
        let first = world.displays()[0].clone();
        let second = meguri_core::Display {
            id: meguri_core::DisplayId(2),
            monitor: Monitor::named("monitor-focus-second"),
            bounds: Rect::new(1000.0, 0.0, 1000.0, 630.0),
            visible: Rect::new(1000.0, 30.0, 1000.0, 600.0),
            ..first.clone()
        };
        world.apply(Event::DisplaysChanged(vec![first.clone(), second.clone()]));
        tiler.tiling.update(&world);
        let (send, focused) = mpsc::channel();
        tiler.on_monitor_focused = Some(Box::new(move |monitor| send.send(monitor).unwrap()));

        tiler.observe_focus(&world);
        tiler.observe_focus(&world);
        assert_eq!(focused.try_iter().collect::<Vec<_>>(), [first.monitor]);

        let focus_second = Command::FocusMonitor(meguri_core::MonitorRef::Named(
            meguri_core::Label::new(&second.monitor.uuid()),
        ));
        tiler.tiling.command(&world, focus_second, None);
        tiler.observe_focus(&world);
        tiler.tiling.command(&world, focus_second, None);
        tiler.observe_focus(&world);
        assert_eq!(focused.try_iter().collect::<Vec<_>>(), [second.monitor]);

        world.apply(Event::DisplaysChanged(vec![first.clone()]));
        tiler.tiling.update(&world);
        tiler.observe_focus(&world);
        assert_eq!(focused.try_iter().collect::<Vec<_>>(), [first.monitor]);

        world.apply(Event::DisplaysChanged(Vec::new()));
        tiler.tiling.update(&world);
        tiler.observe_focus(&world);
        assert!(focused.try_recv().is_err());

        world.apply(Event::DisplaysChanged(vec![first.clone()]));
        tiler.tiling.update(&world);
        tiler.observe_focus(&world);
        assert_eq!(focused.try_iter().collect::<Vec<_>>(), [first.monitor]);
    }

    #[test]
    fn a_change_of_the_set_of_displays_waits_until_it_settles() {
        let display = |uuid: &str| meguri_core::Display {
            id: meguri_core::DisplayId(1),
            monitor: meguri_core::Monitor::named(uuid),
            name: String::new(),
            bounds: Rect::new(0.0, 0.0, 800.0, 600.0),
            visible: Rect::new(0.0, 0.0, 800.0, 600.0),
            current_space: None,
            scale: 1.0,
        };
        let t = Instant::now();
        let mut settling = Settling::default();
        let both = vec![display("A"), display("B")];
        // The first displays go in at once, and so do those of the same set.
        assert!(settling.offer(t, &[], both.clone()).is_some());
        assert!(settling.offer(t, &both, both.clone()).is_some());
        // Unplugged: held, until the set stays the same for long enough.
        let one = vec![display("A")];
        assert!(settling.offer(t, &both, one.clone()).is_none());
        let later = t + Duration::from_secs(1);
        assert!(settling.offer(later, &both, one.clone()).is_none());
        assert_eq!(settling.deadline(), Some(t + SETTLE));
        // A stand-in display comes and goes: the wait starts again.
        let stand_in = vec![display("A"), display("X")];
        assert!(settling.offer(later, &both, stand_in).is_none());
        let again = later + Duration::from_secs(1);
        assert!(settling.offer(again, &both, one.clone()).is_none());
        assert!(
            settling
                .due(again + SETTLE - Duration::from_millis(1))
                .is_none()
        );
        assert_eq!(settling.due(again + SETTLE), Some(Some(one)));
        assert_eq!(settling.deadline(), None);
        // Plugged back in before it settled: it settles all the same.
        assert!(settling.offer(t, &both, vec![display("A")]).is_none());
        assert!(settling.offer(t, &both, both.clone()).is_none());
        assert_eq!(settling.due(t + SETTLE), Some(Some(both.clone())));
        // A change about to happen holds even the same set, from when it began.
        assert!(settling.begin(t));
        assert!(!settling.begin(later));
        assert!(settling.offer(later, &both, both.clone()).is_none());
        assert_eq!(settling.deadline(), Some(later + SETTLE));
        assert_eq!(settling.due(later + SETTLE), Some(Some(both.clone())));
        // With no displays coming, it only ends the wait.
        settling.begin(t);
        assert_eq!(settling.due(t + SETTLE), Some(None));
        // After every display went away, the next ones wait too.
        assert!(settling.offer(t, &both, Vec::new()).is_none());
        assert_eq!(settling.due(t + SETTLE), Some(Some(Vec::new())));
        assert!(settling.offer(t, &[], vec![display("A")]).is_none());
        assert_eq!(settling.due(t + SETTLE), Some(Some(vec![display("A")])));
    }

    /// A popup key (a child window, not tracked) counts as the focus of the window it
    /// opened from: the pointer moving over that window does not focus it, which
    /// would close the popup (a Chromium bubble does). Over another window it does,
    /// once until that focus comes, as without a popup.
    #[test]
    fn a_popup_keeps_the_pointer_from_focusing_the_window_it_opened_from() {
        use meguri_core::{Event, ServerNotice, ServerWindow};
        let Rig {
            mut tiler,
            mut world,
            focuses,
            ..
        } = carrying_tiler();
        let (tile, other, popup) = (WindowId(1), WindowId(2), WindowId(50));
        let window = |id: WindowId, parent, bounds| ServerWindow {
            id,
            pid: Pid(10),
            bounds,
            level: 0,
            alpha: 1.0,
            parent,
            tags: WindowTags(STANDARD),
            on_screen: true,
            title: None,
        };
        world.apply(Event::ServerWindows {
            windows: vec![
                window(other, None, Rect::new(500.0, 30.0, 500.0, 600.0)),
                window(popup, Some(tile), Rect::new(100.0, 60.0, 300.0, 200.0)),
            ],
            titles: true,
        });
        tiler.tiling.update(&world);
        let focus = |world: &mut World, id| {
            world.apply(Event::FocusedWindowChanged {
                pid: Pid(10),
                id: Some(id),
            });
        };
        world.apply(Event::AppActivated(Pid(10)));
        focus(&mut world, tile);
        focus(&mut world, popup);
        assert_eq!(world.focused_window(), None);
        tiler.set_follow(FollowSettings::default());
        let t = Instant::now();
        let to = |x: f64, under| (t, Point { x, y: 300.0 }, under);
        let mut actions = Vec::new();
        tiler.follow_mouse(
            &world,
            &[to(100.0, Some(tile)), to(101.0, Some(tile))],
            &mut actions,
        );
        tiler.follow_mouse(&world, &[to(102.0, Some(popup))], &mut actions);
        assert!(actions.is_empty(), "{actions:?}");
        assert!(focuses.try_recv().is_err());
        tiler.follow_mouse(&world, &[to(600.0, Some(other))], &mut actions);
        assert_eq!(focuses.try_recv(), Ok((Pid(10), other, false)));
        // Asked for, it counts as focused until its focus comes.
        tiler.follow_mouse(&world, &[to(601.0, Some(other))], &mut actions);
        assert!(focuses.try_recv().is_err());
        // It came. The popup is key again, and closes while the app still reports
        // it: then it belongs to no window, and the pointer focuses its window.
        focus(&mut world, other);
        tiler.follow_mouse(&world, &[to(602.0, Some(other))], &mut actions);
        focus(&mut world, popup);
        tiler.follow_mouse(&world, &[to(103.0, Some(tile))], &mut actions);
        assert!(focuses.try_recv().is_err());
        world.apply(Event::Server {
            notice: ServerNotice::RemovedFromSpace,
            id: popup,
        });
        tiler.follow_mouse(&world, &[to(104.0, Some(tile))], &mut actions);
        assert_eq!(focuses.try_recv(), Ok((Pid(10), tile, false)));
        assert_eq!(
            actions,
            [Action::FollowedMouse(other), Action::FollowedMouse(tile)]
        );
    }

    /// A popup's focus comes before WindowServer's notice of it. The key window is
    /// read then, and until it is, the pointer decides nothing: the window under it
    /// may be the one the popup opened from.
    #[test]
    fn the_pointer_waits_for_a_key_window_not_read_yet() {
        use meguri_core::{Event, ServerWindow};
        let Rig {
            mut tiler,
            mut world,
            focuses,
            ..
        } = carrying_tiler();
        let (tile, popup) = (WindowId(1), WindowId(50));
        let focus = |world: &mut World, id| {
            world.apply(Event::FocusedWindowChanged {
                pid: Pid(10),
                id: Some(id),
            });
        };
        world.apply(Event::AppActivated(Pid(10)));
        focus(&mut world, tile);
        focus(&mut world, popup);
        assert!(world.focus_unread());
        tiler.set_follow(FollowSettings::default());
        let t = Instant::now();
        let to = |x: f64| (t, Point { x, y: 300.0 }, Some(tile));
        let mut actions = Vec::new();
        tiler.follow_mouse(&world, &[to(100.0), to(101.0)], &mut actions);
        assert!(actions.is_empty(), "{actions:?}");
        assert_eq!(world.take_reads().ids, [popup]);
        world.apply(Event::ServerWindows {
            windows: vec![ServerWindow {
                id: popup,
                pid: Pid(10),
                bounds: Rect::new(100.0, 60.0, 300.0, 200.0),
                level: 0,
                alpha: 1.0,
                parent: Some(tile),
                tags: WindowTags(STANDARD),
                on_screen: true,
                title: None,
            }],
            titles: true,
        });
        assert!(!world.focus_unread());
        tiler.follow_mouse(&world, &[to(102.0)], &mut actions);
        assert!(actions.is_empty(), "{actions:?}");
        assert!(focuses.try_recv().is_err());
        // Read once: focused again, it is not read again.
        focus(&mut world, tile);
        focus(&mut world, popup);
        assert!(!world.focus_unread());
        assert!(world.take_reads().ids.is_empty());
    }

    /// Without `follow_mouse = 1`, going from a tile to a floating window focuses it,
    /// but not with a popup key: that would close the popup, and Hyprland changes no
    /// focus while a popup is open.
    #[test]
    fn with_a_popup_key_going_to_a_floating_window_does_not_focus_it() {
        use meguri_core::{Event, ServerNotice, ServerWindow};
        let Rig {
            mut tiler,
            mut world,
            focuses,
            ..
        } = carrying_tiler();
        let (tile, float, popup) = (WindowId(1), WindowId(3), WindowId(50));
        let window = |id: WindowId, level, parent, bounds| ServerWindow {
            id,
            pid: Pid(10),
            bounds,
            level,
            alpha: 1.0,
            parent,
            tags: WindowTags(STANDARD),
            on_screen: true,
            title: None,
        };
        world.apply(Event::ServerWindows {
            windows: vec![
                window(float, 3, None, Rect::new(600.0, 100.0, 200.0, 200.0)),
                window(popup, 0, Some(tile), Rect::new(100.0, 60.0, 300.0, 200.0)),
            ],
            titles: true,
        });
        tiler.tiling.update(&world);
        assert!(!tiler.tiling.is_tiled(float));
        let focus = |world: &mut World, id| {
            world.apply(Event::FocusedWindowChanged {
                pid: Pid(10),
                id: Some(id),
            });
        };
        world.apply(Event::AppActivated(Pid(10)));
        focus(&mut world, tile);
        focus(&mut world, popup);
        tiler.set_follow(FollowSettings {
            mode: meguri_core::FollowMouse::Disabled,
            ..FollowSettings::default()
        });
        let t = Instant::now();
        let to = |x: f64, under| (t, Point { x, y: 150.0 }, under);
        let mut actions = Vec::new();
        tiler.follow_mouse(
            &world,
            &[to(100.0, Some(tile)), to(650.0, Some(float))],
            &mut actions,
        );
        assert!(actions.is_empty(), "{actions:?}");
        // Closed, the focus back on the tile: going to the floating window focuses it.
        focus(&mut world, tile);
        world.apply(Event::Server {
            notice: ServerNotice::RemovedFromSpace,
            id: popup,
        });
        tiler.follow_mouse(
            &world,
            &[to(101.0, Some(tile)), to(651.0, Some(float))],
            &mut actions,
        );
        assert_eq!(focuses.try_recv(), Ok((Pid(10), float, false)));
        assert_eq!(actions, [Action::FollowedMouse(float)]);
    }

    /// Over a floating window, a tile raised in front of it is not focused: the
    /// floating window is, being in front once it is raised again. Elsewhere over the
    /// tile, the tile is.
    #[test]
    fn a_tile_in_front_of_a_floating_window_is_not_focused_over_it() {
        use meguri_core::{Event, ServerWindow, Toggle};
        let Rig {
            mut tiler,
            mut world,
            focuses,
            requests,
        } = carrying_tiler();
        world.apply(Event::ServerWindows {
            windows: vec![ServerWindow {
                id: WindowId(2),
                pid: Pid(10),
                bounds: Rect::new(200.0, 100.0, 300.0, 300.0),
                level: 0,
                alpha: 1.0,
                parent: None,
                tags: WindowTags(STANDARD),
                on_screen: true,
                title: None,
            }],
            titles: true,
        });
        tiler.tiling.update(&world);
        let (tile, float) = (WindowId(1), WindowId(2));
        assert!(tiler.tiling.is_tiled(float));
        assert_eq!(
            tiler
                .tiling
                .command(&world, Command::Float(Toggle::On), Some(float)),
            Effect::Relayout
        );
        tiler.tiling.update(&world);
        assert!(!tiler.tiling.is_tiled(float));
        tiler.set_follow(FollowSettings::default());
        let t = Instant::now();
        let to = |x: f64, under| (t, Point { x, y: 300.0 }, under);
        let mut actions = Vec::new();
        tiler.follow_mouse(
            &world,
            &[to(100.0, Some(tile)), to(101.0, Some(tile))],
            &mut actions,
        );
        assert_eq!(focuses.try_recv(), Ok((Pid(10), tile, false)));
        // With sublevels, no tile comes in front of a floating window: where
        // WindowServer finds the tile, the floating window does not show (a
        // rounded corner, a display whose Space it is not on).
        tiler.follow_mouse(&world, &[to(299.0, Some(tile))], &mut actions);
        assert!(focuses.try_recv().is_err());
        // Without them, the tile was focused and is in front of the floating window.
        tiler.placer.set_layers(false);
        tiler.follow_mouse(&world, &[to(300.0, Some(tile))], &mut actions);
        assert_eq!(focuses.try_recv(), Ok((Pid(10), float, false)));
        assert_eq!(
            actions,
            [Action::FollowedMouse(tile), Action::FollowedMouse(float)]
        );
        // Raised again: nothing more to do over it.
        tiler.follow_mouse(&world, &[to(301.0, Some(float))], &mut actions);
        assert!(focuses.try_recv().is_err());
        // With the bridge gone nothing is raised, and WindowServer's order stands.
        drop(requests);
        tiler.placer.raise(float, None);
        assert!(!tiler.placer.raises());
        tiler.follow_mouse(&world, &[to(302.0, Some(tile))], &mut actions);
        assert_eq!(focuses.try_recv(), Ok((Pid(10), tile, false)));
    }

    /// The alpha each window rests at, and its changes: the focused window at the
    /// active opacity, the others at the inactive one, one away keeps its alpha, and
    /// one that leaves gets 1 back.
    #[test]
    fn windows_rest_at_the_opacity_of_their_focus() {
        use meguri_core::{Event, ServerWindow};
        let Rig {
            mut tiler,
            mut world,
            requests,
            ..
        } = carrying_tiler();
        let alphas = || -> Vec<(u32, f32)> {
            requests
                .try_iter()
                .filter_map(|r| match r {
                    bridge::Request::Update { updates, .. } => Some(updates),
                    _ => None,
                })
                .flatten()
                .filter_map(|u| match u.show {
                    meguri_dock::Show::Opacity { alpha } => Some((u.window, alpha)),
                    _ => None,
                })
                .collect()
        };
        let window = |id| ServerWindow {
            id: WindowId(id),
            pid: Pid(10),
            bounds: Rect::new(200.0, 100.0, 300.0, 300.0),
            level: 0,
            alpha: 1.0,
            parent: None,
            tags: WindowTags(STANDARD),
            on_screen: true,
            title: None,
        };
        world.apply(Event::ServerWindows {
            windows: vec![window(2)],
            titles: true,
        });
        tiler.tiling.update(&world);
        // Opaque by default: nothing goes.
        tiler.rest_windows(&world);
        assert_eq!(alphas(), []);
        tiler.set_opacity(config::Opacity {
            active: 1.0,
            inactive: 0.8,
        });
        world.apply(Event::AppActivated(Pid(10)));
        let focus = |world: &mut World, id| {
            world.apply(Event::FocusedWindowChanged {
                pid: Pid(10),
                id: Some(WindowId(id)),
            });
        };
        focus(&mut world, 1);
        tiler.rest_windows(&world);
        assert_eq!(alphas(), [(2, 0.8)]);
        tiler.rest_windows(&world);
        assert_eq!(alphas(), []);
        focus(&mut world, 2);
        tiler.rest_windows(&world);
        assert_eq!(alphas(), [(1, 0.8), (2, 1.0)]);
        // Its app hidden, its windows are away: they keep their alphas, and come back
        // at them.
        world.apply(Event::AppHidden(Pid(10)));
        tiler.tiling.update(&world);
        assert!(tiler.tiling.is_away(WindowId(1)));
        tiler.rest_windows(&world);
        assert_eq!(alphas(), []);
        world.apply(Event::AppShown(Pid(10)));
        tiler.tiling.update(&world);
        tiler.rest_windows(&world);
        assert_eq!(alphas(), []);
        // Window 1 is gone: 1 back, which lets the bridge forget it.
        world.apply(Event::Server {
            notice: meguri_core::ServerNotice::Destroyed,
            id: WindowId(1),
        });
        assert!(world.window(WindowId(1)).is_none());
        tiler.tiling.update(&world);
        tiler.rest_windows(&world);
        assert_eq!(alphas(), [(1, 1.0)]);
    }

    /// Which windows go without their shadow, and its changes: none by default, all
    /// with `decoration.shadow.enabled` false, else those a window rule matching
    /// them now says (here, the focused one), then those of a workspace rule; one
    /// away keeps what it has, and one gone is given it back.
    #[test]
    fn windows_go_without_their_shadow_as_the_config_says() {
        use meguri_core::{Event, ServerWindow, window_rule};
        let Rig {
            mut tiler,
            mut world,
            requests,
            ..
        } = carrying_tiler();
        let shadows = || -> Vec<(u32, bool)> {
            requests
                .try_iter()
                .filter_map(|r| match r {
                    bridge::Request::Update { updates, .. } => Some(updates),
                    _ => None,
                })
                .flatten()
                .filter_map(|u| match u.show {
                    meguri_dock::Show::Shadow { shown } => Some((u.window, shown)),
                    _ => None,
                })
                .collect()
        };
        let window = |id| ServerWindow {
            id: WindowId(id),
            pid: Pid(10),
            bounds: Rect::new(200.0, 100.0, 300.0, 300.0),
            level: 0,
            alpha: 1.0,
            parent: None,
            tags: WindowTags(STANDARD),
            on_screen: true,
            title: None,
        };
        world.apply(Event::ServerWindows {
            windows: vec![window(2)],
            titles: true,
        });
        tiler.tiling.update(&world);
        tiler.shade_windows(&world);
        assert_eq!(shadows(), [], "every window has its shadow by default");
        tiler.set_shadows(config::Shadows {
            enabled: false,
            rules: Vec::new(),
        });
        tiler.shade_windows(&world);
        assert_eq!(shadows(), [(1, false), (2, false)]);
        tiler.shade_windows(&world);
        assert_eq!(shadows(), [], "only changes");
        // Enabled, a rule takes the shadow of the focused window only.
        let mut focused = window_rule::Match::default();
        focused.set(window_rule::Prop::Focus(true));
        tiler.tiling.set_window_rules(vec![meguri_core::WindowRule {
            matcher: focused,
            statics: Vec::new(),
            dynamics: vec![window_rule::Dynamic::NoShadow(true)],
        }]);
        tiler.set_shadows(config::Shadows::default());
        world.apply(Event::AppActivated(Pid(10)));
        let focus = |world: &mut World, id| {
            world.apply(Event::FocusedWindowChanged {
                pid: Pid(10),
                id: Some(WindowId(id)),
            });
        };
        focus(&mut world, 1);
        tiler.shade_windows(&world);
        assert_eq!(shadows(), [(2, true)]);
        focus(&mut world, 2);
        tiler.shade_windows(&world);
        assert_eq!(shadows(), [(1, true), (2, false)]);
        // A workspace rule takes the others' too.
        tiler.set_shadows(config::Shadows {
            enabled: true,
            rules: vec![meguri_core::ShadowRule {
                filter: meguri_core::Filter::parse("1").unwrap(),
                no_shadow: true,
            }],
        });
        tiler.shade_windows(&world);
        assert_eq!(shadows(), [(1, false)]);
        // Its app hidden, its windows are away: they keep what they have.
        world.apply(Event::AppHidden(Pid(10)));
        tiler.tiling.update(&world);
        assert!(tiler.tiling.is_away(WindowId(1)));
        tiler.set_shadows(config::Shadows::default());
        tiler.shade_windows(&world);
        assert_eq!(shadows(), []);
        world.apply(Event::AppShown(Pid(10)));
        tiler.tiling.update(&world);
        tiler.tiling.set_window_rules(Vec::new());
        world.apply(Event::Server {
            notice: meguri_core::ServerNotice::Destroyed,
            id: WindowId(1),
        });
        tiler.tiling.update(&world);
        tiler.shade_windows(&world);
        assert_eq!(shadows(), [(1, true), (2, true)], "gone, or wanting it");
    }

    /// The sublevel each window gets, and its changes: tiles below, floating windows
    /// at 0, pinned ones above, and a tile a move carries with the floating ones.
    #[test]
    fn windows_get_the_sublevels_of_their_layers() {
        use meguri_core::{Event, ServerWindow, Toggle};
        let Rig {
            mut tiler,
            mut world,
            requests,
            ..
        } = carrying_tiler();
        let sublevels = || -> Vec<(u32, i32)> {
            requests
                .try_iter()
                .filter_map(|r| match r {
                    bridge::Request::Update { updates, .. } => Some(updates),
                    _ => None,
                })
                .flatten()
                .filter_map(|u| Some((u.window, u.sublevel?)))
                .collect()
        };
        world.apply(Event::ServerWindows {
            windows: vec![ServerWindow {
                id: WindowId(2),
                pid: Pid(10),
                bounds: Rect::new(200.0, 100.0, 300.0, 300.0),
                level: 0,
                alpha: 1.0,
                parent: None,
                tags: WindowTags(STANDARD),
                on_screen: true,
                title: None,
            }],
            titles: true,
        });
        tiler.tiling.update(&world);
        tiler.layer_windows(&world, &());
        assert_eq!(sublevels(), [(1, -20), (2, -20)]);
        tiler.layer_windows(&world, &());
        assert_eq!(sublevels(), []);
        for command in [Command::Float(Toggle::On), Command::Pin(Toggle::On)] {
            tiler.tiling.command(&world, command, Some(WindowId(2)));
            tiler.tiling.update(&world);
        }
        tiler.layer_windows(&world, &());
        assert_eq!(sublevels(), [(2, 3)]);
        assert!(tiler.tiling.begin_drag(
            &world,
            Grab::Move,
            WindowId(1),
            Point { x: 50.0, y: 300.0 }
        ));
        tiler.drag_to = Some(Point { x: 40.0, y: 300.0 });
        tiler.follow_drag(&world, Instant::now(), true, &(), &mut Vec::new());
        assert_eq!(tiler.tiling.carrying(), Some(WindowId(1)));
        sublevels();
        tiler.layer_windows(&world, &());
        assert_eq!(sublevels(), [(1, 0)]);
        tiler.end_drag(&world, &mut Vec::new());
        tiler.layer_windows(&world, &());
        assert_eq!(sublevels(), [(1, -20)]);
        // A pinned window carried stays in front of the other pinned ones.
        assert!(tiler.tiling.begin_drag(
            &world,
            Grab::Move,
            WindowId(2),
            Point { x: 300.0, y: 200.0 }
        ));
        tiler.drag_to = Some(Point { x: 290.0, y: 200.0 });
        tiler.follow_drag(&world, Instant::now(), true, &(), &mut Vec::new());
        assert_eq!(tiler.tiling.carrying(), Some(WindowId(2)));
        tiler.layer_windows(&world, &());
        assert_eq!(sublevels(), []);
        tiler.end_drag(&world, &mut Vec::new());
        // Minimized, the tile keeps its sublevel, and comes back behind the
        // floating windows.
        let tile = |tags, on_screen| Event::ServerWindows {
            windows: vec![ServerWindow {
                id: WindowId(1),
                pid: Pid(10),
                bounds: Rect::new(0.0, 30.0, 1000.0, 600.0),
                level: 0,
                alpha: 1.0,
                parent: None,
                tags: WindowTags(tags),
                on_screen,
                title: None,
            }],
            titles: true,
        };
        world.apply(tile(STANDARD | WindowTags::MINIATURIZED, false));
        tiler.tiling.update(&world);
        assert!(tiler.tiling.is_away(WindowId(1)));
        tiler.layer_windows(&world, &());
        assert_eq!(sublevels(), []);
        world.apply(tile(STANDARD, true));
        tiler.tiling.update(&world);
        assert!(tiler.tiling.is_tiled(WindowId(1)));
        tiler.layer_windows(&world, &());
        assert_eq!(sublevels(), []);
        // Gone: 0 back.
        world.apply(Event::Server {
            notice: meguri_core::ServerNotice::Destroyed,
            id: WindowId(1),
        });
        assert!(world.window(WindowId(1)).is_none());
        tiler.tiling.update(&world);
        tiler.layer_windows(&world, &());
        assert_eq!(sublevels(), [(1, 0)]);
    }

    /// The window a move picks up is focused and raised at once, and raised again
    /// once the focus thread has focused it, if it is still carried and no other
    /// focus came first.
    #[test]
    fn a_window_picked_up_is_raised_again_once_it_is_focused() {
        let Rig {
            mut tiler,
            world,
            focuses,
            requests,
        } = carrying_tiler();
        let id = WindowId(1);
        let mut actions = Vec::new();
        assert!(
            tiler
                .tiling
                .begin_drag(&world, Grab::Move, id, Point { x: 500.0, y: 300.0 })
        );
        tiler.drag_to = Some(Point { x: 400.0, y: 300.0 });
        tiler.follow_drag(&world, Instant::now(), true, &(), &mut actions);
        assert_eq!(tiler.tiling.carrying(), Some(id));
        assert_eq!(focuses.try_recv(), Ok((Pid(10), id, true)));
        assert_eq!(raised(&requests), [1]);
        tiler.focused(id, &());
        assert_eq!(raised(&requests), [1]);
        // Once only.
        tiler.focused(id, &());
        assert!(raised(&requests).is_empty());
        // Another focus came first: nothing more.
        tiler.reraise = Some(id);
        tiler.focus(&world, id, &mut actions);
        assert_eq!(focuses.try_recv(), Ok((Pid(10), id, false)));
        tiler.focused(id, &());
        assert!(raised(&requests).is_empty());
        // Let go of meanwhile: nothing more.
        tiler.reraise = Some(id);
        tiler.end_drag(&world, &mut actions);
        tiler.focused(id, &());
        assert!(raised(&requests).is_empty());
        assert!(
            actions
                .iter()
                .all(|a| !matches!(a, Action::FocusFailed { .. }))
        );
    }

    #[test]
    fn drags_are_followed_and_a_window_let_go_goes_on_whatever_began_since() {
        let (a, b) = (WindowId(1), WindowId(2));
        let moving = Some((a, Grab::Move));
        let resizing = Some((a, Grab::Resize));
        assert_eq!(follow(None, None, None), (Follow::No, None));
        // A move pressed and not picked up yet holds nothing; picked up, it is shown.
        assert_eq!(follow(moving, None, None), (Follow::No, None));
        assert_eq!(follow(moving, Some(a), None), (Follow::Move(a), None));
        assert_eq!(follow(resizing, None, None), (Follow::Drag, None));
        assert_eq!(
            follow(None, None, Some((a, Grab::Resize))),
            (Follow::Release, None)
        );
        assert_eq!(
            follow(None, None, Some((a, Grab::Move))),
            (Follow::No, Some(a))
        );
        // Let go of and pressed again in one batch (or a lost release before the
        // next press): the window let go of still goes from where it is shown.
        let dropped = Some((b, Grab::Move));
        assert_eq!(follow(moving, None, dropped), (Follow::No, Some(b)));
        assert_eq!(follow(moving, Some(a), dropped), (Follow::Move(a), Some(b)));
        assert_eq!(follow(resizing, None, dropped), (Follow::Drag, Some(b)));
    }

    const STANDARD: u64 = WindowTags::DOCUMENT | WindowTags::TILE_CAPABLE;

    fn record(id: u32) -> WindowRecord {
        WindowRecord {
            id,
            pid: 1,
            bounds: CGRect::new(CGPoint::new(10.0, 40.0), CGSize::new(300.0, 200.0)),
            level: 0,
            alpha: 1.0,
            parent: 0,
            tags: STANDARD,
            attributes: ATTRIBUTE_ON_SCREEN | 1,
            title: None,
        }
    }

    fn complete(records: Vec<WindowRecord>) -> Option<Query> {
        Some(Query {
            records,
            complete: true,
        })
    }

    fn reads(ids: &[u32]) -> Reads {
        Reads {
            ids: ids.iter().copied().map(WindowId).collect(),
            titles: false,
        }
    }

    /// A world with app 1 and its listed and read windows `ids`.
    fn world_with_windows(ids: &[u32]) -> World {
        let mut w = World::new();
        w.apply(Event::AppLaunched {
            app: AppInfo {
                pid: Pid(1),
                bundle_id: None,
                name: "App".into(),
                policy: ActivationPolicy::Regular,
                hidden: false,
            },
            initial: false,
        });
        w.apply(Event::WindowsListed(
            ids.iter().copied().map(WindowId).collect(),
        ));
        let reads = w.take_reads();
        let mut changes = Vec::new();
        apply_read(
            &mut w,
            reads,
            complete(ids.iter().copied().map(record).collect()),
            &mut changes,
        );
        assert_eq!(w.windows().count(), ids.len());
        w
    }

    #[test]
    fn records_map_tags_attributes_and_titles() {
        let s = server_window(WindowRecord {
            parent: 7,
            attributes: 1,
            title: Some("t".into()),
            ..record(10)
        });
        assert_eq!(s.tags, WindowTags(STANDARD));
        assert!(!s.on_screen);
        assert_eq!(s.parent, Some(WindowId(7)));
        assert_eq!(s.title.as_deref(), Some("t"));
        assert!(server_window(record(10)).on_screen);
    }

    #[test]
    fn a_failed_read_keeps_windows_and_candidates_for_a_retry() {
        let mut w = world_with_windows(&[10, 11]);
        w.apply(Event::Server {
            notice: meguri_core::ServerNotice::Moved,
            id: WindowId(10),
        });
        w.apply(Event::WindowsListed(vec![WindowId(12)]));
        let reads = w.take_reads();
        let mut changes = Vec::new();
        apply_read(&mut w, reads, None, &mut changes);
        assert!(changes.is_empty());
        assert_eq!(w.windows().count(), 2);
        let retry = w.take_reads();
        assert_eq!(retry.ids, vec![WindowId(10), WindowId(12)]);
        assert!(retry.titles);
    }

    #[test]
    fn an_empty_successful_read_needs_a_second_one_to_remove() {
        let mut w = world_with_windows(&[10]);
        let mut changes = Vec::new();
        apply_read(&mut w, reads(&[10]), complete(vec![]), &mut changes);
        assert!(changes.is_empty());
        let again = w.take_reads();
        assert_eq!(again.ids, vec![WindowId(10)], "re-read scheduled");
        apply_read(&mut w, again, complete(vec![]), &mut changes);
        assert_eq!(
            changes,
            vec![Change::WindowRemoved {
                id: WindowId(10),
                pid: Pid(1)
            }]
        );
    }

    fn moved(id: u32) -> WindowRecord {
        WindowRecord {
            bounds: CGRect::new(CGPoint::new(60.0, 40.0), CGSize::new(300.0, 200.0)),
            ..record(id)
        }
    }

    #[test]
    fn a_partial_read_updates_present_windows_and_strikes_absent_ones() {
        let mut w = world_with_windows(&[10, 11]);
        let mut changes = Vec::new();
        apply_read(
            &mut w,
            reads(&[10, 11]),
            complete(vec![moved(11)]),
            &mut changes,
        );
        assert!(changes.contains(&Change::WindowFrame(WindowId(11))));
        assert!(w.window(WindowId(10)).is_some());
        assert_eq!(w.take_reads().ids, vec![WindowId(10)]);
        assert_eq!(
            w.window(WindowId(11)).unwrap().frame,
            Rect::new(60.0, 40.0, 300.0, 200.0)
        );
        // The strike counts: a second complete absence removes 10.
        apply_read(&mut w, reads(&[10]), complete(vec![]), &mut changes);
        assert!(w.window(WindowId(10)).is_none());
    }

    #[test]
    fn an_incomplete_read_applies_its_records_and_retries_the_rest_without_a_strike() {
        let mut w = world_with_windows(&[10, 11]);
        w.apply(Event::WindowsListed(vec![WindowId(12)]));
        let mut changes = Vec::new();
        let incomplete = Some(Query {
            records: vec![moved(11)],
            complete: false,
        });
        let all = Reads {
            ids: vec![WindowId(10), WindowId(11), WindowId(12)],
            titles: true,
        };
        w.take_reads();
        apply_read(&mut w, all, incomplete, &mut changes);
        assert_eq!(changes, vec![Change::WindowFrame(WindowId(11))]);
        let retry = w.take_reads();
        assert_eq!(retry.ids, vec![WindowId(10), WindowId(12)]);
        assert!(retry.titles);
        // 10 was not struck: one complete absence only schedules a re-read.
        apply_read(&mut w, reads(&[10]), complete(vec![]), &mut changes);
        assert!(w.window(WindowId(10)).is_some());
    }

    #[test]
    fn backoff_doubles_from_one_frame_and_resets_on_success() {
        let now = Instant::now();
        let mut b = Backoff::default();
        assert!(b.ready(now));
        assert_eq!(b.wait(now), RETRY_BASE, "an owed read with no failure");
        let mut waits = Vec::new();
        for _ in 0..12 {
            b.fail(now, format_args!("test"));
            assert!(!b.ready(now));
            waits.push(b.wait(now));
        }
        assert_eq!(&waits[..3], &[RETRY_BASE, RETRY_BASE * 2, RETRY_BASE * 4]);
        assert_eq!(waits[11], RETRY_MAX);
        assert!(b.ready(now + RETRY_MAX));
        b.succeed("test");
        assert!(b.ready(now));
        assert_eq!(b.failures, 0);
    }
}
