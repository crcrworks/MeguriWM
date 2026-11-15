//! Floating windows stay in front of tiles, as in Hyprland, where they always are.
//! macOS brings a window forward when it is clicked or its app is activated, so a
//! tile can come in front of a floating window; [`floats_to_raise`] finds the
//! floating windows to bring forward again.

use crate::{event::WindowId, geometry::Rect};

/// A window in scope on screen, as stacking sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stacked {
    pub id: WindowId,
    pub frame: Rect,
    pub floating: bool,
}

/// The floating windows to bring to the front, back to front (raising them in that
/// order keeps the order among them). `order` is every window in scope on screen,
/// front to back. A floating window behind a tile that overlaps it is raised; so is
/// a floating window in front of one raised that overlaps it, which would otherwise
/// go behind it. The others stay where they are: raising brings a window in front
/// of other apps' windows too.
pub fn floats_to_raise(order: &[Stacked]) -> Vec<WindowId> {
    let mut raise = vec![false; order.len()];
    for (i, w) in order.iter().enumerate() {
        raise[i] = w.floating
            && order[..i]
                .iter()
                .any(|t| !t.floating && t.frame.intersects(&w.frame));
    }
    // A floating window in front of one raised may need raising in turn.
    loop {
        let mut more = false;
        for i in 0..order.len() {
            if raise[i] || !order[i].floating {
                continue;
            }
            if (i + 1..order.len()).any(|j| raise[j] && order[j].frame.intersects(&order[i].frame))
            {
                raise[i] = true;
                more = true;
            }
        }
        if !more {
            break;
        }
    }
    order
        .iter()
        .zip(&raise)
        .rev()
        .filter(|&(_, &r)| r)
        .map(|(w, _)| w.id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(id: u32, x: f64, floating: bool) -> Stacked {
        Stacked {
            id: WindowId(id),
            frame: Rect::new(x, 0.0, 100.0, 100.0),
            floating,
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
}
