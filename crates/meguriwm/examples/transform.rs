//! M3 probe: can the Dock bridge show a window elsewhere without moving it, and give
//! it its own transform back?
//!
//! On the fixture's one window, through `UPDATE`:
//! 1. show it at another rectangle: the transform changes, the bounds do not;
//! 2. move it and keep showing it where it was, in one transaction;
//! 3. reset it: the transform of its new origin;
//! 4. run a motion like `run` does (move and show where it was, then one show per
//!    frame at 144 Hz, then a reset) and time the round trips;
//! 5. show it elsewhere on a second connection and close that: the bridge resets it.
//!
//! The transform is read with `SLSGetWindowTransform` on this process's connection,
//! which reads what WindowServer applies (it reads the same on every connection).
//! Only the fixture's window is touched; it ends where it started, at its own
//! transform. Needs the Dock bridge of this build (`meguriwm dock inject`).
//!
//! usage: cargo run --example transform -- <MeguriFixture binary> [frames]

#[path = "common/fixture.rs"]
mod fixture;

use fixture::{Fixture, rect};
use meguri_dock::{DockClient, MoveStatus, Show, WindowUpdate};
use meguri_sys::skylight::{self, ConnectionId};
use objc2_core_foundation::{CGAffineTransform, CGRect, CGSize};
use std::{
    thread,
    time::{Duration, Instant},
};

/// One frame at 144 Hz.
const FRAME: Duration = Duration::from_micros(6944);

fn server_frame(cid: ConnectionId, wid: u32) -> CGRect {
    skylight::query_windows(cid, &[wid], 0)
        .and_then(|q| q.records.first().map(|r| r.bounds))
        .expect("read the fixture window")
}

fn transform(cid: ConnectionId, wid: u32) -> CGAffineTransform {
    skylight::window_transform(cid, wid).expect("read the fixture window's transform")
}

/// The transform of a window shown at its own bounds `b`.
fn own(b: CGRect) -> [f64; 6] {
    [1.0, 0.0, 0.0, 1.0, -b.origin.x, -b.origin.y]
}

/// The transform that shows a window of `size` at `v`.
fn shown_at(v: CGRect, size: CGSize) -> [f64; 6] {
    let sx = size.width / v.size.width;
    let sy = size.height / v.size.height;
    [sx, 0.0, 0.0, sy, -v.origin.x * sx, -v.origin.y * sy]
}

fn matches(t: CGAffineTransform, want: [f64; 6]) -> bool {
    let got = [t.a, t.b, t.c, t.d, t.tx, t.ty];
    got.iter()
        .zip(want)
        .enumerate()
        .all(|(i, (g, w))| (g - w).abs() <= if i < 4 { 1e-3 } else { 0.5 })
}

fn same_origin(a: CGRect, x: f64, y: f64) -> bool {
    (a.origin.x - x).abs() <= 1.0 && (a.origin.y - y).abs() <= 1.0
}

fn same(a: CGRect, b: CGRect) -> bool {
    same_origin(a, b.origin.x, b.origin.y)
        && (a.size.width - b.size.width).abs() <= 1.0
        && (a.size.height - b.size.height).abs() <= 1.0
}

fn at(v: CGRect) -> Show {
    Show::At {
        x: v.origin.x,
        y: v.origin.y,
        width: v.size.width,
        height: v.size.height,
    }
}

fn lerp(a: CGRect, b: CGRect, k: f64) -> CGRect {
    rect(
        a.origin.x + (b.origin.x - a.origin.x) * k,
        a.origin.y + (b.origin.y - a.origin.y) * k,
        a.size.width + (b.size.width - a.size.width) * k,
        a.size.height + (b.size.height - a.size.height) * k,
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

fn percentile(sorted: &[Duration], p: f64) -> f64 {
    let i = ((sorted.len() as f64 * p).ceil() as usize).clamp(1, sorted.len()) - 1;
    sorted[i].as_secs_f64() * 1e3
}

fn main() {
    let mut args = std::env::args().skip(1);
    let binary = args
        .next()
        .expect("usage: transform <MeguriFixture binary> [frames]");
    let frames: usize = args.next().map_or(115, |n| n.parse().expect("frames"));
    let cid = skylight::main_connection();
    let fixture = Fixture::start(&binary);
    let wid = fixture.wid;
    let mut dock = DockClient::connect().expect("Dock bridge (run `meguriwm dock inject`)");
    assert!(
        dock.info().expect("HELLO").can_update(),
        "payload cannot update"
    );
    dock.manage(&[fixture.pid]).expect("MANAGE");
    let mut statuses = Vec::new();
    let mut update = |dock: &mut DockClient, u: WindowUpdate, verify: bool| {
        dock.update(&[u], verify, &mut statuses).expect("UPDATE");
        statuses[0]
    };
    let mut c = Checks(0);
    // The fixture reports its window before WindowServer has its frame.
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
        "fixture pid {} window {wid} at {},{} {}x{}",
        fixture.pid, b0.origin.x, b0.origin.y, b0.size.width, b0.size.height
    );
    c.check(
        matches(transform(cid, wid), own(b0)),
        "starts with the transform of its own bounds",
    );

    // 1. Shown elsewhere: only the transform changes.
    let v = rect(
        b0.origin.x + 120.0,
        b0.origin.y + 60.0,
        b0.size.width * 0.8,
        b0.size.height * 0.8,
    );
    let status = update(
        &mut dock,
        WindowUpdate {
            window: wid,
            move_to: None,
            show: at(v),
            sublevel: None,
        },
        false,
    );
    c.check(
        status == MoveStatus::Moved,
        &format!("show: status {status:?}"),
    );
    c.check(
        matches(transform(cid, wid), shown_at(v, b0.size)),
        "show: the transform maps the window onto the rectangle",
    );
    c.check(
        same(server_frame(cid, wid), b0),
        "show: the bounds stay where they were",
    );

    // 2. Moved and still shown where it was.
    let (mx, my) = (b0.origin.x - 90.0, b0.origin.y - 40.0);
    let status = update(
        &mut dock,
        WindowUpdate {
            window: wid,
            move_to: Some((mx, my)),
            show: at(v),
            sublevel: None,
        },
        true,
    );
    c.check(
        status == MoveStatus::Moved,
        &format!("move and show: verified ({status:?})"),
    );
    c.check(
        same_origin(server_frame(cid, wid), mx, my),
        "move and show: the bounds moved",
    );
    c.check(
        matches(transform(cid, wid), shown_at(v, b0.size)),
        "move and show: still shown at the rectangle (moves before transforms)",
    );

    // 3. Reset: the transform of the new origin.
    let reset = WindowUpdate {
        window: wid,
        move_to: None,
        show: Show::Reset,
        sublevel: None,
    };
    let status = update(&mut dock, reset, false);
    c.check(
        status == MoveStatus::Moved,
        &format!("reset: status {status:?}"),
    );
    let moved = server_frame(cid, wid);
    c.check(
        matches(transform(cid, wid), own(moved)),
        "reset: the transform of its own bounds",
    );

    // 4. A motion as `run` makes one, back to where the window started.
    let from = moved;
    let status = update(
        &mut dock,
        WindowUpdate {
            window: wid,
            move_to: Some((b0.origin.x, b0.origin.y)),
            show: at(from),
            sublevel: None,
        },
        true,
    );
    c.check(
        status == MoveStatus::Moved,
        &format!("motion: first update verified ({status:?})"),
    );
    let mut rtt = Vec::with_capacity(frames);
    let mut wrong = 0;
    let start = Instant::now();
    for i in 1..=frames {
        let due = start + FRAME * i as u32;
        thread::sleep(due.saturating_duration_since(Instant::now()));
        let visual = lerp(from, b0, i as f64 / frames as f64);
        let begin = Instant::now();
        let status = update(
            &mut dock,
            WindowUpdate {
                window: wid,
                move_to: None,
                show: at(visual),
                sublevel: None,
            },
            false,
        );
        rtt.push(begin.elapsed());
        if status != MoveStatus::Moved {
            wrong += 1;
        }
    }
    c.check(wrong == 0, "motion: every frame shown");
    c.check(
        matches(transform(cid, wid), shown_at(b0, b0.size)),
        "motion: the last frame shows the window at its bounds",
    );
    c.check(
        update(&mut dock, reset, false) == MoveStatus::Moved,
        "motion: reset",
    );
    c.check(
        matches(transform(cid, wid), own(b0)) && same(server_frame(cid, wid), b0),
        "motion: back at its own bounds and transform",
    );
    rtt.sort();
    println!(
        "frame update round trip (1 window): n={} p50={:.3}ms p95={:.3}ms max={:.3}ms",
        rtt.len(),
        percentile(&rtt, 0.5),
        percentile(&rtt, 0.95),
        percentile(&rtt, 1.0)
    );

    // 5. A connection that goes away has its windows reset by the bridge.
    let mut second = DockClient::connect().expect("second connection");
    second.manage(&[fixture.pid]).expect("MANAGE");
    let status = update(
        &mut second,
        WindowUpdate {
            window: wid,
            move_to: None,
            show: at(v),
            sublevel: None,
        },
        false,
    );
    c.check(
        status == MoveStatus::Moved && matches(transform(cid, wid), shown_at(v, b0.size)),
        "closing: shown elsewhere on a second connection",
    );
    drop(second);
    let closed = Instant::now();
    let restored = loop {
        if matches(transform(cid, wid), own(b0)) {
            break Some(closed.elapsed());
        }
        if closed.elapsed() > Duration::from_secs(2) {
            break None;
        }
        thread::sleep(Duration::from_millis(1));
    };
    c.check(restored.is_some(), "closing: the bridge reset the window");
    if let Some(t) = restored {
        println!(
            "reset after the connection closed: {:.1}ms",
            t.as_secs_f64() * 1e3
        );
    }
    c.check(
        same(server_frame(cid, wid), b0),
        "the window ends where it started",
    );
    if c.0 > 0 {
        eprintln!("{} checks failed", c.0);
        // Exiting skips destructors; stop the fixture first.
        drop(fixture);
        std::process::exit(1);
    }
}
