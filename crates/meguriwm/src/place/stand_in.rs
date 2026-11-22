//! Stand-ins: pictures of windows that cover them while their apps resize them
//! (`docs/development/animation.md`).

use super::{Paints, Placer, schedule::Order, show_at};
use crate::cover::{Op, Paint, Reply};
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
        }
    }

    fn hides(&self, waits: bool, at: Instant) -> bool {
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
        matches!(self.stand, Stand::Made(_)) || hide && !self.stand.hides()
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
    Made(u32),
    Coming(u32, u64),
    /// Over the window since the frame that brought it was answered.
    Over(u32, Instant),
    Hiding(u32, u64),
    /// The window is shown at a point under it: its resize may go to the app.
    Hidden(u32),
}

impl Stand {
    fn stand_in(self) -> Option<u32> {
        match self {
            Stand::Asked(_) => None,
            Stand::Made(w)
            | Stand::Coming(w, _)
            | Stand::Over(w, _)
            | Stand::Hiding(w, _)
            | Stand::Hidden(w) => Some(w),
        }
    }

    /// The stand-in a frame brought on screen.
    fn on_screen(self) -> Option<u32> {
        match self {
            Stand::Asked(_) | Stand::Made(_) => None,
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

    /// A resize of `id` waits no longer: another target replaces it.
    pub(super) fn forget_wait(&mut self, id: WindowId) {
        self.waiting.remove(&id);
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
        self.windows.is_empty() && self.leaving.is_empty()
    }

    /// The stand-ins the bridge shows, or will.
    pub(super) fn count(&self) -> usize {
        self.windows.len() + self.leaving.len()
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

    /// Whether a resize of `id` waits for its stand-in to hide it.
    pub(super) fn blocks(&self, id: WindowId) -> bool {
        self.windows
            .get(&id)
            .is_some_and(|c| !matches!(c.stand, Stand::Hidden(_)))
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
        let Some(w) = world.window(id) else {
            return;
        };
        if !self.on || self.windows.contains_key(&id) {
            return;
        }
        let frame = w.frame;
        self.asks += 1;
        self.windows.insert(
            id,
            StandIn::new(Stand::Asked(self.asks), now, waits, sublevel),
        );
        self.ops.push(Op::Make {
            id,
            ask: self.asks,
            origin: (frame.origin.x, frame.origin.y),
            size: (frame.size.width, frame.size.height),
            scale: crate::border::scale_at(world, frame),
            level: w.level,
        });
    }

    /// The window is no longer to be covered: its stand-in goes (with the next
    /// frame, which shows the window again, if it was sent over it), and a resize
    /// waiting for it goes out.
    pub(super) fn uncover(&mut self, id: WindowId) {
        if let Some(order) = self.waiting.remove(&id) {
            self.unblocked.push(order);
        }
        let Some(c) = self.windows.remove(&id) else {
            return;
        };
        match c.stand {
            Stand::Asked(_) => {}
            Stand::Made(w) => self.ops.push(Op::Drop {
                stand_in: w,
                order_out: false,
            }),
            Stand::Coming(w, _) | Stand::Over(w, _) | Stand::Hiding(w, _) | Stand::Hidden(w) => {
                self.leaving.push((w, Leave::Next));
            }
        }
    }

    /// Takes away every stand-in whose window `keeps` no longer.
    pub(super) fn retain(&mut self, keeps: impl Fn(WindowId) -> bool) {
        while let Some(&id) = self.windows.keys().find(|id| !keeps(**id)) {
            self.uncover(id);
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
                    Stand::Over(w, _) => Stand::Hiding(w, batch),
                    stand => stand,
                };
            }
        }
        for (_, leave) in &mut self.leaving {
            if *leave == Leave::Next {
                *leave = Leave::Answer(batch);
            }
        }
    }

    pub(super) fn owner(&self, stand_in: u32) -> Option<WindowId> {
        self.windows
            .iter()
            .find(|(_, c)| c.stand.stand_in() == Some(stand_in))
            .map(|(&id, _)| id)
    }

    /// The bridge answered the frame `batch`. The stand-ins of `refused` did not come
    /// (or their windows were not shown), and those `stayed` were not taken away.
    pub(super) fn framed(
        &mut self,
        batch: u64,
        refused: &[WindowId],
        stayed: &[u32],
        now: Instant,
    ) {
        for (id, c) in &mut self.windows {
            if refused.contains(id) {
                continue;
            }
            match c.stand {
                Stand::Coming(w, b) if b == batch => c.stand = Stand::Over(w, now),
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
            Some(c) if c.stand == Stand::Asked(ask) => {
                c.stand = Stand::Made(stand_in);
                c.checks = checks;
            }
            _ => self.ops.push(Op::Drop {
                stand_in,
                order_out: false,
            }),
        }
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

    fn failed(&mut self, id: WindowId, ask: u64) {
        if self
            .windows
            .get(&id)
            .is_some_and(|c| c.stand == Stand::Asked(ask))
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
        }
    }

    pub(super) fn ask_cover(&mut self, world: &World, id: WindowId, waits: bool, now: Instant) {
        let sublevel = self.attrs.sublevel(id);
        self.stand_ins.ask(world, id, waits, sublevel, now);
    }
}
