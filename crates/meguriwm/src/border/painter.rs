//! The thread that makes, draws and orders the border overlays.

use super::{EPSILON, Op, Reply};
use crate::core::Inbox;
use meguri_core::{
    Color, Rect, Size, WindowId,
    border::{outset, ring},
};
use meguri_sys::{
    overlay::{Order, Overlay, Overlays, Ring, Transaction},
    skylight::{self, ConnectionId},
    thread::{Qos, set_current_qos},
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use std::{
    collections::HashMap,
    sync::{Arc, mpsc},
    thread,
};

/// The corner radius used when WindowServer does not give one (JankyBorders' 9).
pub(super) const FALLBACK_RADIUS: f64 = 9.0;

/// The painter's WindowServer calls block while it is busy (in
/// `tools/fixture/tile_e2e.py` making an overlay took up to 13 ms, reading a corner
/// radius 7.5 ms, drawing 6.7 ms), so it runs apart from the core's frames.
pub(super) fn spawn(width: f64, inbox: Arc<Inbox>) -> std::io::Result<mpsc::Sender<Vec<Op>>> {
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
            let _ = ready_tx.send(true);
            let cid = overlays.connection();
            Painter {
                overlays,
                cid,
                width,
                painted: HashMap::new(),
                inbox,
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
    overlays: Overlays,
    cid: ConnectionId,
    width: f64,
    painted: HashMap<WindowId, Painted>,
    inbox: Arc<Inbox>,
}

struct Painted {
    overlay: Overlay,
    around: Rect,
    curved: Size,
    radius: f64,
    color: Color,
}

/// The first draw into an overlay after a reshape (or order and move) holds
/// `SLSDeviceLock` (via `CGSWindowUpdateBackingStoreData` and
/// `SLSConnectionSynchronizeSLSCATransaction`) until WindowServer applied this
/// connection's earlier commits: 500 ms right after one while apps resized, stalling
/// their resizes and the core's reads too. With a commit per overlay, the second of two
/// reshaped waited so in 12 of 40 batches (`tools/fixture/tile_e2e.py`), hence draw
/// all, commit once; a draw right after the previous batch's commit can still wait
/// (1 run of 39). Synchronous commits (`SLSTransactionCommit` with 1) took up to 50 ms
/// and did not stop the waits.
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
        while let Ok(first) = rx.recv() {
            ops.clear();
            ops.extend(first);
            ops.extend(rx.try_iter().flatten());
            self.paint(&ops);
        }
    }

    fn paint(&mut self, ops: &[Op]) {
        let reshapes_shown = ops.iter().any(|op| match op {
            Op::Place {
                id,
                frame,
                settle: true,
                ..
            } => self
                .painted
                .get(id)
                .is_some_and(|p| !p.around.size.approx_eq(&frame.size, EPSILON)),
            _ => false,
        });
        let guard = meguri_sys::overlay::lock_overlays();
        // A settle reshaping an overlay the bridge still scales must not show before
        // it is placed. Holding waits for a refresh (8 ms at 144 Hz, against 1.2 to
        // 1.6 ms without, `examples/border.rs`), hence once per batch.
        let hold = reshapes_shown.then(|| self.overlays.hold_updates());
        let mut burst = Burst::default();
        for (i, op) in ops.iter().enumerate() {
            if !superseded(op, &ops[i + 1..]) {
                self.apply(*op, &mut burst);
            }
        }
        if let Some(tx) = burst.tx {
            tx.commit();
        }
        drop(hold);
        drop(burst.released);
        drop(guard);
        for reply in burst.made {
            self.inbox.border(reply);
        }
        for id in burst.settled {
            self.inbox.border(Reply::Settled { id });
        }
    }

    fn apply(&mut self, op: Op, burst: &mut Burst) {
        match op {
            Op::Make {
                id,
                make,
                frame,
                scale,
                color,
            } => burst.made.push(self.make(id, make, frame, scale, color)),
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
                if space && let Some(&s) = skylight::window_spaces(self.cid, id.0).first() {
                    self.overlays.move_to_space(p.overlay.id(), s);
                }
                if let Some(tx) = burst.tx(&self.overlays) {
                    tx.set_level(p.overlay.id(), level);
                    tx.set_sublevel(p.overlay.id(), sublevel);
                    tx.order(p.overlay.id(), Order::Above, id.0);
                    if show {
                        tx.set_alpha(p.overlay.id(), 1.0);
                    }
                }
            }
            Op::Hide { id } => {
                if let Some(p) = self.painted.get(&id)
                    && let Some(tx) = burst.tx(&self.overlays)
                {
                    tx.set_alpha(p.overlay.id(), 0.0);
                    tx.order(p.overlay.id(), Order::Out, 0);
                }
            }
            Op::Place {
                id,
                frame,
                color,
                settle,
            } => {
                if let Some(p) = self.painted.get_mut(&id) {
                    p.place(burst.tx(&self.overlays), self.width, frame, color);
                }
                if settle {
                    burst.settled.push(id);
                }
            }
            Op::Recolor { id, color } => {
                if let Some(p) = self.painted.get_mut(&id) {
                    p.redraw(self.width, color, p.curved);
                }
            }
            Op::Curve { id, window } => {
                if let Some(p) = self.painted.get_mut(&id) {
                    p.redraw(self.width, p.color, window);
                }
            }
            Op::Release { id } => {
                burst.released.extend(self.painted.remove(&id));
            }
        }
    }

    fn make(&mut self, id: WindowId, make: u64, frame: Rect, scale: f64, color: Color) -> Reply {
        let Some(overlay) = self.overlays.create(cg(outset(frame, self.width)), scale) else {
            return Reply::Failed { id, make };
        };
        let p = Painted {
            overlay,
            around: frame,
            curved: frame.size,
            radius: skylight::corner_radius(self.cid, id.0).unwrap_or(FALLBACK_RADIUS),
            color,
        };
        p.overlay.draw(p.ring(self.width));
        let (window, radius) = (p.overlay.id(), p.radius);
        self.painted.insert(id, p);
        Reply::Made {
            id,
            make,
            window,
            radius,
        }
    }
}

impl Painted {
    fn ring(&self, width: f64) -> Ring {
        let (rect, radius) = ring(self.around.size, width, self.radius, self.curved);
        Ring {
            rect: cg(rect),
            radius: CGSize::new(radius.width, radius.height),
            width,
            color: self.color.components(),
        }
    }

    fn redraw(&mut self, width: f64, color: Color, window: Size) {
        if color.quantized() == self.color.quantized() && window.approx_eq(&self.curved, EPSILON) {
            return;
        }
        let last = self.ring(width);
        self.color = color;
        self.curved = window;
        let ring = self.ring(width);
        // On screen or not: a full draw would show no ring for a frame composited
        // between its clear and its stroke.
        self.overlay.redraw(ring, last);
    }

    fn place(&mut self, tx: Option<&Transaction>, width: f64, frame: Rect, color: Color) {
        let to = cg(outset(frame, width));
        if !self.around.size.approx_eq(&frame.size, EPSILON) {
            if !self.overlay.reshape(to) {
                return;
            }
            self.around = frame;
            self.curved = frame.size;
            self.color = color;
            self.overlay.draw(self.ring(width));
        } else {
            self.around = frame;
            self.redraw(width, color, frame.size);
        }
        if let Some(tx) = tx {
            tx.move_to(self.overlay.id(), to.origin);
            tx.reset_transform(self.overlay.id(), to);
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
        let color = Color::TRANSPARENT;
        let ops = [
            Op::Curve { id, window },
            Op::Recolor { id, color },
            Op::Recolor { id: other, color },
            Op::Curve { id, window },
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
        assert_eq!(kept, [ops[2], ops[4]]);
    }
}
