//! Switching workspaces, opening and closing special ones, and moving windows
//! between them.

use super::Tiling;
use super::types::{Effect, Shift, Switch, Workspace, WorkspaceRef};
use crate::event::{Monitor, WindowId};
use crate::group::{Group, GroupId};
use crate::workspace::{self, Special};
use crate::world::World;

pub fn resolve_workspace(
    to: WorkspaceRef,
    shown: Option<u8>,
    numbers: impl FnOnce() -> Vec<u8>,
) -> Option<Workspace> {
    match to {
        WorkspaceRef::Number(n) => (1..=workspace::COUNT)
            .contains(&n)
            .then_some(Workspace::numbered(n)),
        WorkspaceRef::Relative(by) => {
            let from = i16::from(shown.unwrap_or(1));
            Some(Workspace::numbered(
                (from + i16::from(by)).clamp(1, i16::from(workspace::COUNT)) as u8,
            ))
        }
        WorkspaceRef::OnMonitor(by) => {
            let numbers = numbers();
            let from = shown.unwrap_or(1);
            let steps = usize::from(by.unsigned_abs());
            let n = if by >= 0 {
                let after: Vec<u8> = numbers.iter().copied().filter(|&n| n > from).collect();
                match steps {
                    0 => Some(from),
                    _ => after
                        .get(steps - 1)
                        .or(after.last())
                        .copied()
                        .or(Some(from)),
                }
            } else {
                numbers
                    .iter()
                    .copied()
                    .filter(|&n| n < from)
                    .rev()
                    .nth(steps - 1)
                    .or_else(|| numbers.first().copied())
            };
            n.map(Workspace::numbered)
        }
        WorkspaceRef::OnMonitorAt(at) => {
            let at = usize::try_from(at).ok()?.checked_sub(1)?;
            numbers().get(at).map(|&n| Workspace::numbered(n))
        }
        WorkspaceRef::Special(s) => Some(Workspace::special(s)),
    }
}

impl Tiling {
    pub(super) fn forget_empty(&mut self, world: &World) {
        // Without collecting what to keep: this runs at every update, and there are
        // few workspaces and windows.
        let Self {
            homes,
            placed,
            floating,
            away,
            saved,
            shown,
            special,
            returns,
            remembered,
            ..
        } = self;
        homes.retain(|ws, _| {
            placed
                .values()
                .chain(floating.values())
                .chain(away.values())
                .any(|w| w == ws)
                || saved
                    .windows
                    .values()
                    .any(|w| w.workspace == *ws && world.app(w.pid).is_some())
                || shown.values().any(|&n| Workspace::numbered(n) == *ws)
                || special.values().any(|&s| Workspace::special(s) == *ws)
                || saved.layouts.contains_key(ws)
        });
        returns.retain(|ws, _| homes.contains_key(ws));
        // What a display gone showed, as Hyprland forgets it once that workspace is
        // destroyed: one made again with that number is another.
        remembered.retain(|_, n| homes.contains_key(&Workspace::numbered(*n)));
    }

    /// One opened empty stays open until a window comes and goes. Not while its
    /// display shows another Space than when it last had windows, whose windows may
    /// leave as it is left. Focus is left to macOS, which focuses another window as
    /// one closes.
    pub(super) fn close_emptied(&mut self, world: &World) {
        let mut emptied = Vec::new();
        for (&m, &s) in &self.special {
            let ws = Workspace::special(s);
            let Some(d) = Self::display(world, m) else {
                continue;
            };
            let space = d.current_space;
            if let Some(&Some(then)) = self.filled.get(&ws)
                && space != Some(then)
            {
                continue;
            }
            let held = self
                .placed
                .values()
                .chain(self.floating.values())
                .any(|&w| w == ws);
            // Its windows of the session taken up, not seen yet, whose apps run:
            // until the first listing, which lists the windows of the Spaces shown.
            let coming = || {
                !world.is_synced()
                    && self
                        .saved
                        .windows
                        .values()
                        .any(|w| w.workspace == ws && world.app(w.pid).is_some())
            };
            if held || coming() {
                self.filled.insert(ws, space);
            } else if self.filled.contains_key(&ws) {
                emptied.push((m, s));
            }
        }
        if self.config.special.close_on_empty {
            for (m, s) in emptied {
                self.hide_special(m, s);
            }
        } else {
            for (_, s) in emptied {
                self.filled.remove(&Workspace::special(s));
            }
        }
    }

    pub(super) fn switch(
        &mut self,
        world: &World,
        to: WorkspaceRef,
        subject: Option<WindowId>,
    ) -> Effect {
        let Some(monitor) = self.command_monitor(world, subject) else {
            return Effect::None;
        };
        let Some(to) = self.resolve(world, monitor, to) else {
            return Effect::None;
        };
        self.switch_to(world, to, monitor)
    }

    pub(super) fn switch_here(
        &mut self,
        world: &World,
        to: WorkspaceRef,
        subject: Option<WindowId>,
    ) -> Effect {
        let Some(monitor) = self.command_monitor(world, subject) else {
            return Effect::None;
        };
        let Some(to) = self.resolve(world, monitor, to) else {
            return Effect::None;
        };
        if to.as_special().is_some() {
            return self.switch_to(world, to, monitor);
        }
        match self.monitor_of(to) {
            Some(other) if other != monitor && self.is_shown(to) => {
                self.swap_shown(world, monitor, other)
            }
            Some(other) if other != monitor => {
                self.move_workspace(world, to, monitor, false);
                self.switch_to(world, to, monitor)
            }
            Some(_) => self.switch_to(world, to, monitor),
            // Made here, even if a rule binds it to another display: Hyprland makes it
            // there and moves it here at once.
            None => {
                self.homes.insert(to, monitor);
                self.switch_to(world, to, monitor)
            }
        }
    }

    pub(super) fn toggle_special(
        &mut self,
        world: &World,
        s: Special,
        subject: Option<WindowId>,
    ) -> Effect {
        let Some(monitor) = self.command_monitor(world, subject) else {
            return Effect::None;
        };
        if self.open_special(monitor) == Some(s) {
            self.close_special(world, monitor)
        } else {
            self.open(world, Workspace::special(s), monitor)
        }
    }

    /// A relative one counts from the numbered workspace shown, as in Hyprland,
    /// whether a special one is open or not.
    pub(super) fn resolve(
        &self,
        world: &World,
        monitor: Monitor,
        to: WorkspaceRef,
    ) -> Option<Workspace> {
        resolve_workspace(to, self.shown(monitor), || self.numbers_for(world, monitor))
    }

    pub fn numbers_for(&self, world: &World, monitor: Monitor) -> Vec<u8> {
        (1..=workspace::COUNT)
            .filter(|&n| {
                let ws = Workspace::numbered(n);
                self.monitor_of(ws).is_none_or(|m| m == monitor)
                    && !self.config.bindings.iter().any(|b| {
                        b.workspace == ws
                            && self
                                .monitor_named(world, b.monitor)
                                .is_some_and(|m| m != monitor)
                    })
            })
            .collect()
    }

    pub(super) fn switch_to(&mut self, world: &World, to: Workspace, from: Monitor) -> Effect {
        if to.as_special().is_some() {
            return self.open(world, to, from);
        }
        let home = self.home_for(world, to, from);
        // The focus asked for last, else the focused window, left on another display
        // than this one: as Hyprland's `changeWorkspace`, the workspace shown takes
        // it.
        let left_elsewhere = self
            .focus
            .asked
            .last()
            .copied()
            .or_else(|| world.focused_window())
            .is_some_and(|id| self.focus_elsewhere(world, id));
        let effect = self.show_numbered(world, to, self.config.special.hide_on_workspace_change);
        if home == from {
            self.warp_after_switch(world, to, false);
            return match effect {
                Effect::Switched(None) if left_elsewhere => {
                    Effect::Switched(self.preferred(world, to))
                }
                effect => effect,
            };
        }
        self.focused = Some(home);
        let next = self.preferred(world, to);
        let settings = self.config.monitors;
        match next {
            Some(id) if settings.center_on_window => self.warp_to_window(id, false),
            _ => self.warp_to_monitor(world, home),
        }
        self.warp_after_switch(world, to, true);
        match (effect, next) {
            (_, Some(id)) => Effect::Switched(Some(id)),
            (Effect::None, None) => Effect::Relayout,
            (effect, None) => effect,
        }
    }

    fn warp_after_switch(&mut self, world: &World, to: Workspace, across: bool) {
        let s = self.config.monitors;
        let warp = if across && s.warp_on_monitor_change >= 0 {
            s.warp_on_monitor_change as u8
        } else {
            s.warp_on_change_workspace
        };
        if warp > 0
            && let Some(id) = self.preferred(world, to)
        {
            self.warp_to_window(id, warp == 2);
        }
    }

    /// `hide` closes a special workspace open on the display first: a switch with
    /// [`SpecialSettings::hide_on_workspace_change`], not a move, as Hyprland's
    /// `moveToWorkspace` changes the workspace without it.
    fn show_numbered(&mut self, world: &World, to: Workspace, hide: bool) -> Effect {
        let Some(m) = self.monitor_of(to) else {
            return Effect::None;
        };
        let from = self.numbered(m);
        if from == Some(to) {
            return Effect::None;
        }
        if let Some(id) = self.carrying()
            && from.is_some_and(|f| self.floating.get(&id) == Some(&f))
        {
            self.floating.insert(id, to);
        }
        let mut left: Vec<Workspace> = from.into_iter().collect();
        if let Some(s) = self.open_special(m)
            && hide
        {
            left.push(self.hide_special(m, s));
        }
        self.show_on(to, m, true);
        Effect::Switched(self.refocus(world, &left, to))
    }

    /// Focus stays if the focus asked for last, else the focused window, is out of
    /// the workspaces: opening it does not take the focus from another app (a command
    /// read from stdin, a Lua function).
    pub(super) fn open(&mut self, world: &World, to: Workspace, monitor: Monitor) -> Effect {
        let Some(s) = to.as_special() else {
            return Effect::None;
        };
        let Some(from) = self.active(monitor) else {
            return Effect::None;
        };
        if from == to {
            return Effect::None;
        }
        if let Some(elsewhere) = self.monitor_of(to)
            && elsewhere != monitor
            && self.open_special(elsewhere) == Some(s)
        {
            self.hide_special(elsewhere, s);
            self.shift_floats(world, to, elsewhere, monitor);
        }
        self.homes.insert(to, monitor);
        if let Some(id) = self.carrying()
            && self.floating.get(&id) == Some(&from)
        {
            self.floating.insert(id, to);
        }
        let replaced = from.as_special().map(|old| self.hide_special(monitor, old));
        self.special.insert(monitor, s);
        self.switches.push(Switch::Shown(monitor, to));
        let latest = self
            .focus
            .asked
            .last()
            .copied()
            .or_else(|| world.focused_window());
        let here = latest.is_none_or(|f| self.workspace_of(f).is_some());
        let next = here.then(|| self.preferred(world, to)).flatten();
        let numbered = self.numbered(monitor);
        Effect::Switched(next.or_else(|| {
            replaced
                .zip(numbered)
                .and_then(|(old, n)| self.refocus(world, &[old], n))
        }))
    }

    fn close_special(&mut self, world: &World, monitor: Monitor) -> Effect {
        let Some(s) = self.open_special(monitor) else {
            return Effect::None;
        };
        let closed = self.hide_special(monitor, s);
        let Some(to) = self.numbered(monitor) else {
            return Effect::Relayout;
        };
        Effect::Switched(self.refocus(world, &[closed], to))
    }

    pub(super) fn hide_special(&mut self, monitor: Monitor, s: Special) -> Workspace {
        let closed = Workspace::special(s);
        if let Some(id) = self.carrying()
            && self.floating.get(&id) == Some(&closed)
            && let Some(n) = self.numbered(monitor)
        {
            self.floating.insert(id, n);
        }
        self.special.remove(&monitor);
        self.filled.remove(&closed);
        self.switches.push(Switch::Closed(monitor, closed));
        closed
    }

    /// None for a pinned window, which stays shown and keeps the focus (as in
    /// Hyprland, where it has it at once).
    fn refocus(&self, world: &World, left: &[Workspace], to: Workspace) -> Option<WindowId> {
        let latest = self
            .focus
            .asked
            .last()
            .copied()
            .or_else(|| world.focused_window());
        let leaving = !latest.is_some_and(|f| self.pinned.contains(&f))
            && world
                .focused_window()
                .into_iter()
                .chain(self.focus.asked.last().copied())
                .any(|f| self.workspace_of(f).is_some_and(|ws| left.contains(&ws)));
        if leaving {
            self.preferred(world, to)
        } else {
            None
        }
    }

    /// No `slide` as a workspace takes the place of one moved to another display,
    /// whose windows are on their way there.
    pub(super) fn show_on(&mut self, ws: Workspace, monitor: Monitor, slide: bool) {
        let Some(number) = ws.number() else {
            return;
        };
        let before = self.shown(monitor);
        if let Some(before) = before.map(Workspace::numbered)
            && before != ws
        {
            for id in &self.pinned {
                if let Some(w) = self.floating.get_mut(id).or_else(|| self.away.get_mut(id))
                    && *w == before
                {
                    *w = ws;
                }
            }
        }
        if before == Some(number) {
            return;
        }
        self.homes.insert(ws, monitor);
        self.shown.insert(monitor, number);
        self.switches.push(Switch::Shown(monitor, ws));
        if slide && let Some(from) = before {
            self.shifts.push(Shift {
                monitor,
                from,
                to: ws,
            });
        }
    }

    pub(super) fn preferred(&self, world: &World, ws: Workspace) -> Option<WindowId> {
        self.recent
            .get(&ws)
            .map(|&id| self.groups.group_of(id).map_or(id, |g| g.current()))
            .filter(|&id| self.workspace_of(id) == Some(ws) && world.window(id).is_some())
            .or_else(|| self.trees.get(&ws).and_then(|t| t.first()))
            .or_else(|| {
                self.floating
                    .iter()
                    .find(|&(id, w)| *w == ws && !self.groups.is_hidden_member(*id))
                    .map(|(id, _)| *id)
            })
    }

    pub(super) fn move_to(
        &mut self,
        world: &World,
        subject: WindowId,
        to: WorkspaceRef,
        follow: bool,
    ) -> Effect {
        let Some(from) = self.workspace_of(subject) else {
            return Effect::None;
        };
        let Some(monitor) = self.monitor_of(from) else {
            return Effect::None;
        };
        let Some(to) = self.resolve(world, monitor, to) else {
            return Effect::None;
        };
        self.move_to_workspace(world, subject, to, follow)
    }

    /// With `follow`, a subject that leaves the special workspace open for a numbered
    /// one closes it, even with windows left in it, as in Hyprland. A pinned window
    /// does not go to a special workspace (Hyprland does not move it).
    pub(super) fn move_to_workspace(
        &mut self,
        world: &World,
        subject: WindowId,
        to: Workspace,
        follow: bool,
    ) -> Effect {
        let Some(from) = self.workspace_of(subject) else {
            return Effect::None;
        };
        let Some(monitor) = self.monitor_of(from) else {
            return Effect::None;
        };
        if from == to || (to.as_special().is_some() && self.pinned.contains(&subject)) {
            return Effect::None;
        }
        let home = self.move_home(world, to, monitor, follow);
        if let Some(gid) = self.group_to_join(to, subject) {
            self.join_or_merge(world, subject, gid, None, follow);
        } else if let Some(gid) = self.groups.group_of(subject).map(Group::id) {
            self.move_group(world, gid, from, to, monitor, home);
        } else if self.placed.contains_key(&subject) {
            self.remove_tile(world, from, subject);
            self.insert(world, to, subject, None, None);
        } else {
            self.floating.insert(subject, to);
            if home != monitor && self.is_shown(to) {
                self.shift_window(world, subject, monitor, home);
            }
        }
        self.recent.insert(to, subject);
        self.after_move(world, subject, from, to, monitor, home, follow)
    }

    /// The display a window moved from `monitor` to `to` ends up on.
    pub(super) fn move_home(
        &mut self,
        world: &World,
        to: Workspace,
        monitor: Monitor,
        follow: bool,
    ) -> Monitor {
        // A special workspace goes where it opens, as Hyprland opens it on the
        // display the window was on.
        match to {
            Workspace::Special(_) if follow => {
                // Open on another display, it closes there and its floating windows
                // come along, as in [`Tiling::open`].
                if let Some(elsewhere) = self.monitor_of(to)
                    && elsewhere != monitor
                    && self.is_shown(to)
                    && let Some(s) = to.as_special()
                {
                    self.hide_special(elsewhere, s);
                    self.shift_floats(world, to, elsewhere, monitor);
                }
                self.homes.insert(to, monitor);
                monitor
            }
            _ => self.home_for(world, to, monitor),
        }
    }

    /// What follows `subject` moving from `from` (on `monitor`) to `to` (on `home`):
    /// without `follow`, the focus left behind; with, `to` shown and focused.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn after_move(
        &mut self,
        world: &World,
        subject: WindowId,
        from: Workspace,
        to: Workspace,
        monitor: Monitor,
        home: Monitor,
        follow: bool,
    ) -> Effect {
        if !follow {
            // Out of the last window of the special workspace open, the focus goes
            // to the numbered one under it, which shows once it closes.
            let open = from.as_special().is_some() && self.is_shown(from);
            let next = (world.focused_window() == Some(subject))
                .then(|| {
                    self.preferred(world, from).or_else(|| {
                        open.then(|| {
                            self.numbered(monitor)
                                .and_then(|n| self.preferred(world, n))
                        })
                        .flatten()
                    })
                })
                .flatten();
            return match next {
                Some(next) => Effect::Switched(Some(next)),
                None => Effect::Relayout,
            };
        }
        let effect = match (from.as_special(), to) {
            (Some(s), Workspace::Number(_)) if self.open_special(monitor) == Some(s) => {
                let mut left = vec![self.hide_special(monitor, s)];
                let numbered = self.numbered(monitor);
                if numbered != Some(to) {
                    left.extend(numbered);
                    self.show_on(to, home, true);
                }
                Effect::Switched(self.refocus(world, &left, to))
            }
            (_, Workspace::Number(_)) => self.show_numbered(world, to, false),
            (_, Workspace::Special(_)) => self.open(world, to, home),
        };
        self.focused = Some(home);
        // As Hyprland's `movetoworkspace`, the pointer goes along with the window.
        self.warp_to_window(subject, false);
        let effect = if home != monitor {
            Effect::Switched(Some(subject))
        } else {
            effect
        };
        match effect {
            Effect::None => Effect::Relayout,
            effect => effect,
        }
    }

    /// Shows the workspace of `id` where it is (closing a special workspace open over
    /// it), then focuses it.
    pub(super) fn focus_window(&mut self, world: &World, id: WindowId) -> Effect {
        let Some(w) = world.window(id) else {
            return Effect::None;
        };
        if !self.in_scope(world, w.pid) {
            return Effect::None;
        }
        let Some(ws) = self.workspace_of(id) else {
            return Effect::None;
        };
        let Some(m) = self.monitor_of(ws) else {
            return Effect::None;
        };
        if self.area_of(world, m).is_none() {
            return Effect::None;
        }
        let across = self.focused != Some(m);
        self.focused = Some(m);
        let shown_in_group = self.activate_member(world, id);
        self.recent.insert(ws, id);
        // Its tape shows it before its workspace slides in.
        let camera = self.focus_scrolling_window(id, crate::scrolling::FocusTrigger::Hard, world);
        let pinned = self.pinned.contains(&id);
        let mut switched = false;
        if !pinned && !self.is_shown(ws) {
            let effect = match ws {
                Workspace::Number(_) => self.show_numbered(world, ws, false),
                Workspace::Special(_) => self.open(world, ws, m),
            };
            switched = !matches!(effect, Effect::None);
        }
        if !pinned
            && ws.number().is_some()
            && let Some(s) = self.open_special(m)
        {
            self.hide_special(m, s);
            switched = true;
        }
        if across || switched {
            self.warp_to_window(id, false);
        }
        if switched {
            Effect::Switched(Some(id))
        } else if camera || shown_in_group {
            Effect::FocusAndRelayout(id)
        } else {
            Effect::Focus(id)
        }
    }

    /// `group.group_on_movetoworkspace`: the group `id` goes into (with its own
    /// group whole), as Hyprland's, when it is all that shows of `to` (one window
    /// there, a group) and takes it.
    fn group_to_join(&self, to: Workspace, id: WindowId) -> Option<GroupId> {
        if !self.config.group.group_on_movetoworkspace
            || self.groups.is_window_denied(id)
            || !self.may_leave(id)
        {
            return None;
        }
        let mut showing = self
            .windows_of(to)
            .filter(|&w| !self.groups.is_hidden_member(w));
        let (Some(only), None) = (showing.next(), showing.next()) else {
            return None;
        };
        let gid = self.groups.group_of(only)?.id();
        self.accepts(gid, false).then_some(gid)
    }

    /// The whole group `gid` (the window of `id` moved) from `from` to `to`: in the
    /// order, lock and denial it has, the member showing in the layout of `to` or
    /// floating there, the rest parked.
    fn move_group(
        &mut self,
        world: &World,
        gid: GroupId,
        from: Workspace,
        to: Workspace,
        monitor: Monitor,
        home: Monitor,
    ) {
        let Some(g) = self.groups.group(gid) else {
            return;
        };
        let (members, current) = (g.members().to_vec(), g.current());
        if self.placed.contains_key(&current) {
            self.remove_tile(world, from, current);
            self.placed.remove(&current);
            for &m in members.iter().filter(|&&m| m != current) {
                self.placed.insert(m, to);
            }
            self.insert(world, to, current, None, None);
        } else {
            for &m in &members {
                self.floating.insert(m, to);
            }
            if home != monitor && self.is_shown(to) {
                self.shift_window(world, current, monitor, home);
            }
        }
    }
}
