//! Display frames: each shows every window shown elsewhere where it is by now, and
//! the bridge's answer moves them, their stand-ins and their resets along.

use super::{
    Companions, EPSILON, HOLD, Paints, Placer, RESET_ATTEMPTS,
    attrs::Attrs,
    clip::Episode,
    motion::{Held, Moving, Pause},
    point_in, show_with,
    stand_in::{Fade, StandIns},
    viewport::Viewport,
};
use crate::bridge::Request;
use meguri_core::{Animation, Point, Rect, WindowId};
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
    companions: &'a mut C,
    episodes: &'a mut HashMap<WindowId, Episode>,
    /// The display bounds windows are cut to: their episodes' clips are cut there too,
    /// and their companions shown elsewhere are clipped there by the bridge.
    viewport: &'a HashMap<WindowId, Viewport>,
    companion_clips: &'a mut HashMap<WindowId, (u32, Rect)>,
    /// The bridge sets alphas: clipped stand-ins fade out with motions.
    fades: bool,
}

impl<C: Companions> Cx<'_, C> {
    /// The episode of `id`, stretched or not by how far its plate got.
    fn episode(&mut self, id: WindowId) -> Option<Episode> {
        let e = self.episodes.get_mut(&id)?;
        e.refresh(self.stand_ins.plate_seen(id));
        e.viewport = self.viewport.get(&id).map(|v| v.rect);
        Some(*e)
    }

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

    /// Shows `window`, the companion of `id`, at `rect`: cut to the viewport of `id`
    /// if it has one, so that the border's own cut is not needed meanwhile.
    fn show_companion(&mut self, id: WindowId, window: u32, rect: Rect, alpha: Option<f32>) {
        let clip = match self.viewport.get(&id) {
            // The bridge has it clipped there already.
            Some(v) if self.companion_clips.get(&id) == Some(&(window, v.rect)) => Clip::Keep,
            Some(v) => {
                self.companion_clips.insert(id, (window, v.rect));
                v.clip()
            }
            None if self.companion_clips.remove(&id).is_some() => Clip::Release,
            None => Clip::Keep,
        };
        self.updates.push(WindowUpdate {
            fit: Fit::Scale,
            clip,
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
        if h.outline {
            return self.held_outline(id, h, own);
        }
        if let Some(e) = self.episode(id) {
            return self.held_clipped(id, h, own, e);
        }
        // Reset by this frame (its episode dropped, as `meguriwm.resize.scale` turned
        // on): a show would come before the reset in the batch and be undone by it.
        // `reset_shown` clears `shown` with the episode, so the next frame shows it
        // again where the drag has it.
        if self.resets.contains(&id) {
            return true;
        }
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
                self.show_companion(id, c.window, c.frame(h.rect), alpha);
                self.companions.fit(id, h.rect.size, own.map(|f| f.size));
                self.shown.insert(id, c.window);
            }
        }
        self.stand_in(id, h.rect, hide);
        true
    }

    /// [`Cx::held`] for a window a drag shows by its border alone: the window stays
    /// as it is. Let go of without being sent (it is there), it is done with.
    fn held_outline(&mut self, id: WindowId, h: &mut Held, own: Option<Rect>) -> bool {
        if let Some(released) = h.released {
            let there = own.is_some_and(|f| f.approx_eq(&h.rect, EPSILON));
            if there || self.at >= released + HOLD {
                self.resets.push(id);
                return false;
            }
        }
        let c = self.companions.companion(id);
        let look = (h.rect, None, c);
        if h.shown != Some(look) {
            h.shown = Some(look);
            if let Some(c) = c {
                self.show_companion(id, c.window, c.frame(h.rect), None);
                self.companions.fit(id, h.rect.size, None);
                self.shown.insert(id, c.window);
            }
        }
        true
    }

    /// [`Cx::held`] for a window shown clipped: there, it is reset in the frame its
    /// stand-in goes with, once that is done with (drawn, and faded out).
    fn held_clipped(&mut self, id: WindowId, h: &mut Held, own: Option<Rect>, e: Episode) -> bool {
        let at = self.at;
        let there = own.is_some_and(|f| f.approx_eq(&h.rect, EPSILON));
        let fade = if e.fades && self.fades {
            Fade::Over(None)
        } else {
            Fade::No
        };
        let seen = own.map(|f| f.size);
        let covered = self
            .stand_ins
            .settle(id, seen, h.rect.size, fade, at, self.paints);
        if let Some(released) = h.released {
            let late = at >= released + HOLD;
            if late || there && !covered {
                if late && self.stand_ins.unpainted_clipped(id) {
                    self.paints.unpainted += 1;
                }
                self.stand_ins.uncover(id);
                self.resets.push(id);
                return false;
            }
        }
        let c = self.companions.companion(id);
        let look = (h.rect, seen, c);
        // Shifted against its left and top, unstretched, it is seen the same whatever
        // size its app gives it. Otherwise it is shown again until it has the size its
        // app was told ([`Episode::reshifts`]).
        let same = h.shown.is_some_and(|(rect, size, companion)| {
            rect == h.rect && companion == c && (size == seen || !e.shown_by_size())
        }) && !e.reshifts(seen, at);
        // A pause's resize moves it to where it is shown first: that changes nothing
        // on screen, as it is shifted and cut there whatever its origin.
        let move_to = match h.pause {
            Some(Pause::Due(order)) => {
                h.pause = Some(Pause::Moving(order));
                Some((h.rect.origin.x, h.rect.origin.y))
            }
            _ => None,
        };
        // Stretched no longer (its plate is seen), or again (it has none).
        if !same || h.fill != e.fill || self.stand_ins.unfills(id) || move_to.is_some() {
            h.shown = Some(look);
            h.fill = e.fill;
            let alpha = h.faded.then_some(1.0);
            self.updates
                .push(e.window(id, h.rect, self.attrs.faded(id, alpha), move_to, None));
            if let Some(c) = c {
                self.show_companion(id, c.window, c.frame(h.rect), alpha);
                self.companions.fit(id, h.rect.size, None);
                self.shown.insert(id, c.window);
            }
        }
        let sublevel = self.attrs.sublevel(id);
        self.stand_ins
            .frame_clipped(id, h.rect, sublevel, &e, at, self.updates, self.advanced);
        true
    }

    /// [`Cx::moving`] for a window shown clipped: its stand-in is checked from the
    /// first frame its app gave it its new size, and fades out over the rest of the
    /// motion once it is drawn. One sliding out is reset as it ends, nowhere to be
    /// seen.
    fn moving_clipped(
        &mut self,
        id: WindowId,
        m: &Moving,
        e: Episode,
        own: Option<Rect>,
        animation: &Animation,
        arrived: &mut Vec<(WindowId, Rect, bool)>,
    ) -> bool {
        let at = self.at;
        if m.done(animation, at) {
            if self.stand_ins.has(id) && !m.outgoing() {
                arrived.push((id, m.motion.target(), m.faded));
            } else {
                self.resets.push(id);
            }
            return false;
        }
        let fade = if self.fades {
            Fade::Over(Some(m.ends_at(animation)))
        } else {
            Fade::No
        };
        let target = m.motion.target().size;
        self.stand_ins
            .settle(id, own.map(|f| f.size), target, fade, at, self.paints);
        let r = m.at(animation, at);
        let alpha = m.alpha(at);
        let alpha_shown = self.attrs.faded(id, alpha);
        self.updates.push(e.window(id, r, alpha_shown, None, None));
        let sublevel = self.attrs.sublevel(id);
        self.stand_ins
            .frame_clipped(id, r, sublevel, &e, at, self.updates, self.advanced);
        if let Some(c) = self.companion(id, m) {
            self.show_companion(id, c.window, c.frame(r), alpha);
            self.companions.fit(id, r.size, None);
            self.shown.insert(id, c.window);
        }
        true
    }

    /// The companion a frame shows with `id`: also one ordered out, sliding.
    fn companion(&self, id: WindowId, m: &Moving) -> Option<super::Companion> {
        if m.slide.is_some() {
            self.companions.any_companion(id)
        } else {
            self.companions.companion(id)
        }
    }

    /// Whether `id` is still on its way. One that gets there under its stand-in is
    /// `arrived`, to be held there as after a drag; others are reset.
    fn moving(
        &mut self,
        id: WindowId,
        m: &Moving,
        own: Option<Rect>,
        animation: &Animation,
        arrived: &mut Vec<(WindowId, Rect, bool)>,
    ) -> bool {
        if let Some(e) = self.episode(id) {
            return self.moving_clipped(id, m, e, own, animation, arrived);
        }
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
        if let Some(c) = self.companion(id, m) {
            self.show_companion(id, c.window, c.frame(r), alpha);
            self.companions.fit(id, r.size, own.map(|f| f.size));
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
        self.stand_ins.tick(at);
        self.stand_ins.give_up_waiting(at);
        self.kick_deferred(at);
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
            companions,
            &mut updates,
            &mut advanced,
        );
        self.frame_cameras(at, &frame, companions, &mut updates, &mut advanced);
        // Those its camera put to rest peeking in stay shown there, not reset.
        for (id, size, own) in self.sync_peeks(&frame, companions, true, &mut updates) {
            companions.fit(id, size, own);
        }
        let mut plates = Vec::new();
        self.frame_early_plates(&frame, &mut updates, &mut plates);
        // Only a window held, or on its way (with a workspace only clipped, or on a
        // camera), or pictured early for a pass held back, keeps its stand-in.
        self.stand_ins.retain(|id| {
            self.held.contains_key(&id)
                || self.early.contains(&id)
                || self.camera_shown.contains(&id)
                || self
                    .motions
                    .get(&id)
                    .is_some_and(|m| m.slide.is_none() || self.episodes.contains_key(&id))
        });
        // An episode lasts until its window's reset (which also takes the clip off).
        self.episodes.retain(|id, _| {
            self.held.contains_key(id)
                || self.motions.contains_key(id)
                || self.resets.contains(id)
                || self.early.contains(id)
                || self.camera_shown.contains(id)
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
        // The viewport clips owed, last: after the resets that took them off.
        let clips_from = updates.len();
        let mut roles = Vec::new();
        self.viewport_tail(&mut updates, &mut roles);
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
        let sending = self.sending(batch, &updates, updates.len(), clips_from);
        if self.send(Request::Update {
            batch,
            updates,
            verify: false,
            statuses,
        }) {
            self.frame = Some((sending, roles));
            self.last_frame = sending.sent;
            self.stats.frames += 1;
            self.stand_ins.advance(&advanced, batch);
            self.stand_ins.advance_plates(&plates, batch);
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
        companions: &mut impl Companions,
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
            episodes: &mut self.episodes,
            viewport: &self.viewport,
            companion_clips: &mut self.companion_clips,
            fades: self.fades,
        };
        self.held
            .retain(|id, h| cx.held(*id, h, frame(*id), picturing));
        let mut arrived = Vec::new();
        self.motions
            .retain(|id, m| cx.moving(*id, m, frame(*id), animation, &mut arrived));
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
        let mut resets = std::mem::take(&mut self.resets);
        for id in resets.drain(..) {
            // A reset takes the clip off too: a viewport's is owed again, after it.
            let clipped = self.episodes.remove(&id).is_some();
            // A window still held (a drag going on) was shown clipped: the reset puts
            // it back at its own frame, so it is shown again, as the drag has it, by
            // the next frame.
            if clipped && let Some(h) = self.held.get_mut(&id) {
                h.shown = None;
            }
            self.unclipped(id);
            self.companion_clips.remove(&id);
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
        self.resets = resets;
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
        let Some((f, roles)) = self.frame.take() else {
            return;
        };
        self.stats.slowest = self
            .stats
            .slowest
            .max(now.saturating_duration_since(f.sent));
        // The viewport clips at its end are answered apart: a clip the bridge could
        // not apply is not a reset to send again.
        let from = (f.clips_from as usize).min(updates.len());
        let (updates, tail) = updates.split_at(from);
        let (statuses, tail_statuses) = statuses.split_at(from.min(statuses.len()));
        self.viewport_answered(&roles, tail_statuses);
        let down = statuses.len() < updates.len() || tail_statuses.len() < tail.len();
        let mut refused = Vec::new();
        let mut unplated = Vec::new();
        let mut stayed = Vec::new();
        let mut paused = Vec::new();
        for (u, &status) in updates.iter().zip(statuses) {
            let id = WindowId(u.window);
            // Moved to where a drag's pause has it, for that pause's resize.
            if status == MoveStatus::Moved
                && let Some(to) = u.move_to
                && let Some(h) = self.held.get_mut(&id)
                && let Some(Pause::Moving(order)) = h.pause
                && to == (order.frame.origin.x, order.frame.origin.y)
            {
                h.pause = None;
                paused.push(order);
            }
            match (u.show, status) {
                // A stand-in that did not come leaves its window shown at a point.
                (Show::Above { window, .. }, status) => {
                    if status != MoveStatus::Moved {
                        refused.push(WindowId(window));
                    }
                }
                // A plate that did not come leaves its window stretched.
                (Show::Below { window, .. }, status) => {
                    if status != MoveStatus::Moved {
                        unplated.push(WindowId(window));
                    }
                }
                // Destroyed once answered; one the bridge did not take away is
                // ordered out first.
                (Show::Away, MoveStatus::Moved) => {}
                (Show::Away, _) => stayed.push(u.window),
                (Show::At { .. } | Show::Faded { .. }, MoveStatus::Moved) => self.peek_shown(id),
                (Show::At { .. } | Show::Faded { .. }, status) => {
                    let retry_release = u.clip == Clip::Release
                        && matches!(status, MoveStatus::NotApplied | MoveStatus::Failed(_));
                    // A companion not shown may not be clipped (or unclipped) either:
                    // sent again by the next frame that shows it.
                    if retry_release
                        && let Some(&owner) = self
                            .companions
                            .iter()
                            .find(|&(_, &c)| c == u.window)
                            .map(|(id, _)| id)
                    {
                        self.companion_clips
                            .insert(owner, (u.window, super::viewport::UNKNOWN));
                    } else {
                        self.companion_clips.retain(|_, (c, _)| *c != u.window);
                    }
                    if self.motions.remove(&id).is_some() | self.held.remove(&id).is_some() {
                        self.resets.push(id);
                    } else if self.camera_shown.remove(&id) {
                        // Shown again by the next frame of its camera, if it can be;
                        // its clip (or release) was not applied either.
                        if retry_release {
                            self.viewport_sent.insert(id, super::viewport::UNKNOWN);
                        } else {
                            self.unclipped(id);
                        }
                        self.resets.push(id);
                    } else if self.peek_failed(id, &u.show, status) {
                        if retry_release {
                            self.viewport_sent.insert(id, super::viewport::UNKNOWN);
                        }
                    } else if let Some(covered) = self.stand_ins.owner(u.window) {
                        refused.push(covered);
                    } else if let Some(plated) = self.stand_ins.plate_owner(u.window) {
                        unplated.push(plated);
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
        self.stand_ins
            .framed(batch, &refused, &unplated, &stayed, now);
        // After the stand-ins took this answer: a plate it saw unfilled holds no more.
        for order in paused {
            self.paused_moved(order, now);
        }
        if down {
            self.went_down();
        }
    }
}
