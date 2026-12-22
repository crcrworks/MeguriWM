use super::Tiling;
use super::WorkspaceLayout;
use super::floating::MIN_FLOATING;
use super::types::{
    Effect, Grab, PLAIN_SIDES, PlainGrab, PlainKind, PlainTargets, PlainTile, Workspace,
    movable_sides, plain_edge_of,
};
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

/// `sides`: left or right, then up or down; `None` is an axis the drag leaves
/// alone (a plain press on one edge takes one axis only).
#[derive(Clone, Copy, Debug)]
struct Resizing {
    id: WindowId,
    from: Point,
    sides: [Option<Direction>; 2],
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

fn dragged(frame: Rect, sides: [Option<Direction>; 2], travel: [f64; 2]) -> Rect {
    let along = |start: f64, length: f64, side: Option<Direction>, travel: f64| {
        let Some(side) = side else {
            return (start.round(), length);
        };
        let from_start = side == Direction::Left || side == Direction::Up;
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
    let (x, width) = along(frame.origin.x, frame.size.width, sides[0], travel[0]);
    let (y, height) = along(frame.origin.y, frame.size.height, sides[1], travel[1]);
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

    /// What a plain left press at `at` takes hold of, among the tiles shown there:
    /// the title bar of the one under the pointer, or the edge of one whose frame
    /// the press is within `MouseSettings::border_grab_area` of (inside or outside).
    /// Floating windows are not offered: a plain drag over one stays the app's.
    ///
    /// Edges win over a title bar in their band, because the top of every window is
    /// both macOS's own vertical resize zone and the title bar: a press there must
    /// resize, as the app would, not pick the tile up. Outside that band the title
    /// bar moves. The edges of the tiles a press is nearer win over those it is
    /// farther from, so that the gap between two tiles takes the nearer side of it.
    ///
    /// An edge the drag would move nothing from (`Tiling::plain_moves`) is not an
    /// edge at all: the press stays the app's rather than being swallowed for no
    /// effect.
    pub fn plain_grabs(&self, world: &World, at: Point) -> Vec<PlainGrab> {
        let mouse = &self.config.mouse;
        if !mouse.drag_title_bar && !mouse.resize_on_border {
            return Vec::new();
        }
        // Tiles do not overlap: each is laid out in its own share.
        let shown: Vec<(WindowId, Rect)> = self
            .targets
            .iter()
            .filter(|t| self.is_tiled(t.id))
            .filter(|t| !self.is_physically_parked(t.id) && !self.under_special(t.id))
            .map(|t| (t.id, t.frame))
            .filter(|(id, frame)| {
                world.window(*id).is_some() && frame.size.width > 0.0 && frame.size.height > 0.0
            })
            .collect();
        let mut out = Vec::new();
        // An edge first: its band reaches exactly where the app resizes, the title
        // bar's top edge included.
        if mouse.resize_on_border {
            let grab = mouse.border_grab_area.max(0.0);
            let nearest = shown
                .iter()
                .filter_map(|&(id, frame)| {
                    let sides =
                        movable_sides(plain_edge_of(frame, at, grab)?, self.plain_moves(world, id));
                    if sides == [None, None] {
                        return None;
                    }
                    // How far outside the frame the press is: a press inside it is
                    // nearer than one in a gap.
                    let dx = (frame.origin.x - at.x).max(at.x - frame.max_x()).max(0.0);
                    let dy = (frame.origin.y - at.y).max(at.y - frame.max_y()).max(0.0);
                    Some((dx.hypot(dy), id, frame, sides))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, id, frame, sides)) = nearest {
                out.push(PlainGrab {
                    id,
                    kind: PlainKind::Resize(sides),
                    area: frame,
                });
                return out;
            }
        }
        if mouse.drag_title_bar {
            let bar = mouse.title_bar_height.max(0.0);
            if let Some(&(id, frame)) = shown
                .iter()
                .find(|(_, frame)| frame.contains(at) && at.y < frame.origin.y + bar)
            {
                out.push(PlainGrab {
                    id,
                    kind: PlainKind::Move,
                    area: frame,
                });
            }
        }
        out
    }

    /// The sides of `id` a plain edge drag moves a split of, in the order of
    /// [`PLAIN_SIDES`].
    ///
    /// A tile of a dwindle tree moves the grabbed side's split, or the opposite
    /// side's when the grabbed one lies on the border of the area
    /// ([`Tiling::resize_to`]): a side moves when either has one.
    ///
    /// A tile of a tape resizes its column whichever side is grabbed, but its top and
    /// bottom only against the tile above and below it in that column: the first tile
    /// moves nothing up, the last nothing down, and a lone column both. The tape has
    /// no opposite-side stand-in, so those sides are the app's.
    fn plain_moves(&self, world: &World, id: WindowId) -> [bool; 4] {
        let Some(&workspace) = self.placed.get(&id) else {
            return [false; 4];
        };
        match self.trees.get(&workspace) {
            Some(WorkspaceLayout::Scrolling(s)) => match s.column_place(id) {
                Some((t, count)) => [true, true, t > 0, t + 1 < count],
                None => [false; 4],
            },
            Some(WorkspaceLayout::Dwindle(_)) => {
                let (Some(area), Some(tree)) = (
                    self.area_of_ws(world, workspace),
                    self.trees.get(&workspace).and_then(|t| t.dwindle()),
                ) else {
                    return [false; 4];
                };
                let gaps = self.gaps_of(workspace);
                let edge = |side| tree.edge(id, area, gaps, &self.config.dwindle, side);
                PLAIN_SIDES.map(|side| edge(side).is_some() || edge(opposite(side)).is_some())
            }
            None => [false; 4],
        }
    }

    /// The tiles laid out at the last update, where a plain left press takes hold of
    /// them ([`PlainTargets`]): what the input thread decides a press with.
    ///
    /// A tile parked off its display, or under an open special workspace, is left
    /// out, as it is for [`Tiling::plain_grabs`].
    pub fn plain_targets(&self, world: &World) -> PlainTargets {
        let mut tiles: Vec<PlainTile> = self
            .targets
            .iter()
            .filter(|t| self.is_tiled(t.id))
            .filter(|t| !self.is_physically_parked(t.id) && !self.under_special(t.id))
            .filter(|t| t.frame.size.width > 0.0 && t.frame.size.height > 0.0)
            .filter_map(|t| {
                world.window(t.id).map(|w| PlainTile {
                    id: t.id,
                    pid: w.pid,
                    frame: t.frame,
                    moves: self.plain_moves(world, t.id),
                })
            })
            .collect();
        tiles.sort_by(|a, b| a.frame.origin.y.total_cmp(&b.frame.origin.y));
        // A floating window shown is the app's to drag: it stops a plain press from
        // being taken for a tile's underneath. One WindowServer passes over is not in
        // the way ([`Window::takes_a_press`]): the press there is the tile's (or the
        // desktop's), not its own.
        let floating: Vec<Rect> = self
            .floating
            .keys()
            .filter(|id| !self.is_physically_parked(**id))
            .filter_map(|&id| world.window(id))
            .filter(|w| w.takes_a_press())
            .map(|w| w.frame)
            .filter(|frame| !hidden(*frame, world.displays()))
            .collect();
        PlainTargets {
            mouse: self.config.mouse,
            tiles,
            floating,
        }
    }

    /// Takes hold of a tile as a plain left press does: [`Tiling::plain_grabs`]'
    /// offer, begun. Returns whether a drag began.
    pub fn begin_plain_drag(
        &mut self,
        world: &World,
        id: WindowId,
        kind: PlainKind,
        at: Point,
    ) -> bool {
        match kind {
            PlainKind::Move if self.config.mouse.drag_title_bar => {
                self.begin_drag(world, Grab::Move, id, at)
            }
            PlainKind::Resize(sides) if self.config.mouse.resize_on_border => {
                // The tap decided from what it was last told; the layout may have
                // changed since. A side with nothing to move is left out, and a
                // press that moves nothing is not a drag at all.
                let sides = movable_sides(sides, self.plain_moves(world, id));
                sides != [None, None] && self.begin_resize_sides(world, id, at, sides)
            }
            _ => false,
        }
    }

    /// A resize drag along `sides` (left or right, then up or down), whatever the
    /// point is: a plain press on an edge takes exactly those sides.
    pub(super) fn begin_resize_sides(
        &mut self,
        world: &World,
        id: WindowId,
        at: Point,
        sides: [Option<Direction>; 2],
    ) -> bool {
        self.end_drag(world);
        let Some(w) = world.window(id) else {
            return false;
        };
        if !self.in_scope(world, w.pid) || self.is_physically_parked(id) || self.under_special(id) {
            return false;
        }
        if !self.begin_resize_with(world, id, at, sides) {
            return false;
        }
        self.settle(self.placed.get(&id).copied());
        true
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
            Some(if at.x < c.x {
                Direction::Left
            } else {
                Direction::Right
            }),
            Some(if at.y < c.y {
                Direction::Up
            } else {
                Direction::Down
            }),
        ];
        self.begin_resize_with(world, id, at, sides)
    }

    fn begin_resize_with(
        &mut self,
        world: &World,
        id: WindowId,
        at: Point,
        sides: [Option<Direction>; 2],
    ) -> bool {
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
                    let Some(side) = side else {
                        continue;
                    };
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
                    if drag.sides[0] == Some(Direction::Left) {
                        ResizeEdge::Left
                    } else {
                        ResizeEdge::Right
                    },
                    if drag.sides[1] == Some(Direction::Up) {
                        ResizeEdge::Top
                    } else {
                        ResizeEdge::Bottom
                    },
                ];
                let mut changed = false;
                for i in 0..2 {
                    if drag.sides[i].is_none() {
                        continue;
                    }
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
