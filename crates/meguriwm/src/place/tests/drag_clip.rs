//! Resize drags shown clipped (`docs/design/non-stretch-resize.md`, 3.2): the windows
//! follow the drag at their own sizes at once, their apps resize them where the drag
//! pauses, and its end goes as a resize without motions does.

use super::clip::{clipped_to, frame_at, made, make, on_way, pictured, shift, still};
use super::*;
use crate::cover::Reply;
use crate::place::clip::anchor_for;
use crate::place::stand_in::{PlateStand, SEEN_FRAMES, Stand};
use meguri_dock::{Anchor, Axes};

const PLATE: u32 = 800;
const NARROW: Rect = Rect::new(0.0, 0.0, 300.0, 400.0);
/// FULL moved to the origin of RIGHT, by a pause.
const MOVED: Rect = Rect::new(508.0, 0.0, 1008.0, 400.0);

/// The plate asked for A alone (a drag pictures nothing until it pauses).
fn plate_asked(p: &mut Placer) -> u64 {
    let ops = p.take_cover_ops();
    let [Op::Plate { id: A, ask, .. }] = ops[..] else {
        panic!("{ops:?}");
    };
    ask
}

fn plated(p: &mut Placer, ask: u64) {
    p.cover_reply(Reply::Plated {
        id: A,
        ask,
        plate: Some(PLATE),
    });
}

/// A pass of a drag, with `companions`.
fn drag_with<C: Companions>(
    p: &mut Placer,
    w: &World,
    to: Rect,
    follow: Follow,
    companions: &C,
    at: Instant,
) {
    p.apply(
        Placing {
            follow,
            ..placing(w, &[target(A, to)], &[10], companions, at, None)
        },
        &mut Vec::new(),
    );
}

/// Answers an update the pass sent, if any.
fn answer_any(p: &mut Placer, rx: &mpsc::Receiver<Request>, at: Instant) {
    if let Ok(Request::Update { batch, updates, .. }) = rx.try_recv() {
        let n = updates.len();
        answer(p, batch, updates, moved(n), at);
    }
}

#[test]
fn a_drag_shows_windows_clipped_at_once_without_waiting_for_pictures() {
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    assert!(rx.try_recv().is_err(), "nothing is sent while dragging");
    assert!(p.episodes.contains_key(&A));
    assert!(
        p.take_cover_ops().is_empty(),
        "shrinking: no plate, and no picture until the drag pauses"
    );
    assert!(!p.stand_ins.has(A) && !p.stand_ins.picturing(t0));
    // The first frame shows it where the drag has it, 1:1, cut there.
    let seen = frame_at(&mut p, &rx, t0, |_| Some(FULL));
    let [a] = seen[..] else {
        panic!("{seen:?}");
    };
    assert_eq!(
        (a.window, a.show, a.fit),
        (A.0, show_at(LEFT), shift(false, false, false)),
        "never stretched where it shrinks"
    );
    assert_eq!(clipped_to(&a).0, LEFT);
    assert!(!p.stand_ins.picturing(t0 + ms(7)));

    // Growing across and shrinking down: stretched across only.
    let (mut p, rx) = on_way();
    p.enable_covers();
    let (tall, wide) = (
        Rect::new(0.0, 0.0, 500.0, 600.0),
        Rect::new(0.0, 0.0, 800.0, 300.0),
    );
    let w = world(&[(A, tall)]);
    pass(&mut p, &w, &[target(A, wide)], Follow::Drag, t0);
    plate_asked(&mut p);
    assert!(!p.stand_ins.picturing(t0));
    let seen = frame_at(&mut p, &rx, t0, |_| Some(tall));
    assert_eq!(of(&seen, A).fit, shift(false, false, true));
}

#[test]
fn the_sides_a_drag_leaves_are_the_anchors() {
    let from = Rect::new(100.0, 100.0, 400.0, 300.0);
    let anchor = |right, bottom| Anchor { right, bottom };
    let cases = [
        // The left side, out.
        (Rect::new(50.0, 100.0, 450.0, 300.0), anchor(true, false)),
        // The right side, in.
        (Rect::new(100.0, 100.0, 350.0, 300.0), anchor(false, false)),
        // The top, out.
        (Rect::new(100.0, 50.0, 400.0, 350.0), anchor(false, true)),
        // The bottom, in.
        (Rect::new(100.0, 100.0, 400.0, 250.0), anchor(false, false)),
        // The top left corner: the bottom right one stays.
        (Rect::new(50.0, 50.0, 450.0, 350.0), anchor(true, true)),
        // The bottom left corner: the top right one stays.
        (Rect::new(150.0, 100.0, 350.0, 350.0), anchor(true, false)),
        // The top right corner: the bottom left one stays.
        (Rect::new(100.0, 150.0, 450.0, 250.0), anchor(false, true)),
    ];
    for (to, anchor) in cases {
        assert_eq!(anchor_for(from, to), anchor, "{to}");
        let (mut p, rx) = on_way();
        let w = world(&[(A, from)]);
        let t0 = Instant::now();
        pass(&mut p, &w, &[target(A, to)], Follow::Drag, t0);
        assert_eq!(p.episodes[&A].anchor, anchor, "{to}");
        let seen = frame_at(&mut p, &rx, t0, |_| Some(from));
        assert!(
            matches!(of(&seen, A).fit, Fit::Shift { anchor: a, .. } if a == anchor),
            "{seen:?}"
        );
    }
}

#[test]
fn a_growing_window_is_stretched_only_until_its_plate_is_seen() {
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, FULL)], Follow::Drag, t0);
    let ask = plate_asked(&mut p);
    let seen = frame_at(&mut p, &rx, t0, |_| Some(LEFT));
    assert_eq!(of(&seen, A).fit, shift(false, false, true));
    plated(&mut p, ask);
    let mut t = t0 + ms(7);
    let seen = frame_at(&mut p, &rx, t, |_| Some(LEFT));
    assert!(
        matches!(
            seen[..],
            [WindowUpdate {
                window: PLATE,
                show: Show::Below { window, .. },
                fit: Fit::Scale,
                ..
            }] if window == A.0
        ),
        "{seen:?}"
    );
    assert_eq!(p.stand_ins.plate(A), Some(PlateStand::Over(PLATE)));
    for _ in 1..SEEN_FRAMES {
        t += ms(7);
        let seen = frame_at(&mut p, &rx, t, |_| Some(LEFT));
        assert!(seen.iter().all(|u| u.window != A.0), "{seen:?}");
        assert!(p.episodes[&A].fill);
    }
    // Seen: this very frame shows it unstretched.
    t += ms(7);
    let seen = frame_at(&mut p, &rx, t, |_| Some(LEFT));
    assert_eq!(of(&seen, A).fit, shift(false, false, false));
    assert!(!p.episodes[&A].fill);
    let seen = frame_at(&mut p, &rx, t + ms(7), |_| Some(LEFT));
    assert!(seen.is_empty(), "{seen:?}");
}

/// The frame after a pause: it moves A to where the drag has it (`to`), and shows it
/// there as the frame before did, shifted and cut alike. Answered.
fn pause_moves(
    p: &mut Placer,
    rx: &mpsc::Receiver<Request>,
    at: Instant,
    own: Rect,
    to: Rect,
    fit: Fit,
) {
    let seen = frame_at(p, rx, at, |_| Some(own));
    let a = of(&seen, A);
    assert_eq!(
        (a.move_to, a.show, a.fit, clipped_to(a).0),
        (origin(to), show_at(to), fit, to),
        "{seen:?}"
    );
}

/// A dragged from FULL to LEFT, the drag pausing there: its app resized there once its
/// picture is taken and the frame that moved it there answered. Returns the time of
/// the pause.
fn paused_shrinking() -> (Placer, mpsc::Receiver<Request>, Instant, u64) {
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    frame_at(&mut p, &rx, t0, |_| Some(FULL));
    // Still moving (or not long enough still): nothing goes.
    pass(
        &mut p,
        &w,
        &[target(A, LEFT)],
        Follow::Drag,
        t0 + DRAG_IDLE - ms(10),
    );
    assert!(p.take_cover_ops().is_empty() && p.paused.is_empty());
    let t1 = t0 + DRAG_IDLE;
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t1);
    let (ask, read_radius) = make(&mut p);
    assert!(read_radius, "no border gives its radius");
    pause_moves(&mut p, &rx, t1, FULL, LEFT, shift(false, false, false));
    assert!(p.paused.is_empty(), "pictured first");
    pictured(&mut p, ask, None, t1 + ms(10));
    assert_eq!(p.paused, [(A, LEFT)]);
    assert!(p.resizes.is_empty(), "no send of the schedule");
    assert!(rx.try_recv().is_err(), "nothing for the bridge");
    (p, rx, t1, ask)
}

#[test]
fn a_drag_that_pauses_wakes_the_core_for_it_and_no_more_once_done() {
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    frame_at(&mut p, &rx, t0, |_| Some(FULL));
    // A pass of the drag that moves nothing: the schedule polls the drag later than
    // the pause is due, which wakes the core then.
    let t = t0 + ms(120);
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t);
    assert!(p.schedule.wake().is_some_and(|at| at > t0 + DRAG_IDLE));
    assert_eq!(p.next_wake(t), Some(t0 + DRAG_IDLE));
    let t1 = t0 + DRAG_IDLE;
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t1);
    let (ask, _) = make(&mut p);
    pictured(&mut p, ask, None, t1 + ms(5));
    pause_moves(
        &mut p,
        &rx,
        t1 + ms(7),
        FULL,
        LEFT,
        shift(false, false, false),
    );
    assert_eq!(p.paused, [(A, LEFT)]);
    // Its app gave it the size: neither the drag nor the pause has the core wake.
    let w = world(&[(A, LEFT)]);
    let t2 = t1 + ms(30);
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t2);
    assert_eq!(p.next_wake(t2), None);
    assert_eq!(p.paused, [(A, LEFT)]);
}

#[test]
fn a_drag_that_pauses_has_the_app_resize_there_once() {
    let (mut p, rx, t1, _) = paused_shrinking();
    let w = world(&[(A, LEFT)]);
    for n in 1..=5 {
        let at = t1 + ms(40 * n);
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, at);
        frame_at(&mut p, &rx, at, |_| Some(LEFT));
    }
    assert_eq!(p.paused, [(A, LEFT)], "once per pause");
    assert!(
        p.take_cover_ops()
            .iter()
            .all(|op| !matches!(op, Op::Make { .. }))
    );
}

#[test]
fn a_drag_that_moves_and_pauses_again_resizes_again() {
    let (mut p, rx, t1, _) = paused_shrinking();
    // Its app gave it the size; the drag goes on.
    let w = world(&[(A, LEFT)]);
    let t2 = t1 + ms(100);
    pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t2);
    frame_at(&mut p, &rx, t2, |_| Some(LEFT));
    pass(
        &mut p,
        &w,
        &[target(A, NARROW)],
        Follow::Drag,
        t2 + DRAG_IDLE - ms(2),
    );
    assert_eq!(p.paused.len(), 1);
    let t3 = t2 + DRAG_IDLE;
    pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t3);
    assert_eq!(p.paused.len(), 1, "moved there first");
    // Pictured already (the stand-in of the last pause covers it still).
    pause_moves(&mut p, &rx, t3, LEFT, NARROW, shift(false, false, false));
    assert_eq!(p.paused, [(A, LEFT), (A, NARROW)]);

    // A pause where the window has the size already resizes nothing.
    let (mut p, rx, t1, _) = paused_shrinking();
    let w = world(&[(A, LEFT)]);
    let t2 = t1 + ms(100);
    pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t2);
    frame_at(&mut p, &rx, t2, |_| Some(LEFT));
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t2 + ms(7));
    pass(
        &mut p,
        &w,
        &[target(A, LEFT)],
        Follow::Drag,
        t2 + ms(7) + DRAG_IDLE,
    );
    frame_at(&mut p, &rx, t2 + ms(7) + DRAG_IDLE, |_| Some(LEFT));
    assert_eq!(p.paused, [(A, LEFT)]);

    // At the size but elsewhere (moved for a pause whose resize was left behind): a
    // pause there moves it and sends its frame.
    let (mut p, rx, t1, _) = paused_shrinking();
    let elsewhere = Rect::new(50.0, 0.0, LEFT.size.width, LEFT.size.height);
    let w = world(&[(A, elsewhere)]);
    let t2 = t1 + ms(100);
    pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t2);
    frame_at(&mut p, &rx, t2, |_| Some(elsewhere));
    let t3 = t2 + DRAG_IDLE;
    pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t3);
    pause_moves(
        &mut p,
        &rx,
        t3,
        elsewhere,
        NARROW,
        shift(false, false, false),
    );
    let t4 = t3 + ms(20);
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t4);
    frame_at(&mut p, &rx, t4, |_| Some(elsewhere));
    let t5 = t4 + DRAG_IDLE;
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t5);
    let (ask, _) = make(&mut p);
    pause_moves(&mut p, &rx, t5, elsewhere, LEFT, shift(false, false, false));
    pictured(&mut p, ask, None, t5 + ms(10));
    assert_eq!(p.paused, [(A, LEFT), (A, NARROW), (A, LEFT)]);
}

#[test]
fn a_pause_whose_resize_the_drag_left_behind_resizes_when_back_there() {
    // Paused at LEFT, its picture still being taken, the drag moves on and comes
    // back: that pause's resize was dropped, so the next one at LEFT sends it.
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    let t1 = t0 + DRAG_IDLE;
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t1);
    let (ask, _) = make(&mut p);
    pause_moves(&mut p, &rx, t1, FULL, LEFT, shift(false, false, false));
    assert!(p.stand_ins.is_waiting(A), "for its picture");
    let t2 = t1 + ms(20);
    pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t2);
    assert!(!p.stand_ins.is_waiting(A));
    pictured(&mut p, ask, None, t2 + ms(5));
    assert!(p.paused.is_empty(), "no longer where the drag has it");
    let t3 = t2 + ms(10);
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t3);
    let t4 = t3 + DRAG_IDLE;
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t4);
    pause_moves(&mut p, &rx, t4, FULL, LEFT, shift(false, false, false));
    assert_eq!(p.paused, [(A, LEFT)]);

    // Its move not sent yet either: the same.
    let (mut p, rx) = on_way();
    p.enable_covers();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t1);
    let (ask, _) = make(&mut p);
    pictured(&mut p, ask, None, t1 + ms(5));
    pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t2);
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t3);
    let seen = frame_at(&mut p, &rx, t3, |_| Some(FULL));
    assert_eq!(of(&seen, A).move_to, None, "{seen:?}");
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t4);
    pause_moves(&mut p, &rx, t4, FULL, LEFT, shift(false, false, false));
    assert_eq!(p.paused, [(A, LEFT)]);
}

#[test]
fn a_growing_window_is_resized_at_a_pause_only_once_shown_unstretched() {
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, FULL)], Follow::Drag, t0);
    let plate = plate_asked(&mut p);
    let mut log = frame_at(&mut p, &rx, t0, |_| Some(LEFT));
    // Its plate is slow to come (WindowServer stalls): the drag pauses first.
    let t1 = t0 + DRAG_IDLE;
    pass(&mut p, &w, &[target(A, FULL)], Follow::Drag, t1);
    let (ask, _) = make(&mut p);
    pictured(&mut p, ask, None, t1 + ms(5));
    assert!(p.paused.is_empty(), "stretched, it waits for its plate");
    plated(&mut p, plate);
    let mut t = t1 + ms(7);
    for _ in 0..SEEN_FRAMES {
        log.extend(frame_at(&mut p, &rx, t, |_| Some(LEFT)));
        assert!(p.paused.is_empty(), "its plate not seen yet");
        t += ms(7);
    }
    // Seen: the frame shows it unstretched, and it is resized once that is answered.
    p.frame(t, None, |_| Some(LEFT), &mut ());
    let (batch, updates, _) = update(&rx);
    assert_eq!(of(&updates, A).fit, shift(false, false, false));
    p.resize_unblocked(no_apps(), t);
    assert!(p.paused.is_empty(), "not before that frame is answered");
    log.extend(updates.iter().copied());
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t);
    assert_eq!(p.paused, [(A, FULL)]);
    let a: Vec<_> = log.iter().filter(|u| u.window == A.0).collect();
    assert!(
        a[..a.len() - 1]
            .iter()
            .all(|u| u.fit == shift(false, false, true))
    );
}

#[test]
fn a_stand_in_follows_the_drag_at_its_own_size() {
    let (mut p, rx, t1, ask) = paused_shrinking();
    made(&mut p, ask, t1 + ms(12));
    let w = world(&[(A, LEFT)]);
    let seen = frame_at(&mut p, &rx, t1 + ms(14), |_| Some(LEFT));
    let s = of(&seen, WindowId(STAND_IN));
    assert_eq!(
        (s.show, s.fit, clipped_to(s).0),
        (above(LEFT, A), shift(false, false, false), LEFT)
    );
    // Drawn or not, the check of LEFT no longer counts once the drag moves on.
    p.take_cover_ops();
    let t2 = t1 + ms(20);
    pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t2);
    let seen = frame_at(&mut p, &rx, t2, |_| Some(LEFT));
    let (a, s) = (of(&seen, A), of(&seen, WindowId(STAND_IN)));
    assert_eq!((a.show, clipped_to(a).0), (show_at(NARROW), NARROW));
    assert_eq!(
        (s.show, s.fit, clipped_to(s).0),
        (show_at(NARROW), shift(false, false, false), NARROW)
    );
    assert!(matches!(p.stand_ins.stand(A), Some(Stand::Over(..))));
}

#[test]
fn the_reset_after_a_drag_takes_the_clip_its_stand_in_and_plate_away_together() {
    let (mut p, rx) = still();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, FULL)], Follow::Drag, t0);
    let plate = plate_asked(&mut p);
    plated(&mut p, plate);
    let mut t = t0;
    for _ in 0..=SEEN_FRAMES + 1 {
        frame_at(&mut p, &rx, t, |_| Some(LEFT));
        t += ms(7);
    }
    assert!(!p.episodes[&A].fill);
    let t1 = t0 + DRAG_IDLE;
    pass(&mut p, &w, &[target(A, FULL)], Follow::Drag, t1);
    let (ask, _) = make(&mut p);
    pictured(&mut p, ask, None, t1 + ms(5));
    pause_moves(
        &mut p,
        &rx,
        t1 + ms(7),
        LEFT,
        FULL,
        shift(false, false, false),
    );
    assert_eq!(p.paused, [(A, FULL)]);
    made(&mut p, ask, t1 + ms(10));
    // Its app gave it the size: checked from the first frame it has it.
    let w = world(&[(A, FULL)]);
    let seen = frame_at(&mut p, &rx, t1 + ms(14), |_| Some(FULL));
    assert_eq!(of(&seen, WindowId(STAND_IN)).show, above(FULL, A));
    let checked = super::clip::check(&mut p, FULL);
    // Let go of there: nothing to send (it is at its target already).
    let t2 = t1 + ms(20);
    pass(&mut p, &w, &[target(A, FULL)], Follow::Release, t2);
    answer_any(&mut p, &rx, t2);
    p.cover_reply(Reply::Checked {
        id: A,
        ask: checked,
        paint: Paint::New,
    });
    let seen = frame_at(&mut p, &rx, t2 + ms(7), |_| Some(FULL));
    let mut seen = shows(&seen);
    seen.sort_by_key(|(w, _)| *w);
    assert_eq!(
        seen,
        [
            (A.0, Show::Reset),
            (STAND_IN, Show::Away),
            (PLATE, Show::Away)
        ]
    );
    assert!(p.episodes.is_empty() && !p.animating());
}

#[test]
fn the_end_of_a_drag_moves_the_window_shown_clipped_and_pictures_it_first() {
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, RIGHT)]);
    let t0 = Instant::now();
    // The left side, out: the right one stays.
    let to = Rect::new(308.0, 0.0, 700.0, 400.0);
    pass(&mut p, &w, &[target(A, to)], Follow::Drag, t0);
    plate_asked(&mut p);
    frame_at(&mut p, &rx, t0, |_| Some(RIGHT));
    pass(&mut p, &w, &[target(A, to)], Follow::Release, t0 + ms(7));
    let (batch, updates, verify) = update(&rx);
    assert!(verify);
    let a = of(&updates, A);
    assert_eq!(
        (a.move_to, a.show, a.fit, clipped_to(a).0),
        (origin(to), show_at(to), shift(true, false, true), to)
    );
    let (ask, _) = make(&mut p);
    answer(&mut p, batch, updates, moved(1), t0 + ms(7));
    assert!(p.resizes.is_empty(), "pictured first");
    pictured(&mut p, ask, None, t0 + ms(12));
    assert!(p.resizes.is_empty(), "stretched, it waits for its plate");
    // Which never came: resized stretched past the patience, counted from the
    // release (the plate was asked for as the drag began).
    let patience = crate::place::stand_in::PLATE_PATIENCE;
    frame_at(&mut p, &rx, t0 + patience, |_| Some(RIGHT));
    p.resize_unblocked(no_apps(), t0 + patience);
    assert!(
        p.resizes.is_empty(),
        "the drag took long: waited for from its end"
    );
    let late = t0 + ms(7) + patience;
    frame_at(&mut p, &rx, late, |_| Some(RIGHT));
    p.resize_unblocked(no_apps(), late);
    assert_eq!(p.resizes, [(A, to)]);
}

#[test]
fn an_outlined_drag_shows_only_the_border_until_it_ends() {
    let (p, rx) = on_way();
    let mut p = p.with_outline(true);
    p.enable_covers();
    let mut rings = Rings::default();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    drag_with(&mut p, &w, LEFT, Follow::Drag, &rings, t0);
    assert!(p.episodes.is_empty() && p.held[&A].outline);
    assert!(p.take_cover_ops().is_empty());
    p.frame(t0, None, |_| Some(FULL), &mut rings);
    let (batch, updates, _) = update(&rx);
    assert_eq!(
        shows(&updates),
        [(RING, show_at(border::around(LEFT, FULL.size, 2.0)))],
        "the window as it is"
    );
    answer(&mut p, batch, updates, moved(1), t0);
    // Paused: nothing for its app either.
    let t1 = t0 + DRAG_IDLE;
    drag_with(&mut p, &w, LEFT, Follow::Drag, &rings, t1);
    p.frame(t1, None, |_| Some(FULL), &mut rings);
    assert!(rx.try_recv().is_err());
    assert!(p.paused.is_empty() && p.take_cover_ops().is_empty());
    assert!(!p.held_resized(|_| Some(LEFT)));

    // Let go of: shown clipped at its target, pictured, then resized.
    let t2 = t1 + ms(7);
    drag_with(&mut p, &w, LEFT, Follow::Release, &rings, t2);
    let (batch, updates, verify) = update(&rx);
    assert!(verify);
    let a = of(&updates, A);
    assert_eq!(
        (a.show, a.fit, clipped_to(a).0),
        (show_at(LEFT), shift(false, false, false), LEFT)
    );
    assert_eq!(
        of(&updates, WindowId(RING)).show,
        show_at(border::around(LEFT, FULL.size, 2.0))
    );
    assert!(p.episodes.contains_key(&A) && !p.held[&A].outline);
    let (ask, read_radius) = make(&mut p);
    assert!(!read_radius, "its border gives its radius");
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t2);
    assert!(p.resizes.is_empty());
    pictured(&mut p, ask, None, t2 + ms(10));
    assert_eq!(p.resizes, [(A, LEFT)]);
}

#[test]
fn without_clips_a_drag_is_scaled_and_waits_for_pictures_as_before() {
    for outline in [false, true] {
        let (p, rx) = animated();
        let mut p = p.with_outline(outline);
        p.enable_covers();
        let w = world(&[(A, FULL)]);
        let t0 = Instant::now();
        pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
        assert!(p.episodes.is_empty() && !p.held[&A].outline);
        assert!(
            p.stand_ins.picturing(t0),
            "held where it was until pictured"
        );
        assert!(matches!(
            p.take_cover_ops()[..],
            [Op::Make {
                read_radius: false,
                plate: None,
                ..
            }]
        ));
        assert!(frame_at(&mut p, &rx, t0, |_| Some(FULL)).is_empty());
        // Past the patience, shown scaled.
        let seen = frame_at(
            &mut p,
            &rx,
            t0 + crate::place::stand_in::PICTURE_PATIENCE,
            |_| Some(FULL),
        );
        let a = of(&seen, A);
        assert_eq!(
            (a.show, a.fit, a.clip),
            (show_at(LEFT), Fit::Scale, Clip::Keep)
        );
        // No pause resizes it.
        pass(
            &mut p,
            &w,
            &[target(A, LEFT)],
            Follow::Drag,
            t0 + DRAG_IDLE * 2,
        );
        assert!(p.paused.is_empty());
    }
}

#[test]
fn an_axis_a_drag_does_not_resize_yet_is_anchored_by_the_step_that_first_does() {
    // The top left corner, pulled left first, then up: the bottom right one stays.
    let (mut p, rx) = on_way();
    let from = Rect::new(100.0, 100.0, 400.0, 300.0);
    let w = world(&[(A, from)]);
    let t0 = Instant::now();
    let left = Rect::new(50.0, 100.0, 450.0, 300.0);
    pass(&mut p, &w, &[target(A, left)], Follow::Drag, t0);
    let e = p.episodes[&A];
    assert_eq!(
        (e.anchor, e.decided),
        (
            Anchor {
                right: true,
                bottom: false
            },
            Axes { x: true, y: false }
        )
    );
    frame_at(&mut p, &rx, t0, |_| Some(from));
    let up = Rect::new(50.0, 50.0, 450.0, 350.0);
    pass(&mut p, &w, &[target(A, up)], Follow::Drag, t0 + ms(7));
    assert_eq!(
        p.episodes[&A].anchor,
        Anchor {
            right: true,
            bottom: true
        }
    );
    let seen = frame_at(&mut p, &rx, t0 + ms(7), |_| Some(from));
    assert_eq!(
        of(&seen, A).fit,
        Fit::Shift {
            anchor: Anchor {
                right: true,
                bottom: true
            },
            fill: Axes { x: true, y: true }
        }
    );
    // Decided, it stays: the bottom moving now changes nothing.
    pass(
        &mut p,
        &w,
        &[target(A, Rect::new(50.0, 50.0, 450.0, 380.0))],
        Follow::Drag,
        t0 + ms(14),
    );
    assert!(p.episodes[&A].anchor.bottom);
}

#[test]
fn a_drag_that_moves_a_window_before_resizing_it_is_anchored_by_the_resizing_step() {
    // Moved right first (no episode), then its left side out: the right one stays,
    // which from its frame would look like the left one moving less.
    let (mut p, _rx) = on_way();
    let f = Rect::new(0.0, 0.0, 400.0, 300.0);
    let w = world(&[(A, f)]);
    let t0 = Instant::now();
    pass(
        &mut p,
        &w,
        &[target(A, Rect::new(100.0, 0.0, 400.0, 300.0))],
        Follow::Drag,
        t0,
    );
    assert!(p.episodes.is_empty() && p.held.contains_key(&A));
    let to = Rect::new(70.0, 0.0, 430.0, 300.0);
    assert_eq!(anchor_for(f, to), Anchor::default());
    pass(&mut p, &w, &[target(A, to)], Follow::Drag, t0 + ms(7));
    assert_eq!(
        p.episodes[&A].anchor,
        Anchor {
            right: true,
            bottom: false
        }
    );
}

#[test]
fn a_pause_moves_the_window_where_the_drag_has_it_and_resizes_it_once_that_is_answered() {
    // The left side in: shown against its right side, which stays.
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, RIGHT)], Follow::Drag, t0);
    let before = frame_at(&mut p, &rx, t0, |_| Some(FULL));
    let shown = *of(&before, A);
    assert_eq!(
        (shown.move_to, shown.fit),
        (None, shift(true, false, false))
    );
    let t1 = t0 + DRAG_IDLE;
    pass(&mut p, &w, &[target(A, RIGHT)], Follow::Drag, t1);
    let (ask, _) = make(&mut p);
    pictured(&mut p, ask, None, t1 + ms(3));
    assert!(p.paused.is_empty(), "not before it is moved");
    p.frame(t1 + ms(7), None, |_| Some(FULL), &mut ());
    let (batch, updates, _) = update(&rx);
    let a = *of(&updates, A);
    assert_eq!(
        a,
        WindowUpdate {
            move_to: origin(RIGHT),
            ..shown
        },
        "the same look, from the new origin"
    );
    p.resize_unblocked(no_apps(), t1 + ms(7));
    assert!(p.paused.is_empty(), "not before that frame is answered");
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t1 + ms(8));
    // Not waiting for its stand-in to be seen.
    assert_eq!(p.paused, [(A, RIGHT)], "its origin and size");
    made(&mut p, ask, t1 + ms(10));

    // Shifted against its right side by the size the bridge reads: every frame shows
    // it again until the core finds it resized, which can be late, so that the bridge
    // shifts its new size by that size a frame after its app resized it at most.
    let mut t = t1 + ms(14);
    for _ in 0..3 {
        let seen = frame_at(&mut p, &rx, t, |_| Some(MOVED));
        assert_eq!(of(&seen, A).fit, shift(true, false, false));
        t += ms(7);
    }
    // The frame that finds it resized shows it again, and that is the last.
    let seen = frame_at(&mut p, &rx, t, |_| Some(RIGHT));
    assert_eq!(of(&seen, A).show, show_at(RIGHT));
    for _ in 0..3 {
        t += ms(7);
        let seen = frame_at(&mut p, &rx, t, |_| Some(RIGHT));
        assert!(seen.iter().all(|u| u.window != A.0), "{seen:?}");
    }

    // A move the bridge did not apply resizes nothing: the window is shown at its
    // frame again.
    let (mut p, rx) = on_way();
    p.enable_covers();
    pass(&mut p, &w, &[target(A, RIGHT)], Follow::Drag, t0);
    frame_at(&mut p, &rx, t0, |_| Some(FULL));
    pass(&mut p, &w, &[target(A, RIGHT)], Follow::Drag, t1);
    let (ask, _) = make(&mut p);
    pictured(&mut p, ask, None, t1 + ms(3));
    p.frame(t1 + ms(7), None, |_| Some(FULL), &mut ());
    let (batch, updates, _) = update(&rx);
    let statuses = updates
        .iter()
        .map(|u| {
            if u.window == A.0 {
                MoveStatus::NotApplied
            } else {
                MoveStatus::Moved
            }
        })
        .collect();
    answer(&mut p, batch, updates, statuses, t1 + ms(8));
    assert!(p.paused.is_empty() && !p.held.contains_key(&A));
}

#[test]
fn a_pause_left_behind_by_the_release_or_the_targets_is_never_sent() {
    // Let go of while its pause waits for its picture: the release resizes it once.
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    let t1 = t0 + DRAG_IDLE;
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t1);
    let (ask, _) = make(&mut p);
    pause_moves(&mut p, &rx, t1, FULL, LEFT, shift(false, false, false));
    assert!(p.stand_ins.is_waiting(A));
    let t2 = t1 + ms(10);
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Release, t2);
    answer_any(&mut p, &rx, t2);
    pictured(&mut p, ask, None, t2 + ms(5));
    assert_eq!(p.resizes, [(A, LEFT)]);
    assert!(p.paused.is_empty(), "not twice");
    // Nor once the drag's frames are done with it.
    for n in 1..4 {
        frame_at(&mut p, &rx, t2 + ms(7 * n), |_| Some(FULL));
        p.resize_unblocked(no_apps(), t2 + ms(7 * n));
    }
    assert!(p.paused.is_empty());

    // Its window gone from the targets meanwhile: nothing goes.
    let (mut p, rx) = on_way();
    p.enable_covers();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t1);
    let (ask, _) = make(&mut p);
    pause_moves(&mut p, &rx, t1, FULL, LEFT, shift(false, false, false));
    pass(&mut p, &w, &[], Follow::Drag, t2);
    pictured(&mut p, ask, None, t2 + ms(5));
    assert!(p.paused.is_empty() && p.resizes.is_empty());
}

#[test]
fn after_a_pause_a_window_growing_on_a_new_axis_is_never_stretched() {
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    let narrow = Rect::new(0.0, 0.0, 400.0, 400.0);
    pass(&mut p, &w, &[target(A, narrow)], Follow::Drag, t0);
    let t1 = t0 + DRAG_IDLE;
    pass(&mut p, &w, &[target(A, narrow)], Follow::Drag, t1);
    let (ask, _) = make(&mut p);
    pictured(&mut p, ask, None, t1 + ms(3));
    pause_moves(
        &mut p,
        &rx,
        t1 + ms(7),
        LEFT,
        narrow,
        shift(false, false, false),
    );
    assert_eq!(p.paused, [(A, narrow)]);
    assert!(p.episodes[&A].told);
    // Its app was told a size: growing down now, it is shown unstretched at once,
    // and its plate holds nothing back.
    let tall = Rect::new(0.0, 0.0, 400.0, 500.0);
    let t2 = t1 + ms(20);
    pass(&mut p, &w, &[target(A, tall)], Follow::Drag, t2);
    let ops = p.take_cover_ops();
    assert!(matches!(ops[..], [Op::Plate { id: A, .. }]), "{ops:?}");
    let e = p.episodes[&A];
    assert!(e.grows.y && !e.fill);
    assert!(!p.stand_ins.blocks(A, t2));
    let seen = frame_at(&mut p, &rx, t2, |_| Some(narrow));
    assert_eq!(
        of(&seen, A).fit,
        Fit::Shift {
            anchor: Anchor::default(),
            fill: Axes::NONE
        }
    );
    // Its next pause goes without waiting for that plate.
    let t3 = t2 + DRAG_IDLE;
    pass(&mut p, &w, &[target(A, tall)], Follow::Drag, t3);
    pause_moves(&mut p, &rx, t3, narrow, tall, shift(false, false, false));
    assert_eq!(p.paused, [(A, narrow), (A, tall)]);
}

#[test]
fn a_window_grabbed_on_its_way_is_held_unwaiting_and_fades_its_stand_in_out() {
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, LEFT)], t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    make(&mut p);
    let e = p.episodes[&A];
    assert!(e.animates && e.fades);
    // Grabbed mid-way by a drag: shown where the drag has it, its app to give it
    // that size; its stand-in still fades out.
    let t1 = t0 + ms(100);
    pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t1);
    assert!(p.held.contains_key(&A) && !p.motions.contains_key(&A));
    let e = p.episodes[&A];
    assert!(!e.animates && e.fades);
    let t2 = t1 + DRAG_IDLE;
    pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t2);
    let e = p.episodes[&A];
    assert!(!e.animates && e.fades);
    // Let go of there: shown there until drawn, its stand-in fading out then.
    pass(
        &mut p,
        &w,
        &[target(A, NARROW)],
        Follow::Release,
        t2 + ms(20),
    );
    answer_any(&mut p, &rx, t2 + ms(20));
    let e = p.episodes[&A];
    assert!(!e.animates && e.fades);
    assert!(p.held[&A].released.is_some());
}

#[test]
fn borders_alone_never_show_a_window_on_its_way_nor_the_others_of_a_move_drag() {
    // On its way, then grabbed by a resize drag: clipped where the drag has it.
    let (p, rx) = on_way();
    let mut p = p.with_outline(true);
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, LEFT)], t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t0 + ms(100));
    assert!(!p.held[&A].outline && p.episodes.contains_key(&A));
    let seen = frame_at(&mut p, &rx, t0 + ms(100), |_| Some(FULL));
    assert_eq!(clipped_to(of(&seen, A)).0, NARROW);

    // The others a move drag holds as it carries one.
    let (p, _rx) = on_way();
    let mut p = p.with_outline(true);
    let w = world(&[(A, FULL), (B, RIGHT)]);
    pass(
        &mut p,
        &w,
        &[target(A, LEFT), target(B, by(RIGHT, -200.0))],
        Follow::Move(B),
        t0,
    );
    assert!(!p.held[&A].outline && p.episodes.contains_key(&A));
}
