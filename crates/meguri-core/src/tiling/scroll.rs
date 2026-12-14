//! Workspaces laid out as a scrolling tape: placing their tiles on and off the
//! display, the scrolling layout messages, and what the platform side drives the
//! camera with (focus following, swipes, the widths apps insist on).

use super::Tiling;
use super::floating::parked;
use super::layouts::WorkspaceLayout;
use super::types::{Effect, MonitorRef, ScrollHint, ScrollingCamera, Target, Workspace};
use crate::border::outset;
use crate::event::{Display, WindowId};
use crate::geometry::{Point, Rect};
use crate::layout::{
    Direction, Gaps, InsertOptions, LayoutKind, ScrollMoveArg, ScrollingCommand, neighbor,
};
use crate::rule;
use crate::scrolling::{
    DisplayContext, DropTarget, FocusTrigger, FollowFocusMode, Nav, ScrollFocusArg, Scrolling,
    ScrollingConfig, TileVisibility, WindowLayoutInfo, work_rect,
};
use crate::workspace::{hidden, park};

/// How far a parked tile's size may be off its place's and still be parked there.
const PEEK_SIZE_EPSILON: f64 = 0.5;
use crate::world::World;
use std::collections::BTreeMap;

/// Whether other displays adjoin the left and the right edge of `d`.
fn adjacency(d: &Display, displays: &[Display]) -> (bool, bool) {
    let b = d.bounds;
    let beside = |o: &&Display| {
        o.id != d.id && o.bounds.origin.y < b.max_y() - 1.0 && o.bounds.max_y() > b.origin.y + 1.0
    };
    let left = displays
        .iter()
        .filter(beside)
        .any(|o| (o.bounds.max_x() - b.origin.x).abs() < 1.0);
    let right = displays
        .iter()
        .filter(beside)
        .any(|o| (o.bounds.origin.x - b.max_x()).abs() < 1.0);
    (left, right)
}

impl Tiling {
    // ---- State ---------------------------------------------------------------

    /// Parked because its workspace is not shown.
    pub fn is_workspace_hidden(&self, id: WindowId) -> bool {
        self.workspace_hidden.contains(&id)
    }

    /// Parked because its column of a tape shown is out of view.
    pub fn is_viewport_offscreen(&self, id: WindowId) -> bool {
        self.viewport_offscreen.contains(&id)
    }

    /// In a corner off the displays, whichever the reason.
    pub fn is_physically_parked(&self, id: WindowId) -> bool {
        self.is_workspace_hidden(id) || self.is_viewport_offscreen(id) || self.is_group_hidden(id)
    }

    /// Every tile of a tape shown at the last update, out of view ones too.
    pub fn scroll_hints(&self) -> &BTreeMap<WindowId, ScrollHint> {
        &self.scroll_hints
    }

    /// The tapes shown at the last update.
    pub fn scrolling_cameras(&self) -> &[ScrollingCamera] {
        &self.cameras
    }

    /// While false (the displays are being rearranged), tapes keep their cameras;
    /// they follow a new width once it is true again.
    pub fn set_displays_settled(&mut self, settled: bool) {
        self.displays_settled = settled;
    }

    /// The left button went down (true) or up: while it is down, a click focusing a
    /// window of a tape partly in view does not scroll to it yet.
    pub fn set_pointer_held(&mut self, held: bool) {
        self.pointer_held = held;
    }

    /// What workspace `ws` is laid out with now, or would be with its first tile.
    pub fn workspace_layout_kind(&self, ws: Workspace) -> LayoutKind {
        self.trees
            .get(&ws)
            .map_or_else(|| self.layout_of(ws), WorkspaceLayout::kind)
    }

    pub fn workspace_layout(&self, ws: Workspace) -> Option<&WorkspaceLayout> {
        self.trees.get(&ws)
    }

    /// For a tile: its layout and, on a tape, where it is there (`win.layout`).
    pub fn window_layout_info(
        &self,
        id: WindowId,
        world: &World,
    ) -> Option<(LayoutKind, Option<WindowLayoutInfo>)> {
        let ws = *self.placed.get(&id)?;
        let tree = self.trees.get(&ws)?;
        let info = match tree {
            WorkspaceLayout::Dwindle(_) => None,
            WorkspaceLayout::Scrolling(s) => {
                let area = self.area_of_ws(world, ws).unwrap_or_default();
                s.window_layout_info(id, area, self.gaps_of(ws), &self.config.scrolling)
            }
        };
        Some((tree.kind(), info))
    }

    /// The layout the configuration gives `ws`.
    pub(super) fn layout_of(&self, ws: Workspace) -> LayoutKind {
        rule::layout(&self.config.layout_rules, self.config.layout, ws)
    }

    // ---- Tiles coming and going -------------------------------------------------

    pub(super) fn remove_tile(&mut self, world: &World, ws: Workspace, id: WindowId) {
        let area = self.area_of_ws(world, ws).unwrap_or_default();
        let gaps = self.gaps_of(ws);
        match self.trees.get_mut(&ws) {
            Some(WorkspaceLayout::Dwindle(d)) => {
                d.remove(id);
            }
            Some(WorkspaceLayout::Scrolling(s)) => {
                s.remove(id, area, gaps, &self.config.scrolling);
            }
            None => {}
        }
    }

    /// A tile went away (minimized, hidden, on another Space): a tape remembers
    /// where it was, for it to come back there.
    pub(super) fn tile_away(&mut self, world: &World, ws: Workspace, id: WindowId) {
        let area = self.area_of_ws(world, ws).unwrap_or_default();
        let gaps = self.gaps_of(ws);
        match self.trees.get_mut(&ws) {
            Some(WorkspaceLayout::Scrolling(s)) => {
                s.mark_away(id, area, gaps, &self.config.scrolling);
            }
            _ => self.remove_tile(world, ws, id),
        }
    }

    /// A drop goes where the pointer is on the tape; a window back from away to
    /// its place; any other right of the active column.
    pub(super) fn insert_scrolling(
        &mut self,
        world: &World,
        ws: Workspace,
        id: WindowId,
        opts: InsertOptions,
    ) {
        let area = self.area_of_ws(world, ws).unwrap_or_default();
        let gaps = self.gaps_of(ws);
        let width = self.scrolling_width_of(world, id, ws);
        let tree = self
            .trees
            .entry(ws)
            .or_insert_with(|| WorkspaceLayout::new(LayoutKind::Scrolling));
        let Some(s) = tree.scrolling_mut() else {
            return;
        };
        let cfg = &self.config.scrolling;
        match opts.pointer.filter(|_| opts.is_drag) {
            Some(p) => {
                s.drag_drop_at(p, id, area, gaps, cfg);
            }
            None => {
                if !s.restore_away(id, area, gaps, cfg) {
                    s.insert(id, width, area, gaps, cfg);
                }
            }
        }
        self.placed.insert(id, ws);
    }

    /// `id` in a column of its own just left of the column of `of` on the tape of
    /// `ws`, made active. False when `of` is on no tape there.
    pub(super) fn insert_scrolling_left_of(
        &mut self,
        world: &World,
        ws: Workspace,
        id: WindowId,
        of: WindowId,
    ) -> bool {
        let area = self.area_of_ws(world, ws).unwrap_or_default();
        let gaps = self.gaps_of(ws);
        let width = self.scrolling_width_of(world, id, ws);
        let cfg = &self.config.scrolling;
        let Some(s) = self.trees.get_mut(&ws).and_then(|t| t.scrolling_mut()) else {
            return false;
        };
        let Some((col, _)) = s.column_of(of) else {
            return false;
        };
        if !s.insert_at(id, DropTarget::NewColumn(col), width, area, gaps, cfg) {
            return false;
        }
        self.placed.insert(id, ws);
        true
    }

    /// Workspaces the configuration now lays out otherwise take that layout, with
    /// their windows.
    pub(super) fn migrate_layouts(&mut self, world: &World) {
        let changed: Vec<Workspace> = self
            .trees
            .iter()
            .filter(|&(&ws, t)| t.kind() != self.layout_of(ws))
            .map(|(&ws, _)| ws)
            .collect();
        for ws in changed {
            self.migrate_layout(world, ws);
        }
    }

    /// Workspace `ws` in the layout the configuration gives it now, with its windows.
    pub(super) fn migrate_layout(&mut self, world: &World, ws: Workspace) {
        let want = self.layout_of(ws);
        if self.trees.get(&ws).is_none_or(|t| t.kind() == want) {
            return;
        }
        let area = self.area_of_ws(world, ws).unwrap_or_default();
        let gaps = self.gaps_of(ws);
        let active = self
            .recent
            .get(&ws)
            .copied()
            .or_else(|| world.focused_window());
        let Some(tree) = self.trees.get(&ws) else {
            return;
        };
        let next = tree.migrated(
            want,
            active,
            area,
            gaps,
            &self.config.dwindle,
            &self.config.scrolling,
        );
        self.trees.insert(ws, next);
        self.saved.layouts.remove(&ws);
        self.preselect.remove(&ws);
    }

    /// Lays out a tape shown on `d`: tiles in view or partly at their place, those
    /// out of view parked; every one's place on the tape in the hints.
    pub(super) fn lay_out_tape(
        &mut self,
        world: &World,
        d: &Display,
        area: Rect,
        ws: Workspace,
        gaps: Gaps,
        front: bool,
    ) {
        let displays = world.displays();
        let (adjacent_left, adjacent_right) = adjacency(d, displays);
        let ctx = DisplayContext {
            area,
            bounds: d.bounds,
            adjacent_left,
            adjacent_right,
            can_clip: self.config.can_clip,
            can_transform: self.config.can_transform,
            border: self.settings.border,
        };
        let settled = self.displays_settled;
        let refit = self.refit.remove(&ws);
        let Some(WorkspaceLayout::Scrolling(s)) = self.trees.get_mut(&ws) else {
            return;
        };
        let cfg = &self.config.scrolling;
        if settled {
            s.area_changed(area, gaps, cfg);
        }
        if refit {
            s.fit_into_view(area, gaps, cfg);
        }
        // As taken up, brought into view: only a change after this is kept.
        if refit && self.saved.restored.contains_key(&ws) {
            self.saved.shaped.insert(ws, s.camera_state());
        }
        let camera_x = s.camera_x(area, gaps, cfg);
        self.cameras.push(ScrollingCamera {
            workspace: ws,
            monitor: d.monitor,
            display: d.id,
            bounds: d.bounds,
            area,
            work: work_rect(area, gaps, cfg),
            camera_x,
            camera_range: s.camera_range(area, gaps, cfg),
            active_col: s.active_col(),
            active_window: s.active_window(),
            columns: s.len(),
            on_active_tape: front,
            adjacent_left,
            adjacent_right,
        });
        self.scratch.placements.clear();
        s.layout(ctx, gaps, cfg, None, &mut self.scratch.placements);
        let border = self.settings.border;
        for p in &self.scratch.placements {
            let Some(w) = world.window(p.id) else {
                continue;
            };
            let place = match super::group::bar_of(
                &self.groups,
                &self.config.group.groupbar,
                p.id,
                p.logical,
            ) {
                // A column peeking in from out of view shows the part of its bar on
                // the display.
                Some((window, mut bar)) => {
                    if p.visibility != TileVisibility::Offscreen || p.peek_transform {
                        bar.rect = bar.rect.intersection(&d.bounds);
                        if bar.rect.size.width > 0.0 && bar.rect.size.height > 0.0 {
                            self.group_bars.push(bar);
                        }
                    }
                    window
                }
                None => p.logical,
            };
            let logical = outset(place, -border);
            self.scroll_hints.insert(
                p.id,
                ScrollHint {
                    logical,
                    viewport_clip: p.needs_clip.then_some(d.bounds),
                    peek_transform: p.peek_transform,
                    on_active_tape: front,
                    workspace: ws,
                    camera_x,
                    col_idx: p.col_idx,
                    tile_idx: p.tile_idx,
                },
            );
            let frame = match p.visibility {
                TileVisibility::Visible | TileVisibility::Peeking => logical,
                TileVisibility::Offscreen => {
                    self.viewport_offscreen.insert(p.id);
                    // Shown at `logical` from where it is parked, one to one: parked
                    // at that size, not the frame it had. Its corner kept at another
                    // size would leave nothing of it on the display (narrower in a
                    // left one), so it is parked afresh.
                    let frame = if p.peek_transform {
                        if w.frame.size.approx_eq(&logical.size, PEEK_SIZE_EPSILON) {
                            w.frame
                        } else {
                            let lift = self.lifts.get(&p.id).copied().unwrap_or(0.0);
                            park(d, logical.size, &self.scratch.others, lift)
                        }
                    } else {
                        w.frame
                    };
                    parked(
                        p.id,
                        frame,
                        d,
                        displays,
                        &self.scratch.others,
                        &mut self.lifts,
                    )
                }
            };
            self.targets.push(Target {
                id: p.id,
                pid: w.pid,
                frame,
            });
        }
    }

    // ---- Tapes by workspace -------------------------------------------------

    /// Runs `f` on the tape of `ws` laid out on its display.
    fn with_tape<R>(
        &mut self,
        world: &World,
        ws: Workspace,
        f: impl FnOnce(&mut Scrolling, Rect, Gaps, &ScrollingConfig) -> R,
    ) -> Option<R> {
        let area = self.area_of_ws(world, ws)?;
        let gaps = self.gaps_of(ws);
        let s = self.trees.get_mut(&ws)?.scrolling_mut()?;
        Some(f(s, area, gaps, &self.config.scrolling))
    }

    /// The workspace in front on the focused display, if a tape.
    fn front_tape(&self, world: &World) -> Option<Workspace> {
        self.command_monitor(world, None)
            .and_then(|m| self.active(m))
            .filter(|&ws| self.workspace_layout_kind(ws) == LayoutKind::Scrolling)
    }

    /// The tape `subject` is a tile of; else the one in front on its display (or on
    /// the focused one), the special workspace open first.
    fn command_tape(&self, world: &World, subject: Option<WindowId>) -> Option<Workspace> {
        let is_tape = |ws: &Workspace| self.workspace_layout_kind(*ws) == LayoutKind::Scrolling;
        subject
            .and_then(|id| self.placed.get(&id).copied())
            .filter(is_tape)
            .or_else(|| {
                self.command_monitor(world, subject)
                    .and_then(|m| self.active(m))
                    .filter(is_tape)
            })
    }

    /// The tape `id` is a tile of.
    pub(super) fn tape_of(&self, id: WindowId) -> Option<Workspace> {
        self.placed
            .get(&id)
            .copied()
            .filter(|ws| matches!(self.trees.get(ws), Some(WorkspaceLayout::Scrolling(_))))
            .filter(|_| !self.groups.is_hidden_member(id))
    }

    /// Focus moved to `window` on tape `ws`: as a command does it.
    fn focused_on_tape(&mut self, ws: Workspace, window: WindowId, camera: bool) -> Effect {
        self.recent.insert(ws, window);
        if camera {
            self.settle(Some(ws));
        }
        if let Some(m) = self.monitor_of(ws) {
            self.focused = Some(m);
        }
        self.warp_to_window(window, false);
        if camera {
            Effect::FocusAndRelayout(window)
        } else {
            Effect::Focus(window)
        }
    }

    // ---- Focus -----------------------------------------------------------------

    /// Focus moved to `id` because of `trigger`; brings it into view as the tape's
    /// settings say. True when the camera moved, for the caller to lay out again.
    pub fn focus_scrolling_window(
        &mut self,
        id: WindowId,
        trigger: FocusTrigger,
        world: &World,
    ) -> bool {
        let Some(ws) = self.tape_of(id) else {
            return false;
        };
        let moved = self
            .with_tape(world, ws, |s, a, g, c| s.focus_window(id, trigger, a, g, c))
            .unwrap_or(false);
        if moved && trigger == FocusTrigger::Click {
            self.settle(Some(ws));
        }
        moved
    }

    /// What a command focuses, a tile of a tape among them, comes into view; the
    /// focus asked for then lays out again for it.
    pub(super) fn bring_into_view(&mut self, world: &World, effect: Effect) -> Effect {
        match effect {
            Effect::Focus(id) if self.focus_scrolling_window(id, FocusTrigger::Hard, world) => {
                if let Some(ws) = self.tape_of(id) {
                    self.settle(Some(ws));
                }
                Effect::FocusAndRelayout(id)
            }
            Effect::FocusAndRelayout(id) => {
                self.focus_scrolling_window(id, FocusTrigger::Hard, world);
                if let Some(ws) = self.tape_of(id) {
                    self.settle(Some(ws));
                }
                effect
            }
            Effect::Switched(Some(id)) => {
                self.focus_scrolling_window(id, FocusTrigger::Hard, world);
                effect
            }
            effect => effect,
        }
    }

    /// Where a pointer sent to `id` goes: the middle of it where it is on its tape,
    /// or of the work area of its display while its column is out of view.
    pub(super) fn warp_point(&self, world: &World, id: WindowId) -> Option<Point> {
        let Some(hint) = self.scroll_hints.get(&id) else {
            let frame = self.frame_of(world, id);
            return (frame.size.width > 0.0).then(|| frame.center());
        };
        if self.is_viewport_offscreen(id) {
            return self
                .cameras
                .iter()
                .find(|c| c.workspace == hint.workspace)
                .map(|c| c.work.center());
        }
        Some(hint.logical.center())
    }

    /// Where a tile of a tape floats from: where it is on its tape, within the work
    /// area of its display, not the corner it may be parked in. None for others.
    pub(super) fn tape_tile_rect(&self, id: WindowId) -> Option<Rect> {
        let hint = self.scroll_hints.get(&id)?;
        let work = self
            .cameras
            .iter()
            .find(|c| c.workspace == hint.workspace)
            .map_or(hint.logical, |c| c.work);
        Some(super::floating::kept_in(hint.logical, work))
    }

    /// A tile of a tape a rule floats goes from its place on the tape into view,
    /// not left in the corner it was parked in.
    pub(super) fn float_from_tape(&mut self, world: &World, id: WindowId) {
        let (Some(rect), Some(w)) = (self.tape_tile_rect(id), world.window(id)) else {
            return;
        };
        // Not over where `float` already sent it.
        if self.floats.resized.contains_key(&id) {
            return;
        }
        if self.is_viewport_offscreen(id) || hidden(w.frame, world.displays()) {
            self.resize_floating(id, rect);
        }
    }

    /// Focus macOS reports moved to `id` (Cmd-Tab, the Dock, an app's own, a
    /// click): its tape makes it active, and brings it into view unless a click
    /// is still to be let go of on a window partly in view.
    pub(super) fn follow_scroll(&mut self, world: &World, id: WindowId) {
        let Some(ws) = self.tape_of(id) else {
            return;
        };
        let held = self.pointer_held && !self.is_physically_parked(id) && self.is_shown(ws);
        if !held {
            self.focus_scrolling_window(id, FocusTrigger::Hard, world);
            return;
        }
        let mut cfg = self.config.scrolling.clone();
        cfg.follow_focus = FollowFocusMode::Off;
        let Some(area) = self.area_of_ws(world, ws) else {
            return;
        };
        let gaps = self.gaps_of(ws);
        if let Some(s) = self
            .trees
            .get_mut(&ws)
            .and_then(WorkspaceLayout::scrolling_mut)
        {
            s.focus_window(id, FocusTrigger::Soft, area, gaps, &cfg);
        }
    }

    /// Where `id` is for finding windows in a direction: a tile of a tape where it
    /// is on it, not the corner it may be parked in.
    pub(super) fn logical_frame_of(&self, world: &World, id: WindowId) -> Rect {
        self.scroll_hints
            .get(&id)
            .map_or_else(|| self.frame_of(world, id), |h| h.logical)
    }

    /// `window.focus` from a tile of a tape: along the tape, then to the display
    /// that way at its ends, then round the tape (`scrolling.wrap_focus`).
    pub(super) fn scroll_focus_toward(
        &mut self,
        world: &World,
        subject: WindowId,
        dir: Direction,
    ) -> Option<Effect> {
        let ws = self.tape_of(subject)?;
        Some(self.tape_focus(world, ws, Some(subject), ScrollFocusArg::Dir(dir)))
    }

    fn tape_focus(
        &mut self,
        world: &World,
        ws: Workspace,
        subject: Option<WindowId>,
        arg: ScrollFocusArg,
    ) -> Effect {
        // The focused window is the active one of its tape.
        if let Some(id) = subject.filter(|id| self.placed.get(id) == Some(&ws)) {
            self.with_tape(world, ws, |s, a, g, c| {
                let mut quiet = c.clone();
                quiet.follow_focus = FollowFocusMode::Off;
                s.focus_window(id, FocusTrigger::Soft, a, g, &quiet)
            });
        }
        let edge = match arg {
            ScrollFocusArg::Dir(dir) => self
                .trees
                .get(&ws)
                .and_then(WorkspaceLayout::scrolling)
                .is_some_and(|s| !s.is_empty() && s.at_edge(dir))
                .then_some(dir),
            _ => None,
        };
        if let Some(dir) = edge
            && let Some(effect) = self.past_tape_edge(world, ws, subject, dir)
        {
            return effect;
        }
        match self.with_tape(world, ws, |s, a, g, c| s.focus(arg, a, g, c)) {
            Some(Nav::Moved { window, camera }) => self.focused_on_tape(ws, window, camera),
            _ => Effect::None,
        }
    }

    /// Focus going `dir` past the end of tape `ws`: to the nearest window of the
    /// display that way, or to that display. None when there is none (or the
    /// configuration keeps focus on its display).
    fn past_tape_edge(
        &mut self,
        world: &World,
        ws: Workspace,
        subject: Option<WindowId>,
        dir: Direction,
    ) -> Option<Effect> {
        if !self.config.monitors.direction_fallback {
            return None;
        }
        let home = self.monitor_of(ws)?;
        let from = match subject {
            Some(id) => self.logical_frame_of(world, id),
            None => self.area_of(world, home)?,
        };
        let others: Vec<(WindowId, Rect)> = self
            .direction_candidates(world, subject)
            .into_iter()
            .filter(|(id, _)| {
                self.workspace_of(*id).and_then(|w| self.monitor_of(w)) != Some(home)
                    && !self.is_viewport_offscreen(*id)
            })
            .collect();
        if let Some(id) = neighbor(from, dir, others) {
            let to = self.workspace_of(id).and_then(|w| self.monitor_of(w));
            self.focused = to.or(self.focused);
            let camera = self.focus_scrolling_window(id, FocusTrigger::Hard, world);
            self.warp_to_window(id, false);
            return Some(if camera {
                Effect::FocusAndRelayout(id)
            } else {
                Effect::Focus(id)
            });
        }
        let next = self.resolve_monitor(world, home, MonitorRef::Direction(dir))?;
        Some(self.focus_monitor(world, next))
    }

    // ---- Commands on tiles of a tape -----------------------------------------------

    /// `window.move` of a tile of a tape: as Niri, along the tape; past its ends,
    /// onto the workspace shown on the display that way. None for a tile of a tree.
    pub(super) fn scroll_move_toward(
        &mut self,
        world: &World,
        subject: WindowId,
        dir: Direction,
    ) -> Option<Effect> {
        let ws = self.tape_of(subject)?;
        self.tape_focus_quietly(world, ws, subject);
        let nav = self.with_tape(world, ws, |s, a, g, c| s.window_move_dir(dir, a, g, c));
        Some(match nav {
            Some(Nav::Moved { .. }) => {
                self.recent.insert(ws, subject);
                self.warp_to_window(subject, false);
                Effect::Relayout
            }
            Some(Nav::Edge) => self.tile_to_display(world, ws, subject, dir),
            _ => Effect::None,
        })
    }

    fn tape_focus_quietly(&mut self, world: &World, ws: Workspace, id: WindowId) {
        self.with_tape(world, ws, |s, a, g, c| {
            let mut quiet = c.clone();
            quiet.follow_focus = FollowFocusMode::Off;
            s.focus_window(id, FocusTrigger::Soft, a, g, &quiet)
        });
    }

    /// Onto the numbered workspace shown on the display `dir` of the tape's.
    fn tile_to_display(
        &mut self,
        world: &World,
        ws: Workspace,
        subject: WindowId,
        dir: Direction,
    ) -> Effect {
        if !self.config.monitors.direction_fallback {
            return Effect::None;
        }
        let Some(home) = self.monitor_of(ws) else {
            return Effect::None;
        };
        let Some(there) = self.resolve_monitor(world, home, MonitorRef::Direction(dir)) else {
            return Effect::None;
        };
        let Some(to) = self.numbered(there).filter(|&to| to != ws) else {
            return Effect::None;
        };
        // Into a tree where it crosses the edge, as a tile of a tree moves.
        let focal = Self::display(world, home).map(|d| {
            let (b, c) = (d.bounds, self.logical_frame_of(world, subject).center());
            match dir {
                Direction::Left => Point {
                    x: b.origin.x - 1.0,
                    y: c.y,
                },
                Direction::Right => Point {
                    x: b.max_x() + 1.0,
                    y: c.y,
                },
                Direction::Up => Point {
                    x: c.x,
                    y: b.origin.y - 1.0,
                },
                Direction::Down => Point {
                    x: c.x,
                    y: b.max_y() + 1.0,
                },
            }
        });
        self.remove_tile(world, ws, subject);
        self.placed.remove(&subject);
        let opts = InsertOptions {
            near: None,
            pointer: focal,
            override_dir: None,
            is_drag: false,
            has_focal: focal.is_some(),
        };
        self.insert_with(world, to, subject, opts);
        self.recent.insert(to, subject);
        self.settle(Some(ws));
        self.settle(Some(to));
        self.focused = Some(there);
        self.warp_to_window(subject, false);
        Effect::Relayout
    }

    /// `window.swap` of a tile of a tape. None for a tile of a tree.
    pub(super) fn scroll_swap(
        &mut self,
        world: &World,
        subject: WindowId,
        dir: Direction,
    ) -> Option<Effect> {
        let ws = self.tape_of(subject)?;
        self.tape_focus_quietly(world, ws, subject);
        let nav = self.with_tape(world, ws, |s, a, g, c| s.window_swap_dir(dir, a, g, c));
        Some(match nav {
            Some(Nav::Moved { .. }) => {
                self.warp_to_window(subject, false);
                Effect::Relayout
            }
            _ => Effect::None,
        })
    }

    /// `window.resize` of a tile of a tape. None for a tile of a tree.
    pub(super) fn scroll_resize(
        &mut self,
        world: &World,
        subject: WindowId,
        dx: f64,
        dy: f64,
    ) -> Option<Effect> {
        let ws = self.tape_of(subject)?;
        self.tape_focus_quietly(world, ws, subject);
        let changed = self
            .with_tape(world, ws, |s, a, g, c| {
                s.window_resize_delta(dx, dy, a, g, c)
            })
            .unwrap_or(false);
        Some(if changed {
            Effect::Relayout
        } else {
            Effect::None
        })
    }

    /// The scrolling layout messages, on [`Self::command_tape`].
    pub(super) fn scrolling_command(
        &mut self,
        world: &World,
        cmd: ScrollingCommand,
        subject: Option<WindowId>,
    ) -> Effect {
        let subject = subject.or_else(|| self.focused_window(world));
        let Some(ws) = self.command_tape(world, subject) else {
            return Effect::None;
        };
        // A tile focused on it is its active window.
        if let Some(id) = subject.filter(|id| self.placed.get(id) == Some(&ws)) {
            self.tape_focus_quietly(world, ws, id);
        }
        let relayout = |changed: Option<bool>| {
            if changed == Some(true) {
                Effect::Relayout
            } else {
                Effect::None
            }
        };
        let effect = match cmd {
            ScrollingCommand::Focus(arg) => return self.tape_focus(world, ws, subject, arg),
            ScrollingCommand::Move(arg) => {
                let nav = self.with_tape(world, ws, |s, a, g, c| s.move_camera(arg.get(), a, g, c));
                match (arg, nav) {
                    (
                        ScrollMoveArg::NextCol | ScrollMoveArg::PrevCol,
                        Some(Nav::Moved { window, camera }),
                    ) => return self.focused_on_tape(ws, window, camera),
                    (_, Some(Nav::Moved { .. })) => Effect::Relayout,
                    _ => Effect::None,
                }
            }
            ScrollingCommand::ColResize { arg, all } => {
                relayout(
                    self.with_tape(world, ws, |s, a, g, c| s.colresize(arg.get(), all, a, g, c)),
                )
            }
            ScrollingCommand::ToggleMax => {
                relayout(self.with_tape(world, ws, |s, a, g, c| s.toggle_max(a, g, c)))
            }
            ScrollingCommand::Fit(mode) => {
                relayout(self.with_tape(world, ws, |s, a, g, c| s.fit(mode, a, g, c)))
            }
            ScrollingCommand::SwapCol(right) => {
                relayout(self.with_tape(world, ws, |s, a, g, c| s.swapcol(right, a, g, c)))
            }
            ScrollingCommand::MoveCol(to) => {
                relayout(self.with_tape(world, ws, |s, a, g, c| s.movecol(to, a, g, c)))
            }
            ScrollingCommand::MoveColToWorkspace { to, follow } => {
                let Some(monitor) = self.monitor_of(ws) else {
                    return Effect::None;
                };
                let Some(to) = self.resolve(world, monitor, to) else {
                    return Effect::None;
                };
                return self.move_column(world, ws, to, follow);
            }
            ScrollingCommand::MoveColToMonitor { to, follow } => {
                let Some(from) = self.monitor_of(ws) else {
                    return Effect::None;
                };
                let Some(to) = self
                    .resolve_monitor(world, from, to)
                    .and_then(|m| self.numbered(m))
                else {
                    return Effect::None;
                };
                return self.move_column(world, ws, to, follow);
            }
            ScrollingCommand::Promote => {
                relayout(self.with_tape(world, ws, |s, a, g, c| s.promote(a, g, c)))
            }
            ScrollingCommand::Expel { right } => {
                relayout(self.with_tape(world, ws, |s, a, g, c| s.expel(right, a, g, c)))
            }
            ScrollingCommand::Consume { right } => {
                relayout(self.with_tape(world, ws, |s, a, g, c| s.consume(right, a, g, c)))
            }
            ScrollingCommand::ConsumeOrExpel { right } => {
                relayout(self.with_tape(world, ws, |s, a, g, c| s.consume_or_expel(right, a, g, c)))
            }
            ScrollingCommand::Center => {
                relayout(self.with_tape(world, ws, |s, a, g, c| s.center(a, g, c)))
            }
            ScrollingCommand::CenterVisible => {
                relayout(self.with_tape(world, ws, |s, a, g, c| s.center_visible(a, g, c)))
            }
            ScrollingCommand::FitIntoView => {
                relayout(self.with_tape(world, ws, |s, a, g, c| s.fit_into_view(a, g, c)))
            }
            ScrollingCommand::InhibitScroll(toggle) => {
                self.with_tape(world, ws, |s, _, _, _| s.set_inhibit_scroll(toggle));
                self.settle(Some(ws));
                Effect::None
            }
            ScrollingCommand::ResetHeight => {
                relayout(self.with_tape(world, ws, |s, _, _, _| s.reset_height()))
            }
            ScrollingCommand::RowResize(arg) => {
                relayout(self.with_tape(world, ws, |s, a, g, c| s.rowresize(arg.get(), a, g, c)))
            }
        };
        if effect == Effect::Relayout {
            self.settle(Some(ws));
        }
        effect
    }

    /// `movecoltoworkspace`: the active column of tape `from`, its width and
    /// heights kept onto a tape, its windows one by one into a tree.
    fn move_column(
        &mut self,
        world: &World,
        from: Workspace,
        to: Workspace,
        follow: bool,
    ) -> Effect {
        if from == to {
            return Effect::None;
        }
        let Some(monitor) = self.monitor_of(from) else {
            return Effect::None;
        };
        let Some(col) = self
            .with_tape(world, from, |s, a, g, c| s.take_active_column(a, g, c))
            .flatten()
        else {
            return Effect::None;
        };
        let subject = col.active_window();
        let home = self.move_home(world, to, monitor, follow);
        let windows: Vec<WindowId> = col.windows().collect();
        for id in &windows {
            self.placed.remove(id);
        }
        self.migrate_layout(world, to);
        if self.workspace_layout_kind(to) == LayoutKind::Scrolling {
            let area = self.area_of_ws(world, to).unwrap_or_default();
            let gaps = self.gaps_of(to);
            let tree = self
                .trees
                .entry(to)
                .or_insert_with(|| WorkspaceLayout::new(LayoutKind::Scrolling));
            if let Some(s) = tree.scrolling_mut() {
                s.insert_column(col, area, gaps, &self.config.scrolling);
            }
            for &id in &windows {
                self.placed.insert(id, to);
            }
        } else {
            for &id in &windows {
                self.insert(world, to, id, None, None);
            }
        }
        self.recent.insert(to, subject);
        self.settle(Some(from));
        self.settle(Some(to));
        self.after_move(world, subject, from, to, monitor, home, follow)
    }

    // ---- The camera from outside ------------------------------------------------

    /// `hl.get_scrolling_offset`: the camera of the tape in front on the focused
    /// display. None when that is not a tape.
    pub fn get_scrolling_offset(&self, world: &World) -> Option<f64> {
        let ws = self.front_tape(world)?;
        let Some(s) = self.trees.get(&ws).and_then(WorkspaceLayout::scrolling) else {
            return Some(0.0);
        };
        let area = self.area_of_ws(world, ws)?;
        Some(s.get_camera_x(area, self.gaps_of(ws), &self.config.scrolling))
    }

    /// Whether the tape of `ws` keeps its camera where it is as the focus moves
    /// (`layoutmsg inhibit_scroll`). False when it is no tape.
    pub fn scroll_inhibited(&self, ws: Workspace) -> bool {
        matches!(self.trees.get(&ws), Some(WorkspaceLayout::Scrolling(s)) if s.inhibit_scroll())
    }

    /// `hl.set_scrolling_offset`: moves that camera, even while scrolling is
    /// inhibited. False when it is no tape, or `offset` is not a number.
    pub fn set_scrolling_offset(&mut self, offset: f64, world: &World) -> bool {
        let Some(ws) = self.front_tape(world) else {
            return false;
        };
        if !offset.is_finite() {
            return false;
        }
        let set = self
            .with_tape(world, ws, |s, a, g, c| {
                !s.is_empty() && s.set_camera_x(offset, a, g, c)
            })
            .unwrap_or(false);
        if set {
            self.settle(Some(ws));
        }
        set
    }

    /// The app of `id` would not go narrower than `min_w` (border included): its
    /// column widens if need be. True when it did, to lay out again.
    pub fn report_min_width(&mut self, id: WindowId, min_w: f64, world: &World) -> bool {
        let Some(ws) = self.tape_of(id) else {
            return false;
        };
        self.with_tape(world, ws, |s, a, g, c| {
            s.report_min_width(id, min_w, a, g, c)
        })
        .unwrap_or(false)
    }

    /// The tape in front on the display at `point`: its workspace, work area,
    /// camera and the camera's range.
    pub fn scrolling_workspace_at(
        &self,
        point: Point,
        world: &World,
    ) -> Option<(Workspace, Rect, f64, (f64, f64))> {
        let (d, area) = self
            .surfaces(world.displays())
            .find(|(d, _)| d.bounds.contains(point))?;
        let ws = self
            .active(d.monitor)
            .filter(|&ws| self.workspace_layout_kind(ws) == LayoutKind::Scrolling)?;
        let gaps = self.gaps_of(ws);
        let cfg = &self.config.scrolling;
        let work = work_rect(area, gaps, cfg);
        match self.trees.get(&ws).and_then(WorkspaceLayout::scrolling) {
            Some(s) => Some((
                ws,
                work,
                s.camera_x(area, gaps, cfg),
                s.camera_range(area, gaps, cfg),
            )),
            None => Some((ws, work, 0.0, (0.0, 0.0))),
        }
    }

    /// A swipe following the fingers: the camera of tape `ws` at `camera_x`.
    pub fn scrolling_set_live_camera(
        &mut self,
        ws: Workspace,
        camera_x: f64,
        world: &World,
    ) -> bool {
        let set = self
            .with_tape(world, ws, |s, a, g, c| s.set_camera_x(camera_x, a, g, c))
            .unwrap_or(false);
        if set {
            self.settle(Some(ws));
        }
        set
    }

    /// A swipe let go of at `current_cx`, the camera moving `vx` points a second:
    /// where it comes to rest, the window to focus there, and whether the pointer
    /// is to go to it (`gestures.scrolling.move_snap_cursor`, out of its column).
    pub fn scrolling_finish_swipe(
        &mut self,
        ws: Workspace,
        current_cx: f64,
        vx: f64,
        world: &World,
    ) -> Option<(f64, Option<WindowId>, bool)> {
        let area = self.area_of_ws(world, ws)?;
        let gaps = self.gaps_of(ws);
        let cfg = &self.config.scrolling;
        let s = self.trees.get_mut(&ws)?.scrolling_mut()?;
        let (target, col) = s.snap_camera_after_swipe(current_cx, vx, area, gaps, cfg);
        let window = s.columns().get(col).map(|c| c.active_window());
        let work = work_rect(area, gaps, cfg);
        let x = work.origin.x + s.column_x(col, area, gaps, cfg) - target;
        let column = Rect::new(
            x,
            work.origin.y,
            s.column_width(col, area, gaps, cfg),
            work.size.height,
        );
        let warp = cfg.move_snap_cursor
            && !self.config.monitors.no_warps
            && window.is_some()
            && (self.pointer.0)().is_none_or(|p| !column.contains(p));
        if let Some(w) = window {
            self.recent.insert(ws, w);
        }
        self.settle(Some(ws));
        Some((target, window, warp))
    }

    /// The bounds of each display showing a tape in front, for the scroll tap.
    pub fn scrolling_display_bounds(&self, world: &World) -> Vec<Rect> {
        self.surfaces(world.displays())
            .filter(|(d, _)| {
                self.active(d.monitor)
                    .is_some_and(|ws| self.workspace_layout_kind(ws) == LayoutKind::Scrolling)
            })
            .map(|(d, _)| d.bounds)
            .collect()
    }
}
