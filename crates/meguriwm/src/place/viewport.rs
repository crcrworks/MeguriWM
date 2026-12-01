//! Windows of scrolling workspaces cut at an edge of their display (a column that
//! peeks in): the bridge clips them to the display's bounds while they rest there, so
//! that nothing of them shows on the display next to it. The placer alone sends those
//! clips: at the end of its frames and passes, after everything else of the batch, so
//! that a window reset in a batch is clipped again by the same transaction.

use super::{Placer, RESET_ATTEMPTS};
use crate::bridge::Request;
use meguri_core::{Rect, ScrollHint, ScrollingCamera, WindowId, Workspace, World};
use meguri_dock::{Clip, Fit, MAX_CLIPPED, MAX_MOVES, MoveStatus, Show, WindowUpdate};
use std::collections::BTreeMap;

/// Where a window may show (its display's bounds), and the steps of its edges.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Viewport {
    pub(super) rect: Rect,
    pub(super) scale: f64,
}

impl Viewport {
    pub(super) fn clip(&self) -> Clip {
        to(self.rect, self.scale)
    }
}

/// A square clip to `r`.
pub(super) fn to(r: Rect, scale: f64) -> Clip {
    Clip::To {
        x: r.origin.x,
        y: r.origin.y,
        width: r.size.width.max(1.0),
        height: r.size.height.max(1.0),
        radius: 0.0,
        scale: if scale.is_finite() {
            scale.clamp(1.0, 4.0)
        } else {
            1.0
        },
    }
}

/// What an entry at the end of a batch is: the viewport clip of a window (`None`
/// releases it).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ClipRole {
    Window { id: WindowId, to: Option<Rect> },
}

/// Whether a window of `ws` cut at `rect` (its display's bounds) is to be clipped
/// there: only with a display beside it, left or right, could it show anywhere else.
/// Unclipped, the WindowServer keeps its fast path. The camera of `ws` tells, if the
/// layout shows one; otherwise the displays beside `rect`.
pub(super) fn needs_edge_clip(
    world: &World,
    cameras: &[ScrollingCamera],
    ws: Workspace,
    rect: Rect,
) -> bool {
    if let Some(c) = cameras
        .iter()
        .find(|c| c.workspace == ws && c.on_active_tape)
        .or_else(|| cameras.iter().find(|c| c.workspace == ws))
    {
        return c.adjacent_left || c.adjacent_right;
    }
    world.displays().iter().any(|d| {
        let o = d.bounds;
        let beside = o.origin.y < rect.max_y() - 1.0 && o.max_y() > rect.origin.y + 1.0;
        beside
            && ((o.max_x() - rect.origin.x).abs() < 1.0 || (o.origin.x - rect.max_x()).abs() < 1.0)
    })
}

/// A clip the bridge may or may not have kept: released again.
pub(super) const UNKNOWN: Rect = Rect::new(f64::NAN, f64::NAN, 0.0, 0.0);

fn unknown(r: Rect) -> bool {
    r.origin.x.is_nan()
}

impl Placer {
    /// The rectangle `id` is cut to (its display's bounds), resting or on a camera.
    pub fn viewport_wanted(&self, id: WindowId) -> Option<Rect> {
        if let Some(v) = self.viewport.get(&id) {
            return Some(v.rect);
        }
        if !self.camera_shown.contains(&id) {
            return self.peek_bounds(id);
        }
        self.cameras
            .values()
            .find(|c| c.has(id) && c.clips_edges())
            .map(|c| c.bounds)
    }

    /// Whether the bridge shows the companion of `id` clipped with it: its own cut is
    /// not needed meanwhile.
    pub fn companion_clipped(&self, id: WindowId) -> bool {
        self.companion_clips.contains_key(&id)
    }

    /// The clips the layout wants from now on.
    pub(super) fn refresh_viewport(
        &mut self,
        world: &World,
        cameras: &[ScrollingCamera],
        hints: &BTreeMap<WindowId, ScrollHint>,
    ) {
        self.viewport.clear();
        if self.caps.can_clip && self.raises {
            // Those peeking in from where they are parked are shown cut there
            // ([`super::peek`]), not clipped where they are.
            for (&id, h) in hints.iter().filter(|(_, h)| !h.peek_transform) {
                if let Some(rect) = h.viewport_clip.filter(|r| {
                    super::showable(*r) && needs_edge_clip(world, cameras, h.workspace, *r)
                }) {
                    let scale = crate::border::scale_at(world, rect);
                    self.viewport.insert(id, Viewport { rect, scale });
                }
            }
        }
        // A refusal holds only for the rectangle refused.
        let wanted = &self.viewport;
        self.viewport_refused
            .retain(|id, r| wanted.get(id).map(|v| v.rect) == *r);
        // Closed windows have no clip left to release.
        let known = |id: &WindowId| world.window(*id).is_some();
        self.viewport_sent.retain(|id, _| known(id));
        self.viewport_refused.retain(|id, _| known(id));
        self.viewport_failures.retain(|id, _| known(id));
        self.refresh_peeks(world, cameras, hints);
    }

    /// Appends the clips and releases owed, one entry each, with their roles. Windows
    /// whose frames clip them (episodes, cameras) are left to those.
    pub(super) fn viewport_tail(
        &mut self,
        updates: &mut Vec<WindowUpdate>,
        roles: &mut Vec<ClipRole>,
    ) {
        if !(self.caps.can_clip && self.raises) && self.viewport_sent.is_empty() {
            return;
        }
        let mut ids: Vec<WindowId> = self
            .viewport
            .keys()
            .chain(self.viewport_sent.keys())
            .copied()
            .collect();
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            if updates.len() >= MAX_MOVES {
                break;
            }
            if self.episodes.contains_key(&id) || self.camera_shown.contains(&id) || self.peeks(id)
            {
                continue;
            }
            let want = self.viewport.get(&id).copied();
            let have = self.viewport_sent.get(&id).copied();
            let rect = want.map(|v| v.rect);
            if rect == have || self.viewport_refused.get(&id) == Some(&rect) {
                continue;
            }
            if want.is_some() && have.is_none() && !self.clip_room() {
                continue;
            }
            let clip = want.map_or(Clip::Release, |v| v.clip());
            updates.push(WindowUpdate {
                fit: Fit::Scale,
                clip,
                window: id.0,
                move_to: None,
                show: Show::Keep,
                sublevel: None,
            });
            roles.push(ClipRole::Window { id, to: rect });
            match rect {
                Some(r) => self.viewport_sent.insert(id, r),
                None => self.viewport_sent.remove(&id),
            };
        }
    }

    /// Whether the bridge can clip one more window by its viewport: every episode
    /// clips its window, stand-in and plate, and a camera its windows and companions.
    fn clip_room(&self) -> bool {
        self.viewport_sent.len()
            + 3 * self.episodes.len()
            + 2 * self.camera_shown.len()
            + 2 * self.peeking_shown.len()
            < MAX_CLIPPED
    }

    /// The bridge answered the clips at the end of a batch. One it refused is not sent
    /// again for that rectangle; one it could not apply goes again, up to
    /// [`RESET_ATTEMPTS`]. Resets are not touched: they are answered apart.
    pub(super) fn viewport_answered(&mut self, roles: &[ClipRole], statuses: &[MoveStatus]) {
        for (role, &status) in roles.iter().zip(statuses) {
            let ClipRole::Window { id, to } = *role;
            // A later entry for the window went out since: this answer is not about
            // what the bridge has now.
            let current = match to {
                Some(r) => self.viewport_sent.get(&id) == Some(&r),
                None => !self.viewport_sent.contains_key(&id),
            };
            match status {
                MoveStatus::Moved => {
                    self.viewport_failures.remove(&id);
                }
                MoveStatus::Refused => {
                    self.viewport_failures.remove(&id);
                    self.viewport_refused.insert(id, to);
                    // Refused, the bridge holds no clip of it: a release refused
                    // leaves nothing unknown to release again either, unless a
                    // clip went out since.
                    let released =
                        to.is_none() && self.viewport_sent.get(&id).is_none_or(|r| unknown(*r));
                    if (current && to.is_some()) || released {
                        self.viewport_sent.remove(&id);
                    }
                }
                MoveStatus::NotApplied | MoveStatus::Failed(_) => {
                    let failures = self.viewport_failures.entry(id).or_insert(0);
                    *failures += 1;
                    let given_up = *failures >= RESET_ATTEMPTS;
                    if given_up {
                        self.viewport_failures.remove(&id);
                        self.viewport_refused.insert(id, to);
                    }
                    if current {
                        match to {
                            Some(_) => self.viewport_sent.remove(&id),
                            // A release given up on is not owed again.
                            None if given_up => self.viewport_sent.remove(&id),
                            None => self.viewport_sent.insert(id, UNKNOWN),
                        };
                    }
                }
            }
        }
    }

    /// Sends the clips owed in an update of their own, when no batch of the pass took
    /// them (none went, or without animations), after the tiles peeking in that no
    /// order of the pass showed ([`Placer::sync_peeks`]).
    pub(super) fn send_viewport(
        &mut self,
        frame: &impl Fn(WindowId) -> Option<Rect>,
        companions: &impl super::Companions,
    ) {
        if !self.up {
            return;
        }
        let (mut updates, statuses) = self.spare_update();
        self.sync_peeks(frame, companions, false, &mut updates);
        let clips_from = updates.len();
        let mut roles = Vec::new();
        self.viewport_tail(&mut updates, &mut roles);
        if updates.is_empty() {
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
            self.in_flight.push_back((sending, Vec::new(), roles));
        }
    }

    /// The bridge gave every clip back (its connection closed).
    pub(super) fn forget_clips(&mut self) {
        self.viewport_sent.clear();
        self.viewport_refused.clear();
        self.viewport_failures.clear();
        self.companion_clips.clear();
    }

    /// `id`'s window was reset, which takes its clip off: owed again.
    pub(super) fn unclipped(&mut self, id: WindowId) {
        self.viewport_sent.remove(&id);
    }
}
