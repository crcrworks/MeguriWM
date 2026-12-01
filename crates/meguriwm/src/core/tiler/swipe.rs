//! A tape swiped with two fingers (the modifier held as it begins), wheel notches
//! over a tape, and clicks: what they do to the camera and the focus.

use super::Tiler;
use crate::core::inbox::Action;
use meguri_core::{
    Command, Direction, FocusTrigger, LayoutCommand, Point, ScrollingCommand, WindowId, Workspace,
    World, scrolling::ScrollFocusArg,
};
use meguri_sys::{
    input::{Click, MomentumPhase, ScrollEvent, ScrollPhase},
    skylight::{self, ConnectionId},
};
use objc2_core_foundation::CGPoint;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// How much of the fingers' move past an end of the tape the camera follows.
pub(super) const RUBBERBAND: f64 = 0.35;
/// The samples the speed at release is taken from: the last ones only, as a swipe
/// slows before the fingers lift.
pub(super) const VELOCITY_WINDOW: Duration = Duration::from_millis(60);
/// A swipe that heard nothing for this long is landed at zero speed: an insurance
/// net if `Ended` was somehow lost without hitting the dedicated cancel paths, long
/// enough that resting fingers on the trackpad to peek at a column is not cut short.
pub(super) const GESTURE_TIMEOUT: Duration = Duration::from_secs(8);
/// After a drag is let go of, how long the focus it gave still does not scroll its
/// tape: macOS may report it after the button is up.
pub(super) const DRAG_FOCUS_GRACE: Duration = Duration::from_millis(150);

/// What the trackpad and the wheel may do (`meguriwm.scrolling.*`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Wheels {
    pub(super) trackpad: bool,
    pub(super) speed: f64,
    pub(super) invert: bool,
    pub(super) wheel: bool,
}

impl Default for Wheels {
    fn default() -> Self {
        Self {
            trackpad: true,
            speed: 1.0,
            invert: false,
            wheel: true,
        }
    }
}

impl Wheels {
    /// How far the camera goes for a scroll of `delta_x` points. macOS already turned
    /// the delta for natural scrolling; the camera goes against the fingers, so the
    /// tape follows them.
    pub(super) fn camera_dx(&self, delta_x: f64) -> f64 {
        let sign = if self.invert { -1.0 } else { 1.0 };
        -delta_x * self.speed * sign
    }
}

/// A swipe under way on the tape of `ws`.
#[derive(Clone, Debug)]
pub(super) struct ScrollGesture {
    pub(super) ws: Workspace,
    /// Where the camera is shown: `raw_camera_x` with what is past an end damped.
    pub(super) camera_x: f64,
    /// Where the fingers alone put it.
    pub(super) raw_camera_x: f64,
    /// The camera with the first column at the left of the work area, and with the
    /// last at its right.
    pub(super) range: (f64, f64),
    /// `(when, camera_x)` of the `Changed` events of the last [`VELOCITY_WINDOW`].
    samples: VecDeque<(Instant, f64)>,
    /// When the last event of the swipe came.
    pub(super) last_at: Instant,
}

impl ScrollGesture {
    pub(super) fn new(ws: Workspace, camera_x: f64, range: (f64, f64), at: Instant) -> Self {
        let range = (range.0.min(range.1), range.0.max(range.1));
        Self {
            ws,
            camera_x,
            raw_camera_x: camera_x,
            range,
            samples: VecDeque::new(),
            last_at: at,
        }
    }

    /// Moves the camera `dx` points; `sample`: a `Changed` event, which the speed at
    /// release is taken from. Returns where the camera is shown.
    pub(super) fn shift(&mut self, dx: f64, at: Instant, sample: bool) -> f64 {
        if dx.is_finite() {
            self.raw_camera_x += dx;
        }
        self.camera_x = rubberband(self.raw_camera_x, self.range);
        self.last_at = self.last_at.max(at);
        if sample {
            self.samples.push_back((at, self.camera_x));
            while self
                .samples
                .front()
                .is_some_and(|&(t, _)| t + VELOCITY_WINDOW < at)
            {
                self.samples.pop_front();
            }
        }
        self.camera_x
    }

    /// Points a second the camera moved in the [`VELOCITY_WINDOW`] before the fingers
    /// lifted at `release_at`: none if they rested still on the trackpad meanwhile.
    pub(super) fn velocity_at(&self, release_at: Instant) -> f64 {
        let from = release_at.checked_sub(VELOCITY_WINDOW);
        velocity(
            self.samples
                .iter()
                .copied()
                .filter(|&(t, _)| from.is_none_or(|from| t >= from)),
        )
    }

    /// Whether nothing came for [`GESTURE_TIMEOUT`] before `now`.
    pub(super) fn stale(&self, now: Instant) -> bool {
        now >= self.deadline()
    }

    pub(super) fn deadline(&self) -> Instant {
        self.last_at + GESTURE_TIMEOUT
    }
}

/// `x` with what is past `range` followed at [`RUBBERBAND`].
pub(super) fn rubberband(x: f64, (lo, hi): (f64, f64)) -> f64 {
    if x < lo {
        lo - (lo - x) * RUBBERBAND
    } else if x > hi {
        hi + (x - hi) * RUBBERBAND
    } else {
        x
    }
}

/// The slope of the least-squares line through `samples` (points a second); 0 with
/// fewer than two of them or no time between them.
pub(super) fn velocity(samples: impl IntoIterator<Item = (Instant, f64)>) -> f64 {
    let samples: Vec<(Instant, f64)> = samples.into_iter().collect();
    let Some(&(first, _)) = samples.first() else {
        return 0.0;
    };
    if samples.len() < 2 {
        return 0.0;
    }
    let n = samples.len() as f64;
    let t = |at: Instant| at.saturating_duration_since(first).as_secs_f64();
    let mean_t = samples.iter().map(|&(at, _)| t(at)).sum::<f64>() / n;
    let mean_x = samples.iter().map(|&(_, x)| x).sum::<f64>() / n;
    let (mut num, mut den) = (0.0, 0.0);
    for &(at, x) in &samples {
        let dt = t(at) - mean_t;
        num += dt * (x - mean_x);
        den += dt * dt;
    }
    if den <= f64::EPSILON {
        return 0.0;
    }
    let v = num / den;
    if v.is_finite() { v } else { 0.0 }
}

/// Which way a wheel notch of `delta_x`, `delta_y` moves the focus: up (or a tilt
/// left) to the column on the left. `None` for none.
pub(super) fn wheel_direction(delta_x: f64, delta_y: f64) -> Option<Direction> {
    let delta = if delta_x.abs() > delta_y.abs() {
        delta_x
    } else {
        delta_y
    };
    if delta > 0.0 {
        Some(Direction::Left)
    } else if delta < 0.0 {
        Some(Direction::Right)
    } else {
        None
    }
}

impl Tiler {
    /// A scroll the scroll tap took. The momentum after the fingers lift is
    /// swallowed by the tap and does nothing here: the camera springs from the speed
    /// it had.
    pub(in crate::core) fn on_scroll(
        &mut self,
        world: &World,
        ev: ScrollEvent,
        actions: &mut Vec<Action>,
    ) {
        if self.stopping.is_some() {
            return;
        }
        if !ev.continuous {
            self.wheel_notch(world, ev);
            return;
        }
        if !self.wheels.trackpad {
            self.abandon_swipe();
            return;
        }
        if ev.momentum != MomentumPhase::None {
            return;
        }
        match ev.phase {
            ScrollPhase::Began => {
                self.abandon_swipe();
                self.begin_swipe(world, ev);
            }
            ScrollPhase::Changed => {
                if self.gesture.is_none() {
                    // Its `Began` went by while the tap was off.
                    self.begin_swipe(world, ev);
                } else {
                    self.swipe(ev);
                }
            }
            ScrollPhase::Ended => self.end_swipe(world, false, ev.at, actions),
            ScrollPhase::Cancelled => self.end_swipe(world, true, ev.at, actions),
            ScrollPhase::None | ScrollPhase::MayBegin => {}
        }
    }

    pub(super) fn swiping(&self) -> Option<Workspace> {
        self.gesture.as_ref().map(|g| g.ws)
    }

    fn begin_swipe(&mut self, world: &World, ev: ScrollEvent) {
        let at = Point {
            x: ev.location.x,
            y: ev.location.y,
        };
        let Some((ws, _work, camera_x, range)) = self.tiling.scrolling_workspace_at(at, world)
        else {
            return;
        };
        // From where the camera is shown: a fling still landing, or one caught
        // mid-way, goes on from there without a jump.
        let shown_x = self.placer.camera_x(ws, ev.at).unwrap_or(camera_x);
        let mut gesture = ScrollGesture::new(ws, shown_x, range, ev.at);
        let dx = self.wheels.camera_dx(ev.delta_x);
        let cx = gesture.shift(dx, ev.at, ev.phase == ScrollPhase::Changed);
        self.gesture = Some(gesture);
        // Without transforms the placer moves nothing until the fingers lift: only
        // where the camera is going is followed.
        self.placer.set_scroll_camera(ws, cx);
    }

    fn swipe(&mut self, ev: ScrollEvent) {
        let dx = self.wheels.camera_dx(ev.delta_x);
        let Some(gesture) = &mut self.gesture else {
            return;
        };
        let cx = gesture.shift(dx, ev.at, true);
        let ws = gesture.ws;
        self.placer.set_scroll_camera(ws, cx);
    }

    /// The fingers lifted (or macOS called the swipe off, which lands where it is
    /// without the speed): the camera springs to the column nearest where it was
    /// heading, which gets the focus, and the layout is done again and saved. A tape
    /// no longer shown (switched away from meanwhile) is not landed on: nothing of it
    /// is to be focused.
    fn end_swipe(
        &mut self,
        world: &World,
        cancelled: bool,
        release_at: Instant,
        actions: &mut Vec<Action>,
    ) {
        if self
            .gesture
            .as_ref()
            .is_some_and(|g| !self.tape_shown(g.ws))
        {
            self.abandon_swipe();
            return;
        }
        let Some(gesture) = self.gesture.take() else {
            return;
        };
        let now = Instant::now();
        let vx = if cancelled {
            0.0
        } else {
            gesture.velocity_at(release_at)
        };
        match self
            .tiling
            .scrolling_finish_swipe(gesture.ws, gesture.camera_x, vx, world)
        {
            Some((target, focus, warp)) => {
                self.placer
                    .finish_scroll_camera(gesture.ws, gesture.camera_x, target, vx, now);
                if let Some(id) = focus
                    && self.tiling.focused_window(world) != Some(id)
                {
                    self.focus(world, id, actions);
                }
                self.swipe_warp = focus.filter(|_| warp);
            }
            None => self.placer.cancel_scroll_camera(gesture.ws, now),
        }
        self.lay_out_again();
    }

    /// Whether the last layout shows the tape of `ws`.
    fn tape_shown(&self, ws: Workspace) -> bool {
        self.tiling
            .scrolling_cameras()
            .iter()
            .any(|c| c.workspace == ws && c.on_active_tape)
    }

    /// A swipe whose end will not come (the trackpad turned off, another begun, the
    /// displays rearranging, its tape gone): the camera goes back where the layout
    /// has it, and the layout is done again (and saved) once more.
    pub(in crate::core) fn abandon_swipe(&mut self) {
        if let Some(gesture) = self.gesture.take() {
            self.placer.cancel_scroll_camera(gesture.ws, Instant::now());
            self.lay_out_again();
        }
    }

    /// What is given up by `now`: a swipe that heard nothing for
    /// [`GESTURE_TIMEOUT`] (landed cleanly at zero speed on the nearest column), and
    /// the hold on the focus a drag let go of gave.
    pub(in crate::core) fn expire(
        &mut self,
        world: &World,
        now: Instant,
        actions: &mut Vec<Action>,
    ) {
        if self.gesture.as_ref().is_some_and(|g| g.stale(now)) {
            self.end_swipe(world, true, now, actions);
        }
        if self
            .drag_released_at
            .is_some_and(|at| now >= at + DRAG_FOCUS_GRACE)
        {
            self.drag_released_at = None;
            self.tiling.set_pointer_held(false);
        }
    }

    /// When [`Tiler::expire`] has something to do.
    pub(super) fn expiry(&self) -> Option<Instant> {
        self.gesture
            .as_ref()
            .map(ScrollGesture::deadline)
            .into_iter()
            .chain(self.drag_released_at.map(|at| at + DRAG_FOCUS_GRACE))
            .min()
    }

    /// A notch moves the focus a column of the tape under the pointer, as
    /// `layoutmsg focus l` / `r` does there; over a display without a tape, or an
    /// empty one, nothing.
    fn wheel_notch(&mut self, world: &World, ev: ScrollEvent) {
        if !self.wheels.wheel {
            return;
        }
        let Some(dir) = wheel_direction(ev.delta_x, ev.delta_y) else {
            return;
        };
        let at = Point {
            x: ev.location.x,
            y: ev.location.y,
        };
        let Some((ws, ..)) = self.tiling.scrolling_workspace_at(at, world) else {
            return;
        };
        let Some(subject) = self
            .tiling
            .scrolling_cameras()
            .iter()
            .find(|c| c.workspace == ws)
            .and_then(|c| c.active_window)
        else {
            return;
        };
        let command = Command::Layout(LayoutCommand::Scrolling(ScrollingCommand::Focus(
            ScrollFocusArg::Dir(dir),
        )));
        self.early.push((command, Some(subject)));
        self.lay_out_again();
    }

    /// Whether the pointer moving may focus now: not while a swipe holds a camera,
    /// nor while one moves or just stopped ([`Placer::camera_animating`], with its
    /// cooldown), as the fingers that moved it rest on the trackpad.
    ///
    /// [`Placer::camera_animating`]: crate::place::Placer::camera_animating
    pub(super) fn camera_still(&self, now: Instant) -> bool {
        self.gesture.is_none() && !self.placer.camera_animating(now)
    }

    /// The left button. A click (not a drag) let go of on a column partly in view
    /// brings it in; while the button is down, the focus it gave does not scroll yet.
    pub(in crate::core) fn on_click(&mut self, world: &World, cid: ConnectionId, click: Click) {
        match click {
            Click::Down(_) => {
                self.drag_released_at = None;
                self.tiling.set_pointer_held(true);
            }
            Click::Up { dragged: true, .. } => {
                // A selection dragged in a column partly in view: the focus it gave
                // may be reported only now, and is to scroll no more than while the
                // button was down. Held a little longer ([`Tiler::expire`]).
                self.drag_released_at = Some(Instant::now());
            }
            Click::Up { at, dragged: false } => {
                self.drag_released_at = None;
                self.tiling.set_pointer_held(false);
                if self.stopping.is_some() || self.tiling.dragging().is_some() {
                    return;
                }
                let clicked = self.clicked(world, cid, at);
                self.click_on(world, clicked);
            }
        }
    }

    /// A click let go of on `clicked` brings it in.
    pub(super) fn click_on(&mut self, world: &World, clicked: Option<Clicked>) {
        match clicked {
            Some(Clicked::Visible(id)) => {
                if self
                    .tiling
                    .focus_scrolling_window(id, FocusTrigger::Click, world)
                {
                    self.lay_out_again();
                }
            }
            // Shown where it is parked from, the click went to what is under it:
            // focused as by a command, which brings it in. Not on a tape that
            // scrolls no more: focused there, it would type (its IME, its menus)
            // in its corner.
            Some(Clicked::Peek(id)) => {
                let inhibited = self
                    .tiling
                    .scroll_hints()
                    .get(&id)
                    .is_some_and(|h| self.tiling.scroll_inhibited(h.workspace));
                if inhibited {
                    return;
                }
                self.early.push((Command::FocusWindow(id), None));
                self.lay_out_again();
            }
            None => {}
        }
    }

    /// The tile clicked: WindowServer's under the pointer.
    fn clicked(&self, world: &World, cid: ConnectionId, at: CGPoint) -> Option<Clicked> {
        let own = std::process::id() as i32;
        let wid = skylight::window_at(cid, at, own);
        // The desktop (its picture and icons) is below every normal window. It
        // matters only for a tile peeking in, which it may be over.
        let peeks = self
            .tiling
            .scroll_hints()
            .values()
            .any(|h| h.peek_transform && h.on_active_tape);
        let desktop = peeks
            && wid.is_some_and(|wid| {
                skylight::query_windows(cid, &[wid], 0)
                    .and_then(|q| q.records.into_iter().find(|r| r.id == wid))
                    .is_some_and(|r| r.level < 0)
            });
        self.clicked_tile(
            world,
            wid.map(WindowId),
            desktop,
            Point { x: at.x, y: at.y },
        )
    }

    /// The tile of a tape clicked at `at`, with `under` WindowServer's window there:
    /// the one focused only if WindowServer found none. A window that is no tile (a
    /// bar, the Dock, a menu, a floating window) is clicked, not a tile under it, and
    /// the point is to be on the tile where its tape has it. Over nothing but the
    /// desktop (`under_desktop`), a tile peeking in from where it is parked, where
    /// it shows: WindowServer finds it at its frame, not there. Should it find it
    /// where it shows (hit-testing it as transformed), that is the same click.
    pub(super) fn clicked_tile(
        &self,
        world: &World,
        under: Option<WindowId>,
        under_desktop: bool,
        at: Point,
    ) -> Option<Clicked> {
        let hints = self.tiling.scroll_hints();
        let shows_at = |h: &meguri_core::ScrollHint| {
            h.peek_transform
                && h.on_active_tape
                && h.viewport_clip
                    .is_some_and(|b| contains(h.logical.intersection(&b), at))
        };
        if under.is_none() || under_desktop {
            let peek = hints.iter().find(|(_, h)| shows_at(h));
            if let Some((&id, _)) = peek {
                return Some(Clicked::Peek(id));
            }
        } else if let Some(id) = under
            && hints.get(&id).is_some_and(shows_at)
        {
            return Some(Clicked::Peek(id));
        }
        let id = match under {
            Some(_) if under_desktop => return None,
            Some(id) => id,
            None => self.tiling.focused_window(world)?,
        };
        let on_it = self.tiling.is_tiled(id)
            && !self.tiling.is_physically_parked(id)
            && hints.get(&id).is_some_and(|h| h.logical.contains(at));
        on_it.then_some(Clicked::Visible(id))
    }

    /// The narrowest the app lets `id` go, border not included: its column, if it
    /// is on a tape, is never laid out narrower. Kept until the window is on one.
    pub(in crate::core) fn on_min_width(&mut self, world: &World, id: WindowId, width: f64) {
        if !width.is_finite() || width <= 0.0 {
            return;
        }
        self.min_widths.insert(id, width);
        self.report_min_widths(world);
    }

    /// The widths of [`Tiler::on_min_width`] for windows now on a tape.
    pub(super) fn report_min_widths(&mut self, world: &World) {
        if self.min_widths.is_empty() {
            return;
        }
        let border = self.border_width.unwrap_or(0.0);
        let mut relayout = false;
        let tiling = &mut self.tiling;
        self.min_widths.retain(|&id, &mut width| {
            if world.window(id).is_none() {
                return false;
            }
            let on_tape = tiling
                .window_layout_info(id, world)
                .is_some_and(|(kind, _)| kind == meguri_core::LayoutKind::Scrolling);
            if !on_tape {
                return true;
            }
            relayout |= tiling.report_min_width(id, width + 2.0 * border, world);
            false
        });
        if relayout {
            self.lay_out_again();
        }
    }
}

/// What a click let go of is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Clicked {
    /// A tile at its frame, in view (or partly).
    Visible(WindowId),
    /// A tile parked and shown peeking in.
    Peek(WindowId),
}

/// Whether `r`, not empty, holds `at`.
fn contains(r: meguri_core::Rect, at: Point) -> bool {
    r.size.width > 0.0 && r.size.height > 0.0 && r.contains(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> Workspace {
        Workspace::numbered(1)
    }

    fn ms(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn the_speed_is_the_slope_of_the_samples() {
        let t0 = Instant::now();
        // 2 points a millisecond: 2000 a second, exactly.
        let samples = (0..6).map(|i| (ms(t0, i * 8), 100.0 + 16.0 * i as f64));
        assert!((velocity(samples) - 2000.0).abs() < 1e-6);
        // Noise around a line still gives about its slope.
        let noisy =
            [(0, 0.0), (8, 9.0), (16, 15.0), (24, 25.0), (32, 31.0)].map(|(t, x)| (ms(t0, t), x));
        let v = velocity(noisy);
        assert!((v - 975.0).abs() < 1e-6, "{v}");
    }

    #[test]
    fn too_few_samples_or_no_time_give_no_speed() {
        let t0 = Instant::now();
        assert_eq!(velocity([]), 0.0);
        assert_eq!(velocity([(t0, 5.0)]), 0.0);
        assert_eq!(velocity([(t0, 5.0), (t0, 50.0)]), 0.0);
    }

    #[test]
    fn past_an_end_the_camera_follows_the_fingers_damped() {
        let range = (0.0, 1000.0);
        assert_eq!(rubberband(500.0, range), 500.0);
        assert_eq!(rubberband(-100.0, range), -35.0);
        assert_eq!(rubberband(1200.0, range), 1070.0);
    }

    #[test]
    fn a_gesture_damps_from_where_the_fingers_are_not_from_where_it_shows() {
        let t0 = Instant::now();
        let mut g = ScrollGesture::new(ws(), 0.0, (0.0, 400.0), t0);
        assert_eq!(g.shift(-100.0, t0, true), -35.0);
        assert_eq!(g.raw_camera_x, -100.0);
        // Back by 100: at the end again, not 65 past it.
        assert_eq!(g.shift(100.0, ms(t0, 8), true), 0.0);
        assert_eq!(g.shift(f64::NAN, ms(t0, 16), true), 0.0);
    }

    #[test]
    fn the_speed_at_release_is_of_the_last_60_ms_of_changes_only() {
        let t0 = Instant::now();
        let mut g = ScrollGesture::new(ws(), 0.0, (-1e6, 1e6), t0);
        // A fast start, long before the release, then 1 point a millisecond.
        g.shift(500.0, t0, true);
        for i in 1..=10 {
            g.shift(8.0, ms(t0, 200 + i * 8), true);
        }
        let v = g.velocity_at(ms(t0, 280));
        assert!((v - 1000.0).abs() < 1e-6, "{v}");
        // The `Began` delta moves it but is no sample: a single sample after it
        // gives no speed.
        let mut began = ScrollGesture::new(ws(), 0.0, (-1e6, 1e6), t0);
        began.shift(40.0, t0, false);
        began.shift(4.0, ms(t0, 8), true);
        assert_eq!(began.camera_x, 44.0);
        assert_eq!(began.velocity_at(ms(t0, 8)), 0.0);
    }

    #[test]
    fn fingers_resting_before_they_lift_fling_nothing() {
        let t0 = Instant::now();
        let mut g = ScrollGesture::new(ws(), 0.0, (-1e6, 1e6), t0);
        for i in 1..=6 {
            g.shift(16.0, ms(t0, i * 8), true);
        }
        // Lifted at once: as fast as they went.
        assert!((g.velocity_at(ms(t0, 48)) - 2000.0).abs() < 1e-6);
        // Lifted after resting 200 ms: no `Changed` came meanwhile, and the
        // samples of before are too old.
        assert_eq!(g.velocity_at(ms(t0, 248)), 0.0);
        // Resting 30 ms: only the samples of the 60 ms before the lift count.
        let v = g.velocity_at(ms(t0, 78));
        assert!((v - 2000.0).abs() < 1e-6, "{v}");
    }

    #[test]
    fn a_swipe_that_hears_nothing_goes_stale() {
        let t0 = Instant::now();
        let mut g = ScrollGesture::new(ws(), 0.0, (0.0, 400.0), t0);
        let at = ms(t0, 500);
        g.shift(10.0, at, true);
        assert!(!g.stale(at + GESTURE_TIMEOUT - Duration::from_millis(1)));
        assert!(g.stale(at + GESTURE_TIMEOUT));
    }

    #[test]
    fn a_range_given_backwards_is_turned_round() {
        let g = ScrollGesture::new(ws(), 0.0, (400.0, 0.0), Instant::now());
        assert_eq!(g.range, (0.0, 400.0));
    }

    #[test]
    fn the_camera_goes_against_the_fingers_unless_inverted() {
        let mut w = Wheels {
            speed: 2.0,
            ..Wheels::default()
        };
        assert_eq!(w.camera_dx(10.0), -20.0);
        w.invert = true;
        assert_eq!(w.camera_dx(10.0), 20.0);
    }

    #[test]
    fn a_notch_up_or_left_focuses_the_column_on_the_left() {
        assert_eq!(wheel_direction(0.0, 1.0), Some(Direction::Left));
        assert_eq!(wheel_direction(0.0, -1.0), Some(Direction::Right));
        assert_eq!(wheel_direction(3.0, -1.0), Some(Direction::Left));
        assert_eq!(wheel_direction(-3.0, 1.0), Some(Direction::Right));
        assert_eq!(wheel_direction(0.0, 0.0), None);
    }
}
