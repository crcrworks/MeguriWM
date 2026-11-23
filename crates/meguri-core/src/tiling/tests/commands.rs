use super::*;

#[test]
fn focus_reaches_floating_windows_in_scope() {
    let mut world = world();
    let mut t = tiling_with(Settings {
        area: Some(Rect::new(0.0, 30.0, 500.0, 600.0)),
        ..Settings::default()
    });
    open(&mut world, 1, 10, STANDARD);
    put(&mut world, 2, FIXED, FLOAT);
    t.update(&world);
    assert_eq!(
        t.command(&world, Command::Focus(Direction::Right), Some(WindowId(1))),
        Effect::Focus(WindowId(2))
    );
    assert_eq!(
        t.command(&world, Command::Focus(Direction::Left), Some(WindowId(2))),
        Effect::Focus(WindowId(1))
    );
}

#[test]
fn commands_never_act_on_windows_out_of_scope_or_parked() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    open(&mut world, 2, 20, STANDARD);
    t.update(&world);
    let commands = [
        Command::Float(Toggle::Toggle),
        Command::Swap(Direction::Left),
        Command::Focus(Direction::Left),
        move_to(WorkspaceRef::Number(2), true),
    ];
    for command in commands {
        assert_eq!(t.command(&world, command, Some(WindowId(2))), Effect::None);
    }
    assert_eq!(
        t.command(&world, Command::Float(Toggle::Toggle), None),
        Effect::None
    );
    // 1 parked in workspace 1, 3 alone in workspace 2: nothing to focus either.
    t.command(&world, go(2), None);
    open(&mut world, 3, 10, STANDARD);
    t.update(&world);
    for command in commands {
        assert_eq!(t.command(&world, command, Some(WindowId(1))), Effect::None);
    }
    for dir in [Direction::Left, Direction::Right, Direction::Up] {
        let focus = Command::Focus(dir);
        assert_eq!(t.command(&world, focus, Some(WindowId(3))), Effect::None);
    }
}

#[test]
fn toggling_float_removes_and_restores_a_tile() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    open(&mut world, 2, 10, STANDARD);
    let both = frames(&mut t, &world);
    settle(&mut t, &mut world);
    assert_eq!(
        t.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(2))),
        Effect::Relayout
    );
    assert_eq!(
        frames(&mut t, &world),
        [(1, VISIBLE), (2, Rect::new(603.0, 230.0, 300.0, 200.0))]
    );
    assert_eq!(
        t.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(2))),
        Effect::Relayout
    );
    assert_eq!(frames(&mut t, &world), both);
    open(&mut world, 3, 10, FIXED);
    assert_eq!(
        t.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(3))),
        Effect::Relayout
    );
    assert_eq!(frames(&mut t, &world).len(), 3);
    settle(&mut t, &mut world);
    assert_eq!(
        t.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(3))),
        Effect::Relayout
    );
    assert_eq!(frames(&mut t, &world), both);
    let float =
        |t: &mut Tiling, toggle| t.command(&world, Command::Float(toggle), Some(WindowId(2)));
    assert_eq!(float(&mut t, Toggle::Off), Effect::None, "already tiled");
    assert_eq!(float(&mut t, Toggle::On), Effect::Relayout);
    t.update(&world);
    assert_eq!(float(&mut t, Toggle::On), Effect::None, "already floating");
    assert_eq!(float(&mut t, Toggle::Off), Effect::Relayout);
}

#[test]
fn swap_and_focus_follow_the_layout() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    t.update(&world);
    open(&mut world, 2, 10, STANDARD);
    t.update(&world);
    open(&mut world, 3, 10, STANDARD);
    // 1 | 2 over 3, since 3 splits the last window inserted.
    let before = frames(&mut t, &world);
    assert_eq!(
        t.command(&world, Command::Focus(Direction::Right), Some(WindowId(1))),
        Effect::Focus(WindowId(2))
    );
    assert_eq!(
        t.command(&world, Command::Focus(Direction::Up), Some(WindowId(3))),
        Effect::Focus(WindowId(2))
    );
    assert_eq!(
        t.command(&world, Command::Swap(Direction::Left), Some(WindowId(3))),
        Effect::Relayout
    );
    let after = frames(&mut t, &world);
    let frame = |list: &[(u32, Rect)], id| list.iter().find(|(w, _)| *w == id).unwrap().1;
    assert_eq!(frame(&after, 3), frame(&before, 1));
    assert_eq!(frame(&after, 1), frame(&before, 3));
    // As Hyprland's `swapwindow`, the pointer goes along.
    assert_eq!(t.take_warp(&world), Some(frame(&after, 3).center()));
    assert_eq!(
        t.command(&world, Command::Swap(Direction::Up), Some(WindowId(2))),
        Effect::None
    );
}

#[test]
fn resizing_a_tile_moves_the_dividers_next_to_it() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    assert_eq!(
        t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(1))),
        Effect::None,
        "alone, it fills the area"
    );
    open(&mut world, 2, 10, STANDARD);
    t.update(&world);
    assert_eq!(
        t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(1))),
        Effect::Relayout
    );
    assert_eq!(
        frames(&mut t, &world),
        [
            (1, Rect::new(0.0, 30.0, 545.0, 600.0)),
            (2, Rect::new(555.0, 30.0, 445.0, 600.0)),
        ]
    );
    // A positive resize of the window on the right moves the same divider right,
    // as in Hyprland: that one shrinks, and this one grows further.
    assert_eq!(
        t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(2))),
        Effect::Relayout
    );
    assert_eq!(
        frames(&mut t, &world),
        [
            (1, Rect::new(0.0, 30.0, 595.0, 600.0)),
            (2, Rect::new(605.0, 30.0, 395.0, 600.0)),
        ]
    );
    assert_eq!(
        t.command(&world, Command::Resize { x: 0, y: 50 }, Some(WindowId(2))),
        Effect::None,
        "no split on top of the other"
    );
    open(&mut world, 3, 20, STANDARD);
    assert_eq!(
        t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(3))),
        Effect::None
    );
}

#[test]
fn resizing_a_floating_window_grows_it_about_its_centre_until_it_is_moved() {
    let mut world = world();
    let mut t = tiling();
    let at = FLOAT;
    put(&mut world, 1, STANDARD, at);
    float_at(&mut t, &mut world, 1, at);
    assert_eq!(frames(&mut t, &world), []);
    assert_eq!(
        t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(1))),
        Effect::Relayout
    );
    let grown = Rect::new(575.0, 75.0, 350.0, 250.0);
    assert_eq!(frames(&mut t, &world), [(1, grown)]);
    t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(1)));
    let twice = Rect::new(550.0, 50.0, 400.0, 300.0);
    assert_eq!(frames(&mut t, &world), [(1, twice)]);
    put(
        &mut world,
        1,
        STANDARD,
        Rect::new(550.0, 50.0, 300.0, 200.0),
    );
    assert_eq!(frames(&mut t, &world), [(1, twice)]);
    put(&mut world, 1, STANDARD, twice);
    assert_eq!(frames(&mut t, &world), [(1, twice)]);
    let dragged = Rect::new(550.0, 50.0, 420.0, 300.0);
    put(&mut world, 1, STANDARD, dragged);
    assert_eq!(frames(&mut t, &world), []);
    t.command(
        &world,
        Command::Resize { x: -50, y: -50 },
        Some(WindowId(1)),
    );
    assert_eq!(
        frames(&mut t, &world),
        [(1, Rect::new(575.0, 75.0, 370.0, 250.0))]
    );
    put(
        &mut world,
        1,
        STANDARD,
        Rect::new(575.0, 75.0, 400.0, 280.0),
    );
    assert_eq!(frames(&mut t, &world).len(), 1);
    put(&mut world, 1, STANDARD, Rect::new(10.0, 40.0, 400.0, 280.0));
    assert_eq!(frames(&mut t, &world), []);
}

#[test]
fn fixed_size_and_parked_floating_windows_are_not_resized() {
    let mut world = world();
    let mut t = tiling();
    let at = FLOAT;
    put(&mut world, 1, FIXED, at);
    put(&mut world, 2, STANDARD, at);
    float_at(&mut t, &mut world, 2, at);
    assert_eq!(
        t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(1))),
        Effect::None
    );
    assert_eq!(
        t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(2))),
        Effect::Relayout
    );
    t.command(&world, go(2), None);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, PARKED), (2, PARKED)]);
    assert_eq!(
        t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(2))),
        Effect::None
    );
    put(&mut world, 2, STANDARD, PARKED);
    t.update(&world);
    t.command(&world, go(1), None);
    put(&mut world, 1, FIXED, PARKED);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, at), (2, at)]);
    assert_eq!(
        t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(2))),
        Effect::None
    );
    put(&mut world, 2, STANDARD, at);
    assert_eq!(frames(&mut t, &world), [(1, at)]);
}

#[test]
fn a_tile_floats_around_its_tile_at_the_size_it_last_floated_at() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    let toggle = |t: &mut Tiling, world: &World| {
        t.command(world, Command::Float(Toggle::Toggle), Some(WindowId(2)))
    };
    toggle(&mut t, &world);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [(1, VISIBLE), (2, Rect::new(603.0, 230.0, 300.0, 200.0))]
    );
    settle(&mut t, &mut world);
    put(&mut world, 2, STANDARD, Rect::new(40.0, 60.0, 400.0, 300.0));
    t.update(&world);
    toggle(&mut t, &world);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, LEFT), (2, RIGHT)]);
    settle(&mut t, &mut world);
    toggle(&mut t, &world);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [(1, VISIBLE), (2, Rect::new(553.0, 180.0, 400.0, 300.0))]
    );
    settle(&mut t, &mut world);
    put(
        &mut world,
        2,
        STANDARD,
        Rect::new(503.0, 32.0, 492.0, 597.0),
    );
    t.update(&world);
    toggle(&mut t, &world);
    settle(&mut t, &mut world);
    toggle(&mut t, &world);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [(1, VISIBLE), (2, Rect::new(498.0, 30.0, 502.0, 600.0))]
    );
}

#[test]
fn floating_windows_grow_within_the_visible_frame_and_shrink_to_a_minimum() {
    use super::super::floating::grown;
    let visible = Rect::new(0.0, 30.0, 1000.0, 600.0);
    assert_eq!(
        grown(Rect::new(0.0, 30.0, 300.0, 200.0), 50.0, 50.0, visible),
        Rect::new(0.0, 30.0, 350.0, 250.0)
    );
    assert_eq!(
        grown(Rect::new(100.0, 100.0, 990.0, 200.0), 50.0, 50.0, visible),
        Rect::new(95.0, 75.0, 1000.0, 250.0)
    );
    assert_eq!(
        grown(Rect::new(0.0, 30.0, 1000.0, 600.0), 50.0, 50.0, visible),
        Rect::new(0.0, 30.0, 1000.0, 600.0)
    );
    assert_eq!(
        grown(Rect::new(100.0, 100.0, 30.0, 300.0), -50.0, -50.0, visible),
        Rect::new(105.0, 125.0, 20.0, 250.0)
    );
    let small = Rect::new(100.5, 100.0, 10.0, 300.0);
    assert_eq!(
        grown(small, -50.0, -50.0, visible),
        Rect::new(100.5, 125.0, 10.0, 250.0)
    );
}

#[test]
fn a_tile_floats_at_the_size_it_was_resized_to_before_it_got_there() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    let toggle = |t: &mut Tiling, world: &World| {
        t.command(world, Command::Float(Toggle::Toggle), Some(WindowId(2)))
    };
    toggle(&mut t, &world);
    settle(&mut t, &mut world);
    t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(2)));
    toggle(&mut t, &world);
    settle(&mut t, &mut world);
    toggle(&mut t, &world);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [(1, VISIBLE), (2, Rect::new(578.0, 205.0, 350.0, 250.0))]
    );
}

fn focus_window(id: u32) -> Command {
    Command::FocusWindow(WindowId(id))
}

#[test]
fn focusing_a_window_shown_only_focuses_it() {
    let mut world = world();
    let mut t = started(&mut world);
    open(&mut world, 2, 10, STANDARD);
    t.update(&world);
    assert_eq!(
        t.command(&world, focus_window(2), None),
        Effect::Focus(WindowId(2))
    );
    assert_eq!(
        t.command(&world, focus_window(1), Some(WindowId(2))),
        Effect::Focus(WindowId(1))
    );
    assert!(t.take_switches().is_empty());
}

#[test]
fn focusing_a_window_of_a_hidden_workspace_shows_it() {
    let mut world = world();
    let mut t = started(&mut world);
    open(&mut world, 2, 10, STANDARD);
    open(&mut world, 3, 10, STANDARD);
    t.update(&world);
    t.command(&world, silently(2), Some(WindowId(3)));
    t.command(&world, silently(2), Some(WindowId(2)));
    t.update(&world);
    t.take_switches();
    assert!(t.is_parked(WindowId(3)));
    assert_eq!(
        t.command(&world, focus_window(3), None),
        Effect::Switched(Some(WindowId(3)))
    );
    assert_eq!(shown(&t), 2);
    assert_eq!(
        t.take_switches(),
        [Switch::Shown(main(), Workspace::numbered(2))]
    );
    t.update(&world);
    assert!(!t.is_parked(WindowId(3)));
    assert_eq!(t.recent(Workspace::numbered(2)), Some(WindowId(3)));
}

#[test]
fn focusing_a_window_of_a_closed_special_workspace_opens_it() {
    let mut world = world();
    let mut t = started(&mut world);
    t.command(&world, toggle(), None);
    open(&mut world, 2, 10, STANDARD);
    t.update(&world);
    t.command(&world, toggle(), None);
    t.update(&world);
    t.take_switches();
    assert!(t.is_parked(WindowId(2)));
    assert_eq!(
        t.command(&world, focus_window(2), None),
        Effect::Switched(Some(WindowId(2)))
    );
    assert_eq!(t.open_special(main()), Some(magic()));
    assert_eq!(t.take_switches(), [Switch::Shown(main(), scratch())]);
}

#[test]
fn focusing_a_window_under_a_special_workspace_closes_it() {
    let mut world = world();
    let mut t = started(&mut world);
    t.command(&world, toggle(), None);
    open(&mut world, 2, 10, STANDARD);
    t.update(&world);
    t.take_switches();
    assert!(t.under_special(WindowId(1)));
    assert_eq!(
        t.command(&world, focus_window(1), None),
        Effect::Switched(Some(WindowId(1)))
    );
    assert_eq!(t.open_special(main()), None);
    assert_eq!(t.take_switches(), [Switch::Closed(main(), scratch())]);
}

#[test]
fn focusing_a_window_away_or_unknown_does_nothing() {
    let mut world = world();
    let mut t = started(&mut world);
    open(&mut world, 2, 10, STANDARD);
    t.update(&world);
    open(&mut world, 2, 10, STANDARD | WindowTags::MINIATURIZED);
    t.update(&world);
    assert!(t.is_away(WindowId(2)));
    assert_eq!(t.command(&world, focus_window(2), None), Effect::None);
    assert_eq!(t.command(&world, focus_window(99), None), Effect::None);
    open(&mut world, 9, 20, STANDARD);
    t.update(&world);
    assert_eq!(t.command(&world, focus_window(9), None), Effect::None);
    assert_eq!(shown(&t), 1);
    assert!(t.take_switches().is_empty());
}

#[test]
fn focusing_a_window_on_another_display_focuses_that_display() {
    let (mut t, world) = two_displays();
    assert_eq!(t.focused_monitor(), Some(upper()));
    assert_eq!(
        t.command(&world, focus_window(2), None),
        Effect::Focus(WindowId(2))
    );
    assert_eq!(t.focused_monitor(), Some(lower()));
    assert!(t.take_switches().is_empty());
}
