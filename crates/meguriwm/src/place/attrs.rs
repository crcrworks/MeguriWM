//! What windows keep while they rest, set through the bridge: sublevels, alphas,
//! shadows and their companions' ordering groups, plus raises.
//!
//! Each is asked of the bridge only when it changes. A connection gives every
//! window its sublevel 0, alpha 1 and shadow back when it closes, so all of it is
//! forgotten then. A window the bridge refused one (not managed, or too many) is
//! not asked again until it no longer wants it, the processes in scope change, or
//! the bridge comes back.

use super::{Companion, Companions, Placer, motion::Fading};
use crate::bridge::Request;
use meguri_core::{Animation, WindowId};
use meguri_dock::{Clip, Fit, MAX_MOVES, MoveStatus, Show, WindowUpdate};
use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    Layer(i32),
    /// The one it has: it is away from its workspace for now (minimized, its app
    /// hidden, on another Space), and comes back in its layer.
    Keep,
    /// None: it is gone or out of scope, and is given 0 back.
    Release,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rest {
    At(f32),
    Keep,
    /// None: it is gone or out of scope, and is given 1 back.
    Release,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shadow {
    Off,
    /// Its own: also for a window gone or out of scope, given back what was taken.
    On,
    Keep,
}

#[derive(Debug, Default)]
pub(super) struct Attrs {
    /// The sublevels other than 0 the bridge was asked to give windows.
    sublevels: HashMap<WindowId, i32>,
    unlayered: HashSet<WindowId>,
    /// The alphas other than 1 the bridge was asked to have windows rest at: mid-fade,
    /// the one the last frame sent.
    opacities: HashMap<WindowId, f32>,
    unrested: HashSet<WindowId>,
    /// Windows whose alpha the bridge may have otherwise than `opacities` says: it
    /// refused a change, and kept the alpha it had. They are sent what they want
    /// next, 1 too.
    unknown: HashSet<WindowId>,
    /// The bridge came back, maybe to a Dock started again, which may have left the
    /// alphas the old one set: every window is sent its alpha once, 1 too.
    resend: bool,
    /// Windows whose alpha to rest at fades to another: every frame sends it where
    /// the fade has it, and `opacities` follows.
    fadings: HashMap<WindowId, Fading>,
    /// Windows the bridge was asked to take the shadow of.
    shaded: HashSet<WindowId>,
    /// Windows the bridge did not take the shadow of (also WindowServer's error),
    /// which have it still: a shadow is taken only from a window not in `shaded`.
    unshaded: HashSet<WindowId>,
    /// Groups the bridge did not apply, per window, with their statuses: warned of
    /// by [`Placer::warn_group_failures`] unless the window is gone.
    group_failures: Vec<(WindowId, MoveStatus)>,
    group_warned: bool,
}

impl Attrs {
    pub(super) fn fading(&self) -> bool {
        !self.fadings.is_empty()
    }

    #[cfg(test)]
    pub(super) fn group_warned(&self) -> bool {
        self.group_warned
    }

    #[cfg(test)]
    pub(super) fn group_failures(&self) -> &[(WindowId, MoveStatus)] {
        &self.group_failures
    }

    /// See [`Placer::warn_group_failures`].
    fn warn_group_failures(&mut self, open: impl Fn(WindowId) -> bool) {
        for (window, status) in self.group_failures.drain(..) {
            if open(window) && !std::mem::replace(&mut self.group_warned, true) {
                eprintln!(
                    "meguriwm: the Dock bridge did not put a border into the ordering group of window {} ({status:?}); a click on such a window can take it over its border for a moment",
                    window.0
                );
            }
        }
    }

    pub(super) fn sublevel(&self, id: WindowId) -> i32 {
        self.sublevels.get(&id).copied().unwrap_or(0)
    }

    pub(super) fn opacity(&self, id: WindowId) -> f32 {
        self.opacities.get(&id).copied().unwrap_or(1.0)
    }

    /// The alpha of a show of `id`, at the one it rests at.
    pub(super) fn faded(&self, id: WindowId, alpha: Option<f32>) -> Option<f32> {
        alpha.map(|a| a * self.opacity(id))
    }

    fn goal(&self, id: WindowId) -> f32 {
        self.fadings
            .get(&id)
            .map_or_else(|| self.opacity(id), |f| f.to)
    }

    fn set_sublevel(&mut self, id: WindowId, sublevel: i32) {
        if sublevel == 0 {
            self.sublevels.remove(&id);
        } else {
            self.sublevels.insert(id, sublevel);
        }
    }

    fn set_opacity(&mut self, id: WindowId, alpha: f32) {
        if alpha == 1.0 {
            self.opacities.remove(&id);
        } else {
            self.opacities.insert(id, alpha);
        }
    }

    /// The connection closed: the bridge gave everything back.
    pub(super) fn forget(&mut self) {
        self.sublevels.clear();
        self.unlayered.clear();
        self.opacities.clear();
        self.unrested.clear();
        self.unknown.clear();
        self.fadings.clear();
        self.shaded.clear();
        self.unshaded.clear();
    }

    /// A new connection, maybe to a Dock started again, which knows none.
    pub(super) fn reconnected(&mut self) {
        self.forget();
        self.resend = true;
    }

    /// The processes in scope changed: what was refused for a window not managed may
    /// now be given.
    pub(super) fn rescoped(&mut self) {
        self.unlayered.clear();
        self.unrested.clear();
        self.unshaded.clear();
    }

    /// No frame ends the fades: the next pass sends what they want.
    pub(super) fn stop_fading(&mut self) {
        self.unknown.extend(self.fadings.drain().map(|(id, _)| id));
    }

    /// A sublevel the bridge refused is taken for 0, and not asked again while wanted.
    /// Refused an alpha, the bridge kept the one it had, which may be another than 1.
    /// A shadow not taken is still there.
    pub(super) fn answered(&mut self, updates: &[WindowUpdate], statuses: &[MoveStatus]) {
        for (u, &status) in updates.iter().zip(statuses) {
            let id = WindowId(u.window);
            let refused = status == MoveStatus::Refused;
            if refused && u.sublevel.is_some_and(|s| s != 0) && self.sublevels.remove(&id).is_some()
            {
                self.unlayered.insert(id);
            }
            match u.show {
                Show::Opacity { alpha } if alpha != 1.0 && refused => {
                    self.opacities.remove(&id);
                    self.fadings.remove(&id);
                    self.unrested.insert(id);
                    self.unknown.insert(id);
                }
                Show::Shadow { shown: false } if status != MoveStatus::Moved => {
                    self.shaded.remove(&id);
                    self.unshaded.insert(id);
                }
                Show::Group { window } if status != MoveStatus::Moved && !self.group_warned => {
                    self.group_failures.push((WindowId(window), status));
                }
                _ => {}
            }
        }
    }

    /// The windows whose sublevels change, and whether their companions go along.
    fn layered(
        &mut self,
        ids: impl IntoIterator<Item = WindowId>,
        want: impl Fn(WindowId) -> Want,
    ) -> Vec<(WindowId, i32, bool)> {
        let mut changes: Vec<(WindowId, i32, bool)> = ids
            .into_iter()
            .filter_map(|id| match want(id) {
                Want::Layer(s) => Some((id, s, true)),
                Want::Keep | Want::Release => None,
            })
            .filter(|&(id, s, _)| self.sublevel(id) != s && !self.unlayered.contains(&id))
            .collect();
        changes.extend(
            self.sublevels
                .keys()
                .filter(|&&id| want(id) == Want::Release)
                .map(|&id| (id, 0, false)),
        );
        self.unlayered.retain(|&id| want(id) != Want::Release);
        changes.sort_unstable_by_key(|&(id, ..)| id);
        changes.dedup_by_key(|&mut (id, ..)| id);
        for &(id, sublevel, _) in &changes {
            self.set_sublevel(id, sublevel);
        }
        changes
    }

    /// The alphas to set at once; those that `fade` instead start fading at `now`.
    fn rested(
        &mut self,
        ids: impl IntoIterator<Item = WindowId>,
        want: impl Fn(WindowId) -> Rest,
        fade: bool,
        now: Instant,
    ) -> Vec<(WindowId, f32)> {
        let resend = std::mem::take(&mut self.resend);
        let fades = fade && !resend;
        let mut changes: Vec<(WindowId, f32)> = Vec::new();
        for id in ids {
            let a = match want(id) {
                Rest::At(a) if a.is_finite() => a.clamp(0.0, 1.0),
                Rest::At(_) => 1.0,
                Rest::Keep | Rest::Release => continue,
            };
            let unknown = self.unknown.contains(&id);
            if !(resend || self.goal(id) != a || unknown)
                || (a != 1.0 && self.unrested.contains(&id))
            {
                continue;
            }
            let from = self.opacity(id);
            if fades && !unknown && from != a {
                let fading = Fading {
                    from,
                    to: a,
                    start: now,
                };
                self.fadings.insert(id, fading);
            } else {
                self.fadings.remove(&id);
                changes.push((id, a));
            }
        }
        self.fadings
            .retain(|&id, _| matches!(want(id), Rest::At(_)));
        changes.extend(
            self.opacities
                .keys()
                .chain(&self.unknown)
                .filter(|&&id| want(id) == Rest::Release)
                .map(|&id| (id, 1.0)),
        );
        self.unrested
            .retain(|&id| !matches!(want(id), Rest::Release | Rest::At(1.0)));
        changes.sort_unstable_by_key(|&(id, _)| id);
        changes.dedup_by_key(|&mut (id, _)| id);
        for &(id, alpha) in &changes {
            self.unknown.remove(&id);
            self.set_opacity(id, alpha);
        }
        changes
    }

    /// The shadows to take (`false`) or give back.
    fn shadowed(
        &mut self,
        ids: impl IntoIterator<Item = WindowId>,
        want: impl Fn(WindowId) -> Shadow,
    ) -> Vec<(WindowId, bool)> {
        let mut changes: Vec<(WindowId, bool)> = ids
            .into_iter()
            .filter(|id| {
                !self.shaded.contains(id) && !self.unshaded.contains(id) && want(*id) == Shadow::Off
            })
            .map(|id| (id, false))
            .collect();
        changes.extend(
            self.shaded
                .iter()
                .filter(|&&id| want(id) == Shadow::On)
                .map(|&id| (id, true)),
        );
        self.unshaded.retain(|&id| want(id) != Shadow::On);
        changes.sort_unstable_by_key(|&(id, _)| id);
        changes.dedup_by_key(|&mut (id, _)| id);
        for &(id, shown) in &changes {
            if shown {
                self.shaded.remove(&id);
            } else {
                self.shaded.insert(id);
            }
        }
        changes
    }

    /// Sends the alphas of the fades where they are at `at`, in the `room` a frame has
    /// left; a fade whose timing is gone ends now.
    pub(super) fn fade_frame(
        &mut self,
        fade: &Animation,
        at: Instant,
        mut room: usize,
        updates: &mut Vec<WindowUpdate>,
    ) {
        let opacities = &mut self.opacities;
        self.fadings.retain(|id, f| {
            if room == 0 {
                return true;
            }
            let done = at >= f.start + fade.duration;
            let alpha = if done { f.to } else { f.at(fade, at) };
            // A frame that shows the same 8-bit alpha as the last one sent is
            // skipped: WindowServer composites the window again for every alpha it
            // is given, and a 0.95 to 1 fade has only 13 steps in 96 frames at
            // 120 Hz. The first frame of a fade and its end are always sent.
            let prev = opacities.get(id).copied().unwrap_or(1.0);
            if !done && at > f.start && quantize_alpha(alpha) == quantize_alpha(prev) {
                return true;
            }
            room -= 1;
            updates.push(update(*id, Show::Opacity { alpha }, None));
            if alpha == 1.0 {
                opacities.remove(id);
            } else {
                opacities.insert(*id, alpha);
            }
            !done
        });
    }
}

/// The alpha as the window's 8-bit compositing has it.
fn quantize_alpha(alpha: f32) -> u8 {
    (alpha.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn update(id: WindowId, show: Show, sublevel: Option<i32>) -> WindowUpdate {
    WindowUpdate {
        fit: Fit::Scale,
        clip: Clip::Keep,
        window: id.0,
        move_to: None,
        show,
        sublevel,
    }
}

impl Placer {
    /// Sends `items`, `per` in each request, as updates nothing waits for.
    fn send_updates<T: Copy>(
        &mut self,
        items: &[T],
        per: usize,
        mut entries: impl FnMut(T, &mut Vec<WindowUpdate>),
    ) {
        for chunk in items.chunks(per) {
            let mut updates = self.spare_update();
            for &item in chunk {
                entries(item, &mut updates.0);
            }
            if !self.send_update(updates) {
                return;
            }
        }
    }

    fn send_update(&mut self, (updates, statuses): (Vec<WindowUpdate>, Vec<MoveStatus>)) -> bool {
        let batch = self.batch();
        self.send(Request::Update {
            batch,
            updates,
            verify: false,
            statuses,
        })
    }

    /// Brings `id` to the front of its level, with its companion right above it, in
    /// one transaction: Hyprland raises the window a drag picks up.
    /// [`meguri_sys::process::focus_window`] makes it key, but may leave it where it
    /// is among the windows of an app already in front. A window no longer on screen
    /// by then (minimized, or hidden with its app) is left out by the bridge, so
    /// nothing waits for the answer.
    pub fn raise(&mut self, id: WindowId, companion: Option<Companion>) {
        self.raise_all(&[(id, companion)]);
    }

    pub fn raises(&self) -> bool {
        self.up && self.raises
    }

    /// The last of `windows` ends up in front.
    pub fn raise_all(&mut self, windows: &[(WindowId, Option<Companion>)]) {
        if !self.raises() || windows.is_empty() {
            return;
        }
        let mut sent = self.spare_update();
        for &(id, companion) in windows {
            sent.0.push(update(id, Show::Raise, None));
            let over = Show::Over { window: id.0 };
            if let Some(c) = companion {
                sent.0.push(update(WindowId(c.window), over, None));
            }
            // A stand-in on screen stays over it.
            if let Some(w) = self.stand_ins.on_screen(id) {
                sent.0.push(update(WindowId(w), over, None));
            }
        }
        self.send_update(sent);
    }

    /// Puts each companion into its window's ordering group, right above it ([`Show::Group`]),
    /// one request per [`MAX_MOVES`]: WindowServer then orders it with the window, also
    /// when it brings the window to the front itself on a click, which would otherwise
    /// leave the companion under the window's shadow. Nothing waits for the answer: a
    /// companion left out (warned of once) is ordered over its window again when the
    /// window is reordered, as without a group.
    pub fn group(&mut self, companions: &[(WindowId, u32)]) {
        // Made (or the bridge is back): a tile peeking in without it takes it along.
        for &(id, _) in companions {
            self.peek_companion_made(id);
        }
        if !self.up || !self.groups {
            return;
        }
        self.send_updates(companions, MAX_MOVES, |(id, companion), u| {
            u.push(update(
                WindowId(companion),
                Show::Group { window: id.0 },
                None,
            ));
        });
    }

    /// Whether the bridge came back since this was last asked: on a new
    /// connection, and maybe to a Dock started again, it may have missed companions
    /// made meanwhile (or forgotten every group), and all are to be grouped again.
    /// Grouping one again changes nothing.
    pub fn take_regroup(&mut self) -> bool {
        std::mem::take(&mut self.regroup)
    }

    #[cfg(test)]
    pub fn group_warned(&self) -> bool {
        self.attrs.group_warned()
    }

    /// Warns once, with its status, of a group the bridge did not apply to a window
    /// still `open`. A window that closed between its companion being made and the
    /// group reaching the bridge is refused as one no longer there: nothing went
    /// wrong, and it neither warns nor uses up the one warning.
    pub fn warn_group_failures(&mut self, open: impl Fn(WindowId) -> bool) {
        self.attrs.warn_group_failures(open);
    }

    pub fn layers(&self) -> bool {
        self.up && self.layers
    }

    #[cfg(test)]
    pub fn set_layers(&mut self, layers: bool) {
        self.layers = layers;
    }

    pub fn sublevel(&self, id: WindowId) -> i32 {
        self.attrs.sublevel(id)
    }

    /// Only windows whose sublevel changes are sent; one released is given 0 back,
    /// which also lets the bridge forget a window that is gone, without its
    /// companion (which goes with it).
    pub fn layer(
        &mut self,
        ids: impl IntoIterator<Item = WindowId>,
        want: impl Fn(WindowId) -> Want,
        companions: &impl Companions,
    ) {
        if !self.layers() {
            return;
        }
        let changes = self.attrs.layered(ids, want);
        // Each window takes up to two entries.
        self.send_updates(&changes, MAX_MOVES / 2, |(id, sublevel, along), u| {
            u.push(update(id, Show::Keep, Some(sublevel)));
            if along && let Some(c) = companions.companion(id) {
                let over = Show::Over { window: id.0 };
                u.push(update(WindowId(c.window), over, Some(sublevel)));
            }
        });
    }

    pub fn rests(&self) -> bool {
        self.up && self.fades
    }

    /// The alpha `id` was asked to rest at, as far as known (1 if none): mid-fade,
    /// the one the last frame sent.
    #[cfg(test)]
    pub fn opacity(&self, id: WindowId) -> f32 {
        self.attrs.opacity(id)
    }

    /// Only changes are sent, plus every window once after the bridge came back and one
    /// whose alpha is unknown after a refusal; one released is given 1 back, which also
    /// lets the bridge forget a window that is gone. Companions keep theirs. A fade
    /// (`fadeSwitch`) applies only to a known alpha: one released, and every window
    /// after the bridge came back, are set at once.
    pub fn rest(
        &mut self,
        ids: impl IntoIterator<Item = WindowId>,
        want: impl Fn(WindowId) -> Rest,
    ) {
        self.rest_at(ids, want, Instant::now());
    }

    pub(super) fn rest_at(
        &mut self,
        ids: impl IntoIterator<Item = WindowId>,
        want: impl Fn(WindowId) -> Rest,
        now: Instant,
    ) {
        if !self.rests() {
            return;
        }
        let fade = self.switch_fade.is_some() && self.animation.is_some();
        let changes = self.attrs.rested(ids, want, fade, now);
        self.send_updates(&changes, MAX_MOVES, |(id, alpha), u| {
            u.push(update(id, Show::Opacity { alpha }, None));
        });
    }

    /// Fades under way take the new timing as they go, and end at the next frame without one.
    pub fn set_switch_fade(&mut self, fade: Option<Animation>) {
        self.switch_fade = fade.filter(|a| !a.duration.is_zero());
    }

    pub fn shades(&self) -> bool {
        self.up && self.shades
    }

    /// Also asks every window whose shadow was taken, which is given it back when it
    /// wants it (also when it is gone, which lets the bridge forget it).
    pub fn shade(
        &mut self,
        ids: impl IntoIterator<Item = WindowId>,
        want: impl Fn(WindowId) -> Shadow,
    ) {
        if !self.shades() {
            return;
        }
        let changes = self.attrs.shadowed(ids, want);
        self.send_updates(&changes, MAX_MOVES, |(id, shown), u| {
            u.push(update(id, Show::Shadow { shown }, None));
        });
    }
}
