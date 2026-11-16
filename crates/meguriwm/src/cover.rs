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
//! The window is shown at a point under the stand-in while the app resizes it, and
//! once it is shown at its own frame again, the stand-in goes.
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
//! and about 8 ms per window, and making a window can block while WindowServer is
//! busy, so a thread of its own does both, during the drag, when no app resizes.

use crate::core::Inbox;
use meguri_core::WindowId;
use meguri_sys::{
    overlay::{self, Order, Overlay, Overlays},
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

/// What the stand-in thread does, in the order sent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    /// Takes a picture of window `id` and makes a stand-in of it, off screen, at
    /// `origin`, the display scale `scale`, the window's `level` and `sublevel` (so
    /// that it can be ordered right above it) and on its Space.
    /// Answered with [`Reply::Made`] or [`Reply::Failed`], with the same `ask`.
    Make {
        id: WindowId,
        ask: u64,
        origin: (f64, f64),
        scale: f64,
        level: i32,
        sublevel: i32,
    },
    /// Destroys the stand-in, after [`LINGER`]. With `order_out`, it is first
    /// ordered out from here: the bridge did not take it away.
    Drop { stand_in: u32, order_out: bool },
}

/// What the stand-in thread tells the core.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Made {
        id: WindowId,
        ask: u64,
        stand_in: u32,
    },
    Failed {
        id: WindowId,
        ask: u64,
    },
}

/// The stand-in thread, from the core.
pub struct Covers {
    worker: Option<mpsc::Sender<Vec<Op>>>,
    warned: bool,
}

impl Covers {
    /// Starts the thread, which answers through `inbox` and reads windows with
    /// `cid`. Fails if the thread or its WindowServer connection cannot be had.
    pub fn spawn(cid: ConnectionId, inbox: Arc<Inbox>) -> std::io::Result<Self> {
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
                Worker {
                    overlays,
                    cid,
                    made: HashMap::new(),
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
    /// Stand-ins taken away, oldest first, with when they are destroyed.
    dying: VecDeque<(Instant, u32)>,
    inbox: Arc<Inbox>,
}

impl Worker {
    fn run(mut self, rx: mpsc::Receiver<Vec<Op>>) {
        // Its stand-ins are made while a drag goes on.
        set_current_qos(Qos::UserInteractive);
        loop {
            let ops = match self.dying.front() {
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
            for op in ops {
                self.apply(op);
            }
            let now = Instant::now();
            while let Some(&(at, w)) = self.dying.front()
                && at <= now
            {
                self.dying.pop_front();
                self.made.remove(&w);
            }
        }
    }

    fn apply(&mut self, op: Op) {
        match op {
            Op::Make {
                id,
                ask,
                origin,
                scale,
                level,
                sublevel,
            } => {
                let reply = match self.make(id, origin, scale, level, sublevel) {
                    Some(stand_in) => Reply::Made { id, ask, stand_in },
                    None => Reply::Failed { id, ask },
                };
                self.inbox.cover(reply);
            }
            Op::Drop {
                stand_in,
                order_out,
            } => {
                if !self.made.contains_key(&stand_in) {
                    return;
                }
                if order_out && let Some(tx) = self.overlays.transaction() {
                    tx.order(stand_in, Order::Out, 0);
                    tx.commit();
                }
                self.dying.push_back((Instant::now() + LINGER, stand_in));
            }
        }
    }

    /// Captures `id` and draws the picture into a new stand-in its size, at its
    /// level and sublevel and on its Space.
    fn make(
        &mut self,
        id: WindowId,
        origin: (f64, f64),
        scale: f64,
        level: i32,
        sublevel: i32,
    ) -> Option<u32> {
        let image = overlay::capture(self.cid, id.0)?;
        let size = overlay::picture_size(&image, scale)?;
        let o = self
            .overlays
            .create(CGRect::new(CGPoint::new(origin.0, origin.1), size), scale)?;
        o.draw_image(&image);
        let stand_in = o.id();
        if let Some(&s) = skylight::window_spaces(self.cid, id.0).first() {
            self.overlays.move_to_space(stand_in, s);
        }
        if let Some(tx) = self.overlays.transaction() {
            tx.set_level(stand_in, level);
            tx.set_sublevel(stand_in, sublevel);
            tx.commit();
        }
        self.made.insert(stand_in, o);
        Some(stand_in)
    }
}
