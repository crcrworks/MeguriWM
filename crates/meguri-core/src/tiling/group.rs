use super::Tiling;
use super::floating::Restore;
use super::types::{Effect, Target, Toggle, Workspace};
use crate::border::BorderKind;
use crate::event::WindowId;
use crate::geometry::{Point, Rect};
use crate::group::{
    DragIntoGroup, Group, GroupBarConfig, GroupBarRect, GroupCommand, GroupId, Groups,
    RemoveOutcome,
};
use crate::layout::{Direction, InsertOptions, LayoutKind, neighbor};
use crate::workspace::{display_at, hidden};
use crate::world::{Manage, World};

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

    /// Kept out of groups by a rule (`group = "deny"`).
    pub fn is_denied_from_group(&self, id: WindowId) -> bool {
        self.groups.is_window_denied(id)
    }

    /// Which colours its border takes, as Hyprland's `getBorderColor`: a group
    /// locked (or every group) has its own.
    pub fn border_kind(&self, id: WindowId) -> BorderKind {
        match self.groups.group_of(id) {
            Some(g) if self.groups.is_locked(g.id(), false) => BorderKind::GroupLocked,
            Some(_) => BorderKind::Group,
            None if self.groups.is_window_denied(id) => BorderKind::NoGroup,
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

    pub(super) fn group_place(&self, gid: GroupId) -> Option<(Workspace, bool)> {
        let c = self.groups.group(gid)?.current();
        match self.placed.get(&c) {
            Some(&ws) => Some((ws, true)),
            None => self.floating.get(&c).map(|&ws| (ws, false)),
        }
    }

    /// Whether `gid` takes a window: not denied, and not locked unless the lock is
    /// ignored or the window opens to `invade`.
    pub(super) fn accepts(&self, gid: GroupId, invade: bool) -> bool {
        self.groups.group(gid).is_some_and(|g| !g.is_denied())
            && (invade
                || !self
                    .groups
                    .is_locked(gid, self.config.group.ignore_group_lock))
    }

    /// Whether `id` may leave its group for another one ([`Groups::may_leave`]).
    pub(super) fn may_leave(&self, id: WindowId) -> bool {
        self.groups.may_leave(
            self.groups.group_of(id).map(Group::id),
            self.config.group.ignore_group_lock,
        )
    }

    fn in_layout(&self, id: WindowId) -> bool {
        self.placed
            .get(&id)
            .and_then(|ws| self.trees.get(ws))
            .is_some_and(|t| t.contains(id))
    }

    /// Floats `id` (`tiled` false) or tiles it, over what it would be, or what the
    /// user chose.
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

    /// The other members of the group of `id` float (`tiled` false) or tile as it
    /// does, none of them pinned: a group floats or tiles whole, as Hyprland's
    /// `togglefloating` does its target.
    pub(super) fn choose_group_kind(&mut self, world: &World, id: WindowId, tiled: bool) {
        let Some(members) = self.groups.group_of(id).map(|g| g.members().to_vec()) else {
            return;
        };
        for m in members.into_iter().filter(|&m| m != id) {
            self.choose_kind(world, m, tiled);
            self.pinned.remove(&m);
        }
    }

    fn floating_frame(&self, world: &World, id: WindowId) -> Option<Rect> {
        self.floats
            .resized
            .get(&id)
            .map(|r| r.frame)
            .or_else(|| world.window(id).map(|w| w.frame))
    }

    /// Where a floating window shows: where it is going or is, else (closed, or
    /// parked already) where it was at the last layout.
    fn last_floating_frame(&self, world: &World, id: WindowId) -> Option<Rect> {
        self.floating_frame(world, id)
            .filter(|f| !hidden(*f, world.displays()))
            .or_else(|| {
                let r = self.floats.anchors.get(&id)?;
                let o = Self::origin(world, self.monitor_of(*self.floating.get(&id)?)?)?;
                Some(r.offset(o.x, o.y))
            })
    }

    /// `new` takes the place of `old` in the layout: its tile, or (floating) the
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
            } else if let Some(frame) = self.last_floating_frame(world, old) {
                self.resize_floating(new, frame);
            }
            self.floats.resized.remove(&old);
            if self.recent.get(&ws) == Some(&old) {
                self.recent.insert(ws, new);
            }
        }
    }

    fn showing(&mut self, world: &World, old: WindowId, new: WindowId) -> Effect {
        self.show_in_place(world, old, new);
        if let Some(ws) = self.workspace_of(new) {
            self.recent.insert(ws, new);
        }
        Effect::FocusAndRelayout(new)
    }

    pub(super) fn activate_member(&mut self, world: &World, id: WindowId) -> bool {
        match self.groups.activate(id) {
            Some((old, new)) => {
                self.show_in_place(world, old, new);
                true
            }
            None => false,
        }
    }

    /// A member that did not show and floats goes back to where its group shows,
    /// out of the corner it was parked in: at once on a workspace shown, else as its
    /// workspace shows again or as it comes back (minimized, it went away).
    pub(super) fn leave_group(&mut self, world: &World, id: WindowId) -> Option<RemoveOutcome> {
        let out = self.groups.remove(id)?;
        if let Some(next) = out.next_current {
            self.show_in_place(world, id, next);
        } else if !out.was_current
            && let Some(&ws) = self.floating.get(&id)
            && let Some(current) = self.groups.group(out.group).map(Group::current)
        {
            let parked = world
                .window(id)
                .is_none_or(|w| hidden(w.frame, world.displays()));
            let shown = self.is_shown(ws);
            if let Some(r) = self.floats.restore.get(&current).copied() {
                self.floats.restore.insert(id, r);
            } else if let Some(frame) = self.last_floating_frame(world, current) {
                if shown && !parked {
                    self.resize_floating(id, frame);
                } else if let Some(o) = self.monitor_of(ws).and_then(|m| Self::origin(world, m)) {
                    self.floats.restore.insert(
                        id,
                        Restore {
                            frame: frame.offset(-o.x, -o.y),
                            seen_parked: false,
                            given: !shown,
                        },
                    );
                }
            }
        }
        Some(out)
    }

    /// `id` goes into `gid` and shows there, out of its own group and its place:
    /// as Hyprland's `moveWindowIntoGroup`, it becomes a tile or floats as the
    /// group does. Not out of a locked group, unless the lock is ignored. Focused
    /// with `focus`, if the group shows.
    pub(super) fn join_group(
        &mut self,
        world: &World,
        id: WindowId,
        gid: GroupId,
        at: Option<usize>,
        focus: bool,
    ) -> Effect {
        if self.groups.is_window_denied(id)
            || self.groups.group_of(id).map(Group::id) == Some(gid)
            || self.groups.group(gid).is_none_or(Group::is_denied)
            || !self.may_leave(id)
        {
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
        self.focus_joined(ws, id, focus)
    }

    /// Never a window of a workspace not shown, which is parked: macOS would bring
    /// it out of its corner.
    fn focus_joined(&mut self, ws: Workspace, id: WindowId, focus: bool) -> Effect {
        if !focus || !self.is_shown(ws) {
            return Effect::Relayout;
        }
        if let Some(m) = self.monitor_of(ws) {
            self.focused = Some(m);
        }
        Effect::FocusAndRelayout(id)
    }

    /// Moves every member of `source` into `target` in order starting at `at` (or
    /// the default insertion position), dissolving `source` and showing its active
    /// member in `target` (Hyprland's `g:add(win, index?)` when `win` is grouped).
    /// Not out of a locked group, unless the lock is ignored.
    pub(super) fn merge_group_into(
        &mut self,
        world: &World,
        source: GroupId,
        target: GroupId,
        at: Option<usize>,
        focus: bool,
    ) -> Effect {
        if source == target
            || self
                .groups
                .is_locked(source, self.config.group.ignore_group_lock)
            || self.groups.group(target).is_none_or(Group::is_denied)
        {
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
        if members.iter().any(|&m| self.groups.is_window_denied(m)) {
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
            self.groups.add(target, m, false, Some(insert_at + offset));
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
        self.focus_joined(ws, src_current, focus)
    }

    /// `id` into `gid`: with the whole of its own group, if it is in one.
    pub(super) fn join_or_merge(
        &mut self,
        world: &World,
        id: WindowId,
        gid: GroupId,
        at: Option<usize>,
        focus: bool,
    ) -> Effect {
        match self.groups.group_of(id).map(Group::id) {
            Some(src) if src != gid => self.merge_group_into(world, src, gid, at, focus),
            _ => self.join_group(world, id, gid, at, focus),
        }
    }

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
    /// to the member showing now (`dir` of it: on a tape, a column of its own left
    /// or right of the group's), or floats where it was. Alone in its group, the
    /// group is taken away.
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
            let left = dir == Some(Direction::Left)
                && self.workspace_layout_kind(ws) == LayoutKind::Scrolling
                && self.insert_scrolling_left_of(world, ws, id, next);
            if !left {
                let opts = InsertOptions {
                    near: Some(next),
                    override_dir: dir,
                    ..InsertOptions::default()
                };
                self.insert_with(world, ws, id, opts);
            }
        }
        self.settle(Some(ws));
        let focus = if self.config.group.focus_removed_window {
            id
        } else {
            next
        };
        self.recent.insert(ws, focus);
        if !self.is_shown(ws) {
            return Effect::Relayout;
        }
        Effect::FocusAndRelayout(focus)
    }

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
        if (!ignore && self.groups.global_lock()) || self.groups.is_window_denied(subject) {
            return Effect::None;
        }
        let Some(target) = self.window_toward(world, subject, dir) else {
            return Effect::None;
        };
        if !self.may_leave(subject) {
            return Effect::None;
        }
        let gid = match self.groups.group_of(target) {
            Some(g) if g.is_denied() || (!ignore && g.is_locked()) => return Effect::None,
            Some(g) => g.id(),
            None if create => match self.groups.create(target) {
                Some(gid) => gid,
                None => return Effect::None,
            },
            None => return Effect::None,
        };
        self.join_group(world, subject, gid, None, true)
    }

    /// `movewindoworgroup`, as Hyprland's: into the group that way, out of its own
    /// toward a window that way or toward nothing, else moved as `movewindow`. A
    /// window denied, or toward a group denied, is only moved; so is the last
    /// member of a group a rule keeps (`set always`).
    fn move_or_group(&mut self, world: &World, subject: WindowId, dir: Direction) -> Effect {
        let ignore = self.config.group.ignore_group_lock;
        if !ignore && self.groups.global_lock() {
            return self.move_toward(world, subject, dir);
        }
        let target = self.window_toward(world, subject, dir);
        let own = self
            .groups
            .group_of(subject)
            .map(|g| (g.len(), g.is_locked(), g.is_denied()));
        let own_locked = own.is_some_and(|(_, locked, _)| locked);
        let own_denied = own.is_some_and(|(_, _, denied)| denied);
        let alone = own.is_some_and(|(len, _, _)| len == 1);
        let set_always = self.group_rules.get(&subject).is_some_and(|r| r.set_always);
        let target_group = target.and_then(|t| {
            self.groups
                .group_of(t)
                .map(|g| (g.id(), g.is_locked(), g.is_denied()))
        });
        match (target, target_group, own) {
            (Some(_), Some((gid, locked, denied)), _) => {
                if denied
                    || self.groups.is_window_denied(subject)
                    || (!ignore && (locked || own_locked || own_denied))
                {
                    self.move_toward(world, subject, dir)
                } else {
                    self.join_group(world, subject, gid, None, true)
                }
            }
            (Some(_), None, own) => {
                if (!ignore && own_locked) || own.is_none() || (alone && set_always) {
                    self.move_toward(world, subject, dir)
                } else {
                    self.move_out_of_group(world, subject, Some(dir))
                }
            }
            (None, _, Some(_)) if alone && set_always => self.move_toward(world, subject, dir),
            (None, _, Some(_)) if ignore || !own_locked => {
                self.move_out_of_group(world, subject, Some(dir))
            }
            (None, _, None) => self.move_toward(world, subject, dir),
            (None, _, Some(_)) => Effect::None,
        }
    }

    /// `binds.movefocus_cycles_groupfirst`: left and right along the group's tabs,
    /// as Hyprland's, stacked or not, until the last one that way. Past it, round to
    /// the other end when nothing is that way and there is one display; else None,
    /// for the focus to go on that way.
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
        let forward = match dir {
            Direction::Right => true,
            Direction::Left => false,
            Direction::Up | Direction::Down => return None,
        };
        if g.len() <= 1 {
            return None;
        }
        let i = g.current_index();
        let gid = g.id();
        let at_end = (forward && i + 1 == g.len()) || (!forward && i == 0);
        if at_end {
            let from = self.logical_frame_of(world, subject);
            let candidates = self.direction_candidates(world, Some(subject));
            if neighbor(from, dir, candidates).is_some() || world.displays().len() != 1 {
                return None;
            }
        }
        let (old, new) = self.groups.switch_relative(gid, forward)?;
        Some(self.showing(world, old, new))
    }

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
                        // Never pinned and grouped at once.
                        self.pinned.remove(&subject);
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
            // Of the window's group, as Hyprland's `denywindowfromgroup`.
            GroupCommand::DenyFromGroup(toggle) => {
                if gid.is_some_and(|g| self.groups.set_group_denied(g, toggle)) {
                    Effect::Relayout
                } else {
                    Effect::None
                }
            }
            GroupCommand::MoveInto(dir) => self.move_into_group(world, subject, dir, false),
            GroupCommand::MoveIntoOrCreate(dir) => self.move_into_group(world, subject, dir, true),
            // Only every group locked holds a window in, as Hyprland's.
            GroupCommand::MoveOut(dir) => {
                let ignore = self.config.group.ignore_group_lock;
                if gid.is_some() && (ignore || !self.groups.global_lock()) {
                    self.move_out_of_group(world, subject, dir)
                } else {
                    Effect::None
                }
            }
            GroupCommand::MoveOrGroup(dir) => self.move_or_group(world, subject, dir),
            GroupCommand::Lock { all: true, .. }
            | GroupCommand::AddToGroup { .. }
            | GroupCommand::RemoveFromGroup { .. }
            | GroupCommand::FocusMember { .. }
            | GroupCommand::SwitchMember { .. } => self.group_by_id(world, cmd),
        }
    }

    pub(super) fn group_by_id(&mut self, world: &World, cmd: GroupCommand) -> Effect {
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
                if !self.managed(world, window) || !self.accepts(group, false) {
                    return Effect::None;
                }
                self.join_or_merge(world, window, group, index, true)
            }
            GroupCommand::RemoveFromGroup { group, window } => {
                if self.groups.group_of(window).map(Group::id) != Some(group) {
                    return Effect::None;
                }
                self.move_out_of_group(world, window, None)
            }
            GroupCommand::FocusMember { group, index } => {
                let Some(member) = self.member_at(world, group, index) else {
                    return Effect::None;
                };
                let shown = self.activate_member(world, member);
                match self.focus_window(world, member) {
                    Effect::Focus(id) if shown => Effect::FocusAndRelayout(id),
                    Effect::None if shown => Effect::Relayout,
                    effect => effect,
                }
            }
            GroupCommand::SwitchMember { group, index } => {
                let (Some(member), Some(old)) = (
                    self.member_at(world, group, index),
                    self.groups.group(group).map(Group::current),
                ) else {
                    return Effect::None;
                };
                let focused = self.focused_window(world) == Some(old);
                if !self.activate_member(world, member) {
                    return Effect::None;
                }
                if !focused {
                    return Effect::Relayout;
                }
                if let Some(ws) = self.workspace_of(member) {
                    self.recent.insert(ws, member);
                }
                Effect::FocusAndRelayout(member)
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

    fn managed(&self, world: &World, id: WindowId) -> bool {
        self.workspace_of(id).is_some()
            && world
                .window(id)
                .is_some_and(|w| self.in_scope(world, w.pid))
    }

    fn member_at(&self, world: &World, group: GroupId, index: usize) -> Option<WindowId> {
        let member = *self.groups.group(group)?.members().get(index)?;
        self.managed(world, member).then_some(member)
    }

    /// A tile arriving: back into the group it is in (in the place of the member
    /// standing for it), or into the group focused there ([`Tiling::auto_group`]).
    /// True when it takes no place of its own in the layout.
    pub(super) fn group_on_arrival(
        &mut self,
        world: &World,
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
        fresh && self.auto_group(world, ws, id, active)
    }

    /// `group.auto_group`: a window opening joins the group focused in `ws`, as a
    /// tile or floating as that group is; as Hyprland, never one that would float
    /// by itself, nor one floated into a group tiled. It shows unless it opens
    /// behind (neither focused nor of the app in front), when the member showing
    /// stays. True when it joined.
    pub(super) fn auto_group(
        &mut self,
        world: &World,
        ws: Workspace,
        id: WindowId,
        active: Option<WindowId>,
    ) -> bool {
        if !self.config.group.auto_group || self.groups.is_window_denied(id) {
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
        let Some(g) = active.and_then(|a| self.groups.group_of(a)) else {
            return false;
        };
        let (gid, old) = (g.id(), g.current());
        let Some((gws, tiled)) = self.group_place(gid) else {
            return false;
        };
        let standing = !tiled || self.in_layout(old);
        let floats_by_itself = matches!(world.manage(id), Some(Manage::Float(_)));
        let floated_into_tiles = tiled && self.floating.contains_key(&id);
        if gws != ws
            || !standing
            || floats_by_itself
            || floated_into_tiles
            || !self.accepts(gid, rule.invade)
        {
            return false;
        }
        if !self
            .groups
            .add(gid, id, self.config.group.insert_after_current, None)
        {
            return false;
        }
        self.pinned.remove(&id);
        self.choose_kind(world, id, tiled);
        if tiled {
            self.floating.remove(&id);
            self.placed.insert(id, ws);
        } else {
            self.placed.remove(&id);
            self.floating.insert(id, ws);
        }
        let behind = world.focused_window() != Some(id)
            && world
                .window(id)
                .is_none_or(|w| world.frontmost() != Some(w.pid));
        if !behind {
            self.groups.activate(id);
            self.show_in_place(world, old, id);
        }
        if rule.lock || rule.lock_always {
            self.groups.set_lock(gid, Toggle::On);
        }
        true
    }

    pub(super) fn apply_group_rule(&mut self, id: WindowId) {
        let Some(rule) = self
            .rules
            .arrivals
            .get_mut(&id)
            .and_then(|s| s.group.take())
        else {
            return;
        };
        if rule.set && self.groups.create(id).is_some() {
            self.pinned.remove(&id);
        }
        if rule.deny {
            self.groups.set_window_denied(id, Toggle::On);
            // As Hyprland's group takes on the rules of its windows.
            if let Some(gid) = self.groups.group_of(id).map(Group::id) {
                self.groups.set_group_denied(gid, Toggle::On);
            }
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

    /// `set always` and `lock always` hold for as long as the window lives: back
    /// from away (minimized, hidden) out of its group, it is a group again.
    pub(super) fn apply_always(&mut self, id: WindowId) {
        let Some(rule) = self.group_rules.get(&id).copied() else {
            return;
        };
        if rule.set_always && self.groups.create(id).is_some() {
            self.pinned.remove(&id);
        }
        if rule.lock_always
            && let Some(gid) = self.groups.group_of(id).map(Group::id)
        {
            self.groups.set_lock(gid, Toggle::On);
        }
    }

    pub(super) fn sync_groups(&mut self, world: &World) {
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
                if !self.placed.contains_key(&m) && !self.floating.contains_key(&m) {
                    self.leave_group(world, m);
                }
            }
            self.settle_group(world, gid);
        }
    }

    /// Every member where the one showing is, of its kind, and the one showing in
    /// the layout. Not a group whose member showing a move carries: it goes back
    /// into the layout, its members with it, as it is let go of.
    fn settle_group(&mut self, world: &World, gid: GroupId) {
        let Some(g) = self.groups.group(gid) else {
            return;
        };
        let current = g.current();
        if self.carried_tile() == Some(current) {
            return;
        }
        let laid: Vec<WindowId> = g
            .members()
            .iter()
            .copied()
            .filter(|m| self.placed.contains_key(m) || self.floating.contains_key(m))
            .collect();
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

    /// Right above the window and its border, never over it: cut at the top of the
    /// visible frame of its display, none when nothing of it is left there.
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
                if let Some(d) = display_at(displays, frame)
                    && rect.origin.y < d.visible.origin.y
                {
                    let bottom = rect.max_y();
                    rect.origin.y = d.visible.origin.y;
                    rect.size.height = bottom - rect.origin.y;
                }
                if rect.size.height <= 0.0 {
                    return None;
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
                .or_else(|| world.window(c).map(|w| w.frame))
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

    /// The group a window let go of at `at` goes into, as `group.drag_into_group`
    /// has it: onto a bar, or (a tile, unless only into bars) onto a tile of a
    /// group. Its own group goes whole, unless that is locked. What is in front
    /// takes it: a special workspace open over the numbered one under it (whose
    /// windows take none), a floating bar over a tiled one.
    pub(super) fn drop_group(&self, id: WindowId, at: Point, tile: bool) -> Option<GroupId> {
        let cfg = &self.config.group;
        if cfg.drag_into_group == DragIntoGroup::Disabled
            || self.groups.is_window_denied(id)
            || !self.may_leave(id)
        {
            return None;
        }
        let grouped = self.groups.is_grouped(id);
        let bar = self
            .group_bars
            .iter()
            .filter(|b| b.current != id && b.rect.contains(at) && !self.under_special(b.current))
            .max_by_key(|b| (self.in_special(b.current), b.floating));
        let gid = if let Some(bar) = bar {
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
            let hit = self
                .targets
                .iter()
                .filter(|t| {
                    t.id != id
                        && self.is_tiled(t.id)
                        && !self.is_physically_parked(t.id)
                        && !self.under_special(t.id)
                        && t.frame.contains(at)
                })
                .max_by_key(|t| self.in_special(t.id))?;
            self.groups.group_of(hit.id)?.id()
        } else {
            return None;
        };
        self.accepts(gid, false).then_some(gid)
    }

    pub(super) fn drop_into_group(&mut self, world: &World, id: WindowId, gid: GroupId) {
        self.join_or_merge(world, id, gid, None, true);
    }
}
