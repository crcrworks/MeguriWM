//! Room kept free along the edges of a display (a bar's, from IPC), and the area
//! left to lay windows out in: [`work_area`].

use crate::event::{Display, Monitor};
use crate::geometry::Rect;
use std::collections::BTreeMap;

/// The smallest area a reservation leaves to lay out in: past it, the reservation
/// gives way ([`WorkArea::clamped`]).
pub const MIN_WIDTH: f64 = 200.0;
pub const MIN_HEIGHT: f64 = 120.0;

/// Distances from the edges of a rectangle, in points.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Insets {
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
}

impl Insets {
    pub const ZERO: Self = Self {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    };

    pub const fn new(top: f64, right: f64, bottom: f64, left: f64) -> Self {
        Self {
            top,
            right,
            bottom,
            left,
        }
    }

    /// The larger of the two on every edge.
    pub fn max(self, other: Self) -> Self {
        Self {
            top: self.top.max(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
            left: self.left.max(other.left),
        }
    }

    /// Negative, NaN and infinite edges count as none.
    pub fn sanitized(self) -> Self {
        let edge = |v: f64| if v.is_finite() && v > 0.0 { v } else { 0.0 };
        Self {
            top: edge(self.top),
            right: edge(self.right),
            bottom: edge(self.bottom),
            left: edge(self.left),
        }
    }

    pub fn is_valid(self) -> bool {
        [self.top, self.right, self.bottom, self.left]
            .iter()
            .all(|v| v.is_finite() && *v >= 0.0)
    }

    /// How far `inner` is inside `outer` on every edge (none where it is outside).
    pub fn between(outer: Rect, inner: Rect) -> Self {
        Self {
            top: inner.origin.y - outer.origin.y,
            right: outer.max_x() - inner.max_x(),
            bottom: outer.max_y() - inner.max_y(),
            left: inner.origin.x - outer.origin.x,
        }
        .sanitized()
    }

    /// `rect` less these on every edge.
    pub fn inset(self, rect: Rect) -> Rect {
        Rect::new(
            rect.origin.x + self.left,
            rect.origin.y + self.top,
            rect.size.width - self.left - self.right,
            rect.size.height - self.top - self.bottom,
        )
    }
}

/// What is reserved on one display, by what it counts from: `bounds` from the edges
/// of the display, `visible` from the edges of its visible frame (inside the menu
/// bar and the Dock, wherever macOS has them now).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MonitorReserve {
    pub bounds: Insets,
    pub visible: Insets,
}

impl MonitorReserve {
    pub fn max(self, other: Self) -> Self {
        Self {
            bounds: self.bounds.max(other.bounds),
            visible: self.visible.max(other.visible),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.bounds.sanitized() == Insets::ZERO && self.visible.sanitized() == Insets::ZERO
    }
}

/// Every reservation, already merged edge by edge: `global` for every display,
/// `monitors` for one each (the two merge too).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReservedMap {
    pub global: MonitorReserve,
    pub monitors: BTreeMap<Monitor, MonitorReserve>,
}

impl ReservedMap {
    /// What applies to `monitor`.
    pub fn of(&self, monitor: Monitor) -> MonitorReserve {
        match self.monitors.get(&monitor) {
            Some(r) => self.global.max(*r),
            None => self.global,
        }
    }

    /// Merged into what is reserved for every display.
    pub fn reserve_global(&mut self, reserve: MonitorReserve) {
        self.global = self.global.max(reserve);
    }

    /// Merged into what is reserved for `monitor`.
    pub fn reserve(&mut self, monitor: Monitor, reserve: MonitorReserve) {
        let r = self.monitors.entry(monitor).or_default();
        *r = r.max(reserve);
    }

    pub fn is_empty(&self) -> bool {
        self.global.is_empty() && self.monitors.values().all(MonitorReserve::is_empty)
    }
}

/// The area of a display windows are laid out in.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorkArea {
    pub rect: Rect,
    /// What macOS keeps (the menu bar, the Dock): the visible frame from the bounds.
    pub os_reserved: Insets,
    /// What is kept in the end, from the bounds: `rect` from the bounds.
    pub ipc_reserved: Insets,
    /// A reservation gave way, leaving the smallest area ([`MIN_WIDTH`],
    /// [`MIN_HEIGHT`]).
    pub clamped: bool,
}

/// The area of `display` less `reserve`. On every edge the farthest of the visible
/// frame's edge, the `bounds` insets from the display's edge and the `visible` insets
/// from the visible frame's; never past the visible frame, and never less than the
/// smallest area (unless the visible frame is smaller still, then it is kept).
pub fn work_area(display: &Display, reserve: MonitorReserve) -> WorkArea {
    let (b, v) = (display.bounds, display.visible);
    let os = Insets::between(b, v);
    let (bounds, visible) = (reserve.bounds.sanitized(), reserve.visible.sanitized());
    let desired = os.max(bounds).max(Insets {
        top: os.top + visible.top,
        right: os.right + visible.right,
        bottom: os.bottom + visible.bottom,
        left: os.left + visible.left,
    });
    let (left, right, cx) = give_way(
        b.size.width,
        (os.left, desired.left),
        (os.right, desired.right),
        MIN_WIDTH,
    );
    let (top, bottom, cy) = give_way(
        b.size.height,
        (os.top, desired.top),
        (os.bottom, desired.bottom),
        MIN_HEIGHT,
    );
    let ipc = Insets {
        top,
        right,
        bottom,
        left,
    };
    WorkArea {
        rect: ipc.inset(b),
        os_reserved: os,
        ipc_reserved: ipc,
        clamped: cx || cy,
    }
}

/// The two opposite edges `(os, desired)` over `length`: what each keeps past `os`
/// shrinks in proportion so that `min` is left, but never below `os`.
fn give_way(length: f64, a: (f64, f64), b: (f64, f64), min: f64) -> (f64, f64, bool) {
    let (extra_a, extra_b) = ((a.1 - a.0).max(0.0), (b.1 - b.0).max(0.0));
    let extra = extra_a + extra_b;
    if length - a.1 - b.1 >= min || extra <= 0.0 {
        return (a.0 + extra_a, b.0 + extra_b, false);
    }
    let room = length - a.0 - b.0 - min;
    if room <= 0.0 {
        return (a.0, b.0, true);
    }
    // The second edge takes the rest, so that exactly `min` is left.
    if extra_b > 0.0 {
        let a = a.0 + extra_a * (room / extra);
        (a, length - min - a, true)
    } else {
        (length - min - b.0, b.0, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::DisplayId;

    fn display(bounds: Rect, visible: Rect) -> Display {
        Display {
            id: DisplayId(1),
            monitor: Monitor::named("RESERVE-TEST"),
            name: String::new(),
            bounds,
            visible,
            current_space: None,
            scale: 2.0,
            fullscreen_space: false,
        }
    }

    const BOUNDS: Rect = Rect::new(0.0, 0.0, 1512.0, 982.0);

    fn top(t: f64, anchor_bounds: bool) -> MonitorReserve {
        let i = Insets::new(t, 0.0, 0.0, 0.0);
        if anchor_bounds {
            MonitorReserve {
                bounds: i,
                ..Default::default()
            }
        } else {
            MonitorReserve {
                visible: i,
                ..Default::default()
            }
        }
    }

    #[test]
    fn nothing_reserved_is_the_visible_frame() {
        let d = display(BOUNDS, Rect::new(0.0, 38.0, 1512.0, 944.0));
        let a = work_area(&d, MonitorReserve::default());
        assert_eq!(a.rect, d.visible);
        assert_eq!(a.os_reserved, Insets::new(38.0, 0.0, 0.0, 0.0));
        assert_eq!(a.ipc_reserved, a.os_reserved);
        assert!(!a.clamped);
    }

    #[test]
    fn visible_counts_below_the_menu_bar() {
        // Menu bar always shown: 38 points.
        let d = display(BOUNDS, Rect::new(0.0, 38.0, 1512.0, 944.0));
        let a = work_area(&d, top(32.0, false));
        assert_eq!(a.rect, Rect::new(0.0, 70.0, 1512.0, 912.0));
        assert_eq!(a.ipc_reserved.top, 70.0);
        assert_eq!(a.os_reserved.top, 38.0);
        // Menu bar hidden: the bar's room alone.
        let d = display(BOUNDS, BOUNDS);
        let a = work_area(&d, top(32.0, false));
        assert_eq!(a.rect, Rect::new(0.0, 32.0, 1512.0, 950.0));
    }

    #[test]
    fn bounds_counts_from_the_display_edge() {
        // Menu bar hidden: the bar covers the top 40 points.
        let d = display(BOUNDS, BOUNDS);
        assert_eq!(
            work_area(&d, top(40.0, true)).rect,
            Rect::new(0.0, 40.0, 1512.0, 942.0)
        );
        // Menu bar shown and taller than the bar: the menu bar's edge wins.
        let d = display(BOUNDS, Rect::new(0.0, 38.0, 1512.0, 944.0));
        assert_eq!(work_area(&d, top(30.0, true)).rect, d.visible);
        assert_eq!(
            work_area(&d, top(50.0, true)).rect,
            Rect::new(0.0, 50.0, 1512.0, 932.0)
        );
    }

    #[test]
    fn docks_on_every_side() {
        let side = |visible: Rect, r: Insets| {
            work_area(
                &display(BOUNDS, visible),
                MonitorReserve {
                    visible: r,
                    ..Default::default()
                },
            )
            .rect
        };
        // Bottom Dock 70, menu bar 38, bar of 30 at the bottom inside the Dock.
        assert_eq!(
            side(
                Rect::new(0.0, 38.0, 1512.0, 874.0),
                Insets::new(0.0, 0.0, 30.0, 0.0)
            ),
            Rect::new(0.0, 38.0, 1512.0, 844.0)
        );
        // Left Dock 80.
        assert_eq!(
            side(
                Rect::new(80.0, 38.0, 1432.0, 944.0),
                Insets::new(0.0, 0.0, 0.0, 10.0)
            ),
            Rect::new(90.0, 38.0, 1422.0, 944.0)
        );
        // Right Dock 80.
        assert_eq!(
            side(
                Rect::new(0.0, 38.0, 1432.0, 944.0),
                Insets::new(0.0, 10.0, 0.0, 0.0)
            ),
            Rect::new(0.0, 38.0, 1422.0, 944.0)
        );
        // A bottom bar anchored to the bounds is under a Dock taller than it.
        let a = work_area(
            &display(BOUNDS, Rect::new(0.0, 38.0, 1512.0, 874.0)),
            MonitorReserve {
                bounds: Insets::new(0.0, 0.0, 30.0, 0.0),
                ..Default::default()
            },
        );
        assert_eq!(a.rect, Rect::new(0.0, 38.0, 1512.0, 874.0));
    }

    #[test]
    fn the_farthest_wins() {
        let d = display(BOUNDS, Rect::new(0.0, 38.0, 1512.0, 944.0));
        let mut map = ReservedMap::default();
        map.reserve(d.monitor, top(20.0, false));
        map.reserve(d.monitor, top(10.0, false));
        map.reserve(d.monitor, top(80.0, true));
        assert_eq!(work_area(&d, map.of(d.monitor)).rect.origin.y, 80.0);
        map.reserve(d.monitor, top(50.0, false));
        assert_eq!(work_area(&d, map.of(d.monitor)).rect.origin.y, 88.0);
    }

    #[test]
    fn global_and_one_display_merge() {
        let d = display(BOUNDS, BOUNDS);
        let other = Monitor::named("RESERVE-TEST-OTHER");
        let mut map = ReservedMap::default();
        map.reserve_global(MonitorReserve {
            visible: Insets::new(30.0, 0.0, 0.0, 0.0),
            ..Default::default()
        });
        map.reserve(
            d.monitor,
            MonitorReserve {
                visible: Insets::new(10.0, 0.0, 25.0, 0.0),
                ..Default::default()
            },
        );
        assert_eq!(
            work_area(&d, map.of(d.monitor)).rect,
            Rect::new(0.0, 30.0, 1512.0, 927.0)
        );
        assert_eq!(
            work_area(&d, map.of(other)).rect,
            Rect::new(0.0, 30.0, 1512.0, 952.0)
        );
    }

    #[test]
    fn too_much_gives_way() {
        let d = display(BOUNDS, Rect::new(0.0, 38.0, 1512.0, 944.0));
        let a = work_area(
            &d,
            MonitorReserve {
                visible: Insets::new(600.0, 0.0, 400.0, 1400.0),
                ..Default::default()
            },
        );
        assert!(a.clamped);
        assert_eq!(a.rect.size.width, MIN_WIDTH);
        assert!((a.rect.size.height - MIN_HEIGHT).abs() < 1e-9);
        // In proportion to what each edge asked past macOS's: 600 to 400.
        assert!((a.ipc_reserved.top - (38.0 + 824.0 * 0.6)).abs() < 1e-9);
        assert!(a.rect.origin.y >= d.visible.origin.y);
        assert!(a.rect.max_y() <= d.visible.max_y());
    }

    #[test]
    fn a_visible_frame_too_small_is_kept() {
        let d = display(
            Rect::new(0.0, 0.0, 300.0, 150.0),
            Rect::new(0.0, 38.0, 150.0, 100.0),
        );
        let a = work_area(&d, top(50.0, false));
        assert_eq!(a.rect, d.visible);
        assert!(a.clamped);
        assert!(!work_area(&d, MonitorReserve::default()).clamped);
    }

    #[test]
    fn bad_numbers_count_as_none() {
        let d = display(BOUNDS, BOUNDS);
        let a = work_area(
            &d,
            MonitorReserve {
                bounds: Insets::new(f64::NAN, -10.0, f64::INFINITY, 0.0),
                visible: Insets::new(f64::NEG_INFINITY, 0.0, 0.0, -1.0),
            },
        );
        assert_eq!(a.rect, BOUNDS);
        assert!(!Insets::new(f64::NAN, 0.0, 0.0, 0.0).is_valid());
        assert!(Insets::new(1.0, 0.0, 0.0, 0.0).is_valid());
    }
}
