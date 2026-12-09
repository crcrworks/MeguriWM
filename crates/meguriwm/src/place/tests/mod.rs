//! Placer tests through a bridge channel: what a pass or frame sends, and what the
//! answers change.

mod attrs;
mod clip;
mod defer;
mod drag;
mod drag_clip;
mod motion;
mod plate;
mod resize_modes;
mod scrolling;
mod stand_ins;

use super::*;
use crate::cover::{Op, Paint};
use meguri_core::{Motion, Target, border};
use meguri_dock::{Clip, Fit, MAX_MOVES, MAX_SHOWN};

pub(super) const A: WindowId = WindowId(1);
pub(super) const B: WindowId = WindowId(2);
pub(super) const LEFT: Rect = Rect::new(0.0, 0.0, 500.0, 400.0);
pub(super) const RIGHT: Rect = Rect::new(508.0, 0.0, 500.0, 400.0);
pub(super) const FULL: Rect = Rect::new(0.0, 0.0, 1008.0, 400.0);
const NARROW: Rect = Rect::new(0.0, 0.0, 400.0, 400.0);
const CARRIED: Rect = Rect::new(300.0, 50.0, 500.0, 400.0);
/// Where the display of [`on_display`] parks windows.
const CORNER: Rect = Rect::new(1099.0, 499.0, 500.0, 400.0);
const STAND_IN: u32 = 700;
const RING: u32 = 900;

pub(super) fn target(id: WindowId, frame: Rect) -> Target {
    Target {
        id,
        pid: Pid(10),
        frame,
    }
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn world(frames: &[(WindowId, Rect)]) -> World {
    use meguri_core::{ActivationPolicy, AppInfo, Event, ServerWindow, WindowTags};
    let mut w = World::new();
    w.apply(Event::AppLaunched {
        app: AppInfo {
            pid: Pid(10),
            bundle_id: None,
            name: "App".into(),
            policy: ActivationPolicy::Regular,
            hidden: false,
        },
        initial: false,
    });
    w.apply(Event::WindowsListed(
        frames.iter().map(|(id, _)| *id).collect(),
    ));
    w.take_reads();
    w.apply(Event::ServerWindows {
        windows: frames
            .iter()
            .map(|&(id, bounds)| ServerWindow {
                id,
                pid: Pid(10),
                bounds,
                level: 0,
                alpha: 1.0,
                parent: None,
                tags: WindowTags(WindowTags::DOCUMENT | WindowTags::TILE_CAPABLE),
                on_screen: true,
                title: None,
            })
            .collect(),
        titles: false,
    });
    for (id, frame) in frames {
        assert_eq!(w.window(*id).map(|w| w.frame), Some(*frame));
    }
    w
}

/// `world` on a display of 1100×500 points, whose corner parks windows at [`CORNER`].
fn on_display(frames: &[(WindowId, Rect)]) -> World {
    use meguri_core::{Display, DisplayId, Event, SpaceId};
    let mut w = world(frames);
    w.apply(Event::DisplaysChanged(vec![Display {
        id: DisplayId(1),
        monitor: meguri_core::Monitor::named("1"),
        name: String::new(),
        bounds: Rect::new(0.0, 0.0, 1100.0, 500.0),
        visible: Rect::new(0.0, 0.0, 1100.0, 500.0),
        current_space: Some(SpaceId(1)),
        scale: 1.0,
        fullscreen_space: false,
    }]));
    w
}

fn placer(animation: Option<Animation>) -> (Placer, mpsc::Receiver<Request>) {
    let (tx, rx) = mpsc::channel();
    let mut p = Placer::with_link(Link::Running(tx), animation);
    p.managed = Some(vec![10]);
    (p, rx)
}

fn animated() -> (Placer, mpsc::Receiver<Request>) {
    placer(Some(Animation::default()))
}

/// Animations on, without motions of windows' own: only drags and switches show.
fn motionless() -> (Placer, mpsc::Receiver<Request>) {
    placer(Some(Animation {
        duration: Duration::ZERO,
        ..Animation::default()
    }))
}

fn update(rx: &mpsc::Receiver<Request>) -> (u64, Vec<WindowUpdate>, bool) {
    match rx.try_recv() {
        Ok(Request::Update {
            batch,
            updates,
            verify,
            ..
        }) => (batch, updates, verify),
        Ok(_) => panic!("not an update"),
        Err(e) => panic!("no request: {e}"),
    }
}

fn answer(
    p: &mut Placer,
    batch: u64,
    updates: Vec<WindowUpdate>,
    statuses: Vec<MoveStatus>,
    at: Instant,
) -> Vec<Placed> {
    let mut out = Vec::new();
    p.reply(
        Reply::Updated {
            batch,
            updates,
            statuses,
            timing: Timing::at(Instant::now()),
        },
        &HashMap::new(),
        at,
        &mut out,
    );
    out
}

/// Answers the next update with `status` for every entry, or none (the connection
/// went down).
fn answer_all(p: &mut Placer, rx: &mpsc::Receiver<Request>, status: Option<MoveStatus>) {
    let (batch, updates, _) = update(rx);
    let statuses = status.map(|s| vec![s; updates.len()]).unwrap_or_default();
    answer(p, batch, updates, statuses, Instant::now());
}

fn moved(n: usize) -> Vec<MoveStatus> {
    vec![MoveStatus::Moved; n]
}

fn shown(u: &WindowUpdate) -> Rect {
    match u.show {
        Show::At {
            x,
            y,
            width,
            height,
        } => Rect::new(x, y, width, height),
        other => panic!("{other:?} is not a show"),
    }
}

fn faded(u: &WindowUpdate) -> (Rect, f32) {
    match u.show {
        Show::Faded {
            x,
            y,
            width,
            height,
            alpha,
        } => (Rect::new(x, y, width, height), alpha),
        other => panic!("{other:?} is not a faded show"),
    }
}

fn shows(updates: &[WindowUpdate]) -> Vec<(u32, Show)> {
    updates.iter().map(|u| (u.window, u.show)).collect()
}

fn of(updates: &[WindowUpdate], id: WindowId) -> &WindowUpdate {
    updates.iter().find(|u| u.window == id.0).unwrap()
}

fn above(r: Rect, window: WindowId) -> Show {
    Show::Above {
        x: r.origin.x,
        y: r.origin.y,
        width: r.size.width,
        height: r.size.height,
        window: window.0,
    }
}

fn by(r: Rect, x: f64) -> Rect {
    Rect::new(r.origin.x + x, r.origin.y, r.size.width, r.size.height)
}

fn origin(r: Rect) -> Option<(f64, f64)> {
    Some((r.origin.x, r.origin.y))
}

/// A pass without a drag or a press.
fn place(p: &mut Placer, w: &World, targets: &[Target], at: Instant) -> Vec<Placed> {
    let mut out = Vec::new();
    p.apply(placing(w, targets, &[10], &(), at, None), &mut out);
    out
}

fn pass(p: &mut Placer, w: &World, targets: &[Target], follow: Follow, at: Instant) {
    pass_dropping(p, w, targets, follow, None, at);
}

fn pass_dropping(
    p: &mut Placer,
    w: &World,
    targets: &[Target],
    follow: Follow,
    dropped: Option<WindowId>,
    at: Instant,
) {
    p.apply(
        Placing {
            follow,
            dropped,
            ..placing(w, targets, &[10], &(), at, None)
        },
        &mut Vec::new(),
    );
}

/// A pass without a drag, and without apps to resize the windows.
fn placing<'a, C>(
    world: &'a World,
    targets: &'a [Target],
    pids: &'a [i32],
    companions: &'a C,
    now: Instant,
    press: Option<Point>,
) -> Placing<'a, C> {
    Placing {
        world,
        targets,
        pids,
        apps: no_apps(),
        companions,
        now,
        follow: Follow::No,
        dropped: None,
        press,
        scroll_hints: no_hints(),
        cameras: &[],
    }
}

fn no_hints() -> &'static BTreeMap<WindowId, ScrollHint> {
    Box::leak(Box::default())
}

fn no_apps() -> &'static HashMap<meguri_core::Pid, crate::observe::app::AppHandle> {
    Box::leak(Box::default())
}

/// A frame, answered as shown: what it showed.
fn tick(
    p: &mut Placer,
    rx: &mpsc::Receiver<Request>,
    at: Instant,
    frame: impl Fn(WindowId) -> Option<Rect>,
) -> Vec<(u32, Show)> {
    p.frame(at, None, frame, &mut ());
    let (batch, updates, _) = update(rx);
    let seen = shows(&updates);
    let n = updates.len();
    answer(p, batch, updates, moved(n), at);
    seen
}

/// The slides of a switch to a higher workspace on the display of [`on_display`]:
/// the old one goes left, the new one comes from the right.
fn slides(fade: bool) -> (Slide, Slide) {
    let slide = |incoming, x| Slide {
        animation: Animation::default(),
        offset: Point { x, y: 0.0 },
        fade,
        incoming,
    };
    (slide(false, -1100.0), slide(true, 1100.0))
}

/// Companions: A has [`RING`], whose settling is reported later.
#[derive(Default)]
struct Rings {
    settled: Vec<(WindowId, Rect)>,
}

impl Companions for Rings {
    fn companion(&self, id: WindowId) -> Option<Companion> {
        (id == A).then_some(Companion {
            window: RING,
            drawn: FULL.size,
            by: 2.0,
            radius: 9.0,
            unstretched: false,
        })
    }

    fn settle(&mut self, id: WindowId, frame: Rect) -> bool {
        self.settled.push((id, frame));
        id == A
    }
}

#[test]
fn moves_the_bridge_could_not_send_wait_for_it_to_come_back() {
    let (tx, rx) = mpsc::channel();
    let mut p = Placer::with_link(Link::Running(tx), None);
    p.managed = Some(vec![10]);
    let w = world(&[(A, FULL), (B, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, RIGHT), target(B, RIGHT)], t0);
    let Ok(Request::Move { batch, moves, .. }) = rx.try_recv() else {
        panic!("not a move");
    };
    assert_eq!(moves.len(), 2);
    // A was refused; B was not sent because the bridge went down.
    let mut out = Vec::new();
    let apps = HashMap::new();
    p.reply(
        Reply::Moved {
            batch,
            moves,
            statuses: vec![MoveStatus::Refused],
            timing: Timing::at(t0),
        },
        &apps,
        t0,
        &mut out,
    );
    assert_eq!(
        out,
        [Placed::MoveFailed {
            id: A,
            status: MoveStatus::Refused
        }]
    );
    assert_eq!(p.next_wake(t0), None, "no passes until the bridge is back");
    p.reply(Reply::Up, &apps, t0, &mut out);
    assert!(p.due(t0));
    place(&mut p, &w, &[target(A, RIGHT), target(B, RIGHT)], t0);
    let Ok(Request::Move { moves, .. }) = rx.try_recv() else {
        panic!("not a move");
    };
    let windows: Vec<u32> = moves.iter().map(|m| m.window).collect();
    assert_eq!(windows, [B.0], "B's first attempt; A's refusal was one");
}

#[test]
fn without_animations_drags_and_carried_windows_move_their_frames() {
    let (mut p, rx) = placer(None);
    let w = world(&[(A, LEFT), (B, FULL)]);
    pass(
        &mut p,
        &w,
        &[target(B, RIGHT)],
        Follow::Drag,
        Instant::now(),
    );
    assert!(matches!(rx.try_recv(), Ok(Request::Move { .. })));
    pass(
        &mut p,
        &w,
        &[target(A, CARRIED)],
        Follow::Move(A),
        Instant::now(),
    );
    let Ok(Request::Move { moves, .. }) = rx.try_recv() else {
        panic!("not a move");
    };
    assert_eq!(
        moves,
        [Move {
            window: A.0,
            x: CARRIED.origin.x,
            y: CARRIED.origin.y
        }]
    );
    assert!(!p.shown_elsewhere(A) && !p.shown_elsewhere(B));
}
