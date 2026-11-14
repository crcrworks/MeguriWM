//! The dwindle layout: a binary tree of tiled windows. A new window splits the
//! window it is inserted next to; every split divides its rectangle along the longer
//! side, so the split direction follows the space a node has (Hyprland's dwindle with
//! `preserve_split = false`).

use crate::event::WindowId;
use crate::geometry::{Point, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gaps {
    /// Between neighbouring windows.
    pub inner: f64,
    /// Between the windows and the edges of the area.
    pub outer: f64,
}

impl Default for Gaps {
    fn default() -> Self {
        Self {
            inner: 8.0,
            outer: 8.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Leaf(WindowId),
    Split {
        /// Share of the first child, of the space left after the gap.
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

    /// Replaces the leaf of `near` with a split of it and `id`.
    fn split(&mut self, near: WindowId, id: WindowId) -> bool {
        match self {
            Node::Leaf(w) if *w == near => {
                let old = Node::Leaf(*w);
                *self = Node::Split {
                    ratio: 0.5,
                    children: Box::new([old, Node::Leaf(id)]),
                };
                true
            }
            Node::Leaf(_) => false,
            Node::Split { children, .. } => children.iter_mut().any(|c| c.split(near, id)),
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

    fn layout(&self, r: Rect, inner: f64, out: &mut Vec<(WindowId, Rect)>) {
        match self {
            Node::Leaf(w) => out.push((*w, r)),
            Node::Split { ratio, children } => {
                let (a, b) = if r.size.width >= r.size.height {
                    let first = ((r.size.width - inner) * ratio).round().max(0.0);
                    (
                        Rect::new(r.origin.x, r.origin.y, first, r.size.height),
                        Rect::new(
                            r.origin.x + first + inner,
                            r.origin.y,
                            (r.size.width - first - inner).max(0.0),
                            r.size.height,
                        ),
                    )
                } else {
                    let first = ((r.size.height - inner) * ratio).round().max(0.0);
                    (
                        Rect::new(r.origin.x, r.origin.y, r.size.width, first),
                        Rect::new(
                            r.origin.x,
                            r.origin.y + first + inner,
                            r.size.width,
                            (r.size.height - first - inner).max(0.0),
                        ),
                    )
                };
                children[0].layout(a, inner, out);
                children[1].layout(b, inner, out);
            }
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

    /// The windows in layout order (first child before second).
    pub fn windows(&self) -> Vec<WindowId> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            root.leaves(&mut out);
        }
        out
    }

    /// Adds `id` by splitting the leaf of `near`, or of the last window when `near`
    /// is not in the tree. The new window takes the second half (right or bottom).
    pub fn insert(&mut self, id: WindowId, near: Option<WindowId>) {
        if self.contains(id) {
            return;
        }
        let Some(root) = &mut self.root else {
            self.root = Some(Node::Leaf(id));
            return;
        };
        let near = near
            .filter(|&n| root.contains(n))
            .unwrap_or_else(|| root.last_leaf());
        root.split(near, id);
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

    /// Appends the frame of every window, filling `area` minus the gaps.
    pub fn layout(&self, area: Rect, gaps: Gaps, out: &mut Vec<(WindowId, Rect)>) {
        let Some(root) = &self.root else {
            return;
        };
        let inset = Rect::new(
            area.origin.x + gaps.outer,
            area.origin.y + gaps.outer,
            (area.size.width - 2.0 * gaps.outer).max(0.0),
            (area.size.height - 2.0 * gaps.outer).max(0.0),
        );
        root.layout(inset, gaps.inner, out);
    }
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
    const GAPS: Gaps = Gaps {
        inner: 10.0,
        outer: 5.0,
    };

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
        d.insert(w(1), None);
        assert_eq!(frames(&d), [(1, Rect::new(5.0, 5.0, 990.0, 590.0))]);
    }

    #[test]
    fn splits_follow_the_longer_side_and_the_new_window_takes_the_second_half() {
        let mut d = Dwindle::default();
        d.insert(w(1), None);
        d.insert(w(2), Some(w(1)));
        assert_eq!(
            frames(&d),
            [
                (1, Rect::new(5.0, 5.0, 490.0, 590.0)),
                (2, Rect::new(505.0, 5.0, 490.0, 590.0)),
            ]
        );
        // The right half is taller than wide, so it splits top and bottom.
        d.insert(w(3), Some(w(2)));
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
        d.insert(w(1), None);
        d.insert(w(2), None);
        d.insert(w(3), Some(w(99)));
        assert_eq!(d.windows(), [w(1), w(2), w(3)]);
        assert_eq!(frames(&d)[2].1, Rect::new(505.0, 305.0, 490.0, 290.0));
        d.insert(w(2), None);
        assert_eq!(d.windows().len(), 3, "inserting twice is a no-op");
    }

    #[test]
    fn removing_a_window_gives_its_space_to_the_sibling() {
        let mut d = Dwindle::default();
        for (id, near) in [(1, None), (2, Some(1)), (3, Some(2))] {
            d.insert(w(id), near.map(w));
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
            d.insert(w(id), near.map(w));
        }
        let before = frames(&d);
        assert!(d.swap(w(1), w(3)));
        let after = frames(&d);
        assert_eq!(after[0], (3, before[0].1));
        assert_eq!(after[2], (1, before[2].1));
        assert!(!d.swap(w(1), w(9)));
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
