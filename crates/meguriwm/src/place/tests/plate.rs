//! Background plates under clipped windows that grow (`docs/design/non-stretch-resize.md`):
//! stretched only on the axes they grow on, and only until their plates are seen; their
//! apps are resized once the windows are shown unstretched.

use super::clip::{clipped_to, frame_at, made, make, on_way, onto, pictured, shift, still};
use super::*;
use crate::cover::{Edges, Reply};
use crate::place::clip::Episode;
use crate::place::stand_in::{PLATE_PATIENCE, PlateStand, SEEN_FRAMES, Stand};
use meguri_dock::{Anchor, Axes, MAX_CLIPPED};

const PLATE: u32 = 800;
/// Taller than wide: going to [`WIDE`], it grows across and shrinks down.
const TALL: Rect = Rect::new(0.0, 0.0, 500.0, 600.0);
const WIDE: Rect = Rect::new(0.0, 0.0, 800.0, 300.0);

fn plated(p: &mut Placer, ask: u64, at: Instant) {
    p.cover_reply(Reply::Plated {
        id: A,
        ask,
        plate: Some(PLATE),
    });
    p.resize_unblocked(no_apps(), at);
}

/// A frame (answered as shown, if it sent one), and the resizes it let go.
fn frame_and_resize(
    p: &mut Placer,
    rx: &mpsc::Receiver<Request>,
    at: Instant,
    frame: impl Fn(WindowId) -> Option<Rect>,
) -> Vec<WindowUpdate> {
    let seen = frame_at(p, rx, at, frame);
    p.resize_unblocked(no_apps(), at);
    seen
}

fn fill_of(u: &WindowUpdate) -> Axes {
    match u.fit {
        Fit::Shift { fill, .. } => fill,
        Fit::Scale => panic!("scaled: {u:?}"),
    }
}

/// The plate asked for along with A's stand-in.
fn make_with_plate(p: &mut Placer) -> (u64, Edges) {
    let ops = p.take_cover_ops();
    let [
        Op::Make {
            id: A,
            ask,
            plate: Some(edges),
            ..
        },
    ] = ops[..]
    else {
        panic!("{ops:?}");
    };
    (ask, edges)
}

#[test]
fn only_the_axes_a_window_grows_on_are_stretched() {
    let e = Episode::new(TALL, TALL.size, WIDE, 9.0, 1.0, true);
    assert_eq!(e.grows, Axes { x: true, y: false });
    assert_eq!(e.shrinks(), Axes { x: false, y: true });
    assert_eq!(
        e.edges(),
        Edges {
            right: true,
            ..Edges::default()
        }
    );
    // Its right side stays: the plate is coloured along the left edge, which moves out.
    let e = Episode::new(
        RIGHT,
        RIGHT.size,
        Rect::new(308.0, 0.0, 700.0, 300.0),
        9.0,
        1.0,
        true,
    );
    assert_eq!(
        (e.anchor, e.edges()),
        (
            Anchor {
                right: true,
                bottom: false
            },
            Edges {
                left: true,
                ..Edges::default()
            }
        )
    );

    for (mut p, rx) in [still(), on_way()] {
        p.enable_covers();
        let w = world(&[(A, TALL)]);
        let t0 = Instant::now();
        place(&mut p, &w, &[target(A, WIDE)], t0);
        let (ask, edges) = make_with_plate(&mut p);
        if !p.moves() {
            // Held back for its plate; none can come, so it goes stretched.
            assert!(rx.try_recv().is_err());
            p.cover_reply(Reply::Plated {
                id: A,
                ask,
                plate: None,
            });
            place(&mut p, &w, &[target(A, WIDE)], t0);
        }
        let (_, updates, _) = update(&rx);
        let a = of(&updates, A);
        assert_eq!(
            a.fit,
            Fit::Shift {
                anchor: Anchor::default(),
                fill: Axes { x: true, y: false }
            },
            "never stretched down, where it shrinks"
        );
        assert_eq!(
            edges,
            Edges {
                right: true,
                ..Edges::default()
            }
        );
    }
}

#[test]
fn a_shrinking_window_has_no_plate() {
    let (mut p, rx) = still();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    place(&mut p, &w, &[target(A, RIGHT)], Instant::now());
    update(&rx);
    let ops = p.take_cover_ops();
    assert!(matches!(ops[..], [Op::Make { plate: None, .. }]), "{ops:?}");
    assert_eq!(p.stand_ins.plate(A), None);
}

/// A growing from LEFT to FULL without motions: nothing is shown until its plate,
/// shown under it at its own frame, is seen; then one update shows it at its target
/// unstretched over its plate, and its app is resized once that is answered. Comes
/// back with the time and every entry sent.
fn growing_still() -> (Placer, mpsc::Receiver<Request>, Instant, Vec<WindowUpdate>) {
    let (mut p, rx) = still();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, FULL)], t0);
    assert!(rx.try_recv().is_err(), "held back for its plate");
    assert!(p.animating(), "frames tick meanwhile");
    let (ask, _) = make_with_plate(&mut p);
    assert!(frame_at(&mut p, &rx, t0 + ms(7), |_| Some(LEFT)).is_empty());
    pictured(&mut p, ask, None, t0 + ms(10));
    made(&mut p, ask, t0 + ms(13));
    plated(&mut p, ask, t0 + ms(13));
    assert!(!p.due(t0 + ms(13)));

    // The plate alone comes, right below the window at its own frame, unseen.
    let t1 = t0 + ms(14);
    let seen = frame_and_resize(&mut p, &rx, t1, |_| Some(LEFT));
    let mut log = seen.clone();
    let [plate] = seen[..] else {
        panic!("{seen:?}");
    };
    assert_eq!(
        plate.show,
        Show::Below {
            x: 0.0,
            y: 0.0,
            width: LEFT.size.width,
            height: LEFT.size.height,
            window: A.0
        }
    );
    assert_eq!((plate.window, plate.fit), (PLATE, Fit::Scale));
    assert_eq!(clipped_to(&plate).0, LEFT);
    assert_eq!(p.stand_ins.plate(A), Some(PlateStand::Over(PLATE)));
    let mut t = t1;
    for _ in 1..SEEN_FRAMES {
        t += ms(7);
        assert!(frame_and_resize(&mut p, &rx, t, |_| Some(LEFT)).is_empty());
        assert!(!p.due(t), "its plate not seen yet");
    }
    t += ms(7);
    assert!(frame_and_resize(&mut p, &rx, t, |_| Some(LEFT)).is_empty());
    assert!(p.due(t), "seen: the pass goes at once");

    // One update: the window at its target unstretched, its plate there under it.
    place(&mut p, &w, &[target(A, FULL)], t);
    let (batch, updates, _) = update(&rx);
    log.extend(&updates);
    assert_eq!(
        shows(&updates),
        [(A.0, show_at(FULL)), (PLATE, show_at(FULL))]
    );
    assert_eq!(of(&updates, A).fit, shift(false, false, false));
    assert_eq!(clipped_to(of(&updates, WindowId(PLATE))).0, FULL);
    assert!(p.resizes.is_empty(), "not before that update is answered");
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t);
    assert_eq!(p.resizes, [(A, FULL)]);
    // Its stand-in comes with the next frame, over it.
    t += ms(7);
    let seen = frame_at(&mut p, &rx, t, |_| Some(LEFT));
    log.extend(&seen);
    assert_eq!(shows(&seen), [(STAND_IN, above(FULL, A))]);
    (p, rx, t, log)
}

#[test]
fn without_motions_a_growing_window_is_resized_once_its_plate_is_seen() {
    growing_still();
}

#[test]
fn once_its_plate_is_seen_a_window_is_never_stretched_again() {
    let (mut p, rx, t, mut log) = growing_still();
    // Its app resized it, and drew it: its stand-in and plate go in the frame that
    // shows it again.
    let t1 = t + ms(7);
    log.extend(frame_at(&mut p, &rx, t1, |_| Some(FULL)));
    let ops = p.take_cover_ops();
    let [Op::Check { ask, .. }] = ops[..] else {
        panic!("{ops:?}");
    };
    p.cover_reply(Reply::Checked {
        id: A,
        ask,
        paint: Paint::New,
    });
    let seen = frame_at(&mut p, &rx, t1 + ms(7), |_| Some(FULL));
    assert_eq!(
        shows(&seen),
        [
            (STAND_IN, Show::Away),
            (PLATE, Show::Away),
            (A.0, Show::Reset)
        ]
    );
    assert!(!p.animating() && p.episodes.is_empty());
    assert_eq!(p.stand_ins.plate(A), None);
    // Never stretched: the window was first shown once its plate was seen.
    let entries: Vec<_> = log.iter().filter(|u| u.window == A.0).collect();
    assert!(!entries.is_empty());
    assert!(entries.iter().all(|u| fill_of(u) == Axes::NONE), "{log:?}");
}

#[test]
fn on_its_way_a_growing_window_is_resized_once_its_plate_is_seen() {
    let (mut p, rx) = on_way();
    p.enable_covers();
    let animation = Animation::default();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, FULL)], t0);
    let (batch, updates, _) = update(&rx);
    let mut log = updates.clone();
    let a = of(&updates, A);
    assert_eq!((a.show, a.fit), (show_at(LEFT), shift(false, false, true)));
    let (ask, _) = make_with_plate(&mut p);
    answer(&mut p, batch, updates, moved(1), t0);
    pictured(&mut p, ask, None, t0 + ms(8));
    assert!(p.resizes.is_empty(), "stretched, it waits for its plate");
    assert_eq!(p.stand_ins.stand(A), Some(Stand::Pictured(ask)));
    made(&mut p, ask, t0 + ms(12));
    plated(&mut p, ask, t0 + ms(12));
    let mut t = t0 + ms(14);
    let r = p.motions[&A].at(&animation, t);
    let seen = frame_and_resize(&mut p, &rx, t, |_| Some(LEFT));
    log.extend(&seen);
    assert_eq!(
        shows(&seen),
        [
            (A.0, show_at(r)),
            (STAND_IN, above(r, A)),
            (
                PLATE,
                Show::Below {
                    x: r.origin.x,
                    y: r.origin.y,
                    width: r.size.width,
                    height: r.size.height,
                    window: A.0
                }
            )
        ]
    );
    for _ in 1..SEEN_FRAMES {
        t += ms(7);
        let seen = frame_and_resize(&mut p, &rx, t, |_| Some(LEFT));
        assert_eq!(fill_of(of(&seen, A)), Axes { x: true, y: false });
        log.extend(seen);
        assert!(p.resizes.is_empty());
    }
    t += ms(7);
    let seen = frame_and_resize(&mut p, &rx, t, |_| Some(LEFT));
    assert_eq!(fill_of(of(&seen, A)), Axes::NONE, "unstretched once seen");
    assert_eq!(p.resizes, [(A, FULL)], "once that frame is answered");
    // Never stretched again, also with its app slow to resize it.
    for _ in 0..5 {
        t += ms(7);
        let seen = frame_at(&mut p, &rx, t, |_| Some(LEFT));
        assert_eq!(fill_of(of(&seen, A)), Axes::NONE);
        let plate = of(&seen, WindowId(PLATE));
        assert_eq!(
            (onto(plate.show), plate.fit),
            (Some(p.motions[&A].at(&animation, t)), Fit::Scale),
            "the plate goes along, scaled"
        );
    }
}

#[test]
fn a_plate_not_seen_in_time_lets_the_resize_go_stretched() {
    let (mut p, rx) = still();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, FULL)], t0);
    assert!(rx.try_recv().is_err(), "held back for its plate");
    let (ask, _) = make_with_plate(&mut p);
    pictured(&mut p, ask, None, t0 + ms(10));
    assert!(frame_and_resize(&mut p, &rx, t0 + ms(50), |_| Some(LEFT)).is_empty());
    assert!(!p.due(t0 + PLATE_PATIENCE - ms(2)));
    assert_eq!(p.next_wake(t0 + ms(50)), Some(t0 + PLATE_PATIENCE));
    // Past that, the pass goes stretched as before, and the resize with it.
    let t = t0 + PLATE_PATIENCE;
    place(&mut p, &w, &[target(A, FULL)], t);
    let (batch, updates, _) = update(&rx);
    assert_eq!(of(&updates, A).fit, shift(false, false, true));
    answer(&mut p, batch, updates, moved(1), t);
    assert_eq!(p.resizes, [(A, FULL)], "stretched, as no plate shows");
    assert!(p.episodes[&A].fill && p.episodes[&A].stretched);
    // The plate comes late: the window stays stretched until it is seen.
    made(&mut p, ask, t0 + ms(110));
    plated(&mut p, ask, t0 + ms(110));
    let mut t = t0 + ms(112);
    let seen = frame_at(&mut p, &rx, t, |_| Some(LEFT));
    assert_eq!(of(&seen, WindowId(PLATE)).window, PLATE);
    for _ in 1..SEEN_FRAMES {
        t += ms(7);
        frame_at(&mut p, &rx, t, |_| Some(LEFT));
        assert!(p.episodes[&A].fill);
    }
    t += ms(7);
    let seen = frame_at(&mut p, &rx, t, |_| Some(LEFT));
    assert_eq!(fill_of(of(&seen, A)), Axes::NONE);
}

#[test]
fn a_plate_that_cannot_be_made_or_shown_leaves_the_window_stretched_and_resized() {
    // Not made: the pass held back goes at once, stretched.
    let (mut p, rx) = still();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, FULL)], t0);
    assert!(rx.try_recv().is_err(), "held back for its plate");
    let (ask, _) = make_with_plate(&mut p);
    pictured(&mut p, ask, None, t0 + ms(10));
    p.cover_reply(Reply::Plated {
        id: A,
        ask,
        plate: None,
    });
    assert!(p.due(t0 + ms(11)));
    place(&mut p, &w, &[target(A, FULL)], t0 + ms(11));
    let (batch, updates, _) = update(&rx);
    assert_eq!(of(&updates, A).fit, shift(false, false, true));
    assert!(p.resizes.is_empty());
    answer(&mut p, batch, updates, moved(1), t0 + ms(11));
    assert_eq!(p.resizes, [(A, FULL)]);
    assert_eq!(p.stand_ins.plate(A), None);

    // Refused by the bridge, under the window not shown yet: the same.
    let (mut p, rx) = still();
    p.enable_covers();
    place(&mut p, &w, &[target(A, FULL)], t0);
    assert!(rx.try_recv().is_err(), "held back for its plate");
    let (ask, _) = make_with_plate(&mut p);
    pictured(&mut p, ask, None, t0 + ms(10));
    made(&mut p, ask, t0 + ms(12));
    plated(&mut p, ask, t0 + ms(12));
    p.frame(t0 + ms(14), None, |_| Some(LEFT), &mut ());
    let (batch, updates, _) = update(&rx);
    assert_eq!(shows(&updates).len(), 1, "the plate alone: {updates:?}");
    let statuses = updates
        .iter()
        .map(|u| {
            if u.window == PLATE {
                MoveStatus::Refused
            } else {
                MoveStatus::Moved
            }
        })
        .collect();
    answer(&mut p, batch, updates, statuses, t0 + ms(14));
    assert!(p.due(t0 + ms(14)));
    place(&mut p, &w, &[target(A, FULL)], t0 + ms(14));
    let (batch, updates, _) = update(&rx);
    assert_eq!(of(&updates, A).fit, shift(false, false, true));
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0 + ms(14));
    assert_eq!(p.resizes, [(A, FULL)]);
    let seen = frame_at(&mut p, &rx, t0 + ms(21), |_| Some(LEFT));
    // Stretched by the size the bridge reads, shown again until it has its new size.
    let seen = shows(&seen);
    assert!(seen.contains(&(A.0, show_at(FULL))), "{seen:?}");
    assert!(seen.contains(&(PLATE, Show::Away)), "{seen:?}");
    assert!(p.episodes[&A].fill, "still stretched");
}

#[test]
fn told_stretched_a_window_waits_for_the_plate_of_a_new_axis() {
    let (mut p, rx) = still();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, FULL)], t0);
    let (ask, _) = make_with_plate(&mut p);
    pictured(&mut p, ask, None, t0 + ms(10));
    p.cover_reply(Reply::Plated {
        id: A,
        ask,
        plate: None,
    });
    place(&mut p, &w, &[target(A, FULL)], t0 + ms(11));
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0 + ms(11));
    assert_eq!(p.resizes, [(A, FULL)], "stretched, as no plate can come");
    assert!(p.episodes[&A].stretched);
    p.resizes.clear();
    // Taller as well: the new axis gets a plate, and the next resize waits for it.
    let taller = Rect::new(0.0, 0.0, 1008.0, 600.0);
    place(&mut p, &w, &[target(A, taller)], t0 + ms(20));
    let (batch, updates, _) = update(&rx);
    let ops = p.take_cover_ops();
    let [
        Op::Plate {
            id: A, ask: plate, ..
        },
    ] = ops[..]
    else {
        panic!("{ops:?}");
    };
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0 + ms(20));
    p.resize_unblocked(no_apps(), t0 + ms(20));
    assert!(p.resizes.is_empty(), "stretched, it waits for its plate");
    p.cover_reply(Reply::Plated {
        id: A,
        ask: plate,
        plate: Some(PLATE),
    });
    let mut t = t0 + ms(22);
    for _ in 0..SEEN_FRAMES {
        frame_and_resize(&mut p, &rx, t, |_| Some(FULL));
        assert!(p.resizes.is_empty(), "its plate not seen yet");
        t += ms(7);
    }
    let seen = frame_and_resize(&mut p, &rx, t, |_| Some(FULL));
    assert_eq!(fill_of(of(&seen, A)), Axes::NONE);
    assert_eq!(p.resizes, [(A, taller)]);
}

#[test]
fn on_its_way_a_window_growing_one_way_and_shrinking_the_other_waits_for_both() {
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, TALL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, WIDE)], t0);
    let (batch, updates, _) = update(&rx);
    let (ask, _) = make_with_plate(&mut p);
    answer(&mut p, batch, updates, moved(1), t0);
    pictured(&mut p, ask, None, t0 + ms(5));
    made(&mut p, ask, t0 + ms(6));
    // Its stand-in comes a frame before its plate.
    let mut t = t0 + ms(7);
    frame_and_resize(&mut p, &rx, t, |_| Some(TALL));
    plated(&mut p, ask, t);
    t += ms(7);
    frame_and_resize(&mut p, &rx, t, |_| Some(TALL));
    assert!(matches!(p.stand_ins.stand(A), Some(Stand::Over(..))));
    assert_eq!(p.stand_ins.plate(A), Some(PlateStand::Over(PLATE)));
    // Its stand-in seen, its plate not yet.
    t += ms(7);
    frame_and_resize(&mut p, &rx, t, |_| Some(TALL));
    assert!(p.resizes.is_empty(), "its plate not seen yet");
    t += ms(7);
    let seen = frame_and_resize(&mut p, &rx, t, |_| Some(TALL));
    assert_eq!(fill_of(of(&seen, A)), Axes::NONE);
    assert_eq!(p.resizes, [(A, WIDE)]);
}

#[test]
fn on_its_way_a_window_shrinking_on_one_axis_waits_for_its_stand_in() {
    // Its plate seen first: the stand-in still holds it back.
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, TALL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, WIDE)], t0);
    let (batch, updates, _) = update(&rx);
    let (ask, _) = make_with_plate(&mut p);
    answer(&mut p, batch, updates, moved(1), t0);
    pictured(&mut p, ask, None, t0 + ms(5));
    plated(&mut p, ask, t0 + ms(6));
    let mut t = t0 + ms(7);
    for _ in 0..=SEEN_FRAMES {
        frame_and_resize(&mut p, &rx, t, |_| Some(TALL));
        t += ms(7);
    }
    assert!(p.stand_ins.plate_seen(A) == Some(true));
    assert!(p.resizes.is_empty(), "its stand-in not even made");
    made(&mut p, ask, t);
    for _ in 0..SEEN_FRAMES {
        frame_and_resize(&mut p, &rx, t, |_| Some(TALL));
        assert!(p.resizes.is_empty());
        t += ms(7);
    }
    frame_and_resize(&mut p, &rx, t, |_| Some(TALL));
    assert_eq!(p.resizes, [(A, WIDE)]);
}

#[test]
fn a_new_axis_to_grow_on_asks_for_a_plate_and_waits_for_it_before_the_app_is_told() {
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    let ops = p.take_cover_ops();
    let [
        Op::Make {
            ask, plate: None, ..
        },
    ] = ops[..]
    else {
        panic!("shrinking, no plate: {ops:?}");
    };
    answer(&mut p, batch, updates, moved(1), t0);
    // A new target past its size before its stand-in is even pictured.
    let further = Rect::new(0.0, 0.0, 1050.0, 400.0);
    place(&mut p, &w, &[target(A, further)], t0 + ms(3));
    let (batch, updates, _) = update(&rx);
    assert_eq!(of(&updates, A).fit, shift(true, false, true));
    let ops = p.take_cover_ops();
    let [
        Op::Plate {
            id: A, ask: plate, ..
        },
    ] = ops[..]
    else {
        panic!("{ops:?}");
    };
    answer(&mut p, batch, updates, moved(1), t0 + ms(3));
    pictured(&mut p, ask, None, t0 + ms(5));
    made(&mut p, ask, t0 + ms(6));
    p.cover_reply(Reply::Plated {
        id: A,
        ask: plate,
        plate: Some(PLATE),
    });
    let mut t = t0 + ms(7);
    for _ in 0..SEEN_FRAMES {
        frame_and_resize(&mut p, &rx, t, |_| Some(FULL));
        assert!(p.resizes.is_empty(), "stretched, it waits for its plate");
        t += ms(7);
    }
    let seen = frame_and_resize(&mut p, &rx, t, |_| Some(FULL));
    assert_eq!(fill_of(of(&seen, A)), Axes::NONE);
    assert_eq!(p.resizes, [(A, further)]);
}

#[test]
fn an_episode_counts_three_clips() {
    for (episodes, clipped) in [(MAX_CLIPPED / 3 - 1, true), (MAX_CLIPPED / 3, false)] {
        let (mut p, rx) = still();
        p.enable_covers();
        for i in 0..episodes {
            p.episodes.insert(
                WindowId(1000 + i as u32),
                Episode::new(FULL, FULL.size, RIGHT, 9.0, 1.0, false),
            );
        }
        let w = world(&[(A, LEFT)]);
        place(&mut p, &w, &[target(A, FULL)], Instant::now());
        // Clipped, it is held back for its plate.
        assert_eq!(rx.try_recv().is_err(), clipped);
        assert_eq!(p.episodes.contains_key(&A), clipped, "{episodes} episodes");
    }
}

#[test]
fn a_growing_window_needs_room_for_its_plate() {
    // Room for the window and its stand-in, not its plate (the window is counted
    // twice: as held, and as starting its episode).
    let fill = |p: &mut Placer, n: usize| {
        for i in 0..n {
            p.held
                .insert(WindowId(1000 + i as u32), Held::new(FULL, None, false));
        }
    };
    let (mut p, rx) = still();
    p.enable_covers();
    fill(&mut p, MAX_SHOWN - 3);
    let w = world(&[(A, LEFT)]);
    place(&mut p, &w, &[target(A, FULL)], Instant::now());
    update(&rx);
    assert!(!p.episodes.contains_key(&A), "nor is it held back");
    // A shrinking one has none.
    let (mut p, rx) = still();
    p.enable_covers();
    fill(&mut p, MAX_SHOWN - 3);
    let w = world(&[(A, FULL)]);
    place(&mut p, &w, &[target(A, RIGHT)], Instant::now());
    update(&rx);
    assert!(p.episodes.contains_key(&A));
}

#[test]
fn without_motions_a_shrinking_window_can_wait_for_its_stand_in() {
    let (mut p, rx) = still();
    p.unmoving_shrink_waits = true;
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    let (ask, _) = make(&mut p);
    answer(&mut p, batch, updates, moved(1), t0);
    pictured(&mut p, ask, None, t0 + ms(10));
    assert!(p.resizes.is_empty(), "not at its picture");
    made(&mut p, ask, t0 + ms(13));
    let mut t = t0 + ms(14);
    let seen = frame_and_resize(&mut p, &rx, t, |_| Some(FULL));
    assert_eq!(shows(&seen), [(STAND_IN, above(RIGHT, A))]);
    for _ in 1..SEEN_FRAMES {
        t += ms(7);
        frame_and_resize(&mut p, &rx, t, |_| Some(FULL));
        assert!(p.resizes.is_empty());
    }
    t += ms(7);
    frame_and_resize(&mut p, &rx, t, |_| Some(FULL));
    assert_eq!(p.resizes, [(A, RIGHT)]);
}

#[test]
fn without_stand_ins_a_growing_window_is_stretched_throughout() {
    let (mut p, rx) = still();
    let w = world(&[(A, TALL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, WIDE)], t0);
    let (batch, updates, _) = update(&rx);
    assert_eq!(fill_of(of(&updates, A)), Axes { x: true, y: false });
    answer(&mut p, batch, updates, moved(1), t0);
    assert_eq!(p.resizes, [(A, WIDE)]);
    assert!(p.episodes[&A].fill, "no plate can come");
    assert!(p.take_cover_ops().is_empty());
}

#[test]
fn a_drag_can_ask_for_a_plate_alone() {
    let (mut p, _rx) = still();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    p.episodes
        .insert(A, Episode::new(LEFT, LEFT.size, FULL, 9.0, 1.0, false));
    p.ask_clipped_cover(&w, A, false, false, t0);
    let ops = p.take_cover_ops();
    let [Op::Plate { id: A, ask, .. }] = ops[..] else {
        panic!("{ops:?}");
    };
    assert!(!p.stand_ins.has(A), "no picture is taken");
    assert_eq!(p.stand_ins.plate(A), Some(PlateStand::Asked(ask)));
    assert!(
        p.stand_ins.blocks(A, t0),
        "stretched, a resize waits for it"
    );
    assert!(!p.stand_ins.blocks(A, t0 + PLATE_PATIENCE));
}
