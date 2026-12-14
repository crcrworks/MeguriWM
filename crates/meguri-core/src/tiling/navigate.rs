use super::Tiling;
use super::types::{Effect, MonitorRef, Workspace};
use crate::border::outset;
use crate::event::WindowId;
use crate::geometry::{Point, Rect};
use crate::layout::{self, Direction, InsertOptions, neighbor};
use crate::workspace::hidden;
use crate::world::{Manage, World};

impl Tiling {
    pub(super) fn focus_toward(
        &mut self,
        world: &World,
        subject: WindowId,
        dir: Direction,
    ) -> Effect {
        if let Some(effect) = self.cycle_in_group(world, subject, dir) {
            return effect;
        }
        if let Some(effect) = self.scroll_focus_toward(world, subject, dir) {
            return effect;
        }
        let from = self.logical_frame_of(world, subject);
        let home = self
            .workspace_of(subject)
            .and_then(|ws| self.monitor_of(ws))
            .or_else(|| self.monitor_at(world, from));
        let monitor = |(id, frame): &(WindowId, Rect)| {
            self.workspace_of(*id)
                .and_then(|ws| self.monitor_of(ws))
                .or_else(|| self.monitor_at(world, *frame))
        };
        let (here, others): (Vec<_>, Vec<_>) = self
            .direction_candidates(world, Some(subject))
            .into_iter()
            .partition(|c| monitor(c) == home);
        // On another display, only what shows there.
        let others: Vec<_> = others
            .into_iter()
            .filter(|(id, _)| !self.is_viewport_offscreen(*id))
            .collect();
        let fallback = self.config.monitors.direction_fallback;
        let found = neighbor(from, dir, here.iter().copied())
            .or_else(|| fallback.then(|| neighbor(from, dir, others)).flatten());
        if let Some(id) = found {
            let to = self
                .workspace_of(id)
                .and_then(|ws| self.monitor_of(ws))
                .or(home);
            self.focused = to;
            let camera =
                self.focus_scrolling_window(id, crate::scrolling::FocusTrigger::Hard, world);
            self.warp_to_window(id, false);
            return if camera {
                Effect::FocusAndRelayout(id)
            } else {
                Effect::Focus(id)
            };
        }
        let Some(home) = home else {
            return Effect::None;
        };
        if fallback
            && let Some(next) = self.resolve_monitor(world, home, MonitorRef::Direction(dir))
        {
            return self.focus_monitor(world, next);
        }
        if self.config.monitors.no_focus_fallback {
            return Effect::None;
        }
        // Round from the other edge of the display, unless the window fills it that
        // way.
        let Some(d) = Self::display(world, home) else {
            return Effect::None;
        };
        let b = d.bounds;
        let fills = match dir {
            Direction::Left | Direction::Right => {
                (from.origin.x - b.origin.x).abs() < 2.0
                    && (from.size.width - b.size.width).abs() < 2.0
            }
            Direction::Up | Direction::Down => {
                (from.origin.y - b.origin.y).abs() < 2.0
                    && (from.size.height - b.size.height).abs() < 2.0
            }
        };
        if fills {
            return Effect::None;
        }
        let edge = match dir {
            Direction::Left => Rect::new(b.max_x(), from.origin.y, 1.0, from.size.height),
            Direction::Right => Rect::new(b.origin.x - 1.0, from.origin.y, 1.0, from.size.height),
            Direction::Up => Rect::new(from.origin.x, b.max_y(), from.size.width, 1.0),
            Direction::Down => Rect::new(from.origin.x, b.origin.y - 1.0, from.size.width, 1.0),
        };
        match neighbor(edge, dir, here.iter().copied()) {
            Some(id) if id != subject => {
                self.warp_to_window(id, false);
                Effect::Focus(id)
            }
            _ => Effect::None,
        }
    }

    /// A floating window goes to the edge of the visible frame of its display (it
    /// does not leave it, as in Hyprland).
    pub(super) fn move_toward(
        &mut self,
        world: &World,
        subject: WindowId,
        dir: Direction,
    ) -> Effect {
        if let Some(effect) = self.scroll_move_toward(world, subject, dir) {
            return effect;
        }
        let frame = self.frame_of(world, subject);
        let Some(ws) = self.workspace_of(subject) else {
            return Effect::None;
        };
        let Some(home) = self.monitor_of(ws) else {
            return Effect::None;
        };
        if !self.placed.contains_key(&subject) {
            let Some(d) = Self::display(world, home) else {
                return Effect::None;
            };
            let w = world.window(subject).map_or(frame, |w| w.frame);
            let from = self.floats.resized.get(&subject).map_or(w, |r| r.frame);
            let v = outset(self.free_area(d), -self.settings.border);
            let mut to = from;
            match dir {
                Direction::Left => to.origin.x = v.origin.x,
                Direction::Right => to.origin.x = v.max_x() - from.size.width,
                Direction::Up => to.origin.y = v.origin.y,
                Direction::Down => to.origin.y = v.max_y() - from.size.height,
            }
            // Not one on its way back from its corner.
            if to == from || self.floats.restore.contains_key(&subject) {
                return Effect::None;
            }
            self.resize_floating(subject, to);
            self.warp_to_window(subject, false);
            return Effect::Relayout;
        }
        // A side on the edge of the layout area reaches the edge of the display, as
        // Hyprland's box "ignoring reserved" stretches over the gaps and bars (a
        // group's bar above it among them).
        let mut reach = frame;
        if let (Some(d), Some(area)) = (Self::display(world, home), self.area_of(world, home)) {
            let work = layout::inset(area, self.gaps_of(ws));
            let near = |a: f64, b: f64| (a - b).abs() <= self.settings.border + 1.0;
            let b = d.bounds;
            let bar = self
                .groups
                .group_of(subject)
                .map_or(0.0, |g| self.config.group.groupbar.reserved_height(g.len()));
            if near(frame.origin.x, work.origin.x) {
                reach.size.width += reach.origin.x - b.origin.x;
                reach.origin.x = b.origin.x;
            }
            if near(frame.origin.y - bar, work.origin.y) {
                reach.size.height += reach.origin.y - b.origin.y;
                reach.origin.y = b.origin.y;
            }
            if near(frame.max_x(), work.max_x()) {
                reach.size.width = b.max_x() - reach.origin.x;
            }
            if near(frame.max_y(), work.max_y()) {
                reach.size.height = b.max_y() - reach.origin.y;
            }
        }
        let c = reach.center();
        let focal = match dir {
            Direction::Left => Point {
                x: reach.origin.x - 1.0,
                y: c.y,
            },
            Direction::Right => Point {
                x: reach.max_x() + 1.0,
                y: c.y,
            },
            Direction::Up => Point {
                x: c.x,
                y: reach.origin.y - 1.0,
            },
            Direction::Down => Point {
                x: c.x,
                y: reach.max_y() + 1.0,
            },
        };
        let there = self.monitor_near(world, focal).unwrap_or(home);
        let to = if there == home {
            ws
        } else {
            if !self.config.monitors.direction_fallback {
                return Effect::None;
            }
            // The numbered workspace shown there, as Hyprland's dwindle takes the
            // monitor's active workspace: not a special one open over it.
            let Some(to) = self.numbered(there) else {
                return Effect::None;
            };
            to
        };
        if to == ws && self.trees.get(&ws).is_none_or(|t| t.windows().len() < 2) {
            return Effect::None;
        }
        // Onto a sibling that is a single window, the two change places across their
        // split, as in Hyprland: for this move only, not as a preselect.
        let mut override_dir = None;
        if to == ws
            && let Some(area) = self.area_of_ws(world, ws)
            && let Some(tree) = self.trees.get(&ws).and_then(|t| t.dwindle())
            && tree.sibling_in_direction(subject, dir, area, self.gaps_of(ws), &self.config.dwindle)
        {
            override_dir = Some(dir);
        }
        self.remove_tile(world, ws, subject);
        self.placed.remove(&subject);
        let opts = InsertOptions {
            near: None,
            pointer: Some(focal),
            override_dir,
            is_drag: false,
            has_focal: true,
        };
        self.insert_with(world, to, subject, opts);
        self.recent.insert(to, subject);
        self.settle(Some(ws));
        self.settle(Some(to));
        if there != home {
            self.focused = Some(there);
        }
        self.warp_to_window(subject, false);
        Effect::Relayout
    }

    /// On a Space with a special workspace open, only its windows, as Hyprland moves
    /// the focus within the focused window's workspace on its monitor. A tile of a
    /// tape shown is where it is on the tape, in view or not.
    pub(super) fn direction_candidates(
        &self,
        world: &World,
        subject: Option<WindowId>,
    ) -> Vec<(WindowId, Rect)> {
        let from = subject.and_then(|s| self.workspace_of(s));
        let home = from.and_then(|ws| self.monitor_of(ws));
        let allowed = |id: WindowId| {
            let Some(ws) = self.workspace_of(id) else {
                return true;
            };
            let m = self.monitor_of(ws);
            match m.and_then(|m| self.open_special(m)) {
                None => true,
                Some(_) if home.is_some() && m == home => {
                    from.and_then(Workspace::as_special).is_some() == ws.as_special().is_some()
                }
                Some(_) => ws.as_special().is_some(),
            }
        };
        let mut out: Vec<(WindowId, Rect)> = self
            .targets
            .iter()
            .filter(|t| {
                Some(t.id) != subject
                    && !self.is_workspace_hidden(t.id)
                    && !self.groups.is_hidden_member(t.id)
                    && self.is_tiled(t.id)
                    && allowed(t.id)
            })
            .map(|t| {
                (
                    t.id,
                    self.scroll_hints.get(&t.id).map_or(t.frame, |h| h.logical),
                )
            })
            .collect();
        out.extend(
            world
                .windows()
                .filter(|w| {
                    Some(w.id) != subject
                        && !self.is_tiled(w.id)
                        && !self.is_physically_parked(w.id)
                        && self.in_scope(world, w.pid)
                        && (self.floating.contains_key(&w.id)
                            || matches!(world.manage(w.id), Some(Manage::Float(_))))
                        && !self.groups.is_hidden_member(w.id)
                        && !hidden(w.frame, world.displays())
                        && allowed(w.id)
                })
                .map(|w| (w.id, w.frame)),
        );
        out
    }
}

impl Tiling {
    pub(super) fn swap(&mut self, world: &World, subject: WindowId, dir: Direction) -> Effect {
        if let Some(effect) = self.scroll_swap(world, subject, dir) {
            return effect;
        }
        let Some(&ws) = self.placed.get(&subject) else {
            return Effect::None;
        };
        let from = self.frame_of(world, subject);
        let same_tree = self
            .targets
            .iter()
            .filter(|t| {
                t.id != subject
                    && self.placed.get(&t.id) == Some(&ws)
                    && !self.groups.is_hidden_member(t.id)
            })
            .map(|t| (t.id, t.frame));
        let Some(other) = neighbor(from, dir, same_tree) else {
            return Effect::None;
        };
        let Some(tree) = self.trees.get_mut(&ws).and_then(|t| t.dwindle_mut()) else {
            return Effect::None;
        };
        if tree.swap(subject, other) {
            // As Hyprland's `swapwindow`, the pointer goes along with it.
            self.warp_to_window(subject, false);
            Effect::Relayout
        } else {
            Effect::None
        }
    }
}
