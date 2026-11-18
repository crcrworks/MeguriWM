//! Virtual workspaces: [`COUNT`] numbered ones in all, each on one display, which
//! shows one of its own at a time ([`crate::tiling`]). The windows of the others are parked: moved into a corner of
//! their display with [`REVEAL`] points still on it, at their own size. A window
//! moved entirely off the screens is put back on one by the system, so a point stays
//! (as rift parks them, `hidden_window_placement.rs`). The point is the window's
//! own corner, which its rounded corner leaves transparent.
//!
//! The corner is the display's own, not that of its visible frame: a Dock at the side
//! would otherwise leave a strip as wide as itself on the screen, beside it. Where a
//! window parks and whether it is [`hidden`] are both measured on the bounds.
//!
//! Besides the numbered workspaces, there are special workspaces, as Hyprland's
//! scratchpads: any number of them, each by its name ([`Special`]). One at a time
//! can be open on a display, over the numbered workspace it shows.

use crate::event::Display;
use crate::geometry::{Rect, Size};
use std::sync::{Arc, Mutex, PoisonError};

/// Numbered workspaces, from 1, on all displays together.
pub const COUNT: u8 = 10;

/// A special workspace, by its name: Hyprland's `special:<name>` (`special` alone is
/// `special:special`). Names are interned for the life of the process, so that a
/// workspace stays `Copy` and a key binding carries one without allocating. Two
/// specials are equal when their names are; their order is the order their names
/// were first seen in, which only keeps maps in a stable order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Special(u32);

/// The names of the specials, by their index.
static NAMES: Mutex<Vec<Arc<str>>> = Mutex::new(Vec::new());

impl Special {
    /// The name of `special` alone.
    pub const DEFAULT: &str = "special";

    /// The special workspace named `name` (without `special:`).
    pub fn named(name: &str) -> Self {
        let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
        let i = match names.iter().position(|n| &**n == name) {
            Some(i) => i,
            None => {
                names.push(name.into());
                names.len() - 1
            }
        };
        Self(u32::try_from(i).expect("fewer than 2^32 special workspace names"))
    }

    /// Its name, without `special:`.
    pub fn name(self) -> Arc<str> {
        let names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
        names[self.0 as usize].clone()
    }
}

/// `special:<name>`, as Hyprland names it.
impl std::fmt::Display for Special {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "special:{}", self.name())
    }
}

impl std::fmt::Debug for Special {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}
/// A piece of text a key binding names a display by (a selector's name), interned as
/// [`Special`] names are, so that a command carrying one stays `Copy`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Label(u32);

static LABELS: Mutex<Vec<Arc<str>>> = Mutex::new(Vec::new());

impl Label {
    pub fn new(text: &str) -> Self {
        let mut labels = LABELS.lock().unwrap_or_else(PoisonError::into_inner);
        let i = match labels.iter().position(|n| &**n == text) {
            Some(i) => i,
            None => {
                labels.push(text.into());
                labels.len() - 1
            }
        };
        Self(u32::try_from(i).expect("fewer than 2^32 labels"))
    }

    pub fn text(self) -> Arc<str> {
        let labels = LABELS.lock().unwrap_or_else(PoisonError::into_inner);
        labels[self.0 as usize].clone()
    }
}

impl std::fmt::Display for Label {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text())
    }
}

impl std::fmt::Debug for Label {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", &*self.text())
    }
}

/// The display a window at `frame` is on: the one containing its centre, else the
/// one it overlaps most. A window on no display has none.
pub fn display_at(displays: &[Display], frame: Rect) -> Option<&Display> {
    let center = frame.center();
    displays
        .iter()
        .find(|d| d.bounds.contains(center))
        .or_else(|| {
            displays
                .iter()
                .map(|d| (d, d.bounds.intersection(&frame).area()))
                .filter(|(_, overlap)| *overlap > 0.0)
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(d, _)| d)
        })
}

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
    use crate::event::{DisplayId, Monitor, SpaceId};

    const SIZE: Size = Size {
        width: 200.0,
        height: 100.0,
    };
    const BOUNDS: Rect = Rect::new(0.0, 0.0, 1000.0, 800.0);

    fn display(bounds: Rect, visible: Rect) -> Display {
        Display {
            id: DisplayId(1),
            monitor: Monitor::named(&format!("{}", 1)),
            name: String::new(),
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
