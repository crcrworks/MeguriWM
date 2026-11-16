//! Probe: does a sublevel the Dock bridge gives another app's window keep it behind
//! the windows of a higher sublevel whatever raises it, and does the bridge give it
//! back when the connection closes?
//!
//! Two fixture apps, one window each, overlapping: T, as a tile, and F, as a floating
//! window (each in an app of its own, so raising T activates another app):
//! 1. a sublevel is refused for a window whose app is not managed;
//! 2. T gets the tiles' sublevel (UPDATE SUBLEVEL alone): F is in front of T, and T
//!    reads that sublevel;
//! 3. T is raised by the bridge (RAISE), focused as `run` focuses a window
//!    (`_SLPSSetFrontProcessWithOptions`), made main and raised through AX (`AXMain`,
//!    `AXRaise`), and clicked where nothing covers it: F stays in front each time,
//!    and T keeps its sublevel. The order is sampled every few milliseconds after
//!    each, so a T that comes in front for a moment is seen;
//! 4. T's app leaves the managed set: T can still be given 0 back, and only that;
//! 5. the connection closes: T reads 0 again, and raising it brings it in front of F.
//!
//! The order is read with `CGWindowListCreate`, the sublevels with
//! `SLSGetWindowSubLevel` on this process's connection. Only the fixtures' windows are
//! touched. The click moves the pointer onto T and back, and activates T's app (which
//! takes focus from the app you are using). Needs the Dock bridge of this build
//! (`meguriwm dock inject`).
//!
//! usage: cargo run --example sublevel -- <MeguriFixture binary>

#[path = "common/fixture.rs"]
mod fixture;

use fixture::Fixture;
use meguri_core::Layer;
use meguri_dock::{DockClient, MoveStatus, Show, WindowUpdate};
use meguri_sys::{
    ax::{self, Element},
    input, process,
    skylight::{self, ConnectionId},
};
use objc2_app_kit::NSWorkspace;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use std::{
    ffi::c_void,
    thread,
    time::{Duration, Instant},
};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCreate(option: u32, relative_to: u32) -> *const c_void;
    fn CGEventCreateMouseEvent(
        source: *const c_void,
        kind: u32,
        at: CGPoint,
        button: u32,
    ) -> *const c_void;
    fn CGEventPost(tap: u32, event: *const c_void);
    fn CGWarpMouseCursorPosition(at: CGPoint) -> i32;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CGRect;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, i: isize) -> *const c_void;
    fn CFRelease(cf: *const c_void);
}

#[link(name = "SkyLight", kind = "framework")]
unsafe extern "C" {
    fn SLSGetWindowSubLevel(cid: ConnectionId, wid: u32) -> i32;
    fn SLSGetWindowLevel(cid: ConnectionId, wid: u32, level: *mut i32) -> i32;
}

const ON_SCREEN_ONLY: u32 = 1;
const LEFT_DOWN: u32 = 1;
const LEFT_UP: u32 = 2;
const HID_TAP: u32 = 0;
/// How long the order is sampled after each raise.
const WATCH: Duration = Duration::from_millis(400);

/// Ids of the windows on screen, front to back.
fn on_screen() -> Vec<u32> {
    // SAFETY: the array is owned (+1) and released; its values are window ids.
    unsafe {
        let array = CGWindowListCreate(ON_SCREEN_ONLY, 0);
        if array.is_null() {
            return Vec::new();
        }
        let ids = (0..CFArrayGetCount(array))
            .map(|i| CFArrayGetValueAtIndex(array, i) as usize as u32)
            .collect();
        CFRelease(array);
        ids
    }
}

/// Whether `front` is in front of `back` on screen now (`None` if either is not on
/// screen).
fn in_front(front: u32, back: u32) -> Option<bool> {
    let order = on_screen();
    let f = order.iter().position(|&w| w == front)?;
    let b = order.iter().position(|&w| w == back)?;
    Some(f < b)
}

/// Samples the order for [`WATCH`]: how many samples had `back` in front of `front`
/// (or either off screen), of how many.
fn watch(front: u32, back: u32) -> (usize, usize) {
    let until = Instant::now() + WATCH;
    let (mut wrong, mut n) = (0, 0);
    while Instant::now() < until {
        if in_front(front, back) != Some(true) {
            wrong += 1;
        }
        n += 1;
        thread::sleep(Duration::from_millis(3));
    }
    (wrong, n)
}

fn sublevel(cid: ConnectionId, wid: u32) -> i32 {
    // SAFETY: plain call; a window that is not there reads 0.
    unsafe { SLSGetWindowSubLevel(cid, wid) }
}

fn server_frame(cid: ConnectionId, wid: u32) -> CGRect {
    skylight::query_windows(cid, &[wid], 0)
        .and_then(|q| q.records.first().map(|r| r.bounds))
        .expect("read a fixture window")
}

/// Waits for WindowServer to have a size for the fixture's window.
fn sized(cid: ConnectionId, wid: u32) -> CGRect {
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        let b = server_frame(cid, wid);
        if b.size.width > 0.0 && b.size.height > 0.0 {
            return b;
        }
        assert!(Instant::now() < until, "the fixture window has no size");
        thread::sleep(Duration::from_millis(20));
    }
}

/// A point of the main display where only the desktop is (no window of a level of 0
/// or more but `ours`), with room around it for a window of `size` held there at
/// `grab` and one of `other` over its lower right. On a grid of 40 points; `None` if
/// there is none.
fn free_point(
    cid: ConnectionId,
    ours: &[u32],
    grab: CGPoint,
    size: CGSize,
    other: CGSize,
) -> Option<CGPoint> {
    // SAFETY: plain calls.
    let d = unsafe { CGDisplayBounds(CGMainDisplayID()) };
    let me = std::process::id() as i32;
    let free = |p: CGPoint| match skylight::window_at(cid, p, me) {
        None => true,
        Some(w) if ours.contains(&w) => false,
        Some(w) => {
            let mut level = 0;
            // SAFETY: valid out-pointer.
            unsafe { SLSGetWindowLevel(cid, w, &mut level) == 0 && level < 0 }
        }
    };
    let (x0, y0) = (d.origin.x + grab.x + 10.0, d.origin.y + grab.y + 40.0);
    let x1 = d.origin.x + d.size.width - (size.width * 0.4 + other.width) + grab.x - 10.0;
    let y1 = d.origin.y + d.size.height - (size.height * 0.4 + other.height) + grab.y - 10.0;
    let mut y = y0;
    while y <= y1 {
        let mut x = x0;
        while x <= x1 {
            let p = CGPoint::new(x, y);
            if free(p) {
                return Some(p);
            }
            x += 40.0;
        }
        y += 40.0;
    }
    None
}

/// The AX element of window `wid` of `pid`.
fn ax_window(pid: i32, wid: u32) -> Option<Element> {
    Element::application(pid)
        .elements(ax::attr::windows())
        .ok()?
        .into_iter()
        .find(|w| w.window_id() == Some(wid))
}

fn click(at: CGPoint) {
    // SAFETY: the events are owned (+1) and released after posting.
    unsafe {
        for kind in [LEFT_DOWN, LEFT_UP] {
            let e = CGEventCreateMouseEvent(std::ptr::null(), kind, at, 0);
            assert!(!e.is_null(), "create a mouse event");
            CGEventPost(HID_TAP, e);
            CFRelease(e);
            thread::sleep(Duration::from_millis(30));
        }
    }
}

struct Checks(u32);

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        println!("{} {what}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            self.0 += 1;
        }
    }
}

fn main() {
    let binary = std::env::args()
        .nth(1)
        .expect("usage: sublevel <MeguriFixture binary>");
    let cid = skylight::main_connection();
    let tile = Fixture::start(&binary);
    let float = Fixture::start(&binary);
    let (t, f) = (tile.wid, float.wid);
    let mut dock = DockClient::connect().expect("Dock bridge (run `meguriwm dock inject`)");
    assert!(
        dock.info().expect("HELLO").can_layer(),
        "payload cannot set sublevels"
    );
    let mut statuses = Vec::new();
    let mut update = |dock: &mut DockClient, u: WindowUpdate| {
        dock.update(&[u], false, &mut statuses).expect("UPDATE");
        statuses[0]
    };
    let layer = |window, sublevel| WindowUpdate {
        window,
        move_to: None,
        show: Show::Keep,
        sublevel: Some(sublevel),
    };
    let below = Layer::Tile.sublevel();
    let mut c = Checks(0);

    let tb = sized(cid, t);
    let fb = sized(cid, f);
    println!(
        "T: pid {} window {t}; F: pid {} window {f}",
        tile.pid, float.pid
    );
    c.check(
        sublevel(cid, t) == 0 && sublevel(cid, f) == 0,
        "both start at sublevel 0",
    );

    // 1. Not managed: refused.
    dock.manage(&[float.pid]).expect("MANAGE");
    let status = update(&mut dock, layer(t, below));
    c.check(
        status == MoveStatus::Refused && sublevel(cid, t) == 0,
        &format!("a window of an app not managed is refused ({status:?})"),
    );

    // 2. T goes below. Once it is, every other app's window is in front of it too:
    // T goes where nothing but the desktop is at the point to click (`click_at`, a
    // point of T's upper left), and F over T's lower right.
    dock.manage(&[tile.pid, float.pid]).expect("MANAGE");
    let grab = CGPoint::new(30.0, tb.size.height * 0.2);
    let click_at = free_point(cid, &[t, f], grab, tb.size, fb.size);
    let origin = click_at.map_or(tb.origin, |p| CGPoint::new(p.x - grab.x, p.y - grab.y));
    let over = (
        origin.x + tb.size.width * 0.4,
        origin.y + tb.size.height * 0.4,
    );
    for (window, to) in [(t, (origin.x, origin.y)), (f, over)] {
        let status = update(
            &mut dock,
            WindowUpdate {
                window,
                move_to: Some(to),
                show: Show::Keep,
                sublevel: None,
            },
        );
        c.check(
            status == MoveStatus::Moved,
            &format!("{window} moved to {to:?} ({status:?})"),
        );
    }
    // T in front first, so that going below is what puts it behind F.
    let status = update(
        &mut dock,
        WindowUpdate {
            window: t,
            move_to: None,
            show: Show::Raise,
            sublevel: None,
        },
    );
    let until = Instant::now() + Duration::from_millis(300);
    while in_front(t, f) != Some(true) && Instant::now() < until {
        thread::sleep(Duration::from_millis(5));
    }
    c.check(
        in_front(t, f) == Some(true),
        &format!("T raised is in front of F ({status:?})"),
    );
    let status = update(&mut dock, layer(t, below));
    c.check(
        status == MoveStatus::Moved,
        &format!("T is given sublevel {below} ({status:?})"),
    );
    c.check(
        sublevel(cid, t) == below,
        &format!("T reads {}", sublevel(cid, t)),
    );
    c.check(in_front(f, t) == Some(true), "F is in front of T");

    // 3. Whatever raises T, F stays in front.
    let after = |c: &mut Checks, what: &str| {
        let (wrong, n) = watch(f, t);
        c.check(
            wrong == 0,
            &format!("{what}: F stays in front of T ({wrong} of {n} samples not)"),
        );
        c.check(
            sublevel(cid, t) == below,
            &format!("{what}: T keeps its sublevel ({})", sublevel(cid, t)),
        );
    };
    let status = update(
        &mut dock,
        WindowUpdate {
            window: t,
            move_to: None,
            show: Show::Raise,
            sublevel: None,
        },
    );
    c.check(
        status == MoveStatus::Moved,
        &format!("the bridge raises T ({status:?})"),
    );
    after(&mut c, "raised by the bridge");

    let focused = process::focus_window(tile.pid, t);
    c.check(focused.is_ok(), &format!("T focused ({focused:?})"));
    after(&mut c, "focused");

    match ax_window(tile.pid, t) {
        Some(w) => {
            let main = w.set_bool(ax::attr::main(), true);
            let raise = w.perform(ax::action::raise());
            c.check(
                main.is_ok() && raise.is_ok(),
                &format!("AXMain, AXRaise ({main:?}, {raise:?})"),
            );
            after(&mut c, "raised through AX");
        }
        None => c.check(false, "T's AX window"),
    }

    match click_at {
        Some(at) if skylight::window_at(cid, at, std::process::id() as i32) == Some(t) => {
            let back = input::pointer();
            click(at);
            if let Some(back) = back {
                // SAFETY: plain call.
                unsafe { CGWarpMouseCursorPosition(back) };
            }
            let front = NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .map(|a| a.processIdentifier());
            c.check(
                front == Some(tile.pid),
                &format!("the click went to T: its app is in front ({front:?})"),
            );
            after(&mut c, "clicked");
        }
        Some(at) => c.check(false, &format!("T is under the point to click {at:?}")),
        None => println!("skip click: no point where only the desktop is"),
    }

    // 4. T's app leaves: 0 only.
    dock.manage(&[float.pid]).expect("MANAGE");
    let status = update(&mut dock, layer(t, -5));
    c.check(
        status == MoveStatus::Refused && sublevel(cid, t) == below,
        &format!("once its app left, T cannot be given another sublevel ({status:?})"),
    );
    let status = update(&mut dock, layer(t, 0));
    c.check(
        status == MoveStatus::Moved && sublevel(cid, t) == 0,
        &format!(
            "but can be given 0 back ({status:?}, reads {})",
            sublevel(cid, t)
        ),
    );
    let status = update(&mut dock, layer(t, 0));
    c.check(
        status == MoveStatus::Refused,
        &format!("and only while the bridge has it below ({status:?})"),
    );

    // 5. Below again, then the connection closes.
    dock.manage(&[tile.pid, float.pid]).expect("MANAGE");
    update(&mut dock, layer(t, below));
    c.check(sublevel(cid, t) == below, "T below again");
    drop(dock);
    let until = Instant::now() + Duration::from_secs(1);
    while sublevel(cid, t) != 0 && Instant::now() < until {
        thread::sleep(Duration::from_millis(5));
    }
    c.check(
        sublevel(cid, t) == 0,
        &format!("the connection closed: T reads {}", sublevel(cid, t)),
    );
    let raised = ax_window(tile.pid, t).map(|w| w.perform(ax::action::raise()));
    thread::sleep(Duration::from_millis(100));
    c.check(
        matches!(raised, Some(Ok(()))) && in_front(t, f) == Some(true),
        "and raising T brings it in front of F",
    );

    drop((tile, float));
    if c.0 == 0 {
        println!("all checks passed");
    } else {
        println!("{} checks failed", c.0);
        std::process::exit(1);
    }
}
