//! Hyprland's notifications (`src/notification/Notification.cpp`,
//! `NotificationOverlay.cpp`), as `hl.notification.create` makes them: they stay
//! across config reloads and go once their time is up, unless something holds them.
//!
//! The [`Stack`] is kept without macOS; the main thread draws it ([`super::host`]).

use meguri_core::Rect;
use std::{
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// `(number, names, default colour as ARGB)`, as `src/SharedDefs.hpp` and
/// `src/notification/SharedDefines.hpp` have them.
pub const ICONS: [(u8, &[&str], u32); 7] = [
    (0, &["warning", "warn"], 0xFFFF_CC66),
    (1, &["info"], 0xFF80_FFFF),
    (2, &["hint"], 0xFFB3_FFCC),
    (3, &["error", "err"], 0xFFFF_4D4D),
    (4, &["confused", "question"], 0xFFFF_CC99),
    (5, &["ok"], 0xFF80_FF80),
    (6, &["none"], 0xFF00_0000),
];

pub const NO_ICON: u8 = 6;
pub const FONT_SIZE: f64 = 13.0;
/// The most kept at once: the oldest go to make room, so that a config making them
/// in a loop does not pile them up.
pub const MAX_NOTES: usize = 64;

/// The icon of a name in any case.
pub fn icon_named(name: &str) -> Option<u8> {
    let lower = name.to_ascii_lowercase();
    ICONS
        .iter()
        .find(|(_, names, _)| names.contains(&lower.as_str()))
        .map(|&(n, ..)| n)
}

pub fn icon_color(icon: u8) -> u32 {
    ICONS.get(usize::from(icon)).map_or(0, |&(.., c)| c)
}

/// A glyph standing for the icon, drawn in the notification's colour.
pub fn glyph(icon: u8) -> &'static str {
    match icon {
        0 => "⚠",
        1 => "ℹ",
        2 => "✦",
        3 => "✖",
        4 => "?",
        5 => "✔",
        _ => "",
    }
}

/// As `hl.notification.create` reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub text: String,
    pub timeout: Duration,
    pub icon: u8,
    /// ARGB; 0 for the icon's colour.
    pub color: u32,
    pub font_size: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub id: u64,
    pub text: String,
    pub timeout: Duration,
    pub icon: u8,
    pub color: u32,
    pub font_size: f64,
    created: Instant,
    started: Instant,
    /// How many hold it: it does not go while one does.
    locks: u32,
    paused_at: Option<Instant>,
}

impl Note {
    pub fn paused(&self) -> bool {
        self.locks > 0
    }

    pub fn elapsed(&self, now: Instant) -> Duration {
        self.paused_at
            .unwrap_or(now)
            .saturating_duration_since(self.started)
    }

    pub fn since_creation(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.created)
    }

    fn expired(&self, now: Instant) -> bool {
        !self.paused() && self.elapsed(now) >= self.timeout
    }

    fn deadline(&self) -> Option<Instant> {
        // None too when too far off to tell.
        self.started
            .checked_add(self.timeout)
            .filter(|_| !self.paused())
    }
}

/// The notifications showing, oldest first (at the top).
#[derive(Debug, Default)]
pub struct Stack {
    notes: Vec<Note>,
    next: u64,
}

impl Stack {
    /// Its id. A timeout of 0 is 1 ms, as Hyprland's.
    pub fn create(&mut self, spec: Spec, now: Instant) -> u64 {
        self.prune(now);
        let id = self.next;
        self.next += 1;
        let color = if spec.color == 0 {
            icon_color(spec.icon)
        } else {
            spec.color
        };
        self.notes.push(Note {
            id,
            text: spec.text,
            timeout: spec.timeout.max(Duration::from_millis(1)),
            icon: spec.icon,
            color,
            font_size: spec.font_size,
            created: now,
            started: now,
            locks: 0,
            paused_at: None,
        });
        if self.notes.len() > MAX_NOTES {
            let excess = self.notes.len() - MAX_NOTES;
            self.notes.drain(..excess);
        }
        id
    }

    /// Takes away those whose time is up.
    pub fn prune(&mut self, now: Instant) -> bool {
        let before = self.notes.len();
        self.notes.retain(|n| !n.expired(now));
        self.notes.len() != before
    }

    /// Still showing at `now`.
    pub fn get(&self, id: u64, now: Instant) -> Option<&Note> {
        self.notes.iter().find(|n| n.id == id && !n.expired(now))
    }

    fn get_mut(&mut self, id: u64, now: Instant) -> Option<&mut Note> {
        self.notes
            .iter_mut()
            .find(|n| n.id == id && !n.expired(now))
    }

    pub fn alive(&self, id: u64, now: Instant) -> bool {
        self.get(id, now).is_some()
    }

    /// Oldest first.
    pub fn live(&self, now: Instant) -> impl Iterator<Item = &Note> {
        self.notes.iter().filter(move |n| !n.expired(now))
    }

    /// Changes one still showing; `false` if it is gone.
    pub fn update(&mut self, id: u64, now: Instant, f: impl FnOnce(&mut Note)) -> bool {
        match self.get_mut(id, now) {
            Some(n) => {
                f(n);
                true
            }
            None => false,
        }
    }

    pub fn lock(&mut self, id: u64, now: Instant) -> bool {
        self.update(id, now, |n| {
            if n.locks == 0 {
                n.paused_at = Some(now);
            }
            n.locks += 1;
        })
    }

    /// The last lock given back starts its time again where it stopped.
    pub fn unlock(&mut self, id: u64, now: Instant) -> bool {
        self.update(id, now, |n| {
            if n.locks == 0 {
                return;
            }
            n.locks -= 1;
            if n.locks == 0
                && let Some(at) = n.paused_at.take()
            {
                n.started += now.saturating_duration_since(at);
            }
        })
    }

    /// Its time counts again from now.
    pub fn set_timeout(&mut self, id: u64, timeout: Duration, now: Instant) -> bool {
        self.update(id, now, |n| {
            n.timeout = timeout;
            n.started = now;
            if n.paused_at.is_some() {
                n.paused_at = Some(now);
            }
        })
    }

    pub fn dismiss(&mut self, id: u64) -> bool {
        let before = self.notes.len();
        self.notes.retain(|n| n.id != id);
        self.notes.len() != before
    }

    /// When the next one's time is up.
    pub fn deadline(&self) -> Option<Instant> {
        self.notes.iter().filter_map(Note::deadline).min()
    }
}

/// The stack, shared by the config thread (across its reloads) and the main thread
/// that draws it. A change wakes the drawing.
pub struct Hud {
    stack: Mutex<Stack>,
    waker: Mutex<Option<Box<dyn Fn() + Send>>>,
    /// A wake is sent and not yet drawn: changes meanwhile send none.
    woken: AtomicBool,
}

impl Default for Hud {
    fn default() -> Self {
        Self::new()
    }
}

impl Hud {
    /// Drawn by nothing until [`Hud::set_waker`] (`config check`, the tests).
    pub fn new() -> Self {
        Self {
            stack: Mutex::new(Stack::default()),
            waker: Mutex::new(None),
            woken: AtomicBool::new(false),
        }
    }

    pub fn stack(&self) -> MutexGuard<'_, Stack> {
        self.stack.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_waker(&self, waker: Box<dyn Fn() + Send>) {
        *self.waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(waker);
    }

    /// Called with the stack let go. Wakes the drawing once until it draws.
    pub fn changed(&self) {
        let waker = self.waker.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(wake) = &*waker
            && !self.woken.swap(true, Ordering::AcqRel)
        {
            wake();
        }
    }

    /// The drawing reads the stack next: a change from now on wakes it again.
    pub fn drawing(&self) {
        self.woken.store(false, Ordering::Release);
    }
}

/// Points, as `NotificationOverlay.cpp` spaces them (at scale 1).
pub const MARGIN: f64 = 10.0;
pub const GAP: f64 = 8.0;
pub const PAD_X: f64 = 12.0;
pub const PAD_Y: f64 = 7.0;
pub const STRIPE: f64 = 4.0;

/// The size of a notification whose text and glyph measure `text` and `glyph`.
pub fn row_size(text: (f64, f64), glyph: (f64, f64)) -> (f64, f64) {
    let glyph_w = if glyph.0 > 0.0 {
        glyph.0 + PAD_X / 2.0
    } else {
        0.0
    };
    (
        STRIPE + PAD_X + glyph_w + text.0 + PAD_X,
        text.1.max(glyph.1) + 2.0 * PAD_Y,
    )
}

/// The bottom of a notification `height` tall under those down to `bottom` (`None`
/// for the first) in `area`, if it fits there.
pub fn fits(area: Rect, bottom: Option<f64>, height: f64) -> Option<f64> {
    let top = bottom.map_or(0.0, |b| b + GAP);
    (MARGIN + top + height <= area.size.height).then_some(top + height)
}

/// Where the notifications of `sizes` go in `area` (global top-left points): the
/// window that holds them, at the top right, and each one's frame in it, right
/// aligned, the newest lowest. Those that would go below `area` are left out.
pub fn layout(area: Rect, sizes: &[(f64, f64)]) -> Option<(Rect, Vec<Rect>)> {
    let max_w = (area.size.width - 2.0 * MARGIN).max(0.0);
    let mut rows = Vec::new();
    let mut bottom = None;
    let mut width: f64 = 0.0;
    for &(w, h) in sizes {
        let w = w.min(max_w);
        let Some(b) = fits(area, bottom, h) else {
            break;
        };
        rows.push((b - h, w, h));
        bottom = Some(b);
        width = width.max(w);
    }
    let y = bottom.unwrap_or(0.0);
    if rows.is_empty() || width <= 0.0 {
        return None;
    }
    let frame = Rect::new(
        area.origin.x + area.size.width - MARGIN - width,
        area.origin.y + MARGIN,
        width,
        y,
    );
    let rows = rows
        .into_iter()
        .map(|(top, w, h)| Rect::new(width - w, top, w, h))
        .collect();
    Some((frame, rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(text: &str, ms: u64) -> Spec {
        Spec {
            text: text.into(),
            timeout: Duration::from_millis(ms),
            icon: NO_ICON,
            color: 0,
            font_size: FONT_SIZE,
        }
    }

    #[test]
    fn notifications_go_once_their_time_is_up() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut s = Stack::default();
        let a = s.create(spec("a", 100), t0);
        let b = s.create(spec("b", 300), ms(50));
        assert_eq!(s.live(ms(60)).map(|n| n.id).collect::<Vec<_>>(), [a, b]);
        assert_eq!(s.deadline(), Some(ms(100)));
        assert!(!s.alive(a, ms(100)), "gone at its timeout");
        assert!(s.alive(b, ms(100)));
        assert!(s.prune(ms(100)));
        assert!(!s.prune(ms(100)));
        assert_eq!(s.deadline(), Some(ms(350)));
        let zero = s.create(spec("z", 0), ms(200));
        assert_eq!(
            s.get(zero, ms(200)).map(|n| n.timeout),
            Some(Duration::from_millis(1))
        );
        assert!(!s.alive(zero, ms(201)));
        assert!(s.dismiss(b));
        assert!(!s.dismiss(b));
        assert!(!s.alive(b, ms(201)));
    }

    #[test]
    fn a_held_notification_stays_and_its_time_goes_on_where_it_stopped() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut s = Stack::default();
        let a = s.create(spec("a", 100), t0);
        assert!(s.lock(a, ms(40)));
        assert!(s.lock(a, ms(45)), "a second holder");
        assert_eq!(s.deadline(), None);
        assert!(s.alive(a, ms(1000)), "held");
        assert_eq!(
            s.get(a, ms(1000)).unwrap().elapsed(ms(1000)),
            Duration::from_millis(40)
        );
        assert!(s.unlock(a, ms(1000)));
        assert!(s.get(a, ms(1000)).unwrap().paused(), "one still holds it");
        assert!(s.unlock(a, ms(1000)));
        assert_eq!(
            s.get(a, ms(1000)).unwrap().elapsed(ms(1000)),
            Duration::from_millis(40)
        );
        assert_eq!(s.deadline(), Some(ms(1060)));
        assert!(s.set_timeout(a, Duration::from_millis(500), ms(1050)));
        assert_eq!(s.deadline(), Some(ms(1550)), "counted from now");
        assert_eq!(
            s.get(a, ms(1100)).unwrap().since_creation(ms(1100)),
            Duration::from_millis(1100)
        );
        assert!(!s.unlock(a, ms(1600)), "gone");
    }

    #[test]
    fn a_colour_of_0_is_the_icon_s() {
        let t0 = Instant::now();
        let mut s = Stack::default();
        let warn = s.create(
            Spec {
                icon: icon_named("WARN").unwrap(),
                ..spec("w", 10)
            },
            t0,
        );
        assert_eq!(s.get(warn, t0).unwrap().color, 0xFFFF_CC66);
        let red = s.create(
            Spec {
                color: 0xFFFF_0000,
                ..spec("r", 10)
            },
            t0,
        );
        assert_eq!(s.get(red, t0).unwrap().color, 0xFFFF_0000);
        assert_eq!(icon_named("question"), Some(4));
        assert_eq!(icon_named("nope"), None);
        assert_eq!(glyph(NO_ICON), "");
    }

    #[test]
    fn notifications_stack_down_from_the_top_right_while_they_fit() {
        let area = Rect::new(100.0, 30.0, 400.0, 100.0);
        let (frame, rows) = layout(area, &[(120.0, 30.0), (200.0, 30.0), (50.0, 30.0)]).unwrap();
        assert_eq!(
            frame,
            Rect::new(100.0 + 400.0 - MARGIN - 200.0, 40.0, 200.0, 68.0)
        );
        assert_eq!(
            rows,
            [
                Rect::new(80.0, 0.0, 120.0, 30.0),
                Rect::new(0.0, 38.0, 200.0, 30.0)
            ],
            "right aligned; the third does not fit"
        );
        let (frame, rows) = layout(area, &[(1000.0, 20.0)]).unwrap();
        assert_eq!(
            frame.size.width,
            400.0 - 2.0 * MARGIN,
            "no wider than the display"
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(layout(area, &[]), None);
        assert_eq!(layout(area, &[(10.0, 200.0)]), None, "none fits");
        assert_eq!(
            layout(area, &[(10.0, 2000.0), (10.0, 10.0)]),
            None,
            "a huge font fits no row, and none after it shows"
        );
        assert_eq!(
            layout(Rect::new(0.0, 0.0, 15.0, 100.0), &[(10.0, 20.0)]),
            None
        );
        assert_eq!(fits(area, None, 30.0), Some(30.0));
        assert_eq!(fits(area, Some(30.0), 30.0), Some(68.0));
        assert_eq!(fits(area, Some(68.0), 30.0), None, "below the area");
        let (w, h) = row_size((100.0, 16.0), (12.0, 18.0));
        assert_eq!(
            (w, h),
            (
                STRIPE + PAD_X + 12.0 + PAD_X / 2.0 + 100.0 + PAD_X,
                18.0 + 2.0 * PAD_Y
            )
        );
        assert_eq!(
            row_size((100.0, 16.0), (0.0, 0.0)).0,
            STRIPE + 2.0 * PAD_X + 100.0
        );
    }

    #[test]
    fn at_most_max_notes_are_kept_the_oldest_going() {
        let t0 = Instant::now();
        let mut s = Stack::default();
        let ids: Vec<u64> = (0..MAX_NOTES + 10)
            .map(|i| s.create(spec(&i.to_string(), 100_000), t0))
            .collect();
        let live: Vec<u64> = s.live(t0).map(|n| n.id).collect();
        assert_eq!(live.len(), MAX_NOTES);
        assert_eq!(live, ids[10..], "the oldest went");
    }

    #[test]
    fn a_timeout_too_far_off_has_no_deadline_and_never_panics() {
        let t0 = Instant::now();
        let mut s = Stack::default();
        let far = s.create(
            Spec {
                timeout: Duration::MAX,
                ..spec("far", 0)
            },
            t0,
        );
        assert!(s.alive(far, t0 + Duration::from_secs(1_000_000)));
        assert_eq!(s.deadline(), None, "Instant + Duration::MAX overflows");
        assert!(s.set_timeout(far, Duration::MAX, t0));
        assert!(s.lock(far, t0) && s.unlock(far, t0));
        assert_eq!(s.deadline(), None);
    }

    #[test]
    fn changes_wake_the_drawing_once_until_it_draws() {
        use std::sync::{Arc, atomic::AtomicUsize};
        let hud = Hud::new();
        hud.changed();
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        hud.set_waker(Box::new(move || {
            w.fetch_add(1, Ordering::Relaxed);
        }));
        for _ in 0..100 {
            hud.changed();
        }
        assert_eq!(wakes.load(Ordering::Relaxed), 1, "one wake for 100 changes");
        hud.drawing();
        hud.changed();
        hud.changed();
        assert_eq!(wakes.load(Ordering::Relaxed), 2, "woken again once it drew");
    }
}
