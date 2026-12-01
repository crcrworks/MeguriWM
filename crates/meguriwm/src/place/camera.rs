//! The cameras of scrolling workspaces (`docs/design/scrolling-layout.md`, 3.5): one
//! scalar spring per workspace moves its whole tape, so its columns keep their spacing
//! however often the camera is sent elsewhere. While it moves (or a swipe holds it),
//! the frames show every window of the tape near the display where the camera has it,
//! clipped to the display, whatever their frames; once it rests they are reset at
//! their frames, which the passes sent meanwhile without showing anything.

use super::{
    Companion, Companions, EPSILON, Placer,
    motion::Held,
    show_with, showable,
    stand_in::Fade,
    viewport::{self, Viewport},
};
use meguri_core::{
    Animation, Motion, Rect, ScrollHint, ScrollingCamera, WindowId, Workspace, World,
    animation::{CameraSpring, DEFAULT_CAMERA_SPRING},
    workspace::{HIDDEN_WITHIN, hidden},
};
use meguri_dock::{Clip, Fit, MAX_MOVES, WindowUpdate};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

/// How long after its camera rests a workspace still counts as scrolling (a swipe's
/// fling, an input's tail).
pub(super) const CAMERA_COOLDOWN: Duration = Duration::from_millis(100);

/// How far beside the display, by its work area's width, a moving tape's windows are
/// shown on their way in: every one shown is transformed at every frame, so those far
/// off it are left where they are until they come near.
const PREFETCH: f64 = 0.15;

/// A window of a tape, in tape points: where it rests with the camera at 0 (its
/// logical frame moved by the camera it was given at). One whose rest changed while
/// the camera moves heads there by a motion of its own, on the tape.
#[derive(Clone, Copy, Debug)]
pub(super) struct Tile {
    pub(super) id: WindowId,
    pub(super) rest: Rect,
    pub(super) motion: Option<Motion>,
}

impl Tile {
    fn at(&self, animation: &Animation, now: Instant) -> Rect {
        self.motion.map_or(self.rest, |m| m.at(animation, now))
    }
}

#[derive(Clone, Debug)]
pub(super) struct Cam {
    /// The camera the layout gave last.
    pub(super) rest_cx: f64,
    pub(super) bounds: Rect,
    pub(super) scale: f64,
    /// How far beside the display windows are shown on their way in.
    pub(super) prefetch: f64,
    pub(super) spring: Option<CameraSpring>,
    /// Where a swipe holds it.
    pub(super) scroll: Option<f64>,
    /// Without motions, a swipe let go of holds the camera where it went until the
    /// layout has it there.
    pub(super) landing: Option<f64>,
    pub(super) settled_at: Option<Instant>,
    pub(super) tape: Vec<Tile>,
    /// Displays beside its own on the left and right: without clips, nothing of the
    /// tape may show across those edges.
    pub(super) adjacent_left: bool,
    pub(super) adjacent_right: bool,
    /// What the last frame showed of a tape a swipe holds (window, where, companion):
    /// fingers that stay still send nothing more.
    pub(super) last_sent: Option<Vec<(WindowId, Rect, Option<Companion>)>>,
}

impl Cam {
    fn new(c: &ScrollingCamera, scale: f64, tape: Vec<Tile>) -> Self {
        Self {
            rest_cx: c.camera_x,
            bounds: c.bounds,
            scale,
            prefetch: c.work.size.width * PREFETCH,
            spring: None,
            scroll: None,
            landing: None,
            settled_at: None,
            tape,
            adjacent_left: c.adjacent_left,
            adjacent_right: c.adjacent_right,
            last_sent: None,
        }
    }

    pub(super) fn has(&self, id: WindowId) -> bool {
        self.tape.iter().any(|t| t.id == id)
    }

    /// Whether its windows are clipped to the display: only with a display beside it
    /// could they show anywhere else. Unclipped, the bridge keeps the WindowServer's
    /// fast path while they move.
    pub(super) fn clips_edges(&self) -> bool {
        self.adjacent_left || self.adjacent_right
    }

    /// The camera at `at`.
    pub(super) fn cx(&self, at: Instant) -> f64 {
        self.scroll
            .or_else(|| self.spring.map(|s| s.sample(at).0))
            .unwrap_or(self.rest_cx)
    }

    /// Whether its frames show its tape: a spring or a swipe moves it, or a tile of it
    /// heads elsewhere on it.
    pub(super) fn moving(&self) -> bool {
        self.scroll.is_some()
            || self.spring.is_some()
            || self.tape.iter().any(|t| t.motion.is_some())
    }

    /// Where `id` is shown at `at`, on screen.
    fn shown(&self, id: WindowId, animation: &Animation, at: Instant) -> Option<Rect> {
        let cx = self.cx(at);
        self.tape
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.at(animation, at).offset(-cx, 0.0))
    }

    /// The display widened by [`Cam::prefetch`] on both sides; without clips, not
    /// on a side with a display beside it.
    fn near(&self, clips: bool) -> Rect {
        let left = if self.adjacent_left && !clips {
            0.0
        } else {
            self.prefetch
        };
        let right = if self.adjacent_right && !clips {
            0.0
        } else {
            self.prefetch
        };
        Rect::new(
            self.bounds.origin.x - left,
            self.bounds.origin.y,
            self.bounds.size.width + left + right,
            self.bounds.size.height,
        )
    }

    /// Whether `r` reaches across an edge with a display beside it.
    fn leaks(&self, r: Rect) -> bool {
        (self.adjacent_left && r.origin.x < self.bounds.origin.x - EPSILON)
            || (self.adjacent_right && r.max_x() > self.bounds.max_x() + EPSILON)
    }

    /// Whether the frames show `r` as it is: near the display, and without clips not
    /// across an edge with a display beside it.
    fn shows(&self, r: Rect, clips: bool) -> bool {
        showable(r) && r.intersects(&self.near(clips)) && (clips || !self.leaks(r))
    }

    /// Where a window kept off the display is shown: at `r`, clipped away or off
    /// every display; without clips, across an edge with a display beside it, at a
    /// point in the display's corner, as parked.
    fn kept(&self, r: Rect, clips: bool) -> Rect {
        if clips || !self.leaks(r) {
            r
        } else {
            Rect::new(
                self.bounds.max_x() - 1.0,
                self.bounds.max_y() - 1.0,
                1.0,
                1.0,
            )
        }
    }

    /// Where `id` heads on the tape, on screen with the camera at `cx`.
    pub(super) fn rest_at(&self, id: WindowId, cx: f64) -> Option<Rect> {
        self.tape
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.rest.offset(-cx, 0.0))
    }

    /// How far `r` is from the display, sideways.
    fn distance(&self, r: Rect) -> f64 {
        (self.bounds.origin.x - r.max_x())
            .max(r.origin.x - self.bounds.max_x())
            .max(0.0)
    }
}

/// Whether `r` shows on `bounds` by more than a parked window does, sideways.
fn on(bounds: Rect, r: Rect) -> bool {
    showable(r) && r.intersection(&bounds).size.width > HIDDEN_WITHIN
}

/// Snaps `v` to the nearest physical pixel at backing scale `scale`.
fn snap_px(v: f64, scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        (v * scale).round() / scale
    } else {
        v.round()
    }
}

impl Placer {
    /// The camera shown now for `ws`, if a swipe holds it or its spring moves it.
    pub fn camera_x(&self, ws: Workspace, now: Instant) -> Option<f64> {
        let cam = self.cameras.get(&ws)?;
        cam.scroll.or_else(|| cam.spring.map(|s| s.sample(now).0))
    }

    /// Whether the frame of `id` the bridge has or is to have shows on a display:
    /// reset, it would come on screen there.
    pub(super) fn on_screen(&self, id: WindowId, frame: Option<Rect>) -> bool {
        let shows = |f: Rect| showable(f) && !hidden(f, &self.displays);
        frame.is_some_and(shows) || self.schedule.target(id).is_some_and(shows)
    }

    /// The spring cameras move with: the animation's, if it is one.
    fn camera_spring(&self) -> meguri_core::Spring {
        self.animation
            .and_then(|a| a.spring)
            .unwrap_or(DEFAULT_CAMERA_SPRING)
    }

    /// Whether `id` is on a tape whose frames show it.
    pub(super) fn camera_moving(&self, id: WindowId) -> bool {
        self.cameras.values().any(|c| c.moving() && c.has(id))
    }

    /// Whether a camera moved, or did less than [`CAMERA_COOLDOWN`] before `now`.
    pub fn camera_animating(&self, now: Instant) -> bool {
        self.cameras.values().any(|c| {
            c.moving()
                || c.landing.is_some()
                || c.settled_at.is_some_and(|t| now < t + CAMERA_COOLDOWN)
        })
    }

    /// A swipe holds the camera of `ws` at `cx`: its frames show its tape there.
    /// False if the placer cannot show it so (no transforms, the bridge down, or no
    /// such tape shown): the swipe then moves the layout only as it ends.
    pub fn set_scroll_camera(&mut self, ws: Workspace, cx: f64) -> bool {
        if !self.caps.can_transform || self.animation.is_none() || !self.up || !cx.is_finite() {
            return false;
        }
        let Some(cam) = self.cameras.get_mut(&ws) else {
            return false;
        };
        cam.scroll = Some(cx);
        cam.spring = None;
        cam.landing = None;
        cam.settled_at = None;
        self.adopt_motions(ws, Instant::now());
        true
    }

    /// The swipe let go of the camera at `from_cx`, moving at `vx` points a second:
    /// it lands at `to_cx`, on its spring with motions, held there until the layout
    /// has it without.
    pub fn finish_scroll_camera(
        &mut self,
        ws: Workspace,
        from_cx: f64,
        to_cx: f64,
        vx: f64,
        at: Instant,
    ) {
        // No frame showed the swipe: nothing to land.
        if !self.caps.can_transform || self.animation.is_none() {
            return;
        }
        let moves = self.moves();
        let spring = self.camera_spring();
        let Some(cam) = self.cameras.get_mut(&ws) else {
            return;
        };
        let shown_cx = if cam.scroll.is_some() {
            from_cx
        } else {
            cam.cx(at)
        };
        cam.scroll = None;
        if moves {
            cam.spring = Some(CameraSpring::start(shown_cx, to_cx, vx, spring, at));
        } else {
            cam.spring = None;
            cam.scroll = Some(to_cx);
            cam.landing = Some(to_cx);
        }
    }

    /// The swipe was given up: the camera goes back to where the layout has it.
    pub fn cancel_scroll_camera(&mut self, ws: Workspace, at: Instant) {
        if !self.caps.can_transform || self.animation.is_none() {
            return;
        }
        let moves = self.moves();
        let spring = self.camera_spring();
        let Some(cam) = self.cameras.get_mut(&ws) else {
            return;
        };
        let Some(from) = cam.scroll.take() else {
            return;
        };
        cam.landing = None;
        cam.spring = moves.then(|| CameraSpring::start(from, cam.rest_cx, 0.0, spring, at));
        if !cam.moving() {
            cam.settled_at = Some(at);
            let tape: Vec<WindowId> = cam.tape.iter().map(|t| t.id).collect();
            for id in tape {
                self.camera_reset(id);
            }
        }
    }

    /// The cameras the layout shows now: one that moved goes there on its spring
    /// (from where it is shown, as fast as it moves), and its tape is taken anew.
    pub(super) fn track_cameras(
        &mut self,
        world: &World,
        cameras: &[ScrollingCamera],
        hints: &BTreeMap<WindowId, ScrollHint>,
        now: Instant,
    ) {
        let shown = |ws: &Workspace| {
            cameras
                .iter()
                .any(|c| c.workspace == *ws && c.on_active_tape)
        };
        let gone: Vec<Workspace> = self
            .cameras
            .keys()
            .filter(|ws| !shown(ws))
            .copied()
            .collect();
        for ws in gone {
            if let Some(cam) = self.cameras.remove(&ws) {
                for t in cam.tape {
                    self.camera_reset(t.id);
                }
            }
        }
        self.displays.clear();
        self.displays.extend_from_slice(world.displays());
        let moves = self.moves() && self.caps.can_transform;
        let spring = self.camera_spring();
        let animation = self.animation.unwrap_or_default();
        for c in cameras.iter().filter(|c| c.on_active_tape) {
            let scale = crate::border::scale_at(world, c.bounds);
            let tape: Vec<(WindowId, Rect)> = hints
                .iter()
                .filter(|(_, h)| h.on_active_tape && h.workspace == c.workspace)
                .filter(|(_, h)| showable(h.logical))
                .map(|(&id, h)| (id, h.logical.offset(h.camera_x, 0.0)))
                .collect();
            let Some(cam) = self.cameras.get_mut(&c.workspace) else {
                let tiles = tape
                    .into_iter()
                    .map(|(id, rest)| Tile {
                        id,
                        rest,
                        motion: None,
                    })
                    .collect();
                self.cameras.insert(c.workspace, Cam::new(c, scale, tiles));
                continue;
            };
            cam.bounds = c.bounds;
            cam.scale = scale;
            cam.prefetch = c.work.size.width * PREFETCH;
            cam.adjacent_left = c.adjacent_left;
            cam.adjacent_right = c.adjacent_right;
            // The layout had the landing in this pass: held no longer, wherever it
            // has the camera (another column focused meanwhile goes as any move).
            if cam.landing.take().is_some() {
                cam.scroll = None;
            }
            let moved = (c.camera_x - cam.rest_cx).abs() > EPSILON;
            if moved && cam.scroll.is_none() {
                if moves {
                    match &mut cam.spring {
                        Some(s) if (s.target() - c.camera_x).abs() <= EPSILON => {}
                        Some(s) => s.retarget(c.camera_x, now),
                        None => {
                            let from = cam.rest_cx;
                            cam.spring =
                                Some(CameraSpring::start(from, c.camera_x, 0.0, spring, now));
                        }
                    }
                    cam.settled_at = None;
                } else {
                    cam.spring = None;
                }
            }
            let old_cx = cam.rest_cx;
            cam.rest_cx = c.camera_x;
            // A camera at rest whose tape parks a window, or brings one back (a
            // column closed or resized beside it): the tape moves on motions of its
            // own, so they slide off or onto the display rather than jump.
            let still = !moved && cam.spring.is_none() && cam.scroll.is_none();
            let crossing = still
                && moves
                && tape.iter().any(|(id, rest)| {
                    cam.tape.iter().find(|t| t.id == *id).is_some_and(|t| {
                        let was = t.at(&animation, now).offset(-old_cx, 0.0);
                        let will = rest.offset(-c.camera_x, 0.0);
                        on(c.bounds, was) != on(c.bounds, will)
                    })
                });
            let moving = cam.spring.is_some() || cam.scroll.is_some() || crossing;
            let old = std::mem::take(&mut cam.tape);
            cam.tape = tape
                .into_iter()
                .map(|(id, rest)| {
                    let before = old.iter().find(|t| t.id == id);
                    let motion = match before {
                        // Resized or moved on the tape while the camera moves: it
                        // goes there along the tape.
                        Some(t)
                            if moving
                                && moves
                                && !t.at(&animation, now).approx_eq(&rest, EPSILON) =>
                        {
                            let mut m = t.motion.unwrap_or_else(|| Motion::new(t.rest, rest, now));
                            if !m.target().approx_eq(&rest, EPSILON) {
                                m.retarget(&animation, rest, now);
                            }
                            Some(m)
                        }
                        Some(t) => t.motion.filter(|m| m.target().approx_eq(&rest, EPSILON)),
                        None => None,
                    };
                    Tile { id, rest, motion }
                })
                .collect();
            if cam.moving() {
                self.adopt_motions(c.workspace, now);
            }
        }
        // Off every tape now (closed, moved to another workspace): its frame shows it.
        let cams = &self.cameras;
        let left: Vec<WindowId> = self
            .camera_shown
            .iter()
            .filter(|id| !cams.values().any(|c| c.has(**id)))
            .copied()
            .collect();
        for id in left {
            self.camera_reset(id);
        }
    }

    /// The windows of a tape that moves on motions of their own go on along the tape,
    /// from where they are shown, so that they and the camera add up.
    fn adopt_motions(&mut self, ws: Workspace, now: Instant) {
        let Some(animation) = self.animation else {
            return;
        };
        let Some(cam) = self.cameras.get(&ws) else {
            return;
        };
        let peeking: Vec<WindowId> = cam.tape.iter().map(|t| t.id).collect();
        self.adopt_peeks(peeking);
        let Some(cam) = self.cameras.get(&ws) else {
            return;
        };
        let cx = cam.cx(now);
        let ids: Vec<WindowId> = cam
            .tape
            .iter()
            .map(|t| t.id)
            .filter(|id| self.motions.get(id).is_some_and(|m| m.slide.is_none()))
            .collect();
        for id in ids {
            let Some(m) = self.motions.remove(&id) else {
                continue;
            };
            let from = m.at(&animation, now).offset(cx, 0.0);
            if let Some(t) = self
                .cameras
                .get_mut(&ws)
                .and_then(|c| c.tape.iter_mut().find(|t| t.id == id))
                && !from.approx_eq(&t.rest, EPSILON)
            {
                t.motion = Some(Motion::new(from, t.rest, now));
            }
            // Its frames show it from now on; no reset meanwhile.
            self.camera_shown.insert(id);
        }
    }

    /// `id` is shown by no camera any more: reset at its frame by the next frame.
    fn camera_reset(&mut self, id: WindowId) {
        if self.camera_shown.remove(&id) && !self.resets.contains(&id) {
            self.resets.push(id);
        }
    }

    /// Where the camera shows `id` now, and how it is clipped, if a moving camera
    /// shows it near its display, or `keep` (its frame is to be on screen) wherever
    /// it is on the tape: moved there at once, it would show there before its camera
    /// brings it in.
    pub(super) fn camera_show(
        &self,
        id: WindowId,
        now: Instant,
        keep: bool,
    ) -> Option<(Rect, Clip)> {
        let animation = self.animation?;
        let cam = self.cameras.values().find(|c| c.moving() && c.has(id))?;
        let r = cam.shown(id, &animation, now)?;
        let clips = self.caps.can_clip && cam.clips_edges();
        let r = if cam.shows(r, clips) {
            r
        } else if keep && showable(r) {
            cam.kept(r, clips)
        } else {
            return None;
        };
        let clip = if clips {
            viewport::to(cam.bounds, cam.scale)
        } else {
            Clip::Keep
        };
        Some((r, clip))
    }

    /// The tapes whose cameras move, shown where the cameras have them; those that
    /// came to rest are reset at their frames. A window that leaves the display's
    /// surroundings while its frame is still on screen stays shown off it (clipped
    /// away) until its frame is parked: reset, it would come back on screen there.
    /// One resized on the tape is shown clipped with its stand-in, as on its way.
    pub(super) fn frame_cameras(
        &mut self,
        at: Instant,
        frame: &impl Fn(WindowId) -> Option<meguri_core::Rect>,
        companions: &mut impl Companions,
        updates: &mut Vec<WindowUpdate>,
        advanced: &mut Vec<WindowId>,
    ) {
        let Some(animation) = self.animation else {
            return;
        };
        let can_clip = self.caps.can_clip;
        let mut cams = std::mem::take(&mut self.cameras);
        for cam in cams.values_mut() {
            let clips = can_clip && cam.clips_edges();
            if cam.spring.is_some_and(|s| s.done(at)) {
                cam.spring = None;
            }
            for t in &mut cam.tape {
                if t.motion.is_some_and(|m| m.done(&animation, at)) {
                    t.motion = None;
                }
            }
            if !cam.moving() {
                cam.last_sent = None;
                if cam.tape.iter().any(|t| self.camera_shown.contains(&t.id)) {
                    cam.settled_at = Some(at);
                }
                let cx = cam.cx(at);
                for t in &cam.tape {
                    self.camera_rested(t.id, t.rest.offset(-cx, 0.0), frame(t.id), at);
                }
                continue;
            }
            // Those peeking in at rest go on from where they are shown.
            self.adopt_peeks(cam.tape.iter().map(|t| t.id));
            // Snap to physical pixels so WindowServer does not resample at fractional
            // offsets, and skip frames whose snapped positions match the last frame
            // (a held swipe, or a spring's sub-pixel tail).
            let cx = snap_px(cam.cx(at), cam.scale);
            // (distance, window, where, the size it heads for, when its motion ends)
            let mut seen: Vec<(f64, WindowId, Rect, Rect, Option<Instant>)> = Vec::new();
            for t in &cam.tape {
                if self.held.contains_key(&t.id) || self.motions.contains_key(&t.id) {
                    continue;
                }
                let r = t.at(&animation, at).offset(-cx, 0.0);
                let ends = t.motion.map(|m| m.ends_at(&animation));
                if cam.shows(r, clips) {
                    seen.push((cam.distance(r), t.id, r, t.rest, ends));
                } else if showable(r)
                    && self.camera_shown.contains(&t.id)
                    && self.on_screen(t.id, frame(t.id))
                {
                    // Before those coming in: reset for want of room, it would show.
                    seen.push((-1.0, t.id, cam.kept(r, clips), t.rest, ends));
                } else {
                    self.camera_reset(t.id);
                }
            }
            // The nearest first, while the bridge has room.
            seen.sort_by(|a, b| a.0.total_cmp(&b.0));
            // Same snapped positions and companions as the last frame, with clips
            // already in step: nothing to send.
            let looks: Vec<(WindowId, Rect, Option<Companion>)> = seen
                .iter()
                .map(|&(_, id, r, ..)| (id, r, companions.any_companion(id)))
                .collect();
            let clip_ready = |id: WindowId, c: Option<Companion>| {
                let win_ok = if clips {
                    self.viewport_sent.get(&id) == Some(&cam.bounds)
                } else {
                    !self.viewport_sent.contains_key(&id)
                };
                let comp_ok = match c {
                    Some(c) if clips => {
                        self.companion_clips.get(&id) == Some(&(c.window, cam.bounds))
                    }
                    Some(_) => !self.companion_clips.contains_key(&id),
                    None => true,
                };
                win_ok && comp_ok
            };
            let idle = cam.last_sent.as_ref() == Some(&looks)
                && seen.iter().all(|(_, id, ..)| {
                    self.camera_shown.contains(id) && !self.episodes.contains_key(id)
                })
                && looks.iter().all(|&(id, _, c)| clip_ready(id, c));
            if idle {
                continue;
            }
            cam.last_sent = None;
            let mut all = true;
            let clip = if clips {
                viewport::to(cam.bounds, cam.scale)
            } else {
                Clip::Keep
            };
            let bounds = Viewport {
                rect: cam.bounds,
                scale: cam.scale,
            };
            for (_, id, r, rest, ends) in seen {
                let new = !self.camera_shown.contains(&id);
                // With its stand-in and plate, clipped.
                let need = if self.episodes.contains_key(&id) {
                    4
                } else {
                    2
                };
                if updates.len() + need > MAX_MOVES || (new && !self.room_for(2)) {
                    if !new {
                        self.camera_reset(id);
                    }
                    all = false;
                    continue;
                }
                self.camera_shown.insert(id);
                self.resets.retain(|r| *r != id);
                self.reset_failures.remove(&id);
                let alpha = self.attrs.faded(id, None);
                let own = frame(id);
                let episode = self.episodes.get_mut(&id).map(|e| {
                    e.refresh(self.stand_ins.plate_seen(id));
                    e.viewport = clips.then_some(cam.bounds);
                    *e
                });
                match episode {
                    Some(e) => {
                        let fade = if self.fades {
                            Fade::Over(ends)
                        } else {
                            Fade::No
                        };
                        let size = rest.size;
                        let paints = &mut self.stats.paints;
                        self.stand_ins
                            .settle(id, own.map(|f| f.size), size, fade, at, paints);
                        updates.push(e.window(id, r, alpha, None, None));
                        let sublevel = self.attrs.sublevel(id);
                        self.stand_ins
                            .frame_clipped(id, r, sublevel, &e, at, updates, advanced);
                    }
                    None => {
                        // Clipped to the bounds by an earlier frame: kept so. Without
                        // a display beside it, one clipped before (a display taken
                        // away since) is released.
                        let clip = if !clips {
                            if self.viewport_sent.remove(&id).is_some() {
                                Clip::Release
                            } else {
                                Clip::Keep
                            }
                        } else if self.viewport_sent.get(&id) == Some(&bounds.rect) {
                            Clip::Keep
                        } else {
                            clip
                        };
                        updates.push(WindowUpdate {
                            fit: Fit::Scale,
                            clip,
                            window: id.0,
                            move_to: None,
                            show: show_with(r, alpha),
                            sublevel: None,
                        });
                    }
                }
                // An episode clips it to its own rounded cut: the bounds are owed
                // again once it ends.
                if episode.is_some() {
                    self.viewport_sent.remove(&id);
                } else if clips {
                    self.viewport_sent.insert(id, bounds.rect);
                }
                // Also one ordered out: a window parked off the display comes in
                // with its border.
                if let Some(c) = companions.any_companion(id) {
                    // Shown with it from now on: a settling answered late leaves it so.
                    self.settling.remove(&id);
                    let companion_clip = if !clips {
                        if self.companion_clips.remove(&id).is_some() {
                            Clip::Release
                        } else {
                            Clip::Keep
                        }
                    } else if self.companion_clips.get(&id) == Some(&(c.window, bounds.rect)) {
                        Clip::Keep
                    } else {
                        clip
                    };
                    updates.push(WindowUpdate {
                        fit: Fit::Scale,
                        clip: companion_clip,
                        window: c.window,
                        move_to: None,
                        show: show_with(c.frame(r), None),
                        sublevel: None,
                    });
                    let scaled = own.map(|f| f.size).filter(|_| episode.is_none());
                    companions.fit(id, r.size, scaled);
                    self.companions.insert(id, c.window);
                    if clips {
                        self.companion_clips.insert(id, (c.window, bounds.rect));
                    }
                }
            }
            if all {
                cam.last_sent = Some(looks);
            }
        }
        self.cameras = cams;
    }

    /// The camera of `id` came to rest with it at `rest`: reset at its frame, or, if
    /// its stand-in still covers its resize there, held there until its app drew it.
    fn camera_rested(&mut self, id: WindowId, rest: Rect, own: Option<Rect>, at: Instant) {
        if self.camera_shown.contains(&id)
            && self.episodes.contains_key(&id)
            && self.stand_ins.has(id)
            && showable(rest)
            && self.on_screen(id, own)
        {
            self.camera_shown.remove(&id);
            self.held.insert(id, Held::new(rest, Some(at), false));
            return;
        }
        // Peeking in at rest from where it is parked: shown there by the same frame
        // ([`Placer::sync_peeks`]), which an episode left for its reset would hold off
        // for a frame, the window seen in its corner meanwhile.
        if self.peeking.contains_key(&id) && self.camera_shown.contains(&id) {
            self.episodes.remove(&id);
        }
        self.camera_reset(id);
    }

    /// The bridge forgot what it showed: the cameras rest where the layout has them.
    pub(super) fn drop_cameras(&mut self) {
        for cam in self.cameras.values_mut() {
            cam.spring = None;
            cam.scroll = None;
            cam.landing = None;
            cam.last_sent = None;
            for t in &mut cam.tape {
                t.motion = None;
            }
        }
        self.camera_shown.clear();
    }

    /// The cameras stop moving at once (animations turned off): their windows are
    /// reset at their frames.
    pub(super) fn stop_cameras(&mut self) {
        for cam in self.cameras.values_mut() {
            cam.spring = None;
            cam.scroll = None;
            cam.landing = None;
            cam.last_sent = None;
            for t in &mut cam.tape {
                t.motion = None;
            }
        }
        let shown: Vec<WindowId> = self.camera_shown.iter().copied().collect();
        for id in shown {
            self.camera_reset(id);
        }
    }
}
