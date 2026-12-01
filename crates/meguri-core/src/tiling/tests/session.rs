use super::*;

#[test]
fn a_session_taken_up_puts_every_window_back_in_its_workspace_and_place() {
    let mut world = world();
    let mut t = tiling();
    let float = FLOAT;
    for id in 1..=4 {
        open(&mut world, id, 10, STANDARD);
    }
    put(&mut world, 5, FIXED, float);
    t.update(&world);
    t.command(&world, Command::Resize { x: 120, y: 0 }, Some(WindowId(1)));
    t.command(&world, Command::Float(Toggle::On), Some(WindowId(2)));
    t.update(&world);
    t.command(&world, silently(3), Some(WindowId(4)));
    t.update(&world);
    let mut before = sorted(frames(&mut t, &world));
    before.retain(|(id, _)| *id != 2);
    assert_eq!(shown(&t), 1);
    let session = saved(&t, &world);

    // The windows come back one by one, the other way round, as an app at a time
    // is observed: each goes where it was.
    let mut later = self::world();
    let mut again = tiling();
    again.resume(session.clone());
    for id in [5, 4, 3, 2, 1] {
        let w = world.window(WindowId(id)).unwrap();
        put(&mut later, id, w.tags.0, w.frame);
        again.update(&later);
    }
    assert_eq!(targets(&again), before);
    assert_eq!(
        again.workspace_of(WindowId(4)).and_then(|w| w.number()),
        Some(3)
    );
    assert!(!again.is_tiled(WindowId(2)));
    let mut third = tiling();
    third.resume(saved(&again, &later));
    assert_eq!(sorted(frames(&mut third, &later)), before);

    t.command(&world, go(3), None);
    let laid = sorted(frames(&mut t, &world));
    let mut fourth = tiling();
    fourth.resume(saved(&t, &world));
    assert_eq!(sorted(frames(&mut fourth, &world)), laid);
    assert_eq!(shown(&fourth), 3);
}

#[test]
fn a_window_number_of_another_process_is_a_new_window() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    open(&mut world, 2, 10, STANDARD);
    t.update(&world);
    t.command(&world, silently(2), Some(WindowId(2)));
    t.update(&world);
    let mut session = saved(&t, &world);
    for w in &mut session.windows {
        if w.id == WindowId(2) {
            w.pid = Pid(11);
        }
    }
    let mut again = tiling();
    again.resume(session);
    assert_eq!(again.update(&world).len(), 2);
    assert_eq!(
        again.workspace_of(WindowId(2)).and_then(|w| w.number()),
        Some(1)
    );
}

#[test]
fn a_floating_window_left_in_its_corner_goes_back_where_it_was() {
    let mut world = world();
    let mut t = tiling();
    let float = FLOAT;
    put(&mut world, 1, FIXED, float);
    t.update(&world);
    t.command(&world, go(2), None);
    t.update(&world);
    // MeguriWM ended without putting it back (it was killed).
    put(&mut world, 1, FIXED, PARKED);
    let session = saved(&t, &world);
    let mut again = tiling();
    again.resume(session.clone());
    assert_eq!(frames(&mut again, &world), [(1, PARKED)]);
    assert_eq!(again.unparked(&world).first().map(|t| t.frame), Some(float));
    again.command(&world, go(1), None);
    assert_eq!(frames(&mut again, &world), [(1, float)]);
    put(&mut world, 1, FIXED, float);
    let mut again = tiling();
    again.resume(session);
    assert_eq!(frames(&mut again, &world), [(1, PARKED)]);
    again.command(&world, go(1), None);
    put(&mut world, 1, FIXED, PARKED);
    assert_eq!(frames(&mut again, &world), [(1, float)]);
}

#[test]
fn a_tree_stops_being_rebuilt_once_the_user_changes_it_or_a_new_window_joins() {
    let mut world = world();
    let mut t = tiling();
    for id in 1..=3 {
        open(&mut world, id, 10, STANDARD);
    }
    t.update(&world);
    t.command(&world, Command::Resize { x: 120, y: 0 }, Some(WindowId(1)));
    let session = saved(&t, &world);
    let shape = |t: &Tiling| t.session(&world).layouts[0].1.clone();

    let mut later = self::world();
    let mut again = tiling();
    again.resume(session.clone());
    open(&mut later, 2, 10, STANDARD);
    open(&mut later, 3, 10, STANDARD);
    again.update(&later);
    assert_eq!(shape(&again), shape(&t));
    again.command(&later, Command::Swap(Direction::Right), Some(WindowId(2)));
    again.update(&later);
    open(&mut later, 1, 10, STANDARD);
    again.update(&later);
    let ids = |t: &Tiling, w: &World| t.session(w).layouts[0].1.windows();
    assert_eq!(ids(&again, &later), [WindowId(3), WindowId(2), WindowId(1)]);

    let mut later = self::world();
    let mut again = tiling();
    again.resume(session);
    open(&mut later, 2, 10, STANDARD);
    open(&mut later, 9, 10, STANDARD);
    again.update(&later);
    open(&mut later, 1, 10, STANDARD);
    again.update(&later);
    assert_eq!(ids(&again, &later), [WindowId(2), WindowId(9), WindowId(1)]);
}

#[test]
fn a_tile_carried_when_saved_comes_back_where_it_was_picked_up() {
    let mut world = world();
    let mut t = tiling();
    for id in 1..=3 {
        open(&mut world, id, 10, STANDARD);
    }
    t.update(&world);
    t.command(&world, Command::Resize { x: 120, y: 0 }, Some(WindowId(1)));
    let before = sorted(frames(&mut t, &world));
    assert!(t.begin_drag(&world, Grab::Move, WindowId(2), at(800.0, 200.0)));
    t.drag_to(&world, at(300.0, 300.0));
    t.update(&world);
    assert_eq!(t.carrying(), Some(WindowId(2)));
    let mut again = tiling();
    again.resume(saved(&t, &world));
    assert_eq!(sorted(frames(&mut again, &world)), before);
}

#[test]
fn a_special_workspace_open_comes_back_with_the_session() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    t.update(&world);
    t.command(&world, toggle(), None);
    open(&mut world, 2, 10, STANDARD);
    open(&mut world, 3, 10, STANDARD);
    let before = sorted(frames(&mut t, &world));
    let session = saved(&t, &world);
    assert_eq!(session.special, [(main(), magic())]);
    let mut again = tiling();
    again.resume(session);
    assert_eq!(sorted(frames(&mut again, &world)), before);
    assert_eq!(again.workspace_of(WindowId(3)), Some(scratch()));
    close(&mut world, 2);
    close(&mut world, 3);
    again.update(&world);
    assert_eq!(again.open_special(main()), None);
}

#[test]
fn a_special_workspace_taken_up_without_its_windows_closes_once_they_are_listed() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    t.update(&world);
    t.command(&world, toggle(), None);
    open(&mut world, 2, 10, STANDARD);
    t.update(&world);
    let session = saved(&t, &world);
    // 2 closed while `run` was stopped; its app still runs.
    close(&mut world, 2);
    let mut again = tiling();
    again.resume(session);
    again.update(&world);
    assert_eq!(
        again.open_special(main()),
        Some(magic()),
        "it may still come"
    );
    world.take_listing();
    world.apply(Event::WindowsListed(vec![WindowId(1)]));
    assert!(world.is_synced());
    again.update(&world);
    assert_eq!(again.open_special(main()), None);
    open(&mut world, 3, 10, STANDARD);
    again.update(&world);
    assert_eq!(again.workspace_of(WindowId(3)), ws(1));
}

#[test]
fn the_workspaces_of_each_display_come_back_with_the_session() {
    let (mut t, mut world) = two_displays();
    t.command(&world, go(3), None);
    // Not left on a window hidden, which would show its workspace again.
    world.apply(Event::FocusedWindowChanged {
        pid: Pid(10),
        id: None,
    });
    let session = saved(&t, &world);
    let mut again = tiling();
    again.resume(session);
    again.update(&world);
    assert_eq!(
        (again.shown(upper()), again.shown(lower())),
        (Some(3), Some(2))
    );
    assert_eq!(again.monitor_of(Workspace::numbered(1)), Some(upper()));
    assert_eq!((on(&again, 1), on(&again, 2)), (Some(1), Some(2)));
}

#[test]
fn a_new_window_seen_with_the_saved_ones_goes_in_after_they_are_back() {
    let mut world = world();
    let mut t = tiling();
    for id in 1..=3 {
        open(&mut world, id, 10, STANDARD);
    }
    t.update(&world);
    t.command(&world, Command::Resize { x: 120, y: 0 }, Some(WindowId(1)));
    let session = saved(&t, &world);
    open(&mut world, 9, 10, STANDARD);
    let expected = sorted(frames(&mut t, &world));
    let mut again = tiling();
    again.resume(session);
    assert_eq!(sorted(frames(&mut again, &world)), expected);
}
