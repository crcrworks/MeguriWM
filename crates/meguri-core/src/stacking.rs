//! Floating windows stay in front of tiles, the windows of a special workspace open
//! in front of those of the numbered one under it, and pinned windows in front of
//! all of them, as in Hyprland, where they always are (it draws a special workspace
//! over the numbered one, and pinned windows last). Each layer has a sublevel of its
//! own in WindowServer ([`Layer::sublevel`]), which keeps a window in front of those
//! of the layers below whatever raises them. Without the sublevels (a bridge that
//! cannot set them), macOS brings a window forward when it is clicked or its app is
//! activated, so a tile can come in front of a floating window (or a floating window
//! in front of a pinned one); [`floats_to_raise`] finds the windows to bring forward
//! again.
//!
//! Only windows of the same window level are compared: one of a higher level (an
//! app's "always on top") stays in front of every window of a lower one, and raising
//! cannot bring one in front of it.

use crate::{
    event::WindowId,
    geometry::{Point, Rect},
};

/// Where a window belongs in front to back order, back first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    Tile,
    Floating,
    /// A tile of a special workspace.
    SpecialTile,
    /// A floating window of a special workspace.
    SpecialFloating,
    Pinned,
}

impl Layer {
    /// The WindowServer sublevel of the windows of this layer. Windows of a level are
    /// ordered by sublevel first, so a raise (a click, a focus) brings a tile only to
    /// the front of the tiles. Tiles go below the default 0, as yabai puts its tiles
    /// (at `kCGBackstopMenuLevelKey`'s level, -20): floating windows keep 0, as the
    /// windows of apps out of scope do, which so stay in front of the tiles. A
    /// special workspace's windows open above those (as Hyprland draws it over
    /// everything), and pinned windows go above them all.
    pub const fn sublevel(self) -> i32 {
        match self {
            Layer::Tile => -20,
            Layer::Floating => 0,
            Layer::SpecialTile => 1,
            Layer::SpecialFloating => 2,
            Layer::Pinned => 3,
        }
    }
}

/// A window in scope on screen, as stacking sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stacked {
    pub id: WindowId,
    pub frame: Rect,
    pub layer: Layer,
    /// Its window level in WindowServer (0 for normal windows).
    pub level: i32,
}

/// The windows to bring to the front, in the order to raise them (raising them in
/// that order keeps the order among those of a layer, and puts the higher layers
/// last). `order` is every window in scope on screen, front to back. A window behind
/// a window of the same level and a lower layer that overlaps it is raised; so is
/// one of the same level in
/// front of one raised that overlaps it, if it is of the same layer or a higher one,
/// since it would otherwise go behind it. The others stay where they are: raising
/// brings a window in front of other apps' windows too.
pub fn floats_to_raise(order: &[Stacked]) -> Vec<WindowId> {
    let mut raise = vec![false; order.len()];
    for (i, w) in order.iter().enumerate() {
        raise[i] = order[..i]
            .iter()
            .any(|t| t.level == w.level && t.layer < w.layer && t.frame.intersects(&w.frame));
    }
    // A window in front of one raised may need raising in turn.
    loop {
        let mut more = false;
        for i in 0..order.len() {
            if raise[i] || order[i].layer == Layer::Tile {
                continue;
            }
            if (i + 1..order.len()).any(|j| {
                raise[j]
                    && order[j].level == order[i].level
                    && order[j].layer <= order[i].layer
                    && order[j].frame.intersects(&order[i].frame)
            }) {
                raise[i] = true;
                more = true;
            }
        }
        if !more {
            break;
        }
    }
    let mut out: Vec<(Layer, WindowId)> = order
        .iter()
        .zip(&raise)
        .rev()
        .filter(|&(_, &r)| r)
        .map(|(w, _)| (w.layer, w.id))
        .collect();
    // Stable: back to front within a layer.
    out.sort_by_key(|&(layer, _)| layer);
    out.into_iter().map(|(_, id)| id).collect()
}

/// The window in front at `at` as Hyprland has them, where WindowServer found
/// `under` in front. `windows` are other windows in scope on screen. One of a higher
/// layer and the same level whose frame holds the point is in front of `under` once
/// [`floats_to_raise`]'s windows are raised: until then a tile raised by a click or
/// a focus (or a floating window, before a pinned one) is in front. `None` when
/// several of the
/// highest such layer hold it: their order among themselves is not known here, and
/// WindowServer finds the right one once they are raised.
pub fn in_front_at(
    at: Point,
    under: Stacked,
    windows: impl IntoIterator<Item = Stacked>,
) -> Option<WindowId> {
    let mut front = under;
    let mut tied = false;
    for w in windows {
        if w.level != under.level || w.layer <= under.layer || !w.frame.contains(at) {
            continue;
        }
        if w.layer > front.layer {
            front = w;
            tied = false;
        } else if w.layer == front.layer && w.id != front.id {
            tied = true;
        }
    }
    (!tied).then_some(front.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(id: u32, x: f64, floating: bool) -> Stacked {
        at(
            id,
            x,
            if floating {
                Layer::Floating
            } else {
                Layer::Tile
            },
        )
    }

    fn at(id: u32, x: f64, layer: Layer) -> Stacked {
        Stacked {
            id: WindowId(id),
            frame: Rect::new(x, 0.0, 100.0, 100.0),
            layer,
            level: 0,
        }
    }

    fn ids(v: &[u32]) -> Vec<WindowId> {
        v.iter().copied().map(WindowId).collect()
    }

    #[test]
    fn floating_windows_behind_a_tile_that_overlaps_them_are_raised() {
        // Front to back: tile 1, floating 2 under it, floating 3 elsewhere, tile 4.
        let order = [
            w(1, 0.0, false),
            w(2, 50.0, true),
            w(3, 500.0, true),
            w(4, 500.0, false),
        ];
        assert_eq!(floats_to_raise(&order), ids(&[2]));
        // In front of every tile, nothing moves.
        let order = [w(2, 50.0, true), w(1, 0.0, false)];
        assert!(floats_to_raise(&order).is_empty());
        assert!(floats_to_raise(&[]).is_empty());
    }

    #[test]
    fn floating_windows_keep_their_order_among_themselves() {
        // Floating 2 is in front of floating 3, both behind tile 1; floating 5 is in
        // front of all and overlaps 3 only, which is raised, so it is raised too.
        let order = [
            w(5, 120.0, true),
            w(1, 0.0, false),
            w(2, 30.0, true),
            w(3, 60.0, true),
        ];
        assert_eq!(floats_to_raise(&order), ids(&[3, 2, 5]));
        // One that overlaps none raised stays.
        let order = [w(5, 400.0, true), w(1, 0.0, false), w(2, 30.0, true)];
        assert_eq!(floats_to_raise(&order), ids(&[2]));
    }

    #[test]
    fn pinned_windows_stay_in_front_of_floating_ones() {
        // Floating 2 came in front of pinned 1; tile 3 is behind both.
        let order = [
            at(2, 50.0, Layer::Floating),
            at(1, 0.0, Layer::Pinned),
            at(3, 0.0, Layer::Tile),
        ];
        assert_eq!(floats_to_raise(&order), ids(&[1]));
        // A tile in front of both: the floating one is raised first, then the pinned
        // one, so it ends in front.
        let order = [
            at(3, 0.0, Layer::Tile),
            at(1, 30.0, Layer::Pinned),
            at(2, 60.0, Layer::Floating),
        ];
        assert_eq!(floats_to_raise(&order), ids(&[2, 1]));
        // A floating window in front of a pinned one raised stays where it is: it
        // need not come in front of it, overlapping or not.
        let order = [
            at(2, 400.0, Layer::Floating),
            at(3, 0.0, Layer::Tile),
            at(1, 30.0, Layer::Pinned),
        ];
        assert_eq!(floats_to_raise(&order), ids(&[1]));
        let order = [
            at(2, 50.0, Layer::Floating),
            at(3, 0.0, Layer::Tile),
            at(1, 30.0, Layer::Pinned),
        ];
        assert_eq!(floats_to_raise(&order), ids(&[1]));
        // In order, nothing moves.
        let order = [
            at(1, 0.0, Layer::Pinned),
            at(2, 50.0, Layer::Floating),
            at(3, 0.0, Layer::Tile),
        ];
        assert!(floats_to_raise(&order).is_empty());
    }

    #[test]
    fn a_pinned_window_in_front_of_one_raised_goes_along() {
        // Pinned 1 is in front of tile 3, which is in front of floating 2; 1 overlaps
        // 2, which is raised, so 1 is raised after it.
        let order = [
            at(1, 30.0, Layer::Pinned),
            at(3, 0.0, Layer::Tile),
            at(2, 60.0, Layer::Floating),
        ];
        assert_eq!(floats_to_raise(&order), ids(&[2, 1]));
    }

    /// A tile macOS brought in front of a floating window is not what the pointer is
    /// over there, nor a floating window in front of a pinned one: the window raised
    /// back in front is.
    #[test]
    fn the_window_in_front_at_a_point_is_the_one_of_the_highest_layer() {
        let p = Point { x: 60.0, y: 50.0 };
        let tile = at(1, 0.0, Layer::Tile);
        let float = at(2, 50.0, Layer::Floating);
        let pinned = at(3, 40.0, Layer::Pinned);
        assert_eq!(in_front_at(p, tile, [float]), Some(WindowId(2)));
        assert_eq!(in_front_at(p, tile, [float, pinned]), Some(WindowId(3)));
        assert_eq!(in_front_at(p, float, [tile, pinned]), Some(WindowId(3)));
        // Under is itself among them; nothing above it holds the point.
        assert_eq!(in_front_at(p, float, [tile, float]), Some(WindowId(2)));
        let elsewhere = at(4, 500.0, Layer::Floating);
        assert_eq!(in_front_at(p, tile, [elsewhere]), Some(WindowId(1)));
        // One always on top, if it held the point, would be under it already.
        let above = Stacked { level: 3, ..float };
        assert_eq!(in_front_at(p, tile, [above]), Some(WindowId(1)));
        // Two floating windows hold it: which is in front is not known.
        let other = at(5, 55.0, Layer::Floating);
        assert_eq!(in_front_at(p, tile, [float, other]), None);
        assert_eq!(
            in_front_at(p, tile, [float, other, pinned]),
            Some(WindowId(3))
        );
    }

    #[test]
    fn windows_of_another_level_are_left_alone() {
        // A floating window always on top (level 3) in front of pinned 1: raising 1
        // could not bring it in front, so it is not raised.
        let order = [
            Stacked {
                level: 3,
                ..at(2, 50.0, Layer::Floating)
            },
            at(1, 0.0, Layer::Pinned),
        ];
        assert!(floats_to_raise(&order).is_empty());
        let order = [
            at(3, 0.0, Layer::Tile),
            Stacked {
                level: 3,
                ..at(2, 50.0, Layer::Floating)
            },
        ];
        assert!(floats_to_raise(&order).is_empty());
    }

    #[test]
    fn a_special_workspace_stays_in_front_of_the_one_under_it() {
        // Front to back: a tile under it (clicked), special tile 2 and floating 3 of
        // it, pinned 4, floating 5 under it.
        let order = [
            at(1, 0.0, Layer::Tile),
            at(2, 0.0, Layer::SpecialTile),
            at(3, 50.0, Layer::SpecialFloating),
            at(4, 60.0, Layer::Pinned),
            at(5, 70.0, Layer::Floating),
        ];
        // 2 is behind 1, and so is 5; 3 and 4 would go behind 2 as it is raised.
        // The special workspace is raised over 5.
        assert_eq!(floats_to_raise(&order), ids(&[5, 2, 3, 4]));
        // A floating window under it in front of its tile: the tile is raised.
        let order = [at(5, 0.0, Layer::Floating), at(2, 50.0, Layer::SpecialTile)];
        assert_eq!(floats_to_raise(&order), ids(&[2]));
        // In order, nothing moves.
        let order = [
            at(4, 0.0, Layer::Pinned),
            at(3, 0.0, Layer::SpecialFloating),
            at(2, 0.0, Layer::SpecialTile),
            at(5, 0.0, Layer::Floating),
            at(1, 0.0, Layer::Tile),
        ];
        assert!(floats_to_raise(&order).is_empty());
    }
}
