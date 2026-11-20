//! Stand-ins: windows of this process that show a picture of a window over it while
//! its app resizes it at the end of a resize drag.
//!
//! During the drag, the placer shows the window at its target by scaling its buffer
//! there ([`crate::place`]). When the drag ends, the app resizes the window, and its
//! new size shows with the old scale until the placer resets the transform: a frame
//! too large or too small. The resize and the reset come from two processes, so no
//! transaction holds them together, and WindowServer offers nothing that holds back
//! another app's window (`docs/development/animation.md`). So, as yabai animates
//! proxies of windows (b2dc8b4), a stand-in covers the window meanwhile: a picture of
//! it taken when the drag takes it, shown over it at the same rectangle from then on.
//! The window is shown at a point under the stand-in while the app resizes it, then
//! at its own frame under it, and once it is shown at its own frame again, the
//! stand-in goes.
//!
//! The app may draw the window at its new size some frames after it took that size:
//! Chromium (Google Chrome 158, Electron 44) lays its own controls out at once but
//! shows what its renderer drew before the resize until the renderer draws anew, at
//! the top left, and kitty 0.45.0 shows an empty window for its
//! `resize_debounce_time` (`docs/development/animation.md`). WindowServer tells
//! nothing of it, so this thread compares a picture of the window with the one its
//! stand-in shows ([`Op::Check`], [`Paint`]), and the window stays under its stand-in
//! until it looks drawn. A picture shows a window as its transform does (a window
//! shown at a point is a picture of 1 x 2 px), so the placer shows a window at its
//! target only once its stand-in is made, and at its own frame while it is checked.
//!
//! Only the bridge brings a stand-in over its window, shows it, and takes it away,
//! in the transactions that show the window ([`crate::place`]). This thread makes
//! stand-ins, ordered out at the window's level and sublevel and on its Space, and
//! destroys them
//! [`LINGER`] after they were taken away: one destroyed before WindowServer took it
//! off screen stayed there until something else drew over its place
//! (`docs/development/animation.md`).
//!
//! Taking the picture needs Screen Recording access ([`overlay::capture_allowed`])
//! and 8 to 25 ms per window, and making a window can block while WindowServer is
//! busy, so a thread of its own does both, at the start of the drag, and takes the
//! pictures it compares once the drag ended.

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

/// How long a stand-in taken away stays before it is destroyed. WindowServer showed
/// the bridge's order-out 10 to 17 ms after it was sent.
const LINGER: Duration = Duration::from_millis(100);
/// The side of the square blocks pictures are compared by, in pixels.
const BLOCK: usize = 32;
/// The spacing of the samples in a block, in pixels: 4 x 4 of them, the first
/// half of it in from the block's top left corner.
const SPACING: usize = 8;
/// Blocks with detail the picture of a stand-in needs, where it and its window
/// overlap, for the window to be judged; with fewer, it is taken as drawn.
const MIN_DETAIL: usize = 16;

/// What the stand-in thread does, in the order sent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    /// Takes a picture of window `id` and makes a stand-in of it, off screen, at
    /// `origin`, the display scale `scale`, the window's `level` and on its Space
    /// (the bridge sets its sublevel when bringing it right above its window). A
    /// picture the window's own `size` (points) is kept for [`Op::Check`]: one of
    /// another size shows it through a transform.
    /// Answered with [`Reply::Made`] or [`Reply::Failed`], with the same `ask`.
    Make {
        id: WindowId,
        ask: u64,
        origin: (f64, f64),
        size: (f64, f64),
        scale: f64,
        level: i32,
    },
    /// Takes a picture of window `id` and compares it with the one stand-in
    /// `stand_in` was made from. The picture must be the window's own `size`
    /// (points): the bridge answers a frame before WindowServer shows it, so one
    /// taken right after can still show the window as the frame before did.
    /// Answered with [`Reply::Checked`], with the same `ask`.
    Check {
        id: WindowId,
        stand_in: u32,
        size: (f64, f64),
        ask: u64,
    },
    /// Destroys the stand-in, after [`LINGER`]. With `order_out`, it is first
    /// ordered out from here: the bridge did not take it away.
    Drop { stand_in: u32, order_out: bool },
}

/// What the stand-in thread tells the core.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// `checks`: whether its picture was kept for [`Op::Check`].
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

/// How a window looks next to the picture of it its stand-in was made from, taken
/// before its app resized it ([`Op::Check`]). Both are compared from their top left
/// corners, where they overlap, by blocks of [`BLOCK`] pixels, sampled: a block of
/// one colour has no detail, and two blocks are the same if every sample is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paint {
    /// Unlike the picture: its app drew it at its new size. Also when it cannot be
    /// told: no picture, or one with too little detail ([`MIN_DETAIL`]).
    New,
    /// At least 85 % of the picture's blocks with detail are the same: what the app
    /// drew before the resize, at the top left, as Chromium shows it until its
    /// renderer draws anew. A window whose app drew little but its own controls
    /// anew, such as a terminal of short lines, looks so too.
    Old,
    /// Fewer than a quarter of the picture's blocks with detail have detail: its app
    /// has yet to draw it, as kitty, which shows an empty window first.
    Blank,
    /// Not told this time: the picture of the window is not its size, or could not
    /// be taken.
    Unsure,
}

/// The stand-in thread, from the core.
pub struct Covers {
    worker: Option<mpsc::Sender<Vec<Op>>>,
    warned: bool,
}

impl Covers {
    /// Starts the thread, which answers through `inbox`. Fails if the thread or
    /// its WindowServer connection cannot be had.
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

    /// Hands `ops` to the thread. Returns false if it is gone.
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

    /// Notes a stand-in that could not be made; says so once.
    pub fn failed(&mut self) {
        if !std::mem::replace(&mut self.warned, true) {
            eprintln!("meguriwm: could not make a stand-in; some resized windows are not covered");
        }
    }
}

/// The stand-in thread.
struct Worker {
    overlays: Overlays,
    /// The connection windows are read and captured with.
    cid: ConnectionId,
    made: HashMap<u32, Overlay>,
    /// The pictures the stand-ins were made from that are kept for checks.
    pictures: HashMap<u32, Picture>,
    /// Stand-ins taken away, oldest first, with when they are destroyed.
    dying: VecDeque<(Instant, u32)>,
    inbox: Arc<Inbox>,
}

/// What the worker does to everything sent together, once it has drawn all of it.
///
/// As in [`crate::border`], drawing into a newly created overlay waits up to 500 ms
/// (`SLSDeviceLock` -> `SLSConnectionSynchronizeSLSCATransaction`) if this connection
/// just committed a transaction asynchronously, stalling WindowServer queries too.
/// So the worker creates and draws every stand-in in the batch first, then commits
/// their levels, sublevels and order-outs in one transaction before replying.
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

    /// Moves every stand-in made in `burst` to its window's Space, sets any
    /// non-zero levels (and orders out dropped ones) in one transaction, answers the
    /// core, and only then hashes the kept pictures for checks.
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
        // Read once the drag has its stand-ins: they are first compared once the
        // drag ended.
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

    /// Captures `id` and draws the picture into a new stand-in its size. Its pixels
    /// are returned too if it is `size`, as checks need.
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

    /// How window `id`, `size` points, looks next to the picture `stand_in` was
    /// made from.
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

/// Whether a picture `width` x `height` points is of a window `size` points: within
/// a point, as WindowServer rounds frames to pixels.
fn fits(width: f64, height: f64, size: (f64, f64)) -> bool {
    (width - size.0).abs() <= 1.0 && (height - size.1).abs() <= 1.0
}

/// The picture a stand-in was made from, kept for checks, and the scale of its
/// display.
struct Picture {
    blocks: Blocks,
    scale: f64,
}

/// A picture as blocks of [`BLOCK`] pixels, row by row from its top left; the
/// pixels right of and below the last whole ones are left out.
struct Blocks {
    columns: usize,
    rows: usize,
    blocks: Vec<Block>,
}

/// The samples of a block, hashed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Block {
    hash: u64,
    /// Whether every sample is the same colour.
    plain: bool,
}

impl Blocks {
    /// The blocks of a picture `width` x `height` pixels whose pixel at x, y is
    /// `pixel(x, y)`.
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

    /// How `now`, a picture of the window taken later, looks next to this one.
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

    /// Text-like detail on [`BACKGROUND`]: every other sample column has a pixel lit
    /// in most cells, in a colour from the cell and `seed`.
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

    /// Chromium lays its own controls out anew at once, above what its renderer drew
    /// before.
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
