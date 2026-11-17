//! Release probe: does dropping an overlay (`meguri_sys::overlay::Overlay`) take its
//! window out of WindowServer?
//!
//! Overlays are made in pairs on one connection, drawn, and dropped one after the
//! other; a window still listed by `CGWindowListCreate` 150 ms later stayed. Each
//! case is run on many pairs, as a window stays only now and then:
//! 1. dropped back to back;
//! 2. dropped 300 ms apart;
//! 3. both moved in one transaction of this process first;
//! 4. both shown elsewhere by the Dock bridge in one update first (skipped without
//!    the bridge of this build);
//! 5. both on screen (transparent, in a corner of the main display), dropped back to
//!    back: whether one that stays is still on screen.
//!
//! Only this process's overlays are touched: off screen, or transparent on screen
//! for a moment. Whatever stays goes with this process.
//!
//! usage: cargo run --example overlay_release

use meguri_dock::{BUILD_ID, DockClient, Show, WindowUpdate};
use meguri_sys::overlay::{Order, Overlays, Ring};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use std::{ffi::c_void, thread, time::Duration};

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
    fn CFRelease(object: *const c_void);
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCreate(option: u32, relative: u32) -> *const c_void;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CGRect;
}

/// `kCGWindowListOptionAll` and `kCGWindowListOptionOnScreenOnly`.
const ALL: u32 = 0;
const ON_SCREEN: u32 = 1;

/// The windows WindowServer lists (ids only).
fn listed(option: u32) -> Vec<u32> {
    // SAFETY: the array holds CGWindowID values; released once.
    unsafe {
        let list = CGWindowListCreate(option, 0);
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

const OFF: CGRect = CGRect::new(CGPoint::new(-2000.0, -2000.0), CGSize::new(100.0, 80.0));

fn ring(alpha: f64) -> Ring {
    Ring {
        rect: CGRect::new(CGPoint::new(1.0, 1.0), CGSize::new(98.0, 78.0)),
        radius: CGSize::new(9.0, 9.0),
        width: 1.0,
        color: [1.0, 1.0, 1.0, alpha],
    }
}

/// How many of the first and of the second of `n` pairs stayed (and of those, how
/// many are on screen).
struct Stayed {
    first: usize,
    second: usize,
    on_screen: usize,
    n: usize,
}

/// Makes `n` pairs at `frame`, each drawn, ordered in if `on`, then given `setup`,
/// and dropped `gap` apart.
fn pairs(
    overlays: &Overlays,
    n: usize,
    frame: CGRect,
    on: bool,
    gap: Duration,
    mut setup: impl FnMut([u32; 2]),
) -> Stayed {
    let mut s = Stayed {
        first: 0,
        second: 0,
        on_screen: 0,
        n,
    };
    for _ in 0..n {
        let pair = [(); 2].map(|_| overlays.create(frame, 1.0).expect("an overlay"));
        let ids = [pair[0].id(), pair[1].id()];
        for o in &pair {
            o.draw(ring(if on { 0.0 } else { 1.0 }));
        }
        if on && let Some(tx) = overlays.transaction() {
            for w in ids {
                tx.order(w, Order::Above, 0);
            }
            tx.commit();
            thread::sleep(Duration::from_millis(30));
        }
        setup(ids);
        let [a, b] = pair;
        drop(a);
        thread::sleep(gap);
        drop(b);
        thread::sleep(Duration::from_millis(150));
        let (all, shown) = (listed(ALL), listed(ON_SCREEN));
        s.first += all.contains(&ids[0]) as usize;
        s.second += all.contains(&ids[1]) as usize;
        s.on_screen += ids.iter().filter(|w| shown.contains(w)).count();
    }
    s
}

struct Checks(u32);

impl Checks {
    fn stayed(&mut self, what: &str, s: Stayed) {
        let ok = s.first + s.second == 0;
        println!(
            "{} {what}: stayed first {}/{n}, second {}/{n}, on screen {}",
            if ok { "ok  " } else { "FAIL" },
            s.first,
            s.second,
            s.on_screen,
            n = s.n,
        );
        if !ok {
            self.0 += 1;
        }
    }
}

fn main() {
    let overlays = Overlays::new().expect("a SkyLight connection");
    let mut c = Checks(0);
    let at_once = Duration::ZERO;

    c.stayed(
        "1. dropped back to back",
        pairs(&overlays, 100, OFF, false, at_once, |_| {}),
    );
    c.stayed(
        "2. dropped 300 ms apart",
        pairs(
            &overlays,
            30,
            OFF,
            false,
            Duration::from_millis(300),
            |_| {},
        ),
    );
    c.stayed(
        "3. moved together by this process first",
        pairs(&overlays, 30, OFF, false, at_once, |ids| {
            if let Some(tx) = overlays.transaction() {
                for w in ids {
                    tx.move_to(w, CGPoint::new(-2100.0, -2100.0));
                }
                tx.commit();
            }
        }),
    );

    let bridge = DockClient::connect()
        .ok()
        .filter(|d| d.hello().build_id == BUILD_ID && d.hello().can_update());
    match bridge {
        Some(mut dock) => {
            dock.manage(&[std::process::id() as i32]).expect("MANAGE");
            let show = Show::At {
                x: -2200.0,
                y: -2200.0,
                width: 200.0,
                height: 160.0,
            };
            let mut statuses = Vec::new();
            c.stayed(
                "4. shown together by the bridge first",
                pairs(&overlays, 30, OFF, false, at_once, |ids| {
                    let updates = ids.map(|window| WindowUpdate {
                        window,
                        move_to: None,
                        show,
                        sublevel: None,
                    });
                    dock.update(&updates, false, &mut statuses).expect("UPDATE");
                }),
            );
        }
        None => println!("skip 4. no Dock bridge of this build (`meguriwm dock inject`)"),
    }

    // SAFETY: a plain call.
    let d = unsafe { CGDisplayBounds(CGMainDisplayID()) };
    let corner = CGRect::new(
        CGPoint::new(
            d.origin.x + d.size.width - OFF.size.width,
            d.origin.y + d.size.height - OFF.size.height,
        ),
        OFF.size,
    );
    c.stayed(
        "5. on screen, dropped back to back",
        pairs(&overlays, 30, corner, true, at_once, |_| {}),
    );

    if c.0 > 0 {
        eprintln!("{} checks failed", c.0);
        std::process::exit(1);
    }
}
