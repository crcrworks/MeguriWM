// dockmove <pid> <wid> <x> <y> [reassoc] : move one window through the Dock bridge, print status and time
use meguri_dock::{DockClient, Move, MoveOptions};
use std::time::Instant;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let pid: i32 = a[1].parse().unwrap();
    let wid: u32 = a[2].parse().unwrap();
    let x: f64 = a[3].parse().unwrap();
    let y: f64 = a[4].parse().unwrap();
    let reassociate = a.get(5).map_or(false, |s| s == "reassoc");
    let mut c = DockClient::connect().expect("connect");
    c.manage(&[pid]).expect("manage");
    let mut st = Vec::new();
    let t = Instant::now();
    c.move_windows(&[Move { window: wid, x, y }], MoveOptions { direct: false, reassociate, verify: true }, &mut st).expect("move");
    println!("move reassociate={reassociate} status={:?} took={:.3}ms", st, t.elapsed().as_secs_f64() * 1e3);
}
