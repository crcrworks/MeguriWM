//! Drags shown by transforms: windows held at their targets, the one a move drag
//! carries, and what their end sends.

use super::*;

#[test]
fn a_drag_only_shows_windows_at_their_targets_and_its_end_sends_them_there() {
    let (mut p, rx) = animated();
    let mut rings = Rings::default();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    assert!(rx.try_recv().is_err(), "nothing is sent while dragging");
    assert!(p.shown_elsewhere(A) && p.animating());
    p.frame(t0, None, |_| Some(FULL), &mut rings);
    let (batch, updates, verify) = update(&rx);
    assert!(!verify);
    assert_eq!(
        shows(&updates),
        [
            (A.0, show_at(LEFT)),
            (RING, show_at(border::around(LEFT, FULL.size, 2.0)))
        ]
    );
    assert!(updates.iter().all(|u| u.move_to.is_none()));
    answer(&mut p, batch, updates, moved(2), t0);
    let t1 = t0 + ms(7);
    p.frame(t1, None, |_| Some(FULL), &mut rings);
    assert!(rx.try_recv().is_err());

    pass(&mut p, &w, &[target(A, RIGHT)], Follow::Drag, t1);
    assert!(rx.try_recv().is_err());
    p.frame(t1, None, |_| Some(FULL), &mut rings);
    let (batch, updates, _) = update(&rx);
    assert_eq!(shows(&updates)[0], (A.0, show_at(RIGHT)));
    answer(&mut p, batch, updates, moved(2), t1);

    let t2 = t1 + ms(7);
    pass(&mut p, &w, &[target(A, RIGHT)], Follow::Release, t2);
    let (batch, updates, verify) = update(&rx);
    assert!(verify);
    assert_eq!(
        updates,
        [WindowUpdate {
            fit: Fit::Scale,
            clip: Clip::Keep,
            window: A.0,
            move_to: origin(RIGHT),
            show: show_at(RIGHT),
            sublevel: None,
        }]
    );
    let placed = answer(&mut p, batch, updates, moved(1), t2);
    assert!(matches!(
        placed[..],
        [Placed::Sent {
            id: A,
            moved: true,
            resized: true,
            attempt: 1,
            ..
        }]
    ));
    assert!(p.motions.is_empty(), "no motion");
    // Moved, not resized yet: shown at the target, scaled from its new size.
    let moved_there = Rect::new(RIGHT.origin.x, 0.0, FULL.size.width, 400.0);
    p.frame(t2, None, |_| Some(moved_there), &mut rings);
    assert!(rx.try_recv().is_err(), "the same size: shown as before");
    let half = Rect::new(RIGHT.origin.x, 0.0, 700.0, 400.0);
    p.frame(t2, None, |_| Some(half), &mut rings);
    let (batch, updates, _) = update(&rx);
    assert_eq!(shows(&updates)[0], (A.0, show_at(RIGHT)));
    answer(&mut p, batch, updates, moved(2), t2);
    p.frame(t2, None, |_| Some(RIGHT), &mut rings);
    let (batch, updates, _) = update(&rx);
    assert_eq!(shows(&updates), [(A.0, Show::Reset)]);
    assert_eq!(rings.settled, [(A, RIGHT)]);
    let done = answer(&mut p, batch, updates, moved(1), t2);
    assert!(done.is_empty(), "a drag is no animation: {done:?}");
    assert!(!p.shown_elsewhere(A));
}

#[test]
fn without_motions_a_drag_is_still_shown_by_transforms_and_its_end_goes_at_once() {
    let (mut p, rx) = motionless();
    let w = world(&[(A, LEFT), (B, FULL)]);
    let frames = |id| w.window(id).map(|x| x.frame);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, RIGHT)], Follow::Drag, t0);
    assert!(rx.try_recv().is_err(), "nothing is sent while dragging");
    assert!(p.shown_elsewhere(A));
    assert_eq!(tick(&mut p, &rx, t0, frames), [(A.0, show_at(RIGHT))]);
    pass(&mut p, &w, &[target(A, RIGHT)], Follow::Release, t0);
    let (batch, updates, verify) = update(&rx);
    assert!(verify);
    assert_eq!(
        updates,
        [WindowUpdate {
            fit: Fit::Scale,
            clip: Clip::Keep,
            window: A.0,
            move_to: origin(RIGHT),
            show: show_at(RIGHT),
            sublevel: None,
        }]
    );
    answer(&mut p, batch, updates, moved(1), t0);
    assert!(p.motions.is_empty(), "no motion");

    // A move drag holds the others at their targets too; let go of, all go there
    // at once.
    let (mut p, rx) = motionless();
    let w = world(&[(A, LEFT), (B, RIGHT)]);
    pass(
        &mut p,
        &w,
        &[target(A, FULL), target(B, CARRIED)],
        Follow::Move(B),
        t0,
    );
    assert!(
        rx.try_recv().is_err(),
        "A is not resized while B is carried"
    );
    assert!(p.shown_elsewhere(A) && p.shown_elsewhere(B));
    pass_dropping(
        &mut p,
        &w,
        &[target(A, RIGHT), target(B, LEFT)],
        Follow::No,
        Some(B),
        t0,
    );
    let (_, updates, _) = update(&rx);
    let a = of(&updates, A);
    assert_eq!((a.move_to, shown(a)), (origin(RIGHT), RIGHT));
    assert!(p.motions.is_empty(), "no motion");
    assert!(p.held.values().all(|h| h.released.is_some()));
}

#[test]
fn the_end_of_a_drag_takes_windows_there_at_once_even_unseen_and_lets_go_after_a_while() {
    let (mut p, rx) = animated();
    let w = world(&[(A, FULL), (B, RIGHT)]);
    let t0 = Instant::now();
    // Pressed, dragged and let go within one pass: B only grows where it is.
    let wide = Rect::new(RIGHT.origin.x, 0.0, 600.0, 400.0);
    pass(
        &mut p,
        &w,
        &[target(A, LEFT), target(B, wide)],
        Follow::Release,
        t0,
    );
    assert!(rx.try_recv().is_err(), "B is resized, A only shrinks");
    assert!(p.shown_elsewhere(A) && p.shown_elsewhere(B));
    assert!(p.motions.is_empty());
    let mut seen = tick(&mut p, &rx, t0, |id| w.window(id).map(|w| w.frame));
    seen.sort_by_key(|(window, _)| *window);
    assert_eq!(seen, [(A.0, show_at(LEFT)), (B.0, show_at(wide))]);
    // A gets there; B's app keeps its size, and B is let go of after HOLD.
    let there = |id| (id == A).then_some(LEFT).or(Some(RIGHT));
    assert_eq!(tick(&mut p, &rx, t0 + ms(7), there), [(A.0, Show::Reset)]);
    assert!(p.shown_elsewhere(B));
    assert_eq!(tick(&mut p, &rx, t0 + HOLD, there), [(B.0, Show::Reset)]);
    assert!(!p.animating());
}

#[test]
fn a_held_window_resized_by_its_app_asks_for_a_frame_at_once() {
    let (mut p, rx) = animated();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    assert!(
        !p.held_resized(|_| Some(FULL)),
        "not shown yet: the clock shows it"
    );
    tick(&mut p, &rx, t0, |_| Some(FULL));
    assert!(!p.held_resized(|_| Some(FULL)));
    assert!(p.held_resized(|_| Some(LEFT)));
    assert!(p.held_resized(|_| None), "gone");
}

#[test]
fn held_windows_shown_as_before_owe_no_frame_while_the_clock_runs() {
    let (mut p, rx) = animated();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    tick(&mut p, &rx, t0, |_| Some(FULL));
    p.last_frame -= CLOCK_SLACK * 2;
    assert!(p.frame_due(Instant::now()));
    // A display frame that has nothing to send still is one.
    p.frame(t0, None, |_| Some(FULL), &mut ());
    assert!(rx.try_recv().is_err());
    assert!(!p.frame_due(Instant::now()), "no frames owed");
    assert!(p.frame_deadline().is_some(), "until the clock stops");
}

#[test]
fn a_carried_window_is_only_shown_where_the_pointer_has_it_and_goes_on_from_there() {
    let (mut p, rx) = animated();
    let w = world(&[(A, LEFT), (B, RIGHT)]);
    let frames = |id| w.window(id).map(|x| x.frame);
    let t0 = Instant::now();
    pass(
        &mut p,
        &w,
        &[target(A, FULL), target(B, CARRIED)],
        Follow::Move(B),
        t0,
    );
    assert!(rx.try_recv().is_err(), "nothing is sent while carrying");
    assert!(p.motions.is_empty());
    assert!(p.shown_elsewhere(A) && p.shown_elsewhere(B));
    p.frame(t0, None, frames, &mut ());
    let (batch, updates, _) = update(&rx);
    let seen = shows(&updates);
    assert!(seen.contains(&(B.0, show_at(CARRIED))), "{seen:?}");
    assert!(seen.contains(&(A.0, show_at(FULL))), "{seen:?}");
    assert!(updates.iter().all(|u| u.move_to.is_none()));
    answer(&mut p, batch, updates, moved(2), t0);

    let t1 = t0 + ms(7);
    let further = Rect::new(200.0, 60.0, 500.0, 400.0);
    pass(
        &mut p,
        &w,
        &[target(A, FULL), target(B, further)],
        Follow::Move(B),
        t1,
    );
    assert!(rx.try_recv().is_err());
    assert!(tick(&mut p, &rx, t1, frames).contains(&(B.0, show_at(further))));

    pass_dropping(
        &mut p,
        &w,
        &[target(A, RIGHT), target(B, LEFT)],
        Follow::No,
        Some(B),
        t1,
    );
    let (batch, updates, _) = update(&rx);
    let b = of(&updates, B);
    assert_eq!((b.move_to, shown(b)), (origin(LEFT), further));
    let a = of(&updates, A);
    assert_eq!((a.move_to, shown(a)), (origin(RIGHT), FULL));
    answer(&mut p, batch, updates, moved(2), t1);
    assert!(p.motions.contains_key(&B) && !p.held.contains_key(&B));
    assert!(p.motions.contains_key(&A) && !p.held.contains_key(&A));
    p.frame(t1 + ms(400), None, frames, &mut ());
    let (_, updates, _) = update(&rx);
    let mid = shown(of(&updates, B));
    assert!(
        mid.origin.x > 0.0 && mid.origin.x < further.origin.x,
        "{mid}"
    );
}

#[test]
fn a_window_pressed_to_move_is_held_only_once_it_leaves_its_frame_and_with_room() {
    let (mut p, rx) = animated();
    let w = world(&[(A, LEFT)]);
    pass(
        &mut p,
        &w,
        &[target(A, LEFT)],
        Follow::Move(A),
        Instant::now(),
    );
    assert!(rx.try_recv().is_err());
    assert!(!p.animating());
    // Without room for its companion, it is sent as without a drag.
    p.resets
        .extend((0..MAX_SHOWN as u32 - 1).map(|i| WindowId(5000 + i)));
    pass(
        &mut p,
        &w,
        &[target(A, CARRIED)],
        Follow::Move(A),
        Instant::now(),
    );
    assert!(!p.held.contains_key(&A));
    let (_, updates, verify) = update(&rx);
    assert!(verify);
    assert_eq!(updates[0].move_to, origin(CARRIED));
}

#[test]
fn a_window_let_go_where_it_floats_is_shown_there_until_it_gets_there() {
    let (mut p, rx) = animated();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, CARRIED)], Follow::Move(A), t0);
    assert!(rx.try_recv().is_err());
    pass_dropping(&mut p, &w, &[target(A, CARRIED)], Follow::No, Some(A), t0);
    let (batch, updates, _) = update(&rx);
    assert_eq!(
        updates,
        [WindowUpdate {
            fit: Fit::Scale,
            clip: Clip::Keep,
            window: A.0,
            move_to: origin(CARRIED),
            show: show_at(CARRIED),
            sublevel: None,
        }]
    );
    answer(&mut p, batch, updates, moved(1), t0);
    assert!(p.motions.is_empty(), "no motion");
    p.frame(t0, None, |_| Some(CARRIED), &mut ());
    let (_, updates, _) = update(&rx);
    assert_eq!(shows(&updates), [(A.0, Show::Reset)]);
}

/// Let go of and another window picked up in the same pass (or a lost release
/// before the next press): the window let go of still goes from where it was
/// shown, and the other is carried.
#[test]
fn a_window_let_go_as_another_is_picked_up_goes_on_from_where_it_was_shown() {
    let (mut p, rx) = animated();
    let w = world(&[(A, LEFT), (B, RIGHT)]);
    let t0 = Instant::now();
    pass(
        &mut p,
        &w,
        &[target(A, LEFT), target(B, CARRIED)],
        Follow::Move(B),
        t0,
    );
    tick(&mut p, &rx, t0, |id| w.window(id).map(|x| x.frame));
    let lifted = Rect::new(100.0, 60.0, 495.0, 600.0);
    pass_dropping(
        &mut p,
        &w,
        &[target(A, lifted), target(B, LEFT)],
        Follow::Move(A),
        Some(B),
        t0,
    );
    let (_, updates, _) = update(&rx);
    let b = of(&updates, B);
    assert_eq!((b.move_to, shown(b)), (origin(LEFT), CARRIED));
    assert!(updates.iter().all(|u| u.window != A.0), "A is carried");
    assert!(p.motions.contains_key(&B) && p.held.contains_key(&A));
}

#[test]
fn a_window_picked_up_while_it_fades_in_is_held_at_the_alpha_it_rests_at() {
    let (mut p, rx) = animated();
    let t0 = Instant::now();
    p.rest([B], |id| {
        if id == B {
            Rest::At(0.5)
        } else {
            Rest::Release
        }
    });
    update(&rx);
    p.slide(B, slides(true).1);
    pass(
        &mut p,
        &on_display(&[(B, CORNER)]),
        &[target(B, LEFT)],
        Follow::No,
        t0,
    );
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    let w = on_display(&[(B, LEFT)]);
    let frames = |id| w.window(id).map(|w| w.frame);
    let mid = t0 + ms(400);
    pass(&mut p, &w, &[target(B, CARRIED)], Follow::Move(B), mid);
    p.frame(mid, None, frames, &mut ());
    let (batch, updates, _) = update(&rx);
    assert_eq!(faded(&updates[0]), (CARRIED, 0.5));
    answer(&mut p, batch, updates, moved(1), mid);
    pass_dropping(&mut p, &w, &[target(B, LEFT)], Follow::No, Some(B), mid);
    p.frame(mid + ms(7), None, frames, &mut ());
    let (_, updates, _) = update(&rx);
    assert_eq!(faded(&updates[0]).1, 0.5);
}

/// Let go of before its frames showed it, a window the drag held goes on from its
/// own frame.
#[test]
fn the_windows_a_move_drag_let_go_of_before_their_pictures_go_on_from_their_frames() {
    let (mut p, rx) = animated();
    p.enable_covers();
    let w = world(&[(A, LEFT), (B, RIGHT)]);
    let frames = |id| w.window(id).map(|x| x.frame);
    let t0 = Instant::now();
    let carried = Rect::new(300.0, 50.0, 500.0, 400.0);
    pass(
        &mut p,
        &w,
        &[target(A, FULL), target(B, carried)],
        Follow::Move(B),
        t0,
    );
    assert_eq!(tick(&mut p, &rx, t0, frames), [(B.0, show_at(carried))]);
    assert!(p.held[&A].shown.is_none(), "held, not shown yet");
    pass_dropping(
        &mut p,
        &w,
        &[target(A, RIGHT), target(B, LEFT)],
        Follow::No,
        Some(B),
        t0 + ms(7),
    );
    let (_, updates, _) = update(&rx);
    assert_eq!(shown(of(&updates, A)), LEFT);
    assert_eq!(shown(of(&updates, B)), carried);
}
