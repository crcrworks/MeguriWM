//! Stand-ins: pictures of windows that cover them while their apps resize them
//! (`docs/development/animation.md`).

use super::{Paints, Placer, clip::Episode, schedule::Order, show_at};
use crate::cover::{Edges, Op, Paint, Reply};
use meguri_core::{Rect, Size, WindowId, World};
use meguri_dock::{Clip, Fit, Show, WindowUpdate};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// A stand-in just ordered in shows a few frames later: hiding its window sooner
/// leaves a hole (`docs/development/animation.md`).
pub(super) const COVER_SETTLE: Duration = Duration::from_millis(50);
/// A picture must be of the window as it is, not as a transform shows it
/// ([`Op::Make`]). Also bounds a resize's wait for its stand-in: the stand-in
/// thread was seen to take 500 ms at times, as WindowServer does with other calls then.
pub(super) const PICTURE_PATIENCE: Duration = Duration::from_millis(100);
/// An app that keeps its window looking as before is not told from one slow to draw
/// it ([`Paint`]).
pub(super) const PAINT_PATIENCE: Duration = Duration::from_millis(200);
/// A clipped stand-in is taken as seen this many display frames after the frame that
/// brought it was answered: one never on screen before shows about 14 ms (2 frames at
/// 144 Hz) after (`docs/development/animation.md`). A shrinking window on its way is
/// resized only then, as its app could otherwise leave a hole around it.
///
/// Pooled CA plates (`cover.rs`) showed within 1 display frame (`0.026 ms` median,
/// 5/5 reps) in the §5 #4 probe (`docs/design/gpu-decorations.md`), while CPU fallback
/// plates can still take 2 frames; keep `SEEN_FRAMES = 2` until end-to-end latency
/// tuning on real windows confirms 1 frame is safe on both paths.
pub(super) const SEEN_FRAMES: u32 = 2;
/// How long a clipped stand-in fades out over its window once that is drawn, at most
/// what is left of the motion ([`MIN_CROSSFADE`] at least).
pub(super) const CROSSFADE: Duration = Duration::from_millis(100);
pub(super) const MIN_CROSSFADE: Duration = Duration::from_millis(14);
/// How long a growing window's resize waits for its background plate to be seen,
/// from when it was asked for (or a drag paused): past that, the window is resized
/// stretched where it is smaller (`docs/design/non-stretch-resize.md`), which can show
/// its new content by the old factor for a frame.
pub(super) const PLATE_PATIENCE: Duration = Duration::from_millis(100);

/// A background plate: one colour, scaled under a clipped window to where it is shown
/// (`docs/design/non-stretch-resize.md`), so that what the window does not reach yet
/// is no hole, and the window need not be stretched there.
#[derive(Clone, Copy, Debug)]
pub(super) struct Plate {
    stand: PlateStand,
    asked: Instant,
    /// Display frames since it came under its window.
    frames: u32,
    shown: Option<Rect>,
    sublevel: i32,
    hold: Hold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PlateStand {
    Asked(u64),
    Made(u32),
    Coming(u32, u64),
    Over(u32),
}

/// Whether a plate holds its window's resize back: its window is stretched until the
/// plate is seen, and a stretched window must not be resized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hold {
    Free,
    /// Until seen ([`SEEN_FRAMES`]), at most [`PLATE_PATIENCE`].
    Holds,
    /// Seen: the next frame shows the window unstretched.
    Unfill,
    /// That frame, until answered.
    Unfilled(u64),
}

impl PlateStand {
    fn plate(self) -> Option<u32> {
        match self {
            PlateStand::Asked(_) => None,
            PlateStand::Made(w) | PlateStand::Coming(w, _) | PlateStand::Over(w) => Some(w),
        }
    }
}

impl Plate {
    fn seen(&self) -> bool {
        matches!(self.stand, PlateStand::Over(_)) && self.frames >= SEEN_FRAMES
    }

    fn blocks(&self) -> bool {
        self.hold != Hold::Free
    }

    fn blocks_at(&self, at: Instant) -> bool {
        self.blocks() && at < self.asked + PLATE_PATIENCE
    }

    /// A frame shows it at `rect` under its window, unless it is there already.
    fn follow(
        &mut self,
        id: WindowId,
        rect: Rect,
        sublevel: i32,
        e: &Episode,
    ) -> Option<WindowUpdate> {
        let w = self.stand.plate()?;
        let relayered = self.sublevel != sublevel;
        if self.shown == Some(rect) && !relayered {
            return None;
        }
        self.shown = Some(rect);
        self.sublevel = sublevel;
        let first = matches!(self.stand, PlateStand::Made(_));
        let show = if relayered || first {
            Show::Below {
                x: rect.origin.x,
                y: rect.origin.y,
                width: rect.size.width.max(1.0),
                height: rect.size.height.max(1.0),
                window: id.0,
            }
        } else {
            show_at(rect)
        };
        let sublevel = (relayered || (first && sublevel != 0)).then_some(sublevel);
        Some(e.plate(w, rect, show, sublevel))
    }

    fn advances(&self) -> bool {
        matches!(self.stand, PlateStand::Made(_)) || self.hold == Hold::Unfill
    }
}

/// For a clipped stand-in: how it goes once its window is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fade {
    /// At once, in the frame that resets the window (animations off).
    No,
    /// Out over a motion ending at that time (if it still runs), or over [`CROSSFADE`].
    Over(Option<Instant>),
}

#[derive(Clone, Copy, Debug)]
pub(super) struct StandIn {
    pub(super) stand: Stand,
    asked: Instant,
    /// Whether the held windows wait for its picture: its window was shown as it is.
    pub(super) waits: bool,
    /// Whether its picture tells whether its window is drawn: it is of the window as
    /// it was ([`crate::cover::Reply::Made`]).
    checks: bool,
    shown: Option<Rect>,
    /// The sublevel it has: its window's when it was asked for, then the one its
    /// window was given since, once a frame brought it right above the window again.
    sublevel: i32,
    look: Look,
    /// Shown clipped with its window ([`Episode`]); never hides it.
    clipped: bool,
    /// Clipped, its window's resize waits for it to be seen ([`SEEN_FRAMES`]).
    sees_first: bool,
    /// Display frames since it came over its window.
    frames: u32,
}

impl StandIn {
    fn new(stand: Stand, asked: Instant, waits: bool, sublevel: i32) -> Self {
        Self {
            stand,
            asked,
            waits,
            checks: false,
            shown: None,
            sublevel,
            look: Look::Unchecked,
            clipped: false,
            sees_first: false,
            frames: 0,
        }
    }

    /// Whether its window's resize waits for it, by how far it got: a clipped one
    /// until it is pictured, or seen for [`SEEN_FRAMES`].
    fn blocks(&self) -> bool {
        if !self.clipped {
            return !matches!(self.stand, Stand::Hidden(_));
        }
        match self.stand {
            Stand::Asked(_) => true,
            Stand::Pictured(_) | Stand::Made(_) | Stand::Coming(..) => self.sees_first,
            Stand::Over(..) => self.sees_first && self.frames < SEEN_FRAMES,
            _ => false,
        }
    }

    /// Whether it still blocks at `at`: a clipped one seen too late lets the resize go
    /// [`PICTURE_PATIENCE`] after it was asked for.
    fn blocks_at(&self, at: Instant) -> bool {
        self.blocks()
            && !(self.clipped
                && !matches!(self.stand, Stand::Asked(_))
                && at >= self.asked + PICTURE_PATIENCE)
    }

    /// Clipped, a frame shows it at `rect` with its window, unless it is there already
    /// (a fading one changes every frame).
    fn follow_clipped(
        &mut self,
        id: WindowId,
        rect: Rect,
        sublevel: i32,
        e: &Episode,
        at: Instant,
    ) -> Option<WindowUpdate> {
        let w = self.stand.stand_in()?;
        let relayered = self.sublevel != sublevel;
        let alpha = self.stand.alpha(at);
        if self.shown == Some(rect) && !relayered && alpha.is_none() {
            return None;
        }
        self.shown = Some(rect);
        self.sublevel = sublevel;
        let first = matches!(self.stand, Stand::Made(_));
        let (x, y) = (rect.origin.x, rect.origin.y);
        let (width, height) = (rect.size.width.max(1.0), rect.size.height.max(1.0));
        // An order above carries no alpha: a fading one keeps the last for that frame.
        let show = if relayered || first {
            Show::Above {
                x,
                y,
                width,
                height,
                window: id.0,
            }
        } else if let Some(alpha) = alpha {
            Show::Faded {
                x,
                y,
                width,
                height,
                alpha,
            }
        } else {
            show_at(rect)
        };
        let sublevel = (relayered || (first && sublevel != 0)).then_some(sublevel);
        Some(e.stand_in(w, rect, show, sublevel))
    }

    /// Clipped: whether it is done with, its window `seen` at a frame of that size,
    /// which is to reach `target`. It is checked from the first frame its window has
    /// that size, wherever it is shown (a picture is of the whole window, at its own
    /// size), and once drawn, fades out or goes at once.
    #[allow(clippy::too_many_arguments)]
    fn settle(
        &mut self,
        id: WindowId,
        seen: Option<Size>,
        target: Size,
        fade: Fade,
        at: Instant,
        ops: &mut Vec<Op>,
        asks: &mut u64,
        stats: &mut Paints,
    ) -> bool {
        let stand_in = match self.stand {
            Stand::Fading {
                start, duration, ..
            } => return at >= start + duration,
            Stand::Made(w) | Stand::Coming(w, _) | Stand::Over(w, _) => w,
            _ => return false,
        };
        let Some(size) = seen.filter(|s| !super::clip::resizes(*s, target)) else {
            return false;
        };
        let drawn = !self.checks || {
            let (since, blank) = match self.look {
                Look::Drawn { since } => {
                    stats.waited = stats.waited.max(at.saturating_duration_since(since));
                    (since, None)
                }
                Look::Unchecked => (at, Some(false)),
                Look::Checking { since, blank, .. } | Look::Undrawn { since, blank } => {
                    (since, Some(blank))
                }
            };
            match blank {
                None => true,
                Some(_) if at >= since + PAINT_PATIENCE => {
                    stats.unpainted += 1;
                    stats.waited = stats.waited.max(at.saturating_duration_since(since));
                    true
                }
                Some(blank) => {
                    if !matches!(self.look, Look::Checking { .. }) {
                        *asks += 1;
                        ops.push(Op::Check {
                            id,
                            stand_in,
                            size: (size.width, size.height),
                            ask: *asks,
                        });
                        self.look = Look::Checking {
                            ask: *asks,
                            since,
                            blank,
                        };
                    }
                    false
                }
            }
        };
        if !drawn {
            return false;
        }
        match (fade, self.stand) {
            // Never on screen, it need not fade.
            (Fade::No, _) | (_, Stand::Made(_)) => true,
            (Fade::Over(ends), _) => {
                let duration = match ends {
                    Some(end) if end > at => CROSSFADE
                        .min(end.saturating_duration_since(at))
                        .max(MIN_CROSSFADE),
                    _ => CROSSFADE,
                };
                self.stand = Stand::Fading {
                    stand_in,
                    start: at,
                    duration,
                };
                false
            }
        }
    }

    fn hides(&self, waits: bool, at: Instant) -> bool {
        if self.clipped {
            return false;
        }
        match self.stand {
            Stand::Over(_, since) => waits && at >= since + COVER_SETTLE,
            stand => stand.hides(),
        }
    }

    /// A window given another `sublevel` meanwhile (another layer: floated, tiled,
    /// moved to or from a special workspace) has it brought right above it again at
    /// that one, which would otherwise order it among the windows of its old layer.
    fn follow(&mut self, id: WindowId, rect: Rect, sublevel: i32) -> Option<WindowUpdate> {
        let w = self.stand.stand_in()?;
        let relayered = self.sublevel != sublevel;
        if self.shown == Some(rect) && !relayered {
            return None;
        }
        self.shown = Some(rect);
        self.sublevel = sublevel;
        let first = matches!(self.stand, Stand::Made(_));
        let show = if relayered || first {
            Show::Above {
                x: rect.origin.x,
                y: rect.origin.y,
                width: rect.size.width.max(1.0),
                height: rect.size.height.max(1.0),
                window: id.0,
            }
        } else {
            show_at(rect)
        };
        Some(WindowUpdate {
            fit: Fit::Scale,
            clip: Clip::Keep,
            window: w,
            move_to: None,
            show,
            sublevel: (relayered || (first && sublevel != 0)).then_some(sublevel),
        })
    }

    fn advances(&self, hide: bool) -> bool {
        matches!(self.stand, Stand::Made(_)) || hide && !self.clipped && !self.stand.hides()
    }

    fn pictures(&self, at: Instant) -> bool {
        self.waits && matches!(self.stand, Stand::Asked(_)) && at < self.asked + PICTURE_PATIENCE
    }

    /// Hidden under a picture that can tell, and not found drawn.
    fn unpainted(&self) -> bool {
        self.checks
            && matches!(self.stand, Stand::Hidden(_))
            && !matches!(self.look, Look::Drawn { .. })
    }

    /// Checked again only once `seen` at its own frame of that size under it, so
    /// that a picture of it is of all of it.
    fn drawn(
        &mut self,
        id: WindowId,
        seen: Option<Size>,
        at: Instant,
        ops: &mut Vec<Op>,
        asks: &mut u64,
        stats: &mut Paints,
    ) -> bool {
        let Stand::Hidden(stand_in) = self.stand else {
            return true;
        };
        if !self.checks {
            return true;
        }
        let Some(size) = seen else {
            return false;
        };
        let (since, blank) = match self.look {
            Look::Drawn { since } => {
                stats.waited = stats.waited.max(at.saturating_duration_since(since));
                return true;
            }
            Look::Unchecked => (at, false),
            Look::Checking { since, blank, .. } | Look::Undrawn { since, blank } => (since, blank),
        };
        if at >= since + PAINT_PATIENCE {
            stats.unpainted += 1;
            stats.waited = stats.waited.max(at.saturating_duration_since(since));
            return true;
        }
        if !matches!(self.look, Look::Checking { .. }) {
            *asks += 1;
            ops.push(Op::Check {
                id,
                stand_in,
                size: (size.width, size.height),
                ask: *asks,
            });
            self.look = Look::Checking {
                ask: *asks,
                since,
                blank,
            };
        }
        false
    }
}

impl Plate {
    fn new(stand: PlateStand, asked: Instant, sublevel: i32, holds: bool) -> Self {
        Self {
            stand,
            asked,
            frames: 0,
            shown: None,
            sublevel,
            hold: if holds { Hold::Holds } else { Hold::Free },
        }
    }
}

/// How far a window under its stand-in, there, is from being drawn. `since` is when it
/// was first checked, once a frame showed it there at its own frame; `blank`, whether
/// a check found it empty since.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    Unchecked,
    Checking {
        ask: u64,
        since: Instant,
        blank: bool,
    },
    Undrawn {
        since: Instant,
        blank: bool,
    },
    Drawn {
        since: Instant,
    },
}

/// The frames bring it over its window, show it with the window, and take it away,
/// each in the transaction that shows the window: only there do two processes'
/// windows change together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stand {
    Asked(u64),
    /// Clipped: its window was pictured, and may be resized ([`Reply::Pictured`]).
    Pictured(u64),
    Made(u32),
    Coming(u32, u64),
    /// Over the window since the frame that brought it was answered.
    Over(u32, Instant),
    Hiding(u32, u64),
    /// The window is shown at a point under it: its resize may go to the app.
    Hidden(u32),
    /// Clipped: its window is drawn, and it goes from alpha 1 to 0 over `duration`.
    Fading {
        stand_in: u32,
        start: Instant,
        duration: Duration,
    },
}

impl Stand {
    fn stand_in(self) -> Option<u32> {
        match self {
            Stand::Asked(_) | Stand::Pictured(_) => None,
            Stand::Made(w)
            | Stand::Coming(w, _)
            | Stand::Over(w, _)
            | Stand::Hiding(w, _)
            | Stand::Hidden(w)
            | Stand::Fading { stand_in: w, .. } => Some(w),
        }
    }

    /// Fading, its alpha at `at`: down from 1, linearly.
    fn alpha(self, at: Instant) -> Option<f32> {
        let Stand::Fading {
            start, duration, ..
        } = self
        else {
            return None;
        };
        let k = if duration.is_zero() {
            1.0
        } else {
            at.saturating_duration_since(start).as_secs_f64() / duration.as_secs_f64()
        };
        Some((1.0 - k).clamp(0.0, 1.0) as f32)
    }

    /// The stand-in a frame brought on screen.
    fn on_screen(self) -> Option<u32> {
        match self {
            Stand::Asked(_) | Stand::Pictured(_) | Stand::Made(_) => None,
            stand => stand.stand_in(),
        }
    }

    pub(super) fn hides(self) -> bool {
        matches!(self, Stand::Hiding(..) | Stand::Hidden(_))
    }
}

/// A stand-in taken away: the next frame orders it out along with whatever shows
/// its window again, and once that is answered, it is destroyed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leave {
    Next,
    Answer(u64),
}

/// Every stand-in, from its ask to the stand-in thread until its drop, and the
/// resizes that wait for one to hide its window.
#[derive(Debug, Default)]
pub(super) struct StandIns {
    /// The core has a stand-in thread, which takes [`Placer::take_cover_ops`].
    on: bool,
    windows: HashMap<WindowId, StandIn>,
    /// The background plates of clipped windows that grow, kept until their episodes
    /// end (their stand-ins may go before).
    plates: HashMap<WindowId, Plate>,
    waiting: HashMap<WindowId, Order>,
    /// Resizes no longer waiting, which go out once still the targets.
    unblocked: Vec<Order>,
    leaving: Vec<(u32, Leave)>,
    ops: Vec<Op>,
    /// Stand-ins and checks asked of the thread so far: an answer to an older ask is
    /// not the one a window waits for.
    asks: u64,
}

impl StandIns {
    /// Whether the core has a stand-in thread.
    pub(super) fn enabled(&self) -> bool {
        self.on
    }

    /// Whether `id` has a stand-in, asked for or made.
    pub(super) fn has(&self, id: WindowId) -> bool {
        self.windows.contains_key(&id)
    }

    /// Whether any window has a stand-in (not counting those leaving).
    pub(super) fn any(&self) -> bool {
        !self.windows.is_empty()
    }

    /// The resize `order` waits for the stand-in of its window to hide it.
    pub(super) fn wait(&mut self, order: Order) {
        self.waiting.insert(order.id, order);
    }

    /// A resize of `id` waits no longer: another target replaces it. Returns it.
    pub(super) fn forget_wait(&mut self, id: WindowId) -> Option<Order> {
        self.waiting.remove(&id)
    }

    /// The resize `order` goes with the next resizes no longer waiting.
    pub(super) fn go(&mut self, order: Order) {
        self.unblocked.push(order);
    }

    /// The resizes no longer waiting since the last call.
    pub(super) fn take_unblocked(&mut self) -> Vec<Order> {
        std::mem::take(&mut self.unblocked)
    }

    #[cfg(test)]
    pub(super) fn stand(&self, id: WindowId) -> Option<Stand> {
        self.windows.get(&id).map(|c| c.stand)
    }

    #[cfg(test)]
    pub(super) fn waits_for_picture(&self, id: WindowId) -> Option<bool> {
        self.windows.get(&id).map(|c| c.waits)
    }

    #[cfg(test)]
    pub(super) fn is_waiting(&self, id: WindowId) -> bool {
        self.waiting.contains_key(&id)
    }

    #[cfg(test)]
    pub(super) fn waiting(&self) -> usize {
        self.waiting.len()
    }

    #[cfg(test)]
    pub(super) fn has_unblocked(&self) -> bool {
        !self.unblocked.is_empty()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.windows.is_empty() && self.plates.is_empty() && self.leaving.is_empty()
    }

    /// The stand-ins and plates the bridge shows, or will.
    pub(super) fn count(&self) -> usize {
        self.windows.len() + self.plates.len() + self.leaving.len()
    }

    /// The plate of `id`, if it has one: whether it is seen.
    pub(super) fn plate_seen(&self, id: WindowId) -> Option<bool> {
        self.plates.get(&id).map(Plate::seen)
    }

    /// Whether the next frame is to show `id` unstretched, its plate seen.
    pub(super) fn unfills(&self, id: WindowId) -> bool {
        self.plates.get(&id).is_some_and(|p| p.hold == Hold::Unfill)
    }

    #[cfg(test)]
    pub(super) fn plate(&self, id: WindowId) -> Option<PlateStand> {
        self.plates.get(&id).map(|p| p.stand)
    }

    pub(super) fn leaving(&self) -> bool {
        !self.leaving.is_empty()
    }

    pub(super) fn hides(&self, id: WindowId, at: Instant) -> bool {
        self.windows
            .get(&id)
            .is_some_and(|c| c.hides(self.waiting.contains_key(&id), at))
    }

    /// Whether `id` is hidden under its stand-in, or about to be.
    pub(super) fn hidden(&self, id: WindowId) -> bool {
        self.windows.get(&id).is_some_and(|c| c.stand.hides())
    }

    /// Whether held windows wait for a picture still being taken.
    pub(super) fn picturing(&self, at: Instant) -> bool {
        self.windows.values().any(|c| c.pictures(at))
    }

    pub(super) fn on_screen(&self, id: WindowId) -> Option<u32> {
        self.windows.get(&id).and_then(|c| c.stand.on_screen())
    }

    /// A resize of `id` about to wait for its plate (not seen, or its window not yet
    /// shown unstretched) waits up to [`PLATE_PATIENCE`] from `now`: a drag pauses long
    /// after the plate was asked for, and a plate late by then is one WindowServer is
    /// slow with, not one that never comes.
    pub(super) fn plate_patience_from(&mut self, id: WindowId, now: Instant) {
        if let Some(p) = self.plates.get_mut(&id).filter(|p| p.blocks()) {
            p.asked = now;
        }
    }

    /// Whether a resize of `id` waits for its stand-in to hide it, or for its plate.
    pub(super) fn blocks(&self, id: WindowId, at: Instant) -> bool {
        self.windows.get(&id).is_some_and(|c| c.blocks_at(at))
            || self.plates.get(&id).is_some_and(|p| p.blocks_at(at))
    }

    /// Its window heads for another target: its resize waits for the stand-in to be
    /// seen if `sees_first` ([`Episode::sees_first`]), and what a check finds no
    /// longer counts.
    pub(super) fn retarget_clipped(&mut self, id: WindowId, sees_first: bool) {
        if let Some(c) = self.windows.get_mut(&id).filter(|c| c.clipped) {
            c.sees_first = sees_first;
            c.look = Look::Unchecked;
        }
        self.unblock(id);
    }

    /// A resize of `id` waiting for its clipped stand-in or its plate goes once
    /// neither blocks it (a scaled stand-in lets it go when it hides its window).
    fn unblock(&mut self, id: WindowId) {
        let stand_in = self
            .windows
            .get(&id)
            .is_some_and(|c| !c.clipped || c.blocks());
        let plate = self.plates.get(&id).is_some_and(Plate::blocks);
        if !stand_in
            && !plate
            && let Some(order) = self.waiting.remove(&id)
        {
            self.unblocked.push(order);
        }
    }

    /// The resizes no longer held back at `at`.
    fn release(&mut self, at: Instant) {
        let (windows, plates) = (&self.windows, &self.plates);
        let free = |id: &WindowId| {
            !(windows
                .get(id)
                .is_some_and(|c| c.clipped && c.blocks_at(at))
                || plates.get(id).is_some_and(|p| p.blocks_at(at)))
                && windows.get(id).is_none_or(|c| c.clipped)
        };
        let ids: Vec<WindowId> = self.waiting.keys().copied().filter(free).collect();
        for id in ids {
            self.unblocked.extend(self.waiting.remove(&id));
        }
    }

    /// A display frame: clipped stand-ins over their windows count it, and the
    /// resizes they held back go once they are seen, or late. One pictured and not
    /// made, or not even pictured, in time goes: its window is resized without it.
    pub(super) fn tick(&mut self, at: Instant) {
        let mut late = Vec::new();
        for (id, c) in &mut self.windows {
            if !c.clipped {
                continue;
            }
            match c.stand {
                Stand::Over(..) => c.frames = c.frames.saturating_add(1),
                Stand::Asked(_) if at >= c.asked + PICTURE_PATIENCE => late.push(*id),
                Stand::Pictured(_) if at >= c.asked + PAINT_PATIENCE => late.push(*id),
                _ => {}
            }
        }
        for p in self.plates.values_mut() {
            if matches!(p.stand, PlateStand::Over(_)) {
                p.frames = p.frames.saturating_add(1);
            }
            if p.seen() && p.hold == Hold::Holds {
                p.hold = Hold::Unfill;
            }
        }
        for id in late {
            self.uncover(id);
        }
        self.release(at);
    }

    /// Clipped: whether the stand-in of `id` still covers it, its window `seen` at a
    /// frame of that size on its way to `target` ([`StandIn::settle`]). One done
    /// with goes with this frame.
    pub(super) fn settle(
        &mut self,
        id: WindowId,
        seen: Option<Size>,
        target: Size,
        fade: Fade,
        at: Instant,
        stats: &mut Paints,
    ) -> bool {
        let Some(c) = self.windows.get_mut(&id).filter(|c| c.clipped) else {
            return false;
        };
        if c.settle(
            id,
            seen,
            target,
            fade,
            at,
            &mut self.ops,
            &mut self.asks,
            stats,
        ) {
            self.uncover(id);
            return false;
        }
        true
    }

    /// Clipped: whether the stand-in of `id` is on screen and not found drawn.
    pub(super) fn unpainted_clipped(&self, id: WindowId) -> bool {
        self.windows.get(&id).is_some_and(|c| {
            c.clipped
                && c.checks
                && matches!(c.stand, Stand::Coming(..) | Stand::Over(..))
                && !matches!(c.look, Look::Drawn { .. })
        })
    }

    /// Clipped: brings the stand-in of `id` to `rect`, once a frame put it on screen.
    pub(super) fn follow_clipped(
        &mut self,
        id: WindowId,
        rect: Rect,
        sublevel: i32,
        e: &Episode,
        at: Instant,
    ) -> Option<WindowUpdate> {
        self.windows
            .get_mut(&id)
            .filter(|c| c.clipped && c.stand.on_screen().is_some())
            .and_then(|c| c.follow_clipped(id, rect, sublevel, e, at))
    }

    /// Clipped: brings the stand-in of `id` to `rect` in a frame, as
    /// [`StandIns::frame`] does.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn frame_clipped(
        &mut self,
        id: WindowId,
        rect: Rect,
        sublevel: i32,
        e: &Episode,
        at: Instant,
        updates: &mut Vec<WindowUpdate>,
        advanced: &mut Vec<WindowId>,
    ) {
        let mut advances = false;
        if let Some(c) = self.windows.get_mut(&id).filter(|c| c.clipped) {
            updates.extend(c.follow_clipped(id, rect, sublevel, e, at));
            advances |= c.advances(false);
        }
        if let Some(p) = self.plates.get_mut(&id) {
            updates.extend(p.follow(id, rect, sublevel, e));
            advances |= p.advances();
        }
        if advances {
            advanced.push(id);
        }
    }

    /// Only the plate of `id` to `rect` in a frame, under a window no frame shows
    /// ([`Placer::frame_early_plates`]); `advanced` takes it for
    /// [`StandIns::advance_plates`].
    pub(super) fn frame_plate(
        &mut self,
        id: WindowId,
        rect: Rect,
        sublevel: i32,
        e: &Episode,
        updates: &mut Vec<WindowUpdate>,
        advanced: &mut Vec<WindowId>,
    ) {
        if let Some(p) = self.plates.get_mut(&id) {
            updates.extend(p.follow(id, rect, sublevel, e));
            if p.advances() {
                advanced.push(id);
            }
        }
    }

    /// The plate of `id` is seen while no frame showed the window stretched: the
    /// first frame to show the window shows it unstretched, so its resize waits for
    /// no frame of its own.
    pub(super) fn unhold_seen(&mut self, id: WindowId) {
        if let Some(p) = self
            .plates
            .get_mut(&id)
            .filter(|p| p.seen() && matches!(p.hold, Hold::Holds | Hold::Unfill))
        {
            p.hold = Hold::Free;
        }
    }

    /// The plate of `id` to `rect`, once a frame put it on screen.
    pub(super) fn follow_plate(
        &mut self,
        id: WindowId,
        rect: Rect,
        sublevel: i32,
        e: &Episode,
    ) -> Option<WindowUpdate> {
        self.plates
            .get_mut(&id)
            .filter(|p| matches!(p.stand, PlateStand::Coming(..) | PlateStand::Over(_)))
            .and_then(|p| p.follow(id, rect, sublevel, e))
    }

    /// Its window moved on: what a check finds no longer counts.
    pub(super) fn unchecked(&mut self, id: WindowId) {
        if let Some(c) = self.windows.get_mut(&id) {
            c.look = Look::Unchecked;
        }
    }

    /// Brings the stand-in of `id` along to `rect`, once a frame put it on screen.
    pub(super) fn follow(
        &mut self,
        id: WindowId,
        rect: Rect,
        sublevel: i32,
    ) -> Option<WindowUpdate> {
        self.windows
            .get_mut(&id)
            .filter(|c| c.stand.on_screen().is_some())
            .and_then(|c| c.follow(id, rect, sublevel))
    }

    /// Brings the stand-in of `id` to `rect` in a frame, and notes whether the frame
    /// takes it a step further ([`StandIns::advance`]).
    pub(super) fn frame(
        &mut self,
        id: WindowId,
        rect: Rect,
        sublevel: i32,
        hide: bool,
        updates: &mut Vec<WindowUpdate>,
        advanced: &mut Vec<WindowId>,
    ) {
        if let Some(c) = self.windows.get_mut(&id) {
            updates.extend(c.follow(id, rect, sublevel));
            if c.advances(hide) {
                advanced.push(id);
            }
        }
    }

    /// Whether `id`, `seen` there at its own frame of that size, may be shown as it
    /// is: it has no stand-in, or one that does not tell, or its app drew it.
    pub(super) fn drawn(
        &mut self,
        id: WindowId,
        seen: Option<Size>,
        at: Instant,
        stats: &mut Paints,
    ) -> bool {
        match self.windows.get_mut(&id) {
            Some(c) => c.drawn(id, seen, at, &mut self.ops, &mut self.asks, stats),
            None => true,
        }
    }

    pub(super) fn unpainted(&self, id: WindowId) -> bool {
        self.windows.get(&id).is_some_and(StandIn::unpainted)
    }

    pub(super) fn ask(
        &mut self,
        world: &World,
        id: WindowId,
        waits: bool,
        sublevel: i32,
        now: Instant,
    ) {
        self.ask_for(
            world,
            id,
            StandIn::new(Stand::Asked(0), now, waits, sublevel),
            false,
            None,
        );
    }

    /// A stand-in shown clipped with its window; `sees_first`, the window's resize
    /// waits for it to be seen. `read_radius`: no border gives the window's radius.
    /// With `plate`, the window's plate too, coloured along those edges, in the same
    /// burst ([`StandIns::ask_plate`]).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn ask_clipped(
        &mut self,
        world: &World,
        id: WindowId,
        sublevel: i32,
        sees_first: bool,
        read_radius: bool,
        plate: Option<(Edges, bool)>,
        now: Instant,
    ) {
        let c = StandIn {
            clipped: true,
            sees_first,
            ..StandIn::new(Stand::Asked(0), now, false, sublevel)
        };
        // One the window has already (a drag's) stays.
        let plate = plate.filter(|_| !self.plates.contains_key(&id));
        if self.ask_for(world, id, c, read_radius, plate.map(|(edges, _)| edges))
            && let Some((_, holds)) = plate
        {
            self.plates.insert(
                id,
                Plate::new(PlateStand::Asked(self.asks), now, sublevel, holds),
            );
        }
    }

    /// Only a plate for `id` (none yet), of the colour its last one had: `holds`, its
    /// window's resize waits for it to be seen.
    pub(super) fn ask_plate(
        &mut self,
        world: &World,
        id: WindowId,
        sublevel: i32,
        holds: bool,
        now: Instant,
    ) {
        let Some(w) = world.window(id) else {
            return;
        };
        if !self.on || self.plates.contains_key(&id) {
            return;
        }
        self.asks += 1;
        self.plates.insert(
            id,
            Plate::new(PlateStand::Asked(self.asks), now, sublevel, holds),
        );
        self.ops.push(Op::Plate {
            id,
            ask: self.asks,
            origin: (w.frame.origin.x, w.frame.origin.y),
            scale: crate::border::scale_at(world, w.frame),
            level: w.level,
        });
    }

    /// Whether it was asked for.
    fn ask_for(
        &mut self,
        world: &World,
        id: WindowId,
        mut c: StandIn,
        read_radius: bool,
        plate: Option<Edges>,
    ) -> bool {
        let Some(w) = world.window(id) else {
            return false;
        };
        if !self.on || self.windows.contains_key(&id) {
            return false;
        }
        let frame = w.frame;
        self.asks += 1;
        c.stand = Stand::Asked(self.asks);
        self.windows.insert(id, c);
        self.ops.push(Op::Make {
            id,
            ask: self.asks,
            origin: (frame.origin.x, frame.origin.y),
            size: (frame.size.width, frame.size.height),
            scale: crate::border::scale_at(world, frame),
            level: w.level,
            read_radius,
            plate,
        });
        true
    }

    /// The window is no longer to be covered: its stand-in goes (with the next
    /// frame, which shows the window again, if it was sent over it), and a resize
    /// waiting for it goes out.
    pub(super) fn uncover(&mut self, id: WindowId) {
        let c = self.windows.remove(&id);
        // A plate still to be seen holds it back on its own.
        if !self.plates.get(&id).is_some_and(Plate::blocks)
            && let Some(order) = self.waiting.remove(&id)
        {
            self.unblocked.push(order);
        }
        let Some(c) = c else {
            return;
        };
        match c.stand {
            Stand::Asked(_) | Stand::Pictured(_) => {}
            Stand::Made(w) => self.ops.push(Op::Drop {
                stand_in: w,
                order_out: false,
            }),
            Stand::Coming(w, _)
            | Stand::Over(w, _)
            | Stand::Hiding(w, _)
            | Stand::Hidden(w)
            | Stand::Fading { stand_in: w, .. } => {
                self.leaving.push((w, Leave::Next));
            }
        }
    }

    /// The plate of `id` goes (with the next frame, if one brought it on screen), and
    /// a resize waiting for it goes out unless its stand-in still holds it back.
    pub(super) fn unplate(&mut self, id: WindowId) {
        let Some(p) = self.plates.remove(&id) else {
            return;
        };
        match p.stand {
            PlateStand::Asked(_) => {}
            PlateStand::Made(w) => self.ops.push(Op::Drop {
                stand_in: w,
                order_out: false,
            }),
            PlateStand::Coming(w, _) | PlateStand::Over(w) => {
                self.leaving.push((w, Leave::Next));
            }
        }
        self.unblock(id);
    }

    /// Takes away every stand-in and plate whose window `keeps` no longer.
    pub(super) fn retain(&mut self, keeps: impl Fn(WindowId) -> bool) {
        while let Some(&id) = self.windows.keys().find(|id| !keeps(**id)) {
            self.uncover(id);
        }
        while let Some(&id) = self.plates.keys().find(|id| !keeps(**id)) {
            self.unplate(id);
        }
    }

    /// Every stand-in goes from here: no frame takes them away (animations stop, or
    /// the bridge is gone).
    pub(super) fn drop_all(&mut self) {
        for (_, c) in self.windows.drain() {
            if let Some(w) = c.stand.stand_in() {
                self.ops.push(Op::Drop {
                    stand_in: w,
                    order_out: !matches!(c.stand, Stand::Made(_)),
                });
            }
        }
        for (_, p) in self.plates.drain() {
            if let Some(w) = p.stand.plate() {
                self.ops.push(Op::Drop {
                    stand_in: w,
                    order_out: !matches!(p.stand, PlateStand::Made(_)),
                });
            }
        }
        for (w, _) in self.leaving.drain(..) {
            self.ops.push(Op::Drop {
                stand_in: w,
                order_out: true,
            });
        }
        self.unblocked
            .extend(self.waiting.drain().map(|(_, order)| order));
    }

    /// A resize waiting for a stand-in still not made goes out without it.
    pub(super) fn give_up_waiting(&mut self, at: Instant) {
        while let Some(&id) = self.waiting.keys().find(|id| {
            self.windows.get(id).is_some_and(|c| {
                matches!(c.stand, Stand::Asked(_)) && at >= c.asked + PICTURE_PATIENCE
            })
        }) {
            self.uncover(id);
        }
    }

    /// Orders out, in a frame, the stand-ins taken away since the last one.
    pub(super) fn leave(&self, updates: &mut Vec<WindowUpdate>) {
        for &(w, leave) in &self.leaving {
            if leave == Leave::Next {
                updates.push(WindowUpdate {
                    fit: Fit::Scale,
                    clip: Clip::Keep,
                    window: w,
                    move_to: None,
                    show: Show::Away,
                    sublevel: None,
                });
            }
        }
    }

    /// The frame `batch` went out with the stand-ins of `advanced` and the ones
    /// leaving.
    pub(super) fn advance(&mut self, advanced: &[WindowId], batch: u64) {
        for id in advanced {
            if let Some(c) = self.windows.get_mut(id) {
                c.stand = match c.stand {
                    Stand::Made(w) => Stand::Coming(w, batch),
                    Stand::Over(w, _) if !c.clipped => Stand::Hiding(w, batch),
                    stand => stand,
                };
            }
            self.advance_plate(*id, batch);
        }
        for (_, leave) in &mut self.leaving {
            if *leave == Leave::Next {
                *leave = Leave::Answer(batch);
            }
        }
    }

    /// The frame `batch` went out with the plates of `plates` alone, their stand-ins
    /// not shown.
    pub(super) fn advance_plates(&mut self, plates: &[WindowId], batch: u64) {
        for id in plates {
            self.advance_plate(*id, batch);
        }
    }

    fn advance_plate(&mut self, id: WindowId, batch: u64) {
        if let Some(p) = self.plates.get_mut(&id) {
            if let PlateStand::Made(w) = p.stand {
                p.stand = PlateStand::Coming(w, batch);
            }
            if p.hold == Hold::Unfill {
                p.hold = Hold::Unfilled(batch);
            }
        }
    }

    pub(super) fn owner(&self, stand_in: u32) -> Option<WindowId> {
        self.windows
            .iter()
            .find(|(_, c)| c.stand.stand_in() == Some(stand_in))
            .map(|(&id, _)| id)
    }

    pub(super) fn plate_owner(&self, plate: u32) -> Option<WindowId> {
        self.plates
            .iter()
            .find(|(_, p)| p.stand.plate() == Some(plate))
            .map(|(&id, _)| id)
    }

    /// The bridge answered the frame `batch`. The stand-ins of `refused` did not come
    /// (or their windows were not shown), nor the plates of `unplated`, and those
    /// `stayed` were not taken away.
    pub(super) fn framed(
        &mut self,
        batch: u64,
        refused: &[WindowId],
        unplated: &[WindowId],
        stayed: &[u32],
        now: Instant,
    ) {
        for (id, p) in &mut self.plates {
            if unplated.contains(id) {
                continue;
            }
            if let PlateStand::Coming(w, b) = p.stand
                && b == batch
            {
                p.stand = PlateStand::Over(w);
                p.frames = 0;
            }
            if p.hold == Hold::Unfilled(batch) {
                p.hold = Hold::Free;
            }
        }
        for &id in unplated {
            self.unplate(id);
        }
        for (id, c) in &mut self.windows {
            if refused.contains(id) {
                continue;
            }
            match c.stand {
                Stand::Coming(w, b) if b == batch => {
                    c.stand = Stand::Over(w, now);
                    c.frames = 0;
                }
                Stand::Hiding(w, b) if b == batch => {
                    c.stand = Stand::Hidden(w);
                    self.unblocked.extend(self.waiting.remove(id));
                }
                _ => {}
            }
        }
        for &id in refused {
            self.uncover(id);
        }
        self.release(now);
        let ops = &mut self.ops;
        self.leaving.retain(|&(w, leave)| {
            let gone = leave == Leave::Answer(batch);
            if gone {
                ops.push(Op::Drop {
                    stand_in: w,
                    order_out: stayed.contains(&w),
                });
            }
            !gone
        });
    }
}

impl StandIns {
    fn made(&mut self, id: WindowId, ask: u64, stand_in: u32, checks: bool) {
        match self.windows.get_mut(&id) {
            Some(c) if c.stand == Stand::Asked(ask) || c.stand == Stand::Pictured(ask) => {
                c.stand = Stand::Made(stand_in);
                c.checks = checks;
            }
            _ => {
                self.ops.push(Op::Drop {
                    stand_in,
                    order_out: false,
                });
                return;
            }
        }
        self.unblock(id);
    }

    /// Whether the clipped stand-in of `id` asked for with `ask` now has its picture.
    fn pictured(&mut self, id: WindowId, ask: u64) -> bool {
        let Some(c) = self
            .windows
            .get_mut(&id)
            .filter(|c| c.clipped && c.stand == Stand::Asked(ask))
        else {
            return false;
        };
        c.stand = Stand::Pictured(ask);
        self.unblock(id);
        true
    }

    /// One found empty before and now as before was drawn since.
    fn checked(&mut self, id: WindowId, ask: u64, paint: Paint, stats: &mut Paints) {
        let Some(c) = self.windows.get_mut(&id) else {
            return;
        };
        let Look::Checking {
            ask: asked,
            since,
            blank,
        } = c.look
        else {
            return;
        };
        if asked != ask {
            return;
        }
        match paint {
            Paint::New => stats.new += 1,
            Paint::Old => stats.old += 1,
            Paint::Blank => stats.blank += 1,
            Paint::Unsure => stats.unsure += 1,
        }
        c.look = match paint {
            Paint::New => Look::Drawn { since },
            Paint::Old if blank => Look::Drawn { since },
            Paint::Old | Paint::Unsure => Look::Undrawn { since, blank },
            Paint::Blank => Look::Undrawn { since, blank: true },
        };
    }

    /// Whether the plate of `id` asked for with `ask` came (`plate`), or will not.
    fn plated(&mut self, id: WindowId, ask: u64, plate: Option<u32>) -> bool {
        let asked = self
            .plates
            .get(&id)
            .is_some_and(|p| p.stand == PlateStand::Asked(ask));
        match plate {
            Some(w) if asked => {
                if let Some(p) = self.plates.get_mut(&id) {
                    p.stand = PlateStand::Made(w);
                }
            }
            Some(w) => self.ops.push(Op::Drop {
                stand_in: w,
                order_out: false,
            }),
            None if asked => self.unplate(id),
            None => {}
        }
        asked
    }

    fn failed(&mut self, id: WindowId, ask: u64) {
        if self
            .windows
            .get(&id)
            .is_some_and(|c| c.stand == Stand::Asked(ask) || c.stand == Stand::Pictured(ask))
        {
            self.uncover(id);
        }
    }
}

impl Placer {
    /// Covers held windows with stand-ins from now on: the core has a stand-in
    /// thread, which takes [`Placer::take_cover_ops`].
    pub fn enable_covers(&mut self) {
        self.stand_ins.on = true;
    }

    /// No more stand-ins: the thread is gone. The ones the bridge shows still go
    /// with it, so that it no longer counts them as shown.
    pub fn disable_covers(&mut self) {
        self.stand_ins.on = false;
        self.stand_ins.retain(|_| false);
        self.stand_ins.ops.clear();
        // No plate comes: the pass held back goes, its windows stretched.
        if !self.deferred.is_empty() {
            self.kick = true;
        }
    }

    pub fn take_cover_ops(&mut self) -> Vec<Op> {
        std::mem::take(&mut self.stand_ins.ops)
    }

    /// What the stand-in thread answered.
    pub fn cover_reply(&mut self, reply: Reply) {
        match reply {
            Reply::Made {
                id,
                ask,
                stand_in,
                checks,
            } => self.stand_ins.made(id, ask, stand_in, checks),
            Reply::Checked { id, ask, paint } => {
                self.stand_ins
                    .checked(id, ask, paint, &mut self.stats.paints);
            }
            Reply::Failed { id, ask } => self.stand_ins.failed(id, ask),
            Reply::Plated { id, ask, plate } => {
                self.stand_ins.plated(id, ask, plate);
                // None can be made: the pass held back goes.
                self.kick_deferred(Instant::now());
            }
            Reply::Pictured { id, ask, radius } => {
                if self.stand_ins.pictured(id, ask)
                    && let Some(radius) = radius.filter(|r| r.is_finite() && *r >= 0.0)
                    && let Some(e) = self.episodes.get_mut(&id)
                    && (e.radius - radius).abs() > f64::EPSILON
                {
                    e.radius = radius;
                    // Shown with the old radius: the next frame shows it again.
                    if let Some(h) = self.held.get_mut(&id) {
                        h.shown = None;
                    }
                }
            }
        }
    }

    pub(super) fn ask_cover(&mut self, world: &World, id: WindowId, waits: bool, now: Instant) {
        if self.episodes.contains_key(&id) {
            return;
        }
        let sublevel = self.attrs.sublevel(id);
        self.stand_ins.ask(world, id, waits, sublevel, now);
    }

    /// A stand-in for the episode of `id` (if `picture`), and its plate if it grows:
    /// its window's resize waits for the stand-in to be seen if it shrinks on some
    /// axis on its way ([`Episode::sees_first`]), and for the plate to be seen while it
    /// is stretched; without a border, its radius is read. Without `picture` (a drag
    /// that does not wait for one), only the plate.
    pub(super) fn ask_clipped_cover(
        &mut self,
        world: &World,
        id: WindowId,
        read_radius: bool,
        picture: bool,
        now: Instant,
    ) {
        let Some(e) = self.episodes.get(&id) else {
            return;
        };
        let sees_first = e.sees_first(self.unmoving_shrink_waits);
        // Stretched now, its resize waits for the plate.
        let plate = e.grows.any().then_some((e.edges(), !e.told));
        let sublevel = self.attrs.sublevel(id);
        if picture {
            self.stand_ins
                .ask_clipped(world, id, sublevel, sees_first, read_radius, plate, now);
        } else if let Some((_, holds)) = plate {
            self.stand_ins.ask_plate(world, id, sublevel, holds, now);
        }
    }
}
