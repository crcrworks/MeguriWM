use super::*;

#[test]
fn monitor_selectors_read_as_hyprland_s() {
    assert_eq!(MonitorRef::parse("current"), Some(MonitorRef::Current));
    assert_eq!(
        MonitorRef::parse("l"),
        Some(MonitorRef::Direction(Direction::Left))
    );
    assert_eq!(
        MonitorRef::parse("b"),
        Some(MonitorRef::Direction(Direction::Down))
    );
    assert_eq!(MonitorRef::parse("+1"), Some(MonitorRef::Relative(1)));
    assert_eq!(MonitorRef::parse("-2"), Some(MonitorRef::Relative(-2)));
    assert_eq!(MonitorRef::parse("+x"), None);
    assert_eq!(MonitorRef::parse("1"), Some(MonitorRef::Index(1)));
    assert_eq!(
        MonitorRef::parse("desc:DELL"),
        Some(MonitorRef::Desc(Label::new("DELL")))
    );
    assert_eq!(
        MonitorRef::parse("Built-in Retina Display"),
        Some(MonitorRef::Named(Label::new("Built-in Retina Display")))
    );
    assert_eq!(MonitorRef::parse(" "), None);
}

#[test]
fn each_display_shows_a_workspace_of_its_own() {
    let (mut t, world) = two_displays();
    assert_eq!((t.shown(upper()), t.shown(lower())), (Some(1), Some(2)));
    assert_eq!((on(&t, 1), on(&t, 2)), (Some(1), Some(2)));
    assert_eq!(t.focused_monitor(), Some(upper()));
    assert_eq!(sorted(frames(&mut t, &world)), [(1, VISIBLE), (2, LOWER)]);
    assert_eq!(t.take_switches(), []);
}

#[test]
fn switching_to_a_workspace_on_another_display_focuses_that_display() {
    let (mut t, mut world) = two_displays();
    assert_eq!(
        t.command(&world, go(2), None),
        Effect::Switched(Some(WindowId(2)))
    );
    assert_eq!(t.focused_monitor(), Some(lower()));
    assert_eq!(t.take_warp(&world), Some(LOWER.center()));
    assert_eq!((t.shown(upper()), t.shown(lower())), (Some(1), Some(2)));
    focus(&mut world, 2);
    open_at(&mut world, 3, Rect::new(100.0, 100.0, 300.0, 200.0));
    t.update(&world);
    assert_eq!(on(&t, 3), Some(2));
    t.command(&world, go(4), None);
    assert_eq!((t.shown(upper()), t.shown(lower())), (Some(1), Some(4)));
    assert_eq!(t.monitor_of(Workspace::numbered(4)), Some(lower()));
}

#[test]
fn the_pointer_on_another_display_focuses_it() {
    let (mut t, mut world) = two_displays();
    assert!(t.pointer_moved(&world, at(500.0, 900.0)));
    assert!(!t.pointer_moved(&world, at(600.0, 900.0)));
    assert_eq!(t.focused_monitor(), Some(lower()));
    open_at(&mut world, 3, Rect::new(100.0, 100.0, 300.0, 200.0));
    t.update(&world);
    assert_eq!(on(&t, 3), Some(2));
    reconfigure(&mut t, |c| {
        c.monitors = MonitorSettings {
            mouse_focuses: false,
            ..MonitorSettings::default()
        }
    });
    assert!(!t.pointer_moved(&world, at(500.0, 100.0)));
    assert_eq!(t.focused_monitor(), Some(lower()));
}

#[test]
fn a_display_is_focused_by_name_direction_or_place() {
    let (mut t, world) = two_displays();
    let focus_on = |t: &mut Tiling, to| t.command(&world, Command::FocusMonitor(to), None);
    assert_eq!(
        focus_on(&mut t, MonitorRef::Direction(Direction::Down)),
        Effect::Focus(WindowId(2))
    );
    assert_eq!(t.take_warp(&world), Some(LOWER.center()));
    assert_eq!(
        focus_on(&mut t, MonitorRef::Index(0)),
        Effect::Focus(WindowId(1))
    );
    assert_eq!(
        focus_on(&mut t, MonitorRef::Relative(1)),
        Effect::Focus(WindowId(2))
    );
    assert_eq!(
        focus_on(&mut t, MonitorRef::Relative(1)),
        Effect::Focus(WindowId(1))
    );
    assert_eq!(
        focus_on(&mut t, MonitorRef::Named(Label::new("LOWER"))),
        Effect::Focus(WindowId(2))
    );
    assert_eq!(
        focus_on(&mut t, MonitorRef::Desc(Label::new("Upp"))),
        Effect::Focus(WindowId(1))
    );
    assert_eq!(
        focus_on(&mut t, MonitorRef::Direction(Direction::Up)),
        Effect::None
    );
}

#[test]
fn focus_in_a_direction_goes_on_to_the_next_display() {
    let (mut t, world) = two_displays();
    assert_eq!(
        t.command(&world, Command::Focus(Direction::Down), Some(WindowId(1))),
        Effect::Focus(WindowId(2))
    );
    assert_eq!(t.focused_monitor(), Some(lower()));
    assert_eq!(
        t.command(&world, Command::Focus(Direction::Down), Some(WindowId(2))),
        Effect::None
    );
    reconfigure(&mut t, |c| {
        c.monitors = MonitorSettings {
            direction_fallback: false,
            ..MonitorSettings::default()
        }
    });
    assert_eq!(
        t.command(&world, Command::Focus(Direction::Up), Some(WindowId(2))),
        Effect::None
    );
}

#[test]
fn a_window_moves_to_another_display() {
    let (mut t, mut world) = two_displays();
    open_at(&mut world, 3, FLOAT);
    settle(&mut t, &mut world);
    let to_lower = Command::MoveToMonitor {
        to: MonitorRef::Direction(Direction::Down),
        follow: false,
    };
    t.command(&world, to_lower, Some(WindowId(3)));
    assert_eq!(on(&t, 3), Some(2));
    assert_eq!(t.focused_monitor(), Some(upper()));
    let laid = sorted(frames(&mut t, &world));
    assert!(
        laid.iter()
            .all(|(id, f)| (*id == 1) == (f.max_y() <= 630.0)),
        "{laid:?}"
    );
    let to_upper = Command::MoveToMonitor {
        to: MonitorRef::Direction(Direction::Up),
        follow: true,
    };
    t.command(&world, to_upper, Some(WindowId(2)));
    assert_eq!(on(&t, 2), Some(1));
    assert_eq!(t.focused_monitor(), Some(upper()));
}

#[test]
fn a_tile_moved_past_the_edge_of_its_display_goes_onto_the_next() {
    let (mut t, world) = two_displays();
    assert_eq!(
        t.command(&world, Command::Move(Direction::Down), Some(WindowId(1))),
        Effect::Relayout
    );
    assert_eq!(on(&t, 1), Some(2));
    assert_eq!(t.focused_monitor(), Some(lower()));
    assert_eq!(t.shown(upper()), Some(1));
}

#[test]
fn a_tile_on_the_edge_of_its_area_reaches_over_the_outer_gap_and_the_menu_bar() {
    let (mut t, mut world) = two_displays();
    reconfigure(&mut t, |c| c.gaps = Gaps::even(5.0, 20.0));
    open_at(&mut world, 3, Rect::new(100.0, 900.0, 300.0, 200.0));
    settle(&mut t, &mut world);
    assert_eq!(on(&t, 3), Some(1), "opened on the display focused");
    t.command(
        &world,
        Command::MoveToMonitor {
            to: MonitorRef::Direction(Direction::Down),
            follow: false,
        },
        Some(WindowId(3)),
    );
    settle(&mut t, &mut world);
    let laid = sorted(frames(&mut t, &world));
    assert!(
        laid.iter().all(|(id, f)| *id == 1 || f.origin.y == 680.0),
        "{laid:?}"
    );
    assert_eq!(
        t.command(&world, Command::Move(Direction::Up), Some(WindowId(3))),
        Effect::Relayout
    );
    assert_eq!(on(&t, 3), Some(1));
    assert_eq!(
        t.command(&world, Command::Move(Direction::Down), Some(WindowId(3))),
        Effect::Relayout
    );
    assert_eq!(on(&t, 3), Some(2));
}

#[test]
fn workspaces_move_between_displays_and_trade_places() {
    let (mut t, world) = two_displays();
    let down = MonitorRef::Direction(Direction::Down);
    t.command(
        &world,
        Command::MoveWorkspace {
            workspace: None,
            to: down,
        },
        None,
    );
    assert_eq!(t.monitor_of(Workspace::numbered(1)), Some(lower()));
    assert_eq!(t.shown(lower()), Some(1));
    assert_eq!(t.focused_monitor(), Some(lower()));
    let upper_shows = t.shown(upper()).unwrap();
    assert!(![1, 2].contains(&upper_shows), "{upper_shows}");
    t.command(
        &world,
        Command::WorkspaceHere(WorkspaceRef::Number(2)),
        None,
    );
    assert_eq!(t.shown(lower()), Some(2));
    assert_eq!(t.monitor_of(Workspace::numbered(1)), Some(lower()));
    t.command(&world, Command::FocusMonitor(MonitorRef::Index(0)), None);
    t.command(
        &world,
        Command::WorkspaceHere(WorkspaceRef::Number(2)),
        None,
    );
    assert_eq!(
        (t.shown(upper()), t.shown(lower())),
        (Some(2), Some(upper_shows))
    );
    t.command(
        &world,
        Command::SwapMonitors(MonitorRef::Current, down),
        None,
    );
    assert_eq!(
        (t.shown(upper()), t.shown(lower())),
        (Some(upper_shows), Some(2))
    );
}

#[test]
fn a_display_unplugged_hands_its_workspaces_over_and_takes_them_back() {
    let (mut t, mut world) = two_displays();
    world.apply(Event::DisplaysChanged(vec![upper_display()]));
    t.update(&world);
    assert_eq!(t.monitor_of(Workspace::numbered(2)), Some(upper()));
    assert_eq!(t.shown(upper()), Some(1));
    assert_eq!(t.shown(lower()), None);
    t.command(&world, go(2), None);
    assert_eq!(t.shown(upper()), Some(2));
    world.apply(Event::DisplaysChanged(vec![
        upper_display(),
        lower_display(),
    ]));
    settle(&mut t, &mut world);
    assert_eq!((t.shown(upper()), t.shown(lower())), (Some(1), Some(2)));
    assert_eq!(t.monitor_of(Workspace::numbered(2)), Some(lower()));
    assert_eq!(world.window(WindowId(2)).map(|w| w.frame), Some(LOWER));
}

#[test]
fn a_rule_on_a_monitor_follows_workspaces_across_displays() {
    let (mut t, mut world) = two_displays();
    t.config.gap_rules = vec![wide_rule("m[desc:Low] w[tv1]")];
    assert_eq!(frame_of(&mut t, &world, 1), Some(VISIBLE));
    assert_eq!(frame_of(&mut t, &world, 2), Some(NARROW_LOWER));
    world.apply(Event::DisplaysChanged(vec![upper_display()]));
    t.update(&world);
    t.command(&world, go(2), None);
    assert_eq!(frame_of(&mut t, &world, 2), Some(VISIBLE));
    world.apply(Event::DisplaysChanged(vec![
        upper_display(),
        lower_display(),
    ]));
    settle(&mut t, &mut world);
    assert_eq!(frame_of(&mut t, &world, 2), Some(NARROW_LOWER));
    t.command(&world, Command::FocusMonitor(MonitorRef::Index(0)), None);
    t.command(
        &world,
        Command::MoveWorkspace {
            workspace: Some(WorkspaceRef::Number(1)),
            to: MonitorRef::Index(1),
        },
        None,
    );
    assert_eq!(t.shown(lower()), Some(1));
    assert_eq!(frame_of(&mut t, &world, 1), Some(NARROW_LOWER));
}

#[test]
fn a_rule_on_the_current_monitor_follows_the_focus() {
    let (mut t, mut world) = two_displays();
    t.config.gap_rules = vec![wide_rule("m[current] w[tv1]")];
    assert_eq!(frame_of(&mut t, &world, 1), Some(NARROW_UPPER));
    assert_eq!(frame_of(&mut t, &world, 2), Some(LOWER));
    focus(&mut world, 2);
    assert_eq!(frame_of(&mut t, &world, 1), Some(VISIBLE));
    assert_eq!(frame_of(&mut t, &world, 2), Some(NARROW_LOWER));
    t.config.gap_rules = vec![wide_rule("m[+1] w[tv1]")];
    assert_eq!(frame_of(&mut t, &world, 1), Some(NARROW_UPPER));
    assert_eq!(frame_of(&mut t, &world, 2), Some(LOWER));
}

#[test]
fn a_window_rule_on_a_monitor_matches_the_workspace_a_window_joins() {
    let (mut t, mut world) = two_displays();
    let mut rule = window_rule(vec![window_rule::Static::Float(true)]);
    rule.matcher
        .set(window_rule::Prop::Workspace(crate::Filter::parse(
            "m[desc:Low]",
        )));
    reconfigure(&mut t, |c| c.window_rules = vec![rule]);
    open_at(&mut world, 3, Rect::new(100.0, 800.0, 300.0, 200.0));
    open_at(&mut world, 4, Rect::new(100.0, 100.0, 300.0, 200.0));
    t.update(&world);
    assert!(!t.is_tiled(WindowId(3)), "opened on the lower display");
    assert!(t.is_tiled(WindowId(4)), "opened on the upper display");
}

#[test]
fn a_floating_window_keeps_its_place_on_its_display_across_unplugging() {
    let (mut t, mut world) = two_displays();
    let place = Rect::new(200.0, 700.0, 300.0, 200.0);
    float_at(&mut t, &mut world, 2, place);
    world.apply(Event::DisplaysChanged(vec![upper_display()]));
    settle(&mut t, &mut world);
    let mut moved = lower_display();
    moved.bounds = Rect::new(1000.0, 0.0, 1000.0, 630.0);
    moved.visible = Rect::new(1000.0, 30.0, 1000.0, 600.0);
    world.apply(Event::DisplaysChanged(vec![upper_display(), moved]));
    settle(&mut t, &mut world);
    assert_eq!(t.shown(lower()), Some(2));
    assert_eq!(
        world.window(WindowId(2)).map(|w| w.frame),
        Some(place.offset(1000.0, -630.0))
    );
}

#[test]
fn a_floating_window_shown_on_a_display_left_goes_back_where_it_was_on_it() {
    let (mut t, mut world) = two_displays();
    let place = Rect::new(200.0, 700.0, 300.0, 200.0);
    float_at(&mut t, &mut world, 2, place);
    settle(&mut t, &mut world);
    // The upper display goes: the lower one is at the origin now, and AppKit
    // put the window where it once was on it.
    let mut alone = lower_display();
    alone.bounds = Rect::new(0.0, 0.0, 1000.0, 630.0);
    alone.visible = Rect::new(0.0, 30.0, 1000.0, 600.0);
    world.apply(Event::DisplaysChanged(vec![alone]));
    put(
        &mut world,
        2,
        STANDARD,
        Rect::new(990.0, 620.0, 300.0, 200.0),
    );
    settle(&mut t, &mut world);
    assert_eq!(t.shown(lower()), Some(2));
    assert_eq!(
        world.window(WindowId(2)).map(|w| w.frame),
        Some(place.offset(0.0, -630.0))
    );
}

#[test]
fn a_rule_binds_a_workspace_to_a_display_and_makes_it_shown_first() {
    let mut world = world();
    world.apply(Event::DisplaysChanged(vec![
        upper_display(),
        lower_display(),
    ]));
    let mut t = tiling();
    reconfigure(&mut t, |c| {
        c.bindings = vec![
            Binding {
                workspace: Workspace::numbered(5),
                monitor: MonitorRef::Named(Label::new("Lower")),
                default: true,
            },
            Binding {
                workspace: Workspace::numbered(6),
                monitor: MonitorRef::Named(Label::new("LOWER")),
                default: false,
            },
        ]
    });
    t.update(&world);
    assert_eq!((t.shown(upper()), t.shown(lower())), (Some(1), Some(5)));
    t.command(&world, go(6), None);
    assert_eq!((t.shown(upper()), t.shown(lower())), (Some(1), Some(6)));
    assert_eq!(t.focused_monitor(), Some(lower()));
}

#[test]
fn a_config_with_the_same_bindings_leaves_a_bound_workspace_where_it_was_moved() {
    let (mut t, world) = two_displays();
    let bound = vec![Binding {
        workspace: Workspace::numbered(5),
        monitor: MonitorRef::Named(Label::new("Lower")),
        default: false,
    }];
    reconfigure(&mut t, |c| c.bindings = bound.clone());
    t.update(&world);
    t.command(&world, go(5), None);
    assert_eq!(t.monitor_of(Workspace::numbered(5)), Some(lower()));
    // A window keeps the workspace when it is no longer shown.
    t.command(
        &world,
        move_to(WorkspaceRef::Number(5), false),
        Some(WindowId(2)),
    );
    assert_eq!(on(&t, 2), Some(5));
    let up = Command::MoveWorkspace {
        workspace: None,
        to: MonitorRef::Direction(Direction::Up),
    };
    t.command(&world, up, None);
    assert_eq!(t.monitor_of(Workspace::numbered(5)), Some(upper()));
    reconfigure(&mut t, |c| c.gaps = Gaps::even(5.0, 20.0));
    t.update(&world);
    assert_eq!(t.monitor_of(Workspace::numbered(5)), Some(upper()));
    // Different bindings take it off the display it was moved to.
    reconfigure(&mut t, |c| {
        c.bindings.push(Binding {
            workspace: Workspace::numbered(7),
            monitor: MonitorRef::Named(Label::new("Upper")),
            default: false,
        })
    });
    t.update(&world);
    assert_eq!(t.monitor_of(Workspace::numbered(5)), Some(lower()));
    assert_eq!(on(&t, 2), Some(5));
}

#[test]
fn r_selectors_count_the_numbers_the_display_can_show() {
    assert_eq!(
        WorkspaceRef::on_monitor("r~3"),
        Some(WorkspaceRef::OnMonitorAt(3))
    );
    assert_eq!(
        WorkspaceRef::on_monitor("r+1"),
        Some(WorkspaceRef::OnMonitor(1))
    );
    assert_eq!(
        WorkspaceRef::on_monitor("r-2"),
        Some(WorkspaceRef::OnMonitor(-2))
    );
    for text in ["r5", "r~", "r+", "r~x", "+1", "e+1"] {
        assert_eq!(WorkspaceRef::on_monitor(text), None, "{text}");
    }
    // The lower display shows 2, and a rule binds 4 to it: the upper one can
    // show 1, 3, 5, 6, 7, 8, 9 and 10.
    let (mut t, world) = two_displays();
    reconfigure(&mut t, |c| {
        c.bindings = vec![Binding {
            workspace: Workspace::numbered(4),
            monitor: MonitorRef::Named(Label::new("Lower")),
            default: false,
        }]
    });
    t.update(&world);
    let go = |t: &mut Tiling, to| {
        t.command(&world, Command::Workspace(to), None);
        (t.shown(upper()), t.shown(lower()))
    };
    assert_eq!(go(&mut t, WorkspaceRef::OnMonitorAt(3)), (Some(5), Some(2)));
    assert_eq!(go(&mut t, WorkspaceRef::OnMonitor(-1)), (Some(3), Some(2)));
    assert_eq!(go(&mut t, WorkspaceRef::OnMonitor(-1)), (Some(1), Some(2)));
    assert_eq!(go(&mut t, WorkspaceRef::OnMonitor(-1)), (Some(1), Some(2)));
    assert_eq!(go(&mut t, WorkspaceRef::OnMonitor(1)), (Some(3), Some(2)));
    assert_eq!(go(&mut t, WorkspaceRef::OnMonitor(9)), (Some(10), Some(2)));
    for at in [0, 9, -1] {
        assert_eq!(
            t.command(
                &world,
                Command::Workspace(WorkspaceRef::OnMonitorAt(at)),
                None
            ),
            Effect::None
        );
    }
    assert_eq!(t.focused_monitor(), Some(upper()));
}

#[test]
fn a_display_plugged_in_with_every_workspace_there_takes_a_hidden_one() {
    let mut world = world();
    world.apply(Event::DisplaysChanged(vec![upper_display()]));
    let mut t = tiling();
    for i in 1..=10 {
        open_at(
            &mut world,
            i,
            Rect::new(100.0 + f64::from(i), 100.0, 300.0, 200.0),
        );
    }
    settle(&mut t, &mut world);
    for i in 2..=10u8 {
        t.command(&world, silently(i), Some(WindowId(u32::from(i))));
        t.update(&world);
    }
    t.command(&world, go(10), None);
    t.update(&world);
    world.apply(Event::DisplaysChanged(vec![
        upper_display(),
        lower_display(),
    ]));
    let tens = t
        .update(&world)
        .iter()
        .filter(|x| x.id == WindowId(10))
        .count();
    assert_eq!((t.shown(upper()), t.shown(lower())), (Some(10), Some(1)));
    assert_eq!(t.monitor_of(Workspace::numbered(1)), Some(lower()));
    assert_eq!(tens, 1);
}

#[test]
fn a_workspace_moved_off_a_display_without_the_focus_stays_hidden() {
    let (mut t, world) = two_displays();
    assert_eq!(t.focused_monitor(), Some(upper()));
    let to_upper = Command::MoveWorkspace {
        workspace: Some(WorkspaceRef::Number(2)),
        to: MonitorRef::Index(0),
    };
    assert_eq!(t.command(&world, to_upper, None), Effect::Relayout);
    t.update(&world);
    assert_eq!((t.shown(upper()), t.shown(lower())), (Some(1), Some(3)));
    assert_eq!(t.monitor_of(Workspace::numbered(2)), Some(upper()));
    assert_eq!(t.focused_monitor(), Some(upper()));
    assert!(t.is_parked(WindowId(2)));
}

#[test]
fn a_special_workspace_moved_to_from_another_display_brings_its_floats() {
    let (mut t, mut world) = two_displays();
    t.command(&world, go(2), None);
    focus(&mut world, 2);
    t.update(&world);
    open_at(&mut world, 3, Rect::new(500.0, 800.0, 300.0, 200.0));
    t.update(&world);
    float_at(&mut t, &mut world, 3, Rect::new(500.0, 800.0, 300.0, 200.0));
    settle(&mut t, &mut world);
    let to_magic = move_to(WorkspaceRef::Special(magic()), true);
    t.command(&world, to_magic, Some(WindowId(3)));
    settle(&mut t, &mut world);
    assert_eq!(t.open_special(lower()), Some(magic()));
    t.command(&world, Command::FocusMonitor(MonitorRef::Index(0)), None);
    t.command(&world, to_magic, Some(WindowId(1)));
    settle(&mut t, &mut world);
    settle(&mut t, &mut world);
    assert_eq!(
        (t.open_special(upper()), t.open_special(lower())),
        (Some(magic()), None)
    );
    assert_eq!(t.workspace_of(WindowId(3)), Some(scratch()));
    let frame = world.window(WindowId(3)).unwrap().frame;
    assert!(VISIBLE.contains(frame.center()), "{frame}");
}

#[test]
fn reading_the_config_again_leaves_a_bound_special_workspace_open() {
    let (mut t, world) = two_displays();
    let bound = vec![Binding {
        workspace: scratch(),
        monitor: MonitorRef::Named(Label::new("Lower")),
        default: false,
    }];
    reconfigure(&mut t, |c| c.bindings = bound.clone());
    t.update(&world);
    t.command(&world, toggle(), None);
    t.update(&world);
    assert_eq!(t.open_special(upper()), Some(magic()));
    reconfigure(&mut t, |c| c.bindings = bound);
    t.update(&world);
    assert_eq!(
        (t.open_special(upper()), t.open_special(lower())),
        (Some(magic()), None)
    );
}

#[test]
fn the_focus_left_on_another_display_is_no_subject() {
    let (mut t, mut world) = two_displays();
    let to_four = silently(4);
    t.command(&world, to_four, Some(WindowId(2)));
    settle(&mut t, &mut world);
    focus(&mut world, 1);
    t.update(&world);
    assert!(t.pointer_moved(&world, Point { x: 500.0, y: 900.0 }));
    assert_eq!(t.focused_monitor(), Some(lower()));
    let silently = silently(3);
    assert_eq!(t.command(&world, silently, None), Effect::None);
    assert_eq!(on(&t, 1), Some(1));
    assert_eq!(
        t.command(&world, Command::Focus(Direction::Up), None),
        Effect::Focus(WindowId(1))
    );
    assert_eq!(t.focused_monitor(), Some(upper()));
    assert!(t.pointer_moved(&world, Point { x: 500.0, y: 900.0 }));
    assert_eq!(
        t.command(&world, go(4), None),
        Effect::Switched(Some(WindowId(2)))
    );
}

#[test]
fn a_display_that_wakes_does_not_take_a_bound_workspace_from_another() {
    for waking in [
        [upper_display(), lower_display()],
        [lower_display(), upper_display()],
    ] {
        let mut world = world_on(vec![lower_display()]);
        let mut t = tiling();
        reconfigure(&mut t, |c| {
            c.bindings = vec![
                Binding {
                    workspace: Workspace::numbered(1),
                    monitor: MonitorRef::Desc(Label::new("Upper")),
                    default: true,
                },
                Binding {
                    workspace: Workspace::numbered(4),
                    monitor: MonitorRef::Desc(Label::new("Lower")),
                    default: true,
                },
            ]
        });
        open_at(&mut world, 1, Rect::new(100.0, 800.0, 300.0, 200.0));
        settle(&mut t, &mut world);
        t.command(&world, go(1), None);
        assert_eq!(t.monitor_of(Workspace::numbered(1)), Some(lower()));
        // The bound display comes while this one sleeps.
        world.apply(Event::DisplaysChanged(vec![upper_display()]));
        settle(&mut t, &mut world);
        assert_eq!(t.monitor_of(Workspace::numbered(1)), Some(upper()));
        assert_eq!(t.shown(upper()), Some(1));
        // Waking again, it does not take the workspace it showed then back.
        world.apply(Event::DisplaysChanged(waking.to_vec()));
        settle(&mut t, &mut world);
        assert_eq!(t.monitor_of(Workspace::numbered(1)), Some(upper()));
        assert_eq!(t.shown(upper()), Some(1));
        assert_eq!(t.shown(lower()), Some(4));
        let session = saved(&t, &world);
        assert_eq!(
            session.homes,
            [
                (Workspace::numbered(1), upper()),
                (Workspace::numbered(4), lower()),
            ]
        );
        assert_eq!(session.remembered, []);
        assert_eq!(session.returns, []);
    }
}

#[test]
fn a_bound_workspace_moved_by_hand_goes_back_when_the_displays_change() {
    let (mut t, mut world) = two_displays();
    reconfigure(&mut t, |c| {
        c.bindings = vec![Binding {
            workspace: Workspace::numbered(2),
            monitor: MonitorRef::Desc(Label::new("Lower")),
            default: false,
        }]
    });
    t.update(&world);
    t.command(
        &world,
        Command::MoveWorkspace {
            workspace: Some(WorkspaceRef::Number(2)),
            to: MonitorRef::Desc(Label::new("Upper")),
        },
        None,
    );
    assert_eq!(t.monitor_of(Workspace::numbered(2)), Some(upper()));
    world.apply(Event::DisplaysChanged(vec![upper_display()]));
    settle(&mut t, &mut world);
    world.apply(Event::DisplaysChanged(vec![
        upper_display(),
        lower_display(),
    ]));
    settle(&mut t, &mut world);
    assert_eq!(t.monitor_of(Workspace::numbered(2)), Some(lower()));
}

#[test]
fn what_a_display_gone_showed_is_forgotten_once_it_is_no_more() {
    let (mut t, mut world) = two_displays();
    let to_four = silently(4);
    t.command(&world, to_four, Some(WindowId(2)));
    settle(&mut t, &mut world);
    world.apply(Event::DisplaysChanged(vec![upper_display()]));
    t.update(&world);
    assert_eq!(t.monitor_of(Workspace::numbered(2)), None);
    focus(&mut world, 1);
    t.update(&world);
    t.command(&world, go(2), None);
    open_at(&mut world, 5, Rect::new(100.0, 100.0, 300.0, 200.0));
    settle(&mut t, &mut world);
    assert_eq!(on(&t, 5), Some(2));
    world.apply(Event::DisplaysChanged(vec![
        upper_display(),
        lower_display(),
    ]));
    t.update(&world);
    assert_eq!(t.monitor_of(Workspace::numbered(2)), Some(upper()));
    assert_eq!(t.shown(upper()), Some(2));
    assert_eq!(t.monitor_of(Workspace::numbered(4)), Some(lower()));
}

#[test]
fn a_display_plugged_in_takes_its_default_workspace_from_another() {
    let mut world = world();
    world.apply(Event::DisplaysChanged(vec![upper_display()]));
    let mut t = tiling();
    reconfigure(&mut t, |c| {
        c.bindings = vec![Binding {
            workspace: Workspace::numbered(2),
            monitor: MonitorRef::Named(Label::new("Lower")),
            default: true,
        }]
    });
    open_at(&mut world, 1, Rect::new(100.0, 100.0, 300.0, 200.0));
    settle(&mut t, &mut world);
    t.command(&world, go(2), None);
    open_at(&mut world, 2, Rect::new(100.0, 100.0, 300.0, 200.0));
    settle(&mut t, &mut world);
    assert_eq!(t.shown(upper()), Some(2));
    world.apply(Event::DisplaysChanged(vec![
        upper_display(),
        lower_display(),
    ]));
    t.update(&world);
    assert_eq!((t.shown(upper()), t.shown(lower())), (Some(1), Some(2)));
}
