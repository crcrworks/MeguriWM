//! Scrolling workspaces: windows cut to their display's bounds at rest, and the
//! cameras that move whole tapes (`docs/design/scrolling-layout.md`, 3.4 and 3.5).

use super::*;
use meguri_dock::Corners;

const WS: Workspace = Workspace::numbered(1);
const C: WindowId = WindowId(3);
/// The display of [`on_display`].
const DISPLAY: Rect = Rect::new(0.0, 0.0, 1100.0, 500.0);

fn hint(logical: Rect, camera_x: f64, clip: Option<Rect>) -> ScrollHint {
    ScrollHint {
        logical,
        viewport_clip: clip,
        peek_transform: false,
        on_active_tape: true,
        workspace: WS,
        camera_x,
        col_idx: 0,
        tile_idx: 0,
    }
}

/// The camera of [`DISPLAY`], with a display beside it on the right: what shows
/// of its tape is clipped to it.
fn camera(camera_x: f64) -> ScrollingCamera {
    ScrollingCamera {
        adjacent_right: true,
        ..lone_camera(camera_x)
    }
}

/// [`camera`] with no display beside it: nothing of its tape could show elsewhere.
fn lone_camera(camera_x: f64) -> ScrollingCamera {
    ScrollingCamera {
        workspace: WS,
        monitor: meguri_core::Monitor::named("1"),
        display: meguri_core::DisplayId(1),
        bounds: DISPLAY,
        area: DISPLAY,
        work: DISPLAY,
        camera_x,
        camera_range: (0.0, 2000.0),
        active_col: 0,
        active_window: None,
        columns: 3,
        on_active_tape: true,
        adjacent_left: false,
        adjacent_right: false,
    }
}

/// A pass with these tiles and the camera at `cx`: beside another display if the
/// placer clips (what it clips is what the tests look at), alone otherwise (a tape
/// shown across the display's edges).
fn scroll_pass(
    p: &mut Placer,
    w: &World,
    targets: &[Target],
    tiles: &[(WindowId, ScrollHint)],
    cx: f64,
    follow: Follow,
    at: Instant,
) -> Vec<Placed> {
    let cam = if p.caps.can_clip {
        camera(cx)
    } else {
        lone_camera(cx)
    };
    scroll_pass_on(p, w, targets, tiles, cam, follow, at)
}

/// [`scroll_pass`] with that camera.
fn scroll_pass_on(
    p: &mut Placer,
    w: &World,
    targets: &[Target],
    tiles: &[(WindowId, ScrollHint)],
    cam: ScrollingCamera,
    follow: Follow,
    at: Instant,
) -> Vec<Placed> {
    let hints: BTreeMap<WindowId, ScrollHint> = tiles.iter().copied().collect();
    let cameras = [cam];
    let mut out = Vec::new();
    p.apply(
        Placing {
            follow,
            scroll_hints: &hints,
            cameras: &cameras,
            ..placing(w, targets, &[10], &(), at, None)
        },
        &mut out,
    );
    out
}

fn clip_to(r: Rect) -> Clip {
    crate::place::viewport::to(r, 1.0)
}

/// The window and clip of every entry.
fn clips(updates: &[WindowUpdate]) -> Vec<(u32, Show, Clip)> {
    updates.iter().map(|u| (u.window, u.show, u.clip)).collect()
}

fn keep_clip(id: WindowId, clip: Clip) -> (u32, Show, Clip) {
    (id.0, Show::Keep, clip)
}

// --- Episode::clip ----------------------------------------------------------------

fn episode(viewport: Option<Rect>) -> Episode {
    let mut e = Episode::new(LEFT, LEFT.size, FULL, 9.0, 1.0, true);
    e.viewport = viewport;
    e
}

fn cornered(r: Rect, rounded: Corners) -> Clip {
    Clip::To {
        x: r.origin.x,
        y: r.origin.y,
        width: r.size.width,
        height: r.size.height,
        radius: 9.0,
        scale: 1.0,
    }
    .with_corners(rounded)
}

#[test]
fn an_episode_without_a_viewport_clips_with_every_corner_rounded() {
    let r = Rect::new(100.0, 50.0, 400.0, 300.0);
    assert_eq!(episode(None).clip(r), cornered(r, Corners::ALL));
    assert!(matches!(episode(None).clip(r), Clip::To { .. }));
    // Inside the viewport, nothing is cut either.
    assert_eq!(episode(Some(DISPLAY)).clip(r), cornered(r, Corners::ALL));
}

#[test]
fn an_episode_cut_by_its_display_keeps_square_corners_on_the_cut_sides() {
    let e = episode(Some(DISPLAY));
    // Cut on its right: only the left corners are rounded.
    let r = Rect::new(900.0, 50.0, 400.0, 300.0);
    assert_eq!(
        e.clip(r),
        cornered(Rect::new(900.0, 50.0, 200.0, 300.0), Corners::LEFT)
    );
    // Cut on its left: the right ones.
    let r = Rect::new(-100.0, 50.0, 400.0, 300.0);
    assert_eq!(
        e.clip(r),
        cornered(Rect::new(0.0, 50.0, 300.0, 300.0), Corners::RIGHT)
    );
    // Cut on both: none.
    let r = Rect::new(-100.0, 50.0, 1300.0, 300.0);
    assert_eq!(
        e.clip(r),
        cornered(Rect::new(0.0, 50.0, 1100.0, 300.0), Corners::NONE)
    );
    // Cut at its bottom: the top ones; at its top: the bottom ones.
    let r = Rect::new(100.0, 300.0, 400.0, 300.0);
    assert_eq!(
        e.clip(r),
        cornered(Rect::new(100.0, 300.0, 400.0, 200.0), Corners::TOP)
    );
    let r = Rect::new(100.0, -100.0, 400.0, 300.0);
    assert_eq!(
        e.clip(r),
        cornered(Rect::new(100.0, 0.0, 400.0, 200.0), Corners::BOTTOM)
    );
}

#[test]
fn an_episode_off_its_display_is_clipped_to_a_pixel_beside_it() {
    let e = episode(Some(DISPLAY));
    let r = Rect::new(1200.0, 50.0, 400.0, 300.0);
    let Clip::To {
        x,
        y,
        width,
        height,
        ..
    } = e.clip(r)
    else {
        panic!("{:?}", e.clip(r));
    };
    let c = Rect::new(x, y, width, height);
    assert_eq!((c.size.width, c.size.height), (1.0, 1.0));
    assert!(!c.intersects(&r), "nothing of the window shows");
}

#[test]
fn the_stand_in_and_plate_of_an_episode_are_cut_as_its_window() {
    let e = episode(Some(DISPLAY));
    let r = Rect::new(900.0, 50.0, 400.0, 300.0);
    let want = cornered(Rect::new(900.0, 50.0, 200.0, 300.0), Corners::LEFT);
    assert_eq!(e.window(A, r, None, None, None).clip, want);
    assert_eq!(e.stand_in(STAND_IN, r, show_at(r), None).clip, want);
    assert_eq!(e.plate(STAND_IN + 1, r, show_at(r), None).clip, want);
}

// --- Viewport clips ---------------------------------------------------------------

/// A at RIGHT, cut by the display's bounds.
const PEEK: Rect = Rect::new(800.0, 0.0, 500.0, 400.0);

#[test]
fn without_animations_a_peeking_window_is_clipped_and_released_once_visible() {
    let (p, rx) = placer(None);
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, PEEK)]);
    let t0 = Instant::now();
    let tiles = [(A, hint(PEEK, 0.0, Some(DISPLAY)))];
    scroll_pass(&mut p, &w, &[target(A, PEEK)], &tiles, 0.0, Follow::No, t0);
    let (batch, updates, _) = update(&rx);
    assert_eq!(clips(&updates), [keep_clip(A, clip_to(DISPLAY))]);
    assert_eq!(p.viewport_wanted(A), Some(DISPLAY));
    answer(&mut p, batch, updates, moved(1), t0);
    // Nothing more while it stays so.
    scroll_pass(&mut p, &w, &[target(A, PEEK)], &tiles, 0.0, Follow::No, t0);
    assert!(rx.try_recv().is_err());
    // In full view now: released.
    let tiles = [(A, hint(PEEK, 0.0, None))];
    scroll_pass(&mut p, &w, &[target(A, PEEK)], &tiles, 0.0, Follow::No, t0);
    let (_, updates, _) = update(&rx);
    assert_eq!(clips(&updates), [keep_clip(A, Clip::Release)]);
    assert_eq!(p.viewport_wanted(A), None);
}

#[test]
fn a_peeking_window_parked_is_released_at_the_end_of_the_batch_that_parks_it() {
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, PEEK), (B, LEFT)]);
    let t0 = Instant::now();
    let tiles = [(A, hint(PEEK, 0.0, Some(DISPLAY)))];
    scroll_pass(&mut p, &w, &[target(A, PEEK)], &tiles, 0.0, Follow::No, t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, moved(1), t0);
    // Offscreen: parked in the corner, the clip released after its move.
    let tiles = [(A, hint(PEEK, 0.0, None))];
    let t = [target(A, CORNER), target(B, RIGHT)];
    scroll_pass(&mut p, &w, &t, &tiles, 0.0, Follow::No, t0 + ms(10));
    let (_, updates, _) = update(&rx);
    let last = updates.last().unwrap();
    assert_eq!(
        (last.window, last.show, last.clip),
        keep_clip(A, Clip::Release)
    );
    assert_eq!(updates[0].window, A.0, "the move first");
    assert_eq!(updates[0].move_to, origin(CORNER));
    assert!(
        updates[..updates.len() - 1]
            .iter()
            .all(|u| u.clip != Clip::Release),
        "{updates:?}"
    );
}

#[test]
fn clips_go_again_once_the_bridge_is_back() {
    let (p, rx) = placer(None);
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, PEEK)]);
    let t0 = Instant::now();
    let tiles = [(A, hint(PEEK, 0.0, Some(DISPLAY)))];
    let pass = |p: &mut Placer| {
        scroll_pass(p, &w, &[target(A, PEEK)], &tiles, 0.0, Follow::No, t0);
    };
    pass(&mut p);
    let (batch, updates, _) = update(&rx);
    // Unanswered: the connection went down.
    answer(&mut p, batch, updates, Vec::new(), t0);
    pass(&mut p);
    assert!(rx.try_recv().is_err(), "nothing while it is down");
    p.reply(Reply::Up, &HashMap::new(), t0, &mut Vec::new());
    assert!(p.due(t0), "a pass at once");
    pass(&mut p);
    let (batch, updates, _) = update(&rx);
    assert_eq!(clips(&updates), [keep_clip(A, clip_to(DISPLAY))]);
    answer(&mut p, batch, updates, moved(1), t0);
    // A new connection gave everything back: sent again.
    p.reply(Reply::Up, &HashMap::new(), t0, &mut Vec::new());
    pass(&mut p);
    let (_, updates, _) = update(&rx);
    assert_eq!(clips(&updates), [keep_clip(A, clip_to(DISPLAY))]);
}

#[test]
fn a_clip_refused_is_not_sent_again_for_that_rectangle() {
    let (p, rx) = placer(None);
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, PEEK)]);
    let t0 = Instant::now();
    let tiles = [(A, hint(PEEK, 0.0, Some(DISPLAY)))];
    scroll_pass(&mut p, &w, &[target(A, PEEK)], &tiles, 0.0, Follow::No, t0);
    let (batch, updates, _) = update(&rx);
    answer(&mut p, batch, updates, vec![MoveStatus::Refused], t0);
    scroll_pass(&mut p, &w, &[target(A, PEEK)], &tiles, 0.0, Follow::No, t0);
    assert!(rx.try_recv().is_err());
    // One not applied goes again, up to RESET_ATTEMPTS.
    let other = Rect::new(0.0, 0.0, 1000.0, 500.0);
    let tiles = [(A, hint(PEEK, 0.0, Some(other)))];
    for _ in 0..RESET_ATTEMPTS {
        scroll_pass(&mut p, &w, &[target(A, PEEK)], &tiles, 0.0, Follow::No, t0);
        let (batch, updates, _) = update(&rx);
        assert_eq!(clips(&updates), [keep_clip(A, clip_to(other))]);
        answer(&mut p, batch, updates, vec![MoveStatus::NotApplied], t0);
    }
    scroll_pass(&mut p, &w, &[target(A, PEEK)], &tiles, 0.0, Follow::No, t0);
    assert!(rx.try_recv().is_err(), "given up");
}

/// A on its way from LEFT to PEEK, clipped at rest there: the frame its motion ends
/// in resets it and clips it again, in that order.
fn reset_then_clip() -> (Placer, mpsc::Receiver<Request>, World, Instant) {
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, LEFT)]);
    let t0 = Instant::now();
    let tiles = [(A, hint(PEEK, 0.0, Some(DISPLAY)))];
    scroll_pass(&mut p, &w, &[target(A, PEEK)], &tiles, 0.0, Follow::No, t0);
    let (batch, updates, _) = update(&rx);
    let last = updates.last().unwrap();
    assert_eq!(
        (last.window, last.show, last.clip),
        keep_clip(A, clip_to(DISPLAY))
    );
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    let w = on_display(&[(A, PEEK)]);
    p.frame(t0 + ms(900), None, |_| Some(PEEK), &mut ());
    (p, rx, w, t0)
}

#[test]
fn a_reset_and_the_clip_after_it_go_in_one_frame() {
    let (_p, rx, _, _) = reset_then_clip();
    let (_, updates, _) = update(&rx);
    assert_eq!(
        clips(&updates),
        [
            (A.0, Show::Reset, Clip::Keep),
            keep_clip(A, clip_to(DISPLAY))
        ]
    );
}

#[test]
fn a_clip_not_applied_after_a_reset_goes_again_alone() {
    let (mut p, rx, w, t0) = reset_then_clip();
    let (batch, updates, _) = update(&rx);
    answer(
        &mut p,
        batch,
        updates,
        vec![MoveStatus::Moved, MoveStatus::NotApplied],
        t0 + ms(900),
    );
    assert!(!p.animating(), "the reset is done with");
    let tiles = [(A, hint(PEEK, 0.0, Some(DISPLAY)))];
    scroll_pass(
        &mut p,
        &w,
        &[target(A, PEEK)],
        &tiles,
        0.0,
        Follow::No,
        t0 + ms(910),
    );
    let (_, updates, _) = update(&rx);
    assert_eq!(clips(&updates), [keep_clip(A, clip_to(DISPLAY))]);
}

#[test]
fn a_reset_that_failed_goes_again_with_its_clip_after_it() {
    let (mut p, rx, _, t0) = reset_then_clip();
    let (batch, updates, _) = update(&rx);
    answer(
        &mut p,
        batch,
        updates,
        vec![MoveStatus::Failed(-1), MoveStatus::Moved],
        t0 + ms(900),
    );
    assert!(p.animating(), "the reset goes again");
    p.frame(t0 + ms(907), None, |_| Some(PEEK), &mut ());
    let (_, updates, _) = update(&rx);
    assert_eq!(
        clips(&updates),
        [
            (A.0, Show::Reset, Clip::Keep),
            keep_clip(A, clip_to(DISPLAY))
        ]
    );
}

// --- Cameras ----------------------------------------------------------------------

const A_REST: Rect = Rect::new(0.0, 0.0, 500.0, 400.0);
const B_REST: Rect = Rect::new(600.0, 0.0, 500.0, 400.0);
/// Off the display on the right, parked in its corner.
const C_REST: Rect = Rect::new(1200.0, 0.0, 500.0, 400.0);

/// The tiles with the camera at `cx` (at 0 they are at their rests).
fn tape(cx: f64) -> [(WindowId, ScrollHint); 3] {
    [
        (A, hint(A_REST.offset(-cx, 0.0), cx, None)),
        (B, hint(B_REST.offset(-cx, 0.0), cx, None)),
        (C, hint(C_REST.offset(-cx, 0.0), cx, None)),
    ]
}

/// The targets of the tiles with the camera at `cx`: parked when off the display.
fn tape_targets(cx: f64) -> Vec<Target> {
    tape(cx)
        .iter()
        .map(|(id, h)| {
            let frame = if h.logical.intersects(&DISPLAY) {
                h.logical
            } else {
                CORNER
            };
            target(*id, frame)
        })
        .collect()
}

/// A camera at rest at 0 over A, B and C (parked).
fn on_tape() -> (Placer, mpsc::Receiver<Request>, World, Instant) {
    let (mut p, rx) = animated();
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    scroll_pass(
        &mut p,
        &w,
        &tape_targets(0.0),
        &tape(0.0),
        0.0,
        Follow::No,
        t0,
    );
    assert!(rx.try_recv().is_err(), "all of them where they are");
    (p, rx, w, t0)
}

/// Where a frame at `at` shows `id`.
fn shown_in(updates: &[WindowUpdate], id: WindowId) -> Option<Rect> {
    updates
        .iter()
        .find(|u| u.window == id.0 && matches!(u.show, Show::At { .. }))
        .map(shown)
}

#[test]
fn a_moving_camera_keeps_its_tape_evenly_spaced() {
    let (mut p, rx, w, t0) = on_tape();
    let t = tape_targets(300.0);
    scroll_pass(&mut p, &w, &t, &tape(300.0), 300.0, Follow::No, t0);
    // The pass moves the frames, showing them where the camera has them still.
    let (batch, updates, _) = update(&rx);
    assert_eq!(shown(of(&updates, A)), A_REST);
    assert_eq!(of(&updates, A).move_to, origin(A_REST.offset(-300.0, 0.0)));
    assert_eq!(shown(of(&updates, B)), B_REST);
    assert_eq!(of(&updates, B).move_to, origin(B_REST.offset(-300.0, 0.0)));
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    assert!(p.camera_animating(t0));
    let mut last = 0.0;
    for step in 1..20 {
        let at = t0 + ms(16 * step);
        p.frame(at, None, |_| None, &mut ());
        let Ok(Request::Update { batch, updates, .. }) = rx.try_recv() else {
            continue;
        };
        let a = shown_in(&updates, A).expect("A on the display still");
        let b = shown_in(&updates, B).expect("B");
        assert_eq!(b.origin.x - a.origin.x, 600.0, "at {step}");
        assert_eq!(a.size, A_REST.size);
        let cx = -a.origin.x;
        assert!(cx >= last && cx <= 300.0 + EPSILON, "{cx} after {last}");
        last = cx;
        assert!(
            updates.iter().all(|u| u.move_to.is_none()),
            "frames never move"
        );
        let n = updates.len();
        answer(&mut p, batch, updates, moved(n), at);
    }
    assert!(last > 0.0, "it moved");
}

#[test]
fn a_parked_window_slides_in_with_its_camera_instead_of_jumping() {
    let (mut p, rx, w, t0) = on_tape();
    let t = tape_targets(600.0);
    scroll_pass(&mut p, &w, &t, &tape(600.0), 600.0, Follow::No, t0);
    let (batch, updates, _) = update(&rx);
    // Shown where it is on the tape, off the display, not at its target.
    let c = of(&updates, C);
    assert_eq!(shown(c), C_REST);
    assert_eq!(c.move_to, origin(C_REST.offset(-600.0, 0.0)));
    assert!(p.shown_elsewhere(C));
    assert!(
        p.keeps_border_out(C, true),
        "its border comes with its first frame"
    );
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    p.frame(t0 + ms(100), None, |_| None, &mut ());
    let (_, updates, _) = update(&rx);
    let x = shown_in(&updates, C).expect("C on its way in").origin.x;
    assert!(x > 600.0 && x < 1200.0, "{x}");
}

#[test]
fn a_camera_at_rest_resets_its_tape_and_counts_as_scrolling_a_while_longer() {
    let (mut p, rx, w, t0) = on_tape();
    let t = tape_targets(300.0);
    scroll_pass(&mut p, &w, &t, &tape(300.0), 300.0, Follow::No, t0);
    answer_all(&mut p, &rx, Some(MoveStatus::Moved));
    tick(&mut p, &rx, t0 + ms(16), |_| None);
    let end = t0 + Duration::from_secs(10);
    let seen = tick(&mut p, &rx, end, |_| None);
    assert!(seen.contains(&(B.0, Show::Reset)), "{seen:?}");
    assert!(!p.shown_elsewhere(B));
    assert!(p.camera_animating(end + ms(99)));
    assert!(!p.camera_animating(end + ms(101)));
    assert!(!p.animating());
    assert_eq!(p.frame_deadline(), None);
}

#[test]
fn a_swipe_shows_its_tape_without_moving_a_frame_until_it_lets_go() {
    let (mut p, rx, w, t0) = on_tape();
    assert!(p.set_scroll_camera(WS, 200.0));
    let t = tape_targets(200.0);
    scroll_pass(&mut p, &w, &t, &tape(200.0), 200.0, Follow::Scroll(WS), t0);
    assert!(
        rx.try_recv().is_err(),
        "no move while the swipe holds the tape"
    );
    for (step, cx) in [(1, 200.0), (2, 200.0), (3, 230.0), (4, 230.0)] {
        assert!(p.set_scroll_camera(WS, cx));
        p.frame(t0 + ms(7 * step), None, |_| None, &mut ());
        if step % 2 == 0 {
            // The fingers stayed still: the last frame shows it as it is.
            assert!(rx.try_recv().is_err(), "nothing sent again at {step}");
            continue;
        }
        let (batch, updates, _) = update(&rx);
        assert_eq!(shown_in(&updates, B), Some(B_REST.offset(-cx, 0.0)));
        assert!(updates.iter().all(|u| u.move_to.is_none()));
        let n = updates.len();
        answer(&mut p, batch, updates, moved(n), t0 + ms(7 * step));
    }
    assert!(p.set_scroll_camera(WS, 200.0));
    // Let go of: the frames go once.
    p.finish_scroll_camera(WS, 200.0, 200.0, 0.0, t0 + ms(40));
    scroll_pass(&mut p, &w, &t, &tape(200.0), 200.0, Follow::No, t0 + ms(41));
    let (_, updates, _) = update(&rx);
    assert_eq!(of(&updates, B).move_to, origin(B_REST.offset(-200.0, 0.0)));
}

#[test]
fn without_transforms_a_swipe_is_not_followed_by_frames() {
    let (mut p, rx) = placer(None);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    scroll_pass(
        &mut p,
        &w,
        &tape_targets(0.0),
        &tape(0.0),
        0.0,
        Follow::No,
        t0,
    );
    assert!(!p.caps().can_transform);
    assert!(!p.set_scroll_camera(WS, 200.0));
    // The layout moved the camera: its frames move once, without a camera spring.
    let t = tape_targets(300.0);
    scroll_pass(&mut p, &w, &t, &tape(300.0), 300.0, Follow::Scroll(WS), t0);
    assert!(matches!(rx.try_recv(), Ok(Request::Move { .. })));
    assert!(!p.camera_animating(t0));
    p.frame(t0 + ms(7), None, |_| None, &mut ());
    assert!(rx.try_recv().is_err(), "no frames");
}

#[test]
fn a_camera_window_is_clipped_to_the_display_with_its_companion() {
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    scroll_pass(
        &mut p,
        &w,
        &tape_targets(0.0),
        &tape(0.0),
        0.0,
        Follow::No,
        t0,
    );
    let t = tape_targets(300.0);
    scroll_pass(&mut p, &w, &t, &tape(300.0), 300.0, Follow::No, t0);
    let (batch, updates, _) = update(&rx);
    assert_eq!(of(&updates, A).clip, clip_to(DISPLAY), "by the pass");
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    let mut rings = Rings::default();
    p.frame(t0 + ms(16), None, |_| None, &mut rings);
    let (_, updates, _) = update(&rx);
    assert_eq!(of(&updates, A).clip, Clip::Keep, "the bridge has it so");
    let ring = updates.iter().find(|u| u.window == RING).expect("A's ring");
    assert_eq!(ring.clip, clip_to(DISPLAY));
    assert!(p.companion_clipped(A));
    assert_eq!(p.viewport_wanted(A), Some(DISPLAY));
}

/// Companions: A has `window`, which a test may make anew.
struct RingOf {
    window: u32,
}

impl Companions for RingOf {
    fn companion(&self, id: WindowId) -> Option<Companion> {
        (id == A).then_some(Companion {
            window: self.window,
            drawn: FULL.size,
            by: 2.0,
            radius: 9.0,
            unstretched: false,
        })
    }

    fn settle(&mut self, _: WindowId, _: Rect) -> bool {
        false
    }
}

#[test]
fn a_camera_keeps_its_clip_on_following_frames_until_bounds_or_companion_change() {
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    scroll_pass(
        &mut p,
        &w,
        &tape_targets(0.0),
        &tape(0.0),
        0.0,
        Follow::No,
        t0,
    );
    let t = tape_targets(300.0);
    scroll_pass(&mut p, &w, &t, &tape(300.0), 300.0, Follow::No, t0);
    // The pass clips A as it moves its frame; its border comes with the frames.
    let (batch, updates, _) = update(&rx);
    assert_eq!(of(&updates, A).clip, clip_to(DISPLAY));
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    let mut rings = RingOf { window: RING };
    let mut step = 0;
    let mut frame = |p: &mut Placer, rings: &mut RingOf| {
        step += 1;
        let at = t0 + ms(16 * step);
        p.frame(at, None, |_| None, rings);
        let (batch, updates, _) = update(&rx);
        let n = updates.len();
        answer(p, batch, updates.clone(), moved(n), at);
        let ring = *updates
            .iter()
            .find(|u| u.window == rings.window)
            .expect("A's ring");
        (*of(&updates, A), ring)
    };
    let (a, ring) = frame(&mut p, &mut rings);
    assert_eq!(a.clip, Clip::Keep, "clipped by the pass");
    assert_eq!(ring.clip, clip_to(DISPLAY));
    // The bridge holds those clips: the next frame only moves them.
    let (a, ring) = frame(&mut p, &mut rings);
    assert!(matches!(a.show, Show::At { .. }), "{a:?}");
    assert!(matches!(ring.show, Show::At { .. }), "{ring:?}");
    assert_eq!(a.clip, Clip::Keep);
    assert_eq!(ring.clip, Clip::Keep);
    assert!(p.companion_clipped(A));
    // A border made anew is clipped, its window kept.
    rings.window = RING + 1;
    let (a, ring) = frame(&mut p, &mut rings);
    assert_eq!(a.clip, Clip::Keep);
    assert_eq!(ring.clip, clip_to(DISPLAY));
    let (_, ring) = frame(&mut p, &mut rings);
    assert_eq!(ring.clip, Clip::Keep);
    // Other bounds: both clipped to them.
    let narrower = Rect::new(0.0, 0.0, 1000.0, 500.0);
    for cam in p.cameras.values_mut() {
        cam.bounds = narrower;
    }
    let (a, ring) = frame(&mut p, &mut rings);
    assert_eq!(a.clip, clip_to(narrower));
    assert_eq!(ring.clip, clip_to(narrower));
    let (a, ring) = frame(&mut p, &mut rings);
    assert_eq!((a.clip, ring.clip), (Clip::Keep, Clip::Keep));
}

#[test]
fn a_camera_tile_reclips_after_an_episode_ends_while_moving() {
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    scroll_pass(
        &mut p,
        &w,
        &tape_targets(0.0),
        &tape(0.0),
        0.0,
        Follow::No,
        t0,
    );
    // B narrower as the camera moves on: shown clipped by its episode.
    let narrow = Rect::new(600.0, 0.0, 300.0, 400.0);
    let tiles = [
        (A, hint(A_REST.offset(-300.0, 0.0), 300.0, None)),
        (B, hint(narrow.offset(-300.0, 0.0), 300.0, None)),
        (C, hint(C_REST.offset(-300.0, 0.0), 300.0, None)),
    ];
    let targets = [
        target(A, A_REST.offset(-300.0, 0.0)),
        target(B, narrow.offset(-300.0, 0.0)),
        target(C, CORNER),
    ];
    scroll_pass(&mut p, &w, &targets, &tiles, 300.0, Follow::No, t0);
    assert!(p.episodes.contains_key(&B));
    answer_all(&mut p, &rx, Some(MoveStatus::Moved));
    let at = t0 + ms(16);
    p.frame(at, None, |id| (id == B).then_some(B_REST), &mut ());
    let (batch, updates, _) = update(&rx);
    assert_ne!(of(&updates, B).clip, clip_to(DISPLAY), "its episode's cut");
    assert!(
        !p.viewport_sent.contains_key(&B),
        "the bridge does not have it cut to the display"
    );
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), at);
    // The episode ends while its camera still moves.
    p.episodes.remove(&B);
    let at = t0 + ms(32);
    p.frame(at, None, |id| (id == B).then_some(B_REST), &mut ());
    let (_, updates, _) = update(&rx);
    assert!(p.camera_shown.contains(&B));
    assert_eq!(of(&updates, B).clip, clip_to(DISPLAY));
}

// --- Cameras: far moves, frames still on screen, landings ---------------------------

/// The frames the bridge has for the tape of [`on_tape`].
fn rests(id: WindowId) -> Option<Rect> {
    Some(match id {
        A => A_REST,
        B => B_REST,
        _ => CORNER,
    })
}

fn shown_as(seen: &[(u32, Show)], id: WindowId) -> Vec<Show> {
    seen.iter()
        .filter(|(w, _)| *w == id.0)
        .map(|(_, s)| *s)
        .collect()
}

#[test]
fn a_long_swipe_keeps_a_window_whose_frame_is_on_screen_off_the_display() {
    let (mut p, rx, _w, t0) = on_tape();
    assert!(p.set_scroll_camera(WS, 200.0));
    tick(&mut p, &rx, t0 + ms(7), rests);
    assert!(p.shown_elsewhere(A));
    // More than a screen on: A is far off the display, its frame still on it.
    assert!(p.set_scroll_camera(WS, 1800.0));
    let seen = tick(&mut p, &rx, t0 + ms(14), rests);
    assert_eq!(
        shown_as(&seen, A),
        [show_at(A_REST.offset(-1800.0, 0.0))],
        "not reset back onto the display"
    );
    assert_eq!(shown_as(&seen, B), [show_at(B_REST.offset(-1800.0, 0.0))]);
    assert!(p.shown_elsewhere(A) && p.shown_elsewhere(B));
    // C, parked, is near the display now (100pt off it, within its prefetch).
    assert_eq!(shown_as(&seen, C), [show_at(C_REST.offset(-1800.0, 0.0))]);
    // Further on, C leaves too: its frame is parked, so it is reset there.
    assert!(p.set_scroll_camera(WS, 3000.0));
    let seen = tick(&mut p, &rx, t0 + ms(21), rests);
    assert_eq!(shown_as(&seen, C), [Show::Reset]);
    assert_eq!(shown_as(&seen, A), [show_at(A_REST.offset(-3000.0, 0.0))]);
}

const D: WindowId = WindowId(4);
/// Far on the right of [`on_tape`]'s tape, beyond the display's surroundings.
const D_REST: Rect = Rect::new(3000.0, 0.0, 500.0, 400.0);

#[test]
fn a_far_camera_move_slides_its_target_in_rather_than_showing_it_there() {
    let (mut p, rx) = animated();
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER), (D, CORNER)]);
    let t0 = Instant::now();
    let tiles = |cx: f64| {
        let mut t = tape(cx).to_vec();
        t.push((D, hint(D_REST.offset(-cx, 0.0), cx, None)));
        t
    };
    let targets = |cx: f64| {
        let mut t = tape_targets(cx);
        let d = D_REST.offset(-cx, 0.0);
        t.push(target(D, if d.intersects(&DISPLAY) { d } else { CORNER }));
        t
    };
    scroll_pass(&mut p, &w, &targets(0.0), &tiles(0.0), 0.0, Follow::No, t0);
    assert!(rx.try_recv().is_err());
    scroll_pass(
        &mut p,
        &w,
        &targets(3000.0),
        &tiles(3000.0),
        3000.0,
        Follow::No,
        t0,
    );
    let (batch, updates, _) = update(&rx);
    let d = of(&updates, D);
    assert_eq!(d.move_to, origin(Rect::new(0.0, 0.0, 500.0, 400.0)));
    assert_eq!(
        d.show,
        show_at(D_REST),
        "where its camera has it, off the display"
    );
    assert_eq!(shown(of(&updates, A)), A_REST);
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    // Its frame is on the display now; its camera still has it far off.
    let at_target = |id| {
        Some(if id == D {
            Rect::new(0.0, 0.0, 500.0, 400.0)
        } else {
            CORNER
        })
    };
    let seen = tick(&mut p, &rx, t0 + ms(16), at_target);
    let d = shown_as(&seen, D);
    assert_eq!(d.len(), 1, "{seen:?}");
    let Show::At { x, .. } = d[0] else {
        panic!("{d:?} is not a show");
    };
    assert!(x > 1650.0, "kept off the display, at {x}");
    assert!(p.shown_elsewhere(D));
}

#[test]
fn a_window_on_screen_keeps_its_border_as_its_camera_starts() {
    let (mut p, _rx, w, t0) = on_tape();
    let t = tape_targets(300.0);
    scroll_pass(&mut p, &w, &t, &tape(300.0), 300.0, Follow::No, t0);
    assert!(p.shown_elsewhere(A));
    assert!(!p.keeps_border_out(A, false), "on screen, its border stays");
    assert!(
        p.keeps_border_out(C, true),
        "parked, it comes with its frame"
    );
}

#[test]
fn the_camera_shown_is_the_swipes_or_its_springs() {
    let (mut p, rx, w, t0) = on_tape();
    assert_eq!(p.camera_x(WS, t0), None, "at rest");
    let t = tape_targets(300.0);
    scroll_pass(&mut p, &w, &t, &tape(300.0), 300.0, Follow::No, t0);
    answer_all(&mut p, &rx, Some(MoveStatus::Moved));
    let at = t0 + ms(50);
    let x = p.camera_x(WS, at).expect("on its spring");
    assert!(x > 0.0 && x < 300.0, "{x}");
    p.frame(at, None, |_| None, &mut ());
    let (_, updates, _) = update(&rx);
    let a = shown_in(&updates, A).expect("A");
    assert!((a.origin.x + x.round()).abs() < 1e-6, "{a:?} at {x}");
    assert!(p.set_scroll_camera(WS, 123.0));
    assert_eq!(p.camera_x(WS, at), Some(123.0));
    assert_eq!(p.camera_x(Workspace::numbered(2), at), None);
}

/// A swipe let go of at 200 on [`on_tape`]'s tape, which the layout has at `cx` in
/// the same pass (another column focused, say).
fn land(p: &mut Placer, w: &World, cx: f64, t0: Instant) {
    p.finish_scroll_camera(WS, 200.0, 200.0, 0.0, t0 + ms(10));
    let t = tape_targets(cx);
    scroll_pass(p, w, &t, &tape(cx), cx, Follow::No, t0 + ms(11));
}

#[test]
fn without_motions_a_landing_ends_with_the_next_layout_wherever_it_has_the_camera() {
    for cx in [200.0, 300.0] {
        let (mut p, _rx) = motionless();
        let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
        let t0 = Instant::now();
        scroll_pass(
            &mut p,
            &w,
            &tape_targets(0.0),
            &tape(0.0),
            0.0,
            Follow::No,
            t0,
        );
        assert!(p.set_scroll_camera(WS, 200.0));
        land(&mut p, &w, cx, t0);
        assert_eq!(p.camera_x(WS, t0 + ms(12)), None, "at {cx}");
        p.frame(t0 + ms(12), None, |_| None, &mut ());
        assert!(!p.camera_animating(t0 + ms(500)), "at {cx}");
    }
}

#[test]
fn without_animations_a_swipe_lands_nothing() {
    let (mut p, _rx) = placer(None);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    scroll_pass(
        &mut p,
        &w,
        &tape_targets(0.0),
        &tape(0.0),
        0.0,
        Follow::No,
        t0,
    );
    assert!(!p.set_scroll_camera(WS, 200.0));
    p.finish_scroll_camera(WS, 200.0, 200.0, 0.0, t0);
    assert_eq!(p.camera_x(WS, t0), None);
    p.cancel_scroll_camera(WS, t0);
    land(&mut p, &w, 300.0, t0);
    assert!(!p.camera_animating(t0 + ms(500)));
}

#[test]
fn a_camera_moves_again_once_animations_are_back() {
    let (mut p, rx) = motionless();
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    scroll_pass(
        &mut p,
        &w,
        &tape_targets(0.0),
        &tape(0.0),
        0.0,
        Follow::No,
        t0,
    );
    assert!(p.set_scroll_camera(WS, 200.0));
    land(&mut p, &w, 300.0, t0);
    while rx.try_recv().is_ok() {}
    p.set_animation_at(Animation::default(), t0 + ms(20));
    assert!(p.set_scroll_camera(WS, 350.0));
    p.frame(t0 + ms(21), None, |_| None, &mut ());
    let (batch, updates, _) = update(&rx);
    assert_eq!(shown_in(&updates, B), Some(B_REST.offset(-350.0, 0.0)));
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0 + ms(21));
    p.finish_scroll_camera(WS, 350.0, 300.0, 0.0, t0 + ms(22));
    let x = p.camera_x(WS, t0 + ms(40)).expect("on its spring");
    assert!(x > 300.0 && x < 350.0, "{x}");
    assert!(p.camera_animating(t0 + ms(40)));
}

#[test]
fn without_clips_nothing_shows_across_an_edge_with_a_display_beside_it() {
    let (mut p, rx) = animated();
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    let cam = |cx| ScrollingCamera {
        adjacent_right: true,
        ..camera(cx)
    };
    let (t, tiles) = (tape_targets(0.0), tape(0.0));
    scroll_pass_on(&mut p, &w, &t, &tiles, cam(0.0), Follow::No, t0);
    let (t, tiles) = (tape_targets(300.0), tape(300.0));
    scroll_pass_on(&mut p, &w, &t, &tiles, cam(300.0), Follow::No, t0);
    let inside = |updates: &[WindowUpdate]| {
        for u in updates.iter().filter(|u| u.window == C.0) {
            if let Show::At { x, width, .. } = u.show {
                assert!(x + width <= DISPLAY.max_x() + EPSILON, "{u:?}");
            }
        }
    };
    let (batch, updates, _) = update(&rx);
    inside(&updates);
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    for step in 1..30 {
        let at = t0 + ms(16 * step);
        p.frame(at, None, |id| (id == C).then_some(CORNER), &mut ());
        let Ok(Request::Update { batch, updates, .. }) = rx.try_recv() else {
            if !p.animating() {
                break;
            }
            continue;
        };
        inside(&updates);
        // B, inside the display, is shown as ever.
        if let Some(b) = shown_in(&updates, B) {
            assert_eq!(b.size, B_REST.size);
        }
        let n = updates.len();
        answer(&mut p, batch, updates, moved(n), at);
    }
}

#[test]
fn a_window_resized_on_a_moving_tape_is_shown_clipped_not_stretched() {
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    scroll_pass(
        &mut p,
        &w,
        &tape_targets(0.0),
        &tape(0.0),
        0.0,
        Follow::No,
        t0,
    );
    // B narrower as the camera moves on.
    let narrow = Rect::new(600.0, 0.0, 300.0, 400.0);
    let tiles = [
        (A, hint(A_REST.offset(-300.0, 0.0), 300.0, None)),
        (B, hint(narrow.offset(-300.0, 0.0), 300.0, None)),
        (C, hint(C_REST.offset(-300.0, 0.0), 300.0, None)),
    ];
    let targets = [
        target(A, A_REST.offset(-300.0, 0.0)),
        target(B, narrow.offset(-300.0, 0.0)),
        target(C, CORNER),
    ];
    scroll_pass(&mut p, &w, &targets, &tiles, 300.0, Follow::No, t0);
    assert!(p.episodes.contains_key(&B));
    let (batch, updates, _) = update(&rx);
    assert!(
        matches!(of(&updates, B).fit, Fit::Shift { .. }),
        "{updates:?}"
    );
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    for step in 1..4 {
        let at = t0 + ms(16 * step);
        p.frame(at, None, |id| (id == B).then_some(B_REST), &mut ());
        let (batch, updates, _) = update(&rx);
        assert!(matches!(of(&updates, B).fit, Fit::Shift { .. }), "{step}");
        assert_eq!(of(&updates, A).fit, Fit::Scale);
        assert!(
            p.episodes.contains_key(&B),
            "kept while its camera shows it"
        );
        let n = updates.len();
        answer(&mut p, batch, updates, moved(n), at);
    }
}

#[test]
fn a_column_closed_at_rest_slides_the_next_one_in_rather_than_jumping() {
    let (mut p, rx, w, t0) = on_tape();
    // A closed: B and C close up, the camera stays.
    let tiles = [(B, hint(A_REST, 0.0, None)), (C, hint(B_REST, 0.0, None))];
    let targets = [target(B, A_REST), target(C, B_REST)];
    scroll_pass(&mut p, &w, &targets, &tiles, 0.0, Follow::No, t0);
    let (batch, updates, _) = update(&rx);
    let c = of(&updates, C);
    assert_eq!(c.show, show_at(C_REST), "from where it is on the tape");
    assert_eq!(c.move_to, origin(B_REST));
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    p.frame(t0 + ms(100), None, |_| None, &mut ());
    let (_, updates, _) = update(&rx);
    let x = shown_in(&updates, C).expect("C on its way in").origin.x;
    assert!(x > 600.0 && x < 1200.0, "{x}");
    let x = shown_in(&updates, B).expect("B on its way").origin.x;
    assert!(x > 0.0 && x < 600.0, "{x}");
}

#[test]
fn a_column_pushed_off_at_rest_slides_out_before_it_is_parked() {
    let (mut p, rx, w, t0) = on_tape();
    // A wider: B goes off the display, the camera stays.
    let wide = Rect::new(0.0, 0.0, 1000.0, 400.0);
    let tiles = [
        (A, hint(wide, 0.0, None)),
        (B, hint(B_REST.offset(500.0, 0.0), 0.0, None)),
        (C, hint(C_REST.offset(500.0, 0.0), 0.0, None)),
    ];
    let targets = [target(A, wide), target(B, CORNER), target(C, CORNER)];
    scroll_pass(&mut p, &w, &targets, &tiles, 0.0, Follow::No, t0);
    let (batch, updates, _) = update(&rx);
    let b = of(&updates, B);
    assert_eq!(b.show, show_at(B_REST), "where it is, not parked at once");
    assert_eq!(b.move_to, origin(CORNER));
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    p.frame(t0 + ms(100), None, |_| Some(CORNER), &mut ());
    let (_, updates, _) = update(&rx);
    let x = shown_in(&updates, B).expect("B on its way out").origin.x;
    assert!(x > 600.0 && x < 1100.0, "{x}");
}

#[test]
fn a_companion_on_its_way_is_clipped_to_its_viewport_with_it() {
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, LEFT)]);
    let t0 = Instant::now();
    let tiles = [(A, hint(PEEK, 0.0, Some(DISPLAY)))];
    scroll_pass(&mut p, &w, &[target(A, PEEK)], &tiles, 0.0, Follow::No, t0);
    answer_all(&mut p, &rx, Some(MoveStatus::Moved));
    let mut rings = Rings::default();
    p.frame(t0 + ms(16), None, |_| Some(PEEK), &mut rings);
    let (_, updates, _) = update(&rx);
    let ring = updates.iter().find(|u| u.window == RING).expect("A's ring");
    assert_eq!(ring.clip, clip_to(DISPLAY));
    assert!(p.companion_clipped(A));
}

#[test]
fn a_release_given_up_on_or_of_a_closed_window_is_not_owed() {
    let (p, rx) = placer(None);
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, PEEK)]);
    let t0 = Instant::now();
    let cut = [(A, hint(PEEK, 0.0, Some(DISPLAY)))];
    let free = [(A, hint(PEEK, 0.0, None))];
    let pass = |p: &mut Placer, w: &World, tiles: &[(WindowId, ScrollHint)]| {
        scroll_pass(p, w, &[target(A, PEEK)], tiles, 0.0, Follow::No, t0);
    };
    pass(&mut p, &w, &cut);
    answer_all(&mut p, &rx, Some(MoveStatus::Moved));
    for _ in 0..RESET_ATTEMPTS {
        pass(&mut p, &w, &free);
        let (batch, updates, _) = update(&rx);
        assert_eq!(clips(&updates), [keep_clip(A, Clip::Release)]);
        answer(&mut p, batch, updates, vec![MoveStatus::NotApplied], t0);
    }
    assert!(!p.viewport_sent.contains_key(&A), "given up");
    pass(&mut p, &w, &free);
    assert!(rx.try_recv().is_err());
    // A release refused: nothing left of it either.
    let (p2, rx) = placer(None);
    let mut p = p2.with_clips(true);
    pass(&mut p, &w, &cut);
    answer_all(&mut p, &rx, Some(MoveStatus::Moved));
    pass(&mut p, &w, &free);
    answer_all(&mut p, &rx, Some(MoveStatus::NotApplied));
    pass(&mut p, &w, &free);
    answer_all(&mut p, &rx, Some(MoveStatus::Refused));
    assert!(!p.viewport_sent.contains_key(&A));
    // A window closed with its clip: forgotten, nothing sent.
    pass(&mut p, &w, &cut);
    answer_all(&mut p, &rx, Some(MoveStatus::Moved));
    assert!(p.viewport_sent.contains_key(&A));
    let gone = on_display(&[(B, LEFT)]);
    scroll_pass(&mut p, &gone, &[], &[], 0.0, Follow::No, t0);
    assert!(!p.viewport_sent.contains_key(&A));
    assert!(rx.try_recv().is_err());
}

// --- Tiles peeking in from where they are parked ------------------------------------

/// C peeking in on the right of the display (20 points of it), parked at [`CORNER`].
const C_PEEK: Rect = Rect::new(1080.0, 0.0, 500.0, 400.0);

fn peek_hint(logical: Rect, camera_x: f64) -> ScrollHint {
    ScrollHint {
        peek_transform: true,
        ..hint(logical, camera_x, Some(DISPLAY))
    }
}

/// A pass with these tiles, the camera at `cx`, and `companions`.
fn peek_pass(
    p: &mut Placer,
    w: &World,
    targets: &[Target],
    tiles: &[(WindowId, ScrollHint)],
    cx: f64,
    companions: &impl Companions,
    at: Instant,
) {
    peek_pass_on(p, w, targets, tiles, camera(cx), companions, at);
}

/// [`peek_pass`] with that camera.
fn peek_pass_on(
    p: &mut Placer,
    w: &World,
    targets: &[Target],
    tiles: &[(WindowId, ScrollHint)],
    cam: ScrollingCamera,
    companions: &impl Companions,
    at: Instant,
) {
    let hints: BTreeMap<WindowId, ScrollHint> = tiles.iter().copied().collect();
    let cameras = [cam];
    p.apply(
        Placing {
            scroll_hints: &hints,
            cameras: &cameras,
            ..placing(w, targets, &[10], companions, at, None)
        },
        &mut Vec::new(),
    );
}

/// A, B at their rests, C peeking in at [`C_PEEK`], parked.
fn peek_tape(cx: f64) -> [(WindowId, ScrollHint); 3] {
    [
        (A, hint(A_REST.offset(-cx, 0.0), cx, None)),
        (B, hint(B_REST.offset(-cx, 0.0), cx, None)),
        (C, peek_hint(C_PEEK.offset(-cx, 0.0), cx)),
    ]
}

fn peek_targets() -> [Target; 3] {
    [target(A, A_REST), target(B, B_REST), target(C, CORNER)]
}

/// The window and clip of `id`'s entries.
fn entries(updates: &[WindowUpdate], window: u32) -> Vec<(Show, Clip)> {
    updates
        .iter()
        .filter(|u| u.window == window)
        .map(|u| (u.show, u.clip))
        .collect()
}

/// A placer that clips, its tape at rest with C shown peeking in.
fn peeking(
    p: (Placer, mpsc::Receiver<Request>),
) -> (Placer, mpsc::Receiver<Request>, World, Instant) {
    let (p, rx) = p;
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    peek_pass(&mut p, &w, &peek_targets(), &peek_tape(0.0), 0.0, &(), t0);
    let (batch, updates, _) = update(&rx);
    assert_eq!(
        entries(&updates, C.0),
        [(show_at(C_PEEK), clip_to(DISPLAY))],
        "shown at its place from its corner, cut to the display"
    );
    assert!(updates.iter().all(|u| u.move_to.is_none()));
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    assert!(p.shown_elsewhere(C));
    assert_eq!(p.viewport_wanted(C), Some(DISPLAY));
    assert!(!p.animating(), "nothing ticks at rest");
    assert_eq!(p.frame_deadline(), None);
    // The same layout again sends nothing.
    peek_pass(&mut p, &w, &peek_targets(), &peek_tape(0.0), 0.0, &(), t0);
    assert!(rx.try_recv().is_err());
    (p, rx, w, t0)
}

#[test]
fn a_tile_peeking_in_at_rest_is_shown_there_once_and_nothing_ticks() {
    let (mut p, rx, _w, t0) = peeking(animated());
    p.frame(t0 + ms(16), None, rests, &mut ());
    assert!(rx.try_recv().is_err(), "no frame");
    assert!(p.peeking_shown.contains_key(&C));
    assert!(!p.viewport_sent.contains_key(&C) || p.viewport_sent[&C] == DISPLAY);
}

#[test]
fn a_camera_that_rests_with_a_tile_peeking_in_leaves_it_shown_there() {
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    let at_rest = |cx: f64| {
        [
            (A, hint(A_REST.offset(-cx, 0.0), cx, None)),
            (B, hint(B_REST.offset(-cx, 0.0), cx, None)),
            (C, hint(C_REST.offset(-cx, 0.0), cx, None)),
        ]
    };
    let rings = Rings::default();
    peek_pass(
        &mut p,
        &w,
        &tape_targets(0.0),
        &at_rest(0.0),
        0.0,
        &rings,
        t0,
    );
    assert!(rx.try_recv().is_err());
    // On to 300: A peeks in on the left from its corner, C is cut on the right.
    let cx = 300.0;
    let a_peek = A_REST.offset(-cx, 0.0);
    let c_at = C_REST.offset(-cx, 0.0);
    let tiles = [
        (A, peek_hint(a_peek, cx)),
        (B, hint(B_REST.offset(-cx, 0.0), cx, None)),
        (C, hint(c_at, cx, Some(DISPLAY))),
    ];
    let targets = [
        target(A, CORNER),
        target(B, B_REST.offset(-cx, 0.0)),
        target(C, c_at),
    ];
    peek_pass(&mut p, &w, &targets, &tiles, cx, &rings, t0);
    answer_all(&mut p, &rx, Some(MoveStatus::Moved));
    let frames = |id| {
        Some(match id {
            A => CORNER,
            B => B_REST.offset(-cx, 0.0),
            _ => c_at,
        })
    };
    let mut rings = Rings::default();
    let mut last = Vec::new();
    for step in 1..200 {
        let at = t0 + ms(16 * step);
        p.frame(at, None, frames, &mut rings);
        let Ok(Request::Update { batch, updates, .. }) = rx.try_recv() else {
            if !p.animating() {
                break;
            }
            continue;
        };
        assert!(
            !entries(&updates, A.0)
                .iter()
                .any(|(s, _)| *s == Show::Reset),
            "A never reset at {step}: {updates:?}"
        );
        last = updates.clone();
        let n = updates.len();
        answer(&mut p, batch, updates, moved(n), at);
        if !p.animating() {
            break;
        }
    }
    assert!(!p.camera_moving(A), "the camera rested");
    // The frame it rested in shows A at its place, clipped, with its ring.
    assert_eq!(entries(&last, A.0), [(show_at(a_peek), clip_to(DISPLAY))]);
    let ring = entries(&last, RING);
    assert_eq!(ring.len(), 1, "{last:?}");
    assert_eq!(ring[0].1, clip_to(DISPLAY));
    assert!(p.peeking_shown.contains_key(&A) && !p.camera_shown.contains(&A));
    assert!(p.companion_clipped(A));
    assert!(p.shown_elsewhere(A));
    assert!(!p.keeps_border_out(A, true), "its ring is shown with it");
    assert!(!p.animating(), "at rest, nothing ticks");
    // The others are reset at their frames, C clipped there.
    let seen = shows(&last);
    assert!(
        p.peeking_shown.len() == 1 && !seen.contains(&(A.0, Show::Reset)),
        "{seen:?}"
    );
}

#[test]
fn a_tile_that_peeks_in_no_longer_is_reset() {
    // Out of its corner without motions: shown at its frame as it moves, then reset.
    let (mut p, rx, _w, t0) = peeking(motionless());
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let visible = Rect::new(600.0, 0.0, 500.0, 400.0);
    let tiles = [(A, hint(A_REST, 0.0, None)), (C, hint(visible, 0.0, None))];
    let targets = [target(A, A_REST), target(C, visible)];
    peek_pass(&mut p, &w, &targets, &tiles, 0.0, &(), t0);
    let (batch, updates, _) = update(&rx);
    let c = of(&updates, C);
    assert_eq!(c.move_to, origin(visible));
    assert_eq!(
        c.show,
        show_at(visible),
        "its move takes its transform along"
    );
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    assert!(!p.peeking_shown.contains_key(&C));
    assert!(p.animating(), "its reset is owed");
    let seen = tick(&mut p, &rx, t0 + ms(16), |_| Some(visible));
    assert_eq!(shown_as(&seen, C), [Show::Reset]);
    assert!(!p.animating());
    // Parked for good, without motions: reset in its corner. (With them, its
    // camera slides it off.)
    let (mut p, rx, w, t0) = peeking(motionless());
    let tiles = [
        (A, hint(A_REST, 0.0, None)),
        (B, hint(B_REST, 0.0, None)),
        (C, hint(C_PEEK.offset(200.0, 0.0), 0.0, None)),
    ];
    peek_pass(&mut p, &w, &peek_targets(), &tiles, 0.0, &(), t0);
    assert!(rx.try_recv().is_err(), "no move");
    assert!(p.animating());
    let seen = tick(&mut p, &rx, t0 + ms(16), rests);
    assert_eq!(shown_as(&seen, C), [Show::Reset]);
    assert!(p.peeking_shown.is_empty() && !p.shown_elsewhere(C));
    assert!(!p.animating());
}

#[test]
fn a_camera_that_moves_takes_a_tile_peeking_in_from_where_it_is() {
    let (mut p, rx, _w, t0) = peeking(animated());
    assert!(p.set_scroll_camera(WS, 50.0));
    assert!(p.camera_shown.contains(&C) && !p.peeking_shown.contains_key(&C));
    let seen = tick(&mut p, &rx, t0 + ms(7), rests);
    assert_eq!(shown_as(&seen, C), [show_at(C_PEEK.offset(-50.0, 0.0))]);
    // Back where it was, as the swipe lets go: shown there again, never reset.
    p.finish_scroll_camera(WS, 50.0, 0.0, 0.0, t0 + ms(10));
    let mut resets = Vec::new();
    for step in 2..200 {
        let at = t0 + ms(7 * step);
        p.frame(at, None, rests, &mut ());
        let Ok(Request::Update { batch, updates, .. }) = rx.try_recv() else {
            if !p.animating() {
                break;
            }
            continue;
        };
        resets.extend(
            entries(&updates, C.0)
                .into_iter()
                .filter(|(s, _)| *s == Show::Reset),
        );
        let n = updates.len();
        answer(&mut p, batch, updates, moved(n), at);
        if !p.animating() {
            break;
        }
    }
    assert!(resets.is_empty(), "{resets:?}");
    assert_eq!(
        p.peeking_shown.get(&C).map(|s| s.logical),
        Some(C_PEEK),
        "shown at its place"
    );
    assert!(!p.animating());
}

#[test]
fn without_motions_a_tile_parked_to_peek_in_is_shown_there_by_its_move() {
    let (p, rx) = motionless();
    let mut p = p.with_clips(true);
    let a_peek = Rect::new(-450.0, 0.0, 500.0, 400.0);
    let w = on_display(&[(A, A_REST), (B, B_REST)]);
    let t0 = Instant::now();
    let rings = Rings::default();
    let tiles = [(A, hint(A_REST, 0.0, None)), (B, hint(B_REST, 0.0, None))];
    let targets = [target(A, A_REST), target(B, B_REST)];
    peek_pass(&mut p, &w, &targets, &tiles, 0.0, &rings, t0);
    assert!(rx.try_recv().is_err());
    // A parked to peek in on the left: the move shows it there, its ring along.
    let tiles = [(A, peek_hint(a_peek, 0.0)), (B, hint(B_REST, 0.0, None))];
    let targets = [target(A, CORNER), target(B, B_REST)];
    peek_pass(&mut p, &w, &targets, &tiles, 0.0, &rings, t0);
    let (batch, updates, _) = update(&rx);
    assert_eq!(updates[0].window, A.0, "the order's entry");
    assert_eq!(updates[0].move_to, origin(CORNER));
    assert_eq!(
        (updates[0].show, updates[0].clip),
        (show_at(a_peek), clip_to(DISPLAY))
    );
    let ring = entries(&updates, RING);
    assert_eq!(ring.len(), 1);
    assert_eq!(ring[0].1, clip_to(DISPLAY));
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    assert!(p.peeking_shown.contains_key(&A) && p.companion_clipped(A));
    // Its ring fitted by a frame, once.
    assert!(p.animating());
    let mut rings = Rings::default();
    p.frame(
        t0 + ms(16),
        None,
        |id| (id == A).then_some(CORNER),
        &mut rings,
    );
    let (batch, updates, _) = update(&rx);
    assert_eq!(
        entries(&updates, A.0),
        [(show_at(a_peek), clip_to(DISPLAY))]
    );
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    assert!(!p.animating());
}

#[test]
fn a_tile_peeking_in_is_shown_again_once_the_bridge_is_back() {
    let (mut p, rx, w, t0) = peeking(animated());
    p.went_down();
    assert!(p.peeking_shown.is_empty());
    let mut out = Vec::new();
    p.reply(Reply::Up, &HashMap::new(), t0, &mut out);
    assert!(p.due(t0), "a pass is due");
    peek_pass(&mut p, &w, &peek_targets(), &peek_tape(0.0), 0.0, &(), t0);
    let (_, updates, _) = update(&rx);
    assert_eq!(
        entries(&updates, C.0),
        [(show_at(C_PEEK), clip_to(DISPLAY))]
    );
}

#[test]
fn a_tile_peeking_in_the_bridge_refused_is_not_sent_there_again() {
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    peek_pass(
        &mut p,
        &w,
        &peek_targets(),
        &peek_tape(0.0),
        0.0,
        &CRing,
        t0,
    );
    let (batch, updates, _) = update(&rx);
    assert_eq!(entries(&updates, RING).len(), 1, "{updates:?}");
    let statuses = updates
        .iter()
        .map(|u| {
            if u.window == C.0 {
                MoveStatus::Refused
            } else {
                MoveStatus::Moved
            }
        })
        .collect();
    answer(&mut p, batch, updates, statuses, t0);
    assert!(!p.peeking_shown.contains_key(&C));
    // Its ring may be shown there: both are reset, by one frame, and nothing after.
    assert!(p.animating(), "its reset is owed");
    p.frame(t0 + ms(16), None, rests, &mut CRing);
    let (batch, updates, _) = update(&rx);
    assert_eq!(entries(&updates, C.0), [(Show::Reset, Clip::Keep)]);
    assert_eq!(entries(&updates, RING), [(Show::Reset, Clip::Keep)]);
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0 + ms(16));
    assert!(!p.companion_clipped(C) && !p.shown_elsewhere(C));
    assert!(!p.animating(), "nothing owed");
    peek_pass(
        &mut p,
        &w,
        &peek_targets(),
        &peek_tape(0.0),
        0.0,
        &CRing,
        t0,
    );
    assert!(rx.try_recv().is_err());
    p.frame(t0 + ms(32), None, rests, &mut CRing);
    assert!(rx.try_recv().is_err(), "no frame either");
}

/// Companions: C has [`RING`], put back around it at once.
struct CRing;

impl Companions for CRing {
    fn companion(&self, id: WindowId) -> Option<Companion> {
        (id == C).then_some(Companion {
            window: RING,
            drawn: C_PEEK.size,
            by: 2.0,
            radius: 9.0,
            unstretched: false,
        })
    }

    fn settle(&mut self, _: WindowId, _: Rect) -> bool {
        false
    }
}

/// The statuses of `updates`: `c` for C's shows, the others shown.
fn c_answered(updates: &[WindowUpdate], c: MoveStatus) -> Vec<MoveStatus> {
    updates
        .iter()
        .map(|u| {
            if u.window == C.0 && matches!(u.show, Show::At { .. }) {
                c
            } else {
                MoveStatus::Moved
            }
        })
        .collect()
}

#[test]
fn a_tile_peeking_in_the_bridge_could_not_show_is_reset_with_its_ring_and_tried_a_few_times() {
    for status in [MoveStatus::NotApplied, MoveStatus::Failed(-1)] {
        let (p, rx) = animated();
        let mut p = p.with_clips(true);
        let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
        let t0 = Instant::now();
        peek_pass(
            &mut p,
            &w,
            &peek_targets(),
            &peek_tape(0.0),
            0.0,
            &CRing,
            t0,
        );
        let (batch, updates, _) = update(&rx);
        assert_eq!(entries(&updates, RING).len(), 1, "{updates:?}");
        let statuses = c_answered(&updates, status);
        answer(&mut p, batch, updates, statuses, t0);
        assert!(!p.peeking_shown.contains_key(&C));
        assert!(p.animating(), "its reset is owed");
        let mut sent = 1;
        let mut resets = Vec::new();
        for step in 1..20 {
            let at = t0 + ms(16 * step);
            p.frame(at, None, rests, &mut CRing);
            let Ok(Request::Update { batch, updates, .. }) = rx.try_recv() else {
                break;
            };
            if entries(&updates, C.0).contains(&(show_at(C_PEEK), clip_to(DISPLAY))) {
                sent += 1;
                assert_eq!(entries(&updates, RING).len(), 1, "with its ring");
            }
            resets.extend(
                updates
                    .iter()
                    .filter(|u| u.show == Show::Reset)
                    .map(|u| u.window),
            );
            let statuses = c_answered(&updates, status);
            answer(&mut p, batch, updates, statuses, at);
            if !p.animating() {
                break;
            }
        }
        assert_eq!(sent, RESET_ATTEMPTS, "{status:?}");
        resets.sort_unstable();
        assert_eq!(resets, [C.0, RING], "reset once given up, with its ring");
        assert!(!p.companion_clipped(C) && !p.shown_elsewhere(C));
        assert!(!p.animating());
        peek_pass(
            &mut p,
            &w,
            &peek_targets(),
            &peek_tape(0.0),
            0.0,
            &CRing,
            t0,
        );
        assert!(rx.try_recv().is_err(), "given up for that place");
    }
}

#[test]
fn a_tile_peeking_in_whose_frame_moved_or_was_resized_is_shown_again_from_there() {
    let (mut p, rx, _w, t0) = peeking(animated());
    // Its app lifts it in its corner, as AppKit does on its first park.
    let lifted = CORNER.offset(0.0, -31.0);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, lifted)]);
    let targets = [target(A, A_REST), target(B, B_REST), target(C, lifted)];
    peek_pass(&mut p, &w, &targets, &peek_tape(0.0), 0.0, &(), t0);
    let (batch, updates, _) = update(&rx);
    assert_eq!(
        entries(&updates, C.0),
        [(show_at(C_PEEK), clip_to(DISPLAY))],
        "shown at its place from where it is now"
    );
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    assert!(!p.animating());
    peek_pass(&mut p, &w, &targets, &peek_tape(0.0), 0.0, &(), t0);
    assert!(rx.try_recv().is_err(), "once");
    // Resized there (an AX resize) at the same place on the tape.
    let resized = Rect::new(lifted.origin.x, lifted.origin.y, 450.0, 400.0);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, resized)]);
    let targets = [target(A, A_REST), target(B, B_REST), target(C, resized)];
    peek_pass(&mut p, &w, &targets, &peek_tape(0.0), 0.0, &(), t0);
    let (batch, updates, _) = update(&rx);
    assert_eq!(
        entries(&updates, C.0),
        [(show_at(C_PEEK), clip_to(DISPLAY))]
    );
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    assert_eq!(p.peeking_shown.get(&C).and_then(|s| s.own), Some(resized));
    assert!(!p.animating());
}

#[test]
fn a_tile_peeking_in_before_its_border_was_made_is_shown_again_with_it() {
    let (mut p, rx, _w, t0) = peeking(animated());
    assert_eq!(
        p.peeking_shown.get(&C).map(|s| s.has_companion),
        Some(false)
    );
    assert!(p.shown_elsewhere(C), "its border is made, ordered out");
    // Its border made: the next frame takes it along, clipped with it.
    p.group(&[(C, RING)]);
    while rx.try_recv().is_ok() {}
    assert!(p.animating(), "a frame is owed");
    // Its border still settling from an earlier reset, as it is taken over.
    p.settling.insert(C, RING);
    p.frame(t0 + ms(16), None, rests, &mut CRing);
    let (batch, updates, _) = update(&rx);
    assert_eq!(
        entries(&updates, C.0),
        [(show_at(C_PEEK), clip_to(DISPLAY))]
    );
    let ring = entries(&updates, RING);
    assert_eq!(ring.len(), 1, "{updates:?}");
    assert_eq!(ring[0].1, clip_to(DISPLAY));
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0 + ms(16));
    assert!(p.companion_clipped(C));
    assert!(!p.keeps_border_out(C, true), "shown with it");
    assert!(!p.animating());
    // The late answer of that settling leaves it shown with its window.
    assert!(!p.settling.contains_key(&C));
    p.companion_settled(C);
    assert!(p.resets.is_empty() && p.companion_clipped(C));
    assert!(!p.animating());
    // Settling while it peeks in, it stays shown with it too.
    p.companions.remove(&C);
    p.settling.insert(C, RING);
    p.companion_settled(C);
    assert!(p.resets.is_empty());
    assert_eq!(p.companions.get(&C), Some(&RING));
}

#[test]
fn a_tile_resized_on_a_moving_camera_that_rests_peeking_in_is_never_seen_in_its_corner() {
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let p = &mut p;
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    peek_pass(p, &w, &tape_targets(0.0), &tape(0.0), 0.0, &(), t0);
    assert!(rx.try_recv().is_err());
    // On to 300, C narrower as it comes to peek in from its corner.
    let cx = 300.0;
    let narrow = Rect::new(C_REST.origin.x, 0.0, 400.0, 400.0);
    let c_peek = narrow.offset(-cx, 0.0);
    let corner = Rect::new(CORNER.origin.x, CORNER.origin.y, 400.0, 400.0);
    let tiles = [
        (A, hint(A_REST.offset(-cx, 0.0), cx, None)),
        (B, hint(B_REST.offset(-cx, 0.0), cx, None)),
        (C, peek_hint(c_peek, cx)),
    ];
    let targets = [
        target(A, A_REST.offset(-cx, 0.0)),
        target(B, B_REST.offset(-cx, 0.0)),
        target(C, corner),
    ];
    peek_pass(p, &w, &targets, &tiles, cx, &(), t0);
    answer_all(p, &rx, Some(MoveStatus::Moved));
    let frames = |id| {
        Some(match id {
            A => A_REST.offset(-cx, 0.0),
            B => B_REST.offset(-cx, 0.0),
            _ => corner,
        })
    };
    let mut seen = Vec::new();
    let mut rested = false;
    for step in 1..300 {
        let at = t0 + ms(16 * step);
        p.frame(at, None, frames, &mut ());
        let Ok(Request::Update { batch, updates, .. }) = rx.try_recv() else {
            if !p.animating() {
                break;
            }
            continue;
        };
        if !p.camera_moving(C) && !rested {
            rested = true;
            // The frame it rested in shows it at its place.
            assert_eq!(
                entries(&updates, C.0),
                [(show_at(c_peek), clip_to(DISPLAY))],
                "{updates:?}"
            );
        }
        seen.extend(entries(&updates, C.0));
        let n = updates.len();
        answer(p, batch, updates, moved(n), at);
        if !p.animating() {
            break;
        }
    }
    assert!(rested, "the camera rested");
    assert!(
        !seen.iter().any(|(s, _)| *s == Show::Reset),
        "never reset in its corner: {seen:?}"
    );
    assert!(p.peeking_shown.contains_key(&C) && !p.episodes.contains_key(&C));
    assert!(!p.animating());
}

fn failing_for(updates: &[WindowUpdate], window: u32, status: MoveStatus) -> Vec<MoveStatus> {
    updates
        .iter()
        .map(|u| {
            if u.window == window {
                status
            } else {
                MoveStatus::Moved
            }
        })
        .collect()
}

#[test]
fn a_camera_tile_whose_clipping_pass_entry_failed_is_clipped_again() {
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    scroll_pass(
        &mut p,
        &w,
        &tape_targets(0.0),
        &tape(0.0),
        0.0,
        Follow::No,
        t0,
    );
    let t = tape_targets(300.0);
    scroll_pass(&mut p, &w, &t, &tape(300.0), 300.0, Follow::No, t0);
    let (batch, updates, _) = update(&rx);
    assert_eq!(of(&updates, A).clip, clip_to(DISPLAY), "by the pass");
    let statuses = failing_for(&updates, A.0, MoveStatus::NotApplied);
    answer(&mut p, batch, updates, statuses, t0);
    let mut rings = Rings::default();
    p.frame(t0 + ms(16), None, |_| None, &mut rings);
    let (_, updates, _) = update(&rx);
    assert_eq!(
        of(&updates, A).clip,
        clip_to(DISPLAY),
        "the bridge never applied the clip"
    );
}

#[test]
fn a_camera_tile_whose_clipping_frame_entry_failed_is_clipped_again() {
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    scroll_pass(
        &mut p,
        &w,
        &tape_targets(0.0),
        &tape(0.0),
        0.0,
        Follow::No,
        t0,
    );
    let t = tape_targets(300.0);
    scroll_pass(&mut p, &w, &t, &tape(300.0), 300.0, Follow::No, t0);
    let (batch, updates, _) = update(&rx);
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    let narrower = Rect::new(0.0, 0.0, 1000.0, 500.0);
    for cam in p.cameras.values_mut() {
        cam.bounds = narrower;
    }
    let mut rings = Rings::default();
    let at = t0 + ms(16);
    p.frame(at, None, |_| None, &mut rings);
    let (batch, updates, _) = update(&rx);
    assert_eq!(of(&updates, A).clip, clip_to(narrower));
    let statuses = failing_for(&updates, A.0, MoveStatus::NotApplied);
    answer(&mut p, batch, updates, statuses, at);
    let at = t0 + ms(32);
    p.frame(at, None, |_| None, &mut rings);
    let (_, updates, _) = update(&rx);
    let a: Vec<_> = updates
        .iter()
        .filter(|u| u.window == A.0)
        .map(|u| (u.show, u.clip))
        .collect();
    assert!(
        a.iter().any(|(_, c)| *c == clip_to(narrower)),
        "the bridge never applied the narrower clip: {a:?}"
    );
}

#[test]
fn a_ring_settling_as_its_camera_moves_again_is_not_reset_unclipped() {
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    scroll_pass(
        &mut p,
        &w,
        &tape_targets(0.0),
        &tape(0.0),
        0.0,
        Follow::No,
        t0,
    );
    scroll_pass(
        &mut p,
        &w,
        &tape_targets(300.0),
        &tape(300.0),
        300.0,
        Follow::No,
        t0,
    );
    answer_all(&mut p, &rx, Some(MoveStatus::Moved));
    let own = |id: WindowId| {
        tape_targets(300.0)
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.frame)
    };
    let mut rings = Rings::default();
    let frame = |p: &mut Placer, rings: &mut Rings, at: Instant| -> Vec<WindowUpdate> {
        p.frame(at, None, own, rings);
        match rx.try_recv() {
            Ok(Request::Update { batch, updates, .. }) => {
                let n = updates.len();
                answer(p, batch, updates.clone(), moved(n), at);
                updates
            }
            _ => Vec::new(),
        }
    };
    let f1 = frame(&mut p, &mut rings, t0 + ms(16));
    assert!(
        f1.iter()
            .any(|u| u.window == RING && u.clip == clip_to(DISPLAY)),
        "{f1:?}"
    );
    let end = t0 + Duration::from_secs(10);
    let f2 = frame(&mut p, &mut rings, end);
    assert!(
        f2.iter().any(|u| u.window == A.0 && u.show == Show::Reset),
        "{f2:?}"
    );
    assert!(p.settling.contains_key(&A), "ring settling");
    // Another focus move before the border thread answered the settle.
    scroll_pass(
        &mut p,
        &w,
        &tape_targets(600.0),
        &tape(600.0),
        600.0,
        Follow::No,
        end,
    );
    while let Ok(Request::Update { batch, updates, .. }) = rx.try_recv() {
        let n = updates.len();
        answer(&mut p, batch, updates, moved(n), end);
    }
    let _f3 = frame(&mut p, &mut rings, end + ms(16));
    p.companion_settled(A);
    let f4 = frame(&mut p, &mut rings, end + ms(32));
    assert!(
        !f4.iter().any(|u| u.window == RING && u.show == Show::Reset),
        "reset mid-camera: {f4:?}"
    );
    assert!(p.companion_clipped(A));
}

#[test]
fn a_peeking_companion_whose_pass_entry_failed_clears_its_clip_record() {
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    let targets = [target(A, A_REST), target(B, B_REST), target(C, CORNER)];
    peek_pass(&mut p, &w, &targets, &peek_tape(0.0), 0.0, &CRing, t0);
    let (batch, updates, _) = update(&rx);
    assert!(
        updates
            .iter()
            .any(|u| u.window == RING && u.clip == clip_to(DISPLAY)),
        "{updates:?}"
    );
    assert!(p.companion_clipped(C));
    let statuses = failing_for(&updates, RING, MoveStatus::NotApplied);
    answer(&mut p, batch, updates, statuses, t0);
    assert!(
        !p.companion_clipped(C),
        "failed companion entry clears companion_clips"
    );
}

// --- Displays with none beside them ----------------------------------------------

/// Whether any entry clips to a rectangle.
fn clips_to_any(updates: &[WindowUpdate]) -> bool {
    updates.iter().any(|u| matches!(u.clip, Clip::To { .. }))
}

#[test]
fn a_single_display_camera_moves_windows_and_companions_without_global_clip() {
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    let (t, tiles) = (tape_targets(0.0), tape(0.0));
    scroll_pass_on(&mut p, &w, &t, &tiles, lone_camera(0.0), Follow::No, t0);
    let (t, tiles) = (tape_targets(300.0), tape(300.0));
    scroll_pass_on(&mut p, &w, &t, &tiles, lone_camera(300.0), Follow::No, t0);
    let (batch, updates, _) = update(&rx);
    assert!(matches!(of(&updates, A).show, Show::At { .. }));
    assert!(!clips_to_any(&updates), "by the pass: {updates:?}");
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    let mut rings = Rings::default();
    for step in 1..4 {
        let at = t0 + ms(16 * step);
        p.frame(at, None, |_| None, &mut rings);
        let (batch, updates, _) = update(&rx);
        let a = of(&updates, A);
        assert!(matches!(a.show, Show::At { .. }), "{a:?}");
        assert_eq!(a.clip, Clip::Keep);
        let ring = updates.iter().find(|u| u.window == RING).expect("A's ring");
        assert!(matches!(ring.show, Show::At { .. }), "{ring:?}");
        assert_eq!(ring.clip, Clip::Keep);
        assert!(!clips_to_any(&updates), "{updates:?}");
        let n = updates.len();
        answer(&mut p, batch, updates, moved(n), at);
    }
    assert!(p.viewport_sent.is_empty());
    assert!(p.companion_clips.is_empty());
    assert!(!p.companion_clipped(A));
    assert_eq!(p.viewport_wanted(A), None);
}

#[test]
fn a_single_display_peeking_tile_shows_without_global_clip() {
    // At rest, cut by the display's edge: nothing beside it to show on.
    let (p, rx) = placer(None);
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, PEEK)]);
    let t0 = Instant::now();
    let tiles = [(A, hint(PEEK, 0.0, Some(DISPLAY)))];
    let t = [target(A, PEEK)];
    scroll_pass_on(&mut p, &w, &t, &tiles, lone_camera(0.0), Follow::No, t0);
    assert!(rx.try_recv().is_err(), "no clip sent");
    assert_eq!(p.viewport_wanted(A), None);
    // Without a camera, the displays tell: none beside it.
    let hints: BTreeMap<WindowId, ScrollHint> = tiles.iter().copied().collect();
    p.apply(
        Placing {
            scroll_hints: &hints,
            ..placing(&w, &t, &[10], &(), t0, None)
        },
        &mut Vec::new(),
    );
    assert!(rx.try_recv().is_err(), "no clip sent");
    assert!(p.viewport_sent.is_empty());
    // Peeking in from where it is parked: shown at its place, unclipped.
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    peek_pass_on(
        &mut p,
        &w,
        &peek_targets(),
        &peek_tape(0.0),
        lone_camera(0.0),
        &(),
        t0,
    );
    let (_, updates, _) = update(&rx);
    assert_eq!(entries(&updates, C.0), [(show_at(C_PEEK), Clip::Keep)]);
    assert!(!clips_to_any(&updates), "{updates:?}");
    assert!(p.shown_elsewhere(C));
    assert_eq!(p.viewport_wanted(C), None);
    assert!(p.companion_clips.is_empty());
}

#[test]
fn unplugging_an_adjacent_display_releases_camera_and_peek_clips() {
    // A camera's window and its ring, clipped while a display is beside it.
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    let (t, tiles) = (tape_targets(0.0), tape(0.0));
    scroll_pass_on(&mut p, &w, &t, &tiles, camera(0.0), Follow::No, t0);
    let (t, tiles) = (tape_targets(300.0), tape(300.0));
    scroll_pass_on(&mut p, &w, &t, &tiles, camera(300.0), Follow::No, t0);
    let (batch, updates, _) = update(&rx);
    assert_eq!(of(&updates, A).clip, clip_to(DISPLAY));
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0);
    let mut rings = Rings::default();
    p.frame(t0 + ms(16), None, |_| None, &mut rings);
    let (batch, updates, _) = update(&rx);
    let ring = updates.iter().find(|u| u.window == RING).expect("A's ring");
    assert_eq!(ring.clip, clip_to(DISPLAY));
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0 + ms(16));
    assert!(p.viewport_sent.contains_key(&A) && p.companion_clipped(A));
    // The display beside it is gone: both released by the next frame.
    for cam in p.cameras.values_mut() {
        cam.adjacent_right = false;
    }
    p.frame(t0 + ms(32), None, |_| None, &mut rings);
    let (batch, updates, _) = update(&rx);
    assert_eq!(of(&updates, A).clip, Clip::Release);
    let ring = updates.iter().find(|u| u.window == RING).expect("A's ring");
    assert_eq!(ring.clip, Clip::Release);
    assert!(!clips_to_any(&updates), "{updates:?}");
    let n = updates.len();
    answer(&mut p, batch, updates, moved(n), t0 + ms(32));
    assert!(!p.viewport_sent.contains_key(&A));
    assert!(!p.companion_clipped(A));
    assert_eq!(p.viewport_wanted(A), None);
    // Released once: kept so afterwards.
    p.frame(t0 + ms(48), None, |_| None, &mut rings);
    let (_, updates, _) = update(&rx);
    assert_eq!(of(&updates, A).clip, Clip::Keep);
    let ring = updates.iter().find(|u| u.window == RING).expect("A's ring");
    assert_eq!(ring.clip, Clip::Keep);

    // A tile peeking in at rest, clipped while a display is beside it.
    let (mut p, rx, w, t0) = peeking(animated());
    peek_pass_on(
        &mut p,
        &w,
        &peek_targets(),
        &peek_tape(0.0),
        lone_camera(0.0),
        &(),
        t0 + ms(10),
    );
    // Shown there again by the pass, unclipped.
    let (_, updates, _) = update(&rx);
    assert_eq!(entries(&updates, C.0), [(show_at(C_PEEK), Clip::Release)]);
    assert_eq!(p.viewport_wanted(C), None);
}

#[test]
fn a_camera_spring_skips_frames_that_snap_to_the_same_physical_pixel() {
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    scroll_pass_on(
        &mut p,
        &w,
        &tape_targets(0.0),
        &tape(0.0),
        lone_camera(0.0),
        Follow::No,
        t0,
    );
    // Tiny move near rest: spring settles slowly over sub-pixel steps.
    scroll_pass_on(
        &mut p,
        &w,
        &tape_targets(4.0),
        &tape(4.0),
        lone_camera(4.0),
        Follow::No,
        t0,
    );
    answer_all(&mut p, &rx, Some(MoveStatus::Moved));
    let mut sent = 0usize;
    let mut idle = 0usize;
    for step in 1..60 {
        let at = t0 + ms(8 * step);
        p.frame(at, None, |_| None, &mut ());
        match rx.try_recv() {
            Ok(Request::Update { batch, updates, .. }) => {
                sent += 1;
                let n = updates.len();
                answer(&mut p, batch, updates, moved(n), at);
            }
            _ => {
                if p.animating() {
                    idle += 1;
                } else {
                    break;
                }
            }
        }
    }
    assert!(sent > 0 && idle > 0, "sent={sent} idle={idle}");
}

#[test]
fn a_failed_clip_release_on_a_camera_frame_is_retried() {
    let (p, rx) = animated();
    let mut p = p.with_clips(true);
    let w = on_display(&[(A, A_REST), (B, B_REST), (C, CORNER)]);
    let t0 = Instant::now();
    scroll_pass_on(
        &mut p,
        &w,
        &tape_targets(0.0),
        &tape(0.0),
        camera(0.0),
        Follow::No,
        t0,
    );
    scroll_pass_on(
        &mut p,
        &w,
        &tape_targets(300.0),
        &tape(300.0),
        camera(300.0),
        Follow::No,
        t0,
    );
    answer_all(&mut p, &rx, Some(MoveStatus::Moved));
    let mut rings = Rings::default();
    p.frame(t0 + ms(16), None, |_| None, &mut rings);
    answer_all(&mut p, &rx, Some(MoveStatus::Moved));
    // Unplug adjacent display -> Release fails -> must retry Release next frame.
    for cam in p.cameras.values_mut() {
        cam.adjacent_right = false;
    }
    p.frame(t0 + ms(32), None, |_| None, &mut rings);
    let (batch, updates, _) = update(&rx);
    assert_eq!(of(&updates, A).clip, Clip::Release);
    let statuses = failing_for(&updates, A.0, MoveStatus::NotApplied);
    answer(&mut p, batch, updates, statuses, t0 + ms(32));
    p.frame(t0 + ms(48), None, |_| None, &mut rings);
    let (_, updates, _) = update(&rx);
    assert_eq!(of(&updates, A).clip, Clip::Release, "retried Release");
}
