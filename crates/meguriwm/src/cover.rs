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
    overlay::{
        self, CaOverlay, Order, Overlay, Overlays, Pixels,
        capture::{self as surfaces, CaStandIn, CapturedSurface, LockedSurface},
    },
    skylight::{self, ConnectionId},
    thread::{Qos, set_current_qos},
};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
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
/// Idle CA plates kept per display scale: a drag over many windows asks for one per
/// window that grows. More are destroyed.
const MAX_POOLED_PLATES_PER_SCALE: usize = 8;
/// Idle CA plates kept per scale however long they wait, so that the next episode
/// finds one made.
const WARM_PLATES_PER_SCALE: usize = 2;
/// How long an idle CA plate past the warm ones is kept.
const PLATE_IDLE_TTL: Duration = Duration::from_secs(60);
/// Set (to anything) to make plates CPU overlays as before, made and destroyed each time.
const NO_CA_PLATES: &str = "MEGURIWM_NO_CA_PLATES";
/// Idle CA stand-ins kept per display scale. A picture can be a whole window, which
/// its stand-in shows until it goes back to the pool, but no longer.
const MAX_POOLED_STAND_INS_PER_SCALE: usize = 6;
const WARM_STAND_INS_PER_SCALE: usize = 2;
const STAND_IN_IDLE_TTL: Duration = Duration::from_secs(60);
/// Set (to anything) to make stand-ins CPU overlays as before, made and destroyed each
/// time, of `CGImage` pictures.
const NO_CA_STAND_INS: &str = "MEGURIWM_NO_CA_STAND_INS";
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
                let ca_plates = overlay::ca_supported() && std::env::var_os(NO_CA_PLATES).is_none();
                let cpu_stand_ins = std::env::var_os(NO_CA_STAND_INS).is_some();
                Worker {
                    made: HashMap::new(),
                    plates: HashMap::new(),
                    stand_in_pool: StandInPool::default(),
                    pool: PlatePool::default(),
                    ca_plates,
                    ca_stand_ins: overlay::ca_supported() && !cpu_stand_ins,
                    surfaces: surfaces::iossck_supported() && !cpu_stand_ins,
                    pictures: HashMap::new(),
                    colors: HashMap::new(),
                    dying: VecDeque::new(),
                    inbox,
                    overlays,
                    cid,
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

/// Its overlays come before `overlays`, so that they go while their connection is there.
struct Worker {
    /// The stand-ins, until they go back to `stand_in_pool` (or are destroyed).
    made: HashMap<u32, StandIn>,
    /// The background plates, until they go back to `pool` (or are destroyed).
    plates: HashMap<u32, ActivePlate>,
    stand_in_pool: StandInPool<CaStandIn>,
    pool: PlatePool<CaOverlay>,
    /// Plates are CA overlays, kept and reused; else CPU overlays made each time.
    ca_plates: bool,
    /// Stand-ins are CA overlays, kept and reused; else CPU overlays made each time.
    ca_stand_ins: bool,
    /// Pictures are taken as `IOSurface`s ([`surfaces::capture_iosurface`]) first.
    surfaces: bool,
    pictures: HashMap<u32, Picture>,
    /// The colour each window's last plate had.
    colors: HashMap<WindowId, [f64; 4]>,
    /// When each stand-in or plate goes, and whether it may go back to its pool.
    dying: VecDeque<(Instant, u32, bool)>,
    inbox: Arc<Inbox>,
    overlays: Overlays,
    cid: ConnectionId,
}

/// A background plate, of one colour: a CA overlay is recoloured and reused, a CPU one
/// (without CA, or should making a CA one fail) is drawn and destroyed each time.
enum PlateOverlay {
    Ca(CaOverlay),
    Cpu(Overlay),
}

impl PlateOverlay {
    fn id(&self) -> u32 {
        match self {
            PlateOverlay::Ca(o) => o.id(),
            PlateOverlay::Cpu(o) => o.id(),
        }
    }
}

struct ActivePlate {
    overlay: PlateOverlay,
    scale: f64,
}

/// Idle plates by display scale (hundredths), the last given back first: a CA overlay
/// costs 10 to 100 times a CPU one to make and destroy, and WindowServer grew slower
/// after many (`docs/research/calayer-overlays.md`), so they are made once and kept.
/// Generic so that its rules are tested without WindowServer.
struct PlatePool<T> {
    idle: HashMap<u32, Vec<(Instant, T)>>,
}

impl<T> Default for PlatePool<T> {
    fn default() -> Self {
        Self {
            idle: HashMap::new(),
        }
    }
}

fn scale_key(scale: f64) -> u32 {
    (scale * 100.0).round() as u32
}

impl<T> PlatePool<T> {
    /// The plate given back last at `scale`, if any.
    fn borrow(&mut self, scale: f64) -> Option<T> {
        let key = scale_key(scale);
        let idle = self.idle.get_mut(&key)?;
        let plate = idle.pop().map(|(_, p)| p);
        if idle.is_empty() {
            self.idle.remove(&key);
        }
        plate
    }

    /// Keeps `plate`, idle since `now`, unless [`MAX_POOLED_PLATES_PER_SCALE`] are
    /// kept at `scale`: then it is given back, to be destroyed.
    fn release(&mut self, scale: f64, plate: T, now: Instant) -> Option<T> {
        let idle = self.idle.entry(scale_key(scale)).or_default();
        if idle.len() >= MAX_POOLED_PLATES_PER_SCALE {
            return Some(plate);
        }
        idle.push((now, plate));
        None
    }

    /// Takes out, to be destroyed, the plates idle `ttl` or longer at `now`, but the
    /// [`WARM_PLATES_PER_SCALE`] given back last at each scale.
    fn evict_idle(&mut self, now: Instant, ttl: Duration) -> Vec<T> {
        evict_stale(&mut self.idle, WARM_PLATES_PER_SCALE, now, ttl, |e| e.0)
            .into_iter()
            .map(|(_, p)| p)
            .collect()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.idle.values().map(Vec::len).sum()
    }
}

/// A stand-in: a CA overlay shows its picture as layer contents and is reused, a CPU
/// one (without CA, or should making a CA one fail) is drawn and destroyed each time.
enum StandIn {
    Ca(CaStandIn),
    Cpu(Overlay),
}

/// Idle CA stand-ins by display scale (hundredths), each with the size (points) its
/// window has, the last given back first, as [`PlatePool`]. The bridge places a stand-in
/// anchored right or bottom by its window's own size (`mg_translated_transform` in
/// `crates/meguri-dock/native/clip.h`), so one is borrowed at its picture's size: one
/// of that size within a point needs no reshape, another is reshaped once.
struct StandInPool<T> {
    idle: HashMap<u32, Vec<IdleStandIn<T>>>,
}

/// Given back at, of size (points).
type IdleStandIn<T> = (Instant, (f64, f64), T);

impl<T> Default for StandInPool<T> {
    fn default() -> Self {
        Self {
            idle: HashMap::new(),
        }
    }
}

/// Exact match on device pixels: a 0.5 px mismatch would trigger `kCAGravityResize`
/// resampling and soften text during a crossfade, so borrow without reshape only when
/// the pooled window matches the picture's pixel dimensions.
fn same_pixels(a: (f64, f64), b: (f64, f64), scale: f64) -> bool {
    (a.0 * scale).round() == (b.0 * scale).round() && (a.1 * scale).round() == (b.1 * scale).round()
}

impl<T> StandInPool<T> {
    /// The stand-in given back last at `scale` of exact `size` (in device pixels), with
    /// true; else the one given back last at `scale` of another size, with false, to
    /// reshape.
    fn borrow(&mut self, scale: f64, size: (f64, f64)) -> Option<(T, bool)> {
        let key = scale_key(scale);
        let idle = self.idle.get_mut(&key)?;
        let exact = idle
            .iter()
            .rposition(|&(_, s, _)| same_pixels(s, size, scale));
        // Taken out in place, so that the rest stay in the order they were given back.
        let (_, _, stand_in) = idle.remove(exact.unwrap_or(idle.len() - 1));
        if idle.is_empty() {
            self.idle.remove(&key);
        }
        Some((stand_in, exact.is_some()))
    }

    /// Keeps `stand_in` of `size`, idle since `now`, unless
    /// [`MAX_POOLED_STAND_INS_PER_SCALE`] are kept at `scale`: then it is given back,
    /// to be destroyed.
    fn release(&mut self, scale: f64, size: (f64, f64), stand_in: T, now: Instant) -> Option<T> {
        let idle = self.idle.entry(scale_key(scale)).or_default();
        if idle.len() >= MAX_POOLED_STAND_INS_PER_SCALE {
            return Some(stand_in);
        }
        idle.push((now, size, stand_in));
        None
    }

    /// As [`PlatePool::evict_idle`], keeping [`WARM_STAND_INS_PER_SCALE`].
    fn evict_idle(&mut self, now: Instant, ttl: Duration) -> Vec<T> {
        evict_stale(&mut self.idle, WARM_STAND_INS_PER_SCALE, now, ttl, |e| e.0)
            .into_iter()
            .map(|(_, _, t)| t)
            .collect()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.idle.values().map(Vec::len).sum()
    }
}

/// Takes out of each scale's idle entries, oldest first (they are given back in
/// order), those idle `ttl` or longer at `now`, but the `warm` given back last.
fn evict_stale<E>(
    idle: &mut HashMap<u32, Vec<E>>,
    warm: usize,
    now: Instant,
    ttl: Duration,
    at: impl Fn(&E) -> Instant,
) -> Vec<E> {
    let mut evicted = Vec::new();
    idle.retain(|_, idle| {
        let cold = idle.len().saturating_sub(warm);
        let stale = idle[..cold]
            .iter()
            .take_while(|e| now.saturating_duration_since(at(e)) >= ttl)
            .count();
        evicted.extend(idle.drain(..stale));
        !idle.is_empty()
    });
    evicted
}

/// A window's picture as taken: the `IOSurface` WindowServer made, or a `CGImage` of
/// it ([`overlay::capture`]) where the proxy is missing or refused.
enum Shot {
    Surface(CapturedSurface),
    Image(CFRetained<CGImage>),
}

impl Shot {
    /// A surface only when `surface` and it is BGRA, so that it is read in place;
    /// else, or should that fail, a `CGImage`.
    fn take(cid: ConnectionId, wid: u32, surface: bool) -> Option<Self> {
        if surface
            && let Some(s) = surfaces::capture_iosurface(cid, wid)
            && s.pixel_format() == surfaces::PIXEL_FORMAT_BGRA
        {
            return Some(Shot::Surface(s));
        }
        overlay::capture(cid, wid).map(Shot::Image)
    }

    fn size(&self, scale: f64) -> Option<CGSize> {
        match self {
            Shot::Surface(s) => s.size_pt(scale),
            Shot::Image(image) => overlay::picture_size(image, scale),
        }
    }

    /// Hashes a surface in place; copies an image's pixels first.
    fn blocks(&self) -> Option<Blocks> {
        match self {
            Shot::Surface(s) => s.lock_bgra().map(|l| Blocks::of_pixels(&l)),
            Shot::Image(image) => Pixels::of(image).map(|p| Blocks::of_pixels(&p)),
        }
    }
}

/// A picture kept to be hashed once its stand-in is answered for.
enum Kept {
    Surface(CapturedSurface),
    Pixels(Pixels),
}

impl Kept {
    fn blocks(&self) -> Option<Blocks> {
        match self {
            Kept::Surface(s) => s.lock_bgra().map(|l| Blocks::of_pixels(&l)),
            Kept::Pixels(p) => Some(Blocks::of_pixels(p)),
        }
    }
}

/// Whether a picture `picture` (points) is to be fitted to a stand-in of `size`, as
/// [`Overlay::draw_image`] draws it, rather than shown from its top left pixel for
/// pixel: when they differ by half a pixel or more along an axis.
fn stretched(picture: CGSize, size: CGSize, scale: f64) -> bool {
    let off = |a: f64, b: f64| (a - b).abs() * scale >= 0.5;
    off(picture.width, size.width) || off(picture.height, size.height)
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

/// The plates whose episodes ended, to go back to the pool: as a new window, ordered
/// out at level and sublevel 0, untransformed. The bridge's `Show::Away` (a reset and
/// an order-out) undoes its transform and clip, but leaves the sublevel it set, which
/// [`crate::place`] sets again only to another than 0. Its system alpha is the
/// bridge's, and plates are shown without one; their own alpha stays 1.
fn reset_for_pool(overlays: &Overlays, plates: &[&CaOverlay]) {
    if plates.is_empty() {
        return;
    }
    let Some(tx) = overlays.transaction() else {
        return;
    };
    for o in plates {
        let w = o.id();
        tx.set_level(w, 0);
        tx.set_sublevel(w, 0);
        tx.reset_transform(w, o.frame());
        // Last, so that nothing above can bring it in.
        tx.order(w, Order::Out, 0);
    }
    tx.commit();
}

struct Made {
    id: WindowId,
    ask: u64,
    stand_in: u32,
    level: i32,
    scale: f64,
    picture: Option<Kept>,
}

impl Worker {
    fn run(mut self, rx: mpsc::Receiver<Vec<Op>>) {
        // Its stand-ins are made while a drag goes on.
        set_current_qos(Qos::UserInteractive);
        let mut ops = Vec::new();
        loop {
            ops.clear();
            let first = match self.dying.front() {
                Some(&(at, ..)) => {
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
            if self.dying.front().is_some_and(|&(at, ..)| at <= now) {
                let _guard = overlay::lock_overlays();
                let mut pooled = Vec::new();
                let mut pooled_stand_ins = Vec::new();
                while let Some(&(at, w, poolable)) = self.dying.front()
                    && at <= now
                {
                    self.dying.pop_front();
                    self.pictures.remove(&w);
                    match self.made.remove(&w) {
                        // Its picture goes now, not with its next one.
                        Some(StandIn::Ca(mut o)) if poolable => {
                            o.clear_contents();
                            pooled_stand_ins.push(o);
                        }
                        // Destroyed, as before.
                        Some(StandIn::Cpu(o)) => drop(o),
                        // One the bridge did not take away keeps the clip and the
                        // alpha it last had there, and is not reused.
                        Some(StandIn::Ca(o)) => drop(o),
                        None => {}
                    }
                    match self.plates.remove(&w) {
                        // Clear colour on return so a late recolour never flashes the
                        // previous window's tint for a frame. A plate the bridge did
                        // not take away (`!poolable`) keeps its GlobalClip/alpha and is
                        // destroyed instead of reused.
                        Some(ActivePlate {
                            overlay: PlateOverlay::Ca(o),
                            scale,
                        }) if poolable => {
                            o.set_background_color([0.0, 0.0, 0.0, 0.0]);
                            pooled.push((scale, o));
                        }
                        // Destroyed, as before.
                        Some(ActivePlate {
                            overlay: PlateOverlay::Cpu(_) | PlateOverlay::Ca(_),
                            ..
                        })
                        | None => {}
                    }
                }
                let resets = pooled.iter().map(|(_, o)| o);
                reset_for_pool(
                    &self.overlays,
                    &resets
                        .chain(pooled_stand_ins.iter().map(CaStandIn::overlay))
                        .collect::<Vec<_>>(),
                );
                for (scale, o) in pooled {
                    // One past the pool's room is destroyed here.
                    drop(self.pool.release(scale, o, now));
                }
                for o in pooled_stand_ins {
                    let size = (o.frame().size.width, o.frame().size.height);
                    drop(self.stand_in_pool.release(o.scale(), size, o, now));
                }
            }
            let evicted = self.pool.evict_idle(now, PLATE_IDLE_TTL);
            let evicted_stand_ins = self.stand_in_pool.evict_idle(now, STAND_IN_IDLE_TTL);
            if !evicted.is_empty() || !evicted_stand_ins.is_empty() {
                let _guard = overlay::lock_overlays();
                drop(evicted);
                drop(evicted_stand_ins);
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
                    Some((stand_in, picture)) => burst.made.push(Made {
                        id,
                        ask,
                        stand_in,
                        level,
                        scale,
                        picture,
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
                if !self.made.contains_key(&stand_in) && !self.plates.contains_key(&stand_in) {
                    return;
                }
                if order_out {
                    burst.order_out.push(stand_in);
                }
                // The bridge took it away (or never showed it), undoing what it set.
                self.dying
                    .push_back((Instant::now() + LINGER, stand_in, !order_out));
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
                checks: m.picture.is_some(),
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
            if let Some(blocks) = m.picture.as_ref().and_then(Kept::blocks) {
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
    ) -> Option<(u32, Option<Kept>)> {
        let shot = Shot::take(self.cid, id.0, self.surfaces && self.ca_stand_ins)?;
        let radius =
            read_radius.then(|| skylight::corner_radius(self.cid, id.0).unwrap_or(FALLBACK_RADIUS));
        self.inbox.cover(Reply::Pictured { id, ask, radius });
        let picture = shot.size(scale)?;
        // Copies an image's bitmap only when a plate is asked for: `and` would copy it
        // always. A surface is read in place.
        let mut copied = None;
        if let Some(edges) = plate {
            let radius = radius.unwrap_or(FALLBACK_RADIUS);
            *color = match &shot {
                Shot::Surface(s) => s
                    .lock_bgra()
                    .and_then(|l| edge_color(&l, Channels::SURFACE, edges, radius, scale)),
                Shot::Image(image) => {
                    copied = Pixels::of(image);
                    copied.as_ref().and_then(|p| {
                        Channels::from_bitmap_info(p.bitmap_info())
                            .and_then(|channels| edge_color(p, channels, edges, radius, scale))
                    })
                }
            };
        }
        let frame = CGRect::new(CGPoint::new(origin.0, origin.1), unstretched(picture, size));
        let stand_in = {
            let _guard = overlay::lock_overlays();
            self.stand_in(id, frame, scale, picture, &shot)?
        };
        let kept = if fits(picture.width, picture.height, size) {
            match shot {
                Shot::Surface(s) => Some(Kept::Surface(s)),
                Shot::Image(image) => copied.or_else(|| Pixels::of(&image)).map(Kept::Pixels),
            }
        } else {
            None
        };
        Some((stand_in, kept))
    }

    /// Shows `shot` (of `picture` points) in a stand-in at `frame`: a CA one from the
    /// pool or else a new one, when stand-ins are CA overlays, or else a CPU one. A
    /// first CA one that cannot be made makes stand-ins CPU overlays from then on.
    /// Under the overlay lock.
    fn stand_in(
        &mut self,
        id: WindowId,
        frame: CGRect,
        scale: f64,
        picture: CGSize,
        shot: &Shot,
    ) -> Option<u32> {
        if let Some(mut o) = self.ca_stand_in(frame, scale) {
            let stretch = stretched(picture, o.frame().size, scale);
            match shot {
                Shot::Surface(s) => o.set_surface(s, stretch),
                Shot::Image(image) => o.set_cgimage(image, stretch),
            }
            let w = o.id();
            self.made.insert(w, StandIn::Ca(o));
            return Some(w);
        }
        let retaken;
        let image = match shot {
            Shot::Image(image) => image,
            // Only once: CA stand-ins are given up with the first that fails.
            Shot::Surface(_) => {
                retaken = overlay::capture(self.cid, id.0)?;
                &retaken
            }
        };
        let o = self.overlays.create(frame, scale)?;
        o.draw_image(image);
        let w = o.id();
        self.made.insert(w, StandIn::Cpu(o));
        Some(w)
    }

    /// A CA stand-in of `frame`'s size: one of the pool's at that size as it is (its
    /// origin the first it had, as a plate's: its transform alone places it), another
    /// of the pool's reshaped to `frame`, or else a new one. Under the overlay lock.
    fn ca_stand_in(&mut self, frame: CGRect, scale: f64) -> Option<CaStandIn> {
        if !self.ca_stand_ins {
            return None;
        }
        let size = (frame.size.width, frame.size.height);
        // One WindowServer would not reshape is destroyed.
        if let Some((mut o, same_size)) = self.stand_in_pool.borrow(scale, size)
            && (same_size || o.reshape(frame))
        {
            return Some(o);
        }
        let o = CaStandIn::new(&self.overlays, frame, scale);
        if o.is_none() {
            self.ca_stand_ins = false;
            eprintln!(
                "meguriwm: could not make a Core Animation stand-in; stand-ins are drawn instead"
            );
        }
        o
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
            self.ca_plate(origin, scale).map_or_else(
                || {
                    let frame =
                        CGRect::new(CGPoint::new(origin.0, origin.1), CGSize::new(1.0, 1.0));
                    self.overlays.create(frame, scale).map(|o| {
                        o.fill(color);
                        PlateOverlay::Cpu(o)
                    })
                },
                |o| {
                    o.set_background_color(color);
                    Some(PlateOverlay::Ca(o))
                },
            )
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
        self.plates.insert(plate, ActivePlate { overlay: o, scale });
        burst.plates.push(Plated {
            id,
            ask,
            plate,
            level,
        });
    }

    /// A CA plate from the pool, or else a new one, when plates are CA overlays.
    /// Reused at its first origin: moved now, the move could land after the bridge
    /// set its transform, and shift it (its transform alone places it on screen, and
    /// [`Worker::finish`] brings it to the window's Space). A first one that cannot
    /// be made makes plates CPU overlays from then on. Under the overlay lock.
    fn ca_plate(&mut self, origin: (f64, f64), scale: f64) -> Option<CaOverlay> {
        if !self.ca_plates {
            return None;
        }
        if let Some(o) = self.pool.borrow(scale) {
            return Some(o);
        }
        let frame = CGRect::new(CGPoint::new(origin.0, origin.1), CGSize::new(1.0, 1.0));
        let o = self.overlays.create_ca(frame, scale);
        if o.is_none() {
            self.ca_plates = false;
            eprintln!("meguriwm: could not make a Core Animation plate; plates are drawn instead");
        }
        o
    }

    fn check(&self, id: WindowId, stand_in: u32, size: (f64, f64)) -> Paint {
        let Some(before) = self.pictures.get(&stand_in) else {
            return Paint::New;
        };
        let now = Shot::take(self.cid, id.0, self.surfaces)
            .filter(|shot| {
                shot.size(before.scale)
                    .is_some_and(|p| fits(p.width, p.height, size))
            })
            .and_then(|shot| shot.blocks());
        match now {
            Some(now) => before.blocks.paint(&now),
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

    fn of_pixels(pixels: &impl PixelRead) -> Self {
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

/// A picture's pixels from the top left, each its 4 bytes in memory order: a copy
/// ([`Pixels`]) or a surface read in place ([`LockedSurface`]) give the same values.
pub trait PixelRead {
    fn width(&self) -> usize;
    fn height(&self) -> usize;
    fn at(&self, x: usize, y: usize) -> u32;
}

impl PixelRead for Pixels {
    fn width(&self) -> usize {
        Pixels::width(self)
    }

    fn height(&self) -> usize {
        Pixels::height(self)
    }

    fn at(&self, x: usize, y: usize) -> u32 {
        Pixels::at(self, x, y)
    }
}

impl PixelRead for LockedSurface<'_> {
    fn width(&self) -> usize {
        LockedSurface::width(self)
    }

    fn height(&self) -> usize {
        LockedSurface::height(self)
    }

    fn at(&self, x: usize, y: usize) -> u32 {
        LockedSurface::at(self, x, y)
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
    /// A captured `IOSurface`'s ([`surfaces::PIXEL_FORMAT_BGRA`]): blue, green, red,
    /// premultiplied alpha in memory order, as `from_bitmap_info` reads WindowServer's
    /// `CGImage`s (premultiplied first, 32-bit little endian).
    pub const SURFACE: Channels = Channels {
        rgb: [2, 1, 0],
        alpha: Some(3),
        premultiplied: true,
    };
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
    pixels: &impl PixelRead,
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
    fn a_plate_comes_back_only_at_its_scale_the_last_given_back_first() {
        let mut pool = PlatePool::default();
        let now = Instant::now();
        assert_eq!(pool.borrow(2.0), None);
        assert_eq!(pool.release(2.0, 'a', now), None);
        assert_eq!(pool.release(2.0, 'b', now), None);
        assert_eq!(pool.release(1.0, 'c', now), None);
        assert_eq!(pool.borrow(1.5), None);
        assert_eq!(pool.borrow(2.0), Some('b'));
        assert_eq!(pool.borrow(2.0), Some('a'));
        assert_eq!(pool.borrow(2.0), None);
        assert_eq!(pool.borrow(1.0), Some('c'));
        assert_eq!(pool.len(), 0);
    }

    #[test]
    fn scales_alike_to_a_hundredth_share_plates() {
        let mut pool = PlatePool::default();
        assert_eq!(pool.release(2.0, 1, Instant::now()), None);
        assert_eq!(pool.borrow(2.000_1), Some(1));
        assert_eq!(pool.release(1.0, 2, Instant::now()), None);
        assert_eq!(pool.borrow(1.01), None);
    }

    #[test]
    fn a_full_pool_gives_back_the_plate_to_destroy() {
        let mut pool = PlatePool::default();
        let now = Instant::now();
        for i in 0..MAX_POOLED_PLATES_PER_SCALE {
            assert_eq!(pool.release(2.0, i, now), None);
        }
        assert_eq!(pool.release(2.0, 99, now), Some(99));
        assert_eq!(pool.release(1.0, 7, now), None, "another scale has room");
        assert_eq!(pool.len(), MAX_POOLED_PLATES_PER_SCALE + 1);
    }

    #[test]
    fn long_idle_plates_go_but_the_warm_ones() {
        let mut pool = PlatePool::default();
        let start = Instant::now();
        let ttl = Duration::from_secs(60);
        for i in 0..5 {
            pool.release(2.0, i, start + Duration::from_secs(i));
        }
        pool.release(1.0, 10, start);
        assert!(
            pool.evict_idle(start + ttl - Duration::from_secs(1), ttl)
                .is_empty()
        );
        // At start + 62 s, those given back at 0, 1 and 2 s are 60 s idle or more; the
        // two last are kept warm whatever.
        let mut gone = pool.evict_idle(start + ttl + Duration::from_secs(2), ttl);
        gone.sort();
        assert_eq!(gone, vec![0, 1, 2]);
        let gone = pool.evict_idle(start + ttl * 10, ttl);
        assert!(gone.is_empty(), "{gone:?}");
        assert_eq!(pool.borrow(2.0), Some(4));
        assert_eq!(pool.borrow(2.0), Some(3));
        assert_eq!(pool.borrow(1.0), Some(10), "one alone is warm");
    }

    #[test]
    fn a_stand_in_of_the_picture_s_size_is_borrowed_first() {
        let mut pool = StandInPool::default();
        let now = Instant::now();
        assert!(pool.borrow(2.0, (300.0, 200.0)).is_none());
        assert_eq!(pool.release(2.0, (300.0, 200.0), 'a', now), None);
        assert_eq!(pool.release(2.0, (640.0, 480.0), 'b', now), None);
        assert_eq!(pool.release(2.0, (800.0, 600.0), 'c', now), None);
        // Exact pixel match avoids `kCAGravityResize` resampling; a 0.5 pt diff at 2x
        // (1 px) triggers reshape instead of reusing as-is.
        assert_eq!(pool.borrow(2.0, (300.0, 200.0)), Some(('a', true)));
        assert_eq!(pool.borrow(2.0, (640.0, 480.0)), Some(('b', true)));
        assert_eq!(pool.borrow(2.0, (800.5, 600.0)), Some(('c', false)));
        assert_eq!(pool.len(), 0);
    }

    #[test]
    fn a_stand_in_of_another_size_is_borrowed_to_reshape() {
        let mut pool = StandInPool::default();
        let now = Instant::now();
        assert_eq!(pool.release(2.0, (300.0, 200.0), 'a', now), None);
        assert_eq!(pool.release(2.0, (640.0, 480.0), 'b', now), None);
        assert_eq!(pool.borrow(2.0, (302.0, 200.0)), Some(('b', false)));
        assert_eq!(pool.borrow(2.0, (1.0, 2.0)), Some(('a', false)));
        assert!(pool.borrow(2.0, (300.0, 200.0)).is_none());
    }

    #[test]
    fn stand_ins_come_back_only_at_their_scale() {
        let mut pool = StandInPool::default();
        let now = Instant::now();
        assert_eq!(pool.release(1.0, (300.0, 200.0), 'a', now), None);
        assert_eq!(pool.release(2.0, (300.0, 200.0), 'b', now), None);
        assert!(pool.borrow(1.5, (300.0, 200.0)).is_none());
        assert_eq!(pool.borrow(2.000_1, (300.0, 200.0)), Some(('b', true)));
        assert!(pool.borrow(2.0, (300.0, 200.0)).is_none());
        assert_eq!(pool.borrow(1.0, (10.0, 10.0)), Some(('a', false)));
    }

    #[test]
    fn a_full_stand_in_pool_gives_back_the_one_to_destroy() {
        let mut pool = StandInPool::default();
        let now = Instant::now();
        for i in 0..MAX_POOLED_STAND_INS_PER_SCALE {
            assert_eq!(pool.release(2.0, (100.0, 100.0), i, now), None);
        }
        assert_eq!(pool.release(2.0, (100.0, 100.0), 99, now), Some(99));
        assert_eq!(pool.release(1.0, (100.0, 100.0), 7, now), None);
        assert_eq!(pool.len(), MAX_POOLED_STAND_INS_PER_SCALE + 1);
    }

    #[test]
    fn long_idle_stand_ins_go_but_the_warm_ones() {
        let mut pool = StandInPool::default();
        let start = Instant::now();
        let ttl = STAND_IN_IDLE_TTL;
        for i in 0..5_u64 {
            pool.release(
                2.0,
                (100.0 + i as f64 * 10.0, 100.0),
                i,
                start + Duration::from_secs(i),
            );
        }
        assert!(
            pool.evict_idle(start + ttl - Duration::from_secs(1), ttl)
                .is_empty()
        );
        // A stand-in taken out of the middle leaves the rest in order.
        assert_eq!(pool.borrow(2.0, (110.0, 100.0)), Some((1, true)));
        let gone = pool.evict_idle(start + ttl + Duration::from_secs(2), ttl);
        assert_eq!(gone, vec![0, 2]);
        assert!(pool.evict_idle(start + ttl * 10, ttl).is_empty());
        assert_eq!(pool.len(), WARM_STAND_INS_PER_SCALE);
        assert_eq!(pool.borrow(2.0, (1.0, 1.0)), Some((4, false)));
        assert_eq!(pool.borrow(2.0, (1.0, 1.0)), Some((3, false)));
    }

    #[test]
    fn a_picture_is_fitted_only_when_it_is_not_the_stand_in_s_size() {
        let size = CGSize::new(575.0, 660.0);
        assert!(!stretched(CGSize::new(575.0, 660.0), size, 2.0));
        // A quarter pixel off is drawn pixel for pixel.
        assert!(!stretched(CGSize::new(575.125, 660.0), size, 2.0));
        assert!(stretched(CGSize::new(575.25, 660.0), size, 2.0));
        // As a stretched picture is made: the stand-in at the window's own size.
        let picture = CGSize::new(635.0, 660.0);
        assert!(stretched(
            picture,
            unstretched(picture, (575.0, 660.0)),
            2.0
        ));
        let picture = CGSize::new(1.0, 2.0);
        assert!(!stretched(
            picture,
            unstretched(picture, (575.0, 660.0)),
            2.0
        ));
    }

    /// BGRA bytes of `rgba`.
    fn bgra(rgba: impl Fn(usize, usize) -> [u8; 4]) -> impl Fn(usize, usize) -> [u8; 4] {
        move |x, y| {
            let [r, g, b, a] = rgba(x, y);
            [b, g, r, a]
        }
    }

    #[test]
    fn surface_channels_are_those_of_windowserver_images() {
        assert_eq!(
            Channels::from_bitmap_info(BGRA_FIRST_LITTLE),
            Some(Channels::SURFACE)
        );
    }

    #[test]
    fn a_surface_read_in_place_gives_the_edge_colours() {
        let Some(surface) = CapturedSurface::new_bgra(40, 30, bgra(bands(0))) else {
            eprintln!("no IOSurface: skipped");
            return;
        };
        let locked = surface.lock_bgra().expect("BGRA");
        let at = |e| edge_color(&locked, Channels::SURFACE, e, 3.0, 2.0);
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
    fn a_surface_hashes_as_the_same_picture_copied() {
        let pixel = text(0);
        let bytes = |x, y| u32::to_ne_bytes(pixel(x, y));
        let Some(surface) = CapturedSurface::new_bgra(200, 100, bytes) else {
            eprintln!("no IOSurface: skipped");
            return;
        };
        let locked = surface.lock_bgra().expect("BGRA");
        let read = Blocks::of_pixels(&locked);
        let copied = Blocks::of(200, 100, &pixel);
        assert_eq!((read.columns, read.rows), (copied.columns, copied.rows));
        assert_eq!(read.blocks, copied.blocks);
        assert_eq!(copied.paint(&read), Paint::Old);
    }

    #[test]
    fn blocks_leave_out_the_pixels_past_the_last_whole_ones() {
        let b = Blocks::of(70, 40, |_, _| 0);
        assert_eq!((b.columns, b.rows, b.blocks.len()), (2, 1, 2));
    }
}
