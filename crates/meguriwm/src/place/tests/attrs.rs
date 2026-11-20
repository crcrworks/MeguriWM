//! Sublevels, alphas, shadows, ordering groups and raises: sent only as they change,
//! not asked again once refused, and forgotten with the connection.

use super::*;

/// What A and B want; any other window, `other`.
fn both<T: Copy>(a: T, b: T, other: T) -> impl Fn(WindowId) -> T {
    move |id| match id {
        A => a,
        B => b,
        _ => other,
    }
}

fn only<T: Copy>(w: WindowId, want: T, other: T) -> impl Fn(WindowId) -> T {
    move |id| if id == w { want } else { other }
}

fn alpha(alpha: f32) -> Show {
    Show::Opacity { alpha }
}

fn layered(u: &[WindowUpdate]) -> Vec<(u32, Show, Option<i32>)> {
    u.iter().map(|u| (u.window, u.show, u.sublevel)).collect()
}

#[test]
fn windows_get_the_sublevels_they_want_with_their_companions() {
    let (mut p, rx) = animated();
    let rings = Rings::default();
    let both = |a, b| both(a, b, Want::Release);
    let only = |w, want| only(w, want, Want::Release);
    let over_a = |s| (RING, Show::Over { window: A.0 }, Some(s));
    p.layer([A, B], both(Want::Layer(-20), Want::Layer(0)), &rings);
    let (_, updates, verify) = update(&rx);
    assert!(!verify);
    assert_eq!(
        layered(&updates),
        [(A.0, Show::Keep, Some(-20)), over_a(-20)]
    );
    assert_eq!((p.sublevel(A), p.sublevel(B)), (-20, 0));
    p.layer([A, B], both(Want::Layer(-20), Want::Layer(0)), &rings);
    assert!(rx.try_recv().is_err());
    p.layer([B], both(Want::Keep, Want::Layer(0)), &rings);
    assert!(rx.try_recv().is_err());
    assert_eq!(p.sublevel(A), -20);
    p.layer([A, B], both(Want::Layer(0), Want::Layer(3)), &rings);
    assert_eq!(
        layered(&update(&rx).1),
        [
            (A.0, Show::Keep, Some(0)),
            over_a(0),
            (B.0, Show::Keep, Some(3))
        ]
    );
    p.layer([A], only(A, Want::Layer(0)), &rings);
    assert_eq!(layered(&update(&rx).1), [(B.0, Show::Keep, Some(0))]);
    // A, released, goes without its companion, which goes with it.
    p.layer([A], only(A, Want::Layer(-20)), &rings);
    update(&rx);
    p.layer([], only(B, Want::Release), &rings);
    assert_eq!(layered(&update(&rx).1), [(A.0, Show::Keep, Some(0))]);
    // Refused, not asked again until the processes in scope change.
    p.layer([B], only(B, Want::Layer(3)), &rings);
    answer_all(&mut p, &rx, Some(MoveStatus::Refused));
    assert_eq!(p.sublevel(B), 0);
    p.layer([B], only(B, Want::Layer(3)), &rings);
    assert!(rx.try_recv().is_err());
    p.apply(
        placing(&world(&[]), &[], &[10, 11], &(), Instant::now(), None),
        &mut Vec::new(),
    );
    assert!(matches!(rx.try_recv(), Ok(Request::Manage(_))));
    p.layer([B], only(B, Want::Layer(3)), &rings);
    answer_all(&mut p, &rx, Some(MoveStatus::Moved));
    assert_eq!(p.sublevel(B), 3);
    // The connection gone gave every window 0 back.
    p.layer([A, B], both(Want::Layer(-20), Want::Layer(3)), &rings);
    update(&rx);
    p.went_down();
    assert_eq!(p.sublevel(A), 0);
    p.up = true;
    let all = [
        (A.0, Show::Keep, Some(-20)),
        over_a(-20),
        (B.0, Show::Keep, Some(3)),
    ];
    p.layer([A, B], both(Want::Layer(-20), Want::Layer(3)), &rings);
    assert_eq!(layered(&update(&rx).1), all);
    // So does a new connection, even if the old one was not seen going down
    // (a manage that failed has no answer).
    p.reply(Reply::Up, &HashMap::new(), Instant::now(), &mut Vec::new());
    assert_eq!((p.sublevel(A), p.sublevel(B)), (0, 0));
    p.layer([A, B], both(Want::Layer(-20), Want::Layer(3)), &rings);
    assert_eq!(layered(&update(&rx).1), all);
    // A sublevel the bridge could not send (the connection went down) is a
    // connection gone: nothing more goes until it is back.
    p.layer([A], only(A, Want::Layer(0)), &rings);
    answer_all(&mut p, &rx, None);
    assert!(!p.layers());
    p.layer([A], only(A, Want::Layer(-20)), &rings);
    assert!(rx.try_recv().is_err());
    p.reply(Reply::Up, &HashMap::new(), Instant::now(), &mut Vec::new());
    p.layers = false;
    p.layer([A], only(A, Want::Layer(0)), &rings);
    assert!(rx.try_recv().is_err());
}

#[test]
fn windows_rest_at_the_alphas_they_want() {
    let (mut p, rx) = animated();
    let both = |a, b| both(a, b, Rest::Release);
    let only = |w, rest| only(w, rest, Rest::Release);
    let rested = |rx: &mpsc::Receiver<Request>| shows(&update(rx).1);
    p.rest([A, B], both(Rest::At(1.0), Rest::At(0.8)));
    let (_, updates, verify) = update(&rx);
    assert!(!verify);
    assert_eq!(shows(&updates), [(B.0, alpha(0.8))]);
    assert_eq!((p.opacity(A), p.opacity(B)), (1.0, 0.8));
    p.rest([A, B], both(Rest::At(1.0), Rest::At(0.8)));
    assert!(rx.try_recv().is_err(), "nothing changed");
    p.rest([A, B], both(Rest::At(0.8), Rest::At(1.0)));
    assert_eq!(rested(&rx), [(A.0, alpha(0.8)), (B.0, alpha(1.0))]);
    p.rest([B], both(Rest::Keep, Rest::At(1.0)));
    assert!(rx.try_recv().is_err());
    assert_eq!(p.opacity(A), 0.8);
    p.rest([B], only(B, Rest::At(1.0)));
    assert_eq!(rested(&rx), [(A.0, alpha(1.0))], "released");
    // Refused, not asked again while wanted.
    p.rest([B], only(B, Rest::At(0.5)));
    answer_all(&mut p, &rx, Some(MoveStatus::Refused));
    assert_eq!(p.opacity(B), 1.0);
    p.rest([B], only(B, Rest::At(0.5)));
    assert!(rx.try_recv().is_err());
    // Wanting 1, it is sent 1: the bridge kept whatever it had.
    p.rest([B], only(B, Rest::At(1.0)));
    assert_eq!(rested(&rx), [(B.0, alpha(1.0))]);
    p.rest([B], only(B, Rest::At(0.5)));
    assert_eq!(rested(&rx), [(B.0, alpha(0.5))], "wanting 1 asks again");
    // Refused a change, B keeps the alpha it had (0.5): wanting 1, it gets 1,
    // though 1 is what is known of it.
    p.rest([B], only(B, Rest::At(0.7)));
    answer_all(&mut p, &rx, Some(MoveStatus::Refused));
    assert_eq!(p.opacity(B), 1.0);
    p.rest([B], only(B, Rest::At(1.0)));
    assert_eq!(rested(&rx), [(B.0, alpha(1.0))]);
    p.rest([B], only(B, Rest::At(1.0)));
    assert!(rx.try_recv().is_err(), "known again");
    p.rest([B], only(B, Rest::At(0.7)));
    answer_all(&mut p, &rx, Some(MoveStatus::Refused));
    p.rest([], only(A, Rest::At(1.0)));
    assert_eq!(rested(&rx), [(B.0, alpha(1.0))], "unknown, released");
    p.rest([B], only(B, Rest::At(f32::NAN)));
    assert!(rx.try_recv().is_err());
    p.rest([B], only(B, Rest::At(0.5)));
    update(&rx);
    p.went_down();
    assert_eq!(p.opacity(B), 1.0);
    p.rest([B], only(B, Rest::At(0.5)));
    assert!(rx.try_recv().is_err(), "not while it is down");
    p.reply(Reply::Up, &HashMap::new(), Instant::now(), &mut Vec::new());
    // Back, maybe to a Dock started again: every window goes once, 1 too.
    p.rest([A, B], both(Rest::At(1.0), Rest::At(0.5)));
    assert_eq!(rested(&rx), [(A.0, alpha(1.0)), (B.0, alpha(0.5))]);
    p.rest([A, B], both(Rest::At(1.0), Rest::At(0.5)));
    assert!(rx.try_recv().is_err(), "once");
    p.fades = false;
    p.rest([B], only(B, Rest::At(0.4)));
    assert!(rx.try_recv().is_err());
}

#[test]
fn a_window_fades_to_a_new_alpha_to_rest_at() {
    let (mut p, rx) = animated();
    p.set_switch_fade(Some(Animation::default()));
    let only = |rest| only(B, rest, Rest::Release);
    let none = |_: WindowId| None;
    let t0 = Instant::now();
    let k = |t: f64| Animation::default().curve.at(t) as f32;
    let alpha_of = |updates: &[WindowUpdate]| match shows(updates)[..] {
        [(w, Show::Opacity { alpha })] if w == B.0 => alpha,
        ref other => panic!("{other:?} is not one alpha of B"),
    };
    let frame = |p: &mut Placer, at| {
        p.frame(at, None, none, &mut ());
        let (batch, updates, _) = update(&rx);
        let alpha = alpha_of(&updates);
        answer(p, batch, updates, moved(1), at);
        alpha
    };
    p.rest_at([B], only(Rest::At(0.5)), t0);
    assert!(p.animating(), "the frames send it");
    let mid = 1.0 - 0.5 * k(0.5);
    assert!((frame(&mut p, t0 + ms(400)) - mid).abs() < 1e-6);
    assert!((p.opacity(B) - mid).abs() < 1e-6);
    // Turned back mid-way: from where it is.
    p.rest_at([B], only(Rest::At(0.5)), t0 + ms(400));
    p.rest_at([B], only(Rest::At(1.0)), t0 + ms(400));
    let back = mid + (1.0 - mid) * k(0.5);
    assert!((frame(&mut p, t0 + ms(800)) - back).abs() < 1e-6);
    assert_eq!(frame(&mut p, t0 + ms(1200)), 1.0);
    assert!(!p.animating() && p.opacity(B) == 1.0);
    p.rest_at([B], only(Rest::At(0.5)), t0 + ms(1200));
    frame(&mut p, t0 + ms(1600));
    // Released, and without animations: at once.
    p.rest_at([B], |_| Rest::Release, t0 + ms(1600));
    assert_eq!(alpha_of(&update(&rx).1), 1.0);
    assert!(!p.animating());
    p.stop_animating();
    p.rest_at([B], only(Rest::At(0.5)), t0 + ms(1600));
    assert_eq!(alpha_of(&update(&rx).1), 0.5);
}

#[test]
fn a_window_that_goes_away_keeps_its_last_alpha_until_it_returns() {
    let (mut p, rx) = animated();
    p.set_switch_fade(Some(Animation::default()));
    let t0 = Instant::now();
    let mid = t0 + ms(400);
    p.rest_at([B], |_| Rest::At(0.5), t0);
    tick(&mut p, &rx, mid, |_| None);
    let alpha = p.opacity(B);
    assert!(alpha > 0.5 && alpha < 1.0);

    p.rest_at([], |_| Rest::Keep, mid);
    let back = t0 + ms(1200);
    p.frame(back, None, |_| None, &mut ());
    assert!(rx.try_recv().is_err());
    assert!(!p.animating());
    assert_eq!(p.opacity(B), alpha);

    p.rest_at([B], |_| Rest::At(0.5), back);
    assert_eq!(
        tick(&mut p, &rx, back, |_| None),
        [(B.0, Show::Opacity { alpha })]
    );
    p.frame(back + ms(800), None, |_| None, &mut ());
    assert_eq!(shows(&update(&rx).1), [(B.0, Show::Opacity { alpha: 0.5 })]);
}

#[test]
fn windows_go_without_their_shadow_as_they_want() {
    let (mut p, rx) = animated();
    let off = Show::Shadow { shown: false };
    let on = Show::Shadow { shown: true };
    let both = |a, b| both(a, b, Shadow::On);
    let shadows = |rx: &mpsc::Receiver<Request>| shows(&update(rx).1);
    p.shade([A, B], both(Shadow::On, Shadow::On));
    assert!(rx.try_recv().is_err());
    p.shade([A, B], both(Shadow::On, Shadow::Off));
    let (_, updates, verify) = update(&rx);
    assert!(!verify);
    assert_eq!(shows(&updates), [(B.0, off)]);
    p.shade([A, B], both(Shadow::On, Shadow::Off));
    assert!(rx.try_recv().is_err(), "nothing changed");
    p.shade([A, B], both(Shadow::Off, Shadow::On));
    assert_eq!(shadows(&rx), [(A.0, off), (B.0, on)]);
    p.shade([B], both(Shadow::Keep, Shadow::On));
    assert!(rx.try_recv().is_err());
    p.shade([B], both(Shadow::On, Shadow::On));
    assert_eq!(shadows(&rx), [(A.0, on)]);
    // Refused or failed, not asked again until wanted back; never taken, nothing
    // goes back.
    for status in [MoveStatus::Refused, MoveStatus::Failed(1000)] {
        p.shade([B], both(Shadow::On, Shadow::Off));
        answer_all(&mut p, &rx, Some(status));
        p.shade([B], both(Shadow::On, Shadow::Off));
        assert!(rx.try_recv().is_err(), "not asked again");
        p.shade([B], both(Shadow::On, Shadow::On));
        assert!(rx.try_recv().is_err(), "it has it");
    }
    p.shade([B], both(Shadow::On, Shadow::Off));
    assert_eq!(shadows(&rx), [(B.0, off)]);
    p.went_down();
    p.shade([B], both(Shadow::On, Shadow::Off));
    assert!(rx.try_recv().is_err(), "not while it is down");
    p.reply(Reply::Up, &HashMap::new(), Instant::now(), &mut Vec::new());
    p.shade([A, B], both(Shadow::On, Shadow::Off));
    assert_eq!(shadows(&rx), [(B.0, off)], "asked afresh");
    p.shades = false;
    p.shade([A], both(Shadow::Off, Shadow::Off));
    assert!(rx.try_recv().is_err());
}

#[test]
fn a_raise_brings_the_window_forward_with_its_companion() {
    let (mut p, rx) = animated();
    p.raise(A, Rings::default().companion(A));
    let (batch, updates, verify) = update(&rx);
    assert!(!verify);
    assert_eq!(
        shows(&updates),
        [(A.0, Show::Raise), (RING, Show::Over { window: A.0 })]
    );
    assert!(updates.iter().all(|u| u.move_to.is_none()));
    let statuses = vec![MoveStatus::NotApplied, MoveStatus::Moved];
    let out = answer(&mut p, batch, updates, statuses, Instant::now());
    assert!(out.is_empty() && !p.animating() && p.in_flight.is_empty());
    p.raise(B, None);
    assert_eq!(shows(&update(&rx).1), [(B.0, Show::Raise)]);
    p.raises = false;
    p.raise(A, None);
    assert!(rx.try_recv().is_err());
}

#[test]
fn companions_go_into_their_windows_ordering_groups() {
    let (mut p, rx) = animated();
    p.group(&[(A, RING), (B, RING + 1)]);
    let (batch, updates, verify) = update(&rx);
    assert!(!verify);
    assert_eq!(
        shows(&updates),
        [
            (RING, Show::Group { window: A.0 }),
            (RING + 1, Show::Group { window: B.0 })
        ]
    );
    assert!(
        updates
            .iter()
            .all(|u| u.move_to.is_none() && u.sublevel.is_none())
    );
    let out = answer(&mut p, batch, updates, moved(2), Instant::now());
    assert!(out.is_empty() && p.in_flight.is_empty());
    assert!(!p.group_warned());
    // Not applied: warned of once, unless the window closed meanwhile.
    p.group(&[(A, RING), (B, RING + 1)]);
    let (batch, updates, _) = update(&rx);
    let statuses = vec![MoveStatus::Refused, MoveStatus::Refused];
    answer(&mut p, batch, updates, statuses, Instant::now());
    assert_eq!(
        p.attrs.group_failures(),
        [(A, MoveStatus::Refused), (B, MoveStatus::Refused)]
    );
    p.warn_group_failures(|id| id == B);
    assert!(p.group_warned(), "B is open: warned of");
    assert!(p.attrs.group_failures().is_empty());
    p.group(&[(B, RING + 1)]);
    answer_all(&mut p, &rx, Some(MoveStatus::Refused));
    assert!(
        p.attrs.group_failures().is_empty(),
        "warned once: no more kept"
    );
    let many: Vec<_> = (0..MAX_MOVES as u32 + 1)
        .map(|i| (WindowId(i + 1), RING + i))
        .collect();
    p.group(&many);
    assert_eq!(update(&rx).1.len(), MAX_MOVES);
    assert_eq!(update(&rx).1.len(), 1);
    p.groups = false;
    p.group(&[(A, RING)]);
    assert!(rx.try_recv().is_err());
    p.groups = true;
    p.went_down();
    p.group(&[(A, RING)]);
    assert!(rx.try_recv().is_err());
    assert!(!p.take_regroup());
    p.reply(Reply::Up, &HashMap::new(), Instant::now(), &mut Vec::new());
    assert!(p.take_regroup(), "back: all go again");
    assert!(!p.take_regroup());
}
