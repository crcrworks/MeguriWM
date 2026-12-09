//! `meguriwm.resize.scale`, `meguriwm.resize.drag_outline` and
//! `meguriwm.resize.live`: a resize shown scaled as without clips, or by its border
//! alone, or resized in place at every step of its drag, and a live change between
//! them, while the bridge keeps the clips its viewports and cameras want
//! (`docs/design/non-stretch-resize.md`).

use super::clip::{frame_at, on_way, still};
use super::*;
use crate::cover::Reply as Cover;
use crate::place::stand_in::{PICTURE_PATIENCE, SEEN_FRAMES};

const PLATE: u32 = 800;

#[test]
fn live_resize_resizes_the_window_at_each_drag_step_without_a_proxy() {
    let (mut p, rx) = on_way();
    p.set_live_resize(true);
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();

    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    // The step went to the app as a resize, at its own size: nothing is shown
    // elsewhere, clipped, outlined or pictured, and the bridge is sent nothing.
    assert_eq!(p.resizes, [(A, LEFT)]);
    assert!(p.held.is_empty(), "not held: the window resizes itself");
    assert!(p.episodes.is_empty(), "no clip");
    assert!(
        p.stand_ins.stand(A).is_none() && p.stand_ins.plate(A).is_none(),
        "no stand-in nor plate"
    );
    assert!(rx.try_recv().is_err(), "the bridge shows nothing");

    pass(&mut p, &w, &[target(A, RIGHT)], Follow::Drag, t0 + ms(7));
    assert_eq!(p.resizes, [(A, LEFT), (A, RIGHT)]);
    assert!(p.held.is_empty() && p.episodes.is_empty());
    assert!(rx.try_recv().is_err());

    // Let go of: the last step goes the same way, without a motion or a held window.
    pass(
        &mut p,
        &w,
        &[target(A, RIGHT)],
        Follow::Release,
        t0 + ms(14),
    );
    assert_eq!(p.resizes, [(A, LEFT), (A, RIGHT)]);
    assert!(p.motions.is_empty() && p.held.is_empty() && p.episodes.is_empty());
    assert!(rx.try_recv().is_err());
}

#[test]
fn live_resize_stops_deferring_a_growth_behind_its_plate() {
    // Growing without motions otherwise waits for the window's plate, so that the
    // content is not seen stretching. Live, the app is given the size at once.
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, FULL)], Follow::Drag, t0);
    assert!(p.episodes.contains_key(&A), "clipped by default");
    let before = p.take_cover_ops().len();
    assert_eq!(before, 1, "its plate");
    p.set_live_resize(true);

    pass(&mut p, &w, &[target(A, FULL)], Follow::Drag, t0 + ms(7));
    assert!(p.episodes.is_empty() && p.held.is_empty());
    assert!(p.stand_ins.plate(A).is_none(), "its plate goes with it");
    // Its episode is dropped where it was shown clipped: a reset puts it back at its
    // own frame, so that nothing of the clip is left behind.
    assert_eq!(p.resets, [A]);
    assert_eq!(p.resizes, [(A, FULL)]);
    assert!(rx.try_recv().is_err());
}

#[test]
fn turning_live_off_lets_the_drag_be_shown_by_a_proxy_again() {
    let (mut p, rx) = on_way();
    p.set_live_resize(true);
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    assert!(p.held.is_empty() && p.episodes.is_empty());
    assert_eq!(p.resizes, [(A, LEFT)]);

    p.set_live_resize(false);
    pass(&mut p, &w, &[target(A, RIGHT)], Follow::Drag, t0 + ms(7));
    // Clipped again, from where the window is: nothing of the live steps is left.
    assert!(p.episodes.contains_key(&A));
    assert!(!p.held[&A].outline);
    assert_eq!(p.resizes, [(A, LEFT)], "held while the drag goes on");
    assert!(rx.try_recv().is_err());
}

#[test]
fn live_wins_over_a_drag_outline_and_scaled_resizes() {
    // Both decide how a drag is shown; live takes the window itself, so neither the
    // outline (which needs a clip) nor the scaled cover applies.
    let (p, _rx) = on_way();
    let mut p = p.with_scaled_resizes(true).with_outline(true);
    p.set_live_resize(true);
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, RIGHT)], Follow::Drag, t0);
    assert!(p.held.is_empty() && p.episodes.is_empty());
    assert!(
        p.stand_ins.stand(A).is_none(),
        "no stand-in either: the app resizes the window as it is"
    );
    assert_eq!(p.resizes, [(A, RIGHT)]);
}

#[test]
fn a_live_drag_moves_the_neighbour_that_only_shifts_instead_of_swallowing_it() {
    // The drag resizes A; B only shifts into what A gives up, so its app is told
    // nothing, and it is moved as any other window. A live pass used to take every
    // order there and `resize` it, which tells an app nothing for a move: B vanished
    // while the schedule counted it as sent. Without a display link the pass places
    // its windows itself (`Placer::place`), the other path the orders go by.
    let (mut p, rx) = placer(None);
    p.set_live_resize(true);
    p.enable_covers();
    let w = world(&[(A, LEFT), (B, RIGHT)]);
    let t0 = Instant::now();
    let shifts = by(RIGHT, 100.0);
    pass(
        &mut p,
        &w,
        &[target(A, FULL), target(B, shifts)],
        Follow::Drag,
        t0,
    );
    assert_eq!(p.resizes, [(A, FULL)], "only A is resized");
    // B's move goes out as any other, to where the layout has it.
    let Ok(Request::Move { moves, .. }) = rx.try_recv() else {
        panic!("B's move did not go out");
    };
    assert_eq!(
        moves,
        [Move {
            window: B.0,
            x: shifts.origin.x,
            y: shifts.origin.y
        }]
    );
}

#[test]
fn a_live_drag_shows_a_neighbour_that_only_shifts_with_motions() {
    // The same with motions, through `Placer::animate`: B goes on its way as any
    // window, not swallowed, and A alone is resized.
    let (mut p, rx) = on_way();
    p.set_live_resize(true);
    let w = world(&[(A, LEFT), (B, RIGHT)]);
    let t0 = Instant::now();
    let shifts = by(RIGHT, 100.0);
    pass(
        &mut p,
        &w,
        &[target(A, FULL), target(B, shifts)],
        Follow::Drag,
        t0,
    );
    assert_eq!(p.resizes, [(A, FULL)]);
    let seen = tick(&mut p, &rx, t0, |id| w.window(id).map(|w| w.frame));
    assert!(seen.iter().any(|(window, _)| *window == B.0), "{seen:?}");
    assert!(!seen.iter().any(|(window, _)| *window == A.0), "{seen:?}");
}

#[test]
fn a_live_drag_drops_a_pass_held_back_for_a_plate() {
    // A pass without motions is held back for the plate of a window it grows. A live
    // drag starting while it waits takes the window over: the held-back orders are
    // dropped, and nothing of their episodes or plates is left behind.
    let (mut p, rx) = still();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, FULL)], t0);
    assert!(rx.try_recv().is_err(), "held back for its plate");
    assert_eq!(p.deferred.len(), 1);
    assert_eq!(p.early, HashSet::from([A]));
    assert!(p.deferred_deadline().is_some());
    p.take_cover_ops();

    p.set_live_resize(true);
    pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t0 + ms(7));
    assert!(p.deferred.is_empty() && p.early.is_empty());
    assert!(p.episodes.is_empty() && p.stand_ins.plate(A).is_none());
    assert!(p.deferred_deadline().is_none(), "no plate is waited for");
    assert_eq!(p.resizes, [(A, NARROW)], "resized in place");
}

#[test]
fn after_a_live_drag_a_pass_that_grows_a_window_is_held_back_for_its_plate_again() {
    let (mut p, rx) = still();
    p.set_live_resize(true);
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    assert_eq!(p.resizes, [(A, LEFT)]);
    // Let go of: the last step still resizes it in place.
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Release, t0 + ms(7));
    assert_eq!(p.resizes, [(A, LEFT)]);
    assert!(rx.try_recv().is_err());

    // A pass without a drag grows it: as ever, it waits for the window's plate.
    let w = world(&[(A, LEFT)]);
    let t1 = t0 + ms(14);
    place(&mut p, &w, &[target(A, FULL)], t1);
    assert!(rx.try_recv().is_err(), "held back for its plate");
    assert_eq!(p.deferred.len(), 1);
    let ops = p.take_cover_ops();
    let ask = ops
        .iter()
        .find_map(|op| match op {
            Op::Make { id, ask, .. } if *id == A => Some(*ask),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no stand-in asked: {ops:?}"));
    // Its stand-in is pictured and made, and it has a plate under it.
    p.cover_reply(Cover::Pictured {
        id: A,
        ask,
        radius: None,
    });
    p.cover_reply(Cover::Made {
        id: A,
        ask,
        stand_in: STAND_IN,
        checks: true,
    });
    p.cover_reply(Cover::Plated {
        id: A,
        ask,
        plate: Some(PLATE),
    });
    let mut t = t1;
    for _ in 0..=SEEN_FRAMES {
        frame_at(&mut p, &rx, t, |_| Some(LEFT));
        t += ms(7);
    }
    assert!(p.due(t), "its plate is seen: the pass goes");
    place(&mut p, &w, &[target(A, FULL)], t);
    let (batch, updates, _) = update(&rx);
    assert_eq!(shown(of(&updates, A)), FULL);
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t);
    assert_eq!(p.resizes, [(A, LEFT), (A, FULL)]);
    assert!(p.deferred.is_empty() && p.early.is_empty());
}

#[test]
fn a_live_drag_does_not_pause_to_resize_a_window() {
    // The drag's pause is the clipped path's way of resizing once it stops; live
    // resizes at every step, so it holds nothing to pause.
    let (mut p, _rx) = on_way();
    p.set_live_resize(true);
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    assert!(p.held.values().all(|h| !h.pauses()), "nothing to pause");
    // A pause would show at DRAG_IDLE at the latest; live never records one.
    assert!(p.paused.is_empty());
    place(&mut p, &w, &[target(A, LEFT)], t0 + DRAG_IDLE * 2);
    assert!(p.paused.is_empty());
}

#[test]
fn scaled_resizes_show_a_drag_waiting_for_its_picture_again() {
    let (p, rx) = on_way();
    // The bridge can clip; the config asks for scaled resizes instead.
    let mut p = p.with_scaled_resizes(true);
    p.enable_covers();
    assert!(
        p.caps.can_clip,
        "the bridge still clips viewports and cameras"
    );
    assert!(!p.clips_resizes());
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    assert!(p.episodes.is_empty(), "no episode: it is shown scaled");
    assert!(!p.held[&A].outline);
    assert!(
        p.stand_ins.picturing(t0),
        "held where it was until its picture comes"
    );
    // Past the patience, shown scaled onto its target, cut nowhere.
    let seen = frame_at(&mut p, &rx, t0 + PICTURE_PATIENCE, |_| Some(FULL));
    let a = of(&seen, A);
    assert_eq!(
        (a.show, a.fit, a.clip),
        (show_at(LEFT), Fit::Scale, Clip::Keep)
    );
}

#[test]
fn turning_scaling_on_drops_the_clips_of_a_drag_going_on() {
    let (mut p, rx) = on_way();
    p.enable_covers();
    let w = world(&[(A, LEFT)]);
    let t0 = Instant::now();
    // Growing: clipped, it asks for its plate.
    pass(&mut p, &w, &[target(A, FULL)], Follow::Drag, t0);
    assert!(p.episodes.contains_key(&A), "clipped by default");
    let ask = p.take_cover_ops().len();
    assert_eq!(ask, 1, "its plate");
    assert_eq!(p.stand_ins.stand(A), None, "a drag pictures nothing yet");

    // A frame with the episode still there shows it held where the drag has it.
    let seen = frame_at(&mut p, &rx, t0 + ms(7), |_| Some(LEFT));
    assert_eq!(shows(&seen), [(A.0, show_at(FULL))]);
    assert_eq!(p.held[&A].shown.map(|(r, ..)| r), Some(FULL));

    p.set_scale_resizes(true);
    assert!(p.episodes.is_empty());
    assert_eq!(
        p.stand_ins.plate(A),
        None,
        "its plate goes with its episode"
    );
    // The next frame resets it, so that it is shown as a scaled resize is.
    assert_eq!(p.resets, [A]);
    // Its episode goes before the reset is sent (`end_episodes`), so the frame cannot
    // tell by it that the window was shown clipped: `shown` is cleared with the
    // episode, otherwise the reset would leave it at its own frame for good.
    assert_eq!(p.held[&A].shown, None);
    // Dropped from its episode, it is shown again where the drag has it: a reset puts
    // it back at its own frame, so the frame that sends the reset does not also show
    // it (the reset would come after it), and the frame after shows it again.
    let seen = frame_at(&mut p, &rx, t0 + ms(14), |_| Some(LEFT));
    assert_eq!(shows(&seen), [(A.0, Show::Reset)]);
    let seen = frame_at(&mut p, &rx, t0 + ms(21), |_| Some(LEFT));
    assert_eq!(
        shows(&seen),
        [(A.0, show_at(FULL))],
        "shown again where the drag has it"
    );
    assert_eq!(p.held[&A].shown.map(|(r, ..)| r), Some(FULL));
}

#[test]
fn a_scaled_drag_is_held_and_shown_scaled_after_its_picture() {
    let (mut p, rx) = on_way();
    p.set_scale_resizes(true);
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, LEFT)], Follow::Drag, t0);
    assert!(p.episodes.is_empty() && p.held.contains_key(&A));
    assert!(frame_at(&mut p, &rx, t0, |_| Some(FULL)).is_empty());
    let seen = frame_at(&mut p, &rx, t0 + PICTURE_PATIENCE, |_| Some(FULL));
    let a = of(&seen, A);
    assert_eq!(
        (a.show, a.fit, a.clip),
        (show_at(LEFT), Fit::Scale, Clip::Keep)
    );
}

#[test]
fn turning_scaling_off_lets_the_next_resize_be_clipped() {
    // No covers: the scaled cover of the first pass would keep the window scaled.
    let (mut p, _rx) = on_way();
    p.set_scale_resizes(true);
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    place(&mut p, &w, &[target(A, NARROW)], t0);
    assert!(p.episodes.is_empty(), "scaled so far");
    p.set_scale_resizes(false);
    pass(&mut p, &w, &[target(A, RIGHT)], Follow::Drag, t0 + ms(7));
    assert!(p.episodes.contains_key(&A), "clipped again");
}

#[test]
fn an_outlined_drag_asks_for_no_clip_even_with_scaled_resizes() {
    let (p, _rx) = on_way();
    // An outline is drawn by the window staying where it is, which needs the episode's
    // clip: a placer showing resizes scaled draws no outline.
    let mut p = p.with_scaled_resizes(true).with_outline(true);
    p.enable_covers();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, RIGHT)], Follow::Drag, t0);
    assert!(!p.held[&A].outline, "no clip, no outline");
    assert!(p.episodes.is_empty());
}

#[test]
fn a_drag_outline_turned_on_leaves_the_drag_going_on_as_it_was() {
    let (mut p, _rx) = on_way();
    let w = world(&[(A, FULL)]);
    let t0 = Instant::now();
    pass(&mut p, &w, &[target(A, RIGHT)], Follow::Drag, t0);
    assert!(p.episodes.contains_key(&A), "clipped, the way it began");
    // The flag takes the next drag (the one that holds the window anew), not this one:
    // a drag shown by its border alone never shows it, and would leave it there.
    p.set_drag_outline(true);
    pass(&mut p, &w, &[target(A, NARROW)], Follow::Drag, t0 + ms(7));
    assert!(!p.held[&A].outline && p.episodes.contains_key(&A));
}
