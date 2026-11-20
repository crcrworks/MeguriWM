use super::*;

#[test]
fn a_special_workspace_opens_over_the_numbered_one_and_takes_new_windows() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    open(&mut world, 2, 10, STANDARD);
    let both = sorted(frames(&mut t, &world));
    assert_eq!(t.command(&world, toggle(), None), Effect::Switched(None));
    assert_eq!(t.take_switches(), [Switch::Shown(main(), scratch())]);
    assert_eq!(t.open_special(main()), Some(magic()));
    assert_eq!(shown(&t), 1);
    assert_eq!(sorted(frames(&mut t, &world)), both);
    open(&mut world, 3, 10, STANDARD);
    let mut over = both.clone();
    over.push((3, VISIBLE));
    assert_eq!(sorted(frames(&mut t, &world)), over);
    assert_eq!(t.workspace_of(WindowId(3)), Some(scratch()));
    assert!(t.in_special(WindowId(3)) && !t.in_special(WindowId(1)));
    assert!(t.under_special(WindowId(1)) && !t.under_special(WindowId(3)));
    assert_eq!(t.special_windows(scratch()), [WindowId(3)]);
    assert_eq!(t.command(&world, toggle(), None), Effect::Switched(None));
    assert_eq!(t.take_switches(), [Switch::Closed(main(), scratch())]);
    let mut parked = both.clone();
    parked.push((3, PARKED));
    assert_eq!(sorted(frames(&mut t, &world)), parked);
    assert!(t.is_parked(WindowId(3)) && !t.under_special(WindowId(1)));
    let show = Command::Workspace(WorkspaceRef::Special(magic()));
    assert_eq!(
        t.command(&world, show, None),
        Effect::Switched(Some(WindowId(3)))
    );
    assert_eq!(t.command(&world, show, None), Effect::None);
    assert_eq!(sorted(frames(&mut t, &world)), over);
    let other = Command::ToggleSpecial(Special::named("other"));
    assert_eq!(t.command(&world, other, None), Effect::Switched(None));
    assert_eq!(t.open_special(main()), Some(Special::named("other")));
    assert_eq!(sorted(frames(&mut t, &world)), parked);
}

#[test]
fn focus_goes_into_a_special_workspace_as_it_opens_and_back_as_it_closes() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    open(&mut world, 2, 10, STANDARD);
    focus(&mut world, 2);
    t.update(&world);
    t.command(&world, toggle(), None);
    open(&mut world, 3, 10, STANDARD);
    open(&mut world, 4, 10, STANDARD);
    for id in [4, 3] {
        focus(&mut world, id);
        t.update(&world);
    }
    assert_eq!(
        t.command(&world, toggle(), None),
        Effect::Switched(Some(WindowId(2)))
    );
    focus(&mut world, 1);
    t.update(&world);
    assert_eq!(
        t.command(&world, toggle(), None),
        Effect::Switched(Some(WindowId(3)))
    );
    assert_eq!(t.command(&world, toggle(), None), Effect::Switched(None));
}

#[test]
fn a_special_workspace_opens_without_taking_the_focus_from_another_app() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    open(&mut world, 9, 20, STANDARD);
    t.update(&world);
    t.command(&world, toggle(), None);
    open(&mut world, 2, 10, STANDARD);
    focus(&mut world, 2);
    t.update(&world);
    t.command(&world, toggle(), None);
    // An app out of scope has the focus, as a command read from stdin finds it.
    activate(&mut world, 20, Some(9));
    t.update(&world);
    assert_eq!(t.command(&world, toggle(), None), Effect::Switched(None));
    assert_eq!(t.open_special(main()), Some(magic()));
    t.command(&world, toggle(), None);
    assert_eq!(
        t.command(
            &world,
            move_to(WorkspaceRef::Special(magic()), true),
            Some(WindowId(1)),
        ),
        Effect::Switched(None)
    );
    assert_eq!(t.workspace_of(WindowId(1)), Some(scratch()));
}

#[test]
fn a_special_workspace_stays_open_over_another_numbered_one_unless_set_to_hide() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    t.update(&world);
    t.command(&world, go(2), None);
    open(&mut world, 5, 10, STANDARD);
    t.update(&world);
    t.command(&world, go(1), None);
    t.command(&world, toggle(), None);
    open(&mut world, 2, 10, STANDARD);
    focus(&mut world, 2);
    t.update(&world);
    t.take_switches();
    assert_eq!(t.command(&world, go(2), None), Effect::Switched(None));
    assert_eq!(
        t.take_switches(),
        [Switch::Shown(main(), Workspace::numbered(2))]
    );
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [(1, PARKED), (2, VISIBLE), (5, VISIBLE)]
    );
    assert_eq!(
        t.command(&world, Command::Workspace(WorkspaceRef::Relative(-1)), None),
        Effect::Switched(None)
    );
    assert_eq!((shown(&t), t.open_special(main())), (1, Some(magic())));
    t.take_switches();
    reconfigure(&mut t, |c| {
        c.special = SpecialSettings {
            hide_on_workspace_change: true,
            ..SpecialSettings::default()
        }
    });
    assert_eq!(
        t.command(&world, go(2), None),
        Effect::Switched(Some(WindowId(5)))
    );
    assert_eq!(
        t.take_switches(),
        [
            Switch::Closed(main(), scratch()),
            Switch::Shown(main(), Workspace::numbered(2))
        ]
    );
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [(1, PARKED), (2, PARKED), (5, VISIBLE)]
    );
}

#[test]
fn a_window_moved_to_a_special_workspace_opens_it_and_one_moved_out_closes_it() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    open(&mut world, 2, 10, STANDARD);
    focus(&mut world, 2);
    let both = sorted(frames(&mut t, &world));
    let to = |to, follow| Command::MoveToWorkspace { to, follow };
    let special = WorkspaceRef::Special(magic());
    assert_eq!(
        t.command(&world, to(special, false), Some(WindowId(1))),
        Effect::Relayout
    );
    assert_eq!(t.open_special(main()), None);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, PARKED), (2, VISIBLE)]);
    assert_eq!(
        t.command(&world, to(special, true), None),
        Effect::Switched(Some(WindowId(2)))
    );
    assert_eq!(t.take_switches(), [Switch::Shown(main(), scratch())]);
    assert_eq!(sorted(frames(&mut t, &world)), both);
    assert_eq!(
        t.command(&world, to(WorkspaceRef::Number(1), true), None),
        Effect::Switched(None)
    );
    assert_eq!(t.take_switches(), [Switch::Closed(main(), scratch())]);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, PARKED), (2, VISIBLE)]);
    assert_eq!(t.workspace_of(WindowId(1)), Some(scratch()));
}

#[test]
fn pinned_windows_stay_out_of_special_workspaces_and_show_over_them() {
    let mut world = world();
    let mut t = tiling();
    pinned_window(&mut t, &mut world);
    let to_special = move_to(WorkspaceRef::Special(magic()), true);
    assert_eq!(
        t.command(&world, to_special, Some(WindowId(1))),
        Effect::None
    );
    t.command(&world, toggle(), None);
    put(&mut world, 2, FIXED, FLOAT);
    t.update(&world);
    assert_eq!(t.workspace_of(WindowId(2)), Some(scratch()));
    assert_eq!(
        t.command(&world, Command::Pin(Toggle::On), Some(WindowId(2))),
        Effect::Relayout
    );
    assert_eq!(t.workspace_of(WindowId(2)), ws(1));
    assert_eq!(
        t.command(&world, Command::Pin(Toggle::Off), Some(WindowId(1))),
        Effect::Relayout
    );
    assert_eq!(t.workspace_of(WindowId(1)), Some(scratch()));
    t.update(&world);
    assert_eq!(t.special_windows(scratch()), [WindowId(1), WindowId(2)]);
    assert!(!t.under_special(WindowId(2)));
    focus(&mut world, 1);
    t.update(&world);
    focus(&mut world, 2);
    t.update(&world);
    assert_eq!(t.open_special(main()), Some(magic()));
}

#[test]
fn focus_under_a_special_workspace_closes_it_and_focus_in_one_closed_opens_it() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    t.update(&world);
    t.command(&world, toggle(), None);
    open(&mut world, 2, 10, STANDARD);
    focus(&mut world, 2);
    t.update(&world);
    t.take_switches();
    focus(&mut world, 1);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, VISIBLE), (2, PARKED)]);
    assert_eq!(t.take_switches(), [Switch::Closed(main(), scratch())]);
    focus(&mut world, 2);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, VISIBLE), (2, VISIBLE)]);
    assert_eq!(t.take_switches(), [Switch::Shown(main(), scratch())]);
    reconfigure(&mut t, |c| {
        c.special = SpecialSettings {
            fallthrough: true,
            ..SpecialSettings::default()
        }
    });
    assert!(!t.under_special(WindowId(1)));
    focus(&mut world, 1);
    t.update(&world);
    assert_eq!(t.open_special(main()), Some(magic()));
    reconfigure(&mut t, |c| c.special = SpecialSettings::default());
    focus(&mut world, 2);
    t.update(&world);
    t.focus_asked(WindowId(1));
    focus(&mut world, 1);
    t.update(&world);
    assert_eq!(t.open_special(main()), Some(magic()));
}

#[test]
fn a_click_under_a_special_workspace_on_an_app_s_last_window_closes_it() {
    let mut world = world();
    let mut t = tiling_both();
    // As the core does: the layout is worked out only for a change that asks it.
    let apply = |world: &mut World, t: &mut Tiling, event: Event| {
        if world
            .apply(event)
            .iter()
            .any(crate::world::Change::lays_out)
        {
            t.update(world);
        }
    };
    open(&mut world, 1, 20, STANDARD); // under it, in the other app
    apply(&mut world, &mut t, Event::AppActivated(Pid(20)));
    let focused = |id| Event::FocusedWindowChanged {
        pid: Pid(if id == 1 { 20 } else { 10 }),
        id: Some(WindowId(id)),
    };
    apply(&mut world, &mut t, focused(1));
    t.command(&world, toggle(), None);
    open(&mut world, 2, 10, STANDARD);
    apply(&mut world, &mut t, Event::AppActivated(Pid(10)));
    apply(&mut world, &mut t, focused(2));
    assert_eq!(t.workspace_of(WindowId(2)), Some(scratch()));
    // A click on 1 activates its app, which first gives the window it had in
    // front, not confirmed yet; then reads back that same window.
    apply(&mut world, &mut t, Event::AppActivated(Pid(20)));
    assert_eq!(t.open_special(main()), Some(magic()), "not confirmed yet");
    apply(&mut world, &mut t, focused(1));
    assert_eq!(t.open_special(main()), None);
    assert!(t.is_parked(WindowId(2)));
}

#[test]
fn a_special_workspace_closes_once_its_last_window_is_gone() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    t.update(&world);
    t.command(&world, toggle(), None);
    open(&mut world, 2, 10, STANDARD);
    put(&mut world, 3, FIXED, FLOAT);
    t.update(&world);
    t.take_switches();
    close(&mut world, 2);
    t.update(&world);
    assert_eq!(t.open_special(main()), Some(magic()));
    close(&mut world, 3);
    assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
    assert_eq!(t.take_switches(), [Switch::Closed(main(), scratch())]);
    t.command(&world, toggle(), None);
    t.update(&world);
    t.update(&world);
    assert_eq!(t.open_special(main()), Some(magic()));
    reconfigure(&mut t, |c| {
        c.special = SpecialSettings {
            close_on_empty: false,
            ..SpecialSettings::default()
        }
    });
    open(&mut world, 4, 10, STANDARD);
    t.update(&world);
    close(&mut world, 4);
    t.update(&world);
    assert_eq!(t.open_special(main()), Some(magic()));
}

#[test]
fn focus_moves_only_within_a_special_workspace_open() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    open(&mut world, 2, 10, STANDARD);
    t.update(&world);
    t.command(&world, toggle(), None);
    open(&mut world, 3, 10, STANDARD);
    focus(&mut world, 3);
    t.update(&world);
    for dir in [Direction::Left, Direction::Right] {
        assert_eq!(t.command(&world, Command::Focus(dir), None), Effect::None);
    }
    open(&mut world, 4, 10, STANDARD);
    focus(&mut world, 4);
    t.update(&world);
    assert_eq!(
        t.command(&world, Command::Focus(Direction::Left), None),
        Effect::Focus(WindowId(3))
    );
}

#[test]
fn the_last_window_moved_silently_out_of_a_special_workspace_leaves_the_focus_under_it() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    t.update(&world);
    t.command(&world, toggle(), None);
    open(&mut world, 2, 10, STANDARD);
    focus(&mut world, 2);
    t.update(&world);
    assert_eq!(
        t.command(&world, silently(3), Some(WindowId(2))),
        Effect::Switched(Some(WindowId(1)))
    );
    t.update(&world);
    assert_eq!(t.open_special(main()), None);
    assert_eq!(t.workspace_of(WindowId(2)), ws(3));
}

#[test]
fn a_special_workspace_left_with_its_space_stays_open() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    t.update(&world);
    t.command(&world, toggle(), None);
    open(&mut world, 2, 10, STANDARD);
    t.update(&world);
    let on = |world: &mut World, space: u64| {
        world.apply(Event::DisplaysChanged(vec![main_display(space)]));
    };
    on(&mut world, 8);
    open(&mut world, 2, 10, STANDARD | WindowTags::MINIATURIZED);
    t.update(&world);
    assert_eq!(t.open_special(main()), Some(magic()));
    on(&mut world, 7);
    open(&mut world, 2, 10, STANDARD);
    t.update(&world);
    assert_eq!(t.workspace_of(WindowId(2)), Some(scratch()));
    assert!(!t.is_parked(WindowId(2)));
}
