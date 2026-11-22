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
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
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
/// As the border painter's, when WindowServer gives no corner radius.
const FALLBACK_RADIUS: f64 = 9.0;
/// The width (pixels) of the band along an edge whose colour [`edge_color`] takes.
const EDGE_BAND: usize = 4;
/// Pictures are premultiplied; fainter pixels show what is behind the window.
const OPAQUE: u8 = 250;
/// The plate colours kept per window, at most; more forget them all.
const MAX_COLORS: usize = 256;
/// `windowBackgroundColor` on macOS 26, should AppKit not resolve it.
const LIGHT_BACKGROUND: [f64; 4] = [0.925, 0.925, 0.925, 1.0];
const DARK_BACKGROUND: [f64; 4] = [0.196, 0.196, 0.196, 1.0];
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
        /// Read the window's corner radius for [`Reply::Pictured`] (7.5 ms), when no
        /// border gives it.
        read_radius: bool,
        /// Also its background plate ([`Op::Plate`]), coloured as the picture is along
        /// these edges, made in the same burst ([`Reply::Plated`]).
        plate: Option<Edges>,
    },
    /// Only a background plate for `id`: a 1 x 1 pt window of one colour (the last its
    /// window had, or the window background of the current appearance), which the
    /// bridge scales under the window where it grows (`docs/design/non-stretch-resize.md`).
    Plate {
        id: WindowId,
        ask: u64,
        origin: (f64, f64),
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reply {
    /// The window is pictured and can be resized: it comes before its stand-in is
    /// made (and before [`Reply::Failed`] if that fails). `radius` (points) is read
    /// only when asked.
    Pictured {
        id: WindowId,
        ask: u64,
        radius: Option<f64>,
    },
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
    /// The background plate asked for with `ask` ([`Op::Make`] or [`Op::Plate`]), or
    /// None if it could not be made.
    Plated {
        id: WindowId,
        ask: u64,
        plate: Option<u32>,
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
                    colors: HashMap::new(),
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
    /// The colour each window's last plate had.
    colors: HashMap<WindowId, [f64; 4]>,
    dying: VecDeque<(Instant, u32)>,
    inbox: Arc<Inbox>,
}

/// As in [`crate::border`]'s `Burst`: drawing into a new overlay right after an async
/// commit waited up to 500 ms on `SLSDeviceLock`, so every stand-in in a batch is made
/// and drawn before one commit of their levels, sublevels and order-outs.
#[derive(Default)]
struct Burst {
    made: Vec<Made>,
    plates: Vec<Plated>,
    order_out: Vec<u32>,
}

struct Plated {
    id: WindowId,
    ask: u64,
    plate: u32,
    level: i32,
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
                read_radius,
                plate,
            } => {
                let mut color = None;
                match self.make(id, ask, origin, size, scale, read_radius, plate, &mut color) {
                    Some((stand_in, pixels)) => burst.made.push(Made {
                        id,
                        ask,
                        stand_in,
                        level,
                        scale,
                        pixels,
                    }),
                    None => self.inbox.cover(Reply::Failed { id, ask }),
                }
                if plate.is_some() {
                    self.plate(id, ask, origin, scale, level, color, burst);
                }
            }
            Op::Plate {
                id,
                ask,
                origin,
                scale,
                level,
            } => self.plate(id, ask, origin, scale, level, None, burst),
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
            let windows = || {
                let made = burst.made.iter().map(|m| (m.id, m.stand_in, m.level));
                made.chain(burst.plates.iter().map(|p| (p.id, p.plate, p.level)))
            };
            for (id, w, _) in windows() {
                if let Some(&s) = skylight::window_spaces(self.cid, id.0).first() {
                    self.overlays.move_to_space(w, s);
                }
            }
            let needs_tx = windows().any(|(.., level)| level != 0) || !burst.order_out.is_empty();
            if needs_tx && let Some(tx) = self.overlays.transaction() {
                for (_, w, level) in windows() {
                    if level != 0 {
                        tx.set_level(w, level);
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
        for p in &burst.plates {
            self.inbox.cover(Reply::Plated {
                id: p.id,
                ask: p.ask,
                plate: Some(p.plate),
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

    /// `color`: what its plate along `plate` is to be, from the picture.
    #[allow(clippy::too_many_arguments)]
    fn make(
        &mut self,
        id: WindowId,
        ask: u64,
        origin: (f64, f64),
        size: (f64, f64),
        scale: f64,
        read_radius: bool,
        plate: Option<Edges>,
        color: &mut Option<[f64; 4]>,
    ) -> Option<(u32, Option<Pixels>)> {
        let image = overlay::capture(self.cid, id.0)?;
        let radius =
            read_radius.then(|| skylight::corner_radius(self.cid, id.0).unwrap_or(FALLBACK_RADIUS));
        self.inbox.cover(Reply::Pictured { id, ask, radius });
        let picture = overlay::picture_size(&image, scale)?;
        // Copies the bitmap only when a plate is asked for: `and` would copy it always.
        let all = plate.and_then(|_| Pixels::of(&image));
        if let (Some(edges), Some(pixels)) = (plate, &all) {
            *color = Channels::from_bitmap_info(pixels.bitmap_info()).and_then(|channels| {
                let radius = radius.unwrap_or(FALLBACK_RADIUS);
                edge_color(pixels, channels, edges, radius, scale)
            });
        }
        let pixels = if fits(picture.width, picture.height, size) {
            all.or_else(|| Pixels::of(&image))
        } else {
            None
        };
        let o = {
            let _guard = overlay::lock_overlays();
            let o = self.overlays.create(
                CGRect::new(CGPoint::new(origin.0, origin.1), unstretched(picture, size)),
                scale,
            )?;
            o.draw_image(&image);
            o
        };
        let stand_in = o.id();
        self.made.insert(stand_in, o);
        Some((stand_in, pixels))
    }

    /// Makes the plate of `id` in `burst`, of `color`, or else of the colour its last
    /// plate had, or else of the window background.
    #[allow(clippy::too_many_arguments)]
    fn plate(
        &mut self,
        id: WindowId,
        ask: u64,
        origin: (f64, f64),
        scale: f64,
        level: i32,
        color: Option<[f64; 4]>,
        burst: &mut Burst,
    ) {
        let color = match color.or_else(|| self.colors.get(&id).copied()) {
            Some(c) => c,
            None => window_background(),
        };
        if self.colors.len() >= MAX_COLORS && !self.colors.contains_key(&id) {
            self.colors.clear();
        }
        self.colors.insert(id, color);
        let o = {
            let _guard = overlay::lock_overlays();
            let frame = CGRect::new(CGPoint::new(origin.0, origin.1), CGSize::new(1.0, 1.0));
            self.overlays
                .create(frame, scale)
                .inspect(|o| o.fill(color))
        };
        let Some(o) = o else {
            self.inbox.cover(Reply::Plated {
                id,
                ask,
                plate: None,
            });
            return;
        };
        let plate = o.id();
        self.made.insert(plate, o);
        burst.plates.push(Plated {
            id,
            ask,
            plate,
            level,
        });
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

/// The window background of the current appearance (sRGB, opaque): what a window
/// shows where its app has not drawn yet. In a pool of its own: the stand-in thread
/// has none, and objects autoreleased here would never be freed.
fn window_background() -> [f64; 4] {
    use objc2_app_kit::{
        NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSColor, NSColorSpace,
    };
    use objc2_foundation::{NSUserDefaults, ns_string};
    objc2::rc::autoreleasepool(|_| {
        let dark = NSUserDefaults::standardUserDefaults()
            .stringForKey(ns_string!("AppleInterfaceStyle"))
            .is_some_and(|style| style.to_string() == "Dark");
        let (name, fallback) = if dark {
            // SAFETY: an AppKit constant.
            (unsafe { NSAppearanceNameDarkAqua }, DARK_BACKGROUND)
        } else {
            // SAFETY: as above.
            (unsafe { NSAppearanceNameAqua }, LIGHT_BACKGROUND)
        };
        let Some(appearance) = NSAppearance::appearanceNamed(name) else {
            return fallback;
        };
        let color = std::cell::Cell::new(fallback);
        let resolve = block2::StackBlock::new(|| {
            if let Some(c) = NSColor::windowBackgroundColor()
                .colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())
            {
                color.set([c.redComponent(), c.greenComponent(), c.blueComponent(), 1.0]);
            }
        });
        appearance.performAsCurrentDrawingAppearance(&resolve);
        color.get()
    })
}

/// Within a point, as WindowServer rounds frames to pixels.
fn fits(width: f64, height: f64, size: (f64, f64)) -> bool {
    (width - size.0).abs() <= 1.0 && (height - size.1).abs() <= 1.0
}

/// The size a stand-in is made at, its picture drawn into it: the window's own `size`
/// along an axis the picture is larger on. Pictured while the bridge stretches it
/// (a clipped window growing, `Fit::Shift` with `fill`), the picture is as large as it
/// is shown, and a stand-in shown at its own size would show it magnified until it
/// fades out. A smaller picture (a window shown at a point) stays as it is.
fn unstretched(picture: CGSize, size: (f64, f64)) -> CGSize {
    let axis = |got: f64, own: f64| if got > own + 1.0 { own } else { got };
    CGSize::new(axis(picture.width, size.0), axis(picture.height, size.1))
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

/// The edges of a window its resize moves out, along which [`edge_color`] reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

/// Where a picture's red, green, blue and alpha are among a pixel's 4 bytes (in
/// memory order). [`Pixels`] keeps the picture's own order: WindowServer's are BGRA
/// (premultiplied alpha first, 32-bit little endian), and the CGImage says so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Channels {
    rgb: [usize; 3],
    /// None when the alpha byte is skipped.
    alpha: Option<usize>,
    premultiplied: bool,
}

impl Channels {
    const ALPHA_INFO: u32 = 0x1f;
    const FLOAT_COMPONENTS: u32 = 0x100;
    const BYTE_ORDER: u32 = 0x7000;
    const ORDER_DEFAULT: u32 = 0;
    const ORDER_32_LITTLE: u32 = 0x2000;
    const ORDER_32_BIG: u32 = 0x4000;

    /// From `CGImageGetBitmapInfo`, for 32-bit pixels of 8-bit integer components; None
    /// for float components or any other layout (16-bit byte orders, alpha only, no alpha byte).
    pub fn from_bitmap_info(info: u32) -> Option<Self> {
        if info & Self::FLOAT_COMPONENTS != 0 {
            return None;
        }
        // CGImageAlphaInfo: premultiplied last 1, first 2, last 3, first 4, skip
        // last 5, skip first 6.
        let (first, alpha, premultiplied) = match info & Self::ALPHA_INFO {
            1 => (false, true, true),
            2 => (true, true, true),
            3 => (false, true, false),
            4 => (true, true, false),
            5 => (false, false, false),
            6 => (true, false, false),
            _ => return None,
        };
        // In big-endian order: ARGB when the alpha comes first, RGBA when last.
        let (rgb, a) = if first {
            ([1, 2, 3], 0)
        } else {
            ([0, 1, 2], 3)
        };
        let (rgb, a) = match info & Self::BYTE_ORDER {
            Self::ORDER_DEFAULT | Self::ORDER_32_BIG => (rgb, a),
            Self::ORDER_32_LITTLE => (rgb.map(|i| 3 - i), 3 - a),
            _ => return None,
        };
        Some(Self {
            rgb,
            alpha: alpha.then_some(a),
            premultiplied,
        })
    }

    /// Straight (not premultiplied) RGBA.
    fn rgba(self, pixel: u32) -> [u8; 4] {
        let bytes = pixel.to_ne_bytes();
        let a = self.alpha.map_or(u8::MAX, |i| bytes[i]);
        let [r, g, b] = self.rgb.map(|i| {
            let c = bytes[i];
            if self.premultiplied && a > 0 && a < u8::MAX {
                ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8
            } else {
                c
            }
        });
        [r, g, b, a]
    }
}

/// What an app most likely draws where its window grows: the median colour (RGBA,
/// 0 to 1, opaque) of [`EDGE_BAND`] px bands inside the `edges`, leaving out the
/// rounded corners (`radius` points at `scale`). None without an edge or an opaque
/// pixel along them.
pub fn edge_color(
    pixels: &Pixels,
    channels: Channels,
    edges: Edges,
    radius: f64,
    scale: f64,
) -> Option<[f64; 4]> {
    let inset = corner_inset(radius, scale);
    median_along(pixels.width(), pixels.height(), edges, inset, |x, y| {
        channels.rgba(pixels.at(x, y))
    })
}

fn corner_inset(radius: f64, scale: f64) -> usize {
    let px = (radius * scale).ceil();
    if px.is_finite() && px > 0.0 {
        px as usize
    } else {
        0
    }
}

fn median_along(
    width: usize,
    height: usize,
    edges: Edges,
    inset: usize,
    rgba: impl Fn(usize, usize) -> [u8; 4],
) -> Option<[f64; 4]> {
    let mut histograms = [[0_u32; 256]; 3];
    let mut count = 0_u32;
    let mut take = |x: usize, y: usize| {
        let [r, g, b, a] = rgba(x, y);
        if a < OPAQUE {
            return;
        }
        for (h, c) in histograms.iter_mut().zip([r, g, b]) {
            h[usize::from(c)] += 1;
        }
        count += 1;
    };
    let (band_x, band_y) = (EDGE_BAND.min(width), EDGE_BAND.min(height));
    let (along_x, along_y) = (
        inset..width.saturating_sub(inset),
        inset..height.saturating_sub(inset),
    );
    let mut bands: Vec<(std::ops::Range<usize>, std::ops::Range<usize>)> = Vec::with_capacity(4);
    if edges.left {
        bands.push((0..band_x, along_y.clone()));
    }
    if edges.right {
        bands.push((width - band_x..width, along_y.clone()));
    }
    if edges.top {
        bands.push((along_x.clone(), 0..band_y));
    }
    if edges.bottom {
        bands.push((along_x, height - band_y..height));
    }
    for (xs, ys) in bands {
        for y in ys {
            for x in xs.clone() {
                take(x, y);
            }
        }
    }
    if count == 0 {
        return None;
    }
    let middle = (count - 1) / 2;
    let [r, g, b] = histograms.map(|h| {
        let mut seen = 0;
        h.iter()
            .position(|&n| {
                seen += n;
                seen > middle
            })
            .unwrap_or(0) as f64
            / 255.0
    });
    Some([r, g, b, 1.0])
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
    fn a_picture_stretched_on_one_axis_is_made_at_the_window_s_own_size() {
        let made = unstretched(CGSize::new(635.0, 660.0), (575.0, 660.0));
        assert_eq!((made.width, made.height), (575.0, 660.0));
        let made = unstretched(CGSize::new(575.5, 760.0), (575.0, 660.0));
        assert_eq!((made.width, made.height), (575.5, 660.0));
        let made = unstretched(CGSize::new(1.0, 2.0), (575.0, 660.0));
        assert_eq!((made.width, made.height), (1.0, 2.0));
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

    const BGRA_FIRST_LITTLE: u32 = 2 | 0x2000;

    fn rgba(r: u8, g: u8, b: u8, a: u8) -> [u8; 4] {
        [r, g, b, a]
    }

    /// 40 x 30 px: red left, green right, blue top, white bottom bands, black
    /// elsewhere; the top left corner square (`corner` px) is magenta.
    fn bands(corner: usize) -> impl Fn(usize, usize) -> [u8; 4] {
        move |x, y| {
            if x < corner && y < corner {
                rgba(255, 0, 255, 255)
            } else if x < EDGE_BAND {
                rgba(255, 0, 0, 255)
            } else if x >= 40 - EDGE_BAND {
                rgba(0, 255, 0, 255)
            } else if y < EDGE_BAND {
                rgba(0, 0, 255, 255)
            } else if y >= 30 - EDGE_BAND {
                rgba(255, 255, 255, 255)
            } else {
                rgba(0, 0, 0, 255)
            }
        }
    }

    fn only(left: bool, right: bool, top: bool, bottom: bool) -> Edges {
        Edges {
            left,
            right,
            top,
            bottom,
        }
    }

    #[test]
    fn each_edge_gives_the_colour_along_it() {
        let at = |e| median_along(40, 30, e, 6, bands(0));
        assert_eq!(
            at(only(true, false, false, false)),
            Some([1.0, 0.0, 0.0, 1.0])
        );
        assert_eq!(
            at(only(false, true, false, false)),
            Some([0.0, 1.0, 0.0, 1.0])
        );
        assert_eq!(
            at(only(false, false, true, false)),
            Some([0.0, 0.0, 1.0, 1.0])
        );
        assert_eq!(
            at(only(false, false, false, true)),
            Some([1.0, 1.0, 1.0, 1.0])
        );
    }

    #[test]
    fn the_rounded_corners_are_left_out() {
        // A 3 pt radius at 2x leaves out 6 px from each end of the band.
        let inset = corner_inset(3.0, 2.0);
        assert_eq!(inset, 6);
        let left = only(true, false, false, false);
        assert_eq!(
            median_along(40, 30, left, inset, bands(20)),
            Some([1.0, 0.0, 1.0, 1.0]),
            "a corner past the inset shows"
        );
        assert_eq!(
            median_along(40, 30, left, inset, |x, y| if y < inset {
                rgba(255, 0, 255, 255)
            } else {
                bands(0)(x, y)
            }),
            Some([1.0, 0.0, 0.0, 1.0])
        );
    }

    #[test]
    fn a_few_odd_pixels_do_not_change_the_median() {
        let left = only(true, false, false, false);
        let colour = median_along(40, 30, left, 0, |x, y| {
            if y % 7 == 0 {
                rgba(0, 255, 255, 255)
            } else if x == 0 {
                // Transparent, as WindowServer leaves the corners: not counted.
                rgba(0, 0, 0, 0)
            } else {
                rgba(51, 102, 153, 255)
            }
        });
        assert_eq!(colour, Some([0.2, 0.4, 0.6, 1.0]));
    }

    #[test]
    fn no_edge_or_no_opaque_pixel_gives_no_colour() {
        assert_eq!(median_along(40, 30, Edges::default(), 0, bands(0)), None);
        let all = only(true, true, true, true);
        assert_eq!(
            median_along(40, 30, all, 0, |_, _| rgba(9, 9, 9, 100)),
            None
        );
        assert_eq!(median_along(40, 30, all, 20, bands(0)).map(|c| c[3]), None);
    }

    #[test]
    fn windowserver_pixels_are_read_as_bgra() {
        let c = Channels::from_bitmap_info(BGRA_FIRST_LITTLE).unwrap();
        let pixel = u32::from_ne_bytes([0x30, 0x20, 0x10, 0xff]);
        assert_eq!(c.rgba(pixel), [0x10, 0x20, 0x30, 0xff]);
        let rgba_last_big = Channels::from_bitmap_info(3).unwrap();
        assert_eq!(rgba_last_big.rgba(pixel), [0x30, 0x20, 0x10, 0xff]);
        let argb_skip = Channels::from_bitmap_info(6).unwrap();
        assert_eq!(argb_skip.rgba(pixel), [0x20, 0x10, 0xff, 0xff]);
        assert_eq!(Channels::from_bitmap_info(2 | 0x1000), None, "16-bit order");
        assert_eq!(Channels::from_bitmap_info(0), None, "no alpha byte");
    }

    #[test]
    fn premultiplied_pixels_are_unpremultiplied() {
        let c = Channels::from_bitmap_info(BGRA_FIRST_LITTLE).unwrap();
        let pixel = u32::from_ne_bytes([0, 0, 125, 250]);
        assert_eq!(c.rgba(pixel), [128, 0, 0, 250]);
    }

    #[test]
    fn blocks_leave_out_the_pixels_past_the_last_whole_ones() {
        let b = Blocks::of(70, 40, |_, _| 0);
        assert_eq!((b.columns, b.rows, b.blocks.len()), (2, 1, 2));
    }
}
