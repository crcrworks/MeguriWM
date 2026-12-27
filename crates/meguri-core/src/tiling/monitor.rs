//! Displays: which workspace each shows, focus across them, and what happens to
//! workspaces and floating windows as displays come and go.

use super::Tiling;
use super::floating::{Resized, Restore, kept_in};
use super::types::{Effect, Switch, WorkspaceRef};
use crate::event::{Display, Monitor, WindowId};
use crate::geometry::{Point, Rect};
use crate::monitor::{self, MonitorRef};
use crate::rule::Screen;
use crate::workspace::{self, Workspace, display_at, hidden};
use crate::world::World;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug)]
pub(super) enum Warp {
    At(Point),
    /// The centre of a window, where it is laid out once the commands are done.
    Window(WindowId),
}

impl Tiling {
    pub(super) fn monitor_at(&self, world: &World, frame: Rect) -> Option<Monitor> {
        let d = display_at(world.displays(), frame)?;
        self.area_of(world, d.monitor).map(|_| d.monitor)
    }

    pub(super) fn monitor_near(&self, world: &World, at: Point) -> Option<Monitor> {
        let surfaces: Vec<&Display> = self.surfaces(world.displays()).map(|(d, _)| d).collect();
        monitor::monitor_near(&surfaces, at)
    }

    pub(super) fn home_for(&mut self, world: &World, ws: Workspace, fallback: Monitor) -> Monitor {
        if let Some(m) = self.monitor_of(ws) {
            return m;
        }
        let m = self.bound_monitor(world, ws).unwrap_or(fallback);
        self.homes.insert(ws, m);
        m
    }

    fn bound_monitor(&self, world: &World, ws: Workspace) -> Option<Monitor> {
        self.config
            .bindings
            .iter()
            .filter(|b| b.workspace == ws)
            .find_map(|b| self.monitor_named(world, b.monitor))
    }

    /// A rule binds `ws` to a display other than `m`, and that display is here to
    /// take it: what `m` showed before it went away is not restored to it.
    fn bound_elsewhere(&self, world: &World, ws: Workspace, m: Monitor) -> bool {
        ws.number().is_some() && self.bound_monitor(world, ws).is_some_and(|o| o != m)
    }

    pub(super) fn monitor_named(&self, world: &World, selector: MonitorRef) -> Option<Monitor> {
        let surfaces: Vec<&Display> = self.surfaces(world.displays()).map(|(d, _)| d).collect();
        monitor::monitor_named(&surfaces, selector)
    }

    pub(super) fn resolve_monitor(
        &self,
        world: &World,
        from: Monitor,
        selector: MonitorRef,
    ) -> Option<Monitor> {
        let surfaces: Vec<&Display> = self.surfaces(world.displays()).map(|(d, _)| d).collect();
        match selector {
            MonitorRef::Current => Some(from),
            // From the display even if it is not laid out.
            MonitorRef::Direction(dir) => {
                monitor::monitor_toward(Self::display(world, from)?, dir, &surfaces)
            }
            _ => monitor::resolve_monitor(&surfaces, Some(from), selector),
        }
    }

    pub(super) fn sync_monitors(&mut self, world: &World) {
        let laid = self.surfaces(world.displays()).map(|(d, _)| d);
        // The displays first seen show their first workspace as they start, which
        // is no switch.
        let starting = self.laid.is_empty();
        let same = laid.clone().map(|d| d.monitor).eq(self.monitors());
        // Copied only as they change (moved, renamed, another Space shown).
        if !laid.clone().eq(self.laid.iter().map(|s| &s.display)) {
            self.laid = laid.cloned().map(Screen::new).collect();
        }
        if same && !self.rebind {
            return;
        }
        let now: Vec<Monitor> = self.monitors().collect();
        self.rebind = false;
        let Some(&backup) = now.first() else {
            return;
        };
        let before = self.homes.clone();
        let gone: Vec<Monitor> = self
            .shown
            .keys()
            .chain(self.special.keys())
            .chain(self.homes.values())
            .copied()
            .filter(|m| !now.contains(m))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        for m in gone {
            if let Some(n) = self.shown.remove(&m) {
                self.remembered.insert(m, n);
                self.keep_floats_anchored(Workspace::numbered(n));
            }
            if let Some(s) = self.special.remove(&m) {
                self.filled.remove(&Workspace::special(s));
                self.switches.push(Switch::Closed(m, Workspace::special(s)));
            }
            let evacuated: Vec<Workspace> = self
                .homes
                .iter()
                .filter(|&(_, &h)| h == m)
                .map(|(&ws, _)| ws)
                .collect();
            for ws in evacuated {
                self.returns.entry(ws).or_insert(m);
                self.homes.insert(ws, backup);
            }
        }
        if self.focused.is_none_or(|f| !now.contains(&f)) {
            self.focused = Some(backup);
        }
        for &m in &now {
            let back: Vec<Workspace> = self
                .returns
                .iter()
                .filter(|&(_, &r)| r == m)
                .map(|(&ws, _)| ws)
                .collect();
            for ws in back {
                self.returns.remove(&ws);
                if self.monitor_of(ws).is_some() && !self.bound_elsewhere(world, ws, m) {
                    self.move_workspace(world, ws, m, false);
                }
            }
            if let Some(n) = self.remembered.remove(&m) {
                let ws = Workspace::numbered(n);
                if self.monitor_of(ws).is_some() && !self.bound_elsewhere(world, ws, m) {
                    self.move_workspace(world, ws, m, false);
                    self.show_on(ws, m, false);
                }
            }
            let bound: Vec<Workspace> = self
                .config
                .bindings
                .iter()
                .filter(|b| self.monitor_named(world, b.monitor) == Some(m))
                .map(|b| b.workspace)
                // Not a special one, which opens on the focused display wherever it
                // is bound, as Hyprland's `ensureWorkspacesOnAssignedMonitors` skips
                // them.
                .filter(|ws| ws.number().is_some() && self.monitor_of(*ws).is_some_and(|h| h != m))
                .collect();
            for ws in bound {
                self.move_workspace(world, ws, m, false);
            }
        }
        for &m in &now {
            if self.shown(m).is_some_and(|n| {
                self.monitor_of(Workspace::numbered(n))
                    .is_none_or(|h| h == m)
            }) {
                self.homes.insert(Workspace::numbered(self.shown[&m]), m);
                continue;
            }
            let n = self.default_for(world, m);
            self.homes.insert(Workspace::numbered(n), m);
            self.shown.insert(m, n);
            if !starting {
                self.switches.push(Switch::Shown(m, Workspace::numbered(n)));
            }
        }
        for (&m, &s) in &self.special {
            self.homes.insert(Workspace::special(s), m);
        }
        // Rebound on the same displays, macOS moved no window.
        if !starting && !same {
            self.anchor_floats(world, &before);
        }
    }

    /// As displays come and go, macOS moves windows, and AppKit puts a window back
    /// where it last was on a display, even in a corner it was parked in. Not those
    /// of workspaces that changed display, which went along.
    fn anchor_floats(&mut self, world: &World, before: &BTreeMap<Workspace, Monitor>) {
        let floats: Vec<(WindowId, Monitor)> = self
            .floating
            .iter()
            .filter_map(|(&id, &ws)| {
                let m = self.monitor_of(ws)?;
                (before.get(&ws) == Some(&m) && (self.is_shown(ws) || self.pinned.contains(&id)))
                    .then_some((id, m))
            })
            .collect();
        for (id, m) in floats {
            if let (Some(&anchor), Some(o)) = (self.floats.anchors.get(&id), Self::origin(world, m))
            {
                self.floats.resized.insert(
                    id,
                    Resized {
                        frame: anchor.offset(o.x, o.y),
                        seen_origin: false,
                        seen_frame: false,
                    },
                );
            }
        }
    }

    fn default_for(&self, world: &World, monitor: Monitor) -> u8 {
        let ruled = self.config.bindings.iter().find_map(|b| {
            let n = b.workspace.number()?;
            let free = !self.shown.iter().any(|(&o, &s)| o != monitor && s == n);
            (b.default && free && self.monitor_named(world, b.monitor) == Some(monitor))
                .then_some(n)
        });
        ruled.unwrap_or_else(|| self.free_number(world, monitor, None))
    }

    /// Hyprland makes one past the last if all exist; with no more than
    /// [`workspace::COUNT`], the lowest that no display shows (bound elsewhere only if
    /// no other is left), which `monitor` takes from the display it is on. Never
    /// `except`.
    fn free_number(&self, world: &World, monitor: Monitor, except: Option<Workspace>) -> u8 {
        let numbers = (1..=workspace::COUNT).filter(|&n| except != Some(Workspace::numbered(n)));
        let ours = |n: u8| {
            self.bound_monitor(world, Workspace::numbered(n))
                .is_none_or(|b| b == monitor)
        };
        let hidden = |n: u8| !self.shown.values().any(|&s| s == n);
        numbers
            .clone()
            .find(|&n| self.monitor_of(Workspace::numbered(n)).is_none() && ours(n))
            .or_else(|| numbers.clone().find(|&n| hidden(n) && ours(n)))
            .or_else(|| numbers.clone().find(|&n| hidden(n)))
            .unwrap_or(workspace::COUNT)
    }

    fn keep_floats_anchored(&mut self, ws: Workspace) {
        let floats: Vec<WindowId> = self
            .floating
            .iter()
            .filter(|&(id, &w)| w == ws && !self.pinned.contains(id))
            .map(|(&id, _)| id)
            .collect();
        for id in floats {
            if let Some(&frame) = self.floats.anchors.get(&id) {
                self.floats.restore.insert(
                    id,
                    Restore {
                        frame,
                        seen_parked: false,
                        given: true,
                    },
                );
            }
        }
    }

    /// A display never shows nothing: another workspace takes the place of `ws`.
    /// Returns whether it was shown and still is.
    pub(super) fn move_workspace(
        &mut self,
        world: &World,
        ws: Workspace,
        to: Monitor,
        show: bool,
    ) -> bool {
        let Some(from) = self.monitor_of(ws) else {
            self.homes.insert(ws, to);
            return false;
        };
        if from == to {
            return self.is_shown(ws);
        }
        let shown = self.is_shown(ws);
        match ws {
            Workspace::Number(_) if shown => {
                let instead = self
                    .homes
                    .iter()
                    .filter(|&(&w, &h)| h == from && w != ws && w.number().is_some())
                    .map(|(&w, _)| w)
                    .next()
                    .unwrap_or_else(|| {
                        Workspace::numbered(self.free_number(world, from, Some(ws)))
                    });
                self.homes.insert(instead, from);
                self.show_on(instead, from, false);
            }
            Workspace::Special(_) if shown => {
                self.special.remove(&from);
                self.switches.push(Switch::Closed(from, ws));
            }
            _ => {}
        }
        self.homes.insert(ws, to);
        if shown && show {
            self.shift_floats(world, ws, from, to);
        } else if shown {
            self.keep_floats_in_place(world, ws, from);
        }
        if shown && show {
            match ws {
                Workspace::Number(_) => self.show_on(ws, to, false),
                Workspace::Special(s) => {
                    if let Some(old) = self.open_special(to) {
                        self.hide_special(to, old);
                    }
                    self.special.insert(to, s);
                    self.switches.push(Switch::Shown(to, ws));
                }
            }
            return true;
        }
        false
    }

    /// Measured from `from`, where they still are.
    fn keep_floats_in_place(&mut self, world: &World, ws: Workspace, from: Monitor) {
        let Some(o) = Self::origin(world, from) else {
            return;
        };
        let floats: Vec<(WindowId, Rect)> = self
            .floating
            .iter()
            .filter(|&(id, &w)| {
                w == ws && !self.pinned.contains(id) && self.carrying() != Some(*id)
            })
            .filter_map(|(&id, _)| {
                let w = world.window(id)?;
                Some((
                    id,
                    self.floats.resized.get(&id).map_or(w.frame, |r| r.frame),
                ))
            })
            .collect();
        for (id, frame) in floats {
            self.floats.resized.remove(&id);
            self.floats.restore.insert(
                id,
                Restore {
                    frame: frame.offset(-o.x, -o.y),
                    seen_parked: false,
                    given: true,
                },
            );
        }
    }

    pub(super) fn shift_floats(
        &mut self,
        world: &World,
        ws: Workspace,
        from: Monitor,
        to: Monitor,
    ) {
        let (Some(a), Some(b)) = (Self::display(world, from), Self::display(world, to)) else {
            return;
        };
        let (a, b, visible) = (a.bounds.origin, b.bounds.origin, self.free_area(b));
        let floats: Vec<WindowId> = self
            .floating
            .iter()
            .filter(|&(id, &w)| w == ws && !self.pinned.contains(id))
            .map(|(&id, _)| id)
            .collect();
        for id in floats {
            if self.carrying() == Some(id) {
                continue;
            }
            let Some(w) = world.window(id) else {
                continue;
            };
            let from = self.floats.resized.get(&id).map_or(w.frame, |r| r.frame);
            let frame = Rect::new(
                from.origin.x - a.x + b.x,
                from.origin.y - a.y + b.y,
                from.size.width,
                from.size.height,
            );
            self.resize_floating(id, kept_in(frame, visible));
        }
    }

    /// A window's is the centre of its target from the last update (else of its frame).
    ///
    /// A tile of a tape is where it is on its tape; out of view (scrolling
    /// inhibited), the middle of its display's work area, never the corner it is
    /// parked in.
    pub fn take_warp(&mut self, world: &World) -> Option<Point> {
        match self.warp.take()? {
            Warp::At(at) => Some(at),
            Warp::Window(id) => self.warp_point(world, id),
        }
    }

    pub fn pointer_moved(&mut self, world: &World, at: Point) -> bool {
        if !self.config.monitors.mouse_focuses {
            return false;
        }
        let Some(m) = self
            .surfaces(world.displays())
            .find(|(d, _)| d.bounds.contains(at))
            .map(|(d, _)| d.monitor)
        else {
            return false;
        };
        if self.focused == Some(m) {
            return false;
        }
        self.focused = Some(m);
        true
    }

    pub(super) fn warp_to_window(&mut self, id: WindowId, force: bool) {
        if self.config.monitors.no_warps && !force {
            return;
        }
        self.warp = Some(Warp::Window(id));
    }

    pub(super) fn warp_to_monitor(&mut self, world: &World, monitor: Monitor) {
        if self.config.monitors.no_warps {
            return;
        }
        if let Some(d) = Self::display(world, monitor) {
            self.warp = Some(Warp::At(d.bounds.center()));
        }
    }

    /// One that just opened goes to its workspace's display (as Hyprland opens it on
    /// the focused one); any other was moved there, and joins the workspace with the
    /// focus there. Not one MeguriWM is placing, nor one carried.
    pub(super) fn follow_displays(&mut self, world: &World, fresh: &[WindowId]) {
        if self.laid.len() < 2 {
            return;
        }
        let strays: Vec<(WindowId, Workspace, Monitor, Monitor)> = self
            .floating
            .iter()
            .filter(|&(id, _)| {
                self.carrying() != Some(*id)
                    && !self.groups.is_hidden_member(*id)
                    && !self.floats.resized.contains_key(id)
                    && !self.floats.restore.contains_key(id)
            })
            .filter_map(|(&id, &ws)| {
                let w = world.window(id)?;
                if hidden(w.frame, world.displays()) {
                    return None;
                }
                let home = self.monitor_of(ws)?;
                let here = self.monitor_at(world, w.frame)?;
                (here != home && (self.is_shown(ws) || self.pinned.contains(&id)))
                    .then_some((id, ws, home, here))
            })
            .collect();
        for (id, ws, home, here) in strays {
            if fresh.contains(&id) {
                let (Some(w), Some(a), Some(b)) = (
                    world.window(id),
                    Self::display(world, here),
                    Self::display(world, home),
                ) else {
                    continue;
                };
                let (a, b) = (a.bounds.origin, b.bounds.origin);
                let frame = w.frame.offset(b.x - a.x, b.y - a.y);
                let visible = Self::display(world, home).map_or(frame, |d| self.free_area(d));
                self.resize_floating(id, kept_in(frame, visible));
                continue;
            }
            let to = if self.pinned.contains(&id) {
                self.numbered(here)
            } else {
                self.active(here)
            };
            if let Some(to) = to
                && to != ws
            {
                self.floating.insert(id, to);
            }
        }
    }

    pub(super) fn command_monitor(
        &self,
        world: &World,
        subject: Option<WindowId>,
    ) -> Option<Monitor> {
        let mut surfaces = self.surfaces(world.displays());
        if self.settings.area.is_some() {
            return surfaces.next().map(|(d, _)| d.monitor);
        }
        let of = |id: WindowId| {
            self.workspace_of(id)
                .and_then(|ws| self.monitor_of(ws))
                .or_else(|| {
                    world
                        .window(id)
                        .and_then(|w| self.monitor_at(world, w.frame))
                })
        };
        if let Some(id) = subject {
            return of(id);
        }
        self.focused
            .filter(|m| surfaces.clone().any(|(d, _)| d.monitor == *m))
            .or_else(|| world.focused_window().and_then(of))
            .or_else(|| surfaces.next().map(|(d, _)| d.monitor))
    }

    /// With no window there, only the pointer moves (macOS keeps the window focus
    /// where it was).
    pub(super) fn focus_monitor(&mut self, world: &World, monitor: Monitor) -> Effect {
        if self.focused == Some(monitor) {
            return Effect::None;
        }
        self.focused = Some(monitor);
        let next = self
            .active(monitor)
            .and_then(|ws| self.preferred(world, ws));
        match next {
            Some(id) => {
                self.warp_to_window(id, false);
                Effect::Focus(id)
            }
            None => {
                self.warp_to_monitor(world, monitor);
                Effect::Relayout
            }
        }
    }

    pub(super) fn move_workspace_to(
        &mut self,
        world: &World,
        workspace: Option<WorkspaceRef>,
        to: MonitorRef,
        subject: Option<WindowId>,
    ) -> Effect {
        let Some(monitor) = self.command_monitor(world, subject) else {
            return Effect::None;
        };
        let ws = match workspace {
            Some(r) => self.resolve(world, monitor, r),
            None => self.numbered(monitor),
        };
        let Some(ws) = ws else {
            return Effect::None;
        };
        let Some(from) = self.monitor_of(ws) else {
            return Effect::None;
        };
        let Some(to) = self.resolve_monitor(world, monitor, to) else {
            return Effect::None;
        };
        if from == to {
            return Effect::None;
        }
        // As Hyprland's, shown there only if the focus was on the display it left.
        let carry = self.focused == Some(from);
        let shown = self.move_workspace(world, ws, to, carry);
        if shown && carry {
            self.focused = Some(to);
            let next = self.preferred(world, ws);
            self.warp_to_monitor(world, to);
            return Effect::Switched(next);
        }
        Effect::Relayout
    }

    pub(super) fn swap_monitors(
        &mut self,
        world: &World,
        a: MonitorRef,
        b: MonitorRef,
        subject: Option<WindowId>,
    ) -> Effect {
        let Some(monitor) = self.command_monitor(world, subject) else {
            return Effect::None;
        };
        let (Some(a), Some(b)) = (
            self.resolve_monitor(world, monitor, a),
            self.resolve_monitor(world, monitor, b),
        ) else {
            return Effect::None;
        };
        if a == b {
            return Effect::None;
        }
        self.swap_shown(world, a, b)
    }

    pub(super) fn swap_shown(&mut self, world: &World, a: Monitor, b: Monitor) -> Effect {
        let (Some(wa), Some(wb)) = (self.numbered(a), self.numbered(b)) else {
            return Effect::None;
        };
        let pinned_a = self.pinned_of(wa);
        let pinned_b = self.pinned_of(wb);
        self.shift_floats(world, wa, a, b);
        self.shift_floats(world, wb, b, a);
        self.homes.insert(wa, b);
        self.homes.insert(wb, a);
        self.shown.insert(a, wb.number().unwrap_or(1));
        self.shown.insert(b, wa.number().unwrap_or(1));
        for id in pinned_a {
            self.floating.insert(id, wb);
        }
        for id in pinned_b {
            self.floating.insert(id, wa);
        }
        self.switches.push(Switch::Shown(a, wb));
        self.switches.push(Switch::Shown(b, wa));
        let next = match self.focused {
            Some(m) if m == a => self.preferred(world, wb),
            Some(m) if m == b => self.preferred(world, wa),
            _ => None,
        };
        Effect::Switched(next)
    }

    fn pinned_of(&self, ws: Workspace) -> Vec<WindowId> {
        self.floating
            .iter()
            .filter(|&(id, &w)| w == ws && self.pinned.contains(id))
            .map(|(&id, _)| id)
            .collect()
    }

    pub(super) fn shift_window(&mut self, world: &World, id: WindowId, from: Monitor, to: Monitor) {
        let (Some(w), Some(a), Some(b)) = (
            world.window(id),
            Self::display(world, from),
            Self::display(world, to),
        ) else {
            return;
        };
        let start = self.floats.resized.get(&id).map_or(w.frame, |r| r.frame);
        let frame = start.offset(
            b.bounds.origin.x - a.bounds.origin.x,
            b.bounds.origin.y - a.bounds.origin.y,
        );
        let free = self.free_area(b);
        self.resize_floating(id, kept_in(frame, free));
    }
}
