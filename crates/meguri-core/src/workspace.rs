use crate::event::Display;
use crate::geometry::{Rect, Size};
use std::sync::{Arc, Mutex, PoisonError};

/// Numbered workspaces, from 1, on all displays together.
pub const COUNT: u8 = 10;

/// Hyprland's `special:<name>` (`special` alone is `special:special`). Names are
/// interned for the life of the process, so that a workspace stays `Copy` and a key
/// binding carries one without allocating; their first-seen order only keeps maps
/// stable.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Special(u32);

static NAMES: Mutex<Vec<Arc<str>>> = Mutex::new(Vec::new());

impl Special {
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

    pub fn name(self) -> Arc<str> {
        let names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
        names[self.0 as usize].clone()
    }
}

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

/// A window moved entirely off the screens is put back by the system, so this much of its
/// own corner (transparent under its rounding) stays on, as rift parks them.
pub const REVEAL: f64 = 1.0;
/// A window showing at most this many points across or down on every display is
/// hidden (rift's `VISIBLE_THRESHOLD_PX`).
pub const HIDDEN_WITHIN: f64 = 3.0;

/// In the bottom-right corner of the display's bounds, not its visible frame (a Dock at the
/// side would leave a strip on screen). Where that reaches onto `others`, the place reaching
/// least onto them: bottom-left, then beside the display right and left, below the menu bar.
///
/// In a bottom corner it is `lift` points higher: as much as its app lifted it there
/// before ([`lift`]). Lifted after the move, the window would show that much higher
/// for a frame while it slides out, as WindowServer shifts its transform along.
pub fn park(display: &Display, size: Size, others: &[Rect], lift: f64) -> Rect {
    let bounds = display.bounds;
    let right = bounds.max_x() - REVEAL;
    let left = bounds.origin.x - size.width + REVEAL;
    let bottom = bounds.max_y() - REVEAL - lift;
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

/// How much higher than a bottom corner of `display` the parked `frame` is: apps lift a
/// window parked there until its title bar is on the screen (AppKit's, 31 points for the
/// fixture's), keeping it a point across. `None` for one elsewhere.
pub fn lift(display: &Display, frame: Rect) -> Option<f64> {
    let bounds = display.bounds;
    let size = frame.size;
    let right = bounds.max_x() - REVEAL;
    let left = bounds.origin.x - size.width + REVEAL;
    let in_column = [right, left]
        .iter()
        .any(|x| (frame.origin.x - x).abs() <= HIDDEN_WITHIN);
    let lift = bounds.max_y() - REVEAL - frame.origin.y;
    // Beside the display below the menu bar is not a bottom corner.
    let low = frame.origin.y > display.visible.origin.y;
    (in_column && low && lift > 0.0 && lift < size.height).then_some(lift)
}

/// Never with no display known.
pub fn hidden(frame: Rect, displays: &[Display]) -> bool {
    !displays.is_empty()
        && displays.iter().all(|d| {
            let on = d.bounds.intersection(&frame);
            on.size.width <= HIDDEN_WITHIN || on.size.height <= HIDDEN_WITHIN
        })
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Workspace {
    Number(u8),
    Special(Special),
}

impl Workspace {
    pub const fn numbered(number: u8) -> Self {
        Self::Number(number)
    }

    pub const fn special(special: Special) -> Self {
        Self::Special(special)
    }

    pub fn number(self) -> Option<u8> {
        match self {
            Self::Number(n) => Some(n),
            Self::Special(_) => None,
        }
    }

    pub fn as_special(self) -> Option<Special> {
        match self {
            Self::Number(_) => None,
            Self::Special(s) => Some(s),
        }
    }
}

impl std::fmt::Display for Workspace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Number(n) => write!(f, "{n}"),
            Self::Special(s) => write!(f, "{s}"),
        }
    }
}

impl std::fmt::Debug for Workspace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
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
            fullscreen_space: false,
        }
    }

    /// A display with a menu bar of 30 points and a Dock of 70 at the bottom.
    fn screen() -> Display {
        display(BOUNDS, Rect::new(0.0, 30.0, 1000.0, 700.0))
    }

    #[test]
    fn a_window_parks_with_its_top_left_point_in_the_bottom_right_corner() {
        assert_eq!(
            park(&screen(), SIZE, &[], 0.0),
            Rect::new(999.0, 799.0, 200.0, 100.0)
        );
    }

    #[test]
    fn a_display_on_the_right_sends_it_to_the_bottom_left_corner() {
        let right = Rect::new(1000.0, 0.0, 1000.0, 800.0);
        assert_eq!(
            park(&screen(), SIZE, &[right], 0.0),
            Rect::new(-199.0, 799.0, 200.0, 100.0)
        );
    }

    #[test]
    fn a_display_below_sends_it_beside_the_top() {
        // Both bottom corners reach down to 899, onto the display below.
        let below = Rect::new(0.0, 800.0, 1000.0, 800.0);
        assert_eq!(
            park(&screen(), SIZE, &[below], 0.0),
            Rect::new(999.0, 30.0, 200.0, 100.0)
        );
    }

    #[test]
    fn a_dock_at_the_side_leaves_no_more_than_a_point_on_the_screen() {
        // The Dock takes 70 points on the right: the visible frame ends at 930.
        let docked = display(BOUNDS, Rect::new(0.0, 25.0, 930.0, 775.0));
        let below = Rect::new(0.0, 800.0, 1000.0, 800.0);
        let corner = park(&docked, SIZE, &[], 0.0);
        let beside = park(&docked, SIZE, &[below], 0.0);
        assert_eq!(corner, Rect::new(999.0, 799.0, 200.0, 100.0));
        assert_eq!(beside, Rect::new(999.0, 25.0, 200.0, 100.0));
        for parked in [corner, beside] {
            assert_eq!(BOUNDS.intersection(&parked).size.width, REVEAL);
        }
        let lifted = Rect::new(999.0, 699.0, 200.0, 100.0);
        assert!(hidden(lifted, std::slice::from_ref(&docked)));
    }

    #[test]
    fn a_window_lifted_in_a_bottom_corner_parks_as_high_the_next_time() {
        let screen = screen();
        let lifted = Rect::new(999.0, 768.0, 200.0, 100.0);
        assert_eq!(lift(&screen, lifted), Some(31.0));
        assert_eq!(park(&screen, SIZE, &[], 31.0), lifted);
        assert_eq!(
            lift(&screen, Rect::new(-199.0, 768.0, 200.0, 100.0)),
            Some(31.0)
        );
        // In its corner, beside the top, or on the screen: no lift.
        assert_eq!(lift(&screen, park(&screen, SIZE, &[], 0.0)), None);
        assert_eq!(lift(&screen, Rect::new(999.0, 30.0, 200.0, 900.0)), None);
        assert_eq!(lift(&screen, Rect::new(500.0, 768.0, 200.0, 100.0)), None);
        // Beside the top, it is not lowered by a lift either.
        let below = Rect::new(0.0, 800.0, 1000.0, 800.0);
        assert_eq!(
            park(&screen, SIZE, &[below], 31.0),
            Rect::new(999.0, 30.0, 200.0, 100.0)
        );
        assert!(hidden(lifted, std::slice::from_ref(&screen)));
    }

    #[test]
    fn parked_windows_are_hidden_and_others_are_not() {
        let screen = [screen()];
        for corner in [
            park(&screen[0], SIZE, &[], 0.0),
            Rect::new(-199.0, 799.0, 200.0, 100.0),
            Rect::new(999.0, 30.0, 200.0, 100.0),
        ] {
            assert!(hidden(corner, &screen), "{corner}");
        }
        assert!(!hidden(Rect::new(900.0, 100.0, 200.0, 100.0), &screen));
        assert!(hidden(Rect::new(5000.0, 100.0, 200.0, 100.0), &screen));
        assert!(!hidden(Rect::new(5000.0, 100.0, 200.0, 100.0), &[]));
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
