//! The fixture app with its one window, for the examples (included with `#[path]`).
// Each example uses part of it.
#![allow(dead_code)]

use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::mpsc::{Receiver, channel},
    thread,
    time::{Duration, Instant},
};

pub struct Fixture {
    child: Child,
    lines: Receiver<String>,
    pub pid: i32,
    pub wid: u32,
}

impl Fixture {
    pub fn start(binary: &str) -> Fixture {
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

    pub fn wait_for<T>(&self, mut f: impl FnMut(&str) -> Option<T>) -> T {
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

    pub fn signal(&self, name: &str) {
        let ok = Command::new("/bin/kill")
            .args([name, &self.pid.to_string()])
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok, "signal fixture");
    }

    /// The frame AppKit has for the window.
    pub fn appkit_frame(&self) -> CGRect {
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

pub fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
}
