//! Tiles of a tape that peek in at rest where their frames must not be
//! (`ScrollHint::peek_transform`): macOS would move a frame put there, so the layout
//! parks it and the bridge shows the window at its place, cut to its display's bounds,
//! with its border. Nothing ticks for them at rest: a pass or a frame shows them once,
//! and a camera that moves takes them over until it rests again.

use super::{
    Companions, EPSILON, Placer, RESET_ATTEMPTS,
    schedule::Order,
    show_at, showable,
    viewport::{Viewport, needs_edge_clip},
};
use meguri_core::{Rect, ScrollHint, ScrollingCamera, Size, WindowId, World};
use meguri_dock::{Clip, Fit, MAX_CLIPPED, MAX_MOVES, MoveStatus, Show, WindowUpdate};
use std::collections::BTreeMap;

/// Where a parked tile is to be shown: its place, cut to its display.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Peek {
    pub(super) logical: Rect,
    pub(super) viewport: Viewport,
    /// Clipped to the viewport: only with a display beside it could it show anywhere
    /// else ([`needs_edge_clip`]).
    pub(super) clips: bool,
}

/// What the bridge was sent for a tile peeking in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Shown {
    pub(super) logical: Rect,
    pub(super) bounds: Rect,
    /// Sent by a frame, which also fits its companion to it (a pass cannot), or
    /// without a companion.
    pub(super) whole: bool,
    /// The window's frame it was sent for: the bridge shows it at `logical` from
    /// there, so a frame moved since (its app lifting it in its corner, a resize)
    /// shows it elsewhere until it is sent again.
    pub(super) own: Option<Rect>,
    /// Sent with its companion: one without is sent again once its border is made.
    pub(super) has_companion: bool,
    /// Sent clipped to `bounds`.
    pub(super) clips: bool,
}

impl Shown {
    fn is(&self, p: &Peek) -> bool {
        self.logical.approx_eq(&p.logical, EPSILON)
            && self.bounds.approx_eq(&p.viewport.rect, EPSILON)
            && self.clips == p.clips
    }

    /// Whether what it was sent for no longer holds: its window's frame is `own`
    /// now, and it has a companion if `companion`.
    fn stale(&self, own: Option<Rect>, companion: bool) -> bool {
        let moved = match (self.own, own) {
            (Some(was), Some(now)) => !was.approx_eq(&now, EPSILON),
            _ => false,
        };
        moved || (companion && !self.has_companion)
    }
}

impl Placer {
    /// The tiles the layout has peeking in from where they are parked.
    pub(super) fn refresh_peeks(
        &mut self,
        world: &World,
        cameras: &[ScrollingCamera],
        hints: &BTreeMap<WindowId, ScrollHint>,
    ) {
        self.peeking.clear();
        if self.caps.can_transform && self.caps.can_clip && self.raises && self.animation.is_some()
        {
            for (&id, h) in hints {
                if !h.peek_transform || !h.on_active_tape || !showable(h.logical) {
                    continue;
                }
                let Some(rect) = h.viewport_clip.filter(|r| showable(*r)) else {
                    continue;
                };
                let scale = crate::border::scale_at(world, rect);
                let viewport = Viewport { rect, scale };
                let clips = needs_edge_clip(world, cameras, h.workspace, rect);
                self.peeking.insert(
                    id,
                    Peek {
                        logical: h.logical,
                        viewport,
                        clips,
                    },
                );
            }
        }
        // A refusal holds only where it was refused (and with the same clip mode).
        let wanted = &self.peeking;
        self.peeking_refused.retain(|id, r| {
            wanted
                .get(id)
                .is_some_and(|p| (p.logical, p.viewport.rect, p.clips) == *r)
        });
        self.peeking_failures
            .retain(|id, _| wanted.contains_key(id));
    }

    /// Whether `id` peeks in from where it is parked, or is shown so still.
    pub fn peeks(&self, id: WindowId) -> bool {
        self.peeking.contains_key(&id) || self.peeking_shown.contains_key(&id)
    }

    /// The display bounds a tile peeking in is clipped to, if it is.
    pub(super) fn peek_bounds(&self, id: WindowId) -> Option<Rect> {
        self.peeking
            .get(&id)
            .filter(|p| p.clips)
            .map(|p| p.viewport.rect)
    }

    /// Whether something else shows `id`: a camera, a motion, a hold, an episode.
    fn peek_owned(&self, id: WindowId) -> bool {
        self.camera_shown.contains(&id)
            || self.motions.contains_key(&id)
            || self.held.contains_key(&id)
            || self.episodes.contains_key(&id)
            || self.camera_moving(id)
    }

    /// Whether the bridge has room to show one more tile peeking in, with its
    /// companion, both clipped if `clips`.
    fn peek_room(&self, clips: bool) -> bool {
        self.room_for(2)
            && (!clips
                || self.viewport_sent.len()
                    + 3 * self.episodes.len()
                    + 2 * self.camera_shown.len()
                    + 2 * self.peeking_shown.len()
                    + 2
                    <= MAX_CLIPPED)
    }

    /// Whether `id`, wanted at `p`, is still to be sent there (by a frame if `whole`).
    /// `now`, when known: its window's frame, and whether it has a companion.
    fn peek_due(&self, id: WindowId, p: &Peek, whole: bool, now: Option<(Rect, bool)>) -> bool {
        if self.peek_owned(id)
            || self.peeking_refused.get(&id) == Some(&(p.logical, p.viewport.rect, p.clips))
        {
            return false;
        }
        match self.peeking_shown.get(&id) {
            Some(s) => {
                !s.is(p)
                    || (whole && !s.whole)
                    || self.resets.contains(&id)
                    || now.is_some_and(|(own, companion)| s.stale(Some(own), companion))
            }
            None => self.peek_room(p.clips),
        }
    }

    /// Whether a frame owes the bridge a tile peeking in, or the reset of one that
    /// peeks no longer. At rest, with them shown, none: nothing ticks.
    pub(super) fn peeks_owed(&self) -> bool {
        self.peeking
            .iter()
            .any(|(id, p)| self.peek_due(*id, p, true, None))
            || self
                .peeking_shown
                .keys()
                .any(|id| !self.peeking.contains_key(id) || self.peek_owned(*id))
    }

    /// A camera moves the tape of `ids`: its frames show those peeking in from now
    /// on, from where they are, with no reset meanwhile.
    pub(super) fn adopt_peeks(&mut self, ids: impl IntoIterator<Item = WindowId>) {
        for id in ids {
            if let Some(s) = self.peeking_shown.remove(&id) {
                self.camera_shown.insert(id);
                if s.clips {
                    self.viewport_sent.insert(id, s.bounds);
                }
            }
        }
    }

    /// Shows the tiles peeking in that are not shown so yet, and has those that peek
    /// no longer reset (by the next frame's [`Placer::reset_shown`]). A frame sends
    /// them `whole`, and returns the companions to fit; a pass cannot fit them, and
    /// its frame sends them again. Entries go only while `updates` has room.
    pub(super) fn sync_peeks(
        &mut self,
        frame: &impl Fn(WindowId) -> Option<Rect>,
        companions: &impl Companions,
        whole: bool,
        updates: &mut Vec<WindowUpdate>,
    ) -> Vec<(WindowId, Size, Option<Size>)> {
        let mut fits = Vec::new();
        if self.peeking.is_empty() && self.peeking_shown.is_empty() {
            return fits;
        }
        let mut gone: Vec<WindowId> = self
            .peeking_shown
            .keys()
            .filter(|id| !self.peeking.contains_key(id) || self.peek_owned(**id))
            .copied()
            .collect();
        gone.sort_unstable();
        for id in gone {
            self.peeking_shown.remove(&id);
            if self.camera_moving(id) || self.camera_shown.contains(&id) {
                // Its camera's frames show it from where it is.
                self.camera_shown.insert(id);
            } else if self.peek_owned(id) {
                // Shown by its motion or hold now, which resets it once done.
            } else if frame(id).is_some() {
                if !self.resets.contains(&id) {
                    self.resets.push(id);
                }
            } else {
                // Gone, with its border.
                self.companions.remove(&id);
                self.companion_clips.remove(&id);
            }
        }
        let mut ids: Vec<WindowId> = self.peeking.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            if updates.len() + 2 > MAX_MOVES {
                break;
            }
            let Some(p) = self.peeking.get(&id).copied() else {
                continue;
            };
            let Some(own) = frame(id) else {
                // Closed: the next layout has it no longer.
                self.peeking.remove(&id);
                continue;
            };
            let companion = companions.any_companion(id).is_some();
            if !self.peek_due(id, &p, whole, Some((own, companion))) {
                continue;
            }
            let (window, companion) = self.show_peek(id, &p, companions);
            updates.push(window);
            // Without a companion, there is nothing for a frame to fit.
            let alone = companion.is_none();
            if let Some((c, size)) = companion {
                updates.push(c);
                fits.push((id, size, Some(own.size)));
            }
            self.peeking_shown.insert(
                id,
                Shown {
                    logical: p.logical,
                    bounds: p.viewport.rect,
                    whole: whole || alone,
                    own: Some(own),
                    has_companion: !alone,
                    clips: p.clips,
                },
            );
        }
        fits
    }

    /// The entries that show `id` at `p`, and its companion with the size to fit it
    /// to. A reset owed is taken back: the bridge shows it there in the same update.
    fn show_peek(
        &mut self,
        id: WindowId,
        p: &Peek,
        companions: &impl Companions,
    ) -> (WindowUpdate, Option<(WindowUpdate, Size)>) {
        self.resets.retain(|r| *r != id);
        self.reset_failures.remove(&id);
        // Unclipped, one clipped before (a display beside it taken away since) is
        // released.
        let was_clipped = self.peeking_shown.get(&id).is_some_and(|s| s.clips);
        let clip = if p.clips {
            p.viewport.clip()
        } else if self.viewport_sent.remove(&id).is_some() || was_clipped {
            Clip::Release
        } else {
            Clip::Keep
        };
        let window = WindowUpdate {
            fit: Fit::Scale,
            clip,
            window: id.0,
            move_to: None,
            show: show_at(p.logical),
            sublevel: None,
        };
        let companion = companions.any_companion(id).map(|c| {
            // Shown with it from now on: a settling answered late leaves it so.
            self.settling.remove(&id);
            self.companions.insert(id, c.window);
            let clip = if p.clips {
                self.companion_clips.insert(id, (c.window, p.viewport.rect));
                p.viewport.clip()
            } else if self.companion_clips.remove(&id).is_some() {
                Clip::Release
            } else {
                Clip::Keep
            };
            let update = WindowUpdate {
                fit: Fit::Scale,
                clip,
                window: c.window,
                move_to: None,
                show: show_at(c.frame(p.logical)),
                sublevel: None,
            };
            (update, p.logical.size)
        });
        (window, companion)
    }

    /// The orders of a pass that move tiles peeking in (parked again, at another
    /// size), or that bring one out of its corner: a move takes the window's transform
    /// along, so the same entry shows it again where it is to be seen. One peeking
    /// in is shown at its place, its companion in `along`; one that peeks no longer
    /// is shown at its new frame until the next frame resets it there.
    pub(super) fn peek_orders(
        &mut self,
        orders: &[Order],
        updates: &mut [WindowUpdate],
        companions: &impl Companions,
        along: &mut Vec<WindowUpdate>,
    ) {
        if self.peeking.is_empty() && self.peeking_shown.is_empty() {
            return;
        }
        for (s, u) in orders.iter().zip(updates.iter_mut()) {
            let id = s.id;
            if u.window != id.0
                || u.move_to.is_none()
                || !matches!(u.show, Show::Keep)
                || self.peek_owned(id)
            {
                continue;
            }
            let Some(p) = self.peeking.get(&id).copied() else {
                if self.peeking_shown.remove(&id).is_some() {
                    u.show = show_at(s.frame);
                    if !self.resets.contains(&id) {
                        self.resets.push(id);
                    }
                }
                continue;
            };
            // One shown there already goes again with its move, wherever it is due.
            let refused =
                self.peeking_refused.get(&id) == Some(&(p.logical, p.viewport.rect, p.clips));
            let room = orders.len() + along.len() < MAX_MOVES;
            if refused
                || !room
                || !(self.peeking_shown.contains_key(&id) || self.peek_room(p.clips))
            {
                continue;
            }
            let (window, companion) = self.show_peek(id, &p, companions);
            u.show = window.show;
            u.clip = window.clip;
            let alone = companion.is_none();
            along.extend(companion.map(|(c, _)| c));
            self.peeking_shown.insert(
                id,
                Shown {
                    logical: p.logical,
                    bounds: p.viewport.rect,
                    whole: alone,
                    // Where its move puts it.
                    own: Some(s.frame),
                    has_companion: !alone,
                    clips: p.clips,
                },
            );
        }
    }

    /// The bridge could not show `id` where `show` has it (`status`): if that was a
    /// tile peeking in, it is reset, with its companion (which may have been shown),
    /// and sent there again only if the bridge could not apply it, up to
    /// [`RESET_ATTEMPTS`]; one it refused is not. Whether it was.
    pub(super) fn peek_failed(&mut self, id: WindowId, show: &Show, status: MoveStatus) -> bool {
        let Show::At { x, y, .. } = *show else {
            return false;
        };
        let Some(s) = self.peeking_shown.get(&id).copied() else {
            return false;
        };
        if (s.logical.origin.x - x).abs() > EPSILON || (s.logical.origin.y - y).abs() > EPSILON {
            return false;
        }
        self.peeking_shown.remove(&id);
        if !self.resets.contains(&id) {
            self.resets.push(id);
        }
        let given_up = match status {
            MoveStatus::NotApplied | MoveStatus::Failed(_) => {
                let failures = self.peeking_failures.entry(id).or_insert(0);
                *failures += 1;
                *failures >= RESET_ATTEMPTS
            }
            MoveStatus::Moved | MoveStatus::Refused => true,
        };
        if given_up {
            self.peeking_failures.remove(&id);
            self.peeking_refused
                .insert(id, (s.logical, s.bounds, s.clips));
        }
        true
    }

    /// The bridge showed `id` where `show` has it: a tile peeking in shown there
    /// starts its attempts afresh.
    pub(super) fn peek_shown(&mut self, id: WindowId) {
        if !self.peeking_failures.is_empty() && self.peeking_shown.contains_key(&id) {
            self.peeking_failures.remove(&id);
        }
    }

    /// The bridge answered an update of a pass (its entries before the viewport clips).
    pub(super) fn peeks_answered(&mut self, updates: &[WindowUpdate], statuses: &[MoveStatus]) {
        if self.peeking_shown.is_empty() && self.companion_clips.is_empty() {
            return;
        }
        for (u, &status) in updates.iter().zip(statuses) {
            let id = WindowId(u.window);
            if status == MoveStatus::Moved {
                self.peek_shown(id);
            } else {
                self.companion_clips.retain(|_, (c, _)| *c != u.window);
                self.peek_failed(id, &u.show, status);
            }
        }
    }

    /// The border of `id` was made: one peeking in without it is sent again, with it,
    /// by the next frame.
    pub(super) fn peek_companion_made(&mut self, id: WindowId) {
        if let Some(s) = self.peeking_shown.get_mut(&id)
            && !s.has_companion
        {
            s.whole = false;
        }
    }

    /// The bridge forgot what it showed.
    pub(super) fn forget_peeks(&mut self) {
        self.peeking_shown.clear();
        self.peeking_refused.clear();
        self.peeking_failures.clear();
    }

    /// Animations stop: the tiles peeking in are reset at their frames, parked.
    pub(super) fn stop_peeks(&mut self) {
        let mut shown: Vec<WindowId> = self.peeking_shown.drain().map(|(id, _)| id).collect();
        shown.sort_unstable();
        for id in shown {
            if !self.resets.contains(&id) {
                self.resets.push(id);
            }
        }
        self.peeking.clear();
    }
}
