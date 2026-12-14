//! Groups laid out. A group's current member stands for it: a tile of its tree or
//! tape, or a floating window. Its other members are of the same workspace (tiles
//! in `placed`, though in no tree or tape) and parked in a corner. Whatever takes the
//! current member out of its place first puts the next member there
//! ([`Tiling::leave_group`]); [`Tiling::sync_groups`] keeps the rest true at every
//! update, as windows come back from a session or a group's members drift apart.

use super::Tiling;
use super::types::{Effect, Target, Toggle, Workspace};
use crate::border::BorderKind;
use crate::event::WindowId;
use crate::geometry::{Point, Rect};
use crate::group::{
    DragIntoGroup, Group, GroupBarConfig, GroupBarRect, GroupCommand, GroupId, Groups,
    RemoveOutcome,
};
use crate::layout::{Direction, InsertOptions, neighbor};
use crate::workspace::{display_at, hidden};
use crate::world::{Manage, World};

/// The top `bar` of `place` for the bar, the rest (at least a point high) for the
/// window.
fn split_bar(place: Rect, bar: f64) -> (Rect, Rect) {
    let bar = bar.min((place.size.height - 1.0).max(0.0));
    (
        Rect::new(
            place.origin.x,
            place.origin.y + bar,
            place.size.width,
            place.size.height - bar,
        ),
        Rect::new(place.origin.x, place.origin.y, place.size.width, bar),
    )
}

/// Takes the bar of each group shown off the top of its tile, `frames` being
/// places of the layout (border not taken off yet), and notes where it is.
pub(super) fn reserve_bars(
    groups: &Groups,
    bar: &GroupBarConfig,
    frames: &mut [(WindowId, Rect)],
    out: &mut Vec<GroupBarRect>,
) {
    if groups.is_empty() {
        return;
    }
    for (id, frame) in frames.iter_mut() {
        if let Some((window, rect)) = bar_of(groups, bar, *id, *frame) {
            *frame = window;
            out.push(rect);
        }
    }
}

/// The place of a tile `id` with its group's bar taken off, and the bar; none for a
/// tile that shows no bar.
pub(super) fn bar_of(
    groups: &Groups,
    bar: &GroupBarConfig,
    id: WindowId,
    place: Rect,
) -> Option<(Rect, GroupBarRect)> {
    let g = groups.group_of(id).filter(|g| g.current() == id)?;
    let height = bar.reserved_height(g.len());
    if height <= 0.0 {
        return None;
    }
    let (window, rect) = split_bar(place, height);
    Some((
        window,
        GroupBarRect {
            group_id: g.id(),
            current: id,
            rect,
            floating: false,
        },
    ))
}

impl Tiling {
    // ---- Queries ---------------------------------------------------------------

    pub fn groups(&self) -> &Groups {
        &self.groups
    }

    pub fn group_of(&self, id: WindowId) -> Option<&Group> {
        self.groups.group_of(id)
    }

    pub fn group(&self, gid: GroupId) -> Option<&Group> {
        self.groups.group(gid)
    }

    /// The bars of the groups shown at the last update.
    pub fn group_bars(&self) -> &[GroupBarRect] {
        &self.group_bars
    }

    /// Parked at the last update as a member of a group that does not show.
    pub fn is_group_hidden(&self, id: WindowId) -> bool {
        self.group_hidden.contains(&id)
    }

    pub fn is_denied_from_group(&self, id: WindowId) -> bool {
        self.groups.is_denied(id)
    }

    /// Which colours its border takes, as Hyprland's `getBorderColor`: a group
    /// locked (or every group) has its own.
    pub fn border_kind(&self, id: WindowId) -> BorderKind {
        match self.groups.group_of(id) {
            Some(g) if self.groups.is_locked(g.id(), false) => BorderKind::GroupLocked,
            Some(_) => BorderKind::Group,
            None if self.groups.is_denied(id) => BorderKind::NoGroup,
            None => BorderKind::Normal,
        }
    }

    /// The groups whose member showing is in `ws`.
    pub fn workspace_groups(&self, ws: Workspace) -> Vec<GroupId> {
        self.groups
            .groups()
            .filter(|g| self.workspace_of(g.current()) == Some(ws))
            .map(Group::id)
            .collect()
    }

    /// Where the group of `id` shows, for any member of it: where its current member
    /// is (on its tape, for a tile of one). None for a window in no group.
    pub fn group_frame_of(&self, world: &World, id: WindowId) -> Option<Rect> {
        let current = self.groups.group_of(id)?.current();
        Some(self.logical_frame_of(world, current))
    }

    // ---- Where groups are --------------------------------------------------------

    /// The workspace of the group's current member, and whether it is a tile.
    fn group_place(&self, gid: GroupId) -> Option<(Workspace, bool)> {
        let c = self.groups.group(gid)?.current();
        match self.placed.get(&c) {
            Some(&ws) => Some((ws, true)),
            None => self.floating.get(&c).map(|&ws| (ws, false)),
        }
    }

    /// Whether `gid` takes windows in: unlocked, or the lock ignored, or the window
    /// opened to `invade`.
    fn accepts(&self, gid: GroupId, invade: bool) -> bool {
        invade
            || !self
                .groups
                .is_locked(gid, self.config.group.ignore_group_lock)
    }

    fn in_layout(&self, id: WindowId) -> bool {
        self.placed
            .get(&id)
            .and_then(|ws| self.trees.get(ws))
            .is_some_and(|t| t.contains(id))
    }

    /// Makes `tiled` (or floating) what the window wants, so that the next update
    /// keeps it there.
    fn choose_kind(&mut self, world: &World, id: WindowId, tiled: bool) {
        match (world.manage(id), tiled) {
            (Some(Manage::Tile), true) => {
                self.floated.remove(&id);
            }
            (Some(Manage::Tile), false) => {
                self.floated.insert(id);
            }
            (Some(Manage::Float(_)), true) => {
                self.tiled.insert(id);
            }
            (Some(Manage::Float(_)), false) => {
                self.tiled.remove(&id);
            }
            _ => {}
        }
    }

    /// Where a floating window is going: its target, else where it is.
    fn floating_frame(&self, world: &World, id: WindowId) -> Option<Rect> {
        self.floats
            .resized
            .get(&id)
            .map(|r| r.frame)
            .or_else(|| world.window(id).map(|w| w.frame))
    }

    /// `new` shows in the place of `old`: their tile in its tree or tape, or the
    /// floating window's frame (where it goes back to, of a workspace not shown).
    fn show_in_place(&mut self, world: &World, old: WindowId, new: WindowId) {
        if let Some(&ws) = self.placed.get(&old) {
            self.floating.remove(&new);
            self.placed.insert(new, ws);
            if let Some(tree) = self.trees.get_mut(&ws) {
                tree.replace(old, new);
            }
            if self.recent.get(&ws) == Some(&old) {
                self.recent.insert(ws, new);
            }
        } else if let Some(&ws) = self.floating.get(&old) {
            self.placed.remove(&new);
            self.floating.insert(new, ws);
            self.floats.restore.remove(&new);
            self.floats.resized.remove(&new);
            if let Some(r) = self.floats.restore.remove(&old) {
                self.floats.restore.insert(new, r);
            } else if let Some(frame) = self
                .floating_frame(world, old)
                .filter(|f| !hidden(*f, world.displays()))
            {
                self.resize_floating(new, frame);
            }
            self.floats.resized.remove(&old);
            if self.recent.get(&ws) == Some(&old) {
                self.recent.insert(ws, new);
            }
        }
    }

    /// `old` showed, `new` shows now: it takes the focus.
    fn showing(&mut self, world: &World, old: WindowId, new: WindowId) -> Effect {
        self.show_in_place(world, old, new);
        if let Some(ws) = self.workspace_of(new) {
            self.recent.insert(ws, new);
        }
        Effect::FocusAndRelayout(new)
    }

    /// `id`, a member of a group, shows in it. True when it did not already.
    pub(super) fn activate_member(&mut self, world: &World, id: WindowId) -> bool {
        match self.groups.activate(id) {
            Some((old, new)) => {
                self.show_in_place(world, old, new);
                true
            }
            None => false,
        }
    }

    /// Takes `id` out of its group. Shown, the next member takes its place, and `id`
    /// is left out of its tree or tape (still in `placed`, for the caller to put
    /// back or take away). A floating one that did not show comes out where its
    /// group shows.
    pub(super) fn leave_group(&mut self, world: &World, id: WindowId) -> Option<RemoveOutcome> {
        let out = self.groups.remove(id)?;
        if let Some(next) = out.next_current {
            self.show_in_place(world, id, next);
        } else if !out.was_current
            && self.floating.contains_key(&id)
            && let Some(frame) = self
                .groups
                .group(out.group)
                .and_then(|g| self.floating_frame(world, g.current()))
        {
            self.resize_floating(id, frame);
        }
        Some(out)
    }

    /// `id` goes into `gid` and shows there, out of its own group and its place:
    /// as Hyprland's `moveWindowIntoGroup`, it becomes a tile or floats as the
    /// group does.
    pub(super) fn join_group(
        &mut self,
        world: &World,
        id: WindowId,
        gid: GroupId,
        at: Option<usize>,
    ) -> Effect {
        if self.groups.is_denied(id) || self.groups.group_of(id).map(Group::id) == Some(gid) {
            return Effect::None;
        }
        let (Some((ws, tiled)), Some(old)) = (
            self.group_place(gid),
            self.groups.group(gid).map(Group::current),
        ) else {
            return Effect::None;
        };
        let from = self.workspace_of(id);
        self.leave_group(world, id);
        if let Some(fws) = self.placed.remove(&id) {
            self.remove_tile(world, fws, id);
        }
        self.floating.remove(&id);
        self.pinned.remove(&id);
        if !self
            .groups
            .add(gid, id, self.config.group.insert_after_current, at)
        {
            return Effect::None;
        }
        self.groups.activate(id);
        self.choose_kind(world, id, tiled);
        self.show_in_place(world, old, id);
        if self.group_rules.get(&id).is_some_and(|r| r.lock_always) {
            self.groups.set_lock(gid, Toggle::On);
        }
        self.recent.insert(ws, id);
        self.settle(from);
        self.settle(Some(ws));
        if let Some(m) = self.monitor_of(ws) {
            self.focused = Some(m);
        }
        Effect::FocusAndRelayout(id)
    }

    /// Moves every member of `source` into `target` in order starting at `at` (or
    /// the default insertion position), dissolving `source` and showing its active
    /// member in `target` (Hyprland's `g:add(win, index?)` when `win` is grouped).
    fn merge_group_into(
        &mut self,
        world: &World,
        source: GroupId,
        target: GroupId,
        at: Option<usize>,
    ) -> Effect {
        if source == target {
            return Effect::None;
        }
        let (Some((ws, tiled)), Some(old_target)) = (
            self.group_place(target),
            self.groups.group(target).map(Group::current),
        ) else {
            return Effect::None;
        };
        let Some(src_group) = self.groups.group(source) else {
            return Effect::None;
        };
        let members = src_group.members().to_vec();
        let src_current = src_group.current();
        if members.iter().any(|&m| self.groups.is_denied(m)) {
            return Effect::None;
        }
        let from = self.workspace_of(src_current);
        let insert_at = {
            let Some(tg) = self.groups.group(target) else {
                return Effect::None;
            };
            match at {
                Some(i) => i.min(tg.len()),
                None if self.config.group.insert_after_current => tg.current_index() + 1,
                None => tg.len(),
            }
        };
        self.groups.dissolve(source);
        for (offset, m) in members.iter().copied().enumerate() {
            if let Some(fws) = self.placed.remove(&m) {
                self.remove_tile(world, fws, m);
            }
            self.floating.remove(&m);
            self.pinned.remove(&m);
            self.groups
                .add(target, m, false, Some(insert_at + offset));
            self.choose_kind(world, m, tiled);
            if tiled {
                self.placed.insert(m, ws);
            } else {
                self.floating.insert(m, ws);
            }
        }
        self.groups.activate(src_current);
        self.show_in_place(world, old_target, src_current);
        if members
            .iter()
            .any(|m| self.group_rules.get(m).is_some_and(|r| r.lock_always))
        {
            self.groups.set_lock(target, Toggle::On);
        }
        self.recent.insert(ws, src_current);
        self.settle(from);
        self.settle(Some(ws));
        if let Some(m) = self.monitor_of(ws) {
            self.focused = Some(m);
        }
        Effect::FocusAndRelayout(src_current)
    }

    /// The group is taken apart: its members not showing go into its tree or tape
    /// next to the one that did, or float where it does.
    fn dissolve_group(&mut self, world: &World, gid: GroupId) -> Effect {
        let Some((ws, tiled)) = self.group_place(gid) else {
            return Effect::None;
        };
        let Some((members, current)) = self.groups.dissolve(gid) else {
            return Effect::None;
        };
        let frame = self.floating_frame(world, current);
        for m in members.into_iter().filter(|&m| m != current) {
            if tiled {
                if self.placed.remove(&m).is_some() {
                    self.insert(world, ws, m, Some(current), None);
                }
            } else if self.floating.contains_key(&m)
                && let Some(frame) = frame
            {
                self.resize_floating(m, frame);
            }
        }
        self.settle(Some(ws));
        Effect::Relayout
    }

    /// `moveoutofgroup`: `id` leaves its group and goes into the tree or tape next
    /// to the member showing now (`dir` of it), or floats where it was. Alone in its
    /// group, the group is taken away.
    fn move_out_of_group(&mut self, world: &World, id: WindowId, dir: Option<Direction>) -> Effect {
        let Some(g) = self.groups.group_of(id) else {
            return Effect::None;
        };
        let gid = g.id();
        if g.len() == 1 {
            self.groups.dissolve(gid);
            return Effect::Relayout;
        }
        let Some((ws, tiled)) = self.group_place(gid) else {
            return Effect::None;
        };
        if self.leave_group(world, id).is_none() {
            return Effect::None;
        }
        let Some(next) = self.groups.group(gid).map(Group::current) else {
            return Effect::None;
        };
        if tiled {
            self.placed.remove(&id);
            let opts = InsertOptions {
                near: Some(next),
                override_dir: dir,
                ..InsertOptions::default()
            };
            self.insert_with(world, ws, id, opts);
        }
        self.settle(Some(ws));
        let focus = if self.config.group.focus_removed_window {
            id
        } else {
            next
        };
        self.recent.insert(ws, focus);
        Effect::FocusAndRelayout(focus)
    }

    /// The window `dir` of `subject` that a window could be moved into: tiles for a
    /// tile, floating windows for a floating one.
    fn window_toward(&self, world: &World, subject: WindowId, dir: Direction) -> Option<WindowId> {
        let from = self.logical_frame_of(world, subject);
        let tiled = self.is_tiled(subject);
        let candidates = self
            .direction_candidates(world, Some(subject))
            .into_iter()
            .filter(|(id, _)| self.is_tiled(*id) == tiled);
        neighbor(from, dir, candidates)
    }

    /// `moveintogroup` (`moveintoorcreategroup` with `create`).
    fn move_into_group(
        &mut self,
        world: &World,
        subject: WindowId,
        dir: Direction,
        create: bool,
    ) -> Effect {
        let ignore = self.config.group.ignore_group_lock;
        if (!ignore && self.groups.global_lock()) || self.groups.is_denied(subject) {
            return Effect::None;
        }
        let Some(target) = self.window_toward(world, subject, dir) else {
            return Effect::None;
        };
        let own_locked = self.groups.group_of(subject).is_some_and(|g| g.is_locked());
        if !ignore && own_locked {
            return Effect::None;
        }
        let gid = match self.groups.group_of(target) {
            Some(g) if !ignore && g.is_locked() => return Effect::None,
            Some(g) => g.id(),
            None if create => match self.groups.create(target) {
                Some(gid) => gid,
                None => return Effect::None,
            },
            None => return Effect::None,
        };
        self.join_group(world, subject, gid, None)
    }

    /// `movewindoworgroup`, as Hyprland's: into the group that way, out of its own
    /// toward a window that way or toward nothing, else moved as `movewindow`.
    fn move_or_group(&mut self, world: &World, subject: WindowId, dir: Direction) -> Effect {
        let ignore = self.config.group.ignore_group_lock;
        if !ignore && self.groups.global_lock() {
            return self.move_toward(world, subject, dir);
        }
        let target = self.window_toward(world, subject, dir);
        let own = self
            .groups
            .group_of(subject)
            .map(|g| (g.len(), g.is_locked()));
        let own_locked = own.is_some_and(|(_, locked)| locked);
        let set_always = self.group_rules.get(&subject).is_some_and(|r| r.set_always);
        let target_group =
            target.and_then(|t| self.groups.group_of(t).map(|g| (g.id(), g.is_locked())));
        match (target, target_group, own) {
            (Some(_), Some((gid, locked)), _) => {
                if !ignore && (locked || own_locked || self.groups.is_denied(subject)) {
                    self.move_toward(world, subject, dir)
                } else {
                    self.join_group(world, subject, gid, None)
                }
            }
            (Some(_), None, own) => {
                let alone = own.is_some_and(|(len, _)| len == 1);
                if (!ignore && own_locked) || own.is_none() || (alone && set_always) {
                    self.move_toward(world, subject, dir)
                } else {
                    self.move_out_of_group(world, subject, Some(dir))
                }
            }
            (None, _, Some(_)) if ignore || !own_locked => {
                self.move_out_of_group(world, subject, Some(dir))
            }
            (None, _, None) => self.move_toward(world, subject, dir),
            (None, _, Some(_)) => Effect::None,
        }
    }

    /// `binds.movefocus_cycles_groupfirst`: along the group's tabs (down its rows
    /// when stacked) until the last one that way. None past it, for the focus to go
    /// on to the window that way.
    pub(super) fn cycle_in_group(
        &mut self,
        world: &World,
        subject: WindowId,
        dir: Direction,
    ) -> Option<Effect> {
        if !self.config.group.movefocus_cycles_groupfirst {
            return None;
        }
        let g = self.groups.group_of(subject)?;
        let stacked = self.config.group.groupbar.stacked;
        let forward = match (dir, stacked) {
            (Direction::Right, false) | (Direction::Down, true) => true,
            (Direction::Left, false) | (Direction::Up, true) => false,
            _ => return None,
        };
        let i = g.current_index();
        if g.len() <= 1 || (forward && i + 1 == g.len()) || (!forward && i == 0) {
            return None;
        }
        let gid = g.id();
        let (old, new) = self.groups.switch_relative(gid, forward)?;
        Some(self.showing(world, old, new))
    }

    // ---- Commands ----------------------------------------------------------------

    pub(super) fn group_command(
        &mut self,
        world: &World,
        subject: WindowId,
        cmd: GroupCommand,
    ) -> Effect {
        let gid = self.groups.group_of(subject).map(Group::id);
        match cmd {
            GroupCommand::Toggle => match gid {
                Some(gid) => self.dissolve_group(world, gid),
                None => match self.groups.create(subject) {
                    Some(gid) => {
                        if self
                            .group_rules
                            .get(&subject)
                            .is_some_and(|r| r.lock_always)
                        {
                            self.groups.set_lock(gid, Toggle::On);
                        }
                        Effect::Relayout
                    }
                    None => Effect::None,
                },
            },
            GroupCommand::Next | GroupCommand::Prev => {
                let forward = cmd == GroupCommand::Next;
                match gid.and_then(|g| self.groups.switch_relative(g, forward)) {
                    Some((old, new)) => self.showing(world, old, new),
                    None => Effect::None,
                }
            }
            GroupCommand::Active(i) => match gid.and_then(|g| self.groups.switch_index(g, i)) {
                Some((old, new)) => self.showing(world, old, new),
                None => Effect::None,
            },
            GroupCommand::MoveWindow { forward } => {
                if self.groups.move_member(subject, forward) {
                    Effect::Relayout
                } else {
                    Effect::None
                }
            }
            GroupCommand::Lock { all: false, toggle } => {
                if gid.is_some_and(|g| self.groups.set_lock(g, toggle)) {
                    Effect::Relayout
                } else {
                    Effect::None
                }
            }
            // Only a window in no group, as Hyprland's `denywindowfromgroup`.
            GroupCommand::DenyFromGroup(toggle) => {
                if gid.is_none() && self.groups.set_denied(subject, toggle) {
                    Effect::Relayout
                } else {
                    Effect::None
                }
            }
            GroupCommand::MoveInto(dir) => self.move_into_group(world, subject, dir, false),
            GroupCommand::MoveIntoOrCreate(dir) => self.move_into_group(world, subject, dir, true),
            GroupCommand::MoveOut(dir) => match gid {
                Some(g) if self.accepts(g, false) => self.move_out_of_group(world, subject, dir),
                _ => Effect::None,
            },
            GroupCommand::MoveOrGroup(dir) => self.move_or_group(world, subject, dir),
            GroupCommand::Lock { all: true, .. }
            | GroupCommand::AddToGroup { .. }
            | GroupCommand::RemoveFromGroup { .. }
            | GroupCommand::FocusMember { .. } => self.group_by_id(world, cmd),
        }
    }

    /// The commands that name their group and window, and `lockgroups`.
    pub(super) fn group_by_id(&mut self, world: &World, cmd: GroupCommand) -> Effect {
        let managed = |t: &Self, id: WindowId| {
            t.workspace_of(id).is_some()
                && world.window(id).is_some_and(|w| t.in_scope(world, w.pid))
        };
        match cmd {
            GroupCommand::Lock { all: true, toggle } => {
                if self.groups.set_global_lock(toggle) {
                    Effect::Relayout
                } else {
                    Effect::None
                }
            }
            GroupCommand::AddToGroup {
                group,
                window,
                index,
            } => {
                if !managed(self, window)
                    || self.groups.group(group).is_none()
                    || !self.accepts(group, false)
                {
                    return Effect::None;
                }
                if let Some(src) = self.groups.group_of(window)
                    && src.id() != group
                    && src.len() > 1
                {
                    return self.merge_group_into(world, src.id(), group, index);
                }
                self.join_group(world, window, group, index)
            }
            GroupCommand::RemoveFromGroup { group, window } => {
                if self.groups.group_of(window).map(Group::id) != Some(group) {
                    return Effect::None;
                }
                self.move_out_of_group(world, window, None)
            }
            GroupCommand::FocusMember { group, index } => {
                let Some(&member) = self
                    .groups
                    .group(group)
                    .and_then(|g| g.members().get(index))
                else {
                    return Effect::None;
                };
                if !managed(self, member) {
                    return Effect::None;
                }
                let shown = self.activate_member(world, member);
                match self.focus_window(world, member) {
                    Effect::Focus(id) if shown => Effect::FocusAndRelayout(id),
                    Effect::None if shown => Effect::Relayout,
                    effect => effect,
                }
            }
            GroupCommand::Toggle
            | GroupCommand::Next
            | GroupCommand::Prev
            | GroupCommand::Active(_)
            | GroupCommand::MoveWindow { .. }
            | GroupCommand::Lock { all: false, .. }
            | GroupCommand::DenyFromGroup(_)
            | GroupCommand::MoveInto(_)
            | GroupCommand::MoveIntoOrCreate(_)
            | GroupCommand::MoveOut(_)
            | GroupCommand::MoveOrGroup(_) => Effect::None,
        }
    }

    // ---- Windows coming and going --------------------------------------------------

    /// A tile arriving in `ws` that goes into a group rather than a place of its
    /// own: a member of a group taken up from the session (in the place of the one
    /// standing for its group, when it is the one to show), or a new window opened
    /// next to a group (`group.auto_group`). True when it is placed.
    pub(super) fn group_on_arrival(
        &mut self,
        ws: Workspace,
        id: WindowId,
        active: Option<WindowId>,
        fresh: bool,
    ) -> bool {
        if let Some(g) = self.groups.group_of(id) {
            let current = g.current() == id;
            let standing = g
                .members()
                .iter()
                .copied()
                .find(|&m| m != id && self.in_layout(m));
            if let Some(rep) = standing {
                let Some(&rws) = self.placed.get(&rep) else {
                    return false;
                };
                self.placed.insert(id, rws);
                if current && let Some(tree) = self.trees.get_mut(&rws) {
                    tree.replace(rep, id);
                }
                return true;
            }
            if !current {
                self.placed.insert(id, ws);
                return true;
            }
            return false;
        }
        if !fresh || !self.config.group.auto_group || self.groups.is_denied(id) {
            return false;
        }
        let rule = self
            .rules
            .arrivals
            .get(&id)
            .and_then(|s| s.group)
            .unwrap_or_default();
        if rule.barred || rule.deny {
            return false;
        }
        let Some(a) = active.filter(|a| self.placed.get(a) == Some(&ws) && self.in_layout(*a))
        else {
            return false;
        };
        let Some(gid) = self.groups.group_of(a).map(Group::id) else {
            return false;
        };
        if !self.accepts(gid, rule.invade)
            || !self
                .groups
                .add(gid, id, self.config.group.insert_after_current, None)
        {
            return false;
        }
        self.groups.activate(id);
        self.placed.insert(id, ws);
        if let Some(tree) = self.trees.get_mut(&ws) {
            tree.replace(a, id);
        }
        if rule.lock || rule.lock_always {
            self.groups.set_lock(gid, Toggle::On);
        }
        true
    }

    /// What a window's `group` rule does as it arrives: `deny`, then a group of its
    /// own with `set` (unless it joined one), locked with `lock`.
    pub(super) fn apply_group_rule(&mut self, id: WindowId) {
        let Some(rule) = self
            .rules
            .arrivals
            .get_mut(&id)
            .and_then(|s| s.group.take())
        else {
            return;
        };
        if rule.deny {
            self.groups.set_denied(id, Toggle::On);
        }
        if rule.set {
            self.groups.create(id);
        }
        if (rule.lock || rule.lock_always)
            && let Some(gid) = self.groups.group_of(id).map(Group::id)
        {
            self.groups.set_lock(gid, Toggle::On);
        }
        if rule.set_always || rule.lock_always || rule.barred || rule.invade {
            self.group_rules.insert(id, rule);
        }
    }

    /// At every update, after windows came and went: members gone (or away) leave
    /// their groups; each group shows a member laid out, standing for it in its
    /// tree or tape; the others are where it is, as what it is.
    pub(super) fn sync_groups(&mut self, world: &World) {
        let pending = |t: &Self, id: WindowId| {
            t.saved
                .windows
                .get(&id)
                .is_some_and(|w| world.app(w.pid).is_some())
        };
        let saved = &self.saved.windows;
        self.groups
            .retain_windows(|id| world.window(id).is_some() || saved.contains_key(&id));
        if self.groups.is_empty() {
            return;
        }
        let ids: Vec<GroupId> = self.groups.groups().map(Group::id).collect();
        for gid in ids {
            let members = match self.groups.group(gid) {
                Some(g) => g.members().to_vec(),
                None => continue,
            };
            for m in members {
                let here = self.placed.contains_key(&m) || self.floating.contains_key(&m);
                let waiting = !here && world.window(m).is_none() && pending(self, m);
                if !here && !waiting {
                    self.leave_group(world, m);
                }
            }
            self.settle_group(world, gid);
        }
    }

    fn settle_group(&mut self, world: &World, gid: GroupId) {
        let Some(g) = self.groups.group(gid) else {
            return;
        };
        let laid: Vec<WindowId> = g
            .members()
            .iter()
            .copied()
            .filter(|m| self.placed.contains_key(m) || self.floating.contains_key(m))
            .collect();
        let current = g.current();
        let Some(&first) = laid.first() else {
            return;
        };
        let rep = if laid.contains(&current) {
            current
        } else {
            laid.iter()
                .copied()
                .find(|&m| self.in_layout(m))
                .unwrap_or(first)
        };
        self.groups.activate(rep);
        let tiled = self.placed.contains_key(&rep);
        if tiled && !self.in_layout(rep) {
            let other = laid
                .iter()
                .copied()
                .find(|&m| m != rep && self.in_layout(m));
            match other.and_then(|o| Some((o, *self.placed.get(&o)?))) {
                Some((o, ows)) => {
                    self.placed.insert(rep, ows);
                    if let Some(tree) = self.trees.get_mut(&ows) {
                        tree.replace(o, rep);
                    }
                }
                None => {
                    let Some(ws) = self.placed.remove(&rep) else {
                        return;
                    };
                    self.insert(world, ws, rep, None, None);
                }
            }
        }
        let Some(ws) = self.workspace_of(rep) else {
            return;
        };
        for m in laid.into_iter().filter(|&m| m != rep) {
            if self.in_layout(m)
                && let Some(&mws) = self.placed.get(&m)
            {
                self.remove_tile(world, mws, m);
            }
            if tiled {
                self.floating.remove(&m);
                self.placed.insert(m, ws);
            } else {
                self.placed.remove(&m);
                self.floating.insert(m, ws);
            }
            self.pinned.remove(&m);
            self.choose_kind(world, m, tiled);
        }
    }

    // ---- Laying out ------------------------------------------------------------------

    /// The bars of floating groups shown: right above the window and its border,
    /// kept below the top of the visible frame of its display.
    pub(super) fn floating_group_bars(&mut self, world: &World) {
        if self.groups.is_empty() {
            return;
        }
        let border = self.settings.border;
        let displays = world.displays();
        let bars: Vec<GroupBarRect> = self
            .groups
            .groups()
            .filter_map(|g| {
                let c = g.current();
                if !self.floating.contains_key(&c) || self.is_physically_parked(c) {
                    return None;
                }
                let height = self.config.group.groupbar.reserved_height(g.len());
                if height <= 0.0 {
                    return None;
                }
                let frame = self
                    .targets
                    .iter()
                    .rev()
                    .find(|t| t.id == c)
                    .map(|t| t.frame)
                    .or_else(|| world.window(c).map(|w| w.frame))?;
                if hidden(frame, displays) {
                    return None;
                }
                let mut rect = Rect::new(
                    frame.origin.x - border,
                    frame.origin.y - border - height,
                    frame.size.width + 2.0 * border,
                    height,
                );
                if let Some(d) = display_at(displays, frame) {
                    rect.origin.y = rect.origin.y.max(d.visible.origin.y);
                }
                Some(GroupBarRect {
                    group_id: g.id(),
                    current: c,
                    rect,
                    floating: true,
                })
            })
            .collect();
        self.group_bars.extend(bars);
    }

    /// As MeguriWM stops: the members of groups not showing where their group shows.
    pub(super) fn unpark_groups(&self, world: &World, out: &mut Vec<Target>) {
        for g in self.groups.groups() {
            let c = g.current();
            let restore = || {
                let r = self.floats.restore.get(&c)?;
                let m = self.monitor_of(self.workspace_of(c)?)?;
                let o = Self::origin(world, m)?;
                Some(r.frame.offset(o.x, o.y))
            };
            let frame = out
                .iter()
                .find(|t| t.id == c)
                .map(|t| t.frame)
                .or_else(restore)
                .or_else(|| self.scroll_hints.get(&c).map(|h| h.logical))
                .or_else(|| self.targets.iter().find(|t| t.id == c).map(|t| t.frame))
                .filter(|f| !hidden(*f, world.displays()));
            let Some(frame) = frame else {
                continue;
            };
            for &m in g.members().iter().filter(|&&m| m != c) {
                if let Some(w) = world.window(m) {
                    out.push(Target {
                        id: m,
                        pid: w.pid,
                        frame,
                    });
                }
            }
        }
    }

    // ---- Dragging into groups ---------------------------------------------------------

    /// The group a window let go of at `at` goes into, as `group.drag_into_group`
    /// has it: onto a bar, or (a tile, unless only into bars) onto a tile of a
    /// group.
    pub(super) fn drop_group(&self, id: WindowId, at: Point, tile: bool) -> Option<GroupId> {
        let cfg = &self.config.group;
        if cfg.drag_into_group == DragIntoGroup::Disabled || self.groups.is_denied(id) {
            return None;
        }
        let own = self.groups.group_of(id);
        // A group carried whole would leave its other members behind.
        if own.is_some_and(|g| g.len() > 1) {
            return None;
        }
        let grouped = own.is_some();
        let gid = if let Some(bar) = self
            .group_bars
            .iter()
            .find(|b| b.current != id && b.rect.contains(at))
        {
            if (grouped && !cfg.merge_groups_on_groupbar)
                || (!tile && !bar.floating && !cfg.merge_floated_into_tiled_on_groupbar)
            {
                return None;
            }
            bar.group_id
        } else if tile && cfg.drag_into_group == DragIntoGroup::Enabled {
            if grouped && !cfg.merge_groups_on_drag {
                return None;
            }
            let hit = self.targets.iter().find(|t| {
                t.id != id
                    && self.is_tiled(t.id)
                    && !self.is_physically_parked(t.id)
                    && t.frame.contains(at)
            })?;
            self.groups.group_of(hit.id)?.id()
        } else {
            return None;
        };
        self.accepts(gid, false).then_some(gid)
    }

    /// A window let go of over a group joins it.
    pub(super) fn drop_into_group(&mut self, world: &World, id: WindowId, gid: GroupId) {
        self.join_group(world, id, gid, None);
    }
}
