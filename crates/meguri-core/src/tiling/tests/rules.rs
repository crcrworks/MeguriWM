use super::*;

#[test]
fn window_rules_float_or_tile_a_window_as_it_is_first_managed() {
    use window_rule::Static;
    let mut world = world();
    let mut t = tiling();
    reconfigure(&mut t, |c| {
        c.window_rules = vec![window_rule(vec![Static::Float(true)])]
    });
    open(&mut world, 1, 10, STANDARD);
    assert_eq!(frames(&mut t, &world), [], "floats where it is");
    assert!(!t.is_tiled(WindowId(1)));
    reconfigure(&mut t, |c| {
        c.window_rules = vec![window_rule(vec![Static::Float(false), Static::Pin(true)])]
    });
    open(&mut world, 2, 10, FIXED); // fixed size: would float
    assert_eq!(frames(&mut t, &world), [(2, VISIBLE)]);
    assert!(!t.is_pinned(WindowId(2)), "a tile is not pinned");
    reconfigure(&mut t, |c| {
        c.window_rules = vec![window_rule(vec![Static::Float(true)])]
    });
    assert_eq!(
        frames(&mut t, &world),
        [(2, VISIBLE)],
        "rules made later leave the windows managed be"
    );
}

#[test]
fn a_window_on_all_spaces_is_not_managed_or_parked() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    t.update(&world);
    open_with(&mut world, 2, 10, FIXED | WindowTags::ON_ALL_SPACES, FLOAT);
    assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
    assert_eq!(t.workspace_of(WindowId(2)), None);
    t.command(&world, go(2), None);
    let targets = frames(&mut t, &world);
    assert_eq!(
        targets,
        [(1, PARKED)],
        "the sticky window stays where it is"
    );
    assert!(!t.is_parked(WindowId(2)));
}

#[test]
fn a_window_floated_by_a_rule_floats_still_when_it_becomes_tileable() {
    use window_rule::Static;
    let mut world = world();
    let mut t = tiling();
    reconfigure(&mut t, |c| {
        c.window_rules = vec![window_rule(vec![Static::Float(true), Static::Pin(true)])]
    });
    open(&mut world, 1, 10, FIXED); // fixed size: floats anyway
    assert_eq!(frames(&mut t, &world), []);
    assert!(t.is_pinned(WindowId(1)));
    open(&mut world, 1, 10, STANDARD); // the app made it resizable
    assert_eq!(frames(&mut t, &world), [], "floats still");
    assert!(!t.is_tiled(WindowId(1)));
    assert!(t.is_pinned(WindowId(1)), "and stays pinned");
}

#[test]
fn a_window_rule_opens_a_window_in_its_workspace_shown_or_quietly() {
    let mut world = world();
    let mut t = started(&mut world);
    reconfigure(&mut t, |c| c.window_rules = vec![to_workspace(3, false)]);
    open(&mut world, 2, 10, STANDARD);
    t.update(&world);
    assert_eq!(t.workspace_of(WindowId(2)), ws(3));
    assert_eq!(shown(&t), 3, "the workspace is shown");
    assert_eq!(
        t.take_focus(),
        None,
        "macOS focuses it: its app is in front"
    );
    focus(&mut world, 2);
    t.update(&world);
    reconfigure(&mut t, |c| c.window_rules = vec![to_workspace(5, true)]);
    open(&mut world, 4, 10, STANDARD);
    focus(&mut world, 4);
    let targets = frames(&mut t, &world);
    assert_eq!(t.workspace_of(WindowId(4)), ws(5));
    assert_eq!(shown(&t), 3, "silent: macOS focusing it shows nothing");
    assert!(targets.contains(&(4, PARKED)), "{targets:?}");
    assert_eq!(t.take_focus(), Some(WindowId(2)));
    assert_eq!(t.take_focus(), None);
    focus(&mut world, 2);
    t.update(&world);
    focus(&mut world, 4);
    t.update(&world);
    assert_eq!(shown(&t), 5, "focused later, it shows its workspace");
}

#[test]
fn a_quiet_window_gives_the_focus_back_whenever_macos_reports_it() {
    let launch = |focus_first: bool| {
        let mut world = world();
        let mut t = started(&mut world);
        reconfigure(&mut t, |c| c.window_rules = vec![to_workspace(5, true)]);
        // The app starting: no window focused for a moment.
        world.apply(Event::FocusedWindowChanged {
            pid: Pid(10),
            id: None,
        });
        t.update(&world);
        if focus_first {
            // Its focus reported before the window is seen.
            focus(&mut world, 4);
            t.update(&world);
        }
        open(&mut world, 4, 10, STANDARD);
        t.update(&world);
        focus(&mut world, 4);
        t.update(&world);
        assert_eq!(shown(&t), 1, "focus first: {focus_first}");
        assert_eq!(
            t.take_focus(),
            Some(WindowId(1)),
            "focus first: {focus_first}"
        );
    };
    launch(false);
    launch(true);
}

#[test]
fn a_window_of_an_app_behind_is_not_kept_quiet_and_is_focused_when_switched_to() {
    let mut world = world();
    let mut t = tiling_both();
    open(&mut world, 1, 20, STANDARD);
    activate(&mut world, 20, Some(1));
    t.update(&world);
    reconfigure(&mut t, |c| c.window_rules = vec![to_workspace(5, true)]);
    open(&mut world, 4, 10, STANDARD);
    t.update(&world);
    assert_eq!(t.take_focus(), None);
    focus(&mut world, 4);
    t.update(&world);
    assert_eq!(shown(&t), 5);
    assert_eq!(t.take_focus(), None);
    activate(&mut world, 20, Some(1));
    t.update(&world);
    reconfigure(&mut t, |c| c.window_rules = vec![to_workspace(7, false)]);
    open(&mut world, 6, 10, STANDARD);
    t.update(&world);
    assert_eq!(shown(&t), 7);
    assert_eq!(t.take_focus(), Some(WindowId(6)));
}

#[test]
fn windows_open_before_meguriwm_started_switch_nothing() {
    let mut world = world();
    let mut t = tiling();
    reconfigure(&mut t, |c| c.window_rules = vec![to_workspace(3, false)]);
    open(&mut world, 1, 10, STANDARD);
    open(&mut world, 2, 10, STANDARD);
    t.update(&world);
    assert_eq!(t.workspace_of(WindowId(1)), ws(3));
    assert_eq!(shown(&t), 1);
    assert_eq!(t.take_switches(), []);
    assert_eq!(t.take_focus(), None);
}

#[test]
fn windows_of_the_session_taken_up_keep_their_workspace() {
    let mut world = world();
    let mut t = started(&mut world);
    let mut again = tiling();
    reconfigure(&mut again, |c| {
        c.window_rules = vec![to_workspace(3, false)]
    });
    again.resume(t.session(&world));
    again.update(&world);
    assert_eq!(again.workspace_of(WindowId(1)), ws(1));
    t.update(&world);
}

#[test]
fn window_rules_size_place_and_pin_a_floating_window() {
    use window_rule::{Static, Vec2};
    let mut world = world();
    let mut t = tiling();
    reconfigure(&mut t, |c| {
        c.window_rules = vec![window_rule(vec![
            Static::Float(true),
            Static::Size(Some(Vec2::parse("500 400").unwrap())),
            Static::Center(true),
            Static::Pin(true),
        ])]
    });
    open(&mut world, 1, 10, STANDARD);
    assert_eq!(
        frames(&mut t, &world),
        [(1, Rect::new(250.0, 130.0, 500.0, 400.0))],
        "centred in the visible frame"
    );
    assert!(t.is_pinned(WindowId(1)));
    reconfigure(&mut t, |c| {
        c.window_rules = vec![window_rule(vec![Static::Move(Some(
            Vec2::parse("monitor_w-window_w 0").unwrap(),
        ))])]
    });
    open(&mut world, 2, 10, FIXED);
    assert!(
        frames(&mut t, &world).contains(&(2, Rect::new(700.0, 30.0, 300.0, 200.0))),
        "from the top-left of the visible frame"
    );
}

#[test]
fn a_window_shown_tiny_is_placed_once_it_has_a_size() {
    use window_rule::Static;
    let mut world = world();
    let mut t = started(&mut world);
    reconfigure(&mut t, |c| {
        c.window_rules = vec![window_rule(vec![Static::Float(true), Static::Center(true)])]
    });
    open_with(&mut world, 2, 10, STANDARD, Rect::new(10.0, 40.0, 1.0, 1.0));
    let targets = frames(&mut t, &world);
    assert!(!targets.iter().any(|(id, _)| *id == 2), "{targets:?}");
    open_with(
        &mut world,
        2,
        10,
        STANDARD,
        Rect::new(10.0, 40.0, 300.0, 200.0),
    );
    assert!(frames(&mut t, &world).contains(&(2, Rect::new(350.0, 230.0, 300.0, 200.0))));
}
