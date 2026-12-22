//! Between the layout ([`Tiling`]) and what shows it ([`Placer`]): commands, drags,
//! the pointer's focus, and the looks given per window.

mod dim;
mod dress;
mod events;
mod pointer;
mod swipe;
#[cfg(test)]
mod tests;

pub use events::CoreEvent;
pub(super) use pointer::Focuser;

use super::{
    inbox::{Action, Drag},
    ipc::{IpcFeed, IpcSink},
};
use crate::{
    border::Borders,
    config,
    decor::{self, Decorations},
    observe::app::AppHandle,
    place::{Companions, Follow, Placed, Placer, Placing},
    query::History,
    session::Saver,
};
use meguri_core::{
    Change, Command, Effect, Grab, Hover, Pid, PlainHit, PlainTargets, Point, Style, Switch,
    Tiling, TilingConfig, Window, WindowId, World,
};
use meguri_sys::{
    display,
    input::{self, Modifiers, ScrollTapHandle, ScrollTapTarget},
    skylight::{self, ConnectionId},
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};
use swipe::{ScrollGesture, Wheels};

/// The least time between two layouts that follow a drag: a frame at 144 Hz. Hyprland
/// paces drags by its fastest display; a mouse reports up to 1000 times a second.
const DRAG_PACE: Duration = Duration::from_micros(6_944);

pub struct Tiler {
    pub tiling: Tiling,
    pub placer: Placer,
    handles: Handles,
    early: Vec<(Command, Option<WindowId>)>,
    early_drags: Vec<Drag>,
    drag_to: Option<Point>,
    dragged_at: Option<Instant>,
    show_drag: bool,
    /// The focus thread; without it, windows are focused on the core thread.
    pub(super) focuser: Option<Focuser>,
    /// The window raised as it was picked up, whose focus the focus thread is to
    /// report: it is raised again then ([`Tiler::focus_and_raise`]).
    reraise: Option<WindowId>,
    stopping: Option<(Vec<meguri_core::Target>, i32)>,
    /// The layout is to be done again at the next batch, whatever changed.
    reconfigured: bool,
    hover: Hover,
    /// To make them key within an app already in front ([`AppHandle::raise`]).
    raise_in_app: Vec<(Pid, WindowId)>,
    pub saver: Option<Saver>,
    /// Whether the pointer is really moved where the layout puts it
    /// ([`Tiling::take_warp`]): not while the layout reads a pointer of its own, as
    /// tests give it, so that a test leaves the mouse where it is.
    pub warps: bool,
    several: bool,
    switching: meguri_core::switch::Settings,
    opacity: config::Opacity,
    shadows: bool,
    pub(super) history: History,
    observer: events::Observer,
    /// The window the pointer last asked to focus, until another focus is asked for
    /// or a focus is reported: its focus is reported as the pointer's.
    followed: Option<WindowId>,
    /// Called once the windows are first laid out (the config's `hyprland.start`).
    pub on_start: Option<Box<dyn FnOnce() + Send>>,
    /// Called with what changed after each batch (the config's `hl.on`). Only the
    /// tests leave it unset, and then only the monitor's focus is followed.
    pub on_event: Option<Box<dyn Fn(CoreEvent) + Send>>,
    /// Where the events of each batch go numbered, and the answers to the IPC
    /// server's queries; set before the core starts.
    pub ipc: Option<IpcSink>,
    /// The number of the last event told to the IPC server.
    seq: u64,
    /// The windows were laid out once.
    ready: bool,
    /// The IPC server is yet to be told so ([`IpcFeed::Ready`]).
    ready_owed: bool,
    /// The dims and where the notifications go are shown through it; without it
    /// (the tests), nothing is.
    pub decorations: Option<Decorations>,
    dim: decor::Dim,
    /// The scene last shown, and the window focused then.
    decorated: Option<decor::Scene>,
    groupbar_hits: decor::GroupBarHitMap,
    decorated_focus: Option<WindowId>,
    /// `meguriwm.super`: what a swipe or a wheel notch of the scroll tap begins with.
    sup: Modifiers,
    wheels: Wheels,
    /// What the scroll tap was last given.
    tap_target: ScrollTapTarget,
    /// A swipe of a tape under way.
    gesture: Option<ScrollGesture>,
    /// When a drag was let go of, while the focus it gave still does not scroll
    /// its tape ([`swipe::DRAG_FOCUS_GRACE`]).
    drag_released_at: Option<Instant>,
    /// A plain left press the drag tap held back, at the point it was pressed: the
    /// tile it takes hold of is decided once it moves far enough, or is let go of
    /// (as a click, which is not ours at all).
    plain_press: Option<Point>,
    /// The window a swipe landed on, for the pointer to go to once laid out.
    swipe_warp: Option<WindowId>,
    /// The narrowest the apps let their windows go (border not included), until the
    /// window is on a tape to be told.
    min_widths: HashMap<WindowId, f64>,
    /// The width the borders started with, which they keep until a restart; unset
    /// until first configured.
    border_width: Option<f64>,
}

/// The flags the tiler shares with the input threads, which read them without
/// locking.
#[derive(Clone, Default)]
pub struct Handles {
    /// Set while an app in scope is frontmost: only then do key bindings act (and
    /// swallow their keys).
    pub keys_active: Arc<AtomicBool>,
    /// Set by the drag tap while the left button is down for a press it swallowed
    /// (a move, or a press during another drag), until the button comes up: the
    /// placer is not to take it for an app's drag and hold its sends back.
    pub left_ours: Arc<AtomicBool>,
    /// Whether moving the pointer can focus a window, as the config says: the input
    /// thread reports the pointer's moves only then.
    pub follows: Arc<AtomicBool>,
    /// The displays showing a tape, and what the scroll tap may take there.
    pub scroll: ScrollTapHandle,
    /// `meguriwm.super` ([`Modifiers`]): a left press with it held is a drag's, not
    /// a click.
    pub click_super: Arc<AtomicU8>,
    /// The tiles a plain left press may take hold of, and `meguriwm.mouse.*`: the
    /// drag tap reads it to decide whether a plain press is its own.
    pub plain: PlainHandle,
    pub groupbars: Arc<Mutex<decor::GroupBarHitMap>>,
}

/// Shared with the drag tap, which reads it without asking the core (the core does
/// not run while the tap holds the press).
#[derive(Clone, Debug, Default)]
pub struct PlainHandle(Arc<Mutex<PlainTargets>>);

impl PlainHandle {
    /// Whether a plain left press at `at` may be a drag's of a tile: where the overlay
    /// poll looks, since a press there is worth asking WindowServer about.
    pub fn takes(&self, at: Point) -> bool {
        match self.0.lock() {
            Ok(t) => t.takes(at),
            Err(poisoned) => poisoned.into_inner().takes(at),
        }
    }

    /// What a plain left press at `at` may take hold of, and the app it belongs to: the
    /// drag tap asks what is under the press by app before taking it.
    pub fn hit(&self, at: Point) -> Option<(PlainHit, Pid)> {
        match self.0.lock() {
            Ok(t) => t.hit(at),
            Err(poisoned) => poisoned.into_inner().hit(at),
        }
    }

    /// A point in each shown tile and its app: the tap has these classified while the
    /// pointer moves, so a title-bar press does not have to wait for the answer.
    pub fn apps(&self) -> Vec<(Pid, Point)> {
        match self.0.lock() {
            Ok(t) => t.apps(),
            Err(poisoned) => poisoned.into_inner().apps(),
        }
    }

    fn set(&self, targets: PlainTargets) {
        match self.0.lock() {
            Ok(mut t) => *t = targets,
            Err(poisoned) => *poisoned.into_inner() = targets,
        }
    }
}

/// What the core lends the tiler for a layout.
pub(super) struct Scene<'a> {
    pub(super) cid: ConnectionId,
    pub(super) world: &'a World,
    pub(super) apps: &'a HashMap<Pid, AppHandle>,
    pub(super) borders: &'a Option<Borders>,
    /// Whether this process shows windows of its own (borders, stand-ins): the
    /// bridge shows them along with their windows.
    pub(super) own_windows: bool,
}

/// What the commands and drags of one batch left to do.
#[derive(Default)]
struct Pass {
    relayout: bool,
    /// The layout is behind the commands applied so far.
    stale: bool,
    released: Option<(WindowId, Grab)>,
    commanded_focus: bool,
}

impl Pass {
    fn moved(&mut self) {
        self.relayout = true;
        self.stale = true;
    }
}

impl Tiler {
    /// Returns the flags to give the input threads. Nothing is configured until
    /// [`Tiler::configure`].
    pub fn new(tiling: Tiling, placer: Placer) -> (Self, Handles) {
        let handles = Handles::default();
        let tiler = Self {
            tiling,
            placer,
            handles: handles.clone(),
            early: Vec::new(),
            early_drags: Vec::new(),
            drag_to: None,
            dragged_at: None,
            show_drag: false,
            focuser: None,
            reraise: None,
            stopping: None,
            reconfigured: false,
            hover: Hover::default(),
            raise_in_app: Vec::new(),
            saver: None,
            warps: true,
            several: false,
            switching: meguri_core::switch::Settings::default(),
            opacity: config::Opacity::default(),
            shadows: true,
            history: History::default(),
            observer: events::Observer::default(),
            followed: None,
            on_start: None,
            on_event: None,
            ipc: None,
            seq: 0,
            ready: false,
            ready_owed: false,
            decorations: None,
            dim: decor::Dim::default(),
            decorated: None,
            groupbar_hits: decor::GroupBarHitMap::default(),
            decorated_focus: None,
            sup: Modifiers::default(),
            wheels: Wheels::default(),
            tap_target: ScrollTapTarget::default(),
            gesture: None,
            drag_released_at: None,
            plain_press: None,
            swipe_warp: None,
            min_widths: HashMap::new(),
            border_width: None,
        };
        (tiler, handles)
    }

    /// As the configuration loads, each time it reloads, and when the config changes
    /// a setting while it runs (`hl.config` from a timer or an event). Returns the border
    /// style, which the core gives its borders. With animations turned off, windows
    /// move as without them, though frames still come; a placer that does not
    /// animate stays so.
    pub(super) fn configure(&mut self, settings: config::Settings) -> Option<Style> {
        let config::Shadows {
            enabled: shadows,
            rules: shadow_rules,
        } = settings.shadows;
        // Before the layout reads `can_clip`: `meguriwm.resize.scale` takes the clip
        // of resizes away, leaving the bridge's capability for viewports and cameras.
        self.placer.set_scale_resizes(settings.scale_resizes);
        self.placer.set_drag_outline(settings.drag_outline);
        self.placer.set_live_resize(settings.live_resize);
        self.tiling.configure(TilingConfig {
            gaps: settings.gaps,
            mouse: meguri_core::MouseSettings {
                drag_title_bar: settings.drag_title_bar,
                title_bar_height: settings.title_bar_height,
                resize_on_border: settings.resize_on_border,
                border_grab_area: settings.border_grab_area,
            },
            gap_rules: settings.rules,
            special: settings.special,
            monitors: settings.monitors,
            bindings: settings.bindings,
            window_rules: settings.window_rules,
            shadow_rules,
            dwindle: settings.dwindle,
            layout: settings.layout,
            scrolling: settings.scrolling,
            layout_rules: settings.layout_rules,
            can_clip: self.placer.caps().can_clip,
            can_transform: self.placer.caps().can_transform,
            group: settings.group,
        });
        self.sup = settings.sup;
        self.handles
            .click_super
            .store(settings.sup.0, Ordering::Relaxed);
        self.wheels = Wheels {
            trackpad: settings.trackpad_scroll,
            speed: if settings.trackpad_scroll_speed.is_finite() {
                settings.trackpad_scroll_speed
            } else {
                1.0
            },
            invert: settings.trackpad_invert,
            wheel: settings.wheel_scroll,
        };
        if !self.wheels.trackpad
            && let Some(gesture) = self.gesture.take()
        {
            self.placer.cancel_scroll_camera(gesture.ws, Instant::now());
        }
        // The border keeps the width it started with, none included: one turned
        // on later is not drawn until a restart.
        self.border_width
            .get_or_insert(settings.border.map_or(0.0, |b| b.width));
        let bounds = self.tap_target.bounds.clone();
        self.update_scroll_tap(bounds);
        self.hover.set_settings(settings.follow);
        self.switching = settings.workspaces;
        self.opacity = settings.opacity;
        self.shadows = shadows;
        self.dim = settings.dim;
        self.placer.set_switch_fade(settings.switch_fade);
        self.placer
            .set_animation(settings.animation.unwrap_or(meguri_core::Animation {
                duration: Duration::ZERO,
                ..meguri_core::Animation::default()
            }));
        self.report_moves();
        self.lay_out_again();
        settings.border
    }

    pub(super) fn lay_out_again(&mut self) {
        self.reconfigured = true;
    }

    /// What the scroll tap may take: on the displays showing a tape (`bounds`), with
    /// `meguriwm.super`, what the settings turn on.
    fn update_scroll_tap(&mut self, bounds: Vec<CGRect>) {
        let target = ScrollTapTarget {
            bounds,
            super_mod: self.sup,
            trackpad_enabled: self.wheels.trackpad,
            wheel_enabled: self.wheels.wheel,
        };
        if target != self.tap_target {
            self.handles.scroll.update(target.clone());
            self.tap_target = target;
        }
    }

    /// After a layout: the displays showing a tape may have changed.
    fn sync_scroll_tap(&mut self, world: &World) {
        let bounds = self
            .tiling
            .scrolling_display_bounds(world)
            .into_iter()
            .map(|r| {
                CGRect::new(
                    CGPoint::new(r.origin.x, r.origin.y),
                    CGSize::new(r.size.width, r.size.height),
                )
            })
            .collect();
        self.update_scroll_tap(bounds);
    }

    /// What the placer reported; the narrowest an app let its window go
    /// ([`Placed::MinWidth`]) widens its column.
    pub(super) fn take_placed(
        &mut self,
        world: &World,
        placed: impl IntoIterator<Item = Placed>,
        actions: &mut Vec<Action>,
    ) {
        for p in placed {
            if let Placed::MinWidth { id, width } = p {
                self.on_min_width(world, id, width);
            }
            actions.push(Action::Placed(p));
        }
    }

    fn report_moves(&self) {
        let wanted = self.hover.settings().wants_moves()
            || (self.several && self.tiling.monitor_settings().mouse_focuses);
        self.handles.follows.store(wanted, Ordering::Relaxed);
    }

    pub(super) fn displays_seen(&mut self, count: usize) {
        if self.several != (count > 1) {
            self.several = count > 1;
            self.report_moves();
        }
    }

    /// After a batch that may have changed the windows or workspaces: they are
    /// compared with what the batch before left.
    pub(super) fn observe_focus(&mut self, world: &World) {
        self.observe(world, true);
    }

    /// After a batch of pointer moves alone: only the focus is compared.
    pub(super) fn observe_pointer(&mut self, world: &World) {
        self.observe(world, false);
    }

    fn observe(&mut self, world: &World, full: bool) {
        self.history.observe(world, &self.tiling);
        let compare = self.on_event.is_some() || self.ipc.is_some();
        let followed_mouse = compare
            && self
                .followed
                .is_some_and(|id| self.tiling.focused_window(world) == Some(id));
        if full {
            self.observer
                .observe(world, &self.tiling, followed_mouse, compare);
        } else {
            self.observer
                .observe_pointer(world, &self.tiling, followed_mouse);
        }
        // Taken out to be read along with the observer, then given back to keep
        // its room.
        let mut events = std::mem::take(&mut self.observer.events);
        let mut items = Vec::new();
        // Nobody subscribed: the events are numbered, so `seq` goes on, but no
        // DTO is built for them, but for the displays the server follows.
        let wanted = self.ipc.as_ref().is_some_and(IpcSink::has_subscribers);
        for event in events.drain(..) {
            if let CoreEvent::WindowActive(Some(info), _) = &event
                && self.followed == Some(info.id)
            {
                self.followed = None;
            }
            if self.ipc.is_some() {
                self.seq += 1;
                if wanted || event.tracked_by_ipc() {
                    let wire = self.observer.wire_event(&event, world, &self.tiling);
                    items.extend(wire.map(|e| (self.seq, e)));
                }
            }
            if let Some(notify) = &self.on_event {
                notify(event);
            }
        }
        self.observer.events = events;
        let Some(ipc) = &self.ipc else {
            self.ready_owed = false;
            return;
        };
        if let (Some(first), Some(last)) = (items.first(), items.last()) {
            let (seq_from, seq_to) = (first.0, last.0);
            ipc.send(IpcFeed::Batch {
                seq_from,
                seq_to,
                events: items,
            });
        }
        if std::mem::take(&mut self.ready_owed) {
            // `state.reset` is an event of its own: numbered after the batch, so a
            // subscriber that already saw `seq` does not take it for a repeat.
            self.seq += 1;
            let state = self.ipc_state(world);
            ipc.send(IpcFeed::Ready {
                seq: self.seq,
                state,
            });
        }
    }

    /// After the batch's events, on the same feed: the states the IPC server asked
    /// for and the dispatches it waited for, numbered as the batch's last event.
    pub(super) fn answer_ipc(
        &self,
        world: &World,
        states: Vec<u64>,
        dispatched: Vec<super::ipc::Dispatched>,
    ) {
        let Some(ipc) = &self.ipc else {
            return;
        };
        let seq = self.seq;
        if !states.is_empty() {
            let state = self.ipc_state(world);
            for token in states {
                ipc.send(IpcFeed::StateReply {
                    token,
                    seq,
                    ready: state.ready,
                    state: state.clone(),
                });
            }
        }
        for d in dispatched {
            ipc.send(IpcFeed::DispatchReply {
                token: d.token,
                seq,
                effect: d.effect,
                ok: d.error.is_none(),
                error: d.error,
            });
        }
    }

    /// What the observer saw at the end of the last batch, numbered as its last
    /// event. The IPC server fills in the submap.
    pub(super) fn ipc_state(&self, world: &World) -> meguri_ipc::StateDto {
        let mut state = self.observer.ipc_state(world, &self.tiling, "");
        state.ready = self.ready;
        state.seq = self.seq;
        state
    }

    pub(super) fn update_keys(&self, world: &World) {
        let active = world.is_synced()
            && world
                .frontmost()
                .is_some_and(|pid| self.tiling.in_scope(world, pid));
        self.handles.keys_active.store(active, Ordering::Relaxed);
    }

    /// Commands and drags wait, rather than act on a layout about to change. Of the
    /// drags, the moves in a row keep only the last; with `drags` `None` they are
    /// dropped.
    pub(super) fn defer(
        &mut self,
        mut commands: Vec<(Command, Option<WindowId>)>,
        drags: Option<Vec<Drag>>,
    ) {
        self.early.append(&mut commands);
        for drag in drags.into_iter().flatten() {
            match (self.early_drags.last_mut(), drag) {
                (Some(last @ Drag::Move(_)), Drag::Move(_)) => *last = drag,
                _ => self.early_drags.push(drag),
            }
        }
    }

    /// Lays out and places what the batch changed. Returns how long that took, or
    /// `None` if nothing was due: pointer moves alone wait for the drag's pace
    /// ([`DRAG_PACE`]).
    pub(super) fn tile(
        &mut self,
        scene: &Scene<'_>,
        changes: &[Change],
        mut commands: Vec<(Command, Option<WindowId>)>,
        mut drags: Vec<Drag>,
        actions: &mut Vec<Action>,
    ) -> Option<Duration> {
        let world = scene.world;
        commands.splice(0..0, self.early.drain(..));
        drags.splice(0..0, self.early_drags.drain(..));
        let begin = Instant::now();
        let mut pass = Pass {
            relayout: std::mem::take(&mut self.reconfigured)
                || changes.iter().any(Change::lays_out),
            ..Pass::default()
        };
        if commands.is_empty() && drags.iter().all(|d| matches!(d, Drag::Move(_))) {
            if let Some(&Drag::Move(at)) = drags.last() {
                self.drag_to = Some(at);
            }
            let drag_due = self.drag_wake(begin).is_some_and(|at| at <= begin);
            if !pass.relayout && !self.placer.due(begin) && !drag_due {
                return None;
            }
        }
        if !commands.is_empty() || !drags.is_empty() {
            // Commands act on the layout the user sees, so bring it up to date first.
            self.tiling.update(world);
            pass.relayout = false;
        }
        self.run_commands(world, commands, &mut pass, actions);
        self.run_drags(scene, &drags, &mut pass, actions);
        if self.follow_drag(world, Instant::now(), false, scene.borders, actions) {
            pass.relayout = true;
        }
        let pids = self.pids(world, scene.own_windows);
        if pass.relayout {
            self.tiling.update(world);
        }
        // The focus the rules want: back from a window opened quietly, or to one
        // opened behind in a workspace switched to. Not over a focus a command of
        // this batch gave.
        if let Some(id) = self.tiling.take_focus()
            && !pass.commanded_focus
        {
            self.focus(world, id, actions);
        }
        self.switch(world, scene.borders, actions);
        // A window that just joined a tape is told the narrowest its app goes; its
        // column widens before it is first placed.
        self.report_min_widths(world);
        if std::mem::take(&mut self.reconfigured) {
            self.tiling.update(world);
        }
        if let Some(at) = self.tiling.take_warp(world)
            && (!self.warps || display::warp_pointer(CGPoint::new(at.x, at.y)))
        {
            actions.push(Action::Warped(at));
        }
        // Where a swipe landed, once its column is laid out there.
        if let Some(id) = self.swipe_warp.take()
            && let Some(hint) = self.tiling.scroll_hints().get(&id)
            && !self.tiling.is_viewport_offscreen(id)
        {
            let at = hint.logical.center();
            if !self.warps || display::warp_pointer(CGPoint::new(at.x, at.y)) {
                actions.push(Action::Warped(at));
            }
        }
        self.place(scene, &pids, pass.released, actions);
        Some(begin.elapsed())
    }

    /// A command acts on what the ones before it in this batch left: a window a
    /// switch just parked takes none.
    fn run_commands(
        &mut self,
        world: &World,
        commands: Vec<(Command, Option<WindowId>)>,
        pass: &mut Pass,
        actions: &mut Vec<Action>,
    ) {
        // The window a command of this batch focused: the world hears of it only
        // after the batch, and a command after it acts on it.
        let mut pending_focus: Option<WindowId> = None;
        for (command, subject) in commands {
            self.catch_up(world, pass);
            // Floating or tiling a window ends its drag first, as in Hyprland.
            if matches!(command, Command::Float(_))
                && let Some(ended) = self.end_drag(world, actions)
            {
                pass.released = Some(ended);
                self.tiling.update(world);
            }
            let target = subject.or_else(|| {
                pending_focus
                    .filter(|_| acts_on_focused(command))
                    .filter(|&id| !self.tiling.focus_elsewhere(world, id))
            });
            let effect = self.tiling.command(world, command, target);
            actions.push(Action::Command {
                command,
                subject,
                effect,
            });
            let to_focus = match effect {
                Effect::Relayout => {
                    pass.moved();
                    None
                }
                Effect::Switched(None) => {
                    pass.moved();
                    pending_focus = None;
                    None
                }
                Effect::Switched(Some(id)) => {
                    pass.moved();
                    Some(id)
                }
                Effect::FocusAndRelayout(id) => {
                    pass.moved();
                    Some(id)
                }
                Effect::Focus(id) => Some(id),
                Effect::None => None,
            };
            if let Some(id) = to_focus {
                self.focus(world, id, actions);
                pass.commanded_focus = true;
                pending_focus = Some(id);
            }
        }
    }

    fn run_drags(
        &mut self,
        scene: &Scene<'_>,
        drags: &[Drag],
        pass: &mut Pass,
        actions: &mut Vec<Action>,
    ) {
        let world = scene.world;
        for &drag in drags {
            self.catch_up(world, pass);
            match drag {
                Drag::Press(grab, at) => {
                    self.plain_press = None;
                    if let Some(ended) = self.end_drag(world, actions) {
                        pass.released = Some(ended);
                        self.tiling.update(world);
                    }
                    let own = std::process::id() as i32;
                    let began = skylight::window_at(scene.cid, CGPoint::new(at.x, at.y), own)
                        .map(WindowId)
                        .filter(|&id| self.tiling.begin_drag(world, grab, id, at));
                    actions.push(Action::DragBegan(grab, began));
                }
                Drag::PlainPress(at) => {
                    if let Some(ended) = self.end_drag(world, actions) {
                        pass.released = Some(ended);
                        self.tiling.update(world);
                    }
                    self.plain_press = Some(at);
                }
                Drag::Move(at) => {
                    // A plain press the tap held back is a drag's of a tile only
                    // once the pointer has moved: until then it is still a click that
                    // may go to the app.
                    if let Some(from) = self.plain_press.take()
                        && from != at
                    {
                        self.plain_began(scene, from, at, actions);
                    }
                    self.drag_to = Some(at);
                }
                Drag::Release(at) => {
                    // Let go without moving: never a tile's, so nothing began.
                    self.plain_press = None;
                    if self.tiling.dragging().is_some() {
                        self.drag_to = Some(at);
                        if self.follow_drag(world, Instant::now(), true, scene.borders, actions) {
                            pass.moved();
                        }
                    }
                    if let Some(ended) = self.end_drag(world, actions) {
                        pass.released = Some(ended);
                        // A window let go of joins its tree or workspace there.
                        if ended.1 == Grab::Move {
                            pass.moved();
                        }
                    }
                }
            }
        }
    }

    /// A plain press at `from` is the pointer's first move to `at`: the tile it takes
    /// hold of is the one at `from`, and the drag began there (not where the pointer
    /// has got to, which would shift a resize by the drag's slop).
    fn plain_began(
        &mut self,
        scene: &Scene<'_>,
        from: Point,
        at: Point,
        actions: &mut Vec<Action>,
    ) {
        let own = std::process::id() as i32;
        let under = skylight::window_at(scene.cid, CGPoint::new(from.x, from.y), own).map(WindowId);
        self.plain_began_under(scene, from, at, under, actions);
    }

    /// [`Tiler::plain_began`] with what WindowServer found at the press given, so a
    /// test can hand it the answer it cannot ask for.
    fn plain_began_under(
        &mut self,
        scene: &Scene<'_>,
        from: Point,
        at: Point,
        under: Option<WindowId>,
        actions: &mut Vec<Action>,
    ) {
        let world = scene.world;
        let take = self
            .tiling
            .plain_grabs(world, from)
            .into_iter()
            .find(|g| self.press_is_a_tile(world, g.id, under));
        let Some(grab) = take else {
            return;
        };
        let grab_kind = match grab.kind {
            meguri_core::PlainKind::Move => Grab::Move,
            meguri_core::PlainKind::Resize(_) => Grab::Resize,
        };
        let began = self
            .tiling
            .begin_plain_drag(world, grab.id, grab.kind, from)
            .then_some(grab.id);
        if began.is_none() {
            return;
        }
        self.drag_to = Some(at);
        actions.push(Action::DragBegan(grab_kind, began));
    }

    /// Whether a plain press over `id`'s grab belongs to that tile rather than to
    /// another window.
    ///
    /// In the gap between two tiles there is no window of ours: WindowServer finds
    /// the desktop (a level at or below 0), or nothing, so a press there is the
    /// tile's. It is another window's when WindowServer finds one of ours that is
    /// not `id` (a floating window over it, another tile whose edge is not the one
    /// grabbed), or a window of ours that is no tile at all (a menu, the Dock).
    ///
    /// A window WindowServer finds but has no alpha for is passed over, exactly as
    /// the tap's list leaves it out ([`Window::takes_a_press`]): taken for another
    /// window's here, the grab would never begin, and the tap has already swallowed
    /// the press, so it would not reach the app either.
    fn press_is_a_tile(&self, world: &World, id: WindowId, under: Option<WindowId>) -> bool {
        let Some(under) = under.filter(|&u| u != id) else {
            return true;
        };
        match world.window(under) {
            Some(w) if !w.takes_a_press() => true,
            Some(w) => {
                !self.tiling.in_scope(world, w.pid)
                    || !(self.tiling.is_tiled(under) || self.tiling.workspace_of(under).is_some())
            }
            // Not a window we track (the desktop, a menu bar item): not a tile's
            // press either, but no tile of ours is denied by it.
            None => true,
        }
    }

    fn catch_up(&mut self, world: &World, pass: &mut Pass) {
        if std::mem::take(&mut pass.stale) {
            self.tiling.update(world);
        }
    }

    /// Slides the workspaces switched. A special workspace opened comes in front of
    /// the numbered one under it before its windows come back from their corner, so
    /// they show over it at once (and the pinned windows over them).
    fn switch(&mut self, world: &World, companions: &impl Companions, actions: &mut Vec<Action>) {
        let switches = self.tiling.take_switches();
        for shift in self.tiling.take_shifts() {
            self.slide(world, shift);
        }
        self.slide_specials(world, &switches);
        for switch in &switches {
            if let Switch::Shown(_, ws) = switch
                && ws.as_special().is_some()
            {
                let raise: Vec<_> = self
                    .tiling
                    .special_windows(*ws)
                    .into_iter()
                    .map(|id| (id, companions.companion(id)))
                    .collect();
                self.placer.raise_all(&raise);
            }
        }
        actions.extend(switches.into_iter().map(Action::Workspace));
    }

    fn place(
        &mut self,
        scene: &Scene<'_>,
        pids: &[i32],
        released: Option<(WindowId, Grab)>,
        actions: &mut Vec<Action>,
    ) {
        let (follow, dropped) = follow(self.tiling.dragging(), self.tiling.carrying(), released);
        // A swipe follows the fingers unless a drag is shown.
        let follow = match (follow, self.swiping()) {
            (Follow::No, Some(ws)) => Follow::Scroll(ws),
            (follow, _) => follow,
        };
        let mut placed = Vec::new();
        self.placer.apply(
            Placing {
                world: scene.world,
                targets: self.tiling.targets(),
                pids,
                apps: scene.apps,
                companions: scene.borders,
                now: Instant::now(),
                follow,
                dropped,
                press: self.press(),
                scroll_hints: self.tiling.scroll_hints(),
                cameras: self.tiling.scrolling_cameras(),
            },
            &mut placed,
        );
        self.take_placed(scene.world, placed, actions);
        // Where a plain left press takes hold of a tile, decided before the tap needs
        // it: the core does not run while the tap holds a press back.
        self.handles
            .plain
            .set(self.tiling.plain_targets(scene.world));
        // Show a drag's step now rather than at the next display frame.
        self.show_drag = matches!(follow, Follow::Drag | Follow::Move(_));
    }

    /// As Hyprland's `workspaces` animations move the workspaces.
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

    /// As Hyprland's `specialWorkspace` animations move them. A special workspace
    /// closed for another takes the style of the one opening.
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

    fn drag_wake(&self, now: Instant) -> Option<Instant> {
        self.drag_to?;
        Some(self.dragged_at.map_or(now, |at| at + DRAG_PACE))
    }

    /// A layout asked for outside a batch (a swipe ending, a click on a column
    /// partly in view) is due at once.
    pub(super) fn wake(&self, now: Instant) -> Option<Instant> {
        self.placer
            .next_wake(now)
            .into_iter()
            .chain(self.drag_wake(now))
            .chain(self.reconfigured.then_some(now))
            .chain(self.expiry())
            .min()
    }

    pub(super) fn due(&self, now: Instant) -> bool {
        self.reconfigured
            || self.placer.due(now)
            || self.drag_wake(now).is_some_and(|at| at <= now)
            || self.expiry().is_some_and(|at| at <= now)
    }

    /// The borders could not be shown: none is drawn around the windows.
    pub(super) fn no_borders(&mut self) {
        self.border_width = Some(0.0);
    }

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

    fn end_drag(&mut self, world: &World, actions: &mut Vec<Action>) -> Option<(WindowId, Grab)> {
        self.drag_to = None;
        self.dragged_at = None;
        let (id, grab) = self.tiling.end_drag(world)?;
        actions.push(Action::DragEnded(id, grab));
        Some((id, grab))
    }

    /// Whether a frame is to be shown now: a drag's step, a frame due, or a window
    /// resized while held.
    pub(super) fn take_frame_owed(&mut self, world: &World, now: Instant) -> bool {
        std::mem::take(&mut self.show_drag)
            || self.placer.frame_due(now)
            || self
                .placer
                .held_resized(|id| world.window(id).map(|w| w.frame))
    }

    pub(super) fn show_frame(
        &mut self,
        world: &World,
        at: Instant,
        companions: &mut impl Companions,
    ) {
        let press = self.press();
        let frame = |id| world.window(id).map(|w: &Window| w.frame);
        self.placer.frame(at, press, frame, companions);
    }

    /// Calls `on_start` after the first layout, and saves the layout after each one
    /// (but the one of a batch that quits, which [`Tiler::stop`] saves, and those
    /// during a swipe: the one as it ends saves it once).
    pub(super) fn laid_out(&mut self, world: &World, quitting: bool) {
        if let Some(start) = self.on_start.take() {
            start();
        }
        if !std::mem::replace(&mut self.ready, true) {
            self.ready_owed = true;
        }
        self.sync_scroll_tap(world);
        if self.saves_layout(quitting)
            && let Some(saver) = self.saver.as_mut()
        {
            saver.update(&self.tiling, world);
        }
    }

    /// Whether a layout just done is saved: not as the batch quits, nor during a
    /// swipe, whose end (or abandon) lays out and saves once more.
    pub(super) fn saves_layout(&self, quitting: bool) -> bool {
        !quitting && self.gesture.is_none()
    }

    /// Nothing is placed from now on. Returns how many windows go back from where
    /// they are parked.
    pub(super) fn stop(&mut self, world: &World, code: i32) -> usize {
        let targets = if world.is_synced() {
            if let Some(saver) = self.saver.as_mut() {
                saver.finish(&self.tiling, world);
            }
            self.tiling.unparked(world)
        } else {
            Vec::new()
        };
        let count = targets.len();
        self.stopping = Some((targets, code));
        count
    }

    /// Whether the bridge thread is to exit the process, once it put the windows back.
    pub(super) fn hand_exit_to_bridge(&mut self) -> bool {
        self.stopping
            .take()
            .is_some_and(|(targets, code)| self.placer.quit(&targets, code))
    }

    /// The pointer while the left button is held for someone else's drag.
    fn press(&self) -> Option<Point> {
        if self.handles.left_ours.load(Ordering::Acquire) {
            return None;
        }
        input::left_button_press().map(|p| Point { x: p.x, y: p.y })
    }

    /// With `own`, this process too: the bridge shows its borders and stand-ins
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

/// A resize drag is only shown until it ends; then the windows go there at once.
/// The window a move lets go of (the second value) goes to its target from where it
/// is shown, also when a drag began in the same batch.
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

/// Whether a command with no subject acts on the focused window. The ones of a
/// workspace or a display go by the focused display instead.
fn acts_on_focused(command: Command) -> bool {
    !matches!(
        command,
        Command::Workspace(_)
            | Command::WorkspaceHere(_)
            | Command::ToggleSpecial(_)
            | Command::FocusMonitor(_)
            | Command::MoveWorkspace { .. }
            | Command::SwapMonitors(..)
    )
}
