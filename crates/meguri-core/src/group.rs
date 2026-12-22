//! Hyprland's window groups: windows stacked into one place of the layout, of which
//! one at a time (the group's current member) shows, with a bar of tabs above it.
//!
//! [`Groups`] is the registry: which windows are in which group, in what order, and
//! which shows. Where a group sits is up to [`crate::tiling::Tiling`]: its current
//! member stands for it in the layout (a tile of a tree or tape, or a floating
//! window), and the other members are parked.

use crate::border::{Color, Gradient};
use crate::event::WindowId;
use crate::geometry::Rect;
use crate::layout::Direction;
use crate::tiling::Toggle;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GroupId(pub u64);

/// Never empty, and `current` is always one of `members`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    id: GroupId,
    members: Vec<WindowId>,
    current: usize,
    locked: bool,
    denied: bool,
}

impl Group {
    pub fn id(&self) -> GroupId {
        self.id
    }

    /// In the order of the tabs.
    pub fn members(&self) -> &[WindowId] {
        &self.members
    }

    pub fn current_index(&self) -> usize {
        self.current
    }

    pub fn current(&self) -> WindowId {
        self.members[self.current]
    }

    pub fn len(&self) -> usize {
        self.members.len()
    }

    /// Always false: a group is never left empty. For clippy's `len` convention.
    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    /// Its own lock (`lockactivegroup`), not the global one.
    pub fn is_locked(&self) -> bool {
        self.locked
    }

    /// Refuses every window (`denywindowfromgroup`), whatever the locks say.
    pub fn is_denied(&self) -> bool {
        self.denied
    }

    pub fn contains(&self, id: WindowId) -> bool {
        self.members.contains(&id)
    }

    pub fn index_of(&self, id: WindowId) -> Option<usize> {
        self.members.iter().position(|&m| m == id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoveOutcome {
    pub group: GroupId,
    pub was_current: bool,
    /// The member showing now, when the window removed was the one showing and
    /// others are left.
    pub next_current: Option<WindowId>,
    pub dissolved: bool,
}

/// Every group, and the windows a rule keeps out of groups (`group = "deny"`). Each
/// window is in at most one group.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Groups {
    groups: BTreeMap<GroupId, Group>,
    by_window: BTreeMap<WindowId, GroupId>,
    denied: BTreeSet<WindowId>,
    global_lock: bool,
    next_id: u64,
}

fn toggled(now: bool, toggle: Toggle) -> bool {
    match toggle {
        Toggle::Toggle => !now,
        Toggle::On => true,
        Toggle::Off => false,
    }
}

impl Groups {
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    pub fn group_of(&self, id: WindowId) -> Option<&Group> {
        self.by_window.get(&id).and_then(|g| self.groups.get(g))
    }

    pub fn group(&self, gid: GroupId) -> Option<&Group> {
        self.groups.get(&gid)
    }

    pub fn groups(&self) -> impl Iterator<Item = &Group> {
        self.groups.values()
    }

    pub fn is_grouped(&self, id: WindowId) -> bool {
        self.by_window.contains_key(&id)
    }

    pub fn is_current(&self, id: WindowId) -> bool {
        self.group_of(id).is_some_and(|g| g.current() == id)
    }

    pub fn is_hidden_member(&self, id: WindowId) -> bool {
        self.group_of(id).is_some_and(|g| g.current() != id)
    }

    /// Kept out of groups by a rule (`group = "deny"`).
    pub fn is_window_denied(&self, id: WindowId) -> bool {
        self.denied.contains(&id)
    }

    /// Returns whether it changed.
    pub fn set_window_denied(&mut self, id: WindowId, toggle: Toggle) -> bool {
        let now = self.denied.contains(&id);
        let deny = toggled(now, toggle);
        if deny == now {
            return false;
        }
        if deny {
            self.denied.insert(id);
        } else {
            self.denied.remove(&id);
        }
        true
    }

    pub fn global_lock(&self) -> bool {
        self.global_lock
    }

    /// Returns whether it changed.
    pub fn set_global_lock(&mut self, toggle: Toggle) -> bool {
        let lock = toggled(self.global_lock, toggle);
        std::mem::replace(&mut self.global_lock, lock) != lock
    }

    /// Whether `gid` refuses windows: locked itself or by the global lock, unless
    /// `ignore_lock` (`binds.ignore_group_lock`). A group that does not exist is
    /// not locked.
    pub fn is_locked(&self, gid: GroupId, ignore_lock: bool) -> bool {
        !ignore_lock && (self.global_lock || self.groups.get(&gid).is_some_and(|g| g.locked))
    }

    /// Returns whether it changed.
    pub fn set_lock(&mut self, gid: GroupId, toggle: Toggle) -> bool {
        let Some(g) = self.groups.get_mut(&gid) else {
            return false;
        };
        let lock = toggled(g.locked, toggle);
        std::mem::replace(&mut g.locked, lock) != lock
    }

    /// `denywindowfromgroup`. Returns whether it changed.
    pub fn set_group_denied(&mut self, gid: GroupId, toggle: Toggle) -> bool {
        let Some(g) = self.groups.get_mut(&gid) else {
            return false;
        };
        let deny = toggled(g.denied, toggle);
        std::mem::replace(&mut g.denied, deny) != deny
    }

    /// Whether a window of the group `source` (None for one in no group) may leave
    /// it for another, as Hyprland's `canBeGroupedInto` asks of the source: not out
    /// of a locked group, or with every group locked, unless `ignore_lock`.
    pub fn may_leave(&self, source: Option<GroupId>, ignore_lock: bool) -> bool {
        source.is_none_or(|gid| !self.is_locked(gid, ignore_lock))
    }

    /// A group of `id` alone. None when it is in a group already, or denied.
    pub fn create(&mut self, id: WindowId) -> Option<GroupId> {
        if self.is_grouped(id) || self.is_window_denied(id) {
            return None;
        }
        Some(self.insert_group(vec![id], 0, false, false))
    }

    fn insert_group(
        &mut self,
        members: Vec<WindowId>,
        current: usize,
        locked: bool,
        denied: bool,
    ) -> GroupId {
        let id = GroupId(self.next_id);
        self.next_id += 1;
        for &m in &members {
            self.by_window.insert(m, id);
        }
        self.groups.insert(
            id,
            Group {
                id,
                members,
                current,
                locked,
                denied,
            },
        );
        id
    }

    /// Takes the group apart: its members, and the one that showed.
    pub fn dissolve(&mut self, gid: GroupId) -> Option<(Vec<WindowId>, WindowId)> {
        let g = self.groups.remove(&gid)?;
        for m in &g.members {
            self.by_window.remove(m);
        }
        let current = g.current();
        Some((g.members, current))
    }

    /// Puts `id` into `target` at `at` (0 to its length), else right after the member
    /// showing with `insert_after_current`, else last. It does not show yet
    /// ([`Groups::activate`]). False for a window denied, one already in `target`, a
    /// target denied or one that does not exist; one in another group leaves it.
    pub fn add(
        &mut self,
        target: GroupId,
        id: WindowId,
        insert_after_current: bool,
        at: Option<usize>,
    ) -> bool {
        if self.is_window_denied(id) || self.groups.get(&target).is_none_or(|g| g.denied) {
            return false;
        }
        self.put(target, id, insert_after_current, at)
    }

    fn put(
        &mut self,
        target: GroupId,
        id: WindowId,
        insert_after_current: bool,
        at: Option<usize>,
    ) -> bool {
        if self.by_window.get(&id) == Some(&target) || !self.groups.contains_key(&target) {
            return false;
        }
        self.remove(id);
        let Some(g) = self.groups.get_mut(&target) else {
            return false;
        };
        let i = match at {
            Some(i) => i.min(g.members.len()),
            None if insert_after_current => g.current + 1,
            None => g.members.len(),
        };
        g.members.insert(i, id);
        if i <= g.current {
            g.current += 1;
        }
        self.by_window.insert(id, target);
        true
    }

    /// Takes `id` out of its group. The member before it shows in its place (the
    /// new first one when it was first), as Hyprland's `CGroup::remove`.
    pub fn remove(&mut self, id: WindowId) -> Option<RemoveOutcome> {
        let gid = self.by_window.remove(&id)?;
        let g = self.groups.get_mut(&gid)?;
        let i = g.index_of(id)?;
        let was_current = i == g.current;
        g.members.remove(i);
        if g.members.is_empty() {
            self.groups.remove(&gid);
            return Some(RemoveOutcome {
                group: gid,
                was_current,
                next_current: None,
                dissolved: true,
            });
        }
        if i < g.current || (i == g.current && i > 0) {
            g.current -= 1;
        }
        Some(RemoveOutcome {
            group: gid,
            was_current,
            next_current: was_current.then(|| g.current()),
            dissolved: false,
        })
    }

    /// The next member shows (the previous one without `forward`), round the ends:
    /// the one that showed and the one that shows. None for a group of one.
    pub fn switch_relative(&mut self, gid: GroupId, forward: bool) -> Option<(WindowId, WindowId)> {
        let g = self.groups.get_mut(&gid)?;
        let n = g.members.len();
        if n <= 1 {
            return None;
        }
        let old = g.current();
        g.current = if forward {
            (g.current + 1) % n
        } else {
            (g.current + n - 1) % n
        };
        Some((old, g.current()))
    }

    /// Hyprland's `changegroupactive N`: from 1, 0 or less for the last. None past
    /// the last, or when that member shows already.
    pub fn switch_index(
        &mut self,
        gid: GroupId,
        index_1based: i64,
    ) -> Option<(WindowId, WindowId)> {
        let g = self.groups.get_mut(&gid)?;
        let n = g.members.len();
        let i = if index_1based <= 0 {
            n - 1
        } else {
            usize::try_from(index_1based - 1).ok().filter(|&i| i < n)?
        };
        let old = g.current();
        g.current = i;
        (old != g.current()).then(|| (old, g.current()))
    }

    /// `id` shows in its group: the one that showed and `id`. None when it is not in
    /// a group or shows already.
    pub fn activate(&mut self, id: WindowId) -> Option<(WindowId, WindowId)> {
        let gid = *self.by_window.get(&id)?;
        let g = self.groups.get_mut(&gid)?;
        let i = g.index_of(id)?;
        if i == g.current {
            return None;
        }
        let old = g.current();
        g.current = i;
        Some((old, id))
    }

    /// `movegroupwindow`: `id` changes places with the member after it (before it
    /// without `forward`), round the ends, as Hyprland's `swapWithNext`. The member
    /// showing stays the same window.
    pub fn move_member(&mut self, id: WindowId, forward: bool) -> bool {
        let Some(&gid) = self.by_window.get(&id) else {
            return false;
        };
        let Some(g) = self.groups.get_mut(&gid) else {
            return false;
        };
        let n = g.members.len();
        let Some(i) = g.index_of(id).filter(|_| n > 1) else {
            return false;
        };
        let showing = g.current();
        let j = if forward {
            (i + 1) % n
        } else {
            (i + n - 1) % n
        };
        g.members.swap(i, j);
        g.current = g.index_of(showing).unwrap_or(0);
        true
    }

    /// Forgets the windows denied that `keep` does not keep. Members of groups are
    /// taken out by [`Groups::remove`], which the layout has to follow.
    pub fn retain_windows(&mut self, keep: impl Fn(WindowId) -> bool) {
        self.denied.retain(|&id| keep(id));
    }

    /// A group taken up from the session. Members in another group already, or
    /// twice, are left out; None when none is left.
    pub fn restore_group(
        &mut self,
        members: Vec<WindowId>,
        current: usize,
        locked: bool,
        denied: bool,
    ) -> Option<GroupId> {
        let showing = members.get(current).copied();
        let mut kept: Vec<WindowId> = Vec::with_capacity(members.len());
        for m in members {
            if !self.is_grouped(m) && !kept.contains(&m) {
                kept.push(m);
            }
        }
        if kept.is_empty() {
            return None;
        }
        let current = showing
            .and_then(|s| kept.iter().position(|&m| m == s))
            .unwrap_or(0);
        Some(self.insert_group(kept, current, locked, denied))
    }

    /// A member of a group taken up from the session that comes after the group,
    /// at `at`: in spite of the group's lock or denial, which were its own.
    pub fn restore_member(&mut self, gid: GroupId, id: WindowId, at: usize) -> bool {
        !self.is_grouped(id) && self.put(gid, id, false, Some(at))
    }
}

/// `group.drag_into_group`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DragIntoGroup {
    Disabled = 0,
    #[default]
    Enabled = 1,
    OnlyIntoGroupbar = 2,
}

impl DragIntoGroup {
    pub fn from_int(n: i64) -> Self {
        match n {
            0 => Self::Disabled,
            2 => Self::OnlyIntoGroupbar,
            _ => Self::Enabled,
        }
    }
}

/// `group.groupbar.*`, with Hyprland's defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupBarConfig {
    pub enabled: bool,
    pub disable_when_only: bool,
    pub font_family: String,
    pub font_size: i32,
    pub font_weight_active: u16,
    pub font_weight_inactive: u16,
    pub gradients: bool,
    pub height: i32,
    pub indicator_gap: i32,
    pub indicator_height: i32,
    pub priority: i32,
    pub render_titles: bool,
    pub text_offset: i32,
    pub text_padding: i32,
    pub scrolling: bool,
    pub rounding: i32,
    pub rounding_power: f64,
    pub gradient_rounding: i32,
    pub gradient_rounding_power: f64,
    pub round_only_edges: bool,
    pub gradient_round_only_edges: bool,
    pub text_color: Color,
    /// `None` (Hyprland's -1) for `text_color`.
    pub text_color_inactive: Option<Color>,
    pub text_color_locked_active: Option<Color>,
    pub text_color_locked_inactive: Option<Color>,
    /// Between tabs.
    pub gaps_in: i32,
    /// Between the bar and the window, and above the bar with `keep_upper_gap`.
    pub gaps_out: i32,
    pub keep_upper_gap: bool,
    pub stacked: bool,
    pub blur: bool,
    pub middle_click_close: bool,
    pub col_active: Gradient,
    pub col_inactive: Gradient,
    pub col_locked_active: Gradient,
    pub col_locked_inactive: Gradient,
}

impl Default for GroupBarConfig {
    fn default() -> Self {
        let solid = |argb| Gradient::solid(Color::argb(argb));
        Self {
            enabled: true,
            disable_when_only: false,
            font_family: String::new(),
            font_size: 8,
            font_weight_active: 400,
            font_weight_inactive: 400,
            gradients: false,
            height: 14,
            indicator_gap: 0,
            indicator_height: 3,
            priority: 3,
            render_titles: true,
            text_offset: 0,
            text_padding: 0,
            scrolling: true,
            rounding: 1,
            rounding_power: 2.0,
            gradient_rounding: 2,
            gradient_rounding_power: 2.0,
            round_only_edges: true,
            gradient_round_only_edges: true,
            text_color: Color::argb(0xffffffff),
            text_color_inactive: None,
            text_color_locked_active: None,
            text_color_locked_inactive: None,
            gaps_in: 2,
            gaps_out: 2,
            keep_upper_gap: true,
            stacked: false,
            blur: false,
            middle_click_close: true,
            col_active: solid(0x66ffff00),
            col_inactive: solid(0x66777700),
            col_locked_active: solid(0x66ff5500),
            col_locked_inactive: solid(0x66775500),
        }
    }
}

impl GroupBarConfig {
    /// The height of one row of tabs, as Hyprland's `ONEBARHEIGHT`: the indicator,
    /// the gap above it, the title or gradient strip when either is drawn, and
    /// `gaps_out` between the row and what is below it.
    pub fn row_height(&self) -> f64 {
        let strip = if self.gradients || self.render_titles {
            self.height
        } else {
            0
        };
        f64::from(
            self.gaps_out.max(0)
                + self.indicator_height.max(0)
                + self.indicator_gap.max(0)
                + strip.max(0),
        )
    }

    /// How much of the top of its place a group of `member_count` gives its bar, as
    /// Hyprland's `CHyprGroupBarDecoration` reserves: one row (a row per member when
    /// `stacked`), and `gaps_out` above with `keep_upper_gap`. 0 for no bar.
    pub fn reserved_height(&self, member_count: usize) -> f64 {
        if !self.enabled || member_count == 0 || (self.disable_when_only && member_count == 1) {
            return 0.0;
        }
        let rows = if self.stacked {
            member_count as f64
        } else {
            1.0
        };
        let upper = if self.keep_upper_gap {
            f64::from(self.gaps_out.max(0))
        } else {
            0.0
        };
        self.row_height() * rows + upper
    }
}

/// `group.*` and the group options of `binds.*`, with Hyprland's defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupConfig {
    /// A new tile opened next to a group joins it.
    pub auto_group: bool,
    pub insert_after_current: bool,
    /// `moveoutofgroup` focuses the window taken out, not the one showing now.
    pub focus_removed_window: bool,
    pub merge_groups_on_drag: bool,
    pub merge_groups_on_groupbar: bool,
    pub merge_floated_into_tiled_on_groupbar: bool,
    /// `movetoworkspace` puts the window into the solitary unlocked group there.
    pub group_on_movetoworkspace: bool,
    pub drag_into_group: DragIntoGroup,
    /// `binds.ignore_group_lock`.
    pub ignore_group_lock: bool,
    /// `binds.movefocus_cycles_groupfirst`.
    pub movefocus_cycles_groupfirst: bool,
    pub groupbar: GroupBarConfig,
}

impl Default for GroupConfig {
    fn default() -> Self {
        Self {
            auto_group: true,
            insert_after_current: true,
            focus_removed_window: true,
            merge_groups_on_drag: true,
            merge_groups_on_groupbar: true,
            merge_floated_into_tiled_on_groupbar: false,
            group_on_movetoworkspace: false,
            drag_into_group: DragIntoGroup::Enabled,
            ignore_group_lock: false,
            movefocus_cycles_groupfirst: false,
            groupbar: GroupBarConfig::default(),
        }
    }
}

/// The group dispatchers of Hyprland, and what the IPC asks of a group by id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupCommand {
    /// `togglegroup`.
    Toggle,
    /// `changegroupactive f`.
    Next,
    /// `changegroupactive b`.
    Prev,
    /// `changegroupactive N`, from 1; 0 or less for the last.
    Active(i64),
    /// `movegroupwindow`.
    MoveWindow {
        forward: bool,
    },
    /// `lockgroups` (`all`) or `lockactivegroup`.
    Lock {
        all: bool,
        toggle: Toggle,
    },
    /// `denywindowfromgroup`.
    DenyFromGroup(Toggle),
    /// `moveintogroup`.
    MoveInto(Direction),
    /// Into the group that way, or a new one made of the window there.
    MoveIntoOrCreate(Direction),
    /// `moveoutofgroup`, the window taken out going that way.
    MoveOut(Option<Direction>),
    /// `movewindoworgroup`.
    MoveOrGroup(Direction),
    /// `index` from 0; last without one.
    AddToGroup {
        group: GroupId,
        window: WindowId,
        index: Option<usize>,
    },
    RemoveFromGroup {
        group: GroupId,
        window: WindowId,
    },
    /// `index` from 0: it shows and is focused.
    FocusMember {
        group: GroupId,
        index: usize,
    },
    /// `index` from 0: it shows, focused only if the member showing was (the wheel
    /// over a bar).
    SwitchMember {
        group: GroupId,
        index: usize,
    },
}

/// Where a group's bar is, as laid out at the last update.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroupBarRect {
    pub group_id: GroupId,
    pub current: WindowId,
    /// Global top-left points: the strip right above the window showing and its
    /// border.
    pub rect: Rect,
    pub floating: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(n: u32) -> WindowId {
        WindowId(n)
    }

    fn of(groups: &mut Groups, ids: &[u32]) -> GroupId {
        let gid = groups.create(w(ids[0])).unwrap();
        for &id in &ids[1..] {
            assert!(groups.add(gid, w(id), false, None));
        }
        gid
    }

    fn members(groups: &Groups, gid: GroupId) -> Vec<u32> {
        groups
            .group(gid)
            .unwrap()
            .members()
            .iter()
            .map(|m| m.0)
            .collect()
    }

    fn current(groups: &Groups, gid: GroupId) -> u32 {
        groups.group(gid).unwrap().current().0
    }

    #[test]
    fn a_window_is_in_one_group_at_most_and_not_when_denied() {
        let mut g = Groups::default();
        let a = g.create(w(1)).unwrap();
        assert_eq!(g.create(w(1)), None);
        assert!(g.is_grouped(w(1)) && g.is_current(w(1)));
        assert!(g.set_window_denied(w(2), Toggle::Toggle));
        assert_eq!(g.create(w(2)), None);
        assert!(!g.add(a, w(2), true, None));
        assert!(g.set_window_denied(w(2), Toggle::Off));
        assert!(!g.set_window_denied(w(2), Toggle::Off));
        assert!(g.add(a, w(2), true, None));
        assert!(!g.add(a, w(2), true, None));
        let b = g.create(w(3)).unwrap();
        assert!(g.add(b, w(2), true, None));
        assert_eq!(members(&g, a), [1]);
        assert_eq!(members(&g, b), [3, 2]);
        assert_eq!(g.group_of(w(2)).map(Group::id), Some(b));
    }

    #[test]
    fn windows_go_in_after_the_one_showing_or_last_or_where_asked() {
        let mut g = Groups::default();
        let gid = of(&mut g, &[1, 2, 3]);
        assert!(g.add(gid, w(4), true, None));
        assert_eq!(members(&g, gid), [1, 4, 2, 3]);
        assert!(g.add(gid, w(5), false, None));
        assert_eq!(members(&g, gid), [1, 4, 2, 3, 5]);
        assert!(g.add(gid, w(6), true, Some(0)));
        assert_eq!(members(&g, gid), [6, 1, 4, 2, 3, 5]);
        assert_eq!(current(&g, gid), 1);
        assert!(g.add(gid, w(7), true, Some(99)));
        assert_eq!(members(&g, gid).last(), Some(&7));
        assert!(!g.add(GroupId(99), w(8), true, None));
    }

    #[test]
    fn removing_the_one_showing_shows_the_one_before_and_the_last_takes_the_group_away() {
        let mut g = Groups::default();
        let gid = of(&mut g, &[1, 2, 3]);
        g.activate(w(2));
        let out = g.remove(w(2)).unwrap();
        assert_eq!(
            out,
            RemoveOutcome {
                group: gid,
                was_current: true,
                next_current: Some(w(1)),
                dissolved: false,
            }
        );
        let out = g.remove(w(1)).unwrap();
        assert_eq!(
            out.next_current,
            Some(w(3)),
            "the first shows the new first"
        );
        let out = g.remove(w(3)).unwrap();
        assert!(out.dissolved && out.was_current && out.next_current.is_none());
        assert!(g.is_empty());
        assert!(!g.is_grouped(w(3)));
        assert_eq!(g.remove(w(3)), None);
    }

    #[test]
    fn removing_one_hidden_keeps_the_one_showing() {
        let mut g = Groups::default();
        let gid = of(&mut g, &[1, 2, 3]);
        g.activate(w(3));
        let out = g.remove(w(1)).unwrap();
        assert!(!out.was_current && out.next_current.is_none());
        assert_eq!(current(&g, gid), 3);
        assert!(g.is_hidden_member(w(2)));
    }

    #[test]
    fn switching_goes_round_the_ends() {
        let mut g = Groups::default();
        let gid = of(&mut g, &[1, 2, 3]);
        assert_eq!(g.switch_relative(gid, false), Some((w(1), w(3))));
        assert_eq!(g.switch_relative(gid, true), Some((w(3), w(1))));
        assert_eq!(g.switch_relative(gid, true), Some((w(1), w(2))));
        let one = g.create(w(9)).unwrap();
        assert_eq!(g.switch_relative(one, true), None);
    }

    #[test]
    fn switching_by_index_counts_from_one_and_zero_is_the_last() {
        let mut g = Groups::default();
        let gid = of(&mut g, &[1, 2, 3]);
        assert_eq!(g.switch_index(gid, 2), Some((w(1), w(2))));
        assert_eq!(g.switch_index(gid, 2), None);
        assert_eq!(g.switch_index(gid, 0), Some((w(2), w(3))));
        assert_eq!(g.switch_index(gid, -5), None);
        assert_eq!(g.switch_index(gid, 4), None);
        assert_eq!(current(&g, gid), 3);
        assert_eq!(g.switch_index(gid, 1), Some((w(3), w(1))));
    }

    #[test]
    fn activating_a_hidden_member_shows_it() {
        let mut g = Groups::default();
        of(&mut g, &[1, 2]);
        assert!(g.is_hidden_member(w(2)));
        assert_eq!(g.activate(w(2)), Some((w(1), w(2))));
        assert_eq!(g.activate(w(2)), None);
        assert!(g.is_hidden_member(w(1)) && !g.is_hidden_member(w(2)));
        assert_eq!(g.activate(w(7)), None);
    }

    #[test]
    fn moving_a_member_swaps_it_round_the_ends_and_the_same_one_shows() {
        let mut g = Groups::default();
        let gid = of(&mut g, &[1, 2, 3]);
        assert!(g.move_member(w(1), true));
        assert_eq!(members(&g, gid), [2, 1, 3]);
        assert_eq!(current(&g, gid), 1);
        assert!(g.move_member(w(2), false));
        assert_eq!(members(&g, gid), [3, 1, 2], "swapped with the last");
        assert_eq!(current(&g, gid), 1);
        assert!(g.move_member(w(2), true));
        assert_eq!(members(&g, gid), [2, 1, 3], "swapped with the first");
        assert_eq!(current(&g, gid), 1);
        let one = g.create(w(9)).unwrap();
        assert!(!g.move_member(w(9), true));
        assert_eq!(members(&g, one), [9]);
    }

    #[test]
    fn locks_hold_unless_ignored() {
        let mut g = Groups::default();
        let gid = of(&mut g, &[1, 2]);
        assert!(!g.is_locked(gid, false));
        assert!(g.set_lock(gid, Toggle::Toggle));
        assert!(g.is_locked(gid, false));
        assert!(!g.is_locked(gid, true));
        assert!(!g.set_lock(gid, Toggle::On));
        assert!(g.set_lock(gid, Toggle::Off));
        assert!(g.set_global_lock(Toggle::On));
        assert!(g.global_lock() && g.is_locked(gid, false));
        assert!(!g.set_global_lock(Toggle::On));
        assert!(!g.group(gid).unwrap().is_locked());
    }

    #[test]
    fn a_group_denied_takes_no_window_whatever_the_locks() {
        let mut g = Groups::default();
        let gid = of(&mut g, &[1, 2]);
        assert!(g.set_group_denied(gid, Toggle::Toggle));
        assert!(g.group(gid).unwrap().is_denied());
        assert!(!g.set_group_denied(gid, Toggle::On));
        assert!(!g.add(gid, w(3), true, None));
        assert!(!g.is_grouped(w(3)));
        assert!(g.set_group_denied(gid, Toggle::Off));
        assert!(g.add(gid, w(3), true, None));
    }

    #[test]
    fn a_window_leaves_a_locked_group_only_with_the_lock_ignored() {
        let mut g = Groups::default();
        let gid = of(&mut g, &[1, 2]);
        assert!(g.may_leave(Some(gid), false) && g.may_leave(None, false));
        g.set_lock(gid, Toggle::On);
        assert!(!g.may_leave(Some(gid), false));
        assert!(g.may_leave(Some(gid), true));
        g.set_lock(gid, Toggle::Off);
        g.set_global_lock(Toggle::On);
        assert!(!g.may_leave(Some(gid), false));
    }

    #[test]
    fn dissolving_gives_the_members_back() {
        let mut g = Groups::default();
        let gid = of(&mut g, &[1, 2, 3]);
        g.activate(w(2));
        assert_eq!(g.dissolve(gid), Some((vec![w(1), w(2), w(3)], w(2))));
        assert!(g.is_empty() && !g.is_grouped(w(2)));
        assert_eq!(g.dissolve(gid), None);
    }

    #[test]
    fn a_group_taken_up_leaves_out_windows_in_one_already() {
        let mut g = Groups::default();
        g.create(w(2));
        let gid = g
            .restore_group(vec![w(1), w(2), w(3), w(1)], 2, true, true)
            .unwrap();
        assert_eq!(members(&g, gid), [1, 3]);
        assert_eq!(current(&g, gid), 3);
        assert!(g.group(gid).unwrap().is_locked());
        assert!(g.group(gid).unwrap().is_denied());
        assert!(
            g.restore_member(gid, w(5), 1),
            "a denied group takes its own back"
        );
        assert_eq!(members(&g, gid), [1, 5, 3]);
        assert!(!g.add(gid, w(6), false, None));
        assert_eq!(g.restore_group(vec![w(2)], 0, false, false), None);
        let other = g.restore_group(vec![w(4), w(2)], 1, false, false).unwrap();
        assert_eq!(current(&g, other), 4);
        assert!(other > gid);
    }

    #[test]
    fn denied_windows_gone_are_forgotten() {
        let mut g = Groups::default();
        g.set_window_denied(w(1), Toggle::On);
        g.set_window_denied(w(2), Toggle::On);
        g.retain_windows(|id| id == w(2));
        assert!(!g.is_window_denied(w(1)) && g.is_window_denied(w(2)));
    }

    #[test]
    fn the_bar_reserves_a_row_and_the_upper_gap() {
        let bar = GroupBarConfig::default();
        assert_eq!(bar.row_height(), 19.0);
        assert_eq!(bar.reserved_height(1), 21.0);
        assert_eq!(bar.reserved_height(3), 21.0);
        assert_eq!(bar.reserved_height(0), 0.0);
        let stacked = GroupBarConfig {
            stacked: true,
            ..GroupBarConfig::default()
        };
        assert_eq!(stacked.reserved_height(3), 19.0 * 3.0 + 2.0);
        let bare = GroupBarConfig {
            render_titles: false,
            keep_upper_gap: false,
            ..GroupBarConfig::default()
        };
        assert_eq!(bare.reserved_height(2), 5.0);
        let gradients = GroupBarConfig {
            render_titles: false,
            gradients: true,
            ..bare.clone()
        };
        assert_eq!(gradients.reserved_height(2), 19.0);
    }

    #[test]
    fn no_bar_when_off_or_alone_with_disable_when_only() {
        let off = GroupBarConfig {
            enabled: false,
            ..GroupBarConfig::default()
        };
        assert_eq!(off.reserved_height(2), 0.0);
        let only = GroupBarConfig {
            disable_when_only: true,
            ..GroupBarConfig::default()
        };
        assert_eq!(only.reserved_height(1), 0.0);
        assert_eq!(only.reserved_height(2), 21.0);
    }

    #[test]
    fn drag_into_group_reads_hyprlands_numbers() {
        assert_eq!(DragIntoGroup::from_int(0), DragIntoGroup::Disabled);
        assert_eq!(DragIntoGroup::from_int(1), DragIntoGroup::Enabled);
        assert_eq!(DragIntoGroup::from_int(2), DragIntoGroup::OnlyIntoGroupbar);
        assert_eq!(
            GroupConfig::default().drag_into_group,
            DragIntoGroup::Enabled
        );
    }
}
