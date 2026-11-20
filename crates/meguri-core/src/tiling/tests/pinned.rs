use super::*;

#[test]
fn a_pinned_window_goes_along_to_every_workspace_shown_and_keeps_the_focus() {
    let mut world = world();
    let mut t = tiling();
    let float = FLOAT;
    put(&mut world, 1, FIXED, float);
    tiles(&mut t, &mut world, &[2]);
    settle(&mut t, &mut world);
    focus(&mut world, 1);
    t.update(&world);
    assert_eq!(
        t.command(&world, Command::Pin(Toggle::Toggle), Some(WindowId(2))),
        Effect::None
    );
    assert_eq!(
        t.command(&world, Command::Pin(Toggle::Off), None),
        Effect::None
    );
    assert_eq!(
        t.command(&world, Command::Pin(Toggle::Toggle), None),
        Effect::Relayout
    );
    assert!(t.is_pinned(WindowId(1)));
    assert_eq!(
        t.command(&world, Command::Pin(Toggle::On), None),
        Effect::None
    );
    assert_eq!(t.command(&world, go(2), None), Effect::Switched(None));
    assert_eq!(t.workspace_of(WindowId(1)), ws(2));
    let targets = frames(&mut t, &world);
    assert!(targets.iter().all(|(id, _)| *id == 2), "{targets:?}");
    assert!(!t.is_parked(WindowId(1)));
    assert!(t.is_parked(WindowId(2)));
    t.command(&world, Command::Workspace(WorkspaceRef::Relative(3)), None);
    assert_eq!(t.workspace_of(WindowId(1)), ws(5));
    t.command(&world, Command::Pin(Toggle::Toggle), None);
    t.command(&world, go(1), None);
    assert_eq!(t.workspace_of(WindowId(1)), ws(5));
    assert!(frames(&mut t, &world).contains(&(1, PARKED)));
}

#[test]
fn a_pinned_window_moved_to_a_hidden_workspace_stays_shown_there() {
    let mut world = world();
    let mut t = tiling();
    pinned_window(&mut t, &mut world);
    t.command(&world, silently(3), Some(WindowId(1)));
    assert_eq!(frames(&mut t, &world), []);
    assert!(!t.is_parked(WindowId(1)));
    t.command(&world, go(2), None);
    assert_eq!(frames(&mut t, &world), []);
    assert_eq!(t.workspace_of(WindowId(1)), ws(3));
    t.command(&world, Command::Pin(Toggle::Off), Some(WindowId(1)));
    assert_eq!(t.workspace_of(WindowId(1)), ws(2));
    assert_eq!(frames(&mut t, &world), []);
    t.command(&world, go(1), None);
    assert_eq!(frames(&mut t, &world), [(1, PARKED)]);
}

#[test]
fn a_pinned_window_focused_in_a_hidden_workspace_joins_the_one_shown() {
    let mut world = world();
    let mut t = tiling();
    pinned_window(&mut t, &mut world);
    t.command(&world, silently(3), Some(WindowId(1)));
    t.update(&world);
    focus(&mut world, 1);
    t.update(&world);
    assert_eq!(shown(&t), 1);
    assert_eq!(t.workspace_of(WindowId(1)), ws(1));
}

#[test]
fn a_pinned_window_goes_along_only_on_its_own_space() {
    let mut world = world();
    side_by_side(&mut world);
    let mut t = tiling();
    put(&mut world, 1, FIXED, Rect::new(1200.0, 100.0, 300.0, 200.0));
    open_at(&mut world, 2, Rect::new(100.0, 100.0, 300.0, 200.0));
    t.update(&world);
    t.command(&world, Command::Pin(Toggle::On), Some(WindowId(1)));
    t.command(&world, go(3), Some(WindowId(2)));
    assert_eq!(t.workspace_of(WindowId(1)), ws(2));
    t.command(&world, go(4), Some(WindowId(1)));
    assert_eq!(t.workspace_of(WindowId(1)), ws(4));
}

#[test]
fn workspace_rules_count_the_pinned_windows() {
    let mut world = world();
    let mut t = tiling_ruled(vec![wide_rule("w[p1]")]);
    pinned_window(&mut t, &mut world);
    open(&mut world, 2, 10, STANDARD);
    let narrow = [(2, Rect::new(300.0, 30.0, 400.0, 600.0))];
    assert_eq!(frames(&mut t, &world), narrow);
    t.command(&world, silently(2), Some(WindowId(2)));
    t.update(&world);
    t.command(&world, go(2), None);
    assert_eq!(frames(&mut t, &world), narrow);
    t.command(&world, Command::Pin(Toggle::Off), Some(WindowId(1)));
    assert_eq!(frames(&mut t, &world), [(2, VISIBLE)]);
}

#[test]
fn a_pinned_window_coming_back_joins_the_workspace_shown() {
    let mut world = world();
    let mut t = tiling();
    let float = FLOAT;
    put(&mut world, 1, FIXED, float);
    t.update(&world);
    t.command(&world, Command::Pin(Toggle::On), Some(WindowId(1)));
    put(&mut world, 1, FIXED | WindowTags::MINIATURIZED, float);
    t.update(&world);
    assert!(t.is_pinned(WindowId(1)));
    t.command(&world, go(2), None);
    put(&mut world, 1, FIXED, float);
    t.update(&world);
    assert_eq!(t.workspace_of(WindowId(1)), ws(2));
    assert!(t.is_pinned(WindowId(1)));
    let session = t.session(&world);
    assert!(
        session
            .windows
            .iter()
            .any(|w| w.id == WindowId(1) && w.pinned)
    );
    let mut again = tiling();
    again.resume(session);
    again.update(&world);
    assert!(again.is_pinned(WindowId(1)));
}
