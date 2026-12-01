//! The thread that makes, draws and orders the border overlays.

use super::{
    EPSILON, Op, Reply,
    pool::{BorderPool, Quarantine, same_size},
};
use crate::core::Inbox;
use meguri_core::{
    BorderAngle, Glow, Look, Rect, Size, Style, WindowId,
    border::{outset, ring},
};
use meguri_sys::{
    overlay::{
        self, Order, Overlay, Overlays, Ring, Transaction,
        border::{BorderLook, CaBorder, GlowLook, Spin, detach_ordering_group},
    },
    skylight::{self, ConnectionId},
    thread::{Qos, set_current_qos},
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use std::{
    collections::HashMap,
    sync::{Arc, mpsc},
    thread,
    time::Instant,
};

/// The corner radius used when WindowServer does not give one (JankyBorders' 9).
pub(super) const FALLBACK_RADIUS: f64 = 9.0;

/// Set (to anything), borders are CPU overlays even where Core Animation ones work.
const NO_CA: &str = "MEGURIWM_NO_CA_BORDERS";

pub(super) fn ca_enabled() -> bool {
    overlay::ca_supported() && std::env::var_os(NO_CA).is_none()
}

/// Colours a gradient is sampled at for its `CAGradientLayer`, which mixes in sRGB
/// between them: this many keep a mix of two far colours (red to green) within a
/// step or two of Hyprland's OkLab one.
const GRADIENT_SAMPLES: usize = 24;

/// The painter's WindowServer calls block while it is busy (in
/// `tools/fixture/tile_e2e.py` making an overlay took up to 13 ms, reading a corner
/// radius 7.5 ms, drawing 6.7 ms), so it runs apart from the core's frames.
pub(super) fn spawn(style: Style, inbox: Arc<Inbox>) -> std::io::Result<mpsc::Sender<Vec<Op>>> {
    let (tx, rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("meguri-borders".into())
        .spawn(move || {
            // Overlays stay on the thread that made them.
            let Some(overlays) = Overlays::new() else {
                let _ = ready_tx.send(false);
                return;
            };
            let ca = ca_enabled();
            let _ = ready_tx.send(true);
            Painter {
                cid: overlays.connection(),
                width: style.width,
                glow: style.glow,
                ca,
                spin: style.angle,
                painted: HashMap::new(),
                dying: Quarantine::default(),
                pool: BorderPool::default(),
                inbox,
                overlays,
            }
            .run(rx);
        })?;
    if !ready_rx.recv().unwrap_or(false) {
        return Err(std::io::Error::other(
            "no WindowServer connection for the border windows",
        ));
    }
    Ok(tx)
}

struct Painter {
    cid: ConnectionId,
    width: f64,
    glow: Glow,
    /// Whether to make Core Animation overlays; false once making one failed.
    ca: bool,
    spin: Option<BorderAngle>,
    painted: HashMap<WindowId, Painted>,
    /// Released, until the bridge can no longer reset them for their old window.
    dying: Quarantine<Box<CaBorder>>,
    pool: BorderPool<Box<CaBorder>>,
    inbox: Arc<Inbox>,
    /// Last, so that every overlay above goes while the connection is still there.
    overlays: Overlays,
}

enum Surface {
    Cpu(Overlay),
    Ca(Box<CaBorder>),
}

impl Surface {
    fn id(&self) -> u32 {
        match self {
            Surface::Cpu(o) => o.id(),
            Surface::Ca(b) => b.id(),
        }
    }
}

struct Painted {
    surface: Surface,
    around: Rect,
    curved: Size,
    /// Screen-space `(shown, inner_corners)` while Dock scales a CA border.
    fitted: Option<(Size, Size)>,
    radius: f64,
    color: Look,
    scale: f64,
    /// The part of the screen the ring may show in (global top-left points), as a
    /// viewport cuts its window ([`Op::Cut`]); None shows all of it.
    cut: Option<Rect>,
}

/// The ring's geometry as the painter sets it.
#[derive(Clone, Copy)]
struct Shape {
    width: f64,
    /// `None` without one, or with CPU overlays, which draw none.
    glow: Option<Glow>,
}

/// What a batch needs read from WindowServer, read before the overlay lock is taken:
/// a read waits on WindowServer as long as it is busy (7.5 ms for a corner radius),
/// and the cover's and the dim's overlays wait on the lock meanwhile.
#[derive(Default)]
struct Reads {
    radii: HashMap<WindowId, f64>,
    spaces: HashMap<WindowId, u64>,
}

/// The first draw into an overlay after a reshape (or order and move) holds
/// `SLSDeviceLock` (via `CGSWindowUpdateBackingStoreData` and
/// `SLSConnectionSynchronizeSLSCATransaction`) until WindowServer applied this
/// connection's earlier commits: 500 ms right after one while apps resized, stalling
/// their resizes and the core's reads too. With a commit per overlay, the second of two
/// reshaped waited so in 12 of 40 batches (`tools/fixture/tile_e2e.py`), hence draw
/// all, commit once; a draw right after the previous batch's commit can still wait
/// (1 run of 39). Synchronous commits (`SLSTransactionCommit` with 1) took up to 50 ms
/// and did not stop the waits. Core Animation overlays draw through none of that.
#[derive(Default)]
struct Burst {
    tx: Option<Transaction>,
    /// Sent once any accompanying raise has committed.
    made: Vec<Reply>,
    settled: Vec<WindowId>,
    /// Released after the commit, which may still name them.
    released: Vec<Painted>,
}

impl Burst {
    fn tx(&mut self, overlays: &Overlays) -> Option<&Transaction> {
        if self.tx.is_none() {
            self.tx = overlays.transaction();
        }
        self.tx.as_ref()
    }
}

impl Painter {
    fn run(mut self, rx: mpsc::Receiver<Vec<Op>>) {
        // Borders move along with the windows the core animates.
        set_current_qos(Qos::UserInteractive);
        let mut ops = Vec::new();
        loop {
            let next = [self.pool.next_expiry(), self.dying.next_release()]
                .into_iter()
                .flatten()
                .min();
            let first = match next {
                Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Ok(first) => first,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        self.expire();
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                },
                None => match rx.recv() {
                    Ok(first) => first,
                    Err(_) => break,
                },
            };
            ops.clear();
            ops.extend(first);
            ops.extend(rx.try_iter().flatten());
            // What waited long enough can be lent to this batch's new windows.
            self.expire();
            self.paint(&ops);
        }
    }

    /// Into the pool once their wait is over; out of it after its TTL.
    fn expire(&mut self) {
        let now = Instant::now();
        let mut gone = Vec::new();
        for (scale, b) in self.dying.release(now) {
            gone.extend(self.pool.give(scale, b, now));
        }
        gone.extend(self.pool.expire(now));
        if !gone.is_empty() {
            let _guard = overlay::lock_overlays();
            drop(gone);
        }
    }

    fn shape(&self) -> Shape {
        Shape {
            width: self.width,
            glow: (self.ca && self.glow.shows()).then_some(self.glow),
        }
    }

    /// The overlay's frame around a window at `frame`.
    fn reach(&self, frame: Rect) -> CGRect {
        cg(outset(frame, self.width))
    }

    fn read(&self, ops: &[Op]) -> Reads {
        let mut reads = Reads::default();
        for op in ops {
            match *op {
                Op::Make { id, .. } => {
                    reads.radii.entry(id).or_insert_with(|| {
                        skylight::corner_radius(self.cid, id.0).unwrap_or(FALLBACK_RADIUS)
                    });
                }
                Op::Raise {
                    id, space: true, ..
                } if !reads.spaces.contains_key(&id)
                    && (self.painted.contains_key(&id) || reads.radii.contains_key(&id)) =>
                {
                    if let Some(&s) = skylight::window_spaces(self.cid, id.0).first() {
                        reads.spaces.insert(id, s);
                    }
                }
                _ => {}
            }
        }
        reads
    }

    fn paint(&mut self, ops: &[Op]) {
        let reads = self.read(ops);
        // Any border resized on screen: the bridge may still scale it, and its new
        // shape must not show before it is placed. Holding waits for a refresh (8 ms
        // at 144 Hz, against 1.2 to 1.6 ms without, `examples/border.rs`), hence once
        // per batch. Core Animation overlays keep it: 20 settles in 20 showed no bad
        // frame with it (`docs/design/gpu-decorations.md` §5 #5).
        let reshapes_shown = ops.iter().any(|op| match op {
            Op::Place { id, frame, .. } => self
                .painted
                .get(id)
                .is_some_and(|p| !p.around.size.approx_eq(&frame.size, EPSILON)),
            _ => false,
        });
        let guard = overlay::lock_overlays();
        let hold = reshapes_shown.then(|| self.overlays.hold_updates());
        let mut burst = Burst::default();
        for (i, op) in ops.iter().enumerate() {
            if !superseded(op, &ops[i + 1..]) {
                self.apply(*op, &reads, &mut burst);
            }
        }
        if let Some(tx) = burst.tx {
            tx.commit();
        }
        drop(hold);
        // Core Animation ones wait before they are lent again; the rest go.
        let now = Instant::now();
        for p in burst.released {
            match p.surface {
                Surface::Ca(b) => self.dying.hold(p.scale, b, now),
                Surface::Cpu(o) => drop(o),
            }
        }
        drop(guard);
        for reply in burst.made {
            self.inbox.border(reply);
        }
        for id in burst.settled {
            self.inbox.border(Reply::Settled { id });
        }
    }

    fn apply(&mut self, op: Op, reads: &Reads, burst: &mut Burst) {
        let shape = self.shape();
        match op {
            Op::Make {
                id,
                make,
                frame,
                scale,
                color,
            } => {
                let radius = reads.radii.get(&id).copied().unwrap_or(FALLBACK_RADIUS);
                let reply = self.make(id, make, frame, scale, color, radius, burst);
                burst.made.push(reply);
            }
            Op::Raise {
                id,
                level,
                sublevel,
                space,
                show,
            } => {
                let Some(p) = self.painted.get_mut(&id) else {
                    return;
                };
                if show && let Surface::Ca(b) = &mut p.surface {
                    b.set_visible(true);
                }
                let wid = p.surface.id();
                if space && let Some(&s) = reads.spaces.get(&id) {
                    self.overlays.move_to_space(wid, s);
                }
                if let Some(tx) = burst.tx(&self.overlays) {
                    tx.set_level(wid, level);
                    tx.set_sublevel(wid, sublevel);
                    tx.order(wid, Order::Above, id.0);
                    if show {
                        tx.set_alpha(wid, 1.0);
                    }
                }
            }
            Op::Hide { id } => {
                if let Some(p) = self.painted.get_mut(&id) {
                    if let Surface::Ca(b) = &mut p.surface {
                        b.set_visible(false);
                    }
                    if let Some(tx) = burst.tx(&self.overlays) {
                        tx.set_alpha(p.surface.id(), 0.0);
                        tx.order(p.surface.id(), Order::Out, 0);
                    }
                }
            }
            Op::Place {
                id,
                frame,
                color,
                settle,
            } => {
                if let Some(p) = self.painted.get_mut(&id) {
                    p.place(burst.tx(&self.overlays), shape, frame, color);
                }
                if settle {
                    burst.settled.push(id);
                }
            }
            Op::Recolor { id, color } => {
                if let Some(p) = self.painted.get_mut(&id) {
                    p.redraw(shape, color, p.curved);
                }
            }
            Op::Curve { id, window } => {
                if let Some(p) = self.painted.get_mut(&id) {
                    p.redraw(shape, p.color, window);
                }
            }
            Op::Fit { id, shown, corners } => {
                if let Some(p) = self.painted.get_mut(&id) {
                    p.fit(shape, shown, corners);
                }
            }
            Op::Cut { id, to } => {
                if let Some(p) = self.painted.get_mut(&id) {
                    p.set_cut(shape, to);
                }
            }
            Op::Spin { id } => {
                if let Some(Painted {
                    surface: Surface::Ca(b),
                    ..
                }) = self.painted.get_mut(&id)
                {
                    b.spin_once();
                }
            }
            Op::Restyle { angle, glow } => {
                self.spin = angle;
                self.glow = glow;
                let (spin, shape) = (spin(angle), self.shape());
                for p in self.painted.values_mut() {
                    if let Surface::Ca(b) = &mut p.surface {
                        b.set_spin(spin);
                        // The glow, at once.
                        p.set_look(shape);
                    }
                }
            }
            Op::Release { id } => {
                let Some(mut p) = self.painted.remove(&id) else {
                    return;
                };
                let at = self.reach(p.around);
                if let Surface::Ca(b) = &mut p.surface {
                    // As made: ordered out, transparent, untransformed, at no level,
                    // and in no window's ordering group.
                    let wid = b.id();
                    if let Some(tx) = burst.tx(&self.overlays) {
                        tx.set_alpha(wid, 0.0);
                        tx.order(wid, Order::Out, 0);
                        tx.set_level(wid, 0);
                        tx.set_sublevel(wid, 0);
                        tx.reset_transform(wid, at);
                    }
                    detach_ordering_group(self.cid, wid);
                    b.reset();
                }
                burst.released.push(p);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn make(
        &mut self,
        id: WindowId,
        make: u64,
        frame: Rect,
        scale: f64,
        color: Look,
        radius: f64,
        burst: &mut Burst,
    ) -> Reply {
        let to = self.reach(frame);
        let surface = if self.ca {
            self.lend(to, scale, burst)
        } else {
            None
        };
        let surface = match surface {
            Some(s) => s,
            None => match self.overlays.create(to, scale) {
                Some(o) => Surface::Cpu(o),
                None => return Reply::Failed { id, make },
            },
        };
        let mut p = Painted {
            surface,
            around: frame,
            curved: frame.size,
            fitted: None,
            radius,
            color,
            scale,
            cut: None,
        };
        if let Surface::Ca(b) = &mut p.surface {
            // Ordered out and transparent until raised (`Op::Raise { show: true }`): no
            // turn may run for a border nobody sees, as one parked while it is `ready`.
            b.set_visible(false);
            b.set_spin(spin(self.spin));
        }
        p.draw(self.shape());
        let window = p.surface.id();
        self.painted.insert(id, p);
        Reply::Made {
            id,
            make,
            window,
            radius,
        }
    }

    /// A pooled Core Animation overlay at `to`, or a new one. None if neither works,
    /// and then no more are tried: every border after is a CPU one.
    fn lend(&mut self, to: CGRect, scale: f64, burst: &mut Burst) -> Option<Surface> {
        if let Some(mut b) = self.pool.take(scale) {
            let size = b.frame().size;
            let reshaped = same_size((size.width, size.height), (to.size.width, to.size.height))
                || b.reshape_unseen(to);
            if reshaped {
                if let Some(tx) = burst.tx(&self.overlays) {
                    tx.move_to(b.id(), to.origin);
                    tx.reset_transform(b.id(), to);
                }
                return Some(Surface::Ca(b));
            }
            // One that cannot be reshaped is not kept.
            drop(b);
        }
        let made = self.overlays.create_ca_border(to, scale);
        if made.is_none() {
            self.ca = false;
            burst.made.push(Reply::CpuFallback);
            eprintln!(
                "meguriwm: could not create a Core Animation border window; borders are \
                 now solid rings of their first colour, without gradients or a glow"
            );
        }
        made.map(|b| Surface::Ca(Box::new(b)))
    }
}

fn spin(angle: Option<BorderAngle>) -> Spin {
    match angle {
        Some(a) if a.looping => Spin::Loop(a.duration),
        Some(a) => Spin::Once(a.duration),
        None => Spin::Still,
    }
}

/// Hyprland's inner glow falls off as `(1 - d / range)^power` from the window's edge (a
/// mean of `range / (power + 1)`); a Core Animation shadow's blur reaches about twice
/// its radius.
fn glow_radius(glow: &Glow) -> f64 {
    2.0 * glow.range / (f64::from(glow.render_power.max(1)) + 1.0)
}

/// What a [`BorderLook`] borrows.
struct LookParts {
    bounds: CGSize,
    shown: CGSize,
    radius: CGSize,
    width: f64,
    colors: Vec<[f64; 4]>,
    angle: f64,
    glow: Option<GlowLook>,
}

impl LookParts {
    fn look(&self) -> BorderLook<'_> {
        BorderLook {
            bounds: self.bounds,
            shown: self.shown,
            radius: self.radius,
            width: self.width,
            colors: &self.colors,
            angle: self.angle,
            glow: self.glow,
        }
    }
}

/// A gradient's colours for a `CAGradientLayer`: sampled evenly, mixed in OkLab as
/// Hyprland's shader mixes them; a solid one's only colour.
fn samples(gradient: &meguri_core::Gradient) -> Vec<[f64; 4]> {
    if gradient.is_solid() {
        return vec![gradient.first().components()];
    }
    (0..GRADIENT_SAMPLES)
        .map(|i| {
            gradient
                .at(i as f64 / (GRADIENT_SAMPLES - 1) as f64)
                .components()
        })
        .collect()
}

impl Painted {
    /// The ring in the overlay's own points.
    fn ring(&self, shape: Shape) -> (CGRect, CGSize) {
        let (rect, radius) = ring(self.around.size, shape.width, self.radius, self.curved);
        (cg(rect), CGSize::new(radius.width, radius.height))
    }

    /// The CPU overlay's ring: a solid one, of the first colour.
    fn cpu_ring(&self, shape: Shape) -> Ring {
        let (rect, radius) = self.ring(shape);
        Ring {
            rect,
            radius,
            width: shape.width,
            color: self.color.border.first().components(),
            cut: self.local_cut(shape),
        }
    }

    /// [`Painted::cut`] in the overlay's own top-left points.
    fn local_cut(&self, shape: Shape) -> Option<CGRect> {
        let origin = outset(self.around, shape.width).origin;
        self.cut.map(|c| cg(c.offset(-origin.x, -origin.y)))
    }

    /// Shows the ring only within `to` (global points) from now on.
    fn set_cut(&mut self, shape: Shape, to: Option<Rect>) {
        if self.cut == to {
            return;
        }
        self.cut = to;
        let (local, ring) = (self.local_cut(shape), self.cpu_ring(shape));
        match &mut self.surface {
            Surface::Ca(b) => b.set_cut(local),
            // On screen: the old ring or the new, never a cleared one.
            Surface::Cpu(o) => o.draw_frozen(ring),
        }
    }

    fn look(&self, shape: Shape) -> LookParts {
        let bounds = cg(outset(self.around, shape.width)).size;
        let (shown, radius) = match self.fitted {
            Some((shown, corners)) => (
                CGSize::new(shown.width, shown.height),
                CGSize::new(corners.width, corners.height),
            ),
            None => {
                let (_, r) = ring(self.around.size, shape.width, self.radius, self.curved);
                (
                    CGSize::new(self.around.size.width, self.around.size.height),
                    CGSize::new(
                        (r.width - shape.width / 2.0).max(0.0),
                        (r.height - shape.width / 2.0).max(0.0),
                    ),
                )
            }
        };
        LookParts {
            bounds,
            shown,
            radius,
            width: shape.width,
            colors: samples(&self.color.border),
            angle: self.color.border.angle,
            glow: shape.glow.map(|g| GlowLook {
                color: self.color.glow.components(),
                radius: glow_radius(&g),
            }),
        }
    }

    fn fit(&mut self, shape: Shape, shown: Size, corners: Size) {
        if !matches!(self.surface, Surface::Ca(_)) {
            return;
        }
        self.fitted = Some((shown, corners));
        self.set_look(shape);
    }

    /// Everything, on an overlay just made or reshaped.
    fn draw(&mut self, shape: Shape) {
        match &self.surface {
            Surface::Cpu(o) => o.draw(self.cpu_ring(shape)),
            Surface::Ca(_) => self.set_look(shape),
        }
    }

    fn set_look(&mut self, shape: Shape) {
        let parts = self.look(shape);
        if let Surface::Ca(b) = &mut self.surface {
            b.set_look(&parts.look());
        }
    }

    /// Only layer properties for a Core Animation overlay; for a CPU one, the band
    /// the ring is in.
    fn redraw(&mut self, shape: Shape, color: Look, window: Size) {
        if color.quantized() == self.color.quantized() && window.approx_eq(&self.curved, EPSILON) {
            return;
        }
        let last = self.cpu_ring(shape);
        self.color = color;
        self.curved = window;
        match &self.surface {
            // On screen or not: a full draw would show no ring for a frame composited
            // between its clear and its stroke.
            Surface::Cpu(o) => o.redraw(self.cpu_ring(shape), last),
            Surface::Ca(_) => self.set_look(shape),
        }
    }

    fn place(&mut self, tx: Option<&Transaction>, shape: Shape, frame: Rect, color: Look) {
        let to = cg(outset(frame, shape.width));
        let was_fitted = self.fitted;
        let was_cut = self.local_cut(shape);
        if !self.around.size.approx_eq(&frame.size, EPSILON) {
            let was = (self.around, self.curved, self.color, self.fitted);
            self.around = frame;
            self.curved = frame.size;
            self.color = color;
            self.fitted = None;
            let cpu = self.cpu_ring(shape);
            let parts = matches!(self.surface, Surface::Ca(_)).then(|| self.look(shape));
            let reshaped = match (&mut self.surface, parts) {
                (Surface::Cpu(o), _) => {
                    let ok = o.reshape(to);
                    if ok {
                        o.draw(cpu);
                    }
                    ok
                }
                (Surface::Ca(b), Some(parts)) => b.reshape(to, &parts.look()),
                (Surface::Ca(_), None) => false,
            };
            if !reshaped {
                (self.around, self.curved, self.color, self.fitted) = was;
                return;
            }
        } else {
            self.around = frame;
            self.fitted = None;
            if was_fitted.is_some() {
                self.color = color;
                self.curved = frame.size;
                self.draw(shape);
            } else {
                self.redraw(shape, color, frame.size);
            }
        }
        // The cut stays where it is on screen, so it moves within the overlay.
        let (cut, ring) = (self.local_cut(shape), self.cpu_ring(shape));
        match &mut self.surface {
            Surface::Ca(b) => b.set_cut(cut),
            Surface::Cpu(o) if cut != was_cut => o.draw_frozen(ring),
            Surface::Cpu(_) => {}
        }
        if let Some(tx) = tx {
            tx.move_to(self.surface.id(), to.origin);
            tx.reset_transform(self.surface.id(), to);
        }
    }
}

/// A redraw that a later one, or a place, of the same border draws over.
fn superseded(op: &Op, later: &[Op]) -> bool {
    match op {
        Op::Recolor { id, .. } => later
            .iter()
            .any(|l| matches!(l, Op::Recolor { id: l, .. } | Op::Place { id: l, .. } if l == id)),
        Op::Curve { id, .. } => later
            .iter()
            .any(|l| matches!(l, Op::Curve { id: l, .. } | Op::Place { id: l, .. } if l == id)),
        Op::Fit { id, .. } => later
            .iter()
            .any(|l| matches!(l, Op::Fit { id: l, .. } | Op::Place { id: l, .. } if l == id)),
        _ => false,
    }
}

fn cg(r: Rect) -> CGRect {
    CGRect::new(
        CGPoint::new(r.origin.x, r.origin.y),
        CGSize::new(r.size.width, r.size.height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_redraw_drawn_over_later_in_the_same_batch_is_skipped() {
        let (id, other) = (WindowId(7), WindowId(8));
        let window = Size {
            width: 300.0,
            height: 400.0,
        };
        let color = Look::TRANSPARENT;
        let ops = [
            Op::Curve { id, window },
            Op::Fit {
                id,
                shown: window,
                corners: Size {
                    width: 9.0,
                    height: 9.0,
                },
            },
            Op::Recolor { id, color },
            Op::Recolor { id: other, color },
            Op::Curve { id, window },
            Op::Fit {
                id,
                shown: Size {
                    width: 450.0,
                    height: 400.0,
                },
                corners: Size {
                    width: 9.0,
                    height: 9.0,
                },
            },
            Op::Place {
                id,
                frame: Rect::new(300.0, 30.0, 300.0, 400.0),
                color,
                settle: true,
            },
        ];
        let kept: Vec<_> = ops
            .iter()
            .enumerate()
            .filter(|(i, op)| !superseded(op, &ops[i + 1..]))
            .map(|(_, op)| *op)
            .collect();
        assert_eq!(kept, [ops[3], ops[6]]);
    }
}
