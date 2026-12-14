use super::Tiling;
use super::floating::MIN_FLOATING;
use super::types::{Effect, Grab, Workspace};
use crate::event::WindowId;
use crate::geometry::{Point, Rect, Size};
use crate::layout::{Direction, InsertOptions};
use crate::scrolling::ResizeEdge;
use crate::session::SavedLayout;
use crate::workspace::hidden;
use crate::world::World;

#[derive(Debug, Default)]
pub(super) struct DragState {
    current: Option<Drag>,
    picked_up: Option<WindowId>,
    /// The tile a move carries, its workspace and the layout (tree or tape) before
    /// it was lifted out, which a session saves instead.
    pub(super) lifted: Option<(WindowId, Workspace, SavedLayout)>,
}

#[derive(Clone, Copy, Debug)]
enum Drag {
    Resize(Resizing),
    Move(Moving),
}

/// `sides`: left or right, then up or down.
#[derive(Clone, Copy, Debug)]
struct Resizing {
    id: WindowId,
    from: Point,
    sides: [Direction; 2],
    kind: Dragged,
}

#[derive(Clone, Copy, Debug)]
struct Moving {
    id: WindowId,
    at: Point,
    /// From the window's top-left corner: a tile at its centre (Hyprland's
    /// `drag_center_window`), a floating window where it was pressed.
    grab: Option<Point>,
    tile: bool,
}

impl Moving {
    pub(super) fn frame(&self, size: Size) -> Option<Rect> {
        let grab = self.grab?;
        Some(Rect::new(
            (self.at.x - grab.x).round(),
            (self.at.y - grab.y).round(),
            size.width,
            size.height,
        ))
    }
}

#[derive(Clone, Copy, Debug)]
enum Dragged {
    /// Where the sides of its share were when the drag began, in the order of
    /// [`SIDES`] (none for a side on the border of the area).
    Tile {
        workspace: Workspace,
        edges: [Option<f64>; 4],
    },
    Floating {
        frame: Rect,
    },
    /// A tile of a tape: its column's width and its share of the column's height,
    /// by how far the pointer went since the last move (`applied` of it so far).
    Scrolled {
        workspace: Workspace,
        applied: [f64; 2],
    },
}

const SIDES: [Direction; 4] = [
    Direction::Left,
    Direction::Right,
    Direction::Up,
    Direction::Down,
];

fn opposite(side: Direction) -> Direction {
    match side {
        Direction::Left => Direction::Right,
        Direction::Right => Direction::Left,
        Direction::Up => Direction::Down,
        Direction::Down => Direction::Up,
    }
}

fn dragged(frame: Rect, sides: [Direction; 2], travel: [f64; 2]) -> Rect {
    let along = |start: f64, length: f64, from_start: bool, travel: f64| {
        let new = if from_start {
            length - travel
        } else {
            length + travel
        }
        .max(MIN_FLOATING.min(length));
        let start = if from_start {
            start + length - new
        } else {
            start
        };
        (start.round(), new.round())
    };
    let (x, width) = along(
        frame.origin.x,
        frame.size.width,
        sides[0] == Direction::Left,
        travel[0],
    );
    let (y, height) = along(
        frame.origin.y,
        frame.size.height,
        sides[1] == Direction::Up,
        travel[1],
    );
    Rect::new(x, y, width, height)
}

impl Tiling {
    /// A carried window that stopped floating (it closed, or was minimized) ends the
    /// move.
    pub(super) fn drop_lost_carry(&mut self) {
        if self
            .carrying()
            .is_some_and(|id| !self.floating.contains_key(&id))
        {
            self.drag.current = None;
        }
    }

    pub fn begin_drag(&mut self, world: &World, grab: Grab, id: WindowId, at: Point) -> bool {
        self.end_drag(world);
        let Some(w) = world.window(id) else {
            return false;
        };
        if !self.in_scope(world, w.pid) || self.is_physically_parked(id) || self.under_special(id) {
            return false;
        }
        let began = match grab {
            Grab::Move => self.begin_move(world, id, at),
            Grab::Resize => self.begin_resize(world, id, at),
        };
        if began {
            self.settle(self.placed.get(&id).copied());
        }
        began
    }

    fn begin_move(&mut self, world: &World, id: WindowId, at: Point) -> bool {
        let laid_out = |ws: &Workspace| self.area_of_ws(world, *ws).is_some();
        let tile = if let Some(ws) = self.placed.get(&id) {
            if !laid_out(ws) {
                return false;
            }
            true
        } else if let Some(ws) = self.floating.get(&id) {
            let on_the_way = self.floats.restore.contains_key(&id)
                || world
                    .window(id)
                    .is_none_or(|w| hidden(w.frame, world.displays()));
            if !laid_out(ws) || on_the_way {
                return false;
            }
            false
        } else {
            return false;
        };
        self.drag.current = Some(Drag::Move(Moving {
            id,
            at,
            grab: None,
            tile,
        }));
        true
    }

    fn begin_resize(&mut self, world: &World, id: WindowId, at: Point) -> bool {
        let c = self.frame_of(world, id).center();
        let sides = [
            if at.x < c.x {
                Direction::Left
            } else {
                Direction::Right
            },
            if at.y < c.y {
                Direction::Up
            } else {
                Direction::Down
            },
        ];
        let kind = if let Some(workspace) = self.tape_of(id) {
            if self.area_of_ws(world, workspace).is_none() {
                return false;
            }
            Dragged::Scrolled {
                workspace,
                applied: [0.0; 2],
            }
        } else if let Some(&workspace) = self.placed.get(&id) {
            let Some(area) = self.area_of_ws(world, workspace) else {
                return false;
            };
            let gaps = self.gaps_of(workspace);
            let Some(tree) = self.trees.get(&workspace).and_then(|t| t.dwindle()) else {
                return false;
            };
            let edges = SIDES.map(|side| tree.edge(id, area, gaps, &self.config.dwindle, side));
            Dragged::Tile { workspace, edges }
        } else if let Some(w) = self.resizable_floating(world, id) {
            Dragged::Floating {
                frame: self.floats.resized.get(&id).map_or(w.frame, |r| r.frame),
            }
        } else {
            return false;
        };
        self.drag.current = Some(Drag::Resize(Resizing {
            id,
            from: at,
            sides,
            kind,
        }));
        true
    }

    pub fn dragging(&self) -> Option<(WindowId, Grab)> {
        self.drag.current.map(|d| match d {
            Drag::Resize(r) => (r.id, Grab::Resize),
            Drag::Move(m) => (m.id, Grab::Move),
        })
    }

    pub fn carrying(&self) -> Option<WindowId> {
        match self.drag.current {
            Some(Drag::Move(m)) if m.grab.is_some() => Some(m.id),
            _ => None,
        }
    }

    pub(super) fn carried_tile(&self) -> Option<WindowId> {
        match self.drag.current {
            Some(Drag::Move(m)) if m.tile && m.grab.is_some() => Some(m.id),
            _ => None,
        }
    }

    pub(super) fn carried(&self, world: &World) -> Option<(WindowId, Rect)> {
        let Some(Drag::Move(m)) = self.drag.current else {
            return None;
        };
        let w = world.window(m.id)?;
        Some((m.id, m.frame(w.frame.size)?))
    }

    /// Hyprland focuses (and raises) the window it drags.
    pub fn take_picked_up(&mut self) -> Option<WindowId> {
        self.drag.picked_up.take()
    }

    /// A move picks its window up at the first call. A resize of a tile moves the
    /// splits that make the sides dragged; a side on the border of the area has no
    /// split, so the opposite side moves instead (as in Hyprland).
    pub fn drag_to(&mut self, world: &World, at: Point) -> Effect {
        match self.drag.current {
            Some(Drag::Resize(r)) => self.resize_to(world, r, at),
            Some(Drag::Move(m)) => self.move_to_pointer(world, m, at),
            None => Effect::None,
        }
    }

    fn move_to_pointer(&mut self, world: &World, mut m: Moving, at: Point) -> Effect {
        let id = m.id;
        let still = if m.grab.is_some() || !m.tile {
            self.floating.contains_key(&id)
        } else {
            self.placed.contains_key(&id)
        };
        let Some(w) = world
            .window(id)
            .filter(|_| still && !self.is_physically_parked(id))
        else {
            self.drag.current = None;
            return Effect::None;
        };
        if m.grab.is_none() {
            let f = w.frame;
            m.grab = Some(if m.tile {
                Point {
                    x: f.size.width / 2.0,
                    y: f.size.height / 2.0,
                }
            } else {
                Point {
                    x: m.at.x - f.origin.x,
                    y: m.at.y - f.origin.y,
                }
            });
            // Out of a group of more, the next member taking its place; a group of
            // one is carried along.
            if m.tile && self.groups.group_of(id).is_some_and(|g| g.len() > 1) {
                self.leave_group(world, id);
            }
            if m.tile
                && let Some(ws) = self.placed.remove(&id)
            {
                if let Some(layout) = self.trees.get(&ws).and_then(|t| t.save()) {
                    self.drag.lifted = Some((id, ws, layout));
                }
                self.remove_tile(world, ws, id);
                self.floating.insert(id, ws);
            }
            self.drag.picked_up = Some(id);
        }
        m.at = at;
        self.drag.current = Some(Drag::Move(m));
        if let Some(frame) = m.frame(w.frame.size)
            && let Some(ws) = self.workspace_at(world, id, frame)
        {
            self.floating.insert(id, ws);
        }
        Effect::Relayout
    }

    fn workspace_at(&self, world: &World, id: WindowId, frame: Rect) -> Option<Workspace> {
        let m = self.monitor_at(world, frame)?;
        if self.pinned.contains(&id) {
            self.numbered(m)
        } else {
            self.active(m)
        }
    }

    fn resize_to(&mut self, world: &World, drag: Resizing, at: Point) -> Effect {
        let travel = [at.x - drag.from.x, at.y - drag.from.y];
        let id = drag.id;
        match drag.kind {
            Dragged::Tile { workspace, edges } => {
                let area = self.area_of_ws(world, workspace);
                let gaps = self.gaps_of(workspace);
                let parked = self.is_physically_parked(id);
                let tree = self.trees.get_mut(&workspace).and_then(|t| t.dwindle_mut());
                let (Some(area), Some(tree)) = (area, tree) else {
                    self.drag.current = None;
                    return Effect::None;
                };
                if self.placed.get(&id) != Some(&workspace) || parked {
                    self.drag.current = None;
                    return Effect::None;
                }
                let edge = |side| edges[SIDES.iter().position(|s| *s == side).unwrap_or(0)];
                let mut changed = false;
                for (side, travel) in drag.sides.into_iter().zip(travel) {
                    let other = opposite(side);
                    match (edge(side), edge(other)) {
                        (Some(from), keep) => {
                            changed |= tree.set_edge(
                                id,
                                area,
                                gaps,
                                &self.config.dwindle,
                                side,
                                from + travel,
                            );
                            // Moving a split further up moves the splits below it.
                            if let Some(keep) = keep {
                                changed |= tree.set_edge(
                                    id,
                                    area,
                                    gaps,
                                    &self.config.dwindle,
                                    other,
                                    keep,
                                );
                            }
                        }
                        (None, Some(from)) => {
                            changed |= tree.set_edge(
                                id,
                                area,
                                gaps,
                                &self.config.dwindle,
                                other,
                                from + travel,
                            );
                        }
                        (None, None) => {}
                    }
                }
                if changed {
                    Effect::Relayout
                } else {
                    Effect::None
                }
            }
            Dragged::Scrolled { workspace, applied } => {
                let area = self.area_of_ws(world, workspace);
                let gaps = self.gaps_of(workspace);
                let parked = self.is_physically_parked(id);
                let s = self
                    .trees
                    .get_mut(&workspace)
                    .and_then(|t| t.scrolling_mut());
                let (Some(area), Some(s)) = (area, s) else {
                    self.drag.current = None;
                    return Effect::None;
                };
                if self.placed.get(&id) != Some(&workspace) || parked {
                    self.drag.current = None;
                    return Effect::None;
                }
                let cfg = &self.config.scrolling;
                let edges = [
                    if drag.sides[0] == Direction::Left {
                        ResizeEdge::Left
                    } else {
                        ResizeEdge::Right
                    },
                    if drag.sides[1] == Direction::Up {
                        ResizeEdge::Top
                    } else {
                        ResizeEdge::Bottom
                    },
                ];
                let mut changed = false;
                for i in 0..2 {
                    let delta = travel[i] - applied[i];
                    changed |= s.drag_resize_edge(id, edges[i], delta, area, gaps, cfg);
                }
                self.drag.current = Some(Drag::Resize(Resizing {
                    kind: Dragged::Scrolled {
                        workspace,
                        applied: travel,
                    },
                    ..drag
                }));
                if changed {
                    Effect::Relayout
                } else {
                    Effect::None
                }
            }
            Dragged::Floating { frame } => {
                if self.resizable_floating(world, id).is_none() || self.is_physically_parked(id) {
                    self.drag.current = None;
                    return Effect::None;
                }
                let frame = dragged(frame, drag.sides, travel);
                if self
                    .floats
                    .resized
                    .get(&id)
                    .is_some_and(|r| r.frame == frame)
                {
                    return Effect::None;
                }
                self.resize_floating(id, frame);
                Effect::Relayout
            }
        }
    }

    /// A tile goes back in as Hyprland's dwindle drops a window: it splits the window
    /// closest to the pointer and takes the half on the pointer's side.
    pub fn end_drag(&mut self, world: &World) -> Option<(WindowId, Grab)> {
        let m = match self.drag.current.take()? {
            Drag::Resize(r) => return Some((r.id, Grab::Resize)),
            Drag::Move(m) => m,
        };
        let done = Some((m.id, Grab::Move));
        let (Some(w), Some(&home)) = (world.window(m.id), self.floating.get(&m.id)) else {
            return done;
        };
        let Some(frame) = m.frame(w.frame.size) else {
            return done;
        };
        let ws = self.workspace_at(world, m.id, frame).unwrap_or(home);
        self.drag.lifted = None;
        if let Some(gid) = self.drop_group(m.id, m.at, m.tile) {
            self.drop_into_group(world, m.id, gid);
            return done;
        }
        if m.tile && self.wants_tile(world, m.id) {
            self.floating.remove(&m.id);
            self.settle(Some(ws));
            let opts = InsertOptions {
                near: None,
                pointer: Some(m.at),
                override_dir: None,
                is_drag: true,
                has_focal: false,
            };
            self.insert_with(world, ws, m.id, opts);
        } else {
            self.floating.insert(m.id, ws);
            self.resize_floating(m.id, frame);
        }
        self.recent.insert(ws, m.id);
        done
    }
}
