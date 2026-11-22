//! Without motions, a pass that grows a window is held back until that window's plate
//! is seen (`docs/design/non-stretch-resize.md`, 3.3): nothing changes on screen
//! meanwhile, then the whole pass goes in one update, unstretched.

use super::clip::{clipped_to, frame_at, onto, shift, still};
use super::*;
use crate::cover::Reply;
use crate::place::stand_in::{PLATE_PATIENCE, SEEN_FRAMES};
use meguri_dock::Axes;

const PLATE: u32 = 800;
const B_STAND_IN: u32 = 701;
/// A grows across into what B gives up.
const WIDER: Rect = Rect::new(0.0, 0.0, 700.0, 400.0);
const NARROWER: Rect = Rect::new(708.0, 0.0, 300.0, 400.0);

/// The stand-ins asked for: per window, its ask and whether a plate comes with it.
fn asks(p: &mut Placer) -> Vec<(WindowId, u64, bool)> {
    p.take_cover_ops()
        .into_iter()
        .filter_map(|op| match op {
            Op::Make { id, ask, plate, .. } => Some((id, ask, plate.is_some())),
            _ => None,
        })
        .collect()
}

fn ask_of(asks: &[(WindowId, u64, bool)], id: WindowId) -> u64 {
    asks.iter().find(|a| a.0 == id).unwrap().1
}

/// The stand-in of `id` pictured and made, and its plate if `plate`.
fn ready(p: &mut Placer, id: WindowId, ask: u64, stand_in: u32, plate: Option<u32>) {
    p.cover_reply(Reply::Pictured {
        id,
        ask,
        radius: None,
    });
    p.cover_reply(Reply::Made {
        id,
        ask,
        stand_in,
        checks: true,
    });
    if let Some(plate) = plate {
        p.cover_reply(Reply::Plated {
            id,
            ask,
            plate: Some(plate),
        });
    }
}

fn fill_of(u: &WindowUpdate) -> Axes {
    match u.fit {
        Fit::Shift { fill, .. } => fill,
        Fit::Scale => panic!("scaled: {u:?}"),
    }
}

/// Frames at `t` and on, answered, until A's plate is seen: the time then, and every
/// entry they sent.
fn until_seen(
    p: &mut Placer,
    rx: &mpsc::Receiver<Request>,
    mut t: Instant,
    frame: impl Fn(WindowId) -> Option<Rect> + Copy,
) -> (Instant, Vec<WindowUpdate>) {
    let mut log = Vec::new();
    for _ in 0..=SEEN_FRAMES {
        assert!(!p.due(t));
        log.extend(frame_at(p, rx, t, frame));
        t += ms(7);
    }
    assert_eq!(p.stand_ins.plate_seen(A), Some(true));
    t -= ms(7);
    assert!(p.due(t), "seen: the pass goes at once");
    (t, log)
}

#[test]
fn a_neighbour_shrinking_with_a_growing_window_goes_with_it() {
    let (mut p, rx) = still();
    p.enable_covers();
    let frames = [(A, LEFT), (B, RIGHT)];
    let w = world(&frames);
    let own = |id| frames.iter().find(|f| f.0 == id).map(|f| f.1);
    let targets = [target(A, WIDER), target(B, NARROWER)];
    let t0 = Instant::now();
    place(&mut p, &w, &targets, t0);
    assert!(rx.try_recv().is_err(), "nothing is shown yet");
    // Both are pictured meanwhile; only A, which grows, has a plate.
    let asks = asks(&mut p);
    assert_eq!(asks.len(), 2, "{asks:?}");
    assert!(asks.contains(&(A, ask_of(&asks, A), true)));
    assert!(asks.contains(&(B, ask_of(&asks, B), false)));
    ready(&mut p, A, ask_of(&asks, A), STAND_IN, Some(PLATE));
    ready(&mut p, B, ask_of(&asks, B), B_STAND_IN, None);
    let (t, log) = until_seen(&mut p, &rx, t0 + ms(14), own);
    // Only A's plate showed, under A where it is.
    assert_eq!(
        shows(&log),
        [(
            PLATE,
            Show::Below {
                x: LEFT.origin.x,
                y: LEFT.origin.y,
                width: LEFT.size.width,
                height: LEFT.size.height,
                window: A.0
            }
        )]
    );

    place(&mut p, &w, &targets, t);
    let (batch, updates, _) = update(&rx);
    let (a, b) = (of(&updates, A), of(&updates, B));
    assert_eq!(
        (onto(a.show), a.fit),
        (Some(WIDER), shift(false, false, false))
    );
    assert_eq!(
        (onto(b.show), b.move_to, b.fit),
        (Some(NARROWER), origin(NARROWER), shift(false, false, false))
    );
    assert_eq!(clipped_to(b).0, NARROWER);
    let plate = of(&updates, WindowId(PLATE));
    assert_eq!(onto(plate.show), Some(WIDER), "the plate fills A's target");
    assert!(p.resizes.is_empty());
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t);
    assert_eq!(p.resizes, [(A, WIDER), (B, NARROWER)]);
}

#[test]
fn a_new_target_while_held_back_replaces_the_old_one() {
    let (mut p, rx) = still();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, FULL)], t0);
    let asks = asks(&mut p);
    let further = Rect::new(0.0, 0.0, 900.0, 450.0);
    place(&mut p, &w, &[target(A, further)], t0 + ms(5));
    assert!(rx.try_recv().is_err(), "still held back");
    assert!(
        asks.len() == 1 && p.take_cover_ops().is_empty(),
        "pictured once"
    );
    assert_eq!(p.episodes[&A].grows, Axes { x: true, y: true });
    ready(&mut p, A, ask_of(&asks, A), STAND_IN, Some(PLATE));
    let (t, _) = until_seen(&mut p, &rx, t0 + ms(14), |_| Some(LEFT));
    place(&mut p, &w, &[target(A, further)], t);
    let (_, updates, _) = update(&rx);
    let a = of(&updates, A);
    assert_eq!((onto(a.show), fill_of(a)), (Some(further), Axes::NONE));
    assert_eq!(updates.iter().filter(|u| u.window == A.0).count(), 1);
}

#[test]
fn a_target_withdrawn_while_held_back_takes_its_plate_and_stand_in_away() {
    let (mut p, rx) = still();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, FULL)], t0);
    let asks = asks(&mut p);
    ready(&mut p, A, ask_of(&asks, A), STAND_IN, Some(PLATE));
    let seen = frame_at(&mut p, &rx, t0 + ms(14), |_| Some(LEFT));
    assert_eq!(shows(&seen).len(), 1, "its plate: {seen:?}");
    // Back where it is: nothing to send.
    place(&mut p, &w, &[target(A, LEFT)], t0 + ms(20));
    assert!(rx.try_recv().is_err());
    assert!(p.episodes.is_empty() && !p.stand_ins.has(A));
    assert_eq!(p.stand_ins.plate(A), None);
    // Its stand-in was never on screen; its plate goes with the next frame.
    assert!(matches!(
        p.take_cover_ops()[..],
        [Op::Drop {
            stand_in: STAND_IN,
            order_out: false
        }]
    ));
    let seen = frame_at(&mut p, &rx, t0 + ms(21), |_| Some(LEFT));
    assert_eq!(shows(&seen), [(PLATE, Show::Away)]);
    assert!(!p.animating());
    assert!(!p.due(t0 + PLATE_PATIENCE));
}

#[test]
fn a_press_or_a_drag_while_held_back_lets_the_pass_go() {
    let press = Point { x: 1050.0, y: 10.0 };
    for (follow, press) in [(Follow::No, Some(press)), (Follow::Drag, None)] {
        let (mut p, rx) = still();
        p.enable_covers();
        let w = world(&[(A, LEFT)]);
        let t0 = Instant::now();
        place(&mut p, &w, &[target(A, FULL)], t0);
        assert!(rx.try_recv().is_err());
        p.apply(
            Placing {
                follow,
                ..placing(&w, &[target(A, FULL)], &[10], &(), t0 + ms(5), press)
            },
            &mut Vec::new(),
        );
        let (_, updates, _) = update(&rx);
        let a = of(&updates, A);
        assert_eq!(
            (onto(a.show), a.fit),
            (Some(FULL), shift(false, false, true)),
            "stretched, as its plate is not seen ({follow:?})"
        );
        assert!(p.deferred.is_empty() && p.early.is_empty());
    }
}

#[test]
fn a_pass_that_only_shrinks_or_moves_with_motions_is_not_held_back() {
    let (mut p, rx) = still();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    place(&mut p, &w, &[target(A, RIGHT)], Instant::now());
    update(&rx);
    assert!(p.deferred.is_empty());

    let (mut p, rx) = super::clip::on_way();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    place(&mut p, &w, &[target(A, FULL)], Instant::now());
    update(&rx);
    assert!(p.deferred.is_empty() && p.motions.contains_key(&A));

    // Without stand-ins, no plate can come: stretched at once as before.
    let (mut p, rx) = still();
    place(&mut p, &w, &[target(A, FULL)], Instant::now());
    let (_, updates, _) = update(&rx);
    assert_eq!(fill_of(of(&updates, A)), Axes { x: true, y: false });
}

#[test]
fn the_bridge_going_down_while_held_back_sends_the_pass_again_once_back() {
    let (mut p, rx) = still();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, FULL)], t0);
    p.went_down();
    assert!(p.deferred.is_empty() && p.early.is_empty() && !p.animating());
    p.reply(bridge::Reply::Up, no_apps(), t0, &mut Vec::new());
    p.take_cover_ops();
    // Not the window's attempt: sent again, and held back again.
    place(&mut p, &w, &[target(A, FULL)], t0 + ms(5));
    assert!(rx.try_recv().is_err());
    assert_eq!(p.deferred.len(), 1);
    assert_eq!(asks(&mut p).len(), 1);
}

#[test]
fn a_neighbour_held_by_an_earlier_resize_goes_with_the_pass() {
    let (mut p, rx) = still();
    p.enable_covers();
    let frames = [(A, LEFT), (B, RIGHT)];
    let w = world(&frames);
    let own = |id| frames.iter().find(|f| f.0 == id).map(|f| f.1);
    let t0 = Instant::now();
    // B shrinks alone first: not held back, and held under its stand-in until drawn.
    let first = Rect::new(608.0, 0.0, 400.0, 400.0);
    place(&mut p, &w, &[target(A, LEFT), target(B, first)], t0);
    let (batch, updates, _) = update(&rx);
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    assert!(p.held.contains_key(&B) && p.deferred.is_empty());
    p.take_cover_ops();
    // Then A grows into what B gives up, before B's app drew it.
    let targets = [target(A, WIDER), target(B, NARROWER)];
    place(&mut p, &w, &targets, t0 + ms(20));
    assert!(rx.try_recv().is_err(), "held back for A's plate");
    let asks = asks(&mut p);
    ready(&mut p, A, ask_of(&asks, A), STAND_IN, Some(PLATE));
    let (t, _) = until_seen(&mut p, &rx, t0 + ms(34), own);
    place(&mut p, &w, &targets, t);
    let (_, updates, _) = update(&rx);
    assert_eq!(onto(of(&updates, A).show), Some(WIDER));
    let b = of(&updates, B);
    assert_eq!(
        (onto(b.show), b.move_to),
        (Some(NARROWER), origin(NARROWER))
    );
}

#[test]
fn a_pass_held_back_past_its_settle_time_goes_as_its_first_attempt() {
    let (mut p, rx) = still();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, FULL)], t0);
    assert!(rx.try_recv().is_err());
    // The core stalled with WindowServer (500 ms): the next pass comes past the
    // settle time of the plan that held A back.
    let late = t0 + crate::place::schedule::SETTLE + ms(60);
    place(&mut p, &w, &[target(A, FULL)], late);
    let (batch, updates, _) = update(&rx);
    assert_eq!(onto(of(&updates, A).show), Some(FULL));
    let n = updates.len();
    let out = answer(&mut p, batch, updates, moved(n), late);
    assert!(
        out.iter().any(|o| matches!(
            o,
            Placed::Sent {
                id: A,
                attempt: 1,
                ..
            }
        )),
        "{out:?}"
    );
    // It settles from when it went.
    assert!(place(&mut p, &w, &[target(A, FULL)], late + ms(400)).is_empty());
    assert!(!matches!(
        rx.try_recv(),
        Ok(Request::Update { verify: true, .. })
    ));
}

#[test]
fn animations_turned_on_while_held_back_send_the_pass_on_its_way() {
    let (mut p, rx) = still();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, FULL)], t0);
    assert_eq!(p.early.len(), 1);
    p.take_cover_ops();
    p.set_animation_at(Animation::default(), t0 + ms(5));
    place(&mut p, &w, &[target(A, FULL)], t0 + ms(10));
    update(&rx);
    assert!(p.deferred.is_empty() && p.early.is_empty());
    assert!(p.motions.contains_key(&A));
    let e = p.episodes[&A];
    assert!(e.animates, "begun on its way: {e:?}");
}
