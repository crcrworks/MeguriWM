//! Display frames: each shows every window shown elsewhere where it is by now, and
//! the bridge's answer moves them, their stand-ins and their resets along.

use super::{
    Companions, EPSILON, HOLD, Paints, Placer, RESET_ATTEMPTS,
    attrs::Attrs,
    motion::{Held, Moving},
    point_in, show_with,
    stand_in::StandIns,
};
use crate::bridge::Request;
use meguri_core::{Animation, Point, Rect, WindowId, border};
use meguri_dock::{Clip, Fit, MAX_MOVES, MoveStatus, Show, WindowUpdate};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// What a frame changes besides the window it is at.
struct Cx<'a, C> {
    at: Instant,
    updates: &'a mut Vec<WindowUpdate>,
    /// Windows whose stand-ins the frame takes a step further.
    advanced: &'a mut Vec<WindowId>,
    stand_ins: &'a mut StandIns,
    attrs: &'a Attrs,
    resets: &'a mut Vec<WindowId>,
    /// The companions the bridge shows elsewhere.
    shown: &'a mut HashMap<WindowId, u32>,
    paints: &'a mut Paints,
    companions: &'a C,
}

impl<C: Companions> Cx<'_, C> {
    fn show(&mut self, window: u32, rect: Rect, alpha: Option<f32>) {
        self.updates.push(WindowUpdate {
            fit: Fit::Scale,
            clip: Clip::Keep,
            window,
            move_to: None,
            show: show_with(rect, alpha),
            sublevel: None,
        });
    }

    fn stand_in(&mut self, id: WindowId, rect: Rect, hide: bool) {
        let sublevel = self.attrs.sublevel(id);
        self.stand_ins
            .frame(id, rect, sublevel, hide, self.updates, self.advanced);
    }

    /// Whether `id` is held still. Once there (`own` is its frame) after being let
    /// go of, and drawn, it is reset; [`HOLD`] after, whatever its app did.
    fn held(&mut self, id: WindowId, h: &mut Held, own: Option<Rect>, picturing: bool) -> bool {
        let at = self.at;
        let there = own.is_some_and(|f| f.approx_eq(&h.rect, EPSILON));
        // Shown at its own frame and size by the last frame, which was answered.
        let seen = there
            && h.shown
                .is_some_and(|(r, size, _)| r == h.rect && size == own.map(|f| f.size));
        if let Some(released) = h.released {
            let late = at >= released + HOLD;
            let seen = own.map(|f| f.size).filter(|_| seen);
            if late || there && self.stand_ins.drawn(id, seen, at, self.paints) {
                if late && self.stand_ins.unpainted(id) {
                    self.paints.unpainted += 1;
                }
                self.resets.push(id);
                return false;
            }
        }
        if !there {
            self.stand_ins.unchecked(id);
        }
        let covered = self.stand_ins.has(id);
        // The windows with stand-ins go elsewhere only once those have their
        // pictures, for a while, and together, as neighbours do.
        if picturing && covered {
            return true;
        }
        let c = self.companions.companion(id);
        // Once there, it is shown at its frame under its stand-in until it is
        // drawn: a picture of a window shown at a point is not of the window.
        let hide = !(there && h.released.is_some()) && self.stand_ins.hides(id, at);
        let rect = if hide { point_in(h.rect) } else { h.rect };
        let look = (rect, own.map(|f| f.size), c);
        if h.shown != Some(look) {
            h.shown = Some(look);
            // Faded, at full alpha (the window at the one it rests at).
            let alpha = h.faded.then_some(1.0);
            self.show(id.0, rect, self.attrs.faded(id, alpha));
            if let Some(c) = c {
                self.show(c.window, border::around(h.rect, c.drawn, c.by), alpha);
                self.shown.insert(id, c.window);
            }
        }
        self.stand_in(id, h.rect, hide);
        true
    }

    /// Whether `id` is still on its way. One that gets there under its stand-in is
    /// `arrived`, to be held there as after a drag; others are reset.
    fn moving(
        &mut self,
        id: WindowId,
        m: &Moving,
        animation: &Animation,
        arrived: &mut Vec<(WindowId, Rect, bool)>,
    ) -> bool {
        let at = self.at;
        // A workspace's slide has no stand-in.
        let covered = m.slide.is_none() && self.stand_ins.has(id);
        if m.done(animation, at) {
            if covered {
                arrived.push((id, m.motion.target(), m.faded));
            } else {
                self.resets.push(id);
            }
            return false;
        }
        let r = m.at(animation, at);
        let alpha = m.alpha(at);
        let hide = covered && self.stand_ins.hides(id, at);
        let alpha_shown = self.attrs.faded(id, alpha);
        self.show(id.0, if hide { point_in(r) } else { r }, alpha_shown);
        if covered {
            self.stand_in(id, r, hide);
        }
        let c = if m.slide.is_some() {
            self.companions.any_companion(id)
        } else {
            self.companions.companion(id)
        };
        if let Some(c) = c {
            self.show(c.window, border::around(r, c.drawn, c.by), alpha);
            self.shown.insert(id, c.window);
        }
        true
    }
}

impl Placer {
    /// Frames never touch AX or the app. A tick while the last frame is still with the
    /// bridge is skipped; the next one shows where the windows are by then.
    pub fn frame(
        &mut self,
        at: Instant,
        press: Option<Point>,
        frame: impl Fn(WindowId) -> Option<Rect>,
        companions: &mut impl Companions,
    ) {
        let Some(animation) = self.animation else {
            return;
        };
        if !self.up || !self.animating() {
            return;
        }
        self.ticked();
        self.stand_ins.give_up_waiting(at);
        if self.frame.is_some() {
            self.stats.skipped += 1;
            return;
        }
        if let Some(press) = press {
            self.release(press, &animation, at, &frame);
        }
        let (mut updates, statuses) = self.spare_update();
        let mut advanced = Vec::new();
        self.show_elsewhere(
            at,
            &animation,
            &frame,
            &*companions,
            &mut updates,
            &mut advanced,
        );
        // Only a window held, or on its way (not with a workspace), keeps its stand-in.
        self.stand_ins.retain(|id| {
            self.held.contains_key(&id) || self.motions.get(&id).is_some_and(|m| m.slide.is_none())
        });
        self.stand_ins.leave(&mut updates);
        self.reset_shown(&frame, companions, &mut updates);
        // Alphas to rest at on their way, in the room the update has left.
        if self.attrs.fading() {
            let fade = self.switch_fade.unwrap_or(Animation {
                duration: Duration::ZERO,
                ..animation
            });
            let room = MAX_MOVES.saturating_sub(updates.len());
            self.attrs.fade_frame(&fade, at, room, &mut updates);
        }
        if updates.is_empty() {
            // Only held windows, shown as they were: the clock runs, so the core
            // owes no frame.
            let idle = &mut self.stats.idle;
            idle.frames += 1;
            idle.held += u32::from(!self.held.is_empty());
            idle.covers += u32::from(self.stand_ins.any());
            idle.leaving += u32::from(self.stand_ins.leaving());
            self.last_frame = Instant::now();
            self.spare_updates.push((updates, statuses));
            return;
        }
        let batch = self.batch();
        let sending = self.sending(batch, &updates, updates.len());
        if self.send(Request::Update {
            batch,
            updates,
            verify: false,
            statuses,
        }) {
            self.frame = Some(sending);
            self.last_frame = sending.sent;
            self.stats.frames += 1;
            self.stand_ins.advance(&advanced, batch);
        }
    }

    fn ticked(&mut self) {
        let now = Instant::now();
        self.stats.ticks += 1;
        if let Some(last) = self.last_tick.replace(now) {
            self.stats.gap = self.stats.gap.max(now.saturating_duration_since(last));
        }
        if !self.motions.is_empty()
            && let Some(began) = self.began
        {
            self.stats.moving = now.saturating_duration_since(began);
        }
    }

    /// Shows the held windows and those on their way; the ones that got there are
    /// reset, or held under their stand-ins.
    fn show_elsewhere(
        &mut self,
        at: Instant,
        animation: &Animation,
        frame: &impl Fn(WindowId) -> Option<Rect>,
        companions: &impl Companions,
        updates: &mut Vec<WindowUpdate>,
        advanced: &mut Vec<WindowId>,
    ) {
        let picturing = self.stand_ins.picturing(at);
        let mut cx = Cx {
            at,
            updates,
            advanced,
            stand_ins: &mut self.stand_ins,
            attrs: &self.attrs,
            resets: &mut self.resets,
            shown: &mut self.companions,
            paints: &mut self.stats.paints,
            companions,
        };
        self.held
            .retain(|id, h| cx.held(*id, h, frame(*id), picturing));
        let mut arrived = Vec::new();
        self.motions
            .retain(|id, m| cx.moving(*id, m, animation, &mut arrived));
        for (id, rect, faded) in arrived {
            self.held.insert(id, Held::new(rect, Some(at), faded));
        }
    }

    /// Resets the windows shown elsewhere no longer, and their companions once these
    /// are back around them.
    fn reset_shown(
        &mut self,
        frame: &impl Fn(WindowId) -> Option<Rect>,
        companions: &mut impl Companions,
        updates: &mut Vec<WindowUpdate>,
    ) {
        let reset = |window| WindowUpdate {
            fit: Fit::Scale,
            clip: Clip::Keep,
            window,
            move_to: None,
            show: Show::Reset,
            sublevel: None,
        };
        for id in self.resets.drain(..) {
            let later = frame(id).is_some_and(|f| companions.settle(id, f));
            updates.push(reset(id.0));
            if let Some(c) = self.companions.remove(&id) {
                if later {
                    self.settling.insert(id, c);
                } else {
                    updates.push(reset(c));
                }
            }
        }
    }

    /// The bridge showed a frame. A window it could not show (gone, or its app
    /// left the scope) is reset, which the bridge allows for what it showed. A reset
    /// it could not apply goes out again with the next frames, up to
    /// [`RESET_ATTEMPTS`]; one it refused (not shown by this connection, nor in
    /// scope) does not.
    pub(super) fn framed(
        &mut self,
        batch: u64,
        updates: &[WindowUpdate],
        statuses: &[MoveStatus],
        now: Instant,
    ) {
        if let Some(f) = self.frame.take() {
            self.stats.slowest = self
                .stats
                .slowest
                .max(now.saturating_duration_since(f.sent));
        }
        let mut refused = Vec::new();
        let mut stayed = Vec::new();
        for (u, &status) in updates.iter().zip(statuses) {
            let id = WindowId(u.window);
            match (u.show, status) {
                // A stand-in that did not come leaves its window shown at a point.
                (Show::Above { window, .. }, status) => {
                    if status != MoveStatus::Moved {
                        refused.push(WindowId(window));
                    }
                }
                // Destroyed once answered; one the bridge did not take away is
                // ordered out first.
                (Show::Away, MoveStatus::Moved) => {}
                (Show::Away, _) => stayed.push(u.window),
                (Show::At { .. } | Show::Faded { .. }, MoveStatus::Moved) => {}
                (Show::At { .. } | Show::Faded { .. }, _) => {
                    if self.motions.remove(&id).is_some() | self.held.remove(&id).is_some() {
                        self.resets.push(id);
                    } else if let Some(covered) = self.stand_ins.owner(u.window) {
                        refused.push(covered);
                    }
                }
                (_, MoveStatus::Moved | MoveStatus::Refused) => {
                    self.reset_failures.remove(&id);
                }
                (_, MoveStatus::NotApplied | MoveStatus::Failed(_)) => {
                    let failures = self.reset_failures.entry(id).or_insert(0);
                    *failures += 1;
                    if *failures < RESET_ATTEMPTS {
                        self.resets.push(id);
                    } else {
                        self.reset_failures.remove(&id);
                    }
                }
            }
        }
        self.stand_ins.framed(batch, &refused, &stayed, now);
        if statuses.len() < updates.len() {
            self.went_down();
        }
    }
}
