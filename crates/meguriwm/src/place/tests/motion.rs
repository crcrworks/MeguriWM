//! Motions, workspace slides, frames and resets.

use super::*;
use meguri_core::Spring;

#[test]
fn reloading_a_spring_retimes_a_window_that_changed_targets() {
    let (mut p, _) = animated();
    let old = Animation::spring(Spring {
        stiffness: 238.1191,
        damping: 24.21279333,
        mass: 1.0,
    });
    let new = Animation::spring(Spring {
        stiffness: 100.0,
        damping: 100.0,
        mass: 1.0,
    });
    let start = Instant::now();
    let goal = Rect::new(200.0, 0.0, 100.0, 100.0);
    let mut motion = Motion::new(
        Rect::new(0.0, 0.0, 100.0, 100.0),
        Rect::new(100.0, 0.0, 100.0, 100.0),
        start,
    );
    assert!(motion.retarget(&old, goal, start + ms(100)));
    let reload = start + ms(200);
    let shown = motion.at(&old, reload);
    let old_end = motion.ends_at(&old);
    p.set_animation_at(old, start);
    p.motions.insert(B, Moving::new(motion));
    p.set_animation_at(new, reload);

    let animation = p.animation.unwrap();
    let moving = &p.motions[&B];
    assert_eq!(moving.at(&animation, reload), shown);
    assert!(!moving.at(&animation, old_end).approx_eq(&goal, EPSILON));
    let end = moving.motion.ends_at(&animation);
    assert!(end > old_end);
    assert_eq!(moving.at(&animation, end), goal);
}

#[test]
fn a_motion_moves_the_window_shows_it_where_it_was_and_frames_take_it_there() {
    let (mut p, rx) = animated();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, RIGHT)], t0);
    let (batch, updates, verify) = update(&rx);
    assert!(verify, "the move is read back before the resize");
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].move_to, origin(RIGHT));
    assert_eq!(shown(&updates[0]), FULL);
    assert!(p.animating());
    let placed = answer(&mut p, batch, updates, moved(1), t0);
    assert!(matches!(
        placed[..],
        [Placed::Sent {
            id: A,
            moved: true,
            resized: true,
            ..
        }]
    ));

    // Half way in time, the curve is well past half way.
    p.frame(t0 + ms(400), None, |_| None, &mut ());
    let (batch, updates, verify) = update(&rx);
    assert!(!verify);
    let mid = shown(&updates[0]);
    let k = Animation::default().curve.at(0.5);
    assert!((mid.origin.x - RIGHT.origin.x * k).abs() < 1e-6, "{mid}");
    assert!(mid.size.width < FULL.size.width && mid.size.width > RIGHT.size.width);
    assert!(answer(&mut p, batch, updates, moved(1), t0).is_empty());

    p.frame(t0 + ms(800), None, |_| None, &mut ());
    let (batch, updates, _) = update(&rx);
    assert_eq!(updates[0].show, Show::Reset);
    assert!(!p.animating());
    let done = answer(&mut p, batch, updates, moved(1), t0 + ms(801));
    let [Placed::Animated(a)] = done[..] else {
        panic!("{done:?}");
    };
    assert_eq!(
        (a.started, a.retargeted, a.frames, a.skipped, a.cut),
        (1, 0, 2, 0, false)
    );
    assert_eq!(a.took, ms(801));
    assert_eq!(p.frame_deadline(), None);
}

#[test]
fn a_slow_frame_is_reported_with_where_its_time_went() {
    let (mut p, rx) = animated();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    assert_eq!(p.take_slow().count(), 0, "answered at once");

    p.frame(t0 + ms(100), None, |_| None, &mut ());
    let (batch, updates, _) = update(&rx);
    let sent = p.frame.as_ref().expect("a frame with the bridge").0.sent;
    p.reply(
        Reply::Updated {
            batch,
            updates,
            statuses: moved(1),
            timing: Timing {
                picked: sent + ms(2),
                answered: sent + ms(30),
            },
        },
        &HashMap::new(),
        sent + ms(31),
        &mut Vec::new(),
    );
    let slow: Vec<_> = p.take_slow().collect();
    let [Placed::Slow(s)] = slow[..] else {
        panic!("{slow:?}");
    };
    assert_eq!(s.carried, Carried::Frame);
    assert_eq!((s.queue, s.dock, s.inbox), (ms(2), ms(28), ms(1)));
    assert_eq!((s.ahead, s.entries, s.shown, s.resets), (0, 1, 1, 0));
    assert!(s.since.is_some(), "part of the animation");

    p.frame(t0 + ms(107), None, |_| None, &mut ());
    assert_eq!(p.stats.ticks, 2);
    assert!(p.stats.gap > Duration::ZERO);
    assert!(p.stats.moving > Duration::ZERO);
}

#[test]
fn a_tick_waits_for_the_last_frame_and_frames_are_owed_without_the_clock() {
    let (mut p, rx) = animated();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, RIGHT)], t0);
    update(&rx);
    assert_eq!(p.frame_deadline(), Some(t0 + CLOCK_SLACK));
    p.frame(t0 + ms(7), None, |_| None, &mut ());
    let (batch, updates, _) = update(&rx);
    assert_eq!(p.frame_deadline(), None, "the reply wakes the core");
    p.frame(t0 + ms(14), None, |_| None, &mut ());
    assert!(rx.try_recv().is_err());
    assert_eq!(p.stats.skipped, 1);
    answer(&mut p, batch, updates, moved(1), t0);
    assert!(p.frame_deadline().is_some());
}

#[test]
fn a_new_target_on_the_way_starts_from_where_the_window_is_shown() {
    let (mut p, rx) = animated();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    let t1 = t0 + ms(300);
    let here = p.motions[&A].at(&Animation::default(), t1);
    place(&mut p, &w, &[target(A, LEFT)], t1);
    let (_, updates, _) = update(&rx);
    // The world still has A at FULL, whose origin LEFT shares: no move.
    assert_eq!(updates[0].move_to, None);
    assert_eq!(shown(&updates[0]), here);
    assert_eq!(p.motions[&A].motion.target(), LEFT);
    assert_eq!(p.stats.retargeted, 1);
}

#[test]
fn a_target_held_back_by_a_press_does_not_steer_the_motion() {
    let (mut p, rx) = animated();
    let t0 = Instant::now();
    place(&mut p, &world(&[(A, FULL)]), &[target(A, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    // The window is at the target's origin now; a press away from it holds back
    // the next target, which the window does not have.
    let away = Point {
        x: 2000.0,
        y: 2000.0,
    };
    let t1 = t0 + ms(100);
    p.apply(
        placing(
            &world(&[(A, RIGHT)]),
            &[target(A, LEFT)],
            &[10],
            &(),
            t1,
            Some(away),
        ),
        &mut Vec::new(),
    );
    assert!(rx.try_recv().is_err(), "held back");
    assert_eq!(p.motions[&A].motion.target(), RIGHT);
    assert_eq!(p.stats.retargeted, 0);
    // A target the window already has (the app took that frame itself) needs no
    // send: the motion heads there.
    place(&mut p, &world(&[(A, LEFT)]), &[target(A, LEFT)], t1);
    assert!(rx.try_recv().is_err(), "nothing to send");
    assert_eq!(p.motions[&A].motion.target(), LEFT);
    assert_eq!(p.stats.retargeted, 1);
}

#[test]
fn a_target_sent_again_is_placed_without_a_new_motion() {
    let (mut p, rx) = animated();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    let t = [target(A, RIGHT)];
    place(&mut p, &w, &t, t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    let end = t0 + ms(800);
    p.frame(end, None, |_| None, &mut ());
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), end);
    assert!(!p.animating());
    place(&mut p, &w, &t, t0 + Duration::from_secs(5));
    let (_, updates, verify) = update(&rx);
    assert!(verify);
    assert_eq!(updates[0].move_to, origin(RIGHT));
    assert_eq!(updates[0].show, Show::Keep, "a correction is not animated");
    assert!(!p.animating());
    assert_eq!(p.stats.started, 0);
}

#[test]
fn past_the_shown_limit_windows_are_placed_without_a_motion() {
    let (mut p, rx) = animated();
    let w = world(&[(A, FULL)]);
    p.resets
        .extend((0..MAX_SHOWN as u32).map(|i| WindowId(1000 + i)));
    place(&mut p, &w, &[target(A, RIGHT)], Instant::now());
    let (_, updates, _) = update(&rx);
    assert_eq!(updates[0].show, Show::Keep);
    assert_eq!(updates[0].move_to, origin(RIGHT));
    assert!(p.motions.is_empty());
}

#[test]
fn windows_that_leave_the_targets_and_a_press_on_them_end_their_motions() {
    let (mut p, rx) = animated();
    let w = world(&[(A, FULL), (B, FULL)]);
    let t0 = Instant::now();
    let both = [target(A, LEFT), target(B, RIGHT)];
    place(&mut p, &w, &both, t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(2), t0);
    place(&mut p, &w, &both[..1], t0);
    assert!(rx.try_recv().is_err(), "A has its target already");
    p.frame(t0 + ms(7), None, |_| None, &mut ());
    let (batch, updates, _) = update(&rx);
    assert_eq!(updates.len(), 2);
    assert_eq!(of(&updates, B).show, Show::Reset);
    assert!(matches!(of(&updates, A).show, Show::At { .. }));
    answer(&mut p, batch, updates, moved(2), t0);
    let t = t0 + ms(14);
    let away = Point {
        x: 2000.0,
        y: 2000.0,
    };
    p.frame(t, Some(away), |_| Some(LEFT), &mut ());
    let (batch, updates, _) = update(&rx);
    assert!(matches!(
        updates[..],
        [WindowUpdate {
            show: Show::At { .. },
            ..
        }]
    ));
    assert!(!p.stats.cut);
    answer(&mut p, batch, updates, moved(1), t);
    p.frame(t, Some(Point { x: 10.0, y: 10.0 }), |_| None, &mut ());
    let (_, updates, _) = update(&rx);
    assert_eq!(shows(&updates), [(A.0, Show::Reset)]);
    assert!(p.stats.cut && !p.animating());
}

#[test]
fn a_window_that_could_not_move_or_be_shown_is_reset() {
    let (mut p, rx) = animated();
    let w = world(&[(A, FULL), (B, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, LEFT), target(B, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    let b = updates.iter().position(|u| u.window == B.0).unwrap();
    let mut statuses = moved(2);
    statuses[b] = MoveStatus::NotApplied;
    let placed = answer(&mut p, batch, updates, statuses, t0);
    assert!(placed.contains(&Placed::MoveFailed {
        id: B,
        status: MoveStatus::NotApplied
    }));
    assert_eq!(p.resets, [B]);
    p.frame(t0 + ms(7), None, |_| None, &mut ());
    let (batch, updates, _) = update(&rx);
    let a = updates.iter().position(|u| u.window == A.0).unwrap();
    let mut statuses = moved(2);
    statuses[a] = MoveStatus::Refused;
    answer(&mut p, batch, updates, statuses, t0);
    assert!(p.motions.is_empty());
    assert_eq!(p.resets, [A], "reset through what the bridge showed");
}

#[test]
fn a_reset_the_bridge_could_not_apply_goes_out_again_a_few_times() {
    let (mut p, rx) = animated();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    let mut at = t0 + ms(800);
    for (i, status) in [MoveStatus::NotApplied, MoveStatus::Failed(-1)]
        .into_iter()
        .enumerate()
    {
        p.frame(at, None, |_| None, &mut ());
        let (batch, updates, _) = update(&rx);
        assert_eq!(shows(&updates), [(A.0, Show::Reset)]);
        assert!(answer(&mut p, batch, updates, vec![status], at).is_empty());
        assert_eq!(p.resets, [A], "try {}", i + 1);
        at += ms(7);
    }
    p.frame(at, None, |_| None, &mut ());
    let (batch, updates, _) = update(&rx);
    assert_eq!(updates[0].show, Show::Reset);
    let done = answer(&mut p, batch, updates, vec![MoveStatus::NotApplied], at);
    assert!(matches!(done[..], [Placed::Animated(_)]), "{done:?}");
    assert!(!p.animating() && p.reset_failures.is_empty());

    p.resets.push(B);
    p.frame(at, None, |_| None, &mut ());
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, vec![MoveStatus::Refused], at);
    assert!(!p.animating() && p.reset_failures.is_empty());
}

#[test]
fn the_bridge_going_down_drops_every_motion_and_companion() {
    let (mut p, rx) = animated();
    let w = world(&[(A, FULL), (B, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, LEFT), target(B, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(2), t0);
    p.frame(t0 + ms(7), None, |_| None, &mut Rings::default());
    assert!(p.companions.contains_key(&A));
    let (batch, updates, _) = update(&rx);
    let done = answer(&mut p, batch, updates, moved(1), t0);
    assert!(!p.animating() && !p.up);
    assert!(p.companions.is_empty() && !p.shown_elsewhere(A));
    assert!(matches!(
        done[..],
        [Placed::Animated(Animations { cut: true, .. })]
    ));
    assert_eq!(p.frame_deadline(), None);
}

#[test]
fn a_companion_is_shown_with_its_window_and_reset_with_it_after_settling() {
    let (mut p, rx) = animated();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    assert_eq!(
        updates.len(),
        1,
        "the start leaves the companion where it is"
    );
    answer(&mut p, batch, updates, moved(1), t0);

    let mut rings = Rings::default();
    let at = t0 + ms(400);
    p.frame(at, None, |_| Some(RIGHT), &mut rings);
    let (batch, updates, _) = update(&rx);
    assert_eq!(updates.len(), 2);
    assert_eq!((updates[1].window, updates[1].move_to), (RING, None));
    let window = shown(&updates[0]);
    assert_eq!(shown(&updates[1]), border::around(window, FULL.size, 2.0));
    assert!(p.shown_elsewhere(A) && rings.settled.is_empty());
    let statuses = vec![MoveStatus::Moved, MoveStatus::Refused];
    assert!(answer(&mut p, batch, updates, statuses, at).is_empty());
    assert!(p.shown_elsewhere(A));

    let end = t0 + ms(800);
    p.frame(end, None, |_| Some(RIGHT), &mut rings);
    let (batch, updates, _) = update(&rx);
    assert_eq!(rings.settled, [(A, RIGHT)]);
    assert_eq!(shows(&updates), [(A.0, Show::Reset)]);
    assert!(!p.shown_elsewhere(A));
    answer(&mut p, batch, updates, moved(1), end);
    assert!(!p.animating(), "nothing owed until the companion settled");
    p.companion_settled(A);
    assert!(p.animating());
    let next = end + ms(7);
    // Frames are those of windows the world knows; a companion is none.
    p.frame(next, None, |id| (id == A).then_some(RIGHT), &mut rings);
    let (batch, updates, _) = update(&rx);
    assert_eq!(shows(&updates), [(RING, Show::Reset)]);
    // Not applied, the companion's reset goes out again, settling nothing.
    answer(&mut p, batch, updates, vec![MoveStatus::NotApplied], next);
    assert_eq!(
        tick(&mut p, &rx, next + ms(7), |_| None),
        [(RING, Show::Reset)]
    );
    assert!(!p.animating());
    assert!(p.companions.is_empty() && p.settling.is_empty());
    assert_eq!(
        rings.settled.len(),
        1,
        "a companion's reset settles nothing"
    );
}

#[test]
fn windows_parked_or_coming_back_from_their_corner_move_without_a_motion() {
    let (mut p, rx) = animated();
    let w = on_display(&[(A, RIGHT), (B, CORNER)]);
    place(
        &mut p,
        &w,
        &[target(A, CORNER), target(B, LEFT)],
        Instant::now(),
    );
    let (_, updates, verify) = update(&rx);
    assert!(verify);
    let jumped = |id: WindowId, to| WindowUpdate {
        fit: Fit::Scale,
        clip: Clip::Keep,
        window: id.0,
        move_to: origin(to),
        show: Show::Keep,
        sublevel: None,
    };
    assert_eq!(updates, [jumped(A, CORNER), jumped(B, LEFT)]);
    assert!(!p.animating());
}

#[test]
fn a_window_parked_on_its_way_is_shown_there_at_once_and_reset() {
    let (mut p, rx) = animated();
    let t0 = Instant::now();
    place(&mut p, &on_display(&[(A, LEFT)]), &[target(A, RIGHT)], t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    assert!(p.shown_elsewhere(A));
    let mid = t0 + ms(400);
    place(
        &mut p,
        &on_display(&[(A, RIGHT)]),
        &[target(A, CORNER)],
        mid,
    );
    let (batch, updates, _) = update(&rx);
    assert_eq!(
        updates,
        [WindowUpdate {
            fit: Fit::Scale,
            clip: Clip::Keep,
            window: A.0,
            move_to: origin(CORNER),
            show: show_at(CORNER),
            sublevel: None,
        }]
    );
    answer(&mut p, batch, updates, moved(1), mid);
    p.frame(mid + ms(7), None, |_| Some(CORNER), &mut ());
    let (batch, updates, _) = update(&rx);
    assert_eq!(updates[0].show, Show::Reset);
    let done = answer(&mut p, batch, updates, moved(1), mid);
    assert!(!p.animating());
    let [Placed::Animated(a)] = done[..] else {
        panic!("{done:?}");
    };
    assert_eq!((a.started, a.cut), (1, false));
}

#[test]
fn a_switch_slides_and_fades_the_old_workspace_out_and_the_new_one_in() {
    let (mut p, rx) = animated();
    let t0 = Instant::now();
    let (outgoing, incoming) = slides(true);
    p.slide(A, outgoing);
    p.slide(B, incoming);
    let w = on_display(&[(A, RIGHT), (B, CORNER)]);
    place(&mut p, &w, &[target(A, CORNER), target(B, LEFT)], t0);
    let (batch, updates, verify) = update(&rx);
    assert!(verify);
    assert_eq!(updates[0].move_to, origin(CORNER));
    assert_eq!(faded(&updates[0]), (RIGHT, 1.0));
    assert_eq!(updates[1].move_to, origin(LEFT));
    assert_eq!(faded(&updates[1]), (by(LEFT, 1100.0), 0.0));
    answer(&mut p, batch, updates, moved(2), t0);
    assert!(p.slides.is_empty(), "a slide is for one pass");
    assert!(
        !p.keeps_border_out(A, true),
        "going out, its border goes with it"
    );
    assert!(
        p.keeps_border_out(B, false),
        "coming in, not until a frame showed it"
    );
    // Its app lifts A in its corner: its target follows, its look does not.
    let lifted = Rect::new(1099.0, 468.0, 500.0, 400.0);
    let w = on_display(&[(A, lifted), (B, LEFT)]);
    let mid = t0 + ms(400);
    place(&mut p, &w, &[target(A, lifted), target(B, LEFT)], mid);
    assert!(rx.try_recv().is_err(), "nothing to send");
    let k = Animation::default().curve.at(0.5);
    p.frame(mid, None, |id| w.window(id).map(|w| w.frame), &mut ());
    let (batch, updates, _) = update(&rx);
    let (a, alpha_a) = faded(of(&updates, A));
    let (b, alpha_b) = faded(of(&updates, B));
    assert!((a.origin.x - (RIGHT.origin.x - 1100.0 * k)).abs() < 1e-6);
    assert!((b.origin.x - (LEFT.origin.x + 1100.0 * (1.0 - k))).abs() < 1e-6);
    assert_eq!(a.size, RIGHT.size);
    assert!((alpha_a - (1.0 - k as f32)).abs() < 1e-6);
    assert!((alpha_b - k as f32).abs() < 1e-6);
    answer(&mut p, batch, updates, moved(2), mid);
    let end = t0 + ms(800);
    p.frame(end, None, |id| w.window(id).map(|w| w.frame), &mut ());
    let (batch, updates, _) = update(&rx);
    assert_eq!(shows(&updates).len(), 2);
    assert!(updates.iter().all(|u| u.show == Show::Reset), "{updates:?}");
    let done = answer(&mut p, batch, updates, moved(2), end);
    let [Placed::Animated(a)] = done[..] else {
        panic!("{done:?}");
    };
    assert_eq!((a.started, a.cut), (2, false));
}

#[test]
fn a_fading_slide_fades_a_window_to_the_alpha_it_rests_at() {
    let (mut p, rx) = animated();
    let t0 = Instant::now();
    let only_b = |rest: Rest| move |id: WindowId| if id == B { rest } else { Rest::Release };
    p.rest([B], only_b(Rest::At(0.5)));
    update(&rx);
    p.slide(B, slides(true).1);
    place(&mut p, &on_display(&[(B, CORNER)]), &[target(B, LEFT)], t0);
    let (batch, updates, _) = update(&rx);
    assert_eq!(faded(&updates[0]).1, 0.0);
    answer(&mut p, batch, updates, moved(1), t0);
    let mid = t0 + ms(400);
    let w = on_display(&[(B, LEFT)]);
    p.frame(mid, None, |id| w.window(id).map(|w| w.frame), &mut ());
    let (batch, updates, _) = update(&rx);
    let k = Animation::default().curve.at(0.5) as f32;
    assert!((faded(&updates[0]).1 - 0.5 * k).abs() < 1e-6);
    answer(&mut p, batch, updates, moved(1), mid);
    // Focused mid-way: the frames from then on fade it to its new alpha (the
    // bridge sets that only with its reset).
    p.rest([B], only_b(Rest::At(1.0)));
    assert_eq!(shows(&update(&rx).1), [(B.0, Show::Opacity { alpha: 1.0 })]);
    p.frame(
        t0 + ms(600),
        None,
        |id| w.window(id).map(|w| w.frame),
        &mut (),
    );
    let (_, updates, _) = update(&rx);
    let k = Animation::default().curve.at(0.75) as f32;
    assert!((faded(&updates[0]).1 - k).abs() < 1e-6);
}

#[test]
fn a_window_moved_back_into_its_corner_as_it_slides_out_is_shown_where_its_slide_has_it() {
    let (mut p, rx) = animated();
    let t0 = Instant::now();
    p.slide(A, slides(true).0);
    place(&mut p, &on_display(&[(A, RIGHT)]), &[target(A, CORNER)], t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    // Its app moved it within its corner: it goes back, still shown on its way
    // out, though the move takes its transform along.
    let lifted = Rect::new(1099.0, 468.0, 500.0, 400.0);
    let later = t0 + schedule::SETTLE + ms(100);
    place(
        &mut p,
        &on_display(&[(A, lifted)]),
        &[target(A, CORNER)],
        later,
    );
    let (_, updates, _) = update(&rx);
    assert_eq!(updates[0].move_to, origin(CORNER));
    let k = Animation::default().curve.at(0.75);
    let (r, alpha) = faded(&updates[0]);
    assert!((r.origin.x - (RIGHT.origin.x - 1100.0 * k)).abs() < 1e-6);
    assert!((alpha - (1.0 - k as f32)).abs() < 1e-6);
}

#[test]
fn slides_start_only_with_room_for_their_companions() {
    let (mut p, rx) = animated();
    p.resets
        .extend((0..MAX_SHOWN as u32 - 3).map(|i| WindowId(5000 + i)));
    let (outgoing, _) = slides(false);
    p.slide(A, outgoing);
    p.slide(B, outgoing);
    let w = on_display(&[(A, LEFT), (B, RIGHT)]);
    place(
        &mut p,
        &w,
        &[target(A, CORNER), target(B, CORNER)],
        Instant::now(),
    );
    let (_, updates, _) = update(&rx);
    assert_eq!(updates.len(), 2);
    assert_eq!(p.motions.len(), 1, "room for one window and its companion");
}

#[test]
fn switching_back_mid_way_slides_in_again_from_the_side() {
    let (mut p, rx) = animated();
    let t0 = Instant::now();
    let (outgoing, _) = slides(false);
    p.slide(A, outgoing);
    place(&mut p, &on_display(&[(A, RIGHT)]), &[target(A, CORNER)], t0);
    let (batch, updates, _) = update(&rx);
    assert_eq!(shown(&updates[0]), RIGHT);
    answer(&mut p, batch, updates, moved(1), t0);
    p.slide(
        A,
        Slide {
            offset: Point { x: -1100.0, y: 0.0 },
            incoming: true,
            ..outgoing
        },
    );
    place(
        &mut p,
        &on_display(&[(A, CORNER)]),
        &[target(A, RIGHT)],
        t0 + ms(300),
    );
    let (_, updates, _) = update(&rx);
    assert_eq!(updates[0].move_to, origin(RIGHT));
    assert_eq!(shown(&updates[0]), by(RIGHT, -1100.0));
    assert_eq!(p.motions[&A].motion.target(), RIGHT);
    assert!(!p.motions[&A].outgoing());
}

#[test]
fn a_slide_that_changes_nothing_shown_places_at_once() {
    let (mut p, rx) = animated();
    let t0 = Instant::now();
    p.fades = false;
    let (outgoing, incoming) = slides(true);
    p.slide(
        A,
        Slide {
            offset: Point { x: 0.0, y: 0.0 },
            ..outgoing
        },
    );
    p.slide(B, incoming);
    let w = on_display(&[(A, RIGHT), (B, CORNER)]);
    place(&mut p, &w, &[target(A, CORNER), target(B, LEFT)], t0);
    let (_, updates, _) = update(&rx);
    assert_eq!(updates[0].show, Show::Keep);
    assert_eq!(shown(&updates[1]), by(LEFT, 1100.0));
    assert!(!p.motions.contains_key(&A));
    assert_eq!(p.motions[&B].alpha(t0), None);
}

#[test]
fn a_companion_settled_while_its_window_moves_again_is_left_to_the_motion() {
    let (mut p, _rx) = animated();
    let t0 = Instant::now();
    p.settling.insert(A, RING);
    p.motions
        .insert(A, Moving::new(Motion::new(FULL, RIGHT, t0)));
    p.companion_settled(A);
    assert!(p.resets.is_empty());
    assert_eq!(p.companions.get(&A), Some(&RING));
}

#[test]
fn a_fade_sends_only_the_frames_that_change_its_8_bit_alpha() {
    let (mut p, rx) = animated();
    let fade = Animation {
        duration: ms(800),
        ..Animation::default()
    };
    p.set_switch_fade(Some(fade));
    let t0 = Instant::now();
    p.rest_at([B], |_| Rest::At(0.95), t0);
    let step = |a: f32| (a * 255.0).round() as u8;
    let mut sent = Vec::new();
    let mut frames = 0;
    let mut at = t0;
    while p.animating() {
        p.frame(at, None, |_| None, &mut ());
        frames += 1;
        if let Ok(Request::Update { batch, updates, .. }) = rx.try_recv() {
            let [(w, Show::Opacity { alpha })] = shows(&updates)[..] else {
                panic!("{updates:?}");
            };
            assert_eq!(w, B.0);
            sent.push(alpha);
            answer(&mut p, batch, updates, moved(1), at);
        }
        at += ms(8);
        assert!(frames < 200, "the fade ends");
    }
    assert!(frames > 100, "{frames} frames");
    assert_eq!(sent.last(), Some(&0.95), "lands on its alpha");
    assert_eq!(p.opacity(B), 0.95);
    // The first frame, one per step down to 242, and the end.
    let steps: Vec<u8> = sent.iter().map(|&a| step(a)).collect();
    assert!(sent.len() <= 15, "{} sent: {steps:?}", sent.len());
    for pair in steps[..steps.len() - 1].windows(2) {
        assert_ne!(pair[0], pair[1], "{steps:?}");
    }
}
