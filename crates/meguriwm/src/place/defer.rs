//! Without motions, a pass that grows a window waits for that window's background
//! plate (`docs/design/non-stretch-resize.md`, 3.3): shown at its target before its
//! app resizes it, the window is smaller than the target, and stretching it there
//! until its plate is seen (30 to 50 ms, more frames at 120 Hz and up) is seen as
//! the content widening. Meanwhile nothing on screen changes, the windows of the pass
//! included, so that no hole opens between the window and a neighbour that shrinks;
//! then the whole pass goes in one update, the window unstretched over its plate.

use super::{
    Begin, Companions, EPSILON, Placer, schedule::Order, showable, stand_in::PLATE_PATIENCE,
};
use meguri_core::{Rect, WindowId, World, workspace::hidden};
use meguri_dock::WindowUpdate;
use std::time::Instant;

impl Placer {
    /// Whether `s` is shown at its target at once and resized there without motions,
    /// as [`Placer::land`] begins it: a first send that resizes a window neither held
    /// nor on its way, and no jump to or from a corner.
    fn resized_still(&self, world: &World, s: &Order) -> bool {
        let displays = world.displays();
        s.resized
            && s.attempt == 1
            && !self.motions.contains_key(&s.id)
            && !self.held.contains_key(&s.id)
            && showable(s.frame)
            && !hidden(s.frame, displays)
            && world
                .window(s.id)
                .is_some_and(|w| showable(w.frame) && !hidden(w.frame, displays))
    }

    fn grows(world: &World, s: &Order) -> bool {
        world.window(s.id).is_some_and(|w| {
            s.frame.size.width > w.frame.size.width + EPSILON
                || s.frame.size.height > w.frame.size.height + EPSILON
        })
    }

    /// Holds the pass's `sends` back (with those held back before) while a window it
    /// grows waits for its plate, leaving `sends` empty; otherwise `sends` has them
    /// all, to go now. `may`: the pass shows no drag, press or workspace slide,
    /// which go at once.
    pub(super) fn defer_growth(
        &mut self,
        world: &World,
        companions: &impl Companions,
        sends: &mut Vec<Order>,
        may: bool,
        now: Instant,
    ) {
        self.merge_deferred(world, sends, now);
        let may = may && !self.moves() && self.clips_resizes() && self.stand_ins.enabled();
        let fresh = |p: &Self, s: &Order| {
            p.resized_still(world, s) && !p.early.contains(&s.id) && !p.episodes.contains_key(&s.id)
        };
        let grows = sends
            .iter()
            .any(|s| fresh(self, s) && Self::grows(world, s));
        if !may || (self.early.is_empty() && !grows) {
            // With motions from now on, a window goes on its way from where it is,
            // its episode begun as such, not as one shown at its target at once.
            if self.moves() {
                for id in self.early.clone() {
                    self.forget_early(id);
                }
            }
            self.release_deferred(sends, now);
            return;
        }
        // Every window the pass resizes is pictured meanwhile, at its own size, as
        // shown: their stand-ins are ready by the time the pass goes.
        for s in sends.iter() {
            if !fresh(self, s) {
                continue;
            }
            let Some(own) = world.window(s.id).map(|w| w.frame) else {
                continue;
            };
            let companion = companions.companion(s.id);
            if self.start_episode(world, s.id, own, s.frame, companion, Begin::Early, now) {
                self.early.insert(s.id);
            }
        }
        if self.deferred_due(now) {
            self.release_deferred(sends, now);
            return;
        }
        let since = *self.deferred_since.get_or_insert(now);
        for s in sends.iter() {
            self.schedule
                .settle_from(s.id, s.frame, since + PLATE_PATIENCE);
        }
        self.deferred.append(sends);
    }

    /// Puts the orders held back into `sends`, unless the pass replaces them (a new
    /// target) or withdraws them (no longer the target). A window pictured early that
    /// the pass sends elsewhere heads there; one it no longer resizes so loses its
    /// episode, never shown.
    fn merge_deferred(&mut self, world: &World, sends: &mut Vec<Order>, now: Instant) {
        for d in std::mem::take(&mut self.deferred) {
            if let Some(s) = sends.iter().find(|s| s.id == d.id).copied() {
                if self.early.contains(&d.id) {
                    if self.resized_still(world, &s) {
                        let own = world.window(d.id).map(|w| w.frame);
                        self.retarget_episode(world, d.id, own, s.frame, now);
                    } else {
                        self.forget_early(d.id);
                    }
                }
                continue;
            }
            // A drag took it, and its episode, over at another rectangle. One held
            // by an earlier resize until its app draws it goes with the pass.
            if self.held.get(&d.id).is_some_and(|h| h.released.is_none()) {
                self.early.remove(&d.id);
                continue;
            }
            if !self.schedule.is_target(d.id, d.frame) {
                self.forget_early(d.id);
                continue;
            }
            sends.push(d);
        }
    }

    /// `id` is no longer to be resized as pictured early: its stand-in and plate go
    /// (the plate, under its window, with the next frame), and its episode, which no
    /// frame showed.
    fn forget_early(&mut self, id: WindowId) {
        if self.early.remove(&id) {
            self.stand_ins.uncover(id);
            self.stand_ins.unplate(id);
            self.episodes.remove(&id);
        }
    }

    /// The pass held back goes now, as `sends`, which settle from now; its windows
    /// pictured early go on as resized without motions ([`Placer::land`] finds their
    /// episodes).
    fn release_deferred(&mut self, sends: &[Order], now: Instant) {
        if self.deferred_since.take().is_some() {
            for s in sends {
                self.schedule.settle_from(s.id, s.frame, now);
            }
        }
        for id in std::mem::take(&mut self.early) {
            self.stand_ins.unhold_seen(id);
        }
    }

    /// Whether the pass held back is to go: every window it grows has its plate seen
    /// or will have none (none could be made, the bridge refused it, or its episode
    /// is gone), or it waited [`PLATE_PATIENCE`], past which it goes stretched.
    pub(super) fn deferred_due(&self, now: Instant) -> bool {
        let waits = |id: &WindowId| {
            self.episodes.get(id).is_some_and(|e| e.grows.any())
                && self.stand_ins.plate_seen(*id) == Some(false)
        };
        self.deferred_since
            .is_some_and(|since| now >= since + PLATE_PATIENCE)
            || !self.early.iter().any(waits)
    }

    /// A pass is due at once if the pass held back is to go.
    pub(super) fn kick_deferred(&mut self, now: Instant) {
        if !self.deferred.is_empty() && self.deferred_due(now) {
            self.kick = true;
        }
    }

    /// When the pass held back goes at the latest.
    pub(super) fn deferred_deadline(&self) -> Option<Instant> {
        self.deferred_since
            .filter(|_| !self.deferred.is_empty())
            .map(|since| since + PLATE_PATIENCE)
    }

    /// Nothing is placed by the orders held back: the bridge went down, or animations
    /// stopped. They are not the windows' attempts.
    pub(super) fn drop_deferred(&mut self) {
        for d in std::mem::take(&mut self.deferred) {
            self.schedule.forget(d.id);
        }
        self.deferred_since = None;
        self.early.clear();
    }

    /// The plates of windows pictured early: shown under them at their own frames,
    /// where they are not seen, so that they are on screen and seen once the pass goes.
    pub(super) fn frame_early_plates(
        &mut self,
        frame: &impl Fn(WindowId) -> Option<Rect>,
        updates: &mut Vec<WindowUpdate>,
        advanced: &mut Vec<WindowId>,
    ) {
        for &id in &self.early {
            let (Some(e), Some(own)) = (self.episodes.get(&id), frame(id)) else {
                continue;
            };
            // No frame shows the window stretched: once seen, its plate holds nothing.
            self.stand_ins.unhold_seen(id);
            let sublevel = self.attrs.sublevel(id);
            self.stand_ins
                .frame_plate(id, own, sublevel, e, updates, advanced);
        }
    }
}
