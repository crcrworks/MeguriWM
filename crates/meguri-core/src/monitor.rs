//! Choosing a display: by name, index, direction or place. Stateless, so that rules
//! and the configuration resolve selectors as [`crate::Tiling`] does.

use crate::event::{Display, Monitor};
use crate::geometry::{Point, Rect};
use crate::layout::Direction;
use crate::workspace::Label;
use std::borrow::Borrow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MonitorRef {
    Direction(Direction),
    /// In the order of the displays (the main one first), going round.
    Relative(i8),
    Index(u8),
    Named(Label),
    /// A prefix of the display's name, as Hyprland's `desc:`.
    Desc(Label),
    Current,
}

impl MonitorRef {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        Some(match text {
            "" => return None,
            "current" => Self::Current,
            "l" => Self::Direction(Direction::Left),
            "r" => Self::Direction(Direction::Right),
            "u" | "t" => Self::Direction(Direction::Up),
            "d" | "b" => Self::Direction(Direction::Down),
            _ if text.starts_with(['+', '-']) => {
                let by: i64 = text.trim_start_matches('+').parse().ok()?;
                Self::Relative(by.clamp(i64::from(i8::MIN), i64::from(i8::MAX)) as i8)
            }
            _ if text.bytes().all(|b| b.is_ascii_digit()) => Self::Index(text.parse().ok()?),
            _ => match text.strip_prefix("desc:") {
                Some(desc) => Self::Desc(Label::new(desc)),
                None => Self::Named(Label::new(text)),
            },
        })
    }
}

/// As Hyprland's `directionLookup`: touching at a corner will do, and it does not go
/// round.
pub fn monitor_toward<D: Borrow<Display>>(
    from: &Display,
    dir: Direction,
    displays: &[D],
) -> Option<Monitor> {
    const STICKS: f64 = 2.0;
    let a = from.bounds;
    let sticks = |x: f64, y: f64| (x - y).abs() < STICKS;
    let shared = |a0: f64, a1: f64, b0: f64, b1: f64| (a1.min(b1) - a0.max(b0)).max(0.0);
    let mut best: Option<(f64, Monitor)> = None;
    for d in displays {
        let d = d.borrow();
        if d.monitor == from.monitor {
            continue;
        }
        let b = d.bounds;
        let length = match dir {
            Direction::Left if sticks(a.origin.x, b.max_x()) => {
                shared(a.origin.y, a.max_y(), b.origin.y, b.max_y())
            }
            Direction::Right if sticks(a.max_x(), b.origin.x) => {
                shared(a.origin.y, a.max_y(), b.origin.y, b.max_y())
            }
            Direction::Up if sticks(a.origin.y, b.max_y()) => {
                shared(a.origin.x, a.max_x(), b.origin.x, b.max_x())
            }
            Direction::Down if sticks(a.max_y(), b.origin.y) => {
                shared(a.origin.x, a.max_x(), b.origin.x, b.max_x())
            }
            _ => continue,
        };
        if best.is_none_or(|(l, _)| length > l) {
            best = Some((length, d.monitor));
        }
    }
    best.map(|(_, m)| m)
}

/// `None` for the selectors counted from another display.
pub fn monitor_named<D: Borrow<Display>>(displays: &[D], selector: MonitorRef) -> Option<Monitor> {
    let mut displays = displays.iter().map(Borrow::borrow);
    match selector {
        MonitorRef::Index(i) => displays.nth(usize::from(i)).map(|d| d.monitor),
        MonitorRef::Named(name) => {
            let name = name.text();
            displays
                .clone()
                .find(|d| d.monitor.uuid().eq_ignore_ascii_case(&name))
                .or_else(|| displays.find(|d| d.name == *name))
                .map(|d| d.monitor)
        }
        MonitorRef::Desc(prefix) => {
            let prefix = prefix.text();
            displays
                .find(|d| d.name.starts_with(&*prefix))
                .map(|d| d.monitor)
        }
        MonitorRef::Direction(_) | MonitorRef::Relative(_) | MonitorRef::Current => None,
    }
}

pub fn resolve_monitor<D: Borrow<Display>>(
    displays: &[D],
    from: Option<Monitor>,
    selector: MonitorRef,
) -> Option<Monitor> {
    match selector {
        MonitorRef::Current => from,
        MonitorRef::Direction(dir) => {
            let from = displays
                .iter()
                .map(Borrow::borrow)
                .find(|d| Some(d.monitor) == from)?;
            monitor_toward(from, dir, displays)
        }
        MonitorRef::Relative(by) => {
            let i = displays
                .iter()
                .position(|d| Some(d.borrow().monitor) == from)?;
            let n = displays.len() as i64;
            let to = (i as i64 + i64::from(by)).rem_euclid(n);
            displays.get(to as usize).map(|d| d.borrow().monitor)
        }
        _ => monitor_named(displays, selector),
    }
}

pub fn monitor_near(displays: &[&Display], at: Point) -> Option<Monitor> {
    if let Some(d) = displays.iter().find(|d| d.bounds.contains(at)) {
        return Some(d.monitor);
    }
    let distance = |r: Rect| {
        let dx = (r.origin.x - at.x).max(at.x - r.max_x()).max(0.0);
        let dy = (r.origin.y - at.y).max(at.y - r.max_y()).max(0.0);
        dx * dx + dy * dy
    };
    displays
        .iter()
        .min_by(|a, b| distance(a.bounds).total_cmp(&distance(b.bounds)))
        .map(|d| d.monitor)
}
