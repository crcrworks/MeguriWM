//! Borders around the windows of the apps in scope, as Hyprland draws them
//! ([`meguri_core::border`]): an overlay per window ([`meguri_sys::overlay`]),
//! ordered right above it at its level and sublevel. Core Animation overlays where
//! they work, kept in a pool for the next window ([`pool`]), with gradients, a turning
//! `borderangle` and a glow; CPU ones, a solid ring of the first colour, otherwise.

mod painter;
mod pool;

use crate::{
    core::Inbox,
    place::{Companion, Companions},
};
use meguri_core::{
    Animation, BorderAngle, Fade, Glow, Look, Manage, Pid, Rect, Size, Style, Window, WindowId,
    World, border::QuantizedLook, window_rule::BorderColor,
};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

const EPSILON: f64 = 0.5;
/// Threshold for sending a new [`Op::Fit`] while Dock scales a Core Animation border.
const FIT_EPSILON: f64 = 0.1;
/// How long fades may stop before the core ticks them itself (the display link
/// stops while its display sleeps).
const TICK_SLACK: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Op {
    Make {
        id: WindowId,
        make: u64,
        frame: Rect,
        scale: f64,
        color: Look,
    },
    Raise {
        id: WindowId,
        level: i32,
        sublevel: i32,
        space: bool,
        show: bool,
    },
    /// At alpha 0: it stays in its window's ordering group, and WindowServer may
    /// order it in again along with the window.
    Hide {
        id: WindowId,
    },
    /// Whatever the bridge last showed it as. With `settle`, answered with
    /// [`Reply::Settled`] even when there is no overlay.
    Place {
        id: WindowId,
        frame: Rect,
        color: Look,
        settle: bool,
    },
    Recolor {
        id: WindowId,
        color: Look,
    },
    /// A turn of its gradient, as its window is focused (`borderangle` once).
    Spin {
        id: WindowId,
    },
    /// How every gradient turns, and how the glow lights the windows, from now on.
    Restyle {
        angle: Option<BorderAngle>,
        glow: Glow,
    },
    /// Keeps its frame: the bridge shows it scaled from that frame, and the window
    /// from `window`. Reshaping it instead took WindowServer up to 500 ms while apps
    /// resized, holding back the painter and at times the app's resize.
    Curve {
        id: WindowId,
        window: Size,
    },
    /// Core Animation borders only: Dock scales the overlay to `outset(shown, width)`;
    /// redraw the ring and inner glow compensated in overlay-local coordinates so every
    /// edge stays `width` wide with screen-space corner radii `corners`.
    Fit {
        id: WindowId,
        shown: Size,
        corners: Size,
    },
    Release {
        id: WindowId,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reply {
    /// `radius`: the window's corner radius (points) as WindowServer gives it.
    Made {
        id: WindowId,
        make: u64,
        window: u32,
        radius: f64,
    },
    Failed {
        id: WindowId,
        make: u64,
    },
    Settled {
        id: WindowId,
    },
    /// The painter fell back from Core Animation to CPU overlays.
    CpuFallback,
}

/// What the layout and the placer say of the windows, for their borders.
pub trait Placement {
    fn in_scope(&self, pid: Pid) -> bool;
    /// Shown elsewhere by the placer: its border must not follow its frame.
    fn away(&self, id: WindowId) -> bool;
    /// Out of sight: its border is ordered out.
    fn parked(&self, id: WindowId) -> bool;
    fn sublevel(&self, id: WindowId) -> i32;
    /// Whether the bridge layers shown companions along with their windows
    /// (`Placer::layer`).
    fn dock_layered(&self) -> bool;
    /// When `id` is held elsewhere by the placer (e.g. an unanimated resize), its
    /// visual size and the window size Dock scales it from (`None` when clipped).
    fn shown(&self, _id: WindowId) -> Option<(Size, Option<Size>)> {
        None
    }
    /// What its window rules give it, `focused` being the window their `focus` matches:
    /// `None` for no border, else its colours over the style's.
    fn rule(&self, _id: WindowId, _focused: Option<WindowId>) -> Option<BorderColor> {
        Some(BorderColor::default())
    }
}

pub struct Borders {
    painter: Option<mpsc::Sender<Vec<Op>>>,
    ops: Vec<Op>,
    style: Style,
    /// Whether the painter uses Core Animation overlays (compensating scale in place).
    ca: bool,
    borders: HashMap<WindowId, Border>,
    failed: HashSet<WindowId>,
    warned: bool,
    last_tick: Instant,
    ungrouped: Vec<WindowId>,
    /// An answer to any but the last [`Op::Make`] of a window is not about the
    /// border it has now.
    makes: u64,
}

struct Border {
    make: u64,
    window: Option<u32>,
    around: Rect,
    /// `around`'s size, unless the window was resized while the placer showed it
    /// elsewhere.
    curved: Size,
    /// Last `(shown, corners)` sent via [`Op::Fit`] while Dock scales a CA border.
    fitted: Option<(Size, Size)>,
    scale: f64,
    level: i32,
    sublevel: i32,
    shown: bool,
    fade: Fade,
    sent: QuantizedLook,
    /// The painter's [`painter::FALLBACK_RADIUS`] until it reads the window's.
    radius: f64,
    /// Whether its window was focused the last time it showed: a turn of
    /// `borderangle` is for the focus coming, not for a rule changing the colours.
    active: bool,
    /// Ordered out by a window rule. No companion then: a slide's alphas would bring
    /// it back as it ends, and nothing would order it out again.
    ruled_out: bool,
}

impl Borders {
    pub fn spawn(style: Style, inbox: Arc<Inbox>) -> std::io::Result<Self> {
        Ok(Self::painting_to(
            style,
            painter::ca_enabled(),
            painter::spawn(style, inbox)?,
        ))
    }

    #[cfg(test)]
    pub(crate) fn detached() -> (Self, mpsc::Receiver<Vec<Op>>) {
        Self::detached_with_ca(false)
    }

    #[cfg(test)]
    pub(crate) fn detached_with_ca(ca: bool) -> (Self, mpsc::Receiver<Vec<Op>>) {
        let (tx, rx) = mpsc::channel();
        let mut borders = Self::painting_to(Style::default(), ca, tx);
        borders.stop_fading();
        (borders, rx)
    }

    fn painting_to(style: Style, ca: bool, painter: mpsc::Sender<Vec<Op>>) -> Self {
        Self {
            painter: Some(painter),
            ops: Vec::new(),
            style,
            ca,
            borders: HashMap::new(),
            failed: HashSet::new(),
            warned: false,
            last_tick: Instant::now(),
            ungrouped: Vec::new(),
            makes: 0,
        }
    }

    /// The colours, the fade, `borderangle` and the glow; the width stays as it
    /// started (it sizes the overlays). The glow is within the window, so it can change
    /// at once: its colours with each border's look, the rest by [`Op::Restyle`].
    pub fn set_style(&mut self, style: Style) {
        let reach = |g: &Glow| (g.enabled, g.range, g.render_power);
        if style.angle != self.style.angle || reach(&style.glow) != reach(&self.style.glow) {
            self.ops.push(Op::Restyle {
                angle: style.angle,
                glow: style.glow,
            });
        }
        self.style = Style {
            width: self.style.width,
            ..style
        };
    }

    pub fn stop_fading(&mut self) {
        self.style.fade.duration = Duration::ZERO;
    }

    /// `restack`: windows reordered, shown again or moved to another Space.
    pub fn update(
        &mut self,
        world: &World,
        placement: &impl Placement,
        restack: &[WindowId],
        now: Instant,
    ) {
        let now = self.at(now);
        let ops = &mut self.ops;
        self.borders.retain(|&id, _| {
            let alive = world.window(id).is_some();
            if !alive {
                ops.push(Op::Release { id });
            }
            alive
        });
        self.failed.retain(|id| world.window(*id).is_some());
        // The window a rule's `focus` matches (opacity takes the same), so that a rule
        // for focused windows and the colour of the active side go together.
        let focused = world.focused_toplevel();
        let layered = placement.dock_layered();
        for w in world.windows() {
            let id = w.id;
            let wanted = placement.in_scope(w.pid)
                && matches!(world.manage(id), Some(Manage::Tile | Manage::Float(_)))
                && !placement.parked(id);
            if !wanted {
                self.hide(id);
                continue;
            }
            let Some(rule) = placement.rule(id, focused) else {
                self.hide(id);
                if let Some(b) = self.borders.get_mut(&id) {
                    b.ruled_out = true;
                }
                continue;
            };
            let active = focused == Some(id);
            let mut goal = self.style.look(active);
            if let Some(g) = if active { rule.active } else { rule.inactive } {
                goal.border = g;
            }
            let away = placement.away(id);
            let makes = self.makes;
            if !self.keep_or_make(w, scale_at(world, w.frame), away, goal, now) {
                continue;
            }
            let made = self.makes != makes;
            let ca = self.ca;
            let Some(b) = self.borders.get_mut(&id) else {
                continue;
            };
            b.ruled_out = false;
            b.fade.set(&self.style.fade, goal, now);
            // As Hyprland's `onWindowMap` and `onWindowFocus`: a turn for each new
            // border, and for one focused (the painter lets one under way run on).
            let refocused = active && !std::mem::replace(&mut b.active, active);
            if (made || refocused) && self.style.angle.is_some_and(|a| !a.looping) {
                self.ops.push(Op::Spin { id });
            }
            b.follow(id, w.frame, away, ca, &self.style.fade, now, &mut self.ops);
            if away
                && ca
                && let Some((shown, scaled)) = placement.shown(id)
            {
                b.fit(id, shown, scaled, &mut self.ops);
            }
            let sublevel = placement.sublevel(id);
            b.stack(
                id,
                w.level,
                sublevel,
                restack.contains(&id),
                layered,
                &mut self.ops,
            );
        }
        self.tick(now);
    }

    fn hide(&mut self, id: WindowId) {
        self.failed.remove(&id);
        if let Some(b) = self.borders.get_mut(&id)
            && b.shown
        {
            self.ops.push(Op::Hide { id });
            b.shown = false;
        }
    }

    /// Makes the window's border if it has none, or none for the scale of the
    /// display it is on now. Returns whether it has one; one that could not be made
    /// is not tried again until the window goes.
    fn keep_or_make(
        &mut self,
        w: &Window,
        scale: f64,
        away: bool,
        goal: Look,
        now: Instant,
    ) -> bool {
        let id = w.id;
        if !away && self.borders.get(&id).is_some_and(|b| b.scale != scale) {
            self.borders.remove(&id);
            self.ops.push(Op::Release { id });
        }
        if self.borders.contains_key(&id) {
            return true;
        }
        if self.failed.contains(&id) {
            return false;
        }
        let fade = Fade::new(Look::TRANSPARENT, goal, now);
        let color = fade.at(&self.style.fade, now);
        let make = self.makes;
        self.makes += 1;
        self.ops.push(Op::Make {
            id,
            make,
            frame: w.frame,
            scale,
            color,
        });
        self.borders.insert(
            id,
            Border {
                make,
                window: None,
                around: w.frame,
                curved: w.frame.size,
                fitted: None,
                scale,
                level: 0,
                sublevel: 0,
                shown: false,
                fade,
                sent: color.quantized(),
                radius: painter::FALLBACK_RADIUS,
                active: false,
                ruled_out: false,
            },
        );
        true
    }

    /// `now`: when the display shows the frame, for a display frame.
    pub fn tick(&mut self, now: Instant) {
        let now = self.at(now);
        for (&id, b) in &mut self.borders {
            let color = b.fade.at(&self.style.fade, now);
            let q = color.quantized();
            if q != b.sent {
                b.sent = q;
                self.ops.push(Op::Recolor { id, color });
            }
        }
        self.last_tick = now;
        self.flush();
    }

    /// Never before the last time drawn for: a display frame draws ahead of
    /// `Instant::now()`, so a pass in between took colours back a step (a fade-in went
    /// 182, 164, 195, 182, 205 with `meguriwm run` at 60 Hz).
    fn at(&self, now: Instant) -> Instant {
        now.max(self.last_tick)
    }

    fn flush(&mut self) {
        if self.ops.is_empty() {
            return;
        }
        let ops = std::mem::take(&mut self.ops);
        if let Some(painter) = &self.painter
            && painter.send(ops).is_err()
        {
            eprintln!(
                "meguriwm: the border thread is gone; borders no longer follow their windows"
            );
            self.painter = None;
        }
    }

    /// [`Reply::Settled`] is the placer's. An answer about an overlay released
    /// meanwhile is dropped (it is gone on the painter too), and so is one to an
    /// earlier [`Op::Make`] of a window made again for a display of another scale.
    pub fn answer(&mut self, reply: Reply) {
        match reply {
            Reply::Made {
                id,
                make,
                window,
                radius,
            } => {
                if let Some(b) = self.borders.get_mut(&id)
                    && b.make == make
                {
                    b.window = Some(window);
                    b.radius = radius;
                    self.ungrouped.push(id);
                }
            }
            Reply::Failed { id, make } => {
                if self.borders.get(&id).is_none_or(|b| b.make != make) {
                    return;
                }
                self.borders.remove(&id);
                self.failed.insert(id);
                if !std::mem::replace(&mut self.warned, true) {
                    eprintln!("meguriwm: could not create a border window; some windows have none");
                }
            }
            Reply::Settled { .. } => {}
            Reply::CpuFallback => {
                self.ca = false;
            }
        }
    }

    /// Without its window's ordering group ([`crate::place::Placer::group`]), a
    /// clicked window went over its overlay until the core ordered it back 1 to 6 ms
    /// later, and a frame in between showed the ring darker under the window's shadow.
    /// An app ordering its own windows (a popup, a child window) still covers it until
    /// `restack`.
    pub fn take_ungrouped(&mut self) -> Vec<(WindowId, u32)> {
        let borders = &self.borders;
        self.ungrouped
            .drain(..)
            .filter_map(|id| Some((id, borders.get(&id)?.window?)))
            .collect()
    }

    pub fn has_ungrouped(&self) -> bool {
        !self.ungrouped.is_empty()
    }

    /// For a bridge back on a new connection, which may have missed the ones made
    /// meanwhile. Grouping one again changes nothing.
    pub fn regroup(&mut self) {
        self.ungrouped.clear();
        self.ungrouped.extend(
            self.borders
                .iter()
                .filter(|(_, b)| b.window.is_some())
                .map(|(&id, _)| id),
        );
    }

    pub fn fading(&self) -> bool {
        self.borders
            .values()
            .any(|b| b.sent != b.fade.goal().quantized())
    }

    pub fn tick_deadline(&self) -> Option<Instant> {
        self.fading().then(|| self.last_tick + TICK_SLACK)
    }
}

impl Border {
    /// Follows the window's frame; shown elsewhere, only its size, for its corners
    /// (on CPU borders; CA borders update via [`Border::fit`]).
    #[allow(clippy::too_many_arguments)]
    fn follow(
        &mut self,
        id: WindowId,
        frame: Rect,
        away: bool,
        ca: bool,
        fade: &Animation,
        now: Instant,
        ops: &mut Vec<Op>,
    ) {
        if away {
            if !ca && !self.curved.approx_eq(&frame.size, EPSILON) {
                self.curved = frame.size;
                ops.push(Op::Curve {
                    id,
                    window: frame.size,
                });
            }
        } else if !self.around.approx_eq(&frame, EPSILON) || self.fitted.is_some() {
            ops.push(self.place(id, frame, fade, now, false));
        }
    }

    fn fit(&mut self, id: WindowId, shown: Size, scaled_window: Option<Size>, ops: &mut Vec<Op>) {
        let corners = match scaled_window {
            Some(w) if w.width > 0.0 && w.height > 0.0 => Size {
                width: self.radius * shown.width / w.width,
                height: self.radius * shown.height / w.height,
            },
            _ => Size {
                width: self.radius,
                height: self.radius,
            },
        };
        let rest_corners = Size {
            width: self.radius,
            height: self.radius,
        };
        if self.fitted.is_none()
            && shown.approx_eq(&self.around.size, FIT_EPSILON)
            && corners.approx_eq(&rest_corners, FIT_EPSILON)
        {
            return;
        }
        if self.fitted.is_some_and(|(s, c)| {
            s.approx_eq(&shown, FIT_EPSILON) && c.approx_eq(&corners, FIT_EPSILON)
        }) {
            return;
        }
        self.fitted = Some((shown, corners));
        ops.push(Op::Fit { id, shown, corners });
    }

    fn place(
        &mut self,
        id: WindowId,
        frame: Rect,
        fade: &Animation,
        now: Instant,
        settle: bool,
    ) -> Op {
        self.around = frame;
        self.curved = frame.size;
        self.fitted = None;
        let color = self.fade.at(fade, now);
        self.sent = color.quantized();
        Op::Place {
            id,
            frame,
            color,
            settle,
        }
    }

    /// Orders it over its window again when it shows again, changes level or
    /// sublevel, or its window was `restacked`. A new overlay is on the current
    /// Space, which need not be the window's; a window can also change Spaces.
    fn stack(
        &mut self,
        id: WindowId,
        level: i32,
        sublevel: i32,
        restacked: bool,
        layered: bool,
        ops: &mut Vec<Op>,
    ) {
        // When the bridge layers shown companions with their windows, a sublevel
        // change alone already moved this border in that transaction; raising it from
        // here too would race with it.
        let sublevel_from_here =
            self.sublevel != sublevel && !(layered && self.shown && self.window.is_some());
        if !self.shown || self.level != level || sublevel_from_here || restacked {
            ops.push(Op::Raise {
                id,
                level,
                sublevel,
                space: !self.shown || restacked,
                show: !self.shown,
            });
            self.shown = true;
            self.level = level;
        }
        self.sublevel = sublevel;
    }
}

impl Companions for Borders {
    fn companion(&self, id: WindowId) -> Option<Companion> {
        self.any_companion(id)
            .filter(|_| self.borders.get(&id).is_some_and(|b| b.shown))
    }

    fn any_companion(&self, id: WindowId) -> Option<Companion> {
        let b = self.borders.get(&id).filter(|b| !b.ruled_out)?;
        let window = b.window?;
        (b.around.size.width > 0.0 && b.around.size.height > 0.0).then_some(Companion {
            window,
            drawn: b.around.size,
            by: self.style.width,
            radius: b.radius,
            unstretched: self.ca,
        })
    }

    fn fit(&mut self, id: WindowId, shown: Size, scaled_window: Option<Size>) {
        if !self.ca {
            return;
        }
        if let Some(b) = self.borders.get_mut(&id) {
            b.fit(id, shown, scaled_window, &mut self.ops);
        }
    }

    fn settle(&mut self, id: WindowId, frame: Rect) -> bool {
        let now = self.at(Instant::now());
        let Some(b) = self.borders.get_mut(&id) else {
            return false;
        };
        let op = b.place(id, frame, &self.style.fade, now, true);
        self.ops.push(op);
        true
    }
}

pub(crate) fn scale_at(world: &World, frame: Rect) -> f64 {
    let displays = world.displays();
    displays
        .iter()
        .find(|d| d.bounds.contains(frame.center()))
        .or(displays.first())
        .map_or(1.0, |d| d.scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use meguri_core::{
        ActivationPolicy, AppInfo, Display, DisplayId, Event, ServerNotice, ServerWindow, SpaceId,
        WindowTags,
    };

    const ID: WindowId = WindowId(7);
    const PID: Pid = Pid(10);
    const OLD: Rect = Rect::new(0.0, 30.0, 600.0, 400.0);
    const NEW: Rect = Rect::new(300.0, 30.0, 300.0, 400.0);

    /// One window in scope and managed, as the placer and the layout have it.
    #[derive(Clone, Copy)]
    struct View {
        away: bool,
        parked: bool,
        sublevel: i32,
        layered: bool,
        rule: Option<BorderColor>,
    }

    impl Placement for View {
        fn in_scope(&self, _: Pid) -> bool {
            true
        }
        fn away(&self, _: WindowId) -> bool {
            self.away
        }
        fn parked(&self, _: WindowId) -> bool {
            self.parked
        }
        fn sublevel(&self, _: WindowId) -> i32 {
            self.sublevel
        }
        fn dock_layered(&self) -> bool {
            self.layered
        }
        fn rule(&self, _: WindowId, _: Option<WindowId>) -> Option<BorderColor> {
            self.rule
        }
    }

    const SHOWN: View = View {
        away: false,
        parked: false,
        sublevel: 0,
        layered: false,
        rule: Some(BorderColor {
            active: None,
            inactive: None,
        }),
    };
    const AWAY: View = View {
        away: true,
        ..SHOWN
    };
    const PARKED: View = View {
        parked: true,
        ..SHOWN
    };

    fn display(scale: f64) -> Display {
        Display {
            id: DisplayId(1),
            monitor: meguri_core::Monitor::named("1"),
            name: String::new(),
            bounds: Rect::new(0.0, 0.0, 1000.0, 630.0),
            visible: Rect::new(0.0, 30.0, 1000.0, 600.0),
            current_space: Some(SpaceId(3)),
            scale,
            fullscreen_space: false,
        }
    }

    fn world() -> World {
        let mut world = World::new();
        world.apply(Event::DisplaysChanged(vec![display(2.0)]));
        world.apply(Event::AppLaunched {
            app: AppInfo {
                pid: PID,
                bundle_id: Some("dev.meguri.fixture".into()),
                name: "fixture".into(),
                policy: ActivationPolicy::Regular,
                hidden: false,
            },
            initial: true,
        });
        world.apply(Event::InitialAppsListed);
        at(&mut world, OLD);
        world
    }

    fn at(world: &mut World, frame: Rect) {
        world.apply(Event::ServerWindows {
            windows: vec![ServerWindow {
                id: ID,
                pid: PID,
                bounds: frame,
                level: 0,
                alpha: 1.0,
                parent: None,
                tags: WindowTags(WindowTags::DOCUMENT | WindowTags::TILE_CAPABLE),
                on_screen: true,
                title: None,
            }],
            titles: false,
        });
    }

    fn close(world: &mut World) {
        world.apply(Event::Server {
            notice: ServerNotice::Destroyed,
            id: ID,
        });
    }

    struct Rig {
        b: Borders,
        rx: mpsc::Receiver<Vec<Op>>,
        world: World,
    }

    impl Rig {
        fn new() -> Self {
            let (b, rx) = Borders::detached();
            Rig {
                b,
                rx,
                world: world(),
            }
        }

        fn pass(&mut self, view: View) -> Vec<Op> {
            self.restack(view, &[])
        }

        fn restack(&mut self, view: View, restack: &[WindowId]) -> Vec<Op> {
            self.b.update(&self.world, &view, restack, Instant::now());
            self.sent()
        }

        fn sent(&self) -> Vec<Op> {
            self.rx.try_iter().flatten().collect()
        }

        fn made(&mut self, make: u64, window: u32) {
            self.b.answer(Reply::Made {
                id: ID,
                make,
                window,
                radius: 9.0,
            });
        }
    }

    fn raises(ops: &[Op]) -> Vec<(i32, bool, bool)> {
        ops.iter()
            .filter_map(|op| match *op {
                Op::Raise {
                    sublevel,
                    space,
                    show,
                    ..
                } => Some((sublevel, space, show)),
                _ => None,
            })
            .collect()
    }

    fn curves(ops: &[Op]) -> Vec<Size> {
        ops.iter()
            .filter_map(|op| match op {
                Op::Curve { window, .. } => Some(*window),
                _ => None,
            })
            .collect()
    }

    fn places(ops: &[Op]) -> Vec<(Rect, bool)> {
        ops.iter()
            .filter_map(|op| match op {
                Op::Place { frame, settle, .. } => Some((*frame, *settle)),
                _ => None,
            })
            .collect()
    }

    fn releases(ops: &[Op]) -> usize {
        ops.iter()
            .filter(|op| matches!(op, Op::Release { id: ID }))
            .count()
    }

    #[test]
    fn a_parked_window_has_its_border_ordered_out_until_it_is_back() {
        let mut rig = Rig::new();
        let made = rig.pass(SHOWN);
        assert!(matches!(made[0], Op::Make { frame: OLD, .. }), "{made:?}");
        assert_eq!(raises(&made), [(0, true, true)]);
        rig.made(0, 100);
        assert!(rig.b.companion(ID).is_some());
        assert_eq!(rig.pass(PARKED), [Op::Hide { id: ID }]);
        // Ordered out, it is no companion to raise with the window; a window that
        // slides in still finds it.
        assert!(rig.b.companion(ID).is_none());
        assert_eq!(rig.b.any_companion(ID).map(|c| c.window), Some(100));
        at(&mut rig.world, Rect::new(999.0, 629.0, 600.0, 400.0));
        assert_eq!(rig.pass(PARKED), []);
        at(&mut rig.world, OLD);
        assert_eq!(raises(&rig.pass(SHOWN)), [(0, true, true)]);
        assert_eq!(rig.pass(SHOWN), []);
        assert_eq!(rig.pass(PARKED), [Op::Hide { id: ID }]);
        assert_eq!(raises(&rig.pass(SHOWN)), [(0, true, true)], "again");
    }

    #[test]
    fn a_window_rule_takes_the_border_away_or_gives_it_its_colours() {
        let red = meguri_core::Gradient::solid(meguri_core::Color::argb(0xffff0000));
        let none = View {
            rule: None,
            ..SHOWN
        };
        let colored = |active, inactive| View {
            rule: Some(BorderColor { active, inactive }),
            ..SHOWN
        };
        let mut rig = Rig::new();
        assert_eq!(rig.pass(none), [], "none made");
        let made = rig.pass(colored(None, Some(red)));
        let Op::Make { color, .. } = made[0] else {
            panic!("{made:?}");
        };
        assert_eq!(color.border, red, "the window is not focused");
        rig.made(0, 100);
        assert_eq!(rig.pass(none), [Op::Hide { id: ID }]);
        assert!(rig.b.companion(ID).is_none());
        // Unlike a parked one, a slide must not take it along.
        assert!(rig.b.any_companion(ID).is_none());
        assert_eq!(raises(&rig.pass(SHOWN)), [(0, true, true)]);
        let recolored = rig.pass(colored(Some(red), Some(red)));
        assert!(
            recolored
                .iter()
                .any(|op| matches!(op, Op::Recolor { color, .. } if color.border == red)),
            "{recolored:?}"
        );
    }

    #[test]
    fn a_companion_has_the_corner_radius_its_painter_read() {
        let mut rig = Rig::new();
        rig.pass(SHOWN);
        rig.b.answer(Reply::Made {
            id: ID,
            make: 0,
            window: 100,
            radius: 16.0,
        });
        assert_eq!(rig.b.any_companion(ID).map(|c| c.radius), Some(16.0));
    }

    #[test]
    fn a_border_is_grouped_with_its_window_once_made() {
        let mut rig = Rig::new();
        rig.pass(SHOWN);
        assert!(!rig.b.has_ungrouped(), "not made yet");
        rig.made(0, 100);
        assert_eq!(rig.b.take_ungrouped(), [(ID, 100)]);
        rig.pass(PARKED);
        rig.pass(SHOWN);
        assert!(!rig.b.has_ungrouped(), "still in the group");
        rig.b.regroup();
        assert_eq!(rig.b.take_ungrouped(), [(ID, 100)]);
        rig.made(0, 100);
        rig.b.borders.clear();
        assert!(rig.b.take_ungrouped().is_empty());
        rig.made(0, 101);
        assert!(!rig.b.has_ungrouped(), "released before it was made");
    }

    #[test]
    fn a_border_is_raised_again_only_when_its_stacking_changes() {
        let mut rig = Rig::new();
        let at = |sublevel, layered| View {
            sublevel,
            layered,
            ..SHOWN
        };
        assert_eq!(raises(&rig.pass(at(-20, false))), [(-20, true, true)]);
        assert_eq!(rig.pass(at(-20, false)), []);
        assert_eq!(raises(&rig.pass(at(0, false))), [(0, false, false)]);
        // Reordered only, it goes over its window again, on its Space.
        assert_eq!(
            raises(&rig.restack(at(0, false), &[ID])),
            [(0, true, false)]
        );
        // Layered by the bridge once made, a sublevel change alone moved it there.
        assert_eq!(
            raises(&rig.pass(at(-20, true))),
            [(-20, false, false)],
            "unmade"
        );
        rig.made(0, 100);
        assert_eq!(rig.pass(at(0, true)), []);
        assert_eq!(rig.pass(at(1, true)), []);
        assert_eq!(raises(&rig.restack(at(1, true), &[ID])), [(1, true, false)]);
    }

    /// Shown elsewhere, a border keeps its frame and only has its corners drawn
    /// for the window's size, until the placer settles it at the window again.
    #[test]
    fn a_window_resized_on_its_way_gets_its_corners_drawn_for_its_new_size() {
        let mut rig = Rig::new();
        rig.pass(SHOWN);
        rig.made(0, 100);
        assert_eq!(rig.pass(AWAY), []);
        at(&mut rig.world, Rect::new(50.0, 30.0, 600.0, 400.0));
        assert_eq!(rig.pass(AWAY), [], "only moved");
        at(&mut rig.world, NEW);
        let ops = rig.pass(AWAY);
        assert_eq!((curves(&ops), places(&ops)), (vec![NEW.size], vec![]));
        assert_eq!(rig.pass(AWAY), []);
        assert_eq!(rig.b.companion(ID).map(|c| c.drawn), Some(OLD.size));
        at(&mut rig.world, OLD);
        assert_eq!(curves(&rig.pass(AWAY)), [OLD.size], "back");
        at(&mut rig.world, NEW);
        rig.pass(AWAY);

        assert!(rig.b.settle(ID, NEW));
        rig.b.flush();
        assert_eq!(places(&rig.sent()), [(NEW, true)]);
        assert_eq!(rig.pass(SHOWN), []);
    }

    #[test]
    fn a_closed_window_has_its_border_released_once() {
        for view in [
            SHOWN,
            AWAY,
            PARKED,
            View {
                parked: true,
                ..AWAY
            },
        ] {
            let mut rig = Rig::new();
            rig.pass(SHOWN);
            rig.made(0, 100);
            rig.pass(view);
            close(&mut rig.world);
            let ops = rig.pass(view);
            assert_eq!(releases(&ops), 1, "{ops:?}");
            assert!(rig.b.any_companion(ID).is_none());
            assert_eq!(rig.pass(view), []);
        }
    }

    /// An answer to the make before is dropped, made or failed.
    #[test]
    fn a_window_on_a_display_of_another_scale_gets_a_new_overlay() {
        let mut rig = Rig::new();
        rig.pass(SHOWN);
        rig.world.apply(Event::DisplaysChanged(vec![display(1.0)]));
        assert_eq!(releases(&rig.pass(AWAY)), 0, "not while shown elsewhere");
        let ops = rig.pass(SHOWN);
        assert!(
            matches!(
                ops[..2],
                [
                    Op::Release { id: ID },
                    Op::Make {
                        id: ID,
                        make: 1,
                        scale: 1.0,
                        ..
                    }
                ]
            ),
            "{ops:?}"
        );
        rig.b.answer(Reply::Failed { id: ID, make: 0 });
        rig.made(0, 100);
        assert!(rig.b.borders.contains_key(&ID) && rig.b.failed.is_empty());
        assert!(!rig.b.has_ungrouped());
        rig.made(1, 101);
        assert_eq!(rig.b.take_ungrouped(), [(ID, 101)]);
        close(&mut rig.world);
        assert_eq!(releases(&rig.pass(SHOWN)), 1);
    }

    #[test]
    fn a_border_that_could_not_be_made_is_not_tried_again_until_its_window_goes() {
        let mut rig = Rig::new();
        rig.pass(SHOWN);
        rig.b.answer(Reply::Failed { id: ID, make: 0 });
        assert!(!rig.b.borders.contains_key(&ID) && rig.b.failed.contains(&ID));
        assert_eq!(rig.pass(SHOWN), []);
        close(&mut rig.world);
        rig.pass(SHOWN);
        assert!(rig.b.failed.is_empty());
    }

    fn focus(world: &mut World) {
        world.apply(Event::AppActivated(PID));
        world.apply(Event::FocusedWindowChanged {
            pid: PID,
            id: Some(ID),
        });
    }

    #[test]
    fn a_glowing_border_reaches_out_only_by_its_width() {
        let mut rig = Rig::new();
        rig.b.set_style(Style {
            glow: Glow {
                enabled: true,
                range: 30.0,
                ..Glow::default()
            },
            ..rig.b.style
        });
        rig.pass(SHOWN);
        rig.made(0, 100);
        let c = rig.b.companion(ID).unwrap();
        // The glow is within the window: the ring stays at its edge, over nothing
        // of its neighbours.
        assert_eq!((c.by, c.drawn), (rig.b.style.width, OLD.size));
        let shown = Rect::new(0.0, 30.0, 300.0, 200.0);
        let at = meguri_core::border::around(shown, c.drawn, c.by);
        // Scaled as the whole overlay is: `drawn + 2 by` to `shown + 2 by'`.
        let k = shown.size.width / c.drawn.width;
        assert!((at.size.width - (c.drawn.width + 2.0 * c.by) * k).abs() < 1e-9);
    }

    #[test]
    fn a_restyle_keeps_the_width_and_takes_the_glow_at_once() {
        let mut rig = Rig::new();
        let style = Style {
            width: 5.0,
            angle: Some(BorderAngle {
                duration: Duration::from_secs(2),
                looping: true,
            }),
            glow: Glow {
                enabled: true,
                range: 30.0,
                active: meguri_core::Color::argb(0xffff0000),
                ..Glow::default()
            },
            ..Style::default()
        };
        rig.b.set_style(style);
        assert_eq!(rig.b.style.width, 1.0);
        assert_eq!(rig.b.style.glow, style.glow);
        assert_eq!(rig.b.style.angle, style.angle);
        rig.b.flush();
        assert_eq!(
            rig.sent(),
            [Op::Restyle {
                angle: style.angle,
                glow: style.glow
            }]
        );
        rig.b.set_style(style);
        rig.b.flush();
        assert_eq!(rig.sent(), [], "the same angle and glow");
        // Its colours go with each border's look; its reach, and turning it off, by a
        // restyle.
        let recolored = Style {
            glow: Glow {
                inactive: meguri_core::Color::argb(0xff00ff00),
                ..style.glow
            },
            ..style
        };
        rig.b.set_style(recolored);
        rig.b.flush();
        assert_eq!(rig.sent(), []);
        for glow in [
            Glow {
                range: 12.0,
                ..recolored.glow
            },
            Glow {
                enabled: false,
                range: 12.0,
                ..recolored.glow
            },
        ] {
            rig.b.set_style(Style { glow, ..recolored });
            rig.b.flush();
            assert_eq!(
                rig.sent(),
                [Op::Restyle {
                    angle: style.angle,
                    glow
                }]
            );
        }
    }

    #[test]
    fn a_focused_border_turns_once_unless_it_loops() {
        for (looping, spins) in [(false, 1), (true, 0)] {
            let mut rig = Rig::new();
            rig.b.set_style(Style {
                angle: Some(BorderAngle {
                    duration: Duration::from_secs(1),
                    looping,
                }),
                fade: Animation {
                    duration: Duration::ZERO,
                    ..Animation::default()
                },
                ..Style::default()
            });
            let made = rig.pass(SHOWN);
            let n = made
                .iter()
                .filter(|op| matches!(op, Op::Spin { id: ID }))
                .count();
            assert_eq!(n, spins, "a new border turns as it shows: {made:?}");
            rig.made(0, 100);
            rig.pass(SHOWN);
            focus(&mut rig.world);
            let ops = rig.pass(SHOWN);
            let n = ops
                .iter()
                .filter(|op| matches!(op, Op::Spin { id: ID }))
                .count();
            assert_eq!(n, spins, "{ops:?}");
            assert_eq!(rig.pass(SHOWN), [], "once");
            let red = meguri_core::Gradient::solid(meguri_core::Color::argb(0xffff0000));
            let ruled = View {
                rule: Some(BorderColor {
                    active: Some(red),
                    inactive: None,
                }),
                ..SHOWN
            };
            let ops = rig.pass(ruled);
            assert!(
                !ops.iter().any(|op| matches!(op, Op::Spin { .. })),
                "a rule's colour is no focus: {ops:?}"
            );
        }
    }

    #[test]
    fn a_pass_between_frames_does_not_take_a_fade_back() {
        let mut rig = Rig::new();
        let style = Style::default();
        rig.b.set_style(style);
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let alphas = |ops: Vec<Op>| -> Vec<u8> {
            ops.iter()
                .filter_map(|op| match op {
                    Op::Make { color, .. } | Op::Recolor { color, .. } => {
                        Some(color.border.first().quantized()[3])
                    }
                    _ => None,
                })
                .collect()
        };
        rig.b.update(&rig.world, &SHOWN, &[], t0);
        assert_eq!(alphas(rig.sent()), [0]);
        rig.b.tick(t0 + ms(100));
        let frame = alphas(rig.sent());
        assert_eq!(frame.len(), 1);
        rig.b.update(&rig.world, &SHOWN, &[], t0 + ms(50));
        assert_eq!(
            alphas(rig.sent()),
            [0u8; 0],
            "drew the fade from before the frame"
        );
        rig.b.tick(t0 + ms(116));
        let next = alphas(rig.sent());
        assert!(
            next.iter().all(|&a| a >= frame[0]),
            "{frame:?} then {next:?}"
        );
    }

    #[test]
    fn ca_borders_keep_outset_frame_and_emit_fit_only_when_resized() {
        let (b, rx) = Borders::detached_with_ca(true);
        let mut rig = Rig {
            b,
            rx,
            world: world(),
        };
        rig.pass(SHOWN);
        rig.made(0, 100);
        let c = rig.b.companion(ID).expect("a companion");
        assert!(c.unstretched);
        let grown = Rect::new(0.0, 30.0, 1200.0, 400.0);
        // Constant `by` outset (not stretched by `grown / drawn`).
        assert_eq!(c.frame(grown), meguri_core::border::outset(grown, c.by));

        // Pure translation at natural size emits no Op::Fit.
        rig.b.fit(ID, OLD.size, None);
        rig.b.tick(Instant::now());
        assert_eq!(rig.sent(), []);

        // Resized clipped episode emits Op::Fit with circular corner radius (9, 9).
        rig.b.fit(ID, grown.size, None);
        rig.b.tick(Instant::now());
        assert_eq!(
            rig.sent(),
            [Op::Fit {
                id: ID,
                shown: grown.size,
                corners: Size {
                    width: 9.0,
                    height: 9.0,
                },
            }]
        );
        // Same size again is deduplicated.
        rig.b.fit(ID, grown.size, None);
        rig.b.tick(Instant::now());
        assert_eq!(rig.sent(), []);

        // Returning to non-away even at the original frame resets fitted state via Op::Place.
        let back = rig.pass(SHOWN);
        assert_eq!(places(&back), [(OLD, false)]);
    }
}
