//! Border probe: can this process draw a border around another app's window, stack
//! it right above that window, let clicks through it, and have the Dock bridge move
//! and show it together with the window?
//!
//! On the fixture's one window:
//! 1. read its corner radius from WindowServer;
//! 2. draw a ring in an overlay of this process (`meguri_sys::overlay`) around it
//!    and order the overlay right above it, at its level;
//! 3. hit-test points inside the window and on the ring (informational:
//!    `SLSFindWindowAndOwner` skips this process's own windows, also opaque ones
//!    without the event tag, so it cannot tell whether clicks pass through);
//! 4. move both in one bridge transaction, show both elsewhere so that the ring stays
//!    around the window's look, and reset both;
//! 5. time creating, drawing and reshaping overlays of several sizes (ordered out);
//! 6. try an ordering group with the window (informational).
//!
//! Only the fixture's window and this process's overlays are touched; the fixture
//! ends where it started. Needs the Dock bridge of this build (`meguriwm dock inject`).
//!
//! usage: cargo run --example border -- <MeguriFixture binary>

#[path = "common/fixture.rs"]
mod fixture;

use fixture::{Fixture, rect};
use meguri_dock::{DockClient, MoveStatus, Show, WindowUpdate};
use meguri_sys::{
    overlay::{Order, Overlays, Ring, outset},
    skylight::{self, ConnectionId},
};
use objc2_app_kit::NSScreen;
use objc2_core_foundation::{CGAffineTransform, CGPoint, CGRect, CGSize};
use objc2_foundation::MainThreadMarker;
use std::{
    ffi::c_void,
    thread,
    time::{Duration, Instant},
};

const BORDER: f64 = 1.0;
const TAG_EVENTS: u64 = 1 << 9;

#[link(name = "SkyLight", kind = "framework")]
unsafe extern "C" {
    fn SLSWindowQueryWindows(
        cid: ConnectionId,
        windows: *const c_void,
        flags: u32,
    ) -> *const c_void;
    fn SLSWindowQueryResultCopyWindows(query: *const c_void) -> *const c_void;
    fn SLSWindowIteratorGetCount(iterator: *const c_void) -> i32;
    fn SLSWindowIteratorAdvance(iterator: *const c_void) -> bool;
    fn SLSFindWindowAndOwner(
        cid: ConnectionId,
        zero: i32,
        one: i32,
        also_zero: i32,
        point: *const CGPoint,
        window_point: *mut CGPoint,
        wid: *mut u32,
        owner: *mut ConnectionId,
    ) -> i32;
    fn SLSSetWindowTags(cid: ConnectionId, wid: u32, tags: *const u64, size: i32) -> i32;
    fn SLSClearWindowTags(cid: ConnectionId, wid: u32, tags: *const u64, size: i32) -> i32;
    fn SLSAddWindowToWindowOrderingGroup(
        cid: ConnectionId,
        parent: u32,
        child: u32,
        order: i32,
    ) -> i32;
}

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const std::ffi::c_char) -> *mut c_void;
}
/// `RTLD_DEFAULT`.
const DEFAULT: *mut c_void = -2isize as *mut c_void;

type Radii = unsafe extern "C" fn(*const c_void) -> *const c_void;

/// An iterator getter that SkyLight exports but the SDK's link stub lacks
/// (JankyBorders looks `SLSWindowIteratorGetCornerRadii` up the same way).
fn radii_getter(name: &std::ffi::CStr) -> Option<Radii> {
    // SAFETY: looking up a symbol; the signature is JankyBorders'.
    let f = unsafe { dlsym(DEFAULT, name.as_ptr()) };
    // SAFETY: a function of this signature when found.
    (!f.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, Radii>(f) })
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayCreate(
        allocator: *const c_void,
        values: *const *const c_void,
        count: isize,
        callbacks: *const c_void,
    ) -> *const c_void;
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
    fn CFNumberCreate(allocator: *const c_void, kind: isize, value: *const c_void)
    -> *const c_void;
    fn CFNumberGetValue(number: *const c_void, kind: isize, value: *mut c_void) -> bool;
    fn CFGetTypeID(object: *const c_void) -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFRelease(object: *const c_void);
    fn CFGetRetainCount(object: *const c_void) -> isize;
    static kCFTypeArrayCallBacks: c_void;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCreate(option: u32, relative: u32) -> *const c_void;
}

const SINT32: isize = 3;
const FLOAT64: isize = 13;

/// The numbers in a CFArray of CFNumbers, or a description of what it is instead.
fn numbers(array: *const c_void) -> Result<Vec<f64>, String> {
    if array.is_null() {
        return Err("NULL".into());
    }
    // SAFETY: a CF object; read only after checking its type.
    unsafe {
        if CFGetTypeID(array) != CFArrayGetTypeID() {
            return Err(format!("CF type {}", CFGetTypeID(array)));
        }
        (0..CFArrayGetCount(array))
            .map(|i| {
                let n = CFArrayGetValueAtIndex(array, i);
                if CFGetTypeID(n) != CFNumberGetTypeID() {
                    return Err(format!("element CF type {}", CFGetTypeID(n)));
                }
                let mut v = 0.0f64;
                CFNumberGetValue(n, FLOAT64, (&mut v as *mut f64).cast());
                Ok(v)
            })
            .collect()
    }
}

/// The corner radii WindowServer has for `wid`: as set, and as resolved.
fn corner_radii(
    cid: ConnectionId,
    wid: u32,
) -> (Result<Vec<f64>, String>, Result<Vec<f64>, String>) {
    // SAFETY: every CF object is created here and released once; the iterator is read
    // only while it holds a record. The radii arrays follow the Copy rule (JankyBorders
    // releases them).
    unsafe {
        let id = wid as i32;
        let number = CFNumberCreate(std::ptr::null(), SINT32, (&id as *const i32).cast());
        let array = CFArrayCreate(std::ptr::null(), &number, 1, &kCFTypeArrayCallBacks);
        let query = SLSWindowQueryWindows(cid, array, 0);
        let iterator = SLSWindowQueryResultCopyWindows(query);
        let mut out = (Err("no record".into()), Err("no record".into()));
        if SLSWindowIteratorGetCount(iterator) == 1 && SLSWindowIteratorAdvance(iterator) {
            let read = |name| radii_getter(name).map_or(std::ptr::null(), |f| f(iterator));
            let set = read(c"SLSWindowIteratorGetCornerRadii");
            let resolved = read(c"SLSWindowIteratorGetResolvedCornerRadii");
            out = (numbers(set), numbers(resolved));
            // Who owns the arrays: a second call that returns the same array with one
            // more reference hands out a reference per call (the Copy rule), which
            // the caller releases (JankyBorders does).
            for (name, first) in [
                (c"SLSWindowIteratorGetCornerRadii", set),
                (c"SLSWindowIteratorGetResolvedCornerRadii", resolved),
            ] {
                if first.is_null() {
                    continue;
                }
                let before = CFGetRetainCount(first);
                let again = read(name);
                println!(
                    "{}: same array again {}, references {before} then {}",
                    name.to_string_lossy(),
                    again == first,
                    CFGetRetainCount(first)
                );
                if !again.is_null() {
                    CFRelease(again);
                }
            }
            for a in [set, resolved] {
                if !a.is_null() {
                    CFRelease(a);
                }
            }
        }
        for o in [iterator, query, array, number] {
            CFRelease(o);
        }
        out
    }
}

/// On-screen windows, front to back (ids only).
fn on_screen_order() -> Vec<u32> {
    // SAFETY: the array holds CGWindowID values; released once.
    unsafe {
        let list = CGWindowListCreate(1, 0);
        if list.is_null() {
            return Vec::new();
        }
        let out = (0..CFArrayGetCount(list))
            .map(|i| CFArrayGetValueAtIndex(list, i) as usize as u32)
            .collect();
        CFRelease(list);
        out
    }
}

/// The window that takes a click at `p`, and its connection.
fn hit(cid: ConnectionId, p: CGPoint) -> (u32, ConnectionId) {
    let (mut wid, mut owner, mut local) = (0, 0, CGPoint::ZERO);
    // SAFETY: valid pointers (yabai's signature).
    unsafe { SLSFindWindowAndOwner(cid, 0, 1, 0, &p, &mut local, &mut wid, &mut owner) };
    (wid, owner)
}

fn server_frame(cid: ConnectionId, wid: u32) -> CGRect {
    skylight::query_windows(cid, &[wid], 0)
        .and_then(|q| q.records.first().map(|r| r.bounds))
        .expect("read the window")
}

fn level(cid: ConnectionId, wid: u32) -> i32 {
    skylight::query_windows(cid, &[wid], 0)
        .and_then(|q| q.records.first().map(|r| r.level))
        .expect("read the window")
}

fn same(a: CGRect, b: CGRect) -> bool {
    (a.origin.x - b.origin.x).abs() <= 0.5
        && (a.origin.y - b.origin.y).abs() <= 0.5
        && (a.size.width - b.size.width).abs() <= 0.5
        && (a.size.height - b.size.height).abs() <= 0.5
}

fn show(v: CGRect) -> Show {
    Show::At {
        x: v.origin.x,
        y: v.origin.y,
        width: v.size.width,
        height: v.size.height,
    }
}

/// Where a border overlay of a window of `size`, grown by `by` on every side, must be
/// shown so that the window's edge falls on the edge of `visual`.
fn around(visual: CGRect, size: CGSize, by: f64) -> CGRect {
    let (kx, ky) = (
        visual.size.width / size.width,
        visual.size.height / size.height,
    );
    rect(
        visual.origin.x - by * kx,
        visual.origin.y - by * ky,
        visual.size.width + 2.0 * by * kx,
        visual.size.height + 2.0 * by * ky,
    )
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

fn p50(mut v: Vec<Duration>) -> f64 {
    v.sort();
    v[v.len() / 2].as_secs_f64() * 1e3
}

fn main() {
    let binary = std::env::args()
        .nth(1)
        .expect("usage: border <MeguriFixture binary>");
    let mtm = MainThreadMarker::new().expect("main thread");
    let scale = NSScreen::mainScreen(mtm).map_or(1.0, |s| s.backingScaleFactor());
    let cid = skylight::main_connection();
    let fixture = Fixture::start(&binary);
    let wid = fixture.wid;
    let mut dock = DockClient::connect().expect("Dock bridge (run `meguriwm dock inject`)");
    assert!(
        dock.info().expect("HELLO").can_update(),
        "payload cannot update"
    );
    let own = std::process::id() as i32;
    dock.manage(&[fixture.pid, own]).expect("MANAGE");
    let mut c = Checks(0);
    let until = Instant::now() + Duration::from_secs(3);
    let b0 = loop {
        let b = server_frame(cid, wid);
        if b.size.width > 0.0 && b.size.height > 0.0 {
            break b;
        }
        assert!(Instant::now() < until, "the fixture window has no size");
        thread::sleep(Duration::from_millis(20));
    };
    println!(
        "fixture window {wid} at {},{} {}x{}, level {}, display scale {scale}",
        b0.origin.x,
        b0.origin.y,
        b0.size.width,
        b0.size.height,
        level(cid, wid)
    );

    // 1. Corner radius.
    let (set, resolved) = corner_radii(cid, wid);
    println!("corner radii: set {set:?}, resolved {resolved:?}");
    let radius = set
        .as_ref()
        .ok()
        .and_then(|v| v.first().copied())
        .filter(|r| *r > 0.0);
    c.check(radius.is_some(), "the window has a corner radius");
    let radius = radius.unwrap_or(0.0);

    // 2. An overlay with a ring around the window, right above it.
    let overlays = Overlays::new().expect("overlay connection");
    let frame = outset(b0, BORDER);
    let begin = Instant::now();
    let mut ov = overlays.create(frame, scale).expect("overlay");
    let created = begin.elapsed();
    let ring = |size: CGSize, color| Ring {
        rect: outset(
            rect(
                BORDER,
                BORDER,
                size.width - 2.0 * BORDER,
                size.height - 2.0 * BORDER,
            ),
            BORDER / 2.0,
        ),
        radius: CGSize::new(radius + BORDER / 2.0, radius + BORDER / 2.0),
        width: BORDER,
        color,
    };
    let begin = Instant::now();
    ov.draw(ring(frame.size, [1.0, 1.0, 1.0, 1.0]));
    let drawn = begin.elapsed();
    println!(
        "overlay {} created in {:.3}ms, drawn in {:.3}ms",
        ov.id(),
        created.as_secs_f64() * 1e3,
        drawn.as_secs_f64() * 1e3
    );
    let tx = overlays.transaction().expect("transaction");
    tx.set_level(ov.id(), level(cid, wid));
    tx.order(ov.id(), Order::Above, wid);
    tx.commit();
    thread::sleep(Duration::from_millis(100));
    let order = on_screen_order();
    let (i_ov, i_win) = (
        order.iter().position(|w| *w == ov.id()),
        order.iter().position(|w| *w == wid),
    );
    c.check(
        matches!((i_ov, i_win), (Some(a), Some(b)) if a + 1 == b),
        &format!("the overlay is right above the window (on-screen index {i_ov:?} and {i_win:?})"),
    );
    c.check(
        level(cid, ov.id()) == level(cid, wid),
        "the overlay is at the window's level",
    );
    c.check(
        same(server_frame(cid, ov.id()), frame),
        "the overlay frames the window",
    );

    // 3. Clicks go through the overlay.
    let inside = CGPoint::new(
        b0.origin.x + b0.size.width / 2.0,
        b0.origin.y + b0.size.height / 2.0,
    );
    let on_ring = CGPoint::new(b0.origin.x - BORDER / 2.0, inside.y);
    let at_inside = hit(cid, inside);
    let at_ring = hit(cid, on_ring);
    println!(
        "hit test: inside {} (window {wid}), on the ring {} (overlay {})",
        at_inside.0,
        at_ring.0,
        ov.id()
    );
    c.check(at_inside.0 == wid, "a click inside the window reaches it");
    // SAFETY: our own window; the tag is set back right after.
    unsafe { SLSClearWindowTags(overlays.connection(), ov.id(), &TAG_EVENTS, 64) };
    thread::sleep(Duration::from_millis(50));
    let without = hit(cid, inside);
    // SAFETY: as above.
    unsafe { SLSSetWindowTags(overlays.connection(), ov.id(), &TAG_EVENTS, 64) };
    thread::sleep(Duration::from_millis(50));
    // An opaque patch over the window, with and without the event tag.
    let patch_frame = rect(inside.x - 20.0, inside.y - 20.0, 40.0, 40.0);
    let patch = overlays.create(patch_frame, scale).expect("overlay");
    patch.draw(Ring {
        rect: rect(10.0, 10.0, 20.0, 20.0),
        radius: CGSize::ZERO,
        width: 20.0,
        color: [1.0, 0.0, 0.0, 1.0],
    });
    let tx = overlays.transaction().expect("transaction");
    tx.set_level(patch.id(), level(cid, wid));
    tx.order(patch.id(), Order::Above, ov.id());
    tx.commit();
    thread::sleep(Duration::from_millis(50));
    let with_tag = hit(cid, inside);
    // SAFETY: our own window.
    unsafe { SLSClearWindowTags(overlays.connection(), patch.id(), &TAG_EVENTS, 64) };
    thread::sleep(Duration::from_millis(50));
    let without_tag = hit(cid, inside);
    println!(
        "info hit test skips our own windows: overlay without the event tag {}, opaque \
         patch {} with the tag {}, without {} (all {wid} when skipped)",
        without.0,
        patch.id(),
        with_tag.0,
        without_tag.0
    );
    drop(patch);

    // 4. Moved and shown together by the bridge.
    let mut statuses = Vec::new();
    let to = CGPoint::new(b0.origin.x - 90.0, b0.origin.y - 40.0);
    let updates = [
        WindowUpdate {
            window: wid,
            move_to: Some((to.x, to.y)),
            show: Show::Keep,
            sublevel: None,
        },
        WindowUpdate {
            window: ov.id(),
            move_to: Some((to.x - BORDER, to.y - BORDER)),
            show: Show::Keep,
            sublevel: None,
        },
    ];
    dock.update(&updates, true, &mut statuses).expect("UPDATE");
    c.check(
        statuses == [MoveStatus::Moved; 2],
        &format!("move both: {statuses:?}"),
    );
    let moved = server_frame(cid, wid);
    let ov_moved = server_frame(cid, ov.id());
    c.check(
        same(ov_moved, outset(moved, BORDER)),
        "move both: the overlay still frames the window",
    );
    c.check(
        matches!(on_screen_order().iter().position(|w| *w == ov.id()), Some(i) if on_screen_order().get(i + 1) == Some(&wid)),
        "move both: still right above it",
    );
    let visual = rect(
        moved.origin.x + 150.0,
        moved.origin.y + 70.0,
        moved.size.width * 0.7,
        moved.size.height * 0.8,
    );
    let ov_visual = around(visual, moved.size, BORDER);
    let updates = [
        WindowUpdate {
            window: wid,
            move_to: None,
            show: show(visual),
            sublevel: None,
        },
        WindowUpdate {
            window: ov.id(),
            move_to: None,
            show: show(ov_visual),
            sublevel: None,
        },
    ];
    dock.update(&updates, false, &mut statuses).expect("UPDATE");
    c.check(
        statuses == [MoveStatus::Moved; 2],
        &format!("show both: {statuses:?}"),
    );
    let tw = skylight::window_transform(cid, wid).expect("transform");
    let to_ = skylight::window_transform(cid, ov.id()).expect("transform");
    // The window's corners and the ring's inner corners map to the same screen points.
    let back = |t: CGAffineTransform, p: CGPoint| {
        // Screen = (window - t) / scale, for a scale-and-translate transform.
        CGPoint::new((p.x - t.tx) / t.a, (p.y - t.ty) / t.d)
    };
    let corners = [
        (CGPoint::ZERO, CGPoint::new(BORDER, BORDER)),
        (
            CGPoint::new(moved.size.width, moved.size.height),
            CGPoint::new(moved.size.width + BORDER, moved.size.height + BORDER),
        ),
    ];
    let off = corners
        .iter()
        .map(|(w, o)| {
            let (a, b) = (back(tw, *w), back(to_, *o));
            (a.x - b.x).abs().max((a.y - b.y).abs())
        })
        .fold(0.0f64, f64::max);
    c.check(
        off <= 0.01 && (tw.a - to_.a).abs() < 1e-6 && (tw.d - to_.d).abs() < 1e-6,
        &format!("show both: the ring stays on the window's edge, at its scale (off by {off:.4})"),
    );
    let resets = [
        WindowUpdate {
            window: wid,
            move_to: None,
            show: Show::Reset,
            sublevel: None,
        },
        WindowUpdate {
            window: ov.id(),
            move_to: None,
            show: Show::Reset,
            sublevel: None,
        },
    ];
    dock.update(&resets, false, &mut statuses).expect("UPDATE");
    c.check(
        statuses == [MoveStatus::Moved; 2],
        &format!("reset both: {statuses:?}"),
    );
    let natural = |t: CGAffineTransform, r: CGRect| {
        (t.a - 1.0).abs() < 1e-6
            && (t.d - 1.0).abs() < 1e-6
            && (t.tx + r.origin.x).abs() <= 0.5
            && (t.ty + r.origin.y).abs() <= 0.5
    };
    c.check(
        natural(skylight::window_transform(cid, wid).unwrap(), moved)
            && natural(skylight::window_transform(cid, ov.id()).unwrap(), ov_moved),
        "reset both: each at its own frame",
    );
    let back_home = [
        WindowUpdate {
            window: wid,
            move_to: Some((b0.origin.x, b0.origin.y)),
            show: Show::Keep,
            sublevel: None,
        },
        WindowUpdate {
            window: ov.id(),
            move_to: Some((b0.origin.x - BORDER, b0.origin.y - BORDER)),
            show: Show::Keep,
            sublevel: None,
        },
    ];
    dock.update(&back_home, true, &mut statuses)
        .expect("UPDATE");
    // The overlay's own record of where it is, after the bridge moved it.
    let _ = ov.reshape(frame);

    // 5. Costs, on overlays that stay ordered out.
    for (w, h) in [(800.0, 600.0), (1712.0, 1424.0), (3424.0, 1424.0)] {
        let (mut create, mut draw, mut reshape, mut redraw, mut recolor) =
            (vec![], vec![], vec![], vec![], vec![]);
        for i in 0..20 {
            let f = rect(-4000.0, -4000.0, w, h);
            let t = Instant::now();
            let mut o = overlays.create(f, scale).expect("overlay");
            create.push(t.elapsed());
            let t = Instant::now();
            o.draw(ring(f.size, [1.0, 1.0, 1.0, 1.0]));
            draw.push(t.elapsed());
            let g = rect(-4000.0, -4000.0, w - 10.0 - i as f64, h - 10.0);
            let t = Instant::now();
            {
                let _hold = overlays.hold_updates();
                o.reshape(g);
                o.draw(ring(g.size, [1.0, 1.0, 1.0, 1.0]));
            }
            reshape.push(t.elapsed());
            let t = Instant::now();
            o.draw(ring(g.size, [0.27, 0.27, 0.27, 1.0]));
            redraw.push(t.elapsed());
            let t = Instant::now();
            o.redraw(
                ring(g.size, [1.0, 1.0, 1.0, 1.0]),
                ring(g.size, [0.27, 0.27, 0.27, 1.0]),
            );
            recolor.push(t.elapsed());
        }
        println!(
            "{w}x{h}: create p50 {:.3}ms, draw {:.3}ms, reshape and draw {:.3}ms, \
             redraw {:.3}ms, recolor (band only) {:.3}ms",
            p50(create),
            p50(draw),
            p50(reshape),
            p50(redraw),
            p50(recolor)
        );
    }

    // 5b. Costs on screen: the overlay around the fixture, grown and shrunk by a
    // point each time, with and without holding back screen updates.
    let mut ov = ov;
    let sized = |i: usize| {
        let g = outset(frame, (i % 2) as f64);
        (g, ring(g.size, [1.0, 1.0, 1.0, 1.0]))
    };
    let mut timings: Vec<(&str, Vec<Duration>)> = Vec::new();
    for (name, hold, tx_inside) in [
        ("reshape, draw, move", false, false),
        ("held: reshape, draw; then move", true, false),
        ("held: reshape, draw, move", true, true),
    ] {
        let mut v = Vec::new();
        for i in 0..20 {
            let (g, r) = sized(i);
            let t = Instant::now();
            let held = hold.then(|| overlays.hold_updates());
            ov.reshape(g);
            ov.draw(r);
            let tx = overlays.transaction().expect("transaction");
            tx.move_to(ov.id(), g.origin);
            tx.reset_transform(ov.id(), g);
            if tx_inside {
                tx.commit();
                drop(held);
            } else {
                drop(held);
                tx.commit();
            }
            v.push(t.elapsed());
            thread::sleep(Duration::from_millis(10));
        }
        timings.push((name, v));
    }
    let mut v = Vec::new();
    for i in 0..20 {
        let t = Instant::now();
        drop(overlays.hold_updates());
        v.push(t.elapsed());
        let _ = i;
        thread::sleep(Duration::from_millis(10));
    }
    timings.push(("hold alone", v));
    let (g, _) = sized(0);
    ov.reshape(g);
    for (name, band) in [("draw", false), ("recolor (band only)", true)] {
        let mut v = Vec::new();
        for i in 0..20 {
            let gray = if i % 2 == 0 { 1.0 } else { 0.27 };
            let r = ring(g.size, [gray, gray, gray, 1.0]);
            let t = Instant::now();
            if band {
                ov.redraw(r, r);
            } else {
                ov.draw(r);
            }
            v.push(t.elapsed());
            thread::sleep(Duration::from_millis(10));
        }
        timings.push((name, v));
    }
    let mut v = Vec::new();
    for i in 0..20 {
        let (g, _) = sized(i);
        let t = Instant::now();
        let tx = overlays.transaction().expect("transaction");
        tx.move_to(ov.id(), g.origin);
        tx.reset_transform(ov.id(), g);
        tx.commit();
        v.push(t.elapsed());
        thread::sleep(Duration::from_millis(10));
    }
    timings.push(("move", v));
    for (name, v) in timings {
        let mut sorted = v.clone();
        sorted.sort();
        println!(
            "on screen, {name}: p50 {:.3}ms, max {:.3}ms",
            p50(v),
            sorted.last().map_or(0.0, |d| d.as_secs_f64() * 1000.0)
        );
    }
    let (g, r) = sized(0);
    ov.reshape(g);
    ov.draw(r);

    // 6. Ordering group (informational).
    let g = overlays.create(frame, scale).expect("overlay");
    g.draw(ring(frame.size, [0.27, 0.27, 0.27, 1.0]));
    // SAFETY: our own overlay, the fixture's window as the parent.
    let rc = unsafe {
        SLSAddWindowToWindowOrderingGroup(overlays.connection(), wid, g.id(), Order::Above as i32)
    };
    let gb = server_frame(cid, g.id());
    dock.update(
        &[WindowUpdate {
            window: wid,
            move_to: Some((b0.origin.x - 30.0, b0.origin.y)),
            show: Show::Keep,
            sublevel: None,
        }],
        true,
        &mut statuses,
    )
    .expect("UPDATE");
    let ga = server_frame(cid, g.id());
    println!(
        "ordering group from this connection: rc {rc}; moving the window moved the overlay by {}",
        ga.origin.x - gb.origin.x
    );
    drop(g);
    dock.update(&back_home[..1], true, &mut statuses)
        .expect("UPDATE");
    c.check(
        same(server_frame(cid, wid), b0),
        "the window ends where it started",
    );
    drop(ov);
    drop(overlays);
    if c.0 > 0 {
        eprintln!("{} checks failed", c.0);
        drop(fixture);
        std::process::exit(1);
    }
}
