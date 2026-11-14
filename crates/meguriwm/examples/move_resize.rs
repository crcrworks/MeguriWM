//! M2 probe: is a WindowServer-side move (Dock bridge) followed by an AX resize safe?
//!
//! The resize is processed by the app, which keeps the top-left corner of the frame
//! *it* knows and keeps the frame on screen. If the app had not yet learnt of the
//! move, it would fit the new size below the *old* origin. This applies the orders to
//! the fixture's one window, idle and with its main thread stalled, and compares the
//! final frame in WindowServer and in AppKit (as the fixture reports it) with the
//! target. `near` targets fit on screen from either origin; `tall` ones only from the
//! new origin, which exposes the app's view of the origin.
//!
//! Only the fixture's window is touched. Needs the Dock bridge of this build
//! (`meguriwm dock inject`) and Accessibility access for the terminal.
//!
//! usage: cargo run --example move_resize -- <MeguriFixture binary> [trials]

use meguri_dock::{DockClient, Move, MoveOptions, MoveStatus};
use meguri_sys::{
    ax::{Element, attr},
    skylight::{self, ConnectionId},
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::mpsc::{Receiver, channel},
    thread,
    time::{Duration, Instant},
};

const SETTLE: Duration = Duration::from_millis(150);

struct Fixture {
    child: Child,
    lines: Receiver<String>,
    pid: i32,
    wid: u32,
}

impl Fixture {
    fn start(binary: &str) -> Fixture {
        let mut child = Command::new(binary)
            .args(["--scenario", "probe", "--hold", "--step-ms", "100"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("start fixture");
        let (tx, lines) = channel();
        let stdout = child.stdout.take().unwrap();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut fixture = Fixture {
            child,
            lines,
            pid: 0,
            wid: 0,
        };
        let pid = fixture.wait_for(|l| field(l, "pid="));
        let wid = fixture.wait_for(|l| l.contains("create A").then(|| field(l, "wid=")).flatten());
        fixture.pid = pid as i32;
        fixture.wid = wid as u32;
        fixture
    }

    fn wait_for<T>(&self, mut f: impl FnMut(&str) -> Option<T>) -> T {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let line = self
                .lines
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .expect("fixture output");
            if let Some(v) = f(&line) {
                return v;
            }
        }
    }

    fn signal(&self, name: &str) {
        let ok = Command::new("/bin/kill")
            .args([name, &self.pid.to_string()])
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok, "signal fixture");
    }

    /// The frame AppKit has for the window.
    fn appkit_frame(&self) -> CGRect {
        while self.lines.try_recv().is_ok() {}
        self.signal("-USR1");
        self.wait_for(|l| {
            let rest = l.split(" frame A ").nth(1)?;
            let mut parts = rest.split_whitespace().skip(1);
            let (x, y) = parts.next()?.split_once(',')?;
            let (w, h) = parts.next()?.split_once('x')?;
            Some(rect(
                x.parse().ok()?,
                y.parse().ok()?,
                w.parse().ok()?,
                h.parse().ok()?,
            ))
        })
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn field(line: &str, key: &str) -> Option<u64> {
    let rest = line.split(key).nth(1)?;
    rest.split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
}

fn same(a: CGRect, b: CGRect) -> bool {
    (a.origin.x - b.origin.x).abs() <= 1.0
        && (a.origin.y - b.origin.y).abs() <= 1.0
        && (a.size.width - b.size.width).abs() <= 1.0
        && (a.size.height - b.size.height).abs() <= 1.0
}

fn show(r: CGRect) -> String {
    format!(
        "({},{} {}x{})",
        r.origin.x, r.origin.y, r.size.width, r.size.height
    )
}

fn server_frame(cid: ConnectionId, wid: u32) -> CGRect {
    skylight::query_windows(cid, &[wid], 0)
        .and_then(|q| q.records.first().map(|r| r.bounds))
        .expect("read the fixture window")
}

#[derive(Clone, Copy, Debug)]
enum Order {
    MoveThenSize,
    /// The Dock move, then AX position (the same point: tells the app) and AX size.
    MoveThenSync,
    SizeThenMove,
    MoveOnly,
}

struct Probe {
    cid: ConnectionId,
    dock: DockClient,
    fixture: Fixture,
    window: Element,
    statuses: Vec<MoveStatus>,
}

impl Probe {
    fn dock_move(&mut self, to: CGPoint, direct: bool) {
        let moves = [Move {
            window: self.fixture.wid,
            x: to.x,
            y: to.y,
        }];
        let options = MoveOptions {
            direct,
            reassociate: false,
        };
        self.dock
            .move_windows(&moves, options, &mut self.statuses)
            .expect("Dock move");
        assert_eq!(self.statuses, [MoveStatus::Moved], "Dock move status");
    }

    fn size(&self, size: CGSize) {
        self.window.set_size(size).expect("AX size");
    }

    /// Puts the window at `r` the slow, certain way: AX for both, then waits.
    fn reset(&mut self, r: CGRect) {
        let _ = self.window.set_position(r.origin);
        self.size(r.size);
        let _ = self.window.set_position(r.origin);
        thread::sleep(SETTLE);
        let now = server_frame(self.cid, self.fixture.wid);
        assert!(same(now, r), "reset to {} left {}", show(r), show(now));
    }

    fn trial(
        &mut self,
        from: CGRect,
        to: CGRect,
        order: Order,
        direct: bool,
        stall: bool,
    ) -> Trial {
        self.reset(from);
        if stall {
            self.fixture.signal("-USR2");
            self.fixture
                .wait_for(|l| l.contains("stall start").then_some(()));
        }
        let begin = Instant::now();
        let expected = match order {
            Order::MoveThenSize => {
                self.dock_move(to.origin, direct);
                self.size(to.size);
                to
            }
            Order::MoveThenSync => {
                self.dock_move(to.origin, direct);
                self.window.set_position(to.origin).expect("AX position");
                self.size(to.size);
                to
            }
            Order::SizeThenMove => {
                self.size(to.size);
                self.dock_move(to.origin, direct);
                to
            }
            Order::MoveOnly => {
                self.dock_move(to.origin, direct);
                CGRect::new(to.origin, from.size)
            }
        };
        let issued = begin.elapsed();
        thread::sleep(SETTLE);
        let server = server_frame(self.cid, self.fixture.wid);
        let appkit = self.fixture.appkit_frame();
        Trial {
            issued,
            server_ok: same(server, expected),
            appkit_ok: same(appkit, expected),
            server,
            appkit,
            expected,
        }
    }
}

struct Trial {
    issued: Duration,
    server_ok: bool,
    appkit_ok: bool,
    server: CGRect,
    appkit: CGRect,
    expected: CGRect,
}

fn main() {
    let mut args = std::env::args().skip(1);
    let binary = args
        .next()
        .expect("usage: move_resize <MeguriFixture binary> [trials]");
    let trials: usize = args.next().map_or(20, |n| n.parse().expect("trials"));
    let cid = skylight::main_connection();
    let fixture = Fixture::start(&binary);
    let mut dock = DockClient::connect().expect("Dock bridge (run `meguriwm dock inject`)");
    assert!(
        dock.info().expect("HELLO").can_move(),
        "payload cannot move"
    );
    dock.manage(&[fixture.pid]).expect("MANAGE");
    let app = Element::application(fixture.pid);
    let _ = app.set_messaging_timeout(1.0);
    let until = Instant::now() + Duration::from_secs(3);
    let window = loop {
        let found = app
            .elements(attr::windows())
            .ok()
            .and_then(|ws| ws.into_iter().find(|w| w.window_id() == Some(fixture.wid)));
        if let Some(w) = found {
            break w;
        }
        assert!(Instant::now() < until, "AX window of the fixture");
        thread::sleep(Duration::from_millis(50));
    };
    let start = server_frame(cid, fixture.wid);
    // The fixture opens its window 40 points above the bottom of the visible frame.
    let bottom = start.origin.y + start.size.height + 40.0;
    // Near: two frames close to where the fixture opened, both fitting below either
    // origin. Tall: from the bottom edge to a frame higher up that reaches near the
    // bottom; below the old origin it would not fit.
    let near = (
        rect(start.origin.x, start.origin.y - 120.0, 300.0, 200.0),
        rect(start.origin.x - 90.0, start.origin.y - 200.0, 380.0, 260.0),
    );
    let tall = (
        rect(start.origin.x, bottom - 260.0, 300.0, 220.0),
        rect(start.origin.x, bottom - 600.0, 300.0, 580.0),
    );
    let mut probe = Probe {
        cid,
        dock,
        fixture,
        window,
        statuses: Vec::new(),
    };
    println!(
        "fixture pid {} window {}",
        probe.fixture.pid, probe.fixture.wid
    );
    println!(
        "{:<5} {:<13} {:<11} {:<6} {:>6} {:>6} {:>10}  first mismatch",
        "set", "order", "move", "app", "server", "appkit", "issued p50"
    );
    for (set, (a, b), order, direct, stall) in [
        ("near", near, Order::MoveOnly, false, false),
        ("near", near, Order::MoveOnly, true, false),
        ("near", near, Order::MoveThenSize, false, false),
        ("near", near, Order::MoveThenSize, true, false),
        ("near", near, Order::MoveThenSize, false, true),
        ("near", near, Order::SizeThenMove, false, false),
        ("tall", tall, Order::MoveThenSize, false, false),
        ("tall", tall, Order::MoveThenSize, true, false),
        ("tall", tall, Order::MoveThenSize, false, true),
        ("tall", tall, Order::MoveThenSync, false, false),
        ("tall", tall, Order::MoveThenSync, false, true),
        ("tall", tall, Order::SizeThenMove, false, false),
    ] {
        let mut results = Vec::new();
        for i in 0..trials {
            // Alternate directions: grow-and-move-up, then shrink back down.
            let (from, to) = if i % 2 == 0 { (a, b) } else { (b, a) };
            results.push(probe.trial(from, to, order, direct, stall));
        }
        let server = results.iter().filter(|t| t.server_ok).count();
        let appkit = results.iter().filter(|t| t.appkit_ok).count();
        let mut issued: Vec<_> = results.iter().map(|t| t.issued).collect();
        issued.sort();
        let mismatch = results
            .iter()
            .find(|t| !t.server_ok || !t.appkit_ok)
            .map(|t| {
                format!(
                    "want {} server {} appkit {}",
                    show(t.expected),
                    show(t.server),
                    show(t.appkit)
                )
            })
            .unwrap_or_default();
        println!(
            "{:<5} {:<13} {:<11} {:<6} {:>3}/{:<2} {:>3}/{:<2} {:>8.3}ms  {}",
            set,
            format!("{order:?}"),
            if direct { "direct" } else { "transaction" },
            if stall { "stall" } else { "idle" },
            server,
            trials,
            appkit,
            trials,
            issued[issued.len() / 2].as_secs_f64() * 1e3,
            mismatch
        );
    }
}
