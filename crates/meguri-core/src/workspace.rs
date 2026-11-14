//! Virtual workspaces: every Space has [`COUNT`] of them and shows one at a time
//! ([`crate::tiling`]). The windows of the others are parked: moved into a corner of
//! their display with [`REVEAL`] points still on it, at their own size. A window
//! moved entirely off the screens is put back on one by the system, so a point stays
//! (as rift parks them, `hidden_window_placement.rs`). The point is the window's
//! own corner, which its rounded corner leaves transparent.
//!
//! The corner is the display's own, not that of its visible frame: a Dock at the side
//! would otherwise leave a strip as wide as itself on the screen, beside it. Where a
//! window parks and whether it is [`hidden`] are both measured on the bounds.

use crate::event::Display;
use crate::geometry::{Rect, Size};

/// Workspaces per Space, numbered from 1.
pub const COUNT: u8 = 10;
/// Points of a parked window left on its display, across and down.
pub const REVEAL: f64 = 1.0;
/// A window showing at most this many points across or down on every display is
/// hidden (rift's `VISIBLE_THRESHOLD_PX`).
const HIDDEN_WITHIN: f64 = 3.0;

/// Where a window of `size` is parked on `display`: its top-left point in the
/// bottom-right corner of the display. When that reaches onto other displays
/// (`others`, their bounds), the place that reaches onto them least: the bottom-left
/// corner (its top-right point left on), then beside the display on the right and on
/// the left, at the top of its visible frame (below the menu bar), where a column of
/// [`REVEAL`] stays on.
pub fn park(display: &Display, size: Size, others: &[Rect]) -> Rect {
    let bounds = display.bounds;
    let right = bounds.max_x() - REVEAL;
    let left = bounds.origin.x - size.width + REVEAL;
    let bottom = bounds.max_y() - REVEAL;
    let top = display.visible.origin.y;
    let mut best = Rect::new(right, bottom, size.width, size.height);
    let overlap = |r: &Rect| others.iter().map(|o| o.intersection(r).area()).sum::<f64>();
    let mut least = overlap(&best);
    for (x, y) in [(left, bottom), (right, top), (left, top)] {
        if least <= 0.0 {
            break;
        }
        let r = Rect::new(x, y, size.width, size.height);
        let o = overlap(&r);
        if o < least {
            best = r;
            least = o;
        }
    }
    best
}

/// Whether `frame` shows no more than a sliver on any display, as a parked window
/// does. Never with no display known.
pub fn hidden(frame: Rect, displays: &[Display]) -> bool {
    !displays.is_empty()
        && displays.iter().all(|d| {
            let on = d.bounds.intersection(&frame);
            on.size.width <= HIDDEN_WITHIN || on.size.height <= HIDDEN_WITHIN
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{DisplayId, SpaceId};

    const SIZE: Size = Size {
        width: 200.0,
        height: 100.0,
    };
    const BOUNDS: Rect = Rect::new(0.0, 0.0, 1000.0, 800.0);

    fn display(bounds: Rect, visible: Rect) -> Display {
        Display {
            id: DisplayId(1),
            bounds,
            visible,
            current_space: Some(SpaceId(1)),
            scale: 1.0,
        }
    }

    /// A display with a menu bar of 30 points and a Dock of 70 at the bottom.
    fn screen() -> Display {
        display(BOUNDS, Rect::new(0.0, 30.0, 1000.0, 700.0))
    }

    #[test]
    fn a_window_parks_with_its_top_left_point_in_the_bottom_right_corner() {
        assert_eq!(
            park(&screen(), SIZE, &[]),
            Rect::new(999.0, 799.0, 200.0, 100.0)
        );
    }

    #[test]
    fn a_display_on_the_right_sends_it_to_the_bottom_left_corner() {
        let right = Rect::new(1000.0, 0.0, 1000.0, 800.0);
        assert_eq!(
            park(&screen(), SIZE, &[right]),
            Rect::new(-199.0, 799.0, 200.0, 100.0)
        );
    }

    #[test]
    fn a_display_below_sends_it_beside_the_top() {
        // Both bottom corners reach down to 899, onto the display below.
        let below = Rect::new(0.0, 800.0, 1000.0, 800.0);
        assert_eq!(
            park(&screen(), SIZE, &[below]),
            Rect::new(999.0, 30.0, 200.0, 100.0)
        );
    }

    #[test]
    fn a_dock_at_the_side_leaves_no_more_than_a_point_on_the_screen() {
        // The Dock takes 70 points on the right: the visible frame ends at 930.
        let docked = display(BOUNDS, Rect::new(0.0, 25.0, 930.0, 775.0));
        let below = Rect::new(0.0, 800.0, 1000.0, 800.0);
        let corner = park(&docked, SIZE, &[]);
        let beside = park(&docked, SIZE, &[below]);
        assert_eq!(corner, Rect::new(999.0, 799.0, 200.0, 100.0));
        assert_eq!(beside, Rect::new(999.0, 25.0, 200.0, 100.0));
        for parked in [corner, beside] {
            assert_eq!(BOUNDS.intersection(&parked).size.width, REVEAL);
        }
        // Still hidden once its app lifts its title bar onto the screen.
        let lifted = Rect::new(999.0, 699.0, 200.0, 100.0);
        assert!(hidden(lifted, std::slice::from_ref(&docked)));
    }

    #[test]
    fn parked_windows_are_hidden_and_others_are_not() {
        let screen = [screen()];
        for corner in [
            park(&screen[0], SIZE, &[]),
            Rect::new(-199.0, 799.0, 200.0, 100.0),
            Rect::new(999.0, 30.0, 200.0, 100.0),
        ] {
            assert!(hidden(corner, &screen), "{corner}");
        }
        assert!(!hidden(Rect::new(900.0, 100.0, 200.0, 100.0), &screen));
        assert!(hidden(Rect::new(5000.0, 100.0, 200.0, 100.0), &screen));
        assert!(!hidden(Rect::new(5000.0, 100.0, 200.0, 100.0), &[]));
        // Hidden on one display but on another.
        let two = [
            screen[0].clone(),
            display(
                Rect::new(1000.0, 0.0, 1000.0, 800.0),
                Rect::new(1000.0, 0.0, 1000.0, 800.0),
            ),
        ];
        assert!(!hidden(Rect::new(999.0, 600.0, 200.0, 100.0), &two));
    }
}
