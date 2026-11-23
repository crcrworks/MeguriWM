//! Resizes shown clipped at the windows' own sizes (`docs/design/non-stretch-resize.md`):
//! resized as soon as pictured, never hidden at a point nor scaled, and shown again in
//! the frame their stand-ins go with once drawn.

use super::*;
use crate::cover::Reply;
use crate::place::clip::{Episode, FALLBACK_RADIUS, RESHIFT_PATIENCE, anchor_for};
use crate::place::stand_in::{CROSSFADE, PAINT_PATIENCE, SEEN_FRAMES, Stand};
use meguri_dock::{Anchor, Axes, MAX_CLIPPED};

pub(super) const TOP: Rect = Rect::new(0.0, 0.0, 500.0, 600.0);
pub(super) const BOTTOM: Rect = Rect::new(0.0, 608.0, 500.0, 192.0);

pub(super) fn clipping(animation: Animation) -> (Placer, mpsc::Receiver<Request>) {
    let (p, rx) = placer(Some(animation));
    (p.with_clips(true), rx)
}

/// With motions.
pub(super) fn on_way() -> (Placer, mpsc::Receiver<Request>) {
    clipping(Animation::default())
}

/// Animations off (or `windowsMove` disabled).
pub(super) fn still() -> (Placer, mpsc::Receiver<Request>) {
    clipping(Animation {
        duration: Duration::ZERO,
        ..Animation::default()
    })
}

/// `fill`: stretched across, the one axis the windows here grow on.
pub(super) fn shift(right: bool, bottom: bool, fill: bool) -> Fit {
    Fit::Shift {
        anchor: Anchor { right, bottom },
        fill: Axes { x: fill, y: false },
    }
}

/// The rectangle and radius `u` clips to.
pub(super) fn clipped_to(u: &WindowUpdate) -> (Rect, f64) {
    match u.clip {
        Clip::To {
            x,
            y,
            width,
            height,
            radius,
            scale,
        } => {
            assert!((1.0..=4.0).contains(&scale), "{u:?}");
            (Rect::new(x, y, width, height), radius)
        }
        other => panic!("{other:?} is not a clip"),
    }
}

/// The rectangle `show` puts a window onto.
pub(super) fn onto(show: Show) -> Option<Rect> {
    match show {
        Show::At {
            x,
            y,
            width,
            height,
        }
        | Show::Faded {
            x,
            y,
            width,
            height,
            ..
        }
        | Show::Above {
            x,
            y,
            width,
            height,
            ..
        } => Some(Rect::new(x, y, width, height)),
        _ => None,
    }
}

/// The stand-in asked for A: its ask, and whether it reads the radius.
pub(super) fn make(p: &mut Placer) -> (u64, bool) {
    let ops = p.take_cover_ops();
    let [
        Op::Make {
            id: A,
            ask,
            read_radius,
            ..
        },
    ] = ops[..]
    else {
        panic!("{ops:?}");
    };
    (ask, read_radius)
}

/// The check asked for A's stand-in, of A at `size`.
pub(super) fn check(p: &mut Placer, size: Rect) -> u64 {
    let ops = p.take_cover_ops();
    let [
        Op::Check {
            id: A,
            stand_in: STAND_IN,
            size: checked,
            ask,
        },
    ] = ops[..]
    else {
        panic!("{ops:?}");
    };
    assert_eq!(checked, (size.size.width, size.size.height));
    ask
}

pub(super) fn pictured(p: &mut Placer, ask: u64, radius: Option<f64>, at: Instant) {
    p.cover_reply(Reply::Pictured { id: A, ask, radius });
    p.resize_unblocked(no_apps(), at);
}

pub(super) fn made(p: &mut Placer, ask: u64, at: Instant) {
    p.cover_reply(Reply::Made {
        id: A,
        ask,
        stand_in: STAND_IN,
        checks: true,
    });
    p.resize_unblocked(no_apps(), at);
}

/// A frame, answered as shown, if it sent one: its entries.
pub(super) fn frame_at(
    p: &mut Placer,
    rx: &mpsc::Receiver<Request>,
    at: Instant,
    frame: impl Fn(WindowId) -> Option<Rect>,
) -> Vec<WindowUpdate> {
    p.frame(at, None, frame, &mut ());
    let Ok(Request::Update { batch, updates, .. }) = rx.try_recv() else {
        return Vec::new();
    };
    let seen = updates.clone();
    let n = updates.len();
    answer(p, batch, updates, moved(n), at);
    seen
}

/// Every entry showing `id` onto a rectangle shows it at its own size, clipped: never
/// at a point, never scaled.
pub(super) fn unstretched(log: &[WindowUpdate], id: WindowId) {
    let mut shown = 0;
    for u in log.iter().filter(|u| u.window == id.0) {
        let Some(r) = onto(u.show) else {
            continue;
        };
        shown += 1;
        assert!(
            r.size.width > 1.0 && r.size.height > 1.0,
            "at a point: {u:?}"
        );
        assert!(matches!(u.fit, Fit::Shift { .. }), "scaled: {u:?}");
        assert_eq!(clipped_to(u).0, r, "{u:?}");
    }
    assert!(shown > 0);
}

#[test]
fn anchors_are_the_sides_that_move_least() {
    let none = Anchor::default();
    let right = Anchor {
        right: true,
        bottom: false,
    };
    let bottom = Anchor {
        right: false,
        bottom: true,
    };
    // Left and right tiles, the border between them moving right.
    assert_eq!(anchor_for(LEFT, Rect::new(0.0, 0.0, 700.0, 400.0)), none);
    assert_eq!(
        anchor_for(RIGHT, Rect::new(708.0, 0.0, 300.0, 400.0)),
        right
    );
    // Top and bottom tiles, the border moving down.
    assert_eq!(anchor_for(TOP, Rect::new(0.0, 0.0, 500.0, 700.0)), none);
    assert_eq!(
        anchor_for(BOTTOM, Rect::new(0.0, 708.0, 500.0, 92.0)),
        bottom
    );
    // A corner pulled up and left: the opposite corner stays.
    assert_eq!(
        anchor_for(LEFT, Rect::new(100.0, 50.0, 400.0, 350.0)),
        Anchor {
            right: true,
            bottom: true
        }
    );
    // Split in three: the left one keeps its left side, the right one its right side,
    // the middle one the side that moves less.
    assert_eq!(anchor_for(LEFT, Rect::new(0.0, 0.0, 333.0, 400.0)), none);
    assert_eq!(
        anchor_for(RIGHT, Rect::new(675.0, 0.0, 333.0, 400.0)),
        right
    );
    assert_eq!(
        anchor_for(RIGHT, Rect::new(341.0, 0.0, 333.0, 400.0)),
        none,
        "the left side moves 167, the right one 334"
    );
    assert_eq!(
        anchor_for(
            Rect::new(0.0, 0.0, 500.0, 400.0),
            Rect::new(100.0, 0.0, 400.0, 400.0)
        ),
        right
    );
    // Both sides moving alike (a swap of other sizes), or the size staying: left, top.
    assert_eq!(
        anchor_for(
            Rect::new(100.0, 0.0, 300.0, 400.0),
            Rect::new(0.0, 0.0, 500.0, 400.0)
        ),
        none
    );
    assert_eq!(anchor_for(LEFT, RIGHT), none);
}

#[test]
fn an_episode_keeps_its_anchor_and_fills_once_it_grows() {
    let mut e = Episode::new(FULL, FULL.size, RIGHT, 9.0, 2.0, true);
    assert_eq!(
        e.anchor,
        Anchor {
            right: true,
            bottom: false
        }
    );
    assert!(!e.grows.any() && !e.fill);
    // Overshooting, or sent left: the anchor stays.
    assert!(
        !e.retarget(Some(RIGHT.size), Rect::new(0.0, 0.0, 400.0, 400.0))
            .any()
    );
    assert_eq!(
        e.anchor,
        Anchor {
            right: true,
            bottom: false
        }
    );
    assert!(!e.fill);
    // Larger than the window is by now: it grows across from now on, also if it
    // shrinks again, stretched while its plate is to come and its app not told.
    let new = e.retarget(Some(NARROW.size), RIGHT);
    assert_eq!(new, Axes { x: true, y: false });
    e.refresh(Some(false));
    assert!(e.grows.x && !e.grows.y && e.fill);
    assert!(!e.retarget(Some(RIGHT.size), NARROW).any());
    e.refresh(Some(false));
    assert!(e.fill);
    e.refresh(Some(true));
    assert!(!e.fill, "not once its plate is seen");
    let grown = Episode::new(LEFT, LEFT.size, FULL, 9.0, 8.0, false);
    assert!(grown.grows.x && grown.fill && grown.scale == 4.0);
}

#[test]
fn without_motions_a_shrinking_window_is_clipped_against_its_left_and_resized_once_pictured() {
    let (mut p, rx) = still();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, RIGHT)], t0);
    let (batch, updates, verify) = update(&rx);
    assert!(verify);
    let mut log = updates.clone();
    let [a] = updates[..] else {
        panic!("{updates:?}");
    };
    // In the shape of its target from the first frame. Against its left side, though
    // its right side stays: its app's resize moves nothing there.
    assert_eq!(
        (a.window, a.move_to, a.show),
        (A.0, origin(RIGHT), show_at(RIGHT))
    );
    assert_eq!(a.fit, shift(false, false, false));
    assert_eq!(clipped_to(&a), (RIGHT, FALLBACK_RADIUS));
    let (ask, read_radius) = make(&mut p);
    assert!(read_radius, "no border gives its radius");
    answer(&mut p, batch, updates, moved(1), t0);
    assert!(p.resizes.is_empty(), "not before its picture");
    assert!(p.stand_ins.is_waiting(A));

    pictured(&mut p, ask, None, t0 + ms(10));
    // Not waiting for its stand-in to be seen.
    assert_eq!(p.resizes, [(A, RIGHT)]);
    made(&mut p, ask, t0 + ms(13));
    let t1 = t0 + ms(14);
    let seen = frame_at(&mut p, &rx, t1, |_| Some(FULL));
    log.extend(&seen);
    let [s] = seen[..] else {
        panic!("{seen:?}");
    };
    assert_eq!(s.show, above(RIGHT, A));
    assert_eq!(
        s.fit,
        shift(false, false, false),
        "a stand-in is never filled"
    );
    assert_eq!(clipped_to(&s).0, RIGHT);
    assert!(p.take_cover_ops().is_empty(), "not checked at its old size");
    let t = t1 + ms(7);
    p.frame(t, None, |_| Some(FULL), &mut ());
    assert!(rx.try_recv().is_err(), "nothing changes");

    // Resized: checked in the frame that finds it so, which need not show it again.
    let t2 = t + ms(7);
    assert!(frame_at(&mut p, &rx, t2, |_| Some(RIGHT)).is_empty());
    let ask = check(&mut p, RIGHT);
    p.cover_reply(Reply::Checked {
        id: A,
        ask,
        paint: Paint::New,
    });
    // Drawn: shown as it is in the frame its stand-in goes with, without a fade.
    let seen = frame_at(&mut p, &rx, t2 + ms(7), |_| Some(RIGHT));
    assert_eq!(shows(&seen), [(STAND_IN, Show::Away), (A.0, Show::Reset)]);
    assert_eq!(
        p.take_cover_ops(),
        [Op::Drop {
            stand_in: STAND_IN,
            order_out: false
        }]
    );
    assert!(!p.animating() && p.episodes.is_empty());
    assert_eq!(p.stats.paints.new, 0, "reported with the animation");
    unstretched(&log, A);
}

/// A, on its way from FULL to RIGHT, resized once its stand-in was seen: at the time
/// returned, the frame that saw that was answered.
fn shrinking_on_its_way() -> (
    Placer,
    mpsc::Receiver<Request>,
    World,
    Instant,
    Vec<WindowUpdate>,
) {
    let (mut p, rx) = on_way();
    p.enable_covers();
    let animation = Animation::default();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    let mut log = updates.clone();
    let a = of(&updates, A);
    // Where it is, moved to its target's origin by the same transaction.
    assert_eq!((a.move_to, a.show), (origin(RIGHT), show_at(FULL)));
    assert_eq!(a.fit, shift(true, false, false));
    assert_eq!(clipped_to(a).0, FULL);
    let (ask, _) = make(&mut p);
    answer(&mut p, batch, updates, moved(1), t0);
    assert!(p.stand_ins.is_waiting(A));

    // Its app could leave a hole around it shrinking before its stand-in shows.
    pictured(&mut p, ask, None, t0 + ms(5));
    made(&mut p, ask, t0 + ms(6));
    assert!(p.resizes.is_empty(), "not before its stand-in is seen");
    let t1 = t0 + ms(7);
    let r = p.motions[&A].at(&animation, t1);
    let seen = frame_at(&mut p, &rx, t1, |_| Some(FULL));
    log.extend(&seen);
    assert_eq!(shows(&seen), [(A.0, show_at(r)), (STAND_IN, above(r, A))]);
    assert_eq!(p.stand_ins.stand(A), Some(Stand::Over(STAND_IN, t1)));
    let mut t = t1;
    for _ in 1..SEEN_FRAMES {
        t += ms(7);
        log.extend(frame_at(&mut p, &rx, t, |_| Some(FULL)));
        assert!(p.resizes.is_empty(), "not seen yet");
    }
    t += ms(7);
    log.extend(frame_at(&mut p, &rx, t, |_| Some(FULL)));
    assert_eq!(p.resizes, [(A, RIGHT)]);
    (p, rx, w, t, log)
}

#[test]
fn on_its_way_a_shrinking_window_is_resized_once_its_stand_in_is_seen() {
    shrinking_on_its_way();
}

#[test]
fn a_window_drawn_on_its_way_is_crossfaded_with_its_stand_in_meanwhile() {
    let (mut p, rx, _, t, mut log) = shrinking_on_its_way();
    let animation = Animation::default();
    // Not resized yet: nothing to check.
    let t1 = t + ms(7);
    log.extend(frame_at(&mut p, &rx, t1, |_| Some(FULL)));
    assert!(p.take_cover_ops().is_empty());
    // Checked in the first frame its frame has its new size, on its way.
    let t2 = t1 + ms(7);
    let seen = frame_at(&mut p, &rx, t2, |_| Some(RIGHT));
    log.extend(&seen);
    let r = p.motions[&A].at(&animation, t2);
    assert_eq!(shows(&seen), [(A.0, show_at(r)), (STAND_IN, show_at(r))]);
    let ask = check(&mut p, RIGHT);
    p.cover_reply(Reply::Checked {
        id: A,
        ask,
        paint: Paint::New,
    });

    let mut alphas = Vec::new();
    let mut at = t2;
    let gone = loop {
        at += ms(7);
        let seen = frame_at(&mut p, &rx, at, |_| Some(RIGHT));
        log.extend(&seen);
        assert!(p.motions.contains_key(&A), "still on its way");
        let s = of(&seen, WindowId(STAND_IN));
        match s.show {
            Show::Faded { alpha, .. } => {
                assert_eq!(s.fit, shift(true, false, false));
                alphas.push(alpha);
            }
            Show::Away => break at,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(alphas.first(), Some(&1.0));
    assert!(alphas.windows(2).all(|a| a[1] < a[0]), "{alphas:?}");
    let start = t2 + ms(7);
    assert!(gone >= start + CROSSFADE && gone < start + CROSSFADE + ms(7));
    // Its stand-in gone, it goes on clipped, and is reset once there.
    let end = p.motions[&A].ends_at(&animation);
    let seen = frame_at(&mut p, &rx, end - ms(1), |_| Some(RIGHT));
    log.extend(&seen);
    assert_eq!(seen.len(), 1);
    assert!(!p.stand_ins.has(A));
    let seen = frame_at(&mut p, &rx, end, |_| Some(RIGHT));
    assert_eq!(shows(&seen), [(A.0, Show::Reset)]);
    assert!(!p.animating());
    unstretched(&log, A);
}

#[test]
fn a_window_drawn_once_there_is_reset_as_its_stand_in_goes_after_fading() {
    let (mut p, rx, _, _, mut log) = shrinking_on_its_way();
    let animation = Animation::default();
    let end = p.motions[&A].ends_at(&animation);
    // Its app slow: there, held at its target with its stand-in.
    log.extend(frame_at(&mut p, &rx, end, |_| Some(FULL)));
    assert!(p.motions.is_empty() && p.held.contains_key(&A));
    let t1 = end + ms(7);
    let seen = frame_at(&mut p, &rx, t1, |_| Some(RIGHT));
    log.extend(&seen);
    assert_eq!(
        shows(&seen),
        [(A.0, show_at(RIGHT)), (STAND_IN, show_at(RIGHT))]
    );
    let ask = check(&mut p, RIGHT);
    p.cover_reply(Reply::Checked {
        id: A,
        ask,
        paint: Paint::New,
    });
    let mut at = t1;
    let mut last = 1.1;
    let seen = loop {
        at += ms(7);
        let seen = frame_at(&mut p, &rx, at, |_| Some(RIGHT));
        if seen.iter().any(|u| u.show == Show::Reset) {
            break seen;
        }
        log.extend(&seen);
        let (_, alpha) = faded(of(&seen, WindowId(STAND_IN)));
        assert!(alpha < last);
        last = alpha;
    };
    assert!(at >= t1 + ms(7) + CROSSFADE, "the whole fade once there");
    assert_eq!(shows(&seen), [(STAND_IN, Show::Away), (A.0, Show::Reset)]);
    assert!(!p.animating());
    unstretched(&log, A);
}

#[test]
fn a_window_never_drawn_is_shown_as_it_is_after_a_while() {
    let (mut p, rx) = still();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    let (ask, _) = make(&mut p);
    answer(&mut p, batch, updates, moved(1), t0);
    pictured(&mut p, ask, None, t0);
    made(&mut p, ask, t0);
    frame_at(&mut p, &rx, t0 + ms(7), |_| Some(FULL));
    let t1 = t0 + ms(14);
    frame_at(&mut p, &rx, t1, |_| Some(RIGHT));
    let ask = check(&mut p, RIGHT);
    p.cover_reply(Reply::Checked {
        id: A,
        ask,
        paint: Paint::Old,
    });
    let seen = frame_at(&mut p, &rx, t1 + PAINT_PATIENCE - ms(1), |_| Some(RIGHT));
    assert!(seen.is_empty());
    check(&mut p, RIGHT);
    let seen = frame_at(&mut p, &rx, t1 + PAINT_PATIENCE, |_| Some(RIGHT));
    assert_eq!(shows(&seen), [(STAND_IN, Show::Away), (A.0, Show::Reset)]);
    assert_eq!(p.stats.paints.unpainted, 0, "reported with the animation");
}

#[test]
fn a_new_target_keeps_the_anchor_and_does_not_wait_again() {
    let (mut p, rx, w, t, _) = shrinking_on_its_way();
    let further = Rect::new(0.0, 0.0, 1050.0, 400.0);
    place(&mut p, &w, &[target(A, further)], t + ms(3));
    let (batch, updates, _) = update(&rx);
    let a = of(&updates, A);
    // Its app is resizing it already: stretched, it would show that by the old factor.
    assert_eq!(
        a.fit,
        shift(true, false, false),
        "the same anchor, not stretched"
    );
    let ops = p.take_cover_ops();
    assert!(
        matches!(ops[..], [Op::Plate { id: A, .. }]),
        "the same stand-in, and a plate where it grows: {ops:?}"
    );
    answer(&mut p, batch, updates, moved(1), t + ms(3));
    assert_eq!(p.resizes, [(A, RIGHT), (A, further)]);
}

#[test]
fn a_borderless_window_is_clipped_with_the_radius_its_stand_in_reads() {
    let (mut p, rx) = still();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    let (ask, true) = make(&mut p) else {
        panic!("its radius is not read");
    };
    answer(&mut p, batch, updates, moved(1), t0);
    pictured(&mut p, ask, Some(16.0), t0);
    let seen = frame_at(&mut p, &rx, t0 + ms(7), |_| Some(FULL));
    assert_eq!(clipped_to(of(&seen, A)), (RIGHT, 16.0));
}

/// Companions with the radius of their windows.
struct Rounded;

impl Companions for Rounded {
    fn companion(&self, id: WindowId) -> Option<Companion> {
        (id == A).then_some(Companion {
            window: RING,
            drawn: FULL.size,
            by: 2.0,
            radius: 12.0,
            unstretched: false,
        })
    }

    fn settle(&mut self, _: WindowId, _: Rect) -> bool {
        false
    }
}

#[test]
fn a_window_with_a_border_is_clipped_with_its_radius() {
    let (mut p, rx) = still();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    p.apply(
        placing(
            &w,
            &[target(A, RIGHT)],
            &[10],
            &Rounded,
            Instant::now(),
            None,
        ),
        &mut Vec::new(),
    );
    let (_, updates, _) = update(&rx);
    assert_eq!(clipped_to(of(&updates, A)), (RIGHT, 12.0));
    let ring = of(&updates, WindowId(RING));
    assert_eq!(ring.clip, Clip::Keep, "a border is not clipped");
    let (_, read_radius) = make(&mut p);
    assert!(!read_radius);
}

#[test]
fn without_stand_ins_a_window_is_clipped_and_resized_at_once() {
    let (mut p, rx) = still();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, FULL)], t0);
    let (batch, updates, _) = update(&rx);
    let mut log = updates.clone();
    assert_eq!(of(&updates, A).fit, shift(false, false, true));
    assert!(p.take_cover_ops().is_empty());
    answer(&mut p, batch, updates, moved(1), t0);
    assert_eq!(p.resizes, [(A, FULL)]);
    // Stretched by the size the bridge reads, it is shown again at every frame until
    // it has its new size.
    let seen = frame_at(&mut p, &rx, t0 + ms(7), |_| Some(LEFT));
    assert_eq!(shows(&seen), [(A.0, show_at(FULL))]);
    log.extend(&seen);
    let seen = frame_at(&mut p, &rx, t0 + ms(14), |_| Some(FULL));
    assert_eq!(shows(&seen), [(A.0, Show::Reset)]);
    log.extend(&seen);
    unstretched(&log, A);

    // On its way too.
    let (mut p, rx) = on_way();
    let w = world(&[(A, FULL)]);
    place(&mut p, &w, &[target(A, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    assert_eq!(of(&updates, A).fit, shift(true, false, false));
    answer(&mut p, batch, updates, moved(1), t0);
    assert_eq!(p.resizes, [(A, RIGHT)]);
}

#[test]
fn a_stand_in_never_pictured_lets_the_resize_go_without_it() {
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    make(&mut p);
    answer(&mut p, batch, updates, moved(1), t0);
    let frames = |_| Some(FULL);
    frame_at(&mut p, &rx, t0 + ms(50), frames);
    assert!(p.resizes.is_empty());
    frame_at(
        &mut p,
        &rx,
        t0 + crate::place::stand_in::PICTURE_PATIENCE,
        frames,
    );
    assert_eq!(p.resizes, [(A, RIGHT)]);
    assert!(!p.stand_ins.has(A) && p.episodes.contains_key(&A));
}

#[test]
fn moves_of_the_same_size_drags_and_slides_are_not_clipped() {
    // A swap of the same size.
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, LEFT), (B, RIGHT)]);
    place(
        &mut p,
        &w,
        &[target(A, RIGHT), target(B, LEFT)],
        Instant::now(),
    );
    let (_, updates, _) = update(&rx);
    assert!(
        updates
            .iter()
            .all(|u| u.fit == Fit::Scale && u.clip == Clip::Keep)
    );
    assert!(p.episodes.is_empty());

    // A drag that moves a window without resizing it (its stand-in is of no use).
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    pass(
        &mut p,
        &w,
        &[target(A, by(LEFT, 100.0))],
        Follow::Drag,
        Instant::now(),
    );
    assert!(p.episodes.is_empty() && p.held.contains_key(&A));
    assert!(p.take_cover_ops().is_empty());
    let seen = frame_at(&mut p, &rx, Instant::now(), |_| Some(LEFT));
    assert!(
        seen.iter()
            .all(|u| u.fit == Fit::Scale && u.clip == Clip::Keep)
    );
}

#[test]
fn a_swap_of_other_sizes_keeps_the_top_left() {
    let (mut p, rx) = on_way();
    let (narrow, wide) = (
        Rect::new(0.0, 0.0, 300.0, 400.0),
        Rect::new(308.0, 0.0, 700.0, 400.0),
    );
    let w = world(&[(A, narrow), (B, wide)]);
    place(
        &mut p,
        &w,
        &[target(A, wide), target(B, narrow)],
        Instant::now(),
    );
    update(&rx);
    assert_eq!(p.episodes[&A].anchor, Anchor::default());
    assert_eq!(p.episodes[&B].anchor, Anchor::default());
}

#[test]
fn without_a_bridge_that_clips_windows_are_scaled_as_before() {
    for animation in [
        Animation::default(),
        Animation {
            duration: Duration::ZERO,
            ..Animation::default()
        },
    ] {
        let (mut p, rx) = placer(Some(animation));
        p.enable_covers();
        let w = world(&[(A, FULL)]);
        place(&mut p, &w, &[target(A, RIGHT)], Instant::now());
        let (_, updates, _) = update(&rx);
        assert!(
            updates
                .iter()
                .all(|u| u.fit == Fit::Scale && u.clip == Clip::Keep)
        );
        assert!(p.episodes.is_empty());
        assert!(matches!(
            p.take_cover_ops()[..],
            [Op::Make {
                read_radius: false,
                ..
            }]
        ));
    }
}

#[test]
fn past_the_clips_the_bridge_keeps_windows_are_scaled_as_before() {
    let (mut p, rx) = still();
    p.enable_covers();
    for i in 0..MAX_CLIPPED / 2 {
        p.episodes.insert(
            WindowId(1000 + i as u32),
            Episode::new(FULL, FULL.size, RIGHT, 9.0, 1.0, false),
        );
    }
    let w = world(&[(A, FULL)]);
    place(&mut p, &w, &[target(A, RIGHT)], Instant::now());
    let (_, updates, _) = update(&rx);
    let a = of(&updates, A);
    assert_eq!((a.fit, a.clip), (Fit::Scale, Clip::Keep));
    assert!(!p.episodes.contains_key(&A));
}

#[test]
fn a_window_the_bridge_did_not_show_clipped_is_reset() {
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    p.frame(t0 + ms(7), None, |_| Some(FULL), &mut ());
    let (batch, updates, _) = update(&rx);
    let n = updates.len();
    answer(
        &mut p,
        batch,
        updates,
        vec![MoveStatus::NotApplied; n],
        t0 + ms(7),
    );
    assert!(p.motions.is_empty());
    let seen = frame_at(&mut p, &rx, t0 + ms(14), |_| Some(FULL));
    assert_eq!(shows(&seen), [(A.0, Show::Reset)]);
    assert!(p.episodes.is_empty());
}

#[test]
fn a_clipped_window_parked_with_its_workspace_is_shown_unclipped() {
    let (mut p, rx) = on_way();
    let w = on_display(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    assert!(p.episodes.contains_key(&A));
    place(&mut p, &w, &[target(A, CORNER)], t0 + ms(7));
    let (_, updates, _) = update(&rx);
    let a = of(&updates, A);
    assert_eq!((a.fit, a.clip), (Fit::Scale, Clip::Release));
    assert!(p.episodes.is_empty());
}

#[test]
fn a_drag_grabbing_a_window_mid_episode_never_asks_a_scaled_stand_in() {
    let (mut p, rx) = on_way();
    p.enable_covers();
    let t0 = Instant::now();
    // Start a shrinking episode; let S_old finish fading mid-motion while the episode
    // stays active until the motion ends.
    let w0 = world(&[(A, FULL)]);
    place(&mut p, &w0, &[target(A, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    let (ask, _) = make(&mut p);
    p.cover_reply(Reply::Pictured {
        id: A,
        ask,
        radius: None,
    });
    p.cover_reply(Reply::Made {
        id: A,
        ask,
        stand_in: 90,
        checks: true,
    });
    for step in 1..=3 {
        let _ = frame_at(&mut p, &rx, t0 + ms(7 * step), |_| Some(FULL));
    }
    assert!(
        std::mem::take(&mut p.resizes)
            .iter()
            .any(|&(id, _)| id == A)
    );
    // App resized; paint check succeeds and fades S_old away while motion continues.
    let _ = frame_at(&mut p, &rx, t0 + ms(30), |_| Some(RIGHT));
    let [Op::Check { ask: check_ask, .. }] = p.take_cover_ops()[..] else {
        panic!("expected Op::Check");
    };
    p.cover_reply(Reply::Checked {
        id: A,
        ask: check_ask,
        paint: Paint::New,
    });
    let _ = frame_at(&mut p, &rx, t0 + ms(37), |_| Some(RIGHT));
    let _ = frame_at(&mut p, &rx, t0 + ms(200), |_| Some(RIGHT));
    let _ = p.take_cover_ops();
    assert!(p.episodes.contains_key(&A));
    assert!(!p.stand_ins.has(A));

    // Now a drag grabs A mid-episode and moves it to a larger rect.
    let bigger = Rect::new(0.0, 0.0, 900.0, 800.0);
    let w1 = world(&[(A, RIGHT)]);
    pass(
        &mut p,
        &w1,
        &[target(A, bigger)],
        Follow::Drag,
        t0 + ms(210),
    );
    // No unclipped stand-in is requested, only a plate where it grows; its app was
    // told a size already, so it is not stretched meanwhile.
    let ops = p.take_cover_ops();
    assert!(matches!(ops[..], [Op::Plate { id: A, .. }]), "{ops:?}");
    assert!(!p.stand_ins.has(A));
    assert!(p.episodes[&A].grows.any() && !p.episodes[&A].fill);
    // Released, it is pictured before its resize, which goes once it is (and not
    // stuck waiting on a stand-in).
    pass(
        &mut p,
        &w1,
        &[target(A, bigger)],
        Follow::Release,
        t0 + ms(220),
    );
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0 + ms(220));
    assert!(p.resizes.is_empty());
    let (ask, _) = make(&mut p);
    pictured(&mut p, ask, None, t0 + ms(230));
    assert_eq!(std::mem::take(&mut p.resizes), [(A, bigger)]);
}

#[test]
fn steering_a_shrinking_episode_into_growth_updates_fill_and_rechecks() {
    let (mut p, rx) = on_way();
    p.enable_covers();
    let t0 = Instant::now();
    // Begin shrinking FULL -> RIGHT (grows = false, fill = false).
    let w0 = world(&[(A, FULL)]);
    place(&mut p, &w0, &[target(A, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    assert!(!p.episodes[&A].fill);

    // Suppose the window already has a larger target frame (steer path: no send).
    let bigger = Rect::new(0.0, 0.0, 1200.0, 800.0);
    let w1 = world(&[(A, bigger)]);
    place(&mut p, &w1, &[target(A, bigger)], t0 + ms(20));
    assert!(p.episodes[&A].grows.any());
    assert!(p.episodes[&A].fill);
}

#[test]
fn a_window_sliding_in_to_a_tile_of_another_size_is_clipped_at_its_own() {
    // B is parked at the area's size and comes back to half of it.
    let (mut p, rx) = on_way();
    p.enable_covers();
    let half = Rect::new(0.0, 0.0, 250.0, 400.0);
    let w = on_display(&[(B, CORNER)]);
    let t0 = Instant::now();
    p.slide(B, slides(false).1);
    place(&mut p, &w, &[target(B, half)], t0);
    let (batch, updates, _) = update(&rx);
    let b = of(&updates, B);
    let from = by(half, 1100.0);
    assert_eq!(
        (b.move_to, b.show, b.fit, clipped_to(b).0),
        (
            origin(half),
            show_at(from),
            shift(false, false, false),
            from
        )
    );
    assert!(p.motions[&B].slide.is_some() && p.episodes.contains_key(&B));
    let ops = p.take_cover_ops();
    let [Op::Make { id: B, ask, .. }] = ops[..] else {
        panic!("{ops:?}");
    };
    answer(&mut p, batch, updates, moved(1), t0);
    assert!(p.resizes.is_empty(), "pictured first");
    p.cover_reply(Reply::Pictured {
        id: B,
        ask,
        radius: None,
    });
    p.resize_unblocked(no_apps(), t0 + ms(10));
    assert!(
        p.resizes.is_empty(),
        "shrinking on its way: its stand-in seen first"
    );
    p.cover_reply(Reply::Made {
        id: B,
        ask,
        stand_in: STAND_IN,
        checks: true,
    });
    let mut log = Vec::new();
    let mut t = t0 + ms(14);
    for _ in 0..=SEEN_FRAMES {
        log.extend(frame_at(&mut p, &rx, t, |_| Some(CORNER)));
        p.resize_unblocked(no_apps(), t);
        t += ms(7);
    }
    assert_eq!(p.resizes, [(B, half)]);
    let s = log.iter().find(|u| u.window == STAND_IN).unwrap();
    assert!(matches!(s.show, Show::Above { window, .. } if window == B.0));
    // Never scaled on the way, nor once there until drawn.
    let w = on_display(&[(B, half)]);
    while p.motions.contains_key(&B) {
        log.extend(frame_at(&mut p, &rx, t, |id| w.window(id).map(|w| w.frame)));
        t += ms(7);
    }
    unstretched(&log, B);
}

#[test]
fn a_window_sliding_in_at_another_size_keeps_its_anchor_when_its_target_changes() {
    // B, cut to the left of its slide's rectangle, heads for a tile whose right side
    // is where it was: shifted against the right now, its content would jump.
    let (mut p, rx) = on_way();
    let half = Rect::new(0.0, 0.0, 250.0, 400.0);
    let w = on_display(&[(B, CORNER)]);
    let t0 = Instant::now();
    p.slide(B, slides(false).1);
    place(&mut p, &w, &[target(B, half)], t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    let left = Anchor {
        right: false,
        bottom: false,
    };
    assert_eq!(p.episodes[&B].anchor, left);
    // Moved to the tile's origin, at its own size still.
    let w = on_display(&[(B, Rect::new(0.0, 0.0, 500.0, 400.0))]);
    // Near the end of its slide, where the tile's right side moves least.
    let t1 = t0 + ms(760);
    assert!(p.motions[&B].at(&Animation::default(), t1).origin.x < 10.0);
    let narrower = Rect::new(100.0, 0.0, 150.0, 400.0);
    place(&mut p, &w, &[target(B, narrower)], t1);
    let (_, updates, _) = update(&rx);
    assert_eq!(p.episodes[&B].anchor, left);
    assert_eq!(of(&updates, B).fit, shift(false, false, false));
}

#[test]
fn a_window_sliding_out_while_its_size_changes_stays_clipped_and_is_reset_at_the_end() {
    let (mut p, rx) = on_way();
    let w = on_display(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, LEFT)], t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    assert!(p.episodes.contains_key(&A));
    // Its workspace goes before its app resized it.
    let t1 = t0 + ms(100);
    let r = p.motions[&A].at(&Animation::default(), t1);
    p.slide(A, slides(false).0);
    place(
        &mut p,
        &w,
        &[target(A, Rect::new(1099.0, 499.0, 500.0, 400.0))],
        t1,
    );
    let (batch, updates, _) = update(&rx);
    let a = of(&updates, A);
    assert_eq!((a.show, clipped_to(a).0), (show_at(r), r));
    assert!(matches!(a.fit, Fit::Shift { .. }));
    assert!(p.motions[&A].outgoing() && p.episodes.contains_key(&A));
    answer(&mut p, batch, updates, moved(1), t1);
    let mut t = t1;
    let mut log = Vec::new();
    while p.motions.contains_key(&A) {
        t += ms(7);
        log.extend(frame_at(&mut p, &rx, t, |_| Some(FULL)));
    }
    unstretched(&log, A);
    let reset = log.last().unwrap();
    assert_eq!((reset.window, reset.show), (A.0, Show::Reset));
    assert!(!p.held.contains_key(&A) && p.episodes.is_empty());
}

#[test]
fn a_window_sliding_in_at_its_own_size_or_without_clips_is_scaled_as_before() {
    for (clips, size) in [(true, CORNER.size), (false, LEFT.size)] {
        let (p, rx) = on_way();
        let mut p = p.with_clips(clips);
        let to = Rect {
            origin: LEFT.origin,
            size,
        };
        let w = on_display(&[(B, CORNER)]);
        p.slide(B, slides(false).1);
        place(&mut p, &w, &[target(B, to)], Instant::now());
        let (_, updates, _) = update(&rx);
        let b = of(&updates, B);
        assert_eq!((b.fit, b.clip), (Fit::Scale, Clip::Keep), "{clips}");
        assert!(p.episodes.is_empty());
    }
}

#[test]
fn a_held_window_never_waits_for_its_stand_in_and_is_shown_again_until_resized() {
    let held = |from: Rect, to: Rect| Episode::new(from, from.size, to, 9.0, 1.0, true).held(true);
    // Shown at the size its app is to give it, it is resized as soon as pictured.
    for to in [LEFT, RIGHT, Rect::new(308.0, 0.0, 700.0, 400.0)] {
        assert!(!held(FULL, to).sees_first(false));
    }
    assert!(!held(BOTTOM, Rect::new(0.0, 508.0, 500.0, 292.0)).sees_first(false));
    // On its way, it waits only if it shrinks: the motion's rectangle is larger.
    let on_way = |from: Rect, to: Rect| Episode::new(from, from.size, to, 9.0, 1.0, true);
    assert!(on_way(FULL, RIGHT).sees_first(false));
    assert!(!on_way(RIGHT, Rect::new(308.0, 0.0, 700.0, 400.0)).sees_first(false));

    // Against its right side, from its app being told a size until it has it, at
    // most RESHIFT_PATIENCE: the bridge shifts it by the size it reads.
    let t0 = Instant::now();
    let mut e = held(FULL, RIGHT);
    assert_eq!(
        e.anchor,
        Anchor {
            right: true,
            bottom: false
        }
    );
    assert!(!e.reshifts(Some(FULL.size), t0), "not told yet");
    e.tell(RIGHT.size, t0);
    assert!(e.reshifts(Some(FULL.size), t0 + ms(7)));
    assert!(e.reshifts(None, t0 + ms(7)));
    assert!(!e.reshifts(Some(RIGHT.size), t0 + ms(14)), "resized");
    assert!(
        !e.reshifts(Some(FULL.size), t0 + RESHIFT_PATIENCE),
        "never resized"
    );
    // Against its left and top, unstretched, it is shown the same at any size.
    let mut e = held(FULL, LEFT);
    e.tell(LEFT.size, t0);
    assert!(!e.reshifts(Some(FULL.size), t0 + ms(7)));
    // A resize without motions is shown so whichever sides stay.
    let mut e = held(FULL, RIGHT).still();
    assert_eq!(e.anchor, Anchor::default());
    e.decide(FULL, RIGHT);
    assert_eq!(e.anchor, Anchor::default(), "decided once and for all");
    e.tell(RIGHT.size, t0);
    assert!(!e.reshifts(Some(FULL.size), t0 + ms(7)));
}
