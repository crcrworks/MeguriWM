use crate::{
    event::WindowId,
    geometry::{Point, Rect},
};

/// Ordered back to front.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    Tile,
    Floating,
    SpecialTile,
    SpecialFloating,
    Pinned,
}

impl Layer {
    /// The sublevel of the dim of a special workspace open (`decoration.dim_special`), its own,
    /// between the floating windows' and the special workspace's tiles'. A window ordered
    /// against one of a lower sublevel goes to the back of its own sublevel: macOS does so with
    /// the window it brings to the front (above the window in front before, a tile), and a dim
    /// sharing the special tiles' sublevel then stayed in front of the special workspace.
    pub const SPECIAL_DIM_SUBLEVEL: i32 = 1;

    /// Windows of a level are ordered by sublevel first, so a raise (a click, a focus) brings a
    /// tile only to the front of the tiles. Tiles go below the default 0, as yabai's do, so
    /// floating windows and apps out of scope stay in front of them.
    pub const fn sublevel(self) -> i32 {
        match self {
            Layer::Tile => -20,
            Layer::Floating => 0,
            Layer::SpecialTile => 2,
            Layer::SpecialFloating => 3,
            Layer::Pinned => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stacked {
    pub id: WindowId,
    pub frame: Rect,
    pub layer: Layer,
    pub level: i32,
}

/// Without sublevels, macOS brings a clicked or activated window forward: these are the ones
/// to raise again, in order (within a layer kept, higher layers last). `order` is front to
/// back, and only windows of the same level are compared. A window behind an overlapping one
/// of a lower layer is raised; so is one in front of one raised that overlaps it, of the same
/// layer or higher. The others stay: raising brings a window in front of other apps' too.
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

/// Where WindowServer found `under` in front: until [`floats_to_raise`]'s windows are raised,
/// a raised tile (or a floating window, before a pinned one) can be in front of the one
/// Hyprland would show. `None` when several of the highest such layer hold it: their order
/// is not known here.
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
    fn the_special_dim_has_a_sublevel_of_its_own_between_the_numbered_and_special_layers() {
        let layers = [
            Layer::Tile,
            Layer::Floating,
            Layer::SpecialTile,
            Layer::SpecialFloating,
            Layer::Pinned,
        ];
        assert!(layers.windows(2).all(|p| p[0].sublevel() < p[1].sublevel()));
        assert!(Layer::Floating.sublevel() < Layer::SPECIAL_DIM_SUBLEVEL);
        assert!(Layer::SPECIAL_DIM_SUBLEVEL < Layer::SpecialTile.sublevel());
        assert!(
            layers
                .iter()
                .all(|l| l.sublevel() != Layer::SPECIAL_DIM_SUBLEVEL),
            "no window shares it, so no order among windows takes one behind the dim"
        );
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
        let order = [w(2, 50.0, true), w(1, 0.0, false)];
        assert!(floats_to_raise(&order).is_empty());
        assert!(floats_to_raise(&[]).is_empty());
    }

    #[test]
    fn floating_windows_keep_their_order_among_themselves() {
        let order = [
            w(5, 120.0, true),
            w(1, 0.0, false),
            w(2, 30.0, true),
            w(3, 60.0, true),
        ];
        assert_eq!(floats_to_raise(&order), ids(&[3, 2, 5]));
        let order = [w(5, 400.0, true), w(1, 0.0, false), w(2, 30.0, true)];
        assert_eq!(floats_to_raise(&order), ids(&[2]));
    }

    #[test]
    fn pinned_windows_stay_in_front_of_floating_ones() {
        let order = [
            at(2, 50.0, Layer::Floating),
            at(1, 0.0, Layer::Pinned),
            at(3, 0.0, Layer::Tile),
        ];
        assert_eq!(floats_to_raise(&order), ids(&[1]));
        let order = [
            at(3, 0.0, Layer::Tile),
            at(1, 30.0, Layer::Pinned),
            at(2, 60.0, Layer::Floating),
        ];
        assert_eq!(floats_to_raise(&order), ids(&[2, 1]));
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
        let order = [
            at(1, 0.0, Layer::Pinned),
            at(2, 50.0, Layer::Floating),
            at(3, 0.0, Layer::Tile),
        ];
        assert!(floats_to_raise(&order).is_empty());
    }

    #[test]
    fn a_pinned_window_in_front_of_one_raised_goes_along() {
        let order = [
            at(1, 30.0, Layer::Pinned),
            at(3, 0.0, Layer::Tile),
            at(2, 60.0, Layer::Floating),
        ];
        assert_eq!(floats_to_raise(&order), ids(&[2, 1]));
    }

    #[test]
    fn the_window_in_front_at_a_point_is_the_one_of_the_highest_layer() {
        let p = Point { x: 60.0, y: 50.0 };
        let tile = at(1, 0.0, Layer::Tile);
        let float = at(2, 50.0, Layer::Floating);
        let pinned = at(3, 40.0, Layer::Pinned);
        assert_eq!(in_front_at(p, tile, [float]), Some(WindowId(2)));
        assert_eq!(in_front_at(p, tile, [float, pinned]), Some(WindowId(3)));
        assert_eq!(in_front_at(p, float, [tile, pinned]), Some(WindowId(3)));
        assert_eq!(in_front_at(p, float, [tile, float]), Some(WindowId(2)));
        let elsewhere = at(4, 500.0, Layer::Floating);
        assert_eq!(in_front_at(p, tile, [elsewhere]), Some(WindowId(1)));
        let above = Stacked { level: 3, ..float };
        assert_eq!(in_front_at(p, tile, [above]), Some(WindowId(1)));
        let other = at(5, 55.0, Layer::Floating);
        assert_eq!(in_front_at(p, tile, [float, other]), None);
        assert_eq!(
            in_front_at(p, tile, [float, other, pinned]),
            Some(WindowId(3))
        );
    }

    #[test]
    fn windows_of_another_level_are_left_alone() {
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
        assert_eq!(floats_to_raise(&order), ids(&[5, 2, 3, 4]));
        let order = [at(5, 0.0, Layer::Floating), at(2, 50.0, Layer::SpecialTile)];
        assert_eq!(floats_to_raise(&order), ids(&[2]));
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
