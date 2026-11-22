//! Stand-ins: windows resized under pictures of themselves, and shown again once
//! their apps drew them.

use super::*;
use crate::cover::Reply;
use crate::place::stand_in::{COVER_SETTLE, PAINT_PATIENCE, PICTURE_PATIENCE, Stand};

const NARROWER: Rect = Rect::new(0.0, 0.0, 300.0, 400.0);
const WIDE: Rect = Rect::new(308.0, 0.0, 700.0, 400.0);

/// The stand-ins asked for, in order.
fn asks(p: &mut Placer) -> Vec<(WindowId, u64)> {
    p.take_cover_ops()
        .iter()
        .map(|op| match *op {
            Op::Make { id, ask, .. } => (id, ask),
            ref op => panic!("{op:?}"),
        })
        .collect()
}

/// Makes the stand-ins of `asks`, [`STAND_IN`] onwards in order, and returns the one of
/// each window.
fn made(p: &mut Placer, asks: &[(WindowId, u64)]) -> impl Fn(WindowId) -> u32 + use<> {
    for (i, &(id, ask)) in asks.iter().enumerate() {
        p.cover_reply(Reply::Made {
            id,
            ask,
            stand_in: STAND_IN + i as u32,
            checks: false,
        });
    }
    let asks = asks.to_vec();
    move |id| STAND_IN + asks.iter().position(|(w, _)| *w == id).unwrap() as u32
}

fn dropped(order_out: bool) -> [Op; 1] {
    [Op::Drop {
        stand_in: STAND_IN,
        order_out,
    }]
}

/// A frame of A at its own `frame`, and the check it brings, answered with `paint`.
fn checked(p: &mut Placer, rx: &mpsc::Receiver<Request>, at: Instant, frame: Rect, paint: Paint) {
    p.frame(at, None, |_| Some(frame), &mut ());
    // The first frame to find it there shows it at its own frame under its
    // stand-in, and once that is answered, the next one has it checked.
    if let Ok(request) = rx.try_recv() {
        let Request::Update { batch, updates, .. } = request else {
            panic!("not an update");
        };
        assert_eq!(
            shows(&updates),
            [(A.0, show_at(frame))],
            "not shown before it is checked"
        );
        assert!(p.take_cover_ops().is_empty(), "not checked before");
        let n = updates.len();
        answer(p, batch, updates, moved(n), at);
        p.frame(at, None, |_| Some(frame), &mut ());
        assert!(rx.try_recv().is_err());
    }
    let ops = p.take_cover_ops();
    let [
        Op::Check {
            id: A,
            stand_in: STAND_IN,
            size,
            ask,
        },
    ] = ops[..]
    else {
        panic!("{ops:?}");
    };
    assert_eq!(size, (frame.size.width, frame.size.height));
    p.cover_reply(Reply::Checked { id: A, ask, paint });
}

/// A placer with stand-ins and A, dragged from FULL to LEFT and let go of at the
/// time returned, hidden under its stand-in with its resize handed out.
fn covered(checks: bool) -> (Placer, mpsc::Receiver<Request>, World, Instant) {
    let (mut p, rx) = animated();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    p.cover_reply(Reply::Made {
        id: A,
        ask: 1,
        stand_in: STAND_IN,
        checks,
    });
    tick(&mut p, &rx, t0, |_| Some(FULL));
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Release, t0);
    tick(&mut p, &rx, t0 + COVER_SETTLE, |_| Some(FULL));
    assert_eq!(p.stand_ins.stand(A), Some(Stand::Hidden(STAND_IN)));
    assert!(p.stand_ins.waiting() == 0);
    p.take_cover_ops();
    (p, rx, w, t0)
}

const SHOWN_AGAIN: [(u32, Show); 2] = [(STAND_IN, Show::Away), (A.0, Show::Reset)];

#[test]
fn a_window_resized_after_a_drag_is_hidden_under_its_stand_in_first() {
    let (mut p, rx) = animated();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let at_full = |_| Some(FULL);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    assert!(matches!(
        p.take_cover_ops()[..],
        [Op::Make {
            id: A,
            origin: (0.0, 0.0),
            size: (1008.0, 400.0),
            level: 0,
            ..
        }]
    ));
    // Its picture is of the window as it is: until it is taken, the window stays.
    p.frame(t0, None, at_full, &mut ());
    assert!(rx.try_recv().is_err());

    p.cover_reply(Reply::Made {
        id: A,
        ask: 1,
        stand_in: STAND_IN,
        checks: true,
    });
    let t1 = t0 + ms(7);
    assert_eq!(
        tick(&mut p, &rx, t1, at_full),
        [(A.0, show_at(LEFT)), (STAND_IN, above(LEFT, A))]
    );
    pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t1);
    assert_eq!(
        tick(&mut p, &rx, t1, at_full),
        [(A.0, show_at(NARROW)), (STAND_IN, show_at(NARROW))]
    );

    pass(&mut p, &w, &[target(A, NARROW)], Follow::Release, t1);
    assert!(rx.try_recv().is_err(), "only resized");
    assert!(p.stand_ins.is_waiting(A));
    p.frame(t1 + COVER_SETTLE - ms(1), None, at_full, &mut ());
    assert!(rx.try_recv().is_err(), "the stand-in may not show yet");
    assert!(p.resizes.is_empty());
    let t2 = t1 + COVER_SETTLE;
    p.frame(t2, None, at_full, &mut ());
    let (batch, updates, _) = update(&rx);
    assert_eq!(shows(&updates), [(A.0, show_at(point_in(NARROW)))]);
    assert!(p.resizes.is_empty(), "not before the window is hidden");
    answer(&mut p, batch, updates, moved(1), t2);
    assert_eq!(p.resizes, [(A, NARROW)]);

    checked(&mut p, &rx, t2, NARROW, Paint::New);
    assert_eq!(tick(&mut p, &rx, t2 + ms(7), |_| Some(NARROW)), SHOWN_AGAIN);
    assert_eq!(p.take_cover_ops(), dropped(false));
    assert!(!p.animating());
}

#[test]
fn without_motions_resized_windows_go_there_at_once_and_are_resized_under_stand_ins() {
    let (mut p, rx) = motionless();
    p.enable_covers();
    let w = world(&[(A, LEFT), (B, RIGHT)]);
    let t0 = Instant::now();
    pass(
        &mut p,
        &w,
        &[target(A, NARROWER), target(B, WIDE)],
        Follow::No,
        t0,
    );
    // Both are shown at their targets in the update that moves B: not B at its
    // new origin with its old size until its app resizes it.
    let (batch, updates, _) = update(&rx);
    let a = of(&updates, A);
    assert_eq!((a.move_to, shown(a)), (None, NARROWER));
    let b = of(&updates, B);
    assert_eq!((b.move_to, shown(b)), (origin(WIDE), WIDE));
    let asks = asks(&mut p);
    assert_eq!(asks.len(), 2, "stand-ins, not waited for");
    answer(&mut p, batch, updates, moved(2), t0);
    assert!(p.resizes.is_empty());
    let stand_in = made(&mut p, &asks);
    let frames = |id| w.window(id).map(|x| x.frame);
    let seen = tick(&mut p, &rx, t0 + ms(7), frames);
    assert!(
        seen.contains(&(stand_in(A), above(NARROWER, A))),
        "{seen:?}"
    );
    assert!(seen.contains(&(stand_in(B), above(WIDE, B))), "{seen:?}");
    let mut seen = tick(&mut p, &rx, t0 + ms(7) + COVER_SETTLE, frames);
    seen.sort_by_key(|(w, _)| *w);
    assert_eq!(
        seen,
        [
            (A.0, show_at(point_in(NARROWER))),
            (B.0, show_at(point_in(WIDE)))
        ]
    );
    let mut resizes = p.resizes.clone();
    resizes.sort_by_key(|(id, _)| id.0);
    assert_eq!(resizes, [(A, NARROWER), (B, WIDE)]);
    // There: shown again as the stand-ins go, without a check (their pictures
    // are of the windows as shown at their targets).
    let at = |id| Some(if id == A { NARROWER } else { WIDE });
    let seen = tick(&mut p, &rx, t0 + ms(14) + COVER_SETTLE, at);
    assert!(seen.contains(&(A.0, Show::Reset)) && seen.contains(&(B.0, Show::Reset)));
    assert!(!p.animating());
}

#[test]
fn without_motions_a_resize_shows_the_companion_and_stand_in_in_the_same_update() {
    let (mut p, rx) = motionless();
    p.enable_covers();
    let rings = Rings::default();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    // A sublevel other than 0, which the stand-in is first shown at.
    p.layer([A], |_| Want::Layer(-20), &rings);
    update(&rx);
    let resize = |p: &mut Placer, to, at| {
        p.apply(
            placing(&w, &[target(A, to)], &[10], &rings, at, None),
            &mut Vec::new(),
        );
    };
    resize(&mut p, LEFT, t0);
    let (batch, updates, verify) = update(&rx);
    assert!(verify);
    assert_eq!(
        shows(&updates),
        [
            (A.0, show_at(LEFT)),
            (RING, show_at(border::around(LEFT, FULL.size, 2.0))),
        ]
    );
    answer(&mut p, batch, updates, moved(2), t0);
    let [(A, ask)] = asks(&mut p)[..] else {
        panic!("no stand-in asked for");
    };
    p.cover_reply(Reply::Made {
        id: A,
        ask,
        stand_in: STAND_IN,
        checks: false,
    });
    p.frame(t0 + ms(7), None, |_| Some(FULL), &mut Rings::default());
    let (batch, updates, _) = update(&rx);
    let stand_in = of(&updates, WindowId(STAND_IN));
    assert_eq!(
        (stand_in.show, stand_in.sublevel),
        (above(LEFT, A), Some(-20))
    );
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0 + ms(7));

    resize(&mut p, NARROW, t0 + ms(14));
    let (_, updates, verify) = update(&rx);
    assert!(verify);
    assert_eq!(
        shows(&updates),
        [
            (A.0, show_at(NARROW)),
            (RING, show_at(border::around(NARROW, FULL.size, 2.0))),
            (STAND_IN, show_at(NARROW)),
        ]
    );
}

#[test]
fn windows_resized_on_their_way_are_resized_under_stand_ins_that_go_along() {
    let (mut p, rx) = animated();
    p.enable_covers();
    let animation = Animation::default();
    let w = world(&[(A, LEFT), (B, RIGHT)]);
    let t0 = Instant::now();
    pass(
        &mut p,
        &w,
        &[target(A, NARROWER), target(B, WIDE)],
        Follow::No,
        t0,
    );
    let asks = asks(&mut p);
    assert_eq!(asks.len(), 2);
    let (batch, updates, _) = update(&rx);
    let a = of(&updates, A);
    assert_eq!((a.move_to, shown(a)), (None, LEFT));
    let b = of(&updates, B);
    assert_eq!((b.move_to, shown(b)), (origin(WIDE), RIGHT));
    answer(&mut p, batch, updates, moved(2), t0);
    assert!(p.resizes.is_empty());
    assert_eq!(p.stand_ins.waiting(), 2);
    let stand_in = made(&mut p, &asks);
    let frames = |id| w.window(id).map(|x| x.frame);
    let on_way = |p: &Placer, id, at| p.motions[&id].at(&animation, at);

    let t1 = t0 + ms(7);
    let (a, b) = (on_way(&p, A, t1), on_way(&p, B, t1));
    let seen = tick(&mut p, &rx, t1, frames);
    assert!(seen.contains(&(A.0, show_at(a))), "{seen:?}");
    assert!(seen.contains(&(stand_in(A), above(a, A))), "{seen:?}");
    assert!(seen.contains(&(stand_in(B), above(b, B))), "{seen:?}");
    for t in [t1 + COVER_SETTLE, t1 + COVER_SETTLE + ms(7)] {
        let (a, b) = (on_way(&p, A, t), on_way(&p, B, t));
        let mut seen = tick(&mut p, &rx, t, frames);
        seen.sort_by_key(|(w, _)| *w);
        let mut want = vec![
            (A.0, show_at(point_in(a))),
            (B.0, show_at(point_in(b))),
            (stand_in(A), show_at(a)),
            (stand_in(B), show_at(b)),
        ];
        want.sort_by_key(|(w, _)| *w);
        assert_eq!(seen, want);
    }
    let mut resizes = p.resizes.clone();
    resizes.sort_by_key(|(id, _)| id.0);
    assert_eq!(resizes, [(A, NARROWER), (B, WIDE)]);

    // There: held under its stand-in as after a drag, and shown again as that
    // goes once its app resized it (its picture is of another size: no check).
    let end = t0 + animation.duration;
    p.frame(end, None, frames, &mut ());
    assert!(rx.try_recv().is_err(), "nothing changes on screen");
    assert!(p.motions.is_empty() && p.held.len() == 2);
    let old_b = Rect::new(308.0, 0.0, 500.0, 400.0);
    let a_drawn = |id| Some(if id == A { NARROWER } else { old_b });
    let seen = tick(&mut p, &rx, end + ms(7), a_drawn);
    assert_eq!(seen.len(), 4, "{seen:?}");
    assert!(seen.contains(&(A.0, Show::Reset)), "{seen:?}");
    assert!(seen.contains(&(stand_in(A), Show::Away)), "{seen:?}");
    assert!(seen.contains(&(B.0, show_at(point_in(WIDE)))), "{seen:?}");
    assert!(seen.contains(&(stand_in(B), show_at(WIDE))), "{seen:?}");
    let both = |id| Some(if id == A { NARROWER } else { WIDE });
    let seen = tick(&mut p, &rx, end + ms(14), both);
    assert!(seen.contains(&(B.0, Show::Reset)), "{seen:?}");
    assert!(seen.contains(&(stand_in(B), Show::Away)), "{seen:?}");
    assert!(!p.stand_ins.any());
}

#[test]
fn a_window_sent_on_under_its_stand_in_goes_on_from_its_target_with_it() {
    let (mut p, rx) = animated();
    p.enable_covers();
    let animation = Animation::default();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, WIDE)], Follow::No, t0);
    let [(A, ask)] = asks(&mut p)[..] else {
        panic!("no stand-in asked for");
    };
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    p.cover_reply(Reply::Made {
        id: A,
        ask,
        stand_in: STAND_IN,
        checks: false,
    });
    let old = |_| Some(Rect::new(308.0, 0.0, 500.0, 400.0));
    tick(&mut p, &rx, t0 + ms(7), old);
    tick(&mut p, &rx, t0 + ms(7) + COVER_SETTLE, old);
    assert_eq!(p.stand_ins.stand(A), Some(Stand::Hidden(STAND_IN)));
    let end = t0 + animation.duration;
    p.frame(end, None, old, &mut ());
    assert!(rx.try_recv().is_err());
    assert_eq!(
        tick(&mut p, &rx, end + ms(7), old),
        [(A.0, show_at(point_in(WIDE))), (STAND_IN, show_at(WIDE))]
    );

    let t1 = end + ms(14);
    let further = Rect::new(100.0, 0.0, 600.0, 400.0);
    pass(&mut p, &w, &[target(A, further)], Follow::No, t1);
    assert!(p.motions.contains_key(&A) && !p.held.contains_key(&A));
    assert!(p.take_cover_ops().is_empty(), "the same stand-in");
    let (batch, updates, _) = update(&rx);
    assert_eq!(
        updates,
        [WindowUpdate {
            fit: Fit::Scale,
            clip: Clip::Keep,
            window: A.0,
            move_to: origin(further),
            show: show_at(point_in(WIDE)),
            sublevel: None,
        }]
    );
    answer(&mut p, batch, updates, moved(1), t1);
    assert_eq!(p.resizes.last(), Some(&(A, further)));
    let t2 = t1 + ms(7);
    let r = p.motions[&A].at(&animation, t2);
    assert_eq!(
        tick(&mut p, &rx, t2, old),
        [(A.0, show_at(point_in(r))), (STAND_IN, show_at(r))]
    );
}

#[test]
fn a_resize_does_not_wait_for_a_stand_in_slow_to_be_made() {
    let (mut p, rx) = animated();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, WIDE)], Follow::No, t0);
    let [(A, ask)] = asks(&mut p)[..] else {
        panic!("no stand-in asked for");
    };
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    let frames = |id| w.window(id).map(|x| x.frame);
    tick(&mut p, &rx, t0 + PICTURE_PATIENCE - ms(1), frames);
    assert!(p.resizes.is_empty() && p.stand_ins.is_waiting(A));
    tick(&mut p, &rx, t0 + PICTURE_PATIENCE, frames);
    assert_eq!(p.resizes, [(A, WIDE)]);
    assert!(p.stand_ins.waiting() == 0 && !p.stand_ins.any());
    p.cover_reply(Reply::Made {
        id: A,
        ask,
        stand_in: STAND_IN,
        checks: false,
    });
    assert_eq!(p.take_cover_ops(), dropped(false));
    assert!(p.motions.contains_key(&A));
}

#[test]
fn a_stand_in_goes_to_the_layer_and_the_front_its_window_goes_to() {
    let (mut p, rx) = animated();
    p.enable_covers();
    let animation = Animation::default();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, WIDE)], Follow::No, t0);
    let [(A, ask)] = asks(&mut p)[..] else {
        panic!("no stand-in asked for");
    };
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    p.cover_reply(Reply::Made {
        id: A,
        ask,
        stand_in: STAND_IN,
        checks: false,
    });
    let frames = |id| w.window(id).map(|x| x.frame);
    tick(&mut p, &rx, t0 + ms(7), frames);
    let stand_in = |updates: &[WindowUpdate]| {
        let u = of(updates, WindowId(STAND_IN));
        (u.show, u.sublevel)
    };

    // Floated on its way: the next frame brings its stand-in right above it at
    // its new sublevel, which would otherwise order it among the tiles.
    p.layer([A], |_| Want::Layer(3), &());
    update(&rx);
    let t1 = t0 + ms(14);
    let r = p.motions[&A].at(&animation, t1);
    p.frame(t1, None, frames, &mut ());
    let (batch, updates, _) = update(&rx);
    assert_eq!(stand_in(&updates), (above(r, A), Some(3)));
    answer(&mut p, batch, updates, moved(2), t1);
    let t2 = t1 + ms(7);
    let r = p.motions[&A].at(&animation, t2);
    p.frame(t2, None, frames, &mut ());
    let (batch, updates, _) = update(&rx);
    assert_eq!(stand_in(&updates), (show_at(r), None));
    answer(&mut p, batch, updates, moved(2), t2);

    p.raise(A, None);
    assert_eq!(
        shows(&update(&rx).1),
        [(A.0, Show::Raise), (STAND_IN, Show::Over { window: A.0 })]
    );
}

#[test]
fn a_window_whose_stand_in_takes_long_is_shown_at_its_target_without_it() {
    let (mut p, rx) = animated();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    p.frame(t0 + PICTURE_PATIENCE - ms(1), None, |_| Some(FULL), &mut ());
    assert!(rx.try_recv().is_err());
    assert_eq!(
        tick(&mut p, &rx, t0 + PICTURE_PATIENCE, |_| Some(FULL)),
        [(A.0, show_at(LEFT))]
    );
    p.cover_reply(Reply::Made {
        id: A,
        ask: 1,
        stand_in: STAND_IN,
        checks: true,
    });
    assert_eq!(
        tick(&mut p, &rx, t0 + PICTURE_PATIENCE + ms(7), |_| Some(FULL)),
        [(STAND_IN, above(LEFT, A))]
    );
}

#[test]
fn the_windows_a_drag_holds_go_to_their_targets_together_once_pictured() {
    let (mut p, rx) = animated();
    p.enable_covers();
    let w = world(&[(A, LEFT), (B, RIGHT)]);
    let frames = |id| w.window(id).map(|x| x.frame);
    let t0 = Instant::now();
    let targets = [target(A, NARROWER), target(B, WIDE)];
    pass(&mut p, &w, &targets, Follow::Drag, t0);
    assert_eq!(p.take_cover_ops().len(), 2);
    // B shown at its target over A, or A at its own next to B, would show
    // neither layout: both wait for the other's picture.
    p.cover_reply(Reply::Made {
        id: A,
        ask: 1,
        stand_in: STAND_IN,
        checks: true,
    });
    p.frame(t0 + ms(7), None, frames, &mut ());
    assert!(rx.try_recv().is_err(), "A waits for B's picture");
    p.cover_reply(Reply::Made {
        id: B,
        ask: 2,
        stand_in: STAND_IN + 1,
        checks: true,
    });
    let mut seen = tick(&mut p, &rx, t0 + ms(14), frames);
    seen.sort_by_key(|(w, _)| *w);
    assert_eq!(
        seen,
        [
            (A.0, show_at(NARROWER)),
            (B.0, show_at(WIDE)),
            (STAND_IN, above(NARROWER, A)),
            (STAND_IN + 1, above(WIDE, B)),
        ]
    );
}

#[test]
fn a_window_let_go_of_before_the_pictures_stays_where_it_is_shown() {
    let (mut p, rx) = animated();
    p.enable_covers();
    let w = world(&[(A, LEFT), (B, RIGHT)]);
    let t0 = Instant::now();
    let targets = [target(A, NARROWER), target(B, WIDE)];
    pass(&mut p, &w, &targets, Follow::Drag, t0);
    p.take_cover_ops();
    pass(&mut p, &w, &targets, Follow::Release, t0 + ms(7));
    let (_, updates, _) = update(&rx);
    let b = of(&updates, B);
    assert_eq!((b.move_to, shown(b)), (origin(WIDE), RIGHT));
    assert!(updates.iter().all(|u| u.window != A.0), "A only resizes");
}

#[test]
fn a_window_on_its_way_holds_no_window_back_for_its_picture() {
    let (mut p, rx) = animated();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::No, t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    assert!(p.motions.contains_key(&A));
    // Its picture shows it as its motion does, and is not kept: the drag shows
    // it at its target at once.
    let t1 = t0 + ms(100);
    pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t1);
    assert!(p.stand_ins.waits_for_picture(A) == Some(false));
    assert_eq!(
        tick(&mut p, &rx, t1, |_| Some(LEFT)),
        [(A.0, show_at(NARROW))]
    );
}

#[test]
fn a_window_without_a_stand_in_is_resized_and_stays_shown() {
    let (mut p, rx) = animated();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    p.take_cover_ops();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Release, t0);
    assert!(p.stand_ins.is_waiting(A));
    assert!(p.resizes.is_empty());
    p.cover_reply(Reply::Failed { id: A, ask: 1 });
    p.resize_unblocked(&HashMap::new(), t0);
    assert!(p.stand_ins.waiting() == 0 && !p.stand_ins.has_unblocked());
    assert_eq!(p.resizes, [(A, LEFT)]);
    assert_eq!(
        tick(&mut p, &rx, t0, |_| Some(FULL)),
        [(A.0, show_at(LEFT))]
    );
    p.cover_reply(Reply::Made {
        id: A,
        ask: 1,
        stand_in: STAND_IN,
        checks: true,
    });
    assert_eq!(p.take_cover_ops(), dropped(false));
}

#[test]
fn a_stand_in_the_bridge_refuses_is_ordered_out_from_here() {
    let (mut p, rx) = animated();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    p.take_cover_ops();
    p.cover_reply(Reply::Made {
        id: A,
        ask: 1,
        stand_in: STAND_IN,
        checks: true,
    });
    p.frame(t0, None, |_| Some(FULL), &mut ());
    let (batch, updates, _) = update(&rx);
    assert_eq!(
        shows(&updates),
        [(A.0, show_at(LEFT)), (STAND_IN, above(LEFT, A))]
    );
    let refused = vec![MoveStatus::Moved, MoveStatus::Refused];
    answer(&mut p, batch, updates, refused, t0);
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Release, t0);
    assert!(p.stand_ins.waiting() == 0);
    p.frame(t0, None, |_| Some(FULL), &mut ());
    let (batch, updates, _) = update(&rx);
    assert_eq!(shows(&updates), [(STAND_IN, Show::Away)]);
    answer(&mut p, batch, updates, vec![MoveStatus::Refused], t0);
    assert_eq!(p.take_cover_ops(), dropped(true));
}

#[test]
fn an_answer_to_an_older_ask_is_not_the_stand_in() {
    let (mut p, rx) = animated();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    pass(&mut p, &w, &[target(A, FULL)], Follow::Drag, t0);
    pass(&mut p, &w, &[target(A, FULL)], Follow::Release, t0);
    assert_eq!(tick(&mut p, &rx, t0, |_| Some(FULL)), [(A.0, Show::Reset)]);
    assert!(!p.stand_ins.any());
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    assert!(matches!(
        p.take_cover_ops()[..],
        [Op::Make { id: A, .. }, Op::Make { id: A, ask: 2, .. }] | [Op::Make { id: A, ask: 2, .. }]
    ));
    p.cover_reply(Reply::Failed { id: A, ask: 1 });
    p.cover_reply(Reply::Made {
        id: A,
        ask: 1,
        stand_in: STAND_IN,
        checks: true,
    });
    assert_eq!(p.take_cover_ops(), dropped(false));
    p.cover_reply(Reply::Made {
        id: A,
        ask: 2,
        stand_in: STAND_IN + 1,
        checks: true,
    });
    assert_eq!(p.stand_ins.stand(A), Some(Stand::Made(STAND_IN + 1)));
}

#[test]
fn a_hidden_window_its_app_does_not_resize_is_shown_again_after_a_while() {
    let (mut p, rx, _, t0) = covered(true);
    p.frame(t0 + HOLD - ms(1), None, |_| Some(FULL), &mut ());
    assert!(rx.try_recv().is_err());
    p.frame(t0 + HOLD, None, |_| Some(FULL), &mut ());
    assert_eq!(p.stats.paints.unpainted, 1, "not found drawn");
    let (batch, updates, _) = update(&rx);
    assert_eq!(shows(&updates), SHOWN_AGAIN);
    answer(&mut p, batch, updates, moved(2), t0 + HOLD);
    assert!(!p.animating());
}

#[test]
fn a_window_a_check_cannot_tell_of_is_checked_again() {
    let (mut p, rx, _, t0) = covered(true);
    let t1 = t0 + COVER_SETTLE + ms(7);
    checked(&mut p, &rx, t1, LEFT, Paint::Blank);
    // Found empty, and then as before: drawn since, whatever check came between.
    checked(&mut p, &rx, t1 + ms(7), LEFT, Paint::Unsure);
    p.frame(t1 + ms(14), None, |_| Some(LEFT), &mut ());
    assert!(rx.try_recv().is_err(), "not shown yet");
    let ops = p.take_cover_ops();
    let [Op::Check { ask, .. }] = ops[..] else {
        panic!("{ops:?}");
    };
    p.cover_reply(Reply::Checked {
        id: A,
        ask,
        paint: Paint::Old,
    });
    let paints = p.stats.paints;
    assert_eq!((paints.blank, paints.unsure, paints.old), (1, 1, 1));
    assert_eq!(tick(&mut p, &rx, t1 + ms(21), |_| Some(LEFT)), SHOWN_AGAIN);
}

#[test]
fn a_window_its_app_has_yet_to_draw_stays_under_its_stand_in() {
    let (mut p, rx, _, t0) = covered(true);
    let t1 = t0 + COVER_SETTLE + ms(7);
    checked(&mut p, &rx, t1, LEFT, Paint::Old);
    p.frame(t1 + ms(7), None, |_| Some(LEFT), &mut ());
    assert!(rx.try_recv().is_err());
    let ops = p.take_cover_ops();
    let [Op::Check { ask, .. }] = ops[..] else {
        panic!("{ops:?}");
    };
    p.frame(t1 + ms(14), None, |_| Some(LEFT), &mut ());
    assert!(p.take_cover_ops().is_empty(), "one on its way");
    p.cover_reply(Reply::Checked {
        id: A,
        ask: ask - 1,
        paint: Paint::New,
    });
    p.frame(t1 + ms(21), None, |_| Some(LEFT), &mut ());
    assert!(rx.try_recv().is_err());
    p.cover_reply(Reply::Checked {
        id: A,
        ask,
        paint: Paint::New,
    });
    p.frame(t1 + ms(28), None, |_| Some(LEFT), &mut ());
    let (_, updates, _) = update(&rx);
    assert_eq!(shows(&updates), SHOWN_AGAIN);
    let paints = p.stats.paints;
    assert_eq!((paints.new, paints.old, paints.unpainted), (1, 1, 0));
    assert_eq!(paints.waited, ms(28));
}

#[test]
fn a_window_its_app_does_not_draw_anew_is_shown_after_a_while() {
    let (mut p, rx, _, t0) = covered(true);
    let t1 = t0 + COVER_SETTLE + ms(7);
    checked(&mut p, &rx, t1, LEFT, Paint::Old);
    checked(&mut p, &rx, t1 + PAINT_PATIENCE - ms(1), LEFT, Paint::Old);
    p.frame(t1 + PAINT_PATIENCE, None, |_| Some(LEFT), &mut ());
    let (_, updates, _) = update(&rx);
    assert_eq!(shows(&updates), SHOWN_AGAIN);
    assert_eq!(p.stats.paints.unpainted, 1);
    assert_eq!(p.stats.paints.waited, PAINT_PATIENCE);
}

#[test]
fn a_window_that_leaves_its_target_is_checked_anew_when_back() {
    let (mut p, rx, _, t0) = covered(true);
    let t1 = t0 + COVER_SETTLE + ms(7);
    assert_eq!(
        tick(&mut p, &rx, t1, |_| Some(LEFT)),
        [(A.0, show_at(LEFT))]
    );
    p.frame(t1, None, |_| Some(LEFT), &mut ());
    let ops = p.take_cover_ops();
    let [Op::Check { ask, .. }] = ops[..] else {
        panic!("{ops:?}");
    };
    // Its app moved it on: what the check finds no longer counts, and the wait
    // starts over once it is back.
    assert_eq!(
        tick(&mut p, &rx, t1 + ms(7), |_| Some(NARROW)),
        [(A.0, show_at(point_in(LEFT)))]
    );
    p.cover_reply(Reply::Checked {
        id: A,
        ask,
        paint: Paint::New,
    });
    checked(&mut p, &rx, t1 + ms(14), LEFT, Paint::Old);
    let patience = t1 + ms(14) + PAINT_PATIENCE - ms(1);
    p.frame(patience, None, |_| Some(LEFT), &mut ());
    assert!(rx.try_recv().is_err(), "the wait started over");
}

#[test]
fn a_window_without_a_picture_to_check_it_by_is_shown_once_there() {
    let (mut p, rx, _, t0) = covered(false);
    let at = t0 + COVER_SETTLE + ms(7);
    assert_eq!(tick(&mut p, &rx, at, |_| Some(LEFT)), SHOWN_AGAIN);
    assert_eq!(p.take_cover_ops(), dropped(false), "no check");
}

#[test]
fn a_drag_holds_again_only_the_windows_it_moves() {
    // A let go of by the last drag, and hidden: a drag that leaves it where it is
    // does not keep it from its reset.
    let (mut p, rx, w, t0) = covered(true);
    let t1 = t0 + COVER_SETTLE + ms(7);
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t1);
    assert!(p.held[&A].released.is_some());
    checked(&mut p, &rx, t1, LEFT, Paint::New);
    assert_eq!(tick(&mut p, &rx, t1 + ms(7), |_| Some(LEFT)), SHOWN_AGAIN);

    // A drag that moves it holds it again, its stand-in goes along, and its resize
    // for the old target no longer goes.
    let (mut p, rx) = animated();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    p.take_cover_ops();
    p.cover_reply(Reply::Made {
        id: A,
        ask: 1,
        stand_in: STAND_IN,
        checks: true,
    });
    tick(&mut p, &rx, t0, |_| Some(FULL));
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Release, t0);
    assert!(p.stand_ins.is_waiting(A));
    pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t0 + ms(7));
    assert!(p.stand_ins.waiting() == 0 && p.held[&A].released.is_none());
    assert_eq!(
        tick(&mut p, &rx, t0 + COVER_SETTLE, |_| Some(FULL)),
        [(A.0, show_at(NARROW)), (STAND_IN, show_at(NARROW))]
    );
    assert!(p.take_cover_ops().is_empty(), "the same stand-in");
    assert!(
        p.resizes.is_empty(),
        "nothing goes to the app during a drag"
    );
}

#[test]
fn a_drag_leaves_windows_it_does_not_move_to_their_placement() {
    let (mut p, rx) = animated();
    p.enable_covers();
    // B was sent RIGHT and is not there yet (its app is slow, or keeps another
    // size).
    let wide = Rect::new(RIGHT.origin.x, 0.0, 600.0, 400.0);
    let w = world(&[(A, FULL), (B, wide)]);
    let t0 = Instant::now();
    pass(
        &mut p,
        &w,
        &[target(A, FULL), target(B, RIGHT)],
        Follow::No,
        t0,
    );
    while rx.try_recv().is_ok() {}
    assert!(p.motions.contains_key(&B));
    assert!(
        matches!(p.take_cover_ops()[..], [Op::Make { id: B, .. }]),
        "B is resized under a stand-in on its way"
    );
    pass(
        &mut p,
        &w,
        &[target(A, LEFT), target(B, RIGHT)],
        Follow::Drag,
        t0,
    );
    assert!(p.held.contains_key(&A) && !p.held.contains_key(&B));
    assert!(p.motions.contains_key(&B), "B goes on");
    assert!(matches!(p.take_cover_ops()[..], [Op::Make { id: A, .. }]));
}

#[test]
fn the_bridge_going_down_takes_the_stand_ins_away_from_here() {
    let (mut p, rx, _, t0) = covered(true);
    drop(rx);
    p.frame(t0 + HOLD, None, |_| Some(LEFT), &mut ());
    assert_eq!(p.take_cover_ops(), dropped(true));
    assert!(!p.animating());
}

#[test]
fn stand_ins_the_bridge_shows_go_with_it_when_their_thread_is_gone() {
    let (mut p, rx, _, t0) = covered(true);
    p.disable_covers();
    assert!(p.take_cover_ops().is_empty());
    assert_eq!(
        tick(&mut p, &rx, t0 + COVER_SETTLE + ms(7), |_| Some(FULL)),
        [(A.0, show_at(LEFT)), (STAND_IN, Show::Away)]
    );
}

#[test]
fn a_new_drag_keeps_a_hidden_window_hidden_and_its_stand_in_goes_along() {
    let (mut p, rx, w, t0) = covered(true);
    let t1 = t0 + COVER_SETTLE + ms(7);
    pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t1);
    assert_eq!(
        tick(&mut p, &rx, t1, |_| Some(LEFT)),
        [
            (A.0, show_at(point_in(NARROW))),
            (STAND_IN, show_at(NARROW))
        ]
    );
    assert!(p.take_cover_ops().is_empty(), "the same stand-in");
}
