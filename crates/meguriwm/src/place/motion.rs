//! Windows shown elsewhere than their frames by transforms: on their way (motions,
//! workspace slides), and held where a drag has them until they get there.

use super::{
    Companion, Companions, EPSILON, Placed, Placer, point_in, schedule::Order, show_with, showable,
};
use crate::{bridge::Request, observe::app::AppHandle};
use meguri_core::{
    Animation, Motion, Pid, Point, Rect, Size, Slide, Target, WindowId, World, border,
    workspace::hidden,
};
use meguri_dock::{Clip, Fit, MAX_MOVES, MAX_SHOWN, MoveStatus, Show, WindowUpdate};
use std::{collections::HashMap, time::Instant};

#[derive(Clone, Copy, Debug)]
pub(super) struct Moving {
    pub(super) motion: Motion,
    pub(super) slide: Option<Sliding>,
    pub(super) faded: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Sliding {
    /// Its own timing (`workspacesIn` or `workspacesOut`), not the placer's.
    animation: Animation,
    pub(super) incoming: bool,
    fade: bool,
    start: Instant,
}

impl Moving {
    pub(super) fn new(motion: Motion) -> Self {
        Self {
            motion,
            slide: None,
            faded: false,
        }
    }

    fn animation(&self, base: &Animation) -> Animation {
        self.slide.map_or(*base, |s| s.animation)
    }

    pub(super) fn at(&self, base: &Animation, now: Instant) -> Rect {
        self.motion.at(&self.animation(base), now)
    }

    pub(super) fn done(&self, base: &Animation, now: Instant) -> bool {
        self.motion.done(&self.animation(base), now)
    }

    fn retarget(&mut self, base: &Animation, to: Rect, now: Instant) -> bool {
        let animation = self.animation(base);
        self.motion.retarget(&animation, to, now)
    }

    pub(super) fn outgoing(&self) -> bool {
        self.slide.is_some_and(|s| !s.incoming)
    }

    pub(super) fn alpha(&self, now: Instant) -> Option<f32> {
        match self.slide {
            Some(s) if s.fade => {
                let k = s.animation.progress(s.start, now).clamp(0.0, 1.0) as f32;
                Some(if s.incoming { k } else { 1.0 - k })
            }
            _ => self.faded.then_some(1.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Fading {
    pub(super) from: f32,
    pub(super) to: f32,
    pub(super) start: Instant,
}

impl Fading {
    pub(super) fn at(&self, animation: &Animation, now: Instant) -> f32 {
        let k = animation.progress(self.start, now) as f32;
        (self.from + (self.to - self.from) * k).clamp(0.0, 1.0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Follow {
    #[default]
    No,
    Drag,
    Release,
    Move(WindowId),
}

impl Follow {
    pub(super) fn carried(self) -> Option<WindowId> {
        match self {
            Follow::Move(id) => Some(id),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Held {
    pub(super) rect: Rect,
    pub(super) released: Option<Instant>,
    /// What the last frame showed: the rectangle, the window's size it was scaled
    /// from (the bridge reads it), and the companion. Unchanged, nothing is sent.
    pub(super) shown: Option<(Rect, Option<Size>, Option<Companion>)>,
    /// The bridge set its alpha (it slid with a fade before): frames show it, and
    /// its companion, with an alpha of 1 until its reset.
    pub(super) faded: bool,
}

impl Held {
    pub(super) fn new(rect: Rect, released: Option<Instant>, faded: bool) -> Self {
        Self {
            rect,
            released,
            shown: None,
            faded,
        }
    }

    pub(super) fn at(&self, own: Option<Rect>) -> Rect {
        match self.shown {
            Some((r, ..)) if r == point_in(self.rect) => self.rect,
            Some((r, ..)) => r,
            None => own.unwrap_or(self.rect),
        }
    }
}

/// The drag a pass shows: the window a move drag carries, the one it let go of, and
/// whether the drag holds every send back.
#[derive(Clone, Copy, Debug)]
pub(super) struct Drag {
    pub(super) carried: Option<WindowId>,
    pub(super) dropped: Option<WindowId>,
    pub(super) shown: bool,
}

/// What every window a pass animates is sent with.
pub(super) struct Pass<'a, C> {
    pub(super) world: &'a World,
    pub(super) apps: &'a HashMap<Pid, AppHandle>,
    pub(super) companions: &'a C,
    pub(super) animation: Animation,
    pub(super) follow: Follow,
    pub(super) now: Instant,
    pub(super) out: &'a mut Vec<Placed>,
}

/// The update a pass sends: one entry per order, so that the statuses answer the
/// orders one to one, and then `along`, the companions and stand-ins of windows
/// shown elsewhere without a motion.
struct Outgoing {
    updates: Vec<WindowUpdate>,
    statuses: Vec<MoveStatus>,
    orders: Vec<Order>,
    along: Vec<WindowUpdate>,
}

impl Outgoing {
    fn push(&mut self, s: &Order, show: Show) {
        self.updates.push(WindowUpdate {
            fit: Fit::Scale,
            clip: Clip::Keep,
            window: s.id.0,
            move_to: s.origin(),
            show,
            sublevel: None,
        });
        self.orders.push(*s);
    }

    fn room(&self) -> bool {
        self.updates.len() + self.along.len() < MAX_MOVES
    }
}

impl Placer {
    pub fn animates(&self) -> bool {
        self.animation.is_some()
    }

    /// Whether windows move with motions of their own: not with an animation without
    /// a duration (animations turned off, or `windowsMove` disabled), which only
    /// shows drags and workspace switches.
    pub(super) fn moves(&self) -> bool {
        self.animation.is_some_and(|a| !a.duration.is_zero())
    }

    /// Animates with `animation` from now on, if it animates at all. When a spring
    /// changes, active window motions continue from their current frame with the
    /// new timing. Workspace slides keep their own timing.
    pub fn set_animation(&mut self, animation: Animation) {
        self.set_animation_at(animation, Instant::now());
    }

    pub(super) fn set_animation_at(&mut self, animation: Animation, now: Instant) {
        let Some(old) = self.animation else { return };
        if old.spring != animation.spring && !animation.duration.is_zero() {
            for moving in self.motions.values_mut().filter(|m| m.slide.is_none()) {
                moving.motion.retime(&old, &animation, now);
            }
        }
        self.animation = Some(animation);
    }

    pub fn stop_animating(&mut self) {
        self.animation = None;
        self.cut();
        self.stand_ins.drop_all();
        self.attrs.stop_fading();
    }

    /// Slides `id` as part of a workspace switch, if this pass sends it its corner
    /// (going out) or brings it back from there (coming in). The latest slide given
    /// for a window before the pass counts.
    pub fn slide(&mut self, id: WindowId, slide: Slide) {
        self.slides.insert(id, slide);
    }

    /// `parked`: the window is parked, or in (or on its way to) its corner. Coming in
    /// with its workspace, the border shows only once a frame has shown it where the
    /// window is shown, though the window is at its place already, so that it does
    /// not come on screen around it there.
    pub fn keeps_border_out(&self, id: WindowId, parked: bool) -> bool {
        match self.motions.get(&id).and_then(|m| m.slide) {
            Some(s) if s.incoming => !self.companions.contains_key(&id),
            Some(_) => false,
            None => parked,
        }
    }

    pub fn animating(&self) -> bool {
        !self.motions.is_empty()
            || !self.held.is_empty()
            || !self.resets.is_empty()
            || !self.stand_ins.is_empty()
            || self.attrs.fading()
    }

    /// Whether a held window changed size since it was last shown (`frame` gives
    /// the frames): it is shown at the old scale until the next frame, so that frame
    /// should go out now rather than at the next display frame. That is how a drag's
    /// end lands, when the app resizes the window.
    pub fn held_resized(&self, frame: impl Fn(WindowId) -> Option<Rect>) -> bool {
        self.held.iter().any(|(id, h)| {
            h.shown
                .is_some_and(|(_, size, _)| size != frame(*id).map(|f| f.size))
        })
    }

    /// Whether `id` is shown elsewhere than its frame, or will be until its reset
    /// goes out: its companion must not follow its frame meanwhile.
    pub fn shown_elsewhere(&self, id: WindowId) -> bool {
        self.motions.contains_key(&id) || self.held.contains_key(&id) || self.resets.contains(&id)
    }

    /// The companion of `id` is back around it ([`Companions::settle`]): the next
    /// frame resets it, unless `id` moves again, whose frames show it again.
    pub fn companion_settled(&mut self, id: WindowId) {
        if let Some(c) = self.settling.remove(&id) {
            if self.motions.contains_key(&id) || self.held.contains_key(&id) {
                self.companions.insert(id, c);
            } else {
                self.resets.push(WindowId(c));
            }
        }
    }

    pub(super) fn cut(&mut self) {
        if !self.motions.is_empty() {
            self.stats.cut = true;
        }
        self.resets.extend(self.motions.drain().map(|(id, _)| id));
        self.resets.extend(self.held.drain().map(|(id, _)| id));
    }

    fn room(&self) -> bool {
        self.room_for(1)
    }

    /// Whether the bridge can show `n` more windows elsewhere: a held window can
    /// bring its companion and its stand-in. A slide made room for its companion,
    /// which its first frame brings.
    pub(super) fn room_for(&self, n: usize) -> bool {
        let coming = self
            .motions
            .iter()
            .filter(|(id, m)| m.slide.is_some() && !self.companions.contains_key(id))
            .count();
        self.motions.len()
            + coming
            + self.held.len()
            + self.resets.len()
            + self.companions.len()
            + self.settling.len()
            + self.stand_ins.count()
            + n
            <= MAX_SHOWN
    }

    /// `id` is shown elsewhere from now on: its reset no longer goes.
    fn shows(&mut self, id: WindowId) {
        self.resets.retain(|r| *r != id);
        self.reset_failures.remove(&id);
    }

    fn started(&mut self, now: Instant) {
        self.stats.started += 1;
        self.began.get_or_insert(now);
        self.last_frame = now;
    }

    /// Ends the motions of windows under `press` (by their frame or where shown at `at`):
    /// one may be a drag, which moves the window itself, and a window shown where its
    /// motion has it would not follow the mouse.
    pub(super) fn release(
        &mut self,
        press: Point,
        animation: &Animation,
        at: Instant,
        frame: impl Fn(WindowId) -> Option<Rect>,
    ) {
        let resets = &mut self.resets;
        let stats = &mut self.stats;
        self.motions.retain(|id, motion| {
            let under = motion.at(animation, at).contains(press)
                || frame(*id).is_some_and(|f| f.contains(press));
            if under {
                resets.push(*id);
                stats.cut = true;
            }
            !under
        });
    }

    /// The window a move drag carries is held at its target too, and the others are
    /// held as for a resize drag: they close up where it was by their look, and
    /// their apps resize them once it is let go of.
    pub(super) fn hold(&mut self, world: &World, targets: &[Target], drag: Drag, now: Instant) {
        let Drag {
            carried,
            dropped,
            shown: dragging,
        } = drag;
        let resets = &mut self.resets;
        self.held.retain(|id, _| {
            let kept = targets.iter().any(|t| t.id == *id);
            if !kept {
                resets.push(*id);
            }
            kept
        });
        let target = |id| targets.iter().find(|t| t.id == id);
        if let Some(id) = carried
            && let Some(t) = target(id)
        {
            self.carry(world, t);
        }
        if let Some(id) = dropped
            && let Some(t) = target(id)
        {
            self.drop_carried(world, t, now);
        }
        // The others the move drag held, once their targets change again (the
        // window let go of splits one): on from where they are shown.
        if dropped.is_some() && self.moves() {
            for t in targets {
                if Some(t.id) != carried {
                    self.release_moved(world, t, now);
                }
            }
        }
        if !dragging {
            for (id, h) in &mut self.held {
                if carried != Some(*id) {
                    h.released.get_or_insert(now);
                }
            }
            return;
        }
        for t in targets {
            self.hold_dragged(world, t, now);
        }
    }

    fn carry(&mut self, world: &World, t: &Target) {
        match self.held.get_mut(&t.id) {
            Some(h) => {
                h.rect = t.frame;
                h.released = None;
            }
            None => {
                let moved = world
                    .window(t.id)
                    .is_some_and(|w| !w.frame.approx_eq(&t.frame, EPSILON));
                if moved && showable(t.frame) {
                    self.show_held(t.id, t.frame, None);
                }
            }
        }
    }

    /// The window a move drag let go of: shown at its target until it gets there
    /// without motions, on its way there from where it is shown with them.
    fn drop_carried(&mut self, world: &World, t: &Target, now: Instant) {
        if !self.moves()
            && let Some(h) = self.held.get_mut(&t.id).filter(|h| h.released.is_none())
            && showable(t.frame)
        {
            h.rect = t.frame;
            h.released = Some(now);
        }
        self.release_moved(world, t, now);
    }

    /// A held window whose target moved on goes there from where it is shown.
    fn release_moved(&mut self, world: &World, t: &Target, now: Instant) {
        if let Some(h) = self.held.get(&t.id).filter(|h| h.released.is_none())
            && !h.rect.approx_eq(&t.frame, EPSILON)
            && showable(t.frame)
        {
            let from = h.at(world.window(t.id).map(|w| w.frame));
            self.release_held(t.id, from, t.frame, now);
        }
    }

    fn hold_dragged(&mut self, world: &World, t: &Target, now: Instant) {
        if let Some(h) = self.held.get_mut(&t.id) {
            // Held again once this drag moves it (its stand-in goes along); one
            // the last drag let go of goes on to its reset meanwhile. A resize
            // waiting for its old target no longer goes.
            if !h.rect.approx_eq(&t.frame, EPSILON) {
                h.rect = t.frame;
                h.released = None;
                self.stand_ins.forget_wait(t.id);
                self.stand_ins.unchecked(t.id);
            }
            return;
        }
        let Some(w) = world.window(t.id) else {
            return;
        };
        let frame = w.frame;
        let displays = world.displays();
        // Only windows the drag moves are held: one whose target was sent (on
        // its way, resized slowly, or given up) is left to its placement. A
        // window parked or coming back waits for the drag to end.
        if frame.approx_eq(&t.frame, EPSILON)
            || self.schedule.is_target(t.id, t.frame)
            || !showable(t.frame)
            || hidden(t.frame, displays)
            || hidden(frame, displays)
            || !self.room_for(2 + usize::from(self.stand_ins.enabled()))
        {
            return;
        }
        // Shown elsewhere, it is pictured so.
        let waits = !self.motions.contains_key(&t.id) && !self.resets.contains(&t.id);
        self.show_held(t.id, t.frame, None);
        self.ask_cover(world, t.id, waits, now);
    }

    fn release_held(&mut self, id: WindowId, from: Rect, to: Rect, now: Instant) {
        let faded = self.held.remove(&id).is_some_and(|h| h.faded);
        self.stand_ins.unchecked(id);
        self.motions.insert(
            id,
            Moving {
                faded,
                ..Moving::new(Motion::new(from, to, now))
            },
        );
        self.started(now);
    }

    fn show_held(&mut self, id: WindowId, rect: Rect, released: Option<Instant>) {
        let faded = self.motions.remove(&id).is_some_and(|m| m.faded)
            | self.held.get(&id).is_some_and(|h| h.faded);
        self.shows(id);
        self.held.insert(id, Held::new(rect, released, faded));
    }

    /// Ends the motions of windows that left the targets. A motion whose target
    /// changed while its window already has it (`frame`) heads there without a send.
    /// A target that was not sent for another reason (held back while the button is
    /// down) is not the window's yet: its motion keeps heading where the window is.
    pub(super) fn steer(
        &mut self,
        targets: &[Target],
        sends: &[Order],
        animation: &Animation,
        now: Instant,
        frame: impl Fn(WindowId) -> Option<Rect>,
    ) {
        let resets = &mut self.resets;
        let stats = &mut self.stats;
        self.motions.retain(|id, motion| {
            let Some(t) = targets.iter().find(|t| t.id == *id) else {
                resets.push(*id);
                return false;
            };
            // Going out, its look heads away from wherever its target is.
            if motion.outgoing() {
                return true;
            }
            let there = frame(*id).is_some_and(|f| f.approx_eq(&t.frame, EPSILON));
            if there
                && !sends.iter().any(|s| s.id == *id)
                && motion.retarget(animation, t.frame, now)
            {
                stats.retargeted += 1;
            }
            true
        });
    }

    /// A send of the same target again (the window did not stay there: the app
    /// refused the size or put it back) starts no new motion, so a correction is not
    /// animated once more. Windows past [`MAX_SHOWN`] animated ones are placed as
    /// without animations too.
    pub(super) fn animate(&mut self, sends: &[Order], pass: &mut Pass<'_, impl Companions>) {
        if sends.is_empty() {
            return;
        }
        let (updates, statuses) = self.spare_update();
        let mut sent = Outgoing {
            updates,
            statuses,
            orders: self.spare_orders.pop().unwrap_or_default(),
            along: Vec::new(),
        };
        sent.orders.clear();
        for s in sends {
            self.animate_one(s, pass, &mut sent);
        }
        let Outgoing {
            mut updates,
            statuses,
            orders,
            along,
        } = sent;
        updates.extend(along);
        if updates.is_empty() {
            self.spare_updates.push((updates, statuses));
            self.spare_orders.push(orders);
            return;
        }
        let batch = self.batch();
        let sending = self.sending(batch, &updates, updates.len());
        if self.send(Request::Update {
            batch,
            updates,
            verify: true,
            statuses,
        }) {
            self.in_flight.push_back((sending, orders));
        } else {
            for s in &orders {
                self.schedule.forget(s.id);
            }
        }
    }

    fn animate_one(
        &mut self,
        s: &Order,
        pass: &mut Pass<'_, impl Companions>,
        sent: &mut Outgoing,
    ) {
        let world = pass.world;
        let room = self.room();
        // Parking a window or bringing it back from its corner (a workspace
        // switch) is instant, as in rift: a motion would cross the screen.
        let displays = world.displays();
        let jump = hidden(s.frame, displays)
            || world
                .window(s.id)
                .is_some_and(|w| hidden(w.frame, displays));
        if jump && self.jump(s, pass, sent) {
            return;
        }
        // The end of a drag shows the windows at their targets at once, as Hyprland does,
        // until they get there. So does a resize without motions: WindowServer moves the
        // window at once but its app resizes it frames later, showing its old size at the
        // new origin. Either way its app resizes it under a stand-in: one scale fits only
        // the old or the new size, and the reset comes a frame late at times. The stand-in
        // is not waited for, so its picture is mostly of the window as shown there already:
        // one of another size does not tell when its app drew it ([`crate::cover::Reply::Made`]).
        let unmoving =
            !self.moves() && s.resized && s.attempt == 1 && !self.motions.contains_key(&s.id);
        if !jump && room && showable(s.frame) {
            self.land(world, s, unmoving, pass.follow, pass.now);
        }
        if self.held.contains_key(&s.id) {
            self.send_held(s, unmoving, pass, sent);
        } else {
            self.send_moving(s, jump, room, pass, sent);
        }
    }

    /// A window parked or brought back from its corner: slid with its workspace, or
    /// shown at its target at once if it was shown elsewhere, at its own scale, and
    /// reset by the next frame. Whether `s` was sent.
    fn jump(
        &mut self,
        s: &Order,
        pass: &mut Pass<'_, impl Companions>,
        sent: &mut Outgoing,
    ) -> bool {
        let (world, animation, now) = (pass.world, &pass.animation, pass.now);
        if let Some(&slide) = self.slides.get(&s.id)
            && let Some(show) = self.start_slide(world, s, slide, animation, now)
        {
            sent.push(s, show);
            return true;
        }
        // Sliding out already: moving it in its corner changes nothing on screen.
        // A move takes its transform along, so it is shown again where its slide
        // has it, in the same update.
        if hidden(s.frame, world.displays())
            && let Some(motion) = self.motions.get(&s.id).filter(|m| m.outgoing())
        {
            if s.moved {
                let alpha = self.attrs.faded(s.id, motion.alpha(now));
                sent.push(s, show_with(motion.at(animation, now), alpha));
            } else {
                pass.out.push(s.placed());
                self.resize(s, pass.apps, now);
            }
            return true;
        }
        let (motion, held) = (self.motions.remove(&s.id), self.held.remove(&s.id));
        if motion.is_none() && held.is_none() && !self.resets.contains(&s.id) {
            return false;
        }
        if !self.resets.contains(&s.id) {
            self.resets.push(s.id);
        }
        self.reset_failures.remove(&s.id);
        // Faded, at the alpha it rests at until the reset sets that.
        let faded = motion.is_some_and(|m| m.faded) || held.is_some_and(|h| h.faded);
        let alpha = faded.then(|| self.attrs.opacity(s.id));
        sent.push(s, show_with(s.frame, alpha));
        true
    }

    /// Shows `s` at its target until it gets there: at the end of a drag, and without
    /// motions when it is resized. A window a drag let go of goes there from where it
    /// is shown, with them.
    fn land(&mut self, world: &World, s: &Order, unmoving: bool, follow: Follow, now: Instant) {
        if self.moves()
            && follow == Follow::No
            && s.attempt == 1
            && let Some(h) = self.held.get(&s.id)
            && h.released.is_some()
            && !h.rect.approx_eq(&s.frame, EPSILON)
        {
            let from = h.at(world.window(s.id).map(|w| w.frame));
            self.release_held(s.id, from, s.frame, now);
        }
        if follow != Follow::Release && !unmoving {
            return;
        }
        if let Some(h) = self.held.get_mut(&s.id) {
            h.rect = s.frame;
            if unmoving {
                h.released = Some(now);
            }
        } else {
            self.show_held(s.id, s.frame, Some(now));
            if unmoving && self.room_for(2) {
                self.ask_cover(world, s.id, false, now);
            }
        }
    }

    /// A held window shown at its target already: the move changes nothing on screen.
    /// One resized without motions is shown there with its companion and stand-in in
    /// the same transaction.
    fn send_held(
        &mut self,
        s: &Order,
        unmoving: bool,
        pass: &mut Pass<'_, impl Companions>,
        sent: &mut Outgoing,
    ) {
        let (world, now) = (pass.world, pass.now);
        let rest = self.attrs.opacity(s.id);
        let own = world.window(s.id).map(|w| w.frame);
        let Some(h) = self.held.get_mut(&s.id) else {
            return;
        };
        let shown = h.at(own);
        let changed = unmoving
            && h.shown
                .is_none_or(|(r, ..)| r != s.frame && r != point_in(s.frame));
        h.rect = s.frame;
        let faded = h.faded;
        if !s.resized && self.stand_ins.has(s.id) {
            self.stand_ins.uncover(s.id);
        }
        if !s.moved && !changed {
            pass.out.push(s.placed());
            self.resize_or_wait(s, pass.apps, now);
            return;
        }
        let rect = if self.stand_ins.hidden(s.id) {
            point_in(s.frame)
        } else if self.stand_ins.has(s.id) && self.stand_ins.picturing(now) {
            shown
        } else {
            s.frame
        };
        sent.push(s, show_with(rect, faded.then_some(rest)));
        if !changed {
            return;
        }
        let c = pass
            .companions
            .companion(s.id)
            .filter(|_| (self.companions.contains_key(&s.id) || self.room()) && sent.room());
        if let Some(c) = c {
            sent.along.push(WindowUpdate {
                fit: Fit::Scale,
                clip: Clip::Keep,
                window: c.window,
                move_to: None,
                show: show_with(border::around(s.frame, c.drawn, c.by), faded.then_some(1.0)),
                sublevel: None,
            });
            self.companions.insert(s.id, c.window);
        }
        if let Some(h) = self.held.get_mut(&s.id) {
            h.shown = Some((rect, own.map(|f| f.size), c));
        }
        if sent.room() {
            let sublevel = self.attrs.sublevel(s.id);
            sent.along
                .extend(self.stand_ins.follow(s.id, s.frame, sublevel));
        }
    }

    /// A window on its way (or about to be), or placed at once.
    fn send_moving(
        &mut self,
        s: &Order,
        jump: bool,
        room: bool,
        pass: &mut Pass<'_, impl Companions>,
        sent: &mut Outgoing,
    ) {
        let (world, animation, now) = (pass.world, &pass.animation, pass.now);
        let fresh = !self.motions.contains_key(&s.id);
        let from = match self.motions.get_mut(&s.id) {
            _ if jump => None,
            // Out of its corner again (its app moved it): it goes on from its look
            // as a window does, no longer with its workspace.
            Some(motion) if motion.outgoing() => {
                let from = motion.at(animation, now);
                *motion = Moving {
                    faded: motion.faded,
                    ..Moving::new(Motion::new(from, s.frame, now))
                };
                self.stats.retargeted += 1;
                Some(from)
            }
            Some(motion) => {
                let from = motion.at(animation, now);
                if motion.retarget(animation, s.frame, now) {
                    self.stats.retargeted += 1;
                }
                Some(from)
            }
            // Moves without a duration are placed as without animations; the
            // placer animates for the workspace switches only.
            None if room && s.attempt == 1 && !animation.duration.is_zero() => {
                let from = world.window(s.id).map(|w| w.frame).filter(|f| showable(*f));
                if let Some(from) = from {
                    self.motions
                        .insert(s.id, Moving::new(Motion::new(from, s.frame, now)));
                    self.started(now);
                }
                from
            }
            None => None,
        };
        if from.is_some() {
            // Its frames show it again; a reset still owed would undo the first.
            self.shows(s.id);
        }
        // Its app resizes it under a stand-in, which goes along: the scale its
        // frames show it with fits its old size or its new one, not both, and
        // the frame after its new size shows comes too late at times. The motion
        // does not wait for the stand-in.
        if fresh && from.is_some() && s.resized && self.room_for(2) {
            self.ask_cover(world, s.id, false, now);
        }
        let Some(from) = from else {
            if s.moved {
                sent.push(s, Show::Keep);
            } else {
                pass.out.push(s.placed());
                self.resize(s, pass.apps, now);
            }
            return;
        };
        let alpha = self
            .attrs
            .faded(s.id, self.motions.get(&s.id).and_then(|m| m.alpha(now)));
        let rect = if self.stand_ins.hidden(s.id) {
            point_in(from)
        } else {
            from
        };
        sent.push(s, show_with(rect, alpha));
    }

    /// `None` when the slide does not apply (it goes the other way, or changes
    /// nothing the bridge can show) or there is no room for the window and its
    /// companion: the window is placed at once then.
    fn start_slide(
        &mut self,
        world: &World,
        s: &Order,
        slide: Slide,
        base: &Animation,
        now: Instant,
    ) -> Option<Show> {
        let fade = slide.fade && self.fades;
        let moves = Slide {
            fade: false,
            ..slide
        }
        .shows();
        if !(fade || moves) || !self.room_for(2) {
            return None;
        }
        let displays = world.displays();
        let by = |r: Rect| Rect {
            origin: Point {
                x: r.origin.x + slide.offset.x,
                y: r.origin.y + slide.offset.y,
            },
            size: r.size,
        };
        let (from, to) = if slide.incoming {
            if hidden(s.frame, displays) || !showable(s.frame) {
                return None;
            }
            (by(s.frame), s.frame)
        } else {
            if !hidden(s.frame, displays) {
                return None;
            }
            match (self.motions.get(&s.id), self.held.get(&s.id)) {
                (Some(m), _) => (m.at(base, now), by(m.motion.target())),
                (None, Some(h)) => (h.rect, by(h.rect)),
                (None, None) => {
                    let frame = world.window(s.id)?.frame;
                    if hidden(frame, displays) {
                        return None;
                    }
                    (frame, by(frame))
                }
            }
        };
        if !showable(from) || !showable(to) {
            return None;
        }
        let faded = self.motions.get(&s.id).is_some_and(|m| m.faded)
            || self.held.get(&s.id).is_some_and(|h| h.faded)
            || fade;
        self.held.remove(&s.id);
        let moving = Moving {
            motion: Motion::new(from, to, now),
            slide: Some(Sliding {
                animation: slide.animation,
                incoming: slide.incoming,
                fade,
                start: now,
            }),
            faded,
        };
        self.motions.insert(s.id, moving);
        self.shows(s.id);
        self.started(now);
        Some(show_with(from, self.attrs.faded(s.id, moving.alpha(now))))
    }
}
