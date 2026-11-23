//! Workspaces, their dwindle trees and floating windows, laid out over the displays:
//! [`Tiling::update`] turns the observed [`World`] into [`Target`]s, and
//! [`Tiling::command`] carries out the user's commands.
//!
//! Displays are known by their UUID ([`Monitor`]), so that a display unplugged and
//! plugged back gets its workspaces back, whatever ids and Spaces it comes back with.

mod drag;
mod floating;
mod focus;
mod monitor;
mod navigate;
mod query;
mod reserve;
mod rules;
mod session;
mod types;
mod workspaces;

#[cfg(test)]
mod tests;

pub use reserve::{
    Insets, MIN_HEIGHT, MIN_WIDTH, MonitorReserve, ReservedMap, WorkArea, work_area,
};
pub use rules::class_of;
pub use types::{
    Binding, Command, Effect, Grab, MonitorSettings, PointerSource, Scope, Settings, Shift,
    SpecialSettings, Switch, Target, TilingConfig, Toggle, WorkspaceParse, WorkspaceRef,
};
pub use workspaces::resolve_workspace;

use self::drag::DragState;
use self::floating::{Floats, Restore, parked};
use self::focus::FocusState;
use self::monitor::Warp;
use self::rules::Rules;
use self::session::Saved;
use crate::border::outset;
use crate::event::{Monitor, SpaceId, WindowId};
use crate::geometry::{Point, Rect};
use crate::layout::{Direction, Dwindle, Gaps, InsertOptions, LayoutCommand};
use crate::monitor::MonitorRef;
use crate::rule::Screen;
use crate::workspace::{Special, Workspace, hidden};
use crate::world::World;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Debug, Default)]
struct Tree {
    dwindle: Dwindle,
}

struct Pointer(PointerSource);

impl std::fmt::Debug for Pointer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pointer")
    }
}

#[derive(Debug)]
pub struct Tiling {
    scope: Scope,
    settings: Settings,
    config: TilingConfig,
    says: rules::Says,
    /// Kept apart from the configuration, which a reload replaces: reservations come
    /// from IPC clients, not from it. Shared with [`Tiling::surfaces`] iterators.
    reserved: Arc<ReservedMap>,
    rules: Rules,
    trees: BTreeMap<Workspace, Tree>,
    placed: BTreeMap<WindowId, Workspace>,
    floating: BTreeMap<WindowId, Workspace>,
    away: BTreeMap<WindowId, Workspace>,
    /// What the user chose for a window over what it would be: floated, tiled,
    /// pinned (pinned only while floating).
    floated: BTreeSet<WindowId>,
    tiled: BTreeSet<WindowId>,
    pinned: BTreeSet<WindowId>,
    floats: Floats,
    homes: BTreeMap<Workspace, Monitor>,
    shown: BTreeMap<Monitor, u8>,
    special: BTreeMap<Monitor, Special>,
    laid: Vec<Screen>,
    rebind: bool,
    focused: Option<Monitor>,
    remembered: BTreeMap<Monitor, u8>,
    returns: BTreeMap<Workspace, Monitor>,
    /// Special workspaces open that had windows at the last update, and the Space of
    /// their display then: one does not close on empty when its display went to
    /// another Space (whose windows leave as it is left).
    filled: BTreeMap<Workspace, Option<SpaceId>>,
    recent: BTreeMap<Workspace, WindowId>,
    /// Hyprland's `preselect`, per workspace: kept apart from the trees, so that one
    /// set on an empty workspace lasts until a window splits another there.
    preselect: BTreeMap<Workspace, Direction>,
    focus: FocusState,
    drag: DragState,
    saved: Saved,
    warp: Option<Warp>,
    parked: BTreeSet<WindowId>,
    /// How much higher than a bottom corner each window's app lifted it when parked
    /// ([`crate::workspace::lift`]).
    lifts: BTreeMap<WindowId, f64>,
    switches: Vec<Switch>,
    shifts: Vec<Shift>,
    targets: Vec<Target>,
    pointer: Pointer,
    /// An update has run: windows seen at the first were open before MeguriWM
    /// started, and their rules switch nothing.
    updated: bool,
    scratch: Scratch,
}

/// Reused per update.
#[derive(Debug, Default)]
struct Scratch {
    frames: Vec<(WindowId, Rect)>,
    others: Vec<Rect>,
    hidden: Vec<(Workspace, Gaps)>,
}

impl Tiling {
    pub fn new(scope: Scope, settings: Settings) -> Self {
        Self {
            scope,
            settings,
            config: TilingConfig::default(),
            says: rules::Says::default(),
            reserved: Arc::default(),
            rules: Rules::default(),
            trees: BTreeMap::new(),
            placed: BTreeMap::new(),
            floating: BTreeMap::new(),
            away: BTreeMap::new(),
            floated: BTreeSet::new(),
            tiled: BTreeSet::new(),
            pinned: BTreeSet::new(),
            floats: Floats::default(),
            homes: BTreeMap::new(),
            shown: BTreeMap::new(),
            special: BTreeMap::new(),
            laid: Vec::new(),
            rebind: false,
            focused: None,
            remembered: BTreeMap::new(),
            returns: BTreeMap::new(),
            filled: BTreeMap::new(),
            recent: BTreeMap::new(),
            preselect: BTreeMap::new(),
            focus: FocusState::default(),
            drag: DragState::default(),
            saved: Saved::default(),
            warp: None,
            parked: BTreeSet::new(),
            lifts: BTreeMap::new(),
            switches: Vec::new(),
            shifts: Vec::new(),
            targets: Vec::new(),
            pointer: Pointer(Box::new(|| None)),
            updated: false,
            scratch: Scratch::default(),
        }
    }

    /// Takes the whole configuration: different bindings are applied again at the
    /// next update. The same ones are not, so the workspaces stay where they are
    /// when only something else changes.
    pub fn configure(&mut self, config: TilingConfig) {
        if self.config.bindings != config.bindings {
            self.rebind = true;
        }
        self.says = rules::Says::of(&config.window_rules);
        self.config = config;
    }

    pub fn config(&self) -> &TilingConfig {
        &self.config
    }

    pub fn monitor_settings(&self) -> MonitorSettings {
        self.config.monitors
    }

    pub fn update(&mut self, world: &World) -> &[Target] {
        self.floated.retain(|id| world.window(*id).is_some());
        self.tiled.retain(|id| world.window(*id).is_some());
        self.away.retain(|id, _| world.window(*id).is_some());
        self.sync_monitors(world);
        if !self.saved.windows.is_empty() {
            self.take_up_saved(world);
        }
        self.map_new(world);
        self.note_float_sizes(world);
        let gone: Vec<WindowId> = self
            .placed
            .keys()
            .copied()
            .filter(|&id| !self.wants_tile(world, id))
            .collect();
        for id in gone {
            let Some(ws) = self.placed.remove(&id) else {
                continue;
            };
            if let Some(tree) = self.trees.get_mut(&ws) {
                tree.dwindle.remove(id);
            }
            if self.wants_float(world, id) {
                self.floating.insert(id, ws);
            } else if world.window(id).is_some() {
                self.away.insert(id, ws);
            }
        }
        let stale: Vec<WindowId> = self
            .floating
            .keys()
            .copied()
            .filter(|&id| !self.wants_float(world, id) && !self.wants_tile(world, id))
            .collect();
        for id in stale {
            if let Some(ws) = self.floating.remove(&id)
                && world.window(id).is_some()
            {
                self.away.insert(id, ws);
            }
        }
        let focused = world.focused_window();
        let new: Vec<WindowId> = world
            .windows()
            .map(|w| w.id)
            .filter(|id| !self.placed.contains_key(id) && self.wants_tile(world, *id))
            .collect();
        // New windows split the active window. macOS focuses a window as it opens,
        // so when the focused window is one of them, the active window is the one
        // focused before (Hyprland focuses a new window after it is inserted).
        let active = match focused {
            Some(f) if new.contains(&f) => self.focus.seen,
            f => f,
        };
        // A new window joining a tree being rebuilt waits until the windows of its
        // shape are where it has them, then goes in as it would anyway.
        let mut strangers = Vec::new();
        for id in new {
            self.pinned.remove(&id);
            let ws = match self.floating.remove(&id) {
                Some(ws) => ws,
                None => {
                    let Some(frame) = world.window(id).map(|w| w.frame) else {
                        continue;
                    };
                    let Some(ws) = self.arriving(world, id, frame) else {
                        continue;
                    };
                    ws
                }
            };
            if self.saved.shapes.get(&ws).is_some_and(|s| !s.contains(id)) {
                strangers.push((ws, id));
                continue;
            }
            self.insert(world, ws, id, active, None);
            self.arrived(world, id);
        }
        if !self.saved.shapes.is_empty() {
            self.reshape();
        }
        for (ws, id) in strangers {
            self.saved.shapes.remove(&ws);
            self.insert(world, ws, id, active, None);
            self.arrived(world, id);
        }
        let new: Vec<(WindowId, Rect)> = world
            .windows()
            .filter(|w| {
                !self.placed.contains_key(&w.id)
                    && !self.floating.contains_key(&w.id)
                    && self.wants_float(world, w.id)
            })
            .map(|w| (w.id, w.frame))
            .collect();
        let mut fresh = Vec::new();
        for (id, frame) in new {
            let away = self.away.contains_key(&id);
            if let Some(ws) = self.arriving(world, id, frame) {
                self.floating.insert(id, ws);
                self.arrived(world, id);
                if !away {
                    fresh.push(id);
                }
            }
        }
        self.follow_displays(world, &fresh);
        let waiting: Vec<WindowId> = self
            .rules
            .arrivals
            .keys()
            .copied()
            .filter(|id| self.floating.contains_key(id))
            .collect();
        for id in waiting {
            self.place_arrived(world, id);
        }
        let (floating, away) = (&self.floating, &self.away);
        self.floats
            .restore
            .retain(|id, _| floating.contains_key(id) || away.contains_key(id));
        // Only floating windows stay pinned, as in Hyprland: one tiled is unpinned.
        self.pinned
            .retain(|id| floating.contains_key(id) || away.contains_key(id));
        self.floats
            .resized
            .retain(|id, _| floating.contains_key(id));
        self.drop_lost_carry();
        self.follow_focus(world, focused);
        self.updated = true;
        self.focus.seen = focused;
        self.close_emptied(world);
        self.trees.retain(|_, t| !t.dwindle.is_empty());
        self.forget_empty(world);
        self.lay_out(world);
        &self.targets
    }

    fn insert(
        &mut self,
        world: &World,
        ws: Workspace,
        id: WindowId,
        active: Option<WindowId>,
        at: Option<Point>,
    ) {
        let opts = InsertOptions {
            near: active,
            pointer: at,
            ..InsertOptions::default()
        };
        self.insert_with(world, ws, id, opts);
    }

    /// A preselect of the workspace is used up by the split it makes, unless
    /// `dwindle.permanent_direction_override`; a direction given in `opts` leaves
    /// it alone.
    fn insert_with(&mut self, world: &World, ws: Workspace, id: WindowId, mut opts: InsertOptions) {
        let area = self.area_of_ws(world, ws);
        // As Hyprland's dwindle, the boxes of the layout so far decide where the
        // window goes: their gaps do not count it yet.
        let gaps = self.gaps_of(ws);
        let mut used_preselect = false;
        if opts.override_dir.is_none() {
            opts.override_dir = self.preselect.get(&ws).copied();
            used_preselect = opts.override_dir.is_some();
        }
        let tree = self.trees.entry(ws).or_default();
        opts.pointer = match area {
            Some(_) if !tree.dwindle.is_empty() => opts.pointer.or_else(|| (self.pointer.0)()),
            _ => None,
        };
        let area = area.unwrap_or_default();
        let split = tree
            .dwindle
            .insert(id, opts, area, gaps, &self.config.dwindle);
        if split && used_preselect && !self.config.dwindle.permanent_direction_override {
            self.preselect.remove(&ws);
        }
        self.placed.insert(id, ws);
    }

    fn lay_out(&mut self, world: &World) {
        self.targets.clear();
        self.parked.clear();
        self.lifts.retain(|id, _| world.window(*id).is_some());
        let displays = world.displays();
        let carried = self.carried(world);
        let mut back = Vec::new();
        let mut anchors = std::mem::take(&mut self.floats.anchors);
        anchors.clear();
        for (d, area) in self.surfaces(displays) {
            let m = d.monitor;
            let origin = d.bounds.origin;
            let number = self.shown(m);
            let special = self.open_special(m);
            let shown = move |ws: &Workspace| match *ws {
                Workspace::Number(n) => Some(n) == number,
                Workspace::Special(s) => special == Some(s),
            };
            let open = special.map(Workspace::special);
            for ws in number.map(Workspace::numbered).into_iter().chain(open) {
                let gaps = self.gaps_of(ws);
                if let Some(tree) = self.trees.get_mut(&ws) {
                    tree.dwindle.sync_splits(area, gaps, &self.config.dwindle);
                    self.scratch.frames.clear();
                    tree.dwindle
                        .layout(area, gaps, &self.config.dwindle, &mut self.scratch.frames);
                    push_tiles(
                        world,
                        &self.scratch.frames,
                        self.settings.border,
                        &mut self.targets,
                    );
                }
            }
            self.scratch.others.clear();
            self.scratch
                .others
                .extend(displays.iter().filter(|o| o.id != d.id).map(|o| o.bounds));
            // Hidden workspaces keep the orientations they would be laid out with, for
            // a reload of the configuration and for the session.
            let mut hidden_here = std::mem::take(&mut self.scratch.hidden);
            hidden_here.clear();
            hidden_here.extend(
                self.trees
                    .keys()
                    .filter(|ws| self.homes.get(ws) == Some(&m) && !shown(ws))
                    .map(|&ws| (ws, self.gaps_of(ws))),
            );
            for &(ws, gaps) in &hidden_here {
                if let Some(tree) = self.trees.get_mut(&ws) {
                    tree.dwindle.sync_splits(area, gaps, &self.config.dwindle);
                }
            }
            self.scratch.hidden = hidden_here;
            for (ws, tree) in &self.trees {
                if self.homes.get(ws) != Some(&m) || shown(ws) {
                    continue;
                }
                for id in tree.dwindle.windows() {
                    if let Some(w) = world.window(id) {
                        self.targets.push(Target {
                            id,
                            pid: w.pid,
                            frame: parked(
                                id,
                                w.frame,
                                d,
                                displays,
                                &self.scratch.others,
                                &mut self.lifts,
                            ),
                        });
                        self.parked.insert(id);
                    }
                }
            }
            for (&id, &ws) in &self.floating {
                if self.homes.get(&ws) != Some(&m) || carried.is_some_and(|(c, _)| c == id) {
                    continue;
                }
                let Some(w) = world.window(id) else {
                    continue;
                };
                let in_corner = hidden(w.frame, displays);
                // A pinned window shows whatever workspace it is in, as in Hyprland.
                if shown(&ws) || self.pinned.contains(&id) {
                    if !in_corner && d.bounds.contains(w.frame.center()) {
                        anchors.insert(id, w.frame.offset(-origin.x, -origin.y));
                    }
                    // Back to where it was while it is still in its corner; then it is
                    // left alone.
                    let Some(r) = self.floats.restore.get_mut(&id) else {
                        if let Some(r) = self.floats.resized.get_mut(&id) {
                            if r.follow(w.frame) {
                                self.targets.push(Target {
                                    id,
                                    pid: w.pid,
                                    frame: r.frame,
                                });
                            } else {
                                self.floats.resized.remove(&id);
                            }
                        }
                        continue;
                    };
                    if in_corner {
                        r.seen_parked = true;
                        self.targets.push(Target {
                            id,
                            pid: w.pid,
                            frame: r.frame.offset(origin.x, origin.y),
                        });
                    } else if r.seen_parked {
                        back.push(id);
                    }
                    continue;
                }
                self.floats.resized.remove(&id);
                if in_corner {
                    if let Some(r) = self.floats.restore.get_mut(&id) {
                        r.seen_parked = true;
                    }
                } else if !self.floats.restore.get(&id).is_some_and(|r| r.given) {
                    self.floats.restore.insert(
                        id,
                        Restore {
                            frame: w.frame.offset(-origin.x, -origin.y),
                            seen_parked: false,
                            given: false,
                        },
                    );
                }
                self.targets.push(Target {
                    id,
                    pid: w.pid,
                    frame: parked(
                        id,
                        w.frame,
                        d,
                        displays,
                        &self.scratch.others,
                        &mut self.lifts,
                    ),
                });
                self.parked.insert(id);
            }
        }
        self.floats.anchors = anchors;
        for id in back {
            self.floats.restore.remove(&id);
        }
        if let Some((id, frame)) = carried
            && let Some(w) = world.window(id)
        {
            self.targets.push(Target {
                id,
                pid: w.pid,
                frame,
            });
        }
    }

    /// Where the parked windows go when MeguriWM stops: every hidden workspace laid
    /// out as if shown on its display (so windows of different workspaces overlap),
    /// and floating windows where they were. Only parked windows get a target.
    pub fn unparked(&self, world: &World) -> Vec<Target> {
        let mut out = Vec::new();
        let mut frames = Vec::new();
        for (d, area) in self.surfaces(world.displays()) {
            for (ws, tree) in &self.trees {
                if self.homes.get(ws) != Some(&d.monitor) || self.is_shown(*ws) {
                    continue;
                }
                frames.clear();
                tree.dwindle
                    .layout(area, self.gaps_of(*ws), &self.config.dwindle, &mut frames);
                push_tiles(world, &frames, self.settings.border, &mut out);
            }
        }
        for (&id, r) in &self.floats.restore {
            if let Some(&ws) = self.floating.get(&id)
                && let Some(w) = world.window(id)
                && let Some(o) = self.monitor_of(ws).and_then(|m| Self::origin(world, m))
            {
                out.push(Target {
                    id,
                    pid: w.pid,
                    frame: r.frame.offset(o.x, o.y),
                });
            }
        }
        out.retain(|t| self.parked.contains(&t.id));
        out
    }

    pub fn command(
        &mut self,
        world: &World,
        command: Command,
        subject: Option<WindowId>,
    ) -> Effect {
        match command {
            Command::Workspace(to) => return self.switch(world, to, subject),
            Command::WorkspaceHere(to) => return self.switch_here(world, to, subject),
            Command::ToggleSpecial(s) => return self.toggle_special(world, s, subject),
            Command::FocusMonitor(to) => {
                let Some(from) = self.command_monitor(world, subject) else {
                    return Effect::None;
                };
                return match self.resolve_monitor(world, from, to) {
                    Some(to) => self.focus_monitor(world, to),
                    None => Effect::None,
                };
            }
            Command::MoveWorkspace { workspace, to } => {
                return self.move_workspace_to(world, workspace, to, subject);
            }
            Command::SwapMonitors(a, b) => return self.swap_monitors(world, a, b, subject),
            Command::FocusWindow(id) => return self.focus_window(world, id),
            Command::Layout(LayoutCommand::Preselect(dir)) => {
                let ws = match subject {
                    Some(id) => self.workspace_of(id),
                    None => self
                        .command_monitor(world, None)
                        .and_then(|m| self.active(m)),
                };
                if let Some(ws) = ws {
                    match dir {
                        Some(d) => {
                            self.preselect.insert(ws, d);
                        }
                        None => {
                            self.preselect.remove(&ws);
                        }
                    }
                }
                return Effect::None;
            }
            _ => {}
        }
        // The focused window left on another display than the focused one (the
        // pointer, or `focusmonitor`, went to a display with no window): Hyprland has
        // no focused window then, so it is no subject. Focus in a direction goes on
        // from the focused display.
        let subject = subject.or_else(|| self.focused_window(world));
        if subject.is_none()
            && let Command::Focus(dir) = command
        {
            return match self.focused {
                Some(home) if self.config.monitors.direction_fallback => {
                    match self.resolve_monitor(world, home, MonitorRef::Direction(dir)) {
                        Some(next) => self.focus_monitor(world, next),
                        None => Effect::None,
                    }
                }
                _ => Effect::None,
            };
        }
        let Some(subject) = subject else {
            return Effect::None;
        };
        let subject = Some(subject);
        let before = subject.and_then(|id| self.placed.get(&id).copied());
        let effect = self.act(world, command, subject);
        if !matches!(effect, Effect::None | Effect::Focus(_)) {
            let after = subject.and_then(|id| self.placed.get(&id).copied());
            self.settle(before);
            self.settle(after);
        }
        effect
    }

    fn act(&mut self, world: &World, command: Command, subject: Option<WindowId>) -> Effect {
        let Some(subject) = subject else {
            return Effect::None;
        };
        let Some(window) = world.window(subject) else {
            return Effect::None;
        };
        if !self.in_scope(world, window.pid) || self.is_parked(subject) {
            return Effect::None;
        }
        match command {
            Command::Focus(dir) => self.focus_toward(world, subject, dir),
            Command::Move(dir) => self.move_toward(world, subject, dir),
            Command::MoveToMonitor { to, follow } => {
                let Some(from) = self
                    .workspace_of(subject)
                    .and_then(|ws| self.monitor_of(ws))
                else {
                    return Effect::None;
                };
                let Some(to) = self.resolve_monitor(world, from, to) else {
                    return Effect::None;
                };
                // The workspace shown there, as Hyprland's: not a special one open.
                match self.numbered(to) {
                    Some(ws) => self.move_to_workspace(world, subject, ws, follow),
                    None => Effect::None,
                }
            }
            Command::Swap(dir) => self.swap(world, subject, dir),
            Command::Float(toggle) => self.set_float(world, subject, window, toggle),
            Command::Pin(toggle) => self.set_pin(subject, toggle),
            Command::MoveToWorkspace { to, follow } => self.move_to(world, subject, to, follow),
            Command::Resize { x, y } => self.resize(world, subject, f64::from(x), f64::from(y)),
            Command::Layout(LayoutCommand::Preselect(_)) => unreachable!("handled above"),
            Command::Layout(cmd) => self.layout_command(world, subject, cmd),
            Command::Workspace(_)
            | Command::WorkspaceHere(_)
            | Command::ToggleSpecial(_)
            | Command::FocusMonitor(_)
            | Command::MoveWorkspace { .. }
            | Command::SwapMonitors(..)
            | Command::FocusWindow(_) => unreachable!("handled above"),
        }
    }
}

impl Tiling {
    /// The layout messages on the split above a tile.
    fn layout_command(&mut self, world: &World, subject: WindowId, cmd: LayoutCommand) -> Effect {
        let Some(&ws) = self.placed.get(&subject) else {
            return Effect::None;
        };
        let Some(area) = self.area_of_ws(world, ws) else {
            return Effect::None;
        };
        let gaps = self.gaps_of(ws);
        let cfg = &self.config.dwindle;
        let Some(tree) = self.trees.get_mut(&ws) else {
            return Effect::None;
        };
        let d = &mut tree.dwindle;
        let changed = match cmd {
            LayoutCommand::ToggleSplit => d.toggle_split(subject, area, gaps, cfg),
            LayoutCommand::SwapSplit => d.swap_split(subject),
            LayoutCommand::RotateSplit(turns) => d.rotate_split(subject, turns, area, gaps, cfg),
            LayoutCommand::SplitRatio { value, exact } => {
                d.split_ratio(subject, value.get(), exact, area, gaps, cfg)
            }
            LayoutCommand::MoveToRoot { unstable } => {
                d.move_to_root(subject, unstable, area, gaps, cfg)
            }
            LayoutCommand::Preselect(_) => false,
        };
        if changed {
            Effect::Relayout
        } else {
            Effect::None
        }
    }
}

fn push_tiles(world: &World, frames: &[(WindowId, Rect)], border: f64, out: &mut Vec<Target>) {
    for &(id, frame) in frames {
        if let Some(w) = world.window(id) {
            out.push(Target {
                id,
                pid: w.pid,
                frame: outset(frame, -border),
            });
        }
    }
}
