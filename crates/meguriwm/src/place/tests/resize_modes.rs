//! `meguriwm.resize.scale` and `meguriwm.resize.drag_outline`: a resize shown scaled
//! as without clips, and a live change between the two ways, while the bridge keeps
//! the clips its viewports and cameras want (`docs/design/non-stretch-resize.md`).

use super::clip::{frame_at, on_way};
use super::*;
use crate::place::stand_in::PICTURE_PATIENCE;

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
