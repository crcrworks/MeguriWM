//! The dwindle layout: a binary tree of tiled windows, as Hyprland's dwindle with its
//! defaults (`preserve_split = false`, `force_split = 0`, `use_active_for_splits =
//! true`). A new window splits the window it is inserted next to, on the side of the
//! pointer; every split divides its box along the longer side, so the split direction
//! follows the space a node has. Windows keep a gap from the edges of their box that
//! face other windows. Resizing a window moves the dividers next to it, by a step or
//! (dragging) to where its sides should be.

use crate::event::WindowId;
use crate::geometry::{Point, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// Points on each side of a rectangle, as Hyprland's `CssGap` holds a gap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sides {
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
}

impl Sides {
    /// The same on every side.
    pub const fn all(points: f64) -> Self {
        Self {
            top: points,
            right: points,
            bottom: points,
            left: points,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gaps {
    /// Kept by every window on each side that faces another window, so neighbours
    /// are the sum of the two sides apart (Hyprland's `gaps_in`): its left side
    /// keeps `left`, and so on.
    pub inner: Sides,
    /// Between the windows and the edges of the area (Hyprland's `gaps_out`).
    pub outer: Sides,
}

impl Gaps {
    /// `inner` and `outer` the same on every side.
    pub const fn even(inner: f64, outer: f64) -> Self {
        Self {
            inner: Sides::all(inner),
            outer: Sides::all(outer),
        }
    }
}

impl Default for Gaps {
    /// Hyprland's defaults.
    fn default() -> Self {
        Self::even(5.0, 20.0)
    }
}

/// The bounds of a split's ratio: Hyprland's `splitRatio` of 0.1 to 1.9, which
/// counts in halves.
const MIN_RATIO: f64 = 0.05;
const MAX_RATIO: f64 = 0.95;

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Leaf(WindowId),
    Split {
        /// Share of the first child, of the length of the split's box.
        ratio: f64,
        children: Box<[Node; 2]>,
    },
}

impl Node {
    fn contains(&self, id: WindowId) -> bool {
        match self {
            Node::Leaf(w) => *w == id,
            Node::Split { children, .. } => children.iter().any(|c| c.contains(id)),
        }
    }

    fn last_leaf(&self) -> WindowId {
        match self {
            Node::Leaf(w) => *w,
            Node::Split { children, .. } => children[1].last_leaf(),
        }
    }

    /// Replaces the leaf of `near` with a split of it and `id`, `id` taking the first
    /// part when `first`.
    fn split(&mut self, near: WindowId, id: WindowId, first: bool) -> bool {
        match self {
            Node::Leaf(w) if *w == near => {
                let (old, new) = (Node::Leaf(*w), Node::Leaf(id));
                *self = Node::Split {
                    ratio: 0.5,
                    children: Box::new(if first { [new, old] } else { [old, new] }),
                };
                true
            }
            Node::Leaf(_) => false,
            Node::Split { children, .. } => children.iter_mut().any(|c| c.split(near, id, first)),
        }
    }

    /// Removes the leaf of `id` below this split; its sibling takes the split's place.
    fn remove(&mut self, id: WindowId) -> bool {
        let Node::Split { children, .. } = self else {
            return false;
        };
        for i in 0..2 {
            if children[i] == Node::Leaf(id) {
                let sibling = std::mem::replace(&mut children[1 - i], Node::Leaf(id));
                *self = sibling;
                return true;
            }
        }
        children.iter_mut().any(|c| c.remove(id))
    }

    fn for_each_leaf(&mut self, f: &mut impl FnMut(&mut WindowId)) {
        match self {
            Node::Leaf(w) => f(w),
            Node::Split { children, .. } => children.iter_mut().for_each(|c| c.for_each_leaf(f)),
        }
    }

    fn leaves(&self, out: &mut Vec<WindowId>) {
        match self {
            Node::Leaf(w) => out.push(*w),
            Node::Split { children, .. } => children.iter().for_each(|c| c.leaves(out)),
        }
    }

    /// Appends the box of every window below this node, whose box is `r`.
    fn boxes(&self, r: Rect, out: &mut Vec<(WindowId, Rect)>) {
        match self {
            Node::Leaf(w) => out.push((*w, r)),
            Node::Split { ratio, children } => {
                let (a, b) = halves(r, *ratio);
                children[0].boxes(a, out);
                children[1].boxes(b, out);
            }
        }
    }

    /// Moves the divider of the closest split of each orientation above `id`: one
    /// side by side `dx` points right, one on top of the other `dy` points down.
    /// `r` is this node's box, and `done` the orientations already handled below.
    /// Returns whether `id` is in this node.
    fn resize(&mut self, r: Rect, id: WindowId, dx: f64, dy: f64, done: &mut Resized) -> bool {
        let Node::Split { ratio, children } = self else {
            return *self == Node::Leaf(id);
        };
        let (a, b) = halves(r, *ratio);
        if !children[0].resize(a, id, dx, dy, done) && !children[1].resize(b, id, dx, dy, done) {
            return false;
        }
        let (handled, length, delta) = if across(r) {
            (&mut done.across, r.size.width, dx)
        } else {
            (&mut done.down, r.size.height, dy)
        };
        if *handled {
            return true;
        }
        *handled = true;
        if length > 0.0 {
            // Whichever part the window is in, the divider moves right (down) with a
            // positive delta: the first part grows with the ratio.
            let new = (*ratio + delta / length).clamp(MIN_RATIO, MAX_RATIO);
            if new != *ratio {
                *ratio = new;
                done.changed = true;
            }
        }
        true
    }

    /// Appends the splits from this node (with box `r`) down to `id` to `path`.
    /// Returns whether `id` is in this node; if not, `path` is as it was.
    fn path(&self, r: Rect, id: WindowId, path: &mut Vec<Step>) -> bool {
        let Node::Split { ratio, children } = self else {
            return *self == Node::Leaf(id);
        };
        let (a, b) = halves(r, *ratio);
        for (i, part) in [a, b].into_iter().enumerate() {
            path.push(Step {
                rect: r,
                ratio: *ratio,
                second: i == 1,
            });
            if children[i].path(part, id, path) {
                return true;
            }
            path.pop();
        }
        false
    }

    /// The ratio of the split reached by following `path` from this node.
    fn ratio_at(&mut self, path: &[Step]) -> Option<&mut f64> {
        let Node::Split { ratio, children } = self else {
            return None;
        };
        match path.split_first() {
            None => Some(ratio),
            Some((step, rest)) => children[usize::from(step.second)].ratio_at(rest),
        }
    }
}

/// A split on the way down to a window: its box and ratio, and whether the window is
/// in its second part.
#[derive(Clone, Copy, Debug)]
struct Step {
    rect: Rect,
    ratio: f64,
    second: bool,
}

impl Step {
    fn across(&self) -> bool {
        across(self.rect)
    }

    /// The start and length of its box along the split.
    fn span(&self) -> (f64, f64) {
        if self.across() {
            (self.rect.origin.x, self.rect.size.width)
        } else {
            (self.rect.origin.y, self.rect.size.height)
        }
    }

    /// Whether this split makes the side `side` of the window below it.
    fn makes(&self, side: Direction) -> bool {
        match side {
            Direction::Left => self.across() && self.second,
            Direction::Right => self.across() && !self.second,
            Direction::Up => !self.across() && self.second,
            Direction::Down => !self.across() && !self.second,
        }
    }

    /// Where the side it makes of the window below lies: the gap before or after
    /// the divider.
    fn edge(&self, inner: Sides) -> f64 {
        let (start, length) = self.span();
        (start + length * self.ratio).round() + self.gap(inner)
    }

    /// From the divider to the side of the window below: that side's inner gap.
    fn gap(&self, inner: Sides) -> f64 {
        match (self.across(), self.second) {
            (true, true) => inner.left,
            (true, false) => -inner.right,
            (false, true) => inner.top,
            (false, false) => -inner.bottom,
        }
    }
}

/// What a resize has done so far, from the window up.
#[derive(Default)]
struct Resized {
    /// A split side by side (or one on top of the other) has been moved, or passed
    /// over for being at its bound.
    across: bool,
    down: bool,
    changed: bool,
}

/// Whether a split of `r` puts its parts side by side: along the longer side, side
/// by side when square.
fn across(r: Rect) -> bool {
    r.size.width >= r.size.height
}

/// The two parts of a split of `r`, along its longer side: the first one has
/// `ratio` of its length.
fn halves(r: Rect, ratio: f64) -> (Rect, Rect) {
    if across(r) {
        let first = r.size.width * ratio;
        (
            Rect::new(r.origin.x, r.origin.y, first, r.size.height),
            Rect::new(
                r.origin.x + first,
                r.origin.y,
                r.size.width - first,
                r.size.height,
            ),
        )
    } else {
        let first = r.size.height * ratio;
        (
            Rect::new(r.origin.x, r.origin.y, r.size.width, first),
            Rect::new(
                r.origin.x,
                r.origin.y + first,
                r.size.width,
                r.size.height - first,
            ),
        )
    }
}

/// The share of a window whose box is `b`, in the area `work` (the layout area
/// less the outer gap): the box with its sides rounded, less the inner gap of that
/// side on every side that is not on the border of `work`. Sides within 2 points of
/// the border count as on it (Hyprland's `STICKS`).
fn share(b: Rect, work: Rect, inner: Sides) -> Rect {
    let gap = |side: f64, border: f64, gap: f64| {
        if (side - border).abs() < 2.0 {
            0.0
        } else {
            gap
        }
    };
    let x0 = b.origin.x.round() + gap(b.origin.x, work.origin.x, inner.left);
    let y0 = b.origin.y.round() + gap(b.origin.y, work.origin.y, inner.top);
    let x1 = b.max_x().round() - gap(b.max_x(), work.max_x(), inner.right);
    let y1 = b.max_y().round() - gap(b.max_y(), work.max_y(), inner.bottom);
    Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

/// The squared distance from `p` to `r`: 0 inside it.
fn distance_to(p: Point, r: Rect) -> f64 {
    let dx = (r.origin.x - p.x).max(p.x - r.max_x()).max(0.0);
    let dy = (r.origin.y - p.y).max(p.y - r.max_y()).max(0.0);
    dx * dx + dy * dy
}

/// The shape of a [`Dwindle`] tree, to save and restore it: which window is where,
/// and the ratio of every split.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Window(WindowId),
    Split {
        /// Share of the first part, as [`Dwindle`] keeps it.
        ratio: f64,
        parts: Box<[Shape; 2]>,
    },
}

impl Shape {
    /// The windows in layout order.
    pub fn windows(&self) -> Vec<WindowId> {
        let mut out = Vec::new();
        self.leaves(&mut out);
        out
    }

    fn leaves(&self, out: &mut Vec<WindowId>) {
        match self {
            Shape::Window(w) => out.push(*w),
            Shape::Split { parts, .. } => parts.iter().for_each(|p| p.leaves(out)),
        }
    }

    pub fn contains(&self, id: WindowId) -> bool {
        match self {
            Shape::Window(w) => *w == id,
            Shape::Split { parts, .. } => parts.iter().any(|p| p.contains(id)),
        }
    }

    /// This shape with only the windows `keep` keeps, a split left with one part
    /// giving way to it, as [`Dwindle::remove`] does. `None` when no window is kept.
    fn pruned(&self, keep: &impl Fn(WindowId) -> bool) -> Option<Node> {
        match self {
            Shape::Window(w) => keep(*w).then_some(Node::Leaf(*w)),
            Shape::Split { ratio, parts } => match (parts[0].pruned(keep), parts[1].pruned(keep)) {
                (Some(a), Some(b)) => Some(Node::Split {
                    ratio: bounded(*ratio),
                    children: Box::new([a, b]),
                }),
                (one, other) => one.or(other),
            },
        }
    }
}

/// A saved ratio within the bounds of a split (the middle if it is not a number).
fn bounded(ratio: f64) -> f64 {
    if ratio.is_finite() {
        ratio.clamp(MIN_RATIO, MAX_RATIO)
    } else {
        0.5
    }
}

impl Node {
    fn shape(&self) -> Shape {
        match self {
            Node::Leaf(w) => Shape::Window(*w),
            Node::Split { ratio, children } => Shape::Split {
                ratio: *ratio,
                parts: Box::new([children[0].shape(), children[1].shape()]),
            },
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dwindle {
    root: Option<Node>,
}

impl Dwindle {
    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    pub fn contains(&self, id: WindowId) -> bool {
        self.root.as_ref().is_some_and(|r| r.contains(id))
    }

    /// The shape of the tree, if it has windows.
    pub fn shape(&self) -> Option<Shape> {
        self.root.as_ref().map(Node::shape)
    }

    /// A tree of `shape` with only the windows `keep` keeps: the others taken out
    /// as [`Dwindle::remove`] would. Ratios outside the bounds of a split are
    /// brought inside.
    pub fn from_shape(shape: &Shape, keep: impl Fn(WindowId) -> bool) -> Self {
        Self {
            root: shape.pruned(&keep),
        }
    }

    /// The windows in layout order (first child before second).
    pub fn windows(&self) -> Vec<WindowId> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            root.leaves(&mut out);
        }
        out
    }

    /// Adds `id` by splitting the window `near` (the active window), as Hyprland's
    /// dwindle with `use_active_for_splits` and `force_split = 0`. When `near` is not
    /// in the tree, the window whose box is closest to `pointer` is split instead, and
    /// without a pointer, the last window in layout order. The new window takes the
    /// half of the split that holds `pointer`, and without a pointer, the second
    /// (right or bottom). `area` and `gaps` are those of [`Dwindle::layout`], which
    /// decides the boxes.
    pub fn insert(
        &mut self,
        id: WindowId,
        near: Option<WindowId>,
        pointer: Option<Point>,
        area: Rect,
        gaps: Gaps,
    ) {
        if self.contains(id) {
            return;
        }
        let Some(root) = &self.root else {
            self.root = Some(Node::Leaf(id));
            return;
        };
        let mut boxes = Vec::new();
        root.boxes(inset(area, gaps), &mut boxes);
        let near = near
            .filter(|&n| root.contains(n))
            .or_else(|| {
                let p = pointer?;
                boxes
                    .iter()
                    .min_by(|a, b| distance_to(p, a.1).total_cmp(&distance_to(p, b.1)))
                    .map(|&(w, _)| w)
            })
            .unwrap_or_else(|| root.last_leaf());
        let first = pointer.is_some_and(|p| {
            boxes
                .iter()
                .find(|(w, _)| *w == near)
                .is_some_and(|&(_, b)| {
                    let c = b.center();
                    if across(b) { p.x < c.x } else { p.y < c.y }
                })
        });
        if let Some(root) = &mut self.root {
            root.split(near, id, first);
        }
    }

    pub fn remove(&mut self, id: WindowId) -> bool {
        match &mut self.root {
            Some(Node::Leaf(w)) if *w == id => {
                self.root = None;
                true
            }
            Some(root) => root.remove(id),
            None => false,
        }
    }

    /// Exchanges the places of two windows of the tree.
    pub fn swap(&mut self, a: WindowId, b: WindowId) -> bool {
        if a == b || !self.contains(a) || !self.contains(b) {
            return false;
        }
        if let Some(root) = &mut self.root {
            root.for_each_leaf(&mut |w| {
                if *w == a {
                    *w = b;
                } else if *w == b {
                    *w = a;
                }
            });
        }
        true
    }

    /// Appends the share of every window, filling `area` minus the gaps.
    pub fn layout(&self, area: Rect, gaps: Gaps, out: &mut Vec<(WindowId, Rect)>) {
        if let Some(root) = &self.root {
            let work = inset(area, gaps);
            let start = out.len();
            root.boxes(work, out);
            for (_, r) in &mut out[start..] {
                *r = share(*r, work, gaps.inner);
            }
        }
    }

    /// Moves the dividers next to `id` as Hyprland's `resizeactive` does in dwindle:
    /// the closest split side by side above it moves its divider `dx` points right
    /// (left when negative), and the closest split on top of each other `dy` points
    /// down, whichever part `id` is in. So `id` grows when it is on the left (top)
    /// of the split and shrinks when it is on the right (bottom); the windows on
    /// the other side give or take the room. An axis without such a split (the
    /// window spans the area) stays. A split keeps 5% to 95% for its first part.
    /// `area` and `gaps` are those of [`Dwindle::layout`], which decides how each
    /// split is oriented. Returns whether a split moved.
    pub fn resize(&mut self, id: WindowId, area: Rect, gaps: Gaps, dx: f64, dy: f64) -> bool {
        let Some(root) = &mut self.root else {
            return false;
        };
        let mut done = Resized::default();
        root.resize(inset(area, gaps), id, dx, dy, &mut done);
        done.changed
    }

    /// Where the side `side` of the share of `id` lies (an x for left and right, a
    /// y for up and down), if a split makes it. A side on the border of the area has
    /// none. `area` and `gaps` are those of [`Dwindle::layout`].
    pub fn edge(&self, id: WindowId, area: Rect, gaps: Gaps, side: Direction) -> Option<f64> {
        let (path, at) = self.edge_split(id, area, gaps, side)?;
        Some(path[at].edge(gaps.inner))
    }

    /// Moves the split that makes the side `side` of `id`'s share, so that the side
    /// lies at `to`, as far as the split's bounds (5% to 95%) allow. Returns whether
    /// it moved; without such a split, nothing does.
    pub fn set_edge(
        &mut self,
        id: WindowId,
        area: Rect,
        gaps: Gaps,
        side: Direction,
        to: f64,
    ) -> bool {
        let Some((path, at)) = self.edge_split(id, area, gaps, side) else {
            return false;
        };
        let step = path[at];
        let (start, length) = step.span();
        if length <= 0.0 {
            return false;
        }
        let divider = to - step.gap(gaps.inner);
        let new = ((divider - start) / length).clamp(MIN_RATIO, MAX_RATIO);
        let Some(ratio) = self.root.as_mut().and_then(|r| r.ratio_at(&path[..at])) else {
            return false;
        };
        if *ratio == new {
            return false;
        }
        *ratio = new;
        true
    }

    /// The path down to `id`, and the index in it of the split closest to `id` that
    /// makes its side `side`.
    fn edge_split(
        &self,
        id: WindowId,
        area: Rect,
        gaps: Gaps,
        side: Direction,
    ) -> Option<(Vec<Step>, usize)> {
        let mut path = Vec::new();
        if !self.root.as_ref()?.path(inset(area, gaps), id, &mut path) {
            return None;
        }
        let at = path.iter().rposition(|s| s.makes(side))?;
        Some((path, at))
    }
}

/// `area` less the outer gap: where the tiles on its edges reach.
pub fn inset(area: Rect, gaps: Gaps) -> Rect {
    let o = gaps.outer;
    Rect::new(
        area.origin.x + o.left,
        area.origin.y + o.top,
        (area.size.width - o.left - o.right).max(0.0),
        (area.size.height - o.top - o.bottom).max(0.0),
    )
}

/// The candidate next to `from` in direction `dir`: among those that share some of
/// `from`'s extent across the direction, the closest edge; otherwise the closest
/// centre on that side.
pub fn neighbor(
    from: Rect,
    dir: Direction,
    candidates: impl IntoIterator<Item = (WindowId, Rect)>,
) -> Option<WindowId> {
    // Edges closer than this count as touching (rounding of the layout).
    const SLACK: f64 = 1.0;
    let c = from.center();
    let mut adjacent: Option<(f64, f64, WindowId)> = None;
    let mut beyond: Option<(f64, WindowId)> = None;
    for (id, r) in candidates {
        let (gap, overlap, ahead) = match dir {
            Direction::Left => (
                from.origin.x - r.max_x(),
                overlap(from.origin.y, from.max_y(), r.origin.y, r.max_y()),
                r.center().x < c.x,
            ),
            Direction::Right => (
                r.origin.x - from.max_x(),
                overlap(from.origin.y, from.max_y(), r.origin.y, r.max_y()),
                r.center().x > c.x,
            ),
            Direction::Up => (
                from.origin.y - r.max_y(),
                overlap(from.origin.x, from.max_x(), r.origin.x, r.max_x()),
                r.center().y < c.y,
            ),
            Direction::Down => (
                r.origin.y - from.max_y(),
                overlap(from.origin.x, from.max_x(), r.origin.x, r.max_x()),
                r.center().y > c.y,
            ),
        };
        if gap >= -SLACK && overlap > 0.0 {
            let better = adjacent
                .is_none_or(|(g, o, _)| gap < g - SLACK || (gap <= g + SLACK && overlap > o));
            if better {
                adjacent = Some((gap, overlap, id));
            }
        } else if ahead {
            let d = distance(c, r.center());
            if beyond.is_none_or(|(best, _)| d < best) {
                beyond = Some((d, id));
            }
        }
    }
    adjacent.map(|(_, _, id)| id).or(beyond.map(|(_, id)| id))
}

fn overlap(a0: f64, a1: f64, b0: f64, b1: f64) -> f64 {
    (a1.min(b1) - a0.max(b0)).max(0.0)
}

fn distance(a: Point, b: Point) -> f64 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0.0, 0.0, 1000.0, 600.0);
    const GAPS: Gaps = Gaps::even(5.0, 5.0);

    fn w(id: u32) -> WindowId {
        WindowId(id)
    }

    fn frames(d: &Dwindle) -> Vec<(u32, Rect)> {
        let mut out = Vec::new();
        d.layout(AREA, GAPS, &mut out);
        out.into_iter().map(|(id, r)| (id.0, r)).collect()
    }

    #[test]
    fn one_window_fills_the_area_inside_the_outer_gap() {
        let mut d = Dwindle::default();
        d.insert(w(1), None, None, AREA, GAPS);
        assert_eq!(frames(&d), [(1, Rect::new(5.0, 5.0, 990.0, 590.0))]);
    }

    #[test]
    fn splits_follow_the_longer_side_and_the_new_window_takes_the_second_half() {
        let mut d = Dwindle::default();
        d.insert(w(1), None, None, AREA, GAPS);
        d.insert(w(2), Some(w(1)), None, AREA, GAPS);
        assert_eq!(
            frames(&d),
            [
                (1, Rect::new(5.0, 5.0, 490.0, 590.0)),
                (2, Rect::new(505.0, 5.0, 490.0, 590.0)),
            ]
        );
        // The right half is taller than wide, so it splits top and bottom.
        d.insert(w(3), Some(w(2)), None, AREA, GAPS);
        assert_eq!(
            frames(&d)[1..],
            [
                (2, Rect::new(505.0, 5.0, 490.0, 290.0)),
                (3, Rect::new(505.0, 305.0, 490.0, 290.0)),
            ]
        );
    }

    #[test]
    fn inserting_next_to_an_unknown_window_splits_the_last_one() {
        let mut d = Dwindle::default();
        d.insert(w(1), None, None, AREA, GAPS);
        d.insert(w(2), None, None, AREA, GAPS);
        d.insert(w(3), Some(w(99)), None, AREA, GAPS);
        assert_eq!(d.windows(), [w(1), w(2), w(3)]);
        assert_eq!(frames(&d)[2].1, Rect::new(505.0, 305.0, 490.0, 290.0));
        d.insert(w(2), None, None, AREA, GAPS);
        assert_eq!(d.windows().len(), 3, "inserting twice is a no-op");
    }

    #[test]
    fn the_new_window_takes_the_half_under_the_pointer() {
        let at = |x, y| Some(Point { x, y });
        let mut d = Dwindle::default();
        d.insert(w(1), None, None, AREA, GAPS);
        // On the left half of 1: the new window goes left.
        d.insert(w(2), Some(w(1)), at(100.0, 300.0), AREA, GAPS);
        assert_eq!(d.windows(), [w(2), w(1)]);
        assert_eq!(frames(&d)[0].1, Rect::new(5.0, 5.0, 490.0, 590.0));
        // 2 is split top and bottom: above its middle, the new window goes on top.
        d.insert(w(3), Some(w(2)), at(800.0, 100.0), AREA, GAPS);
        assert_eq!(d.windows(), [w(3), w(2), w(1)]);
        // Below its middle, at the bottom.
        d.insert(w(4), Some(w(1)), at(0.0, 599.0), AREA, GAPS);
        assert_eq!(d.windows(), [w(3), w(2), w(1), w(4)]);
    }

    #[test]
    fn without_an_active_window_the_pointer_picks_the_window_to_split() {
        let at = |x, y| Some(Point { x, y });
        let mut d = Dwindle::default();
        for id in [1, 2, 3] {
            d.insert(w(id), None, None, AREA, GAPS);
        }
        // 1 | 2 over 3. The pointer in the gap above 3 is closest to its box.
        d.insert(w(4), Some(w(99)), at(700.0, 301.0), AREA, GAPS);
        assert_eq!(d.windows(), [w(1), w(2), w(4), w(3)]);
        // Off the area to the left: 1 is the closest.
        d.insert(w(5), None, at(-50.0, 590.0), AREA, GAPS);
        assert_eq!(d.windows()[..2], [w(1), w(5)]);
    }

    #[test]
    fn windows_keep_the_inner_gap_only_on_sides_facing_another() {
        let mut d = Dwindle::default();
        for id in [1, 2, 3] {
            d.insert(w(id), None, None, AREA, GAPS);
        }
        let area = Rect::new(0.0, 0.0, 1001.0, 601.0);
        let mut out = Vec::new();
        d.layout(area, GAPS, &mut out);
        // 991 by 591 inside the outer gap: the dividers fall at 500.5 and 300.5 and
        // are rounded, then each window keeps 5 points from them.
        assert_eq!(
            out.iter().map(|(_, r)| *r).collect::<Vec<_>>(),
            [
                Rect::new(5.0, 5.0, 491.0, 591.0),
                Rect::new(506.0, 5.0, 490.0, 291.0),
                Rect::new(506.0, 306.0, 490.0, 290.0),
            ]
        );
    }

    #[test]
    fn removing_a_window_gives_its_space_to_the_sibling() {
        let mut d = Dwindle::default();
        for (id, near) in [(1, None), (2, Some(1)), (3, Some(2))] {
            d.insert(w(id), near.map(w), None, AREA, GAPS);
        }
        assert!(d.remove(w(2)));
        assert_eq!(
            frames(&d),
            [
                (1, Rect::new(5.0, 5.0, 490.0, 590.0)),
                (3, Rect::new(505.0, 5.0, 490.0, 590.0)),
            ]
        );
        assert!(!d.remove(w(2)));
        assert!(d.remove(w(1)));
        assert!(d.remove(w(3)));
        assert!(d.is_empty());
    }

    #[test]
    fn swapping_exchanges_frames() {
        let mut d = Dwindle::default();
        for (id, near) in [(1, None), (2, Some(1)), (3, Some(2))] {
            d.insert(w(id), near.map(w), None, AREA, GAPS);
        }
        let before = frames(&d);
        assert!(d.swap(w(1), w(3)));
        let after = frames(&d);
        assert_eq!(after[0], (3, before[0].1));
        assert_eq!(after[2], (1, before[2].1));
        assert!(!d.swap(w(1), w(9)));
    }

    #[test]
    fn resizing_moves_the_divider_right_or_down_whichever_side_the_window_is_on() {
        let mut d = Dwindle::default();
        d.insert(w(1), None, None, AREA, GAPS);
        d.insert(w(2), Some(w(1)), None, AREA, GAPS);
        // The divider halves 990 points, then moves 50 to the right: the window on
        // the left grows.
        assert!(d.resize(w(1), AREA, GAPS, 50.0, 50.0));
        assert_eq!(
            frames(&d),
            [
                (1, Rect::new(5.0, 5.0, 540.0, 590.0)),
                (2, Rect::new(555.0, 5.0, 440.0, 590.0)),
            ]
        );
        // So does the second window's: it shrinks, as in Hyprland.
        assert!(d.resize(w(2), AREA, GAPS, 50.0, 50.0));
        assert_eq!(frames(&d)[1].1, Rect::new(605.0, 5.0, 390.0, 590.0));
        assert!(d.resize(w(2), AREA, GAPS, -100.0, -100.0));
        assert_eq!(frames(&d)[1].1, Rect::new(505.0, 5.0, 490.0, 590.0));
    }

    #[test]
    fn resizing_moves_the_closest_split_of_each_orientation() {
        let mut d = Dwindle::default();
        for (id, near) in [(1, None), (2, Some(1)), (3, Some(2))] {
            d.insert(w(id), near.map(w), None, AREA, GAPS);
        }
        // 1 | 2 over 3: both dividers next to 2 move, right and down. 2 is on the
        // right of the first and on top in the second.
        assert!(d.resize(w(2), AREA, GAPS, 30.0, 30.0));
        assert_eq!(
            frames(&d),
            [
                (1, Rect::new(5.0, 5.0, 520.0, 590.0)),
                (2, Rect::new(535.0, 5.0, 460.0, 320.0)),
                (3, Rect::new(535.0, 335.0, 460.0, 260.0)),
            ]
        );
        // 1 spans the height: only its width changes.
        assert!(d.resize(w(1), AREA, GAPS, -60.0, -60.0));
        assert_eq!(
            frames(&d),
            [
                (1, Rect::new(5.0, 5.0, 460.0, 590.0)),
                (2, Rect::new(475.0, 5.0, 520.0, 320.0)),
                (3, Rect::new(475.0, 335.0, 520.0, 260.0)),
            ]
        );
        // Each axis moves by its own delta.
        assert!(d.resize(w(3), AREA, GAPS, 0.0, -40.0));
        assert_eq!(frames(&d)[1].1, Rect::new(475.0, 5.0, 520.0, 280.0));
        assert_eq!(frames(&d)[0].1, Rect::new(5.0, 5.0, 460.0, 590.0));
        assert!(!d.resize(w(1), AREA, GAPS, 0.0, 40.0), "no split on top");
    }

    #[test]
    fn resizing_stops_at_the_bounds_of_the_split_and_needs_a_neighbour() {
        let mut d = Dwindle::default();
        assert!(!d.resize(w(1), AREA, GAPS, 50.0, 50.0));
        d.insert(w(1), None, None, AREA, GAPS);
        assert!(
            !d.resize(w(1), AREA, GAPS, 50.0, 50.0),
            "alone, it spans the area"
        );
        d.insert(w(2), Some(w(1)), None, AREA, GAPS);
        assert!(!d.resize(w(9), AREA, GAPS, 50.0, 50.0), "not in the tree");
        assert!(d.resize(w(1), AREA, GAPS, 5000.0, 5000.0));
        // 95% of 990, less the gap.
        assert_eq!(frames(&d)[0].1, Rect::new(5.0, 5.0, 936.0, 590.0));
        assert!(!d.resize(w(1), AREA, GAPS, 50.0, 50.0));
        assert!(d.resize(w(1), AREA, GAPS, -5000.0, -5000.0));
        assert_eq!(frames(&d)[0].1, Rect::new(5.0, 5.0, 45.0, 590.0));
    }

    #[test]
    fn gaps_can_differ_per_side() {
        let gaps = Gaps {
            inner: Sides {
                top: 1.0,
                right: 2.0,
                bottom: 3.0,
                left: 4.0,
            },
            outer: Sides {
                top: 10.0,
                right: 20.0,
                bottom: 30.0,
                left: 40.0,
            },
        };
        let mut d = Dwindle::default();
        for (id, near) in [(1, None), (2, Some(1)), (3, Some(2))] {
            d.insert(w(id), near.map(w), None, AREA, gaps);
        }
        let mut out = Vec::new();
        d.layout(AREA, gaps, &mut out);
        // Inside the outer gap: 40 to 980 across, 10 to 570 down. The divider falls
        // at 510 across and 290 down; each side facing another window keeps the
        // inner gap of that side.
        assert_eq!(
            out.iter().map(|(_, r)| *r).collect::<Vec<_>>(),
            [
                Rect::new(40.0, 10.0, 468.0, 560.0),
                Rect::new(514.0, 10.0, 466.0, 277.0),
                Rect::new(514.0, 291.0, 466.0, 279.0),
            ]
        );
        assert_eq!(d.edge(w(1), AREA, gaps, Direction::Right), Some(508.0));
        assert_eq!(d.edge(w(2), AREA, gaps, Direction::Left), Some(514.0));
        assert_eq!(d.edge(w(2), AREA, gaps, Direction::Down), Some(287.0));
        assert_eq!(d.edge(w(3), AREA, gaps, Direction::Up), Some(291.0));
    }

    #[test]
    fn the_sides_a_split_makes_can_be_read_and_moved() {
        let mut d = Dwindle::default();
        for (id, near) in [(1, None), (2, Some(1)), (3, Some(2))] {
            d.insert(w(id), near.map(w), None, AREA, GAPS);
        }
        // 1 | 2 over 3. The outer sides have no split.
        assert_eq!(d.edge(w(1), AREA, GAPS, Direction::Right), Some(495.0));
        assert_eq!(d.edge(w(2), AREA, GAPS, Direction::Left), Some(505.0));
        assert_eq!(d.edge(w(2), AREA, GAPS, Direction::Down), Some(295.0));
        assert_eq!(d.edge(w(3), AREA, GAPS, Direction::Up), Some(305.0));
        for side in [Direction::Left, Direction::Up, Direction::Down] {
            assert_eq!(d.edge(w(1), AREA, GAPS, side), None, "{side:?}");
        }
        assert_eq!(d.edge(w(9), AREA, GAPS, Direction::Left), None);
        // The left side of 3 is the right side of 1: both move.
        assert!(d.set_edge(w(3), AREA, GAPS, Direction::Left, 605.0));
        assert!(d.set_edge(w(3), AREA, GAPS, Direction::Up, 405.0));
        assert_eq!(
            frames(&d),
            [
                (1, Rect::new(5.0, 5.0, 590.0, 590.0)),
                (2, Rect::new(605.0, 5.0, 390.0, 390.0)),
                (3, Rect::new(605.0, 405.0, 390.0, 190.0)),
            ]
        );
        assert!(
            !d.set_edge(w(3), AREA, GAPS, Direction::Up, 405.0),
            "already there"
        );
        assert!(!d.set_edge(w(1), AREA, GAPS, Direction::Left, 100.0));
        // Within the bounds of the split.
        assert!(d.set_edge(w(1), AREA, GAPS, Direction::Right, 0.0));
        assert_eq!(d.edge(w(1), AREA, GAPS, Direction::Right), Some(50.0));
    }

    #[test]
    fn neighbors_prefer_touching_windows_across_the_direction() {
        let left = (w(1), Rect::new(0.0, 0.0, 490.0, 600.0));
        let top = (w(2), Rect::new(500.0, 0.0, 500.0, 300.0));
        let bottom = (w(3), Rect::new(500.0, 310.0, 500.0, 290.0));
        let all = [left, top, bottom];
        // Both touch the left window; the one sharing more of its edge wins.
        assert_eq!(neighbor(left.1, Direction::Right, all), Some(w(2)));
        assert_eq!(neighbor(bottom.1, Direction::Left, all), Some(w(1)));
        assert_eq!(neighbor(top.1, Direction::Down, all), Some(w(3)));
        assert_eq!(neighbor(top.1, Direction::Up, all), None);
        assert_eq!(neighbor(left.1, Direction::Left, all), None);
        // A floating window off to the side is reached through its centre.
        let float = (w(4), Rect::new(1200.0, 700.0, 100.0, 100.0));
        assert_eq!(
            neighbor(bottom.1, Direction::Right, [left, top, bottom, float]),
            Some(w(4))
        );
    }
}
