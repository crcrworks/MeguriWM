//! Stand-ins: pictures of a window shown over it while its app resizes it at the end
//! of a resize drag.
//!
//! The app's resize and the placer's transform reset come from two processes, so no
//! transaction holds them together, and nothing holds back another app's window
//! (`docs/development/animation.md`); yabai likewise animates proxies (b2dc8b4).
//!
//! The app may draw its new size frames late and WindowServer tells nothing of it,
//! hence the picture comparison ([`Op::Check`], [`Paint`]). A picture shows a window as
//! its transform does (one shown at a point is 1 x 2 px), so the placer shows a window
//! at its target only once its stand-in is made, and at its own frame while checked.
//!
//! Only the bridge brings a stand-in over its window, shows it, and takes it away,
//! in the transactions that show the window ([`crate::place`]).
//!
//! Capturing (Screen Recording access, [`overlay::capture_allowed`]) takes 8 to 25 ms
//! per window and making one can block on a busy WindowServer, hence a thread.

use crate::core::Inbox;
use meguri_core::WindowId;
use meguri_sys::{
    overlay::{self, Order, Overlay, Overlays, Pixels},
    skylight::{self, ConnectionId},
    thread::{Qos, set_current_qos},
};
use objc2_core_foundation::{CGPoint, CGRect};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

/// A stand-in destroyed before WindowServer took it off screen stayed until something
/// drew over it (`docs/development/animation.md`); order-outs showed 10 to 17 ms late.
const LINGER: Duration = Duration::from_millis(100);
const BLOCK: usize = 32;
const SPACING: usize = 8;
const MIN_DETAIL: usize = 16;
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    /// The bridge sets its sublevel when bringing it right above its window. Only a
    /// picture of the window's own `size` (points) is kept for [`Op::Check`]: one of
    /// another size shows it through a transform.
    Make {
        id: WindowId,
        ask: u64,
        origin: (f64, f64),
        size: (f64, f64),
        scale: f64,
        level: i32,
    },
    /// The picture must be the window's own `size` (points): the bridge answers a
    /// frame before WindowServer shows it, so one taken right after can still show
    /// the window as the frame before did.
    Check {
        id: WindowId,
        stand_in: u32,
        size: (f64, f64),
        ask: u64,
    },
    /// `order_out`: the bridge did not take it away.
    Drop { stand_in: u32, order_out: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Made {
        id: WindowId,
        ask: u64,
        stand_in: u32,
        checks: bool,
    },
    Failed {
        id: WindowId,
        ask: u64,
    },
    Checked {
        id: WindowId,
        ask: u64,
        paint: Paint,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paint {
    /// Also when it cannot be told: no picture, or one with too little detail.
    New,
    /// What the app drew before the resize: Chromium (Google Chrome 158, Electron 44)
    /// lays its controls out at once but shows its renderer's old picture at the top
    /// left until it draws anew. A terminal of short lines looks so too.
    Old,
    /// As kitty 0.45.0 shows for its `resize_debounce_time`.
    Blank,
    Unsure,
}

pub struct Covers {
    worker: Option<mpsc::Sender<Vec<Op>>>,
    warned: bool,
}

impl Covers {
    pub fn spawn(inbox: Arc<Inbox>) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("meguri-covers".into())
            .spawn(move || {
                // Its windows stay on the thread that made them.
                let Some(overlays) = Overlays::new() else {
                    let _ = ready_tx.send(false);
                    return;
                };
                let _ = ready_tx.send(true);
                let cid = overlays.connection();
                Worker {
                    overlays,
                    cid,
                    made: HashMap::new(),
                    pictures: HashMap::new(),
                    dying: VecDeque::new(),
                    inbox,
                }
                .run(rx);
            })?;
        if !ready_rx.recv().unwrap_or(false) {
            return Err(std::io::Error::other(
                "no WindowServer connection for the stand-ins",
            ));
        }
        Ok(Self {
            worker: Some(tx),
            warned: false,
        })
    }

    /// Returns false if the thread is gone.
    pub fn send(&mut self, ops: Vec<Op>) -> bool {
        if ops.is_empty() {
            return self.worker.is_some();
        }
        if let Some(worker) = &self.worker
            && worker.send(ops).is_ok()
        {
            return true;
        }
        if self.worker.take().is_some() {
            eprintln!("meguriwm: the stand-in thread is gone; resized windows are not covered");
        }
        false
    }

    pub fn failed(&mut self) {
        if !std::mem::replace(&mut self.warned, true) {
            eprintln!("meguriwm: could not make a stand-in; some resized windows are not covered");
        }
    }
}

struct Worker {
    overlays: Overlays,
    cid: ConnectionId,
    made: HashMap<u32, Overlay>,
    pictures: HashMap<u32, Picture>,
    dying: VecDeque<(Instant, u32)>,
    inbox: Arc<Inbox>,
}

/// As in [`crate::border`]'s `Burst`: drawing into a new overlay right after an async
/// commit waited up to 500 ms on `SLSDeviceLock`, so every stand-in in a batch is made
/// and drawn before one commit of their levels, sublevels and order-outs.
#[derive(Default)]
struct Burst {
    made: Vec<Made>,
    order_out: Vec<u32>,
}

struct Made {
    id: WindowId,
    ask: u64,
    stand_in: u32,
    level: i32,
    scale: f64,
    pixels: Option<Pixels>,
}

impl Worker {
    fn run(mut self, rx: mpsc::Receiver<Vec<Op>>) {
        // Its stand-ins are made while a drag goes on.
        set_current_qos(Qos::UserInteractive);
        let mut ops = Vec::new();
        loop {
            ops.clear();
            let first = match self.dying.front() {
                Some(&(at, _)) => {
                    match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                        Ok(ops) => ops,
                        Err(mpsc::RecvTimeoutError::Timeout) => Vec::new(),
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
                None => match rx.recv() {
                    Ok(ops) => ops,
                    Err(_) => return,
                },
            };
            ops.extend(first);
            ops.extend(rx.try_iter().flatten());
            let mut burst = Burst::default();
            for op in ops.drain(..) {
                self.apply(op, &mut burst);
            }
            self.finish(burst);
            let now = Instant::now();
            if self.dying.front().is_some_and(|&(at, _)| at <= now) {
                let _guard = overlay::lock_overlays();
                while let Some(&(at, w)) = self.dying.front()
                    && at <= now
                {
                    self.dying.pop_front();
                    self.made.remove(&w);
                    self.pictures.remove(&w);
                }
            }
        }
    }

    fn apply(&mut self, op: Op, burst: &mut Burst) {
        match op {
            Op::Make {
                id,
                ask,
                origin,
                size,
                scale,
                level,
            } => {
                let Some((stand_in, pixels)) = self.make(id, origin, size, scale) else {
                    self.inbox.cover(Reply::Failed { id, ask });
                    return;
                };
                burst.made.push(Made {
                    id,
                    ask,
                    stand_in,
                    level,
                    scale,
                    pixels,
                });
            }
            Op::Check {
                id,
                stand_in,
                size,
                ask,
            } => {
                let paint = self.check(id, stand_in, size);
                self.inbox.cover(Reply::Checked { id, ask, paint });
            }
            Op::Drop {
                stand_in,
                order_out,
            } => {
                if !self.made.contains_key(&stand_in) {
                    return;
                }
                if order_out {
                    burst.order_out.push(stand_in);
                }
                self.dying.push_back((Instant::now() + LINGER, stand_in));
            }
        }
    }

    fn finish(&mut self, burst: Burst) {
        {
            let _guard = overlay::lock_overlays();
            for m in &burst.made {
                if let Some(&s) = skylight::window_spaces(self.cid, m.id.0).first() {
                    self.overlays.move_to_space(m.stand_in, s);
                }
            }
            let needs_tx = burst.made.iter().any(|m| m.level != 0) || !burst.order_out.is_empty();
            if needs_tx
                && let Some(tx) = self.overlays.transaction()
            {
                for m in &burst.made {
                    if m.level != 0 {
                        tx.set_level(m.stand_in, m.level);
                    }
                }
                for w in burst.order_out {
                    tx.order(w, Order::Out, 0);
                }
                tx.commit();
            }
        }
        for m in &burst.made {
            self.inbox.cover(Reply::Made {
                id: m.id,
                ask: m.ask,
                stand_in: m.stand_in,
                checks: m.pixels.is_some(),
            });
        }
        // Hashed after answering: they are first compared once the drag ended.
        for m in burst.made {
            if let Some(pixels) = m.pixels {
                let blocks = Blocks::of_pixels(&pixels);
                self.pictures.insert(
                    m.stand_in,
                    Picture {
                        blocks,
                        scale: m.scale,
                    },
                );
            }
        }
    }

    fn make(
        &mut self,
        id: WindowId,
        origin: (f64, f64),
        size: (f64, f64),
        scale: f64,
    ) -> Option<(u32, Option<Pixels>)> {
        let image = overlay::capture(self.cid, id.0)?;
        let picture = overlay::picture_size(&image, scale)?;
        let pixels = fits(picture.width, picture.height, size)
            .then(|| Pixels::of(&image))
            .flatten();
        let o = {
            let _guard = overlay::lock_overlays();
            let o = self.overlays.create(
                CGRect::new(CGPoint::new(origin.0, origin.1), picture),
                scale,
            )?;
            o.draw_image(&image);
            o
        };
        let stand_in = o.id();
        self.made.insert(stand_in, o);
        Some((stand_in, pixels))
    }

    fn check(&self, id: WindowId, stand_in: u32, size: (f64, f64)) -> Paint {
        let Some(before) = self.pictures.get(&stand_in) else {
            return Paint::New;
        };
        let now = overlay::capture(self.cid, id.0)
            .filter(|image| {
                overlay::picture_size(image, before.scale)
                    .is_some_and(|p| fits(p.width, p.height, size))
            })
            .and_then(|image| Pixels::of(&image));
        match now {
            Some(now) => before.blocks.paint(&Blocks::of_pixels(&now)),
            None => Paint::Unsure,
        }
    }
}

/// Within a point, as WindowServer rounds frames to pixels.
fn fits(width: f64, height: f64, size: (f64, f64)) -> bool {
    (width - size.0).abs() <= 1.0 && (height - size.1).abs() <= 1.0
}

struct Picture {
    blocks: Blocks,
    scale: f64,
}

struct Blocks {
    columns: usize,
    rows: usize,
    blocks: Vec<Block>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Block {
    hash: u64,
    plain: bool,
}

impl Blocks {
    fn of(width: usize, height: usize, pixel: impl Fn(usize, usize) -> u32) -> Self {
        let (columns, rows) = (width / BLOCK, height / BLOCK);
        let mut blocks = Vec::with_capacity(columns * rows);
        for row in 0..rows {
            for column in 0..columns {
                let (x0, y0) = (column * BLOCK + SPACING / 2, row * BLOCK + SPACING / 2);
                let first = pixel(x0, y0);
                let (mut hash, mut plain) = (0xcbf2_9ce4_8422_2325_u64, true);
                for y in (y0..row * BLOCK + BLOCK).step_by(SPACING) {
                    for x in (x0..column * BLOCK + BLOCK).step_by(SPACING) {
                        let p = pixel(x, y);
                        plain &= p == first;
                        // FNV-1a, a sample at a time.
                        hash = (hash ^ u64::from(p)).wrapping_mul(0x0000_0100_0000_01b3);
                    }
                }
                blocks.push(Block { hash, plain });
            }
        }
        Self {
            columns,
            rows,
            blocks,
        }
    }

    fn of_pixels(pixels: &Pixels) -> Self {
        Self::of(pixels.width(), pixels.height(), |x, y| pixels.at(x, y))
    }

    fn at(&self, column: usize, row: usize) -> Block {
        self.blocks[row * self.columns + column]
    }

    fn paint(&self, now: &Blocks) -> Paint {
        let (mut detailed, mut kept, mut same) = (0, 0, 0);
        for row in 0..self.rows.min(now.rows) {
            for column in 0..self.columns.min(now.columns) {
                let before = self.at(column, row);
                if before.plain {
                    continue;
                }
                let after = now.at(column, row);
                detailed += 1;
                kept += usize::from(!after.plain);
                same += usize::from(after == before);
            }
        }
        if detailed < MIN_DETAIL {
            Paint::New
        } else if kept * 4 < detailed {
            Paint::Blank
        } else if same * 20 >= detailed * 17 {
            Paint::Old
        } else {
            Paint::New
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BACKGROUND: u32 = 0xff20_2020;

    fn text(seed: u32) -> impl Fn(usize, usize) -> u32 {
        move |x, y| {
            let cell = (x / SPACING) as u32 * 31 + (y / SPACING) as u32 * 17 + seed;
            if (x / SPACING).is_multiple_of(2) && !cell.is_multiple_of(3) {
                0xff00_0000 | cell.wrapping_mul(2_654_435_761) >> 8
            } else {
                BACKGROUND
            }
        }
    }

    #[test]
    fn the_same_picture_at_another_size_looks_old() {
        let before = Blocks::of(800, 600, text(0));
        assert_eq!(before.paint(&Blocks::of(1000, 600, text(0))), Paint::Old);
        assert_eq!(before.paint(&Blocks::of(500, 400, text(0))), Paint::Old);
    }

    #[test]
    fn a_picture_drawn_anew_looks_new() {
        let before = Blocks::of(800, 600, text(0));
        assert_eq!(before.paint(&Blocks::of(1000, 600, text(1))), Paint::New);
    }

    #[test]
    fn a_picture_the_same_but_for_a_band_at_its_top_looks_old() {
        let before = Blocks::of(800, 600, text(0));
        let (fresh, old) = (text(1), text(0));
        let now = Blocks::of(
            1000,
            600,
            |x, y| if y < 64 { fresh(x, y) } else { old(x, y) },
        );
        assert_eq!(before.paint(&now), Paint::Old);
        let now = Blocks::of(
            1000,
            600,
            |x, y| if y < 128 { fresh(x, y) } else { old(x, y) },
        );
        assert_eq!(before.paint(&now), Paint::New);
    }

    #[test]
    fn an_empty_window_looks_blank() {
        let before = Blocks::of(800, 600, text(0));
        assert_eq!(
            before.paint(&Blocks::of(1000, 600, |_, _| BACKGROUND)),
            Paint::Blank
        );
    }

    #[test]
    fn a_picture_with_little_detail_is_taken_as_drawn() {
        let detail = text(0);
        let before = Blocks::of(
            800,
            600,
            |x, y| if x < 96 && y < 128 { detail(x, y) } else { 0 },
        );
        assert_eq!(before.paint(&Blocks::of(800, 600, |_, _| 0)), Paint::New);
    }

    #[test]
    fn blocks_leave_out_the_pixels_past_the_last_whole_ones() {
        let b = Blocks::of(70, 40, |_, _| 0);
        assert_eq!((b.columns, b.rows, b.blocks.len()), (2, 1, 2));
    }
}
