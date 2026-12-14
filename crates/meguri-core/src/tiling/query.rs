use super::reserve::{Insets, ReservedMap, WorkArea, work_area};
use super::types::{PointerSource, Scope, Shift, Switch, Target, Workspace};
use super::{Pointer, Tiling};
use crate::event::{Display, Monitor, Pid, WindowId};
use crate::geometry::{Point, Rect};
use crate::rule::{Facts, Screens};
use crate::workspace::Special;
use crate::world::{Manage, World};
use std::sync::Arc;

impl Tiling {
    /// Without one, a new window splits the last window in layout order when no
    /// window of the tree is active.
    pub fn set_pointer(&mut self, source: PointerSource) {
        self.pointer = Pointer(source);
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    pub fn in_scope(&self, world: &World, pid: Pid) -> bool {
        world.app(pid).is_some_and(|a| self.scope.contains(&a.info))
    }

    pub fn is_tiled(&self, id: WindowId) -> bool {
        self.placed.contains_key(&id)
    }

    pub fn is_away(&self, id: WindowId) -> bool {
        self.away.contains_key(&id)
    }

    pub fn away_from(&self, id: WindowId) -> Option<Workspace> {
        self.away.get(&id).copied()
    }

    pub fn away(&self) -> impl Iterator<Item = (WindowId, Workspace)> + '_ {
        self.away.iter().map(|(&id, &ws)| (id, ws))
    }

    pub fn is_pinned(&self, id: WindowId) -> bool {
        self.pinned.contains(&id)
    }

    pub fn pinned(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.pinned.iter().copied()
    }

    pub fn floating(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.floating.keys().copied()
    }

    /// In a corner off the displays: of a workspace not shown, or a tile of a tape
    /// out of view ([`Tiling::is_physically_parked`]).
    pub fn is_parked(&self, id: WindowId) -> bool {
        self.is_physically_parked(id)
    }

    pub fn workspace_of(&self, id: WindowId) -> Option<Workspace> {
        self.placed
            .get(&id)
            .or_else(|| self.floating.get(&id))
            .copied()
    }

    pub fn shown(&self, monitor: Monitor) -> Option<u8> {
        self.shown.get(&monitor).copied()
    }

    pub fn open_special(&self, monitor: Monitor) -> Option<Special> {
        self.special.get(&monitor).copied()
    }

    pub fn monitor_of(&self, ws: Workspace) -> Option<Monitor> {
        self.homes.get(&ws).copied()
    }

    pub fn focused_monitor(&self) -> Option<Monitor> {
        self.focused
    }

    pub fn monitors(&self) -> impl ExactSizeIterator<Item = Monitor> + '_ {
        self.laid.iter().map(|s| s.display.monitor)
    }

    pub fn workspaces(&self) -> impl Iterator<Item = (Workspace, Monitor)> + '_ {
        self.homes.iter().map(|(&ws, &m)| (ws, m))
    }

    pub fn recent(&self, ws: Workspace) -> Option<WindowId> {
        self.recent.get(&ws).copied()
    }

    pub fn in_special(&self, id: WindowId) -> bool {
        self.workspace_of(id)
            .is_some_and(|ws| ws.as_special().is_some())
    }

    /// Not pinned. The pointer does not focus it, as Hyprland's hit test passes over
    /// it, unless [`super::SpecialSettings::fallthrough`].
    pub fn under_special(&self, id: WindowId) -> bool {
        !self.config.special.fallthrough
            && !self.pinned.contains(&id)
            && self.workspace_of(id).is_some_and(|ws| {
                ws.as_special().is_none()
                    && self
                        .monitor_of(ws)
                        .is_some_and(|m| self.open_special(m).is_some())
            })
    }

    /// Tiles in layout order, then floating windows, then the pinned windows of its
    /// display: the order to raise them in, so the pinned ones end up on top.
    pub fn special_windows(&self, ws: Workspace) -> Vec<WindowId> {
        let mut out: Vec<WindowId> = self.trees.get(&ws).map(|t| t.windows()).unwrap_or_default();
        out.extend(
            self.floating
                .iter()
                .filter(|&(id, &w)| {
                    w == ws && !self.pinned.contains(id) && !self.groups.is_hidden_member(*id)
                })
                .map(|(&id, _)| id),
        );
        let home = self.monitor_of(ws);
        out.extend(
            self.floating
                .iter()
                .filter(|&(id, &w)| {
                    self.pinned.contains(id) && home.is_some() && self.monitor_of(w) == home
                })
                .map(|(&id, _)| id),
        );
        out
    }

    pub(super) fn numbered(&self, monitor: Monitor) -> Option<Workspace> {
        self.shown(monitor).map(Workspace::numbered)
    }

    pub(super) fn active(&self, monitor: Monitor) -> Option<Workspace> {
        match self.open_special(monitor) {
            Some(s) => Some(Workspace::special(s)),
            None => self.numbered(monitor),
        }
    }

    pub(super) fn is_shown(&self, ws: Workspace) -> bool {
        let Some(m) = self.monitor_of(ws) else {
            return false;
        };
        match ws {
            Workspace::Number(n) => self.shown(m) == Some(n),
            Workspace::Special(s) => self.open_special(m) == Some(s),
        }
    }

    pub fn take_switches(&mut self) -> Vec<Switch> {
        std::mem::take(&mut self.switches)
    }

    pub fn take_shifts(&mut self) -> Vec<Shift> {
        std::mem::take(&mut self.shifts)
    }

    pub fn windows_of(&self, ws: Workspace) -> impl Iterator<Item = WindowId> + '_ {
        self.placed
            .iter()
            .chain(&self.floating)
            .filter(move |(_, w)| **w == ws)
            .map(|(id, _)| *id)
    }

    pub fn existing(&self, monitor: Monitor) -> impl Iterator<Item = u8> + '_ {
        self.placed
            .values()
            .chain(self.floating.values())
            .filter(move |&&w| self.monitor_of(w) == Some(monitor))
            .filter_map(|w| w.number())
            .chain(self.shown(monitor))
    }

    pub fn facts(&self, ws: Workspace) -> Facts<'_> {
        let mut facts = Facts {
            monitor: self.monitor_of(ws),
            screens: Screens {
                displays: &self.laid,
                focused: self.focused,
            },
            id: ws,
            tiled: self.placed.values().filter(|&&w| w == ws).count(),
            floating: self.floating.values().filter(|&&w| w == ws).count(),
            pinned: self
                .floating
                .iter()
                .filter(|&(id, &w)| w == ws && self.pinned.contains(id))
                .count(),
            ..Facts::empty(ws)
        };
        for g in self.groups.groups() {
            for &m in g.members() {
                let tiled = match (self.placed.get(&m), self.floating.get(&m)) {
                    (Some(&w), _) if w == ws => true,
                    (None, Some(&w)) if w == ws => false,
                    _ => continue,
                };
                let count = if tiled {
                    &mut facts.tiled
                } else {
                    &mut facts.floating
                };
                if m != g.current() {
                    *count -= 1;
                    continue;
                }
                facts.groups += 1;
                if tiled {
                    facts.tiled_groups += 1;
                } else {
                    facts.floating_groups += 1;
                }
            }
        }
        facts
    }

    pub fn targets(&self) -> &[Target] {
        &self.targets
    }

    pub(super) fn wants_tile(&self, world: &World, id: WindowId) -> bool {
        if self.carried_tile() == Some(id) {
            return false;
        }
        let Some(w) = world.window(id) else {
            return false;
        };
        if !self.in_scope(world, w.pid) {
            return false;
        }
        match world.manage(id) {
            Some(Manage::Tile) => !self.floated.contains(&id),
            Some(Manage::Float(_)) => self.tiled.contains(&id),
            _ => false,
        }
    }

    pub(super) fn wants_float(&self, world: &World, id: WindowId) -> bool {
        world
            .window(id)
            .is_some_and(|w| self.in_scope(world, w.pid))
            && matches!(world.manage(id), Some(Manage::Tile | Manage::Float(_)))
            && !self.wants_tile(world, id)
    }

    pub(super) fn display(world: &World, monitor: Monitor) -> Option<&Display> {
        world.displays().iter().find(|d| d.monitor == monitor)
    }

    pub(super) fn origin(world: &World, monitor: Monitor) -> Option<Point> {
        Self::display(world, monitor).map(|d| d.bounds.origin)
    }

    pub(super) fn surfaces<'a>(
        &self,
        displays: &'a [Display],
    ) -> impl Iterator<Item = (&'a Display, Rect)> + Clone + use<'a> {
        let area = self.settings.area;
        let reserved = Arc::clone(&self.reserved);
        displays
            .iter()
            .filter_map(move |d| Some((d, laid_area(d, area, &reserved)?.rect)))
    }

    pub fn reserved(&self) -> &ReservedMap {
        &self.reserved
    }

    /// Replaces every reservation. True when the work area of a display laid out
    /// changed: then [`Tiling::update`] lays the windows out again in it.
    pub fn set_reserved(&mut self, world: &World, reserved: ReservedMap) -> bool {
        if *self.reserved == reserved {
            return false;
        }
        let old = Arc::clone(&self.reserved);
        self.reserved = Arc::new(reserved);
        world.displays().iter().any(|d| {
            let before = laid_area(d, self.settings.area, &old).map(|a| a.rect);
            before != self.work_area_of_display(d).map(|a| a.rect)
        })
    }

    /// Where windows are laid out on `monitor`: none when it is not connected (or
    /// not the display of [`super::Settings::area`]).
    pub fn work_area(&self, world: &World, monitor: Monitor) -> Option<WorkArea> {
        Self::display(world, monitor).and_then(|d| self.work_area_of_display(d))
    }

    pub fn work_area_of_display(&self, display: &Display) -> Option<WorkArea> {
        laid_area(display, self.settings.area, &self.reserved)
    }

    /// The visible frame of `display` less what is reserved, whatever
    /// [`super::Settings::area`] is: floating windows are kept in it.
    pub(super) fn free_area(&self, display: &Display) -> Rect {
        work_area(display, self.reserved.of(display.monitor)).rect
    }

    pub(super) fn area_of(&self, world: &World, monitor: Monitor) -> Option<Rect> {
        self.surfaces(world.displays())
            .find(|(d, _)| d.monitor == monitor)
            .map(|(_, area)| area)
    }

    pub(super) fn area_of_ws(&self, world: &World, ws: Workspace) -> Option<Rect> {
        self.monitor_of(ws).and_then(|m| self.area_of(world, m))
    }

    pub(super) fn frame_of(&self, world: &World, id: WindowId) -> Rect {
        self.targets
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.frame)
            .or_else(|| world.window(id).map(|w| w.frame))
            .unwrap_or_default()
    }
}

/// [`super::Settings::area`], for development and tests, takes the place of the
/// reservations on the display that contains its centre.
fn laid_area(d: &Display, area: Option<Rect>, reserved: &ReservedMap) -> Option<WorkArea> {
    match area {
        Some(a) if d.bounds.contains(a.center()) => Some(WorkArea {
            rect: a,
            os_reserved: Insets::between(d.bounds, d.visible),
            ipc_reserved: Insets::between(d.bounds, a),
            clamped: false,
        }),
        Some(_) => None,
        None => Some(work_area(d, reserved.of(d.monitor))),
    }
}
