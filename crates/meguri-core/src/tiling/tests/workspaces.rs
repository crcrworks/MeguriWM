use super::*;

#[test]
fn a_hidden_workspace_parks_its_windows_and_new_ones_join_the_shown_one() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    open(&mut world, 2, 10, STANDARD);
    let first = sorted(frames(&mut t, &world));
    assert_eq!(t.command(&world, go(2), None), Effect::Switched(None));
    assert_eq!(
        t.take_switches(),
        [Switch::Shown(main(), Workspace::numbered(2))]
    );
    assert_eq!(
        t.take_shifts(),
        [Shift {
            monitor: main(),
            from: 1,
            to: Workspace::numbered(2)
        }]
    );
    assert_eq!(sorted(frames(&mut t, &world)), [(1, PARKED), (2, PARKED)]);
    assert!(t.is_parked(WindowId(1)));
    open(&mut world, 3, 10, STANDARD);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [(1, PARKED), (2, PARKED), (3, VISIBLE)]
    );
    // The app lifts its parked window until its title bar is on the screen: it
    // still shows only a point across, and stays there.
    let lifted = Rect::new(999.0, 598.0, 300.0, 200.0);
    put(&mut world, 1, STANDARD, lifted);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [(1, lifted), (2, PARKED), (3, VISIBLE)]
    );
    assert_eq!(t.command(&world, go(1), None), Effect::Switched(None));
    let mut back = first.clone();
    back.push((3, PARKED));
    assert_eq!(sorted(frames(&mut t, &world)), back);
    for n in [1, 0, workspace::COUNT + 1] {
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Number(n)), None),
            Effect::None
        );
    }
}

#[test]
fn a_window_its_app_lifted_in_its_corner_parks_there_the_next_time() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    open(&mut world, 2, 10, STANDARD);
    let first = sorted(frames(&mut t, &world));
    t.command(&world, go(2), None);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, PARKED), (2, PARKED)]);
    let lifted = Rect::new(999.0, 598.0, 300.0, 200.0);
    put(&mut world, 1, STANDARD, lifted);
    t.update(&world);
    t.command(&world, go(1), None);
    assert_eq!(sorted(frames(&mut t, &world)), first);
    for &(id, frame) in &first {
        put(&mut world, id, STANDARD, frame);
    }
    t.command(&world, go(2), None);
    // Already as high as its app wants it: it is not lifted again as it slides out.
    let origins: Vec<_> = sorted(frames(&mut t, &world))
        .into_iter()
        .map(|(id, r)| (id, r.origin))
        .collect();
    assert_eq!(origins, [(1, lifted.origin), (2, PARKED.origin)]);
}

#[test]
fn focus_moves_with_the_switch_only_if_its_window_is_hidden() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    t.update(&world);
    t.command(&world, go(2), None);
    t.update(&world);
    open(&mut world, 2, 10, STANDARD);
    open(&mut world, 3, 10, STANDARD);
    focus(&mut world, 3);
    t.update(&world);
    focus(&mut world, 2);
    t.update(&world);
    assert_eq!(
        t.command(&world, go(1), None),
        Effect::Switched(Some(WindowId(1)))
    );
    t.update(&world);
    assert_eq!(t.command(&world, go(2), None), Effect::Switched(None));
    focus(&mut world, 1);
    t.update(&world);
    assert_eq!(shown(&t), 1);
    assert_eq!(
        t.command(&world, go(2), None),
        Effect::Switched(Some(WindowId(2)))
    );
    focus(&mut world, 2);
    t.update(&world);
    assert_eq!(t.command(&world, go(5), None), Effect::Switched(None));
}

#[test]
fn focus_moving_to_a_window_of_a_hidden_workspace_shows_it() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    focus(&mut world, 1);
    t.update(&world);
    t.command(&world, go(2), None);
    assert_eq!(frames(&mut t, &world), [(1, PARKED)]);
    assert_eq!(shown(&t), 2);
    world.apply(Event::FocusedWindowChanged {
        pid: Pid(10),
        id: None,
    });
    t.update(&world);
    assert_eq!(shown(&t), 2);
    focus(&mut world, 1);
    assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
    assert_eq!(shown(&t), 1);
    assert_eq!(t.take_switches().len(), 2);
}

#[test]
fn a_focus_asked_for_before_a_switch_does_not_bring_its_workspace_back() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    open(&mut world, 2, 10, STANDARD);
    focus(&mut world, 1);
    t.update(&world);
    // The pointer asks for 2, and workspace 3 is shown before 2's focus comes.
    t.focus_asked(WindowId(2));
    assert_eq!(t.command(&world, go(3), None), Effect::Switched(None));
    t.update(&world);
    focus(&mut world, 2);
    t.update(&world);
    assert_eq!(shown(&t), 3);
    focus(&mut world, 1);
    t.update(&world);
    assert_eq!(shown(&t), 1);
    t.command(&world, go(3), None);
    t.update(&world);
    focus(&mut world, 2);
    t.update(&world);
    assert_eq!(shown(&t), 1);
    t.command(&world, go(4), None);
    t.update(&world);
    t.focus_asked(WindowId(1));
    t.focus_failed(WindowId(1));
    focus(&mut world, 1);
    t.update(&world);
    assert_eq!(shown(&t), 1);
}

/// A (one app) and B (another) are on workspace 1, C (B's app) on 2. Back on 1
/// with A focused, B's app is activated for B: until it says B has focus, its
/// focused window is still C, which must not show workspace 2. The user's own
/// switch to C's app (its focus confirmed as C) does.
#[test]
fn an_app_activated_for_another_window_does_not_show_its_old_one_s_workspace() {
    let mut world = world();
    let mut t = tiling_both();
    open(&mut world, 1, 20, STANDARD); // A
    open(&mut world, 2, 10, STANDARD); // B
    activate(&mut world, 20, Some(1));
    t.update(&world);
    t.command(&world, go(2), None);
    t.update(&world);
    open(&mut world, 3, 10, STANDARD); // C joins the workspace shown
    t.update(&world);
    assert_eq!(
        t.workspace_of(WindowId(2)).and_then(|w| w.number()),
        Some(1)
    );
    assert_eq!(
        t.workspace_of(WindowId(3)).and_then(|w| w.number()),
        Some(2)
    );
    t.command(&world, go(2), None);
    activate(&mut world, 10, Some(3));
    t.update(&world);
    t.command(&world, go(1), None);
    activate(&mut world, 20, Some(1));
    t.update(&world);
    assert_eq!(shown(&t), 1);
    // B is clicked: its app comes in front, still with C as its focused window.
    activate(&mut world, 10, None);
    assert_eq!(world.focused_window(), Some(WindowId(3)));
    t.update(&world);
    assert_eq!(shown(&t), 1);
    world.apply(Event::FocusedWindowChanged {
        pid: Pid(10),
        id: Some(WindowId(2)),
    });
    t.update(&world);
    assert_eq!(shown(&t), 1);
    assert_eq!(
        t.take_switches()
            .iter()
            .filter(|w| **w == Switch::Shown(main(), Workspace::numbered(2)))
            .count(),
        1
    );
    activate(&mut world, 20, Some(1));
    t.update(&world);
    world.apply(Event::FocusedWindowChanged {
        pid: Pid(10),
        id: Some(WindowId(3)),
    });
    activate(&mut world, 10, None);
    t.update(&world);
    assert_eq!(shown(&t), 1);
    world.apply(Event::FocusedWindowChanged {
        pid: Pid(10),
        id: Some(WindowId(3)),
    });
    t.update(&world);
    assert_eq!(shown(&t), 2);
}

#[test]
fn a_window_moved_to_a_workspace_goes_there_and_is_shown_with_it() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    open(&mut world, 2, 10, STANDARD);
    focus(&mut world, 1);
    t.update(&world);
    assert_eq!(
        t.command(
            &world,
            move_to(WorkspaceRef::Number(3), true),
            Some(WindowId(2))
        ),
        Effect::Switched(Some(WindowId(2)))
    );
    assert_eq!(shown(&t), 3);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, PARKED), (2, VISIBLE)]);
    focus(&mut world, 2);
    t.update(&world);
    assert_eq!(
        t.command(&world, move_to(WorkspaceRef::Number(1), true), None),
        Effect::Switched(None)
    );
    let both = sorted(frames(&mut t, &world));
    assert_eq!(both.len(), 2);
    assert!(both.iter().all(|(_, f)| *f != PARKED));
    for n in [1, workspace::COUNT + 1] {
        assert_eq!(
            t.command(&world, move_to(WorkspaceRef::Number(n), true), None,),
            Effect::None
        );
    }
}

#[test]
fn relative_workspaces_count_from_the_one_shown_and_stop_at_the_ends() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    t.update(&world);
    let go = |t: &mut Tiling, by| {
        t.command(&world, Command::Workspace(WorkspaceRef::Relative(by)), None)
    };
    assert_eq!(go(&mut t, -1), Effect::None, "already the first");
    assert_eq!(go(&mut t, 3), Effect::Switched(None));
    assert_eq!(shown(&t), 4);
    go(&mut t, -2);
    assert_eq!(shown(&t), 2);
    go(&mut t, 100);
    assert_eq!(shown(&t), workspace::COUNT);
    assert_eq!(go(&mut t, 1), Effect::None, "already the last");
}

#[test]
fn a_window_moved_without_following_leaves_the_focus_behind() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    open(&mut world, 2, 10, STANDARD);
    focus(&mut world, 1);
    t.update(&world);
    focus(&mut world, 2);
    t.update(&world);
    let silently = |to| Command::MoveToWorkspace { to, follow: false };
    assert_eq!(
        t.command(&world, silently(WorkspaceRef::Relative(1)), None),
        Effect::Switched(Some(WindowId(1)))
    );
    assert_eq!(shown(&t), 1);
    assert_eq!(t.take_switches(), []);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, VISIBLE), (2, PARKED)]);
    assert_eq!(
        t.workspace_of(WindowId(2)).and_then(|ws| ws.number()),
        Some(2)
    );
    open(&mut world, 3, 10, STANDARD);
    t.update(&world);
    assert_eq!(
        t.command(&world, silently(WorkspaceRef::Number(5)), Some(WindowId(3))),
        Effect::Relayout
    );
    assert_eq!(shown(&t), 1);
}

#[test]
fn floating_windows_are_parked_with_their_workspace_and_come_back_where_they_were() {
    let mut world = world();
    let mut t = tiling();
    let float = FLOAT;
    put(&mut world, 1, FIXED, float);
    assert_eq!(frames(&mut t, &world), []);
    t.command(&world, go(2), None);
    assert_eq!(frames(&mut t, &world), [(1, PARKED)]);
    put(&mut world, 1, FIXED, PARKED);
    assert_eq!(frames(&mut t, &world), [(1, PARKED)]);
    assert_eq!(
        t.unparked(&world),
        [Target {
            id: WindowId(1),
            pid: Pid(10),
            frame: float
        }]
    );
    t.command(&world, go(1), None);
    assert_eq!(frames(&mut t, &world), [(1, float)]);
    put(&mut world, 1, FIXED, float);
    assert_eq!(frames(&mut t, &world), []);
    assert!(!t.is_parked(WindowId(1)));
}

#[test]
fn windows_coming_back_rejoin_the_workspace_they_left() {
    let mut world = world();
    let mut t = tiling();
    let float = FLOAT;
    open(&mut world, 1, 10, STANDARD);
    put(&mut world, 2, FIXED, float);
    t.update(&world);
    t.command(&world, go(2), None);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, PARKED), (2, PARKED)]);
    open_at(&mut world, 1, PARKED);
    put(&mut world, 2, FIXED, PARKED);
    t.update(&world);
    world.apply(Event::ServerWindows {
        windows: [(1, STANDARD), (2, FIXED)]
            .map(|(id, tags)| ServerWindow {
                id: WindowId(id),
                pid: Pid(10),
                bounds: PARKED,
                level: 0,
                alpha: 1.0,
                parent: None,
                tags: WindowTags(tags | WindowTags::MINIATURIZED),
                on_screen: true,
                title: None,
            })
            .to_vec(),
        titles: true,
    });
    assert_eq!(frames(&mut t, &world), []);
    open(&mut world, 4, 10, STANDARD);
    assert_eq!(frames(&mut t, &world), [(4, VISIBLE)]);
    open_at(&mut world, 1, PARKED);
    put(&mut world, 2, FIXED, PARKED);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [(1, PARKED), (2, PARKED), (4, VISIBLE)]
    );
    assert_eq!(
        sorted(
            t.unparked(&world)
                .iter()
                .map(|t| (t.id.0, t.frame))
                .collect()
        ),
        [(1, VISIBLE), (2, float)]
    );
    t.command(&world, go(1), None);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [(1, VISIBLE), (2, float), (4, PARKED)]
    );
}

#[test]
fn a_floating_window_shown_again_before_it_reaches_its_corner_still_comes_back() {
    let mut world = world();
    let mut t = tiling();
    let float = FLOAT;
    put(&mut world, 1, FIXED, float);
    t.update(&world);
    t.command(&world, go(2), None);
    assert_eq!(frames(&mut t, &world), [(1, PARKED)]);
    // Shown again before the move to its corner is seen: nothing to do yet.
    t.command(&world, go(1), None);
    assert_eq!(frames(&mut t, &world), []);
    put(&mut world, 1, FIXED, PARKED);
    assert_eq!(frames(&mut t, &world), [(1, float)]);
    put(&mut world, 1, FIXED, float);
    assert_eq!(frames(&mut t, &world), []);
    put(&mut world, 1, FIXED, Rect::new(50.0, 60.0, 300.0, 200.0));
    assert_eq!(frames(&mut t, &world), []);
}

#[test]
fn workspace_selectors_parse_as_hyprland_s() {
    use WorkspaceParse::{Invalid, Ok, Unsupported};
    let ok = |text: &str, to: WorkspaceRef| assert_eq!(WorkspaceRef::parse(text), Ok(to), "{text}");
    ok("1", WorkspaceRef::Number(1));
    ok(" 10 ", WorkspaceRef::Number(10));
    ok("+2", WorkspaceRef::Relative(2));
    ok("-3", WorkspaceRef::Relative(-3));
    ok("+0", WorkspaceRef::Relative(0));
    ok("+999", WorkspaceRef::Relative(i8::MAX));
    ok("r+1", WorkspaceRef::OnMonitor(1));
    ok("r-2", WorkspaceRef::OnMonitor(-2));
    ok("r~3", WorkspaceRef::OnMonitorAt(3));
    ok("special", WorkspaceRef::Special(Special::named("special")));
    ok("special:magic", WorkspaceRef::Special(magic()));
    for text in [
        "11", "42", "name:web", "e+1", "m+1", "previous", "1.5", "", "r",
    ] {
        assert_eq!(WorkspaceRef::parse(text), Unsupported, "{text}");
    }
    for text in ["0", "special:"] {
        assert!(matches!(WorkspaceRef::parse(text), Invalid(_)), "{text}");
    }
    let long = format!("special:{}", "x".repeat(WorkspaceRef::MAX_SPECIAL_NAME + 1));
    assert!(matches!(WorkspaceRef::parse(&long), Invalid(_)));
    let longest = format!("special:{}", "y".repeat(WorkspaceRef::MAX_SPECIAL_NAME));
    assert!(matches!(WorkspaceRef::parse(&longest), Ok(_)));
    assert_eq!(WorkspaceRef::number(3), Ok(WorkspaceRef::Number(3)));
    assert_eq!(WorkspaceRef::number(11), Unsupported);
    assert!(matches!(WorkspaceRef::number(-1), Invalid(_)));
}

#[test]
fn focusing_an_unmanaged_window_of_an_app_falls_back_to_its_recent_workspace() {
    let mut world = world();
    let mut t = tiling_both();
    // App 10 has managed windows on ws 1 (id 1) and ws 2 (id 2), plus an ignored
    // high-level window (id 370) that belongs to no workspace.
    open(&mut world, 1, 10, STANDARD);
    activate(&mut world, 10, Some(1));
    t.update(&world);
    t.command(&world, go(2), None);
    t.update(&world);
    open(&mut world, 2, 10, STANDARD);
    activate(&mut world, 10, Some(2));
    t.update(&world);
    world.apply(Event::ServerWindows {
        windows: vec![ServerWindow {
            id: WindowId(370),
            pid: Pid(10),
            bounds: Rect::new(0.0, 0.0, 200.0, 100.0),
            level: 25,
            alpha: 1.0,
            parent: None,
            tags: WindowTags(STANDARD),
            on_screen: true,
            title: None,
        }],
        titles: false,
    });
    t.update(&world);
    assert_eq!(t.workspace_of(WindowId(370)), None);

    // Switch to ws 3 with App 20 focused.
    t.command(&world, go(3), None);
    t.update(&world);
    open(&mut world, 3, 20, STANDARD);
    activate(&mut world, 20, Some(3));
    t.update(&world);
    assert_eq!(shown(&t), 3);

    // Clicking App 10 in the Dock activates it onto the unmanaged window 370:
    // fall back to App 10's most recent managed workspace (ws 2) and focus window 2.
    activate(&mut world, 10, Some(370));
    t.update(&world);
    assert_eq!(shown(&t), 2);
    assert_eq!(t.take_focus(), Some(WindowId(2)));

    // Switching away via keybind while 370 is still focused must not bounce back.
    t.command(&world, go(3), None);
    t.update(&world);
    assert_eq!(shown(&t), 3);
    assert_eq!(t.take_focus(), None);

    // Activating App 10 again onto 370 falls back to ws 2 again.
    activate(&mut world, 10, Some(370));
    t.update(&world);
    assert_eq!(shown(&t), 2);
    assert_eq!(t.take_focus(), Some(WindowId(2)));
}

#[test]
fn activating_an_app_with_no_tracked_focused_window_falls_back_to_its_workspace() {
    let mut world = world();
    let mut t = tiling_both();
    open(&mut world, 1, 10, STANDARD);
    activate(&mut world, 10, Some(1));
    t.update(&world);

    t.command(&world, go(3), None);
    t.update(&world);
    open(&mut world, 2, 20, STANDARD);
    activate(&mut world, 20, Some(2));
    t.update(&world);
    assert_eq!(shown(&t), 3);

    // App 10 activates and confirms focus = None (e.g. an untracked/skipped window).
    world.apply(Event::AppActivated(Pid(10)));
    t.update(&world);
    assert_eq!(shown(&t), 3);
    let changes = world.apply(Event::FocusedWindowChanged {
        pid: Pid(10),
        id: None,
    });
    assert!(changes.iter().any(crate::world::Change::lays_out));
    t.update(&world);
    assert_eq!(shown(&t), 1);
    assert_eq!(t.take_focus(), Some(WindowId(1)));
}

#[test]
fn unmanaged_window_focus_does_not_switch_when_recent_workspace_is_already_shown() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    activate(&mut world, 10, Some(1));
    t.update(&world);
    world.apply(Event::ServerWindows {
        windows: vec![ServerWindow {
            id: WindowId(370),
            pid: Pid(10),
            bounds: Rect::new(0.0, 0.0, 200.0, 100.0),
            level: 25,
            alpha: 1.0,
            parent: None,
            tags: WindowTags(STANDARD),
            on_screen: true,
            title: None,
        }],
        titles: false,
    });
    t.update(&world);

    // Already on ws 1: focusing unmanaged window 370 keeps ws 1 and does not steal focus.
    activate(&mut world, 10, Some(370));
    t.update(&world);
    assert_eq!(shown(&t), 1);
    assert_eq!(t.take_focus(), None);
}

#[test]
fn fallback_excludes_silent_pinned_and_pending_windows() {
    // 1. Silent (quiet) window on a hidden workspace must not be revealed by fallback.
    {
        let mut w = world();
        let mut t = tiling_both();
        open(&mut w, 1, 20, STANDARD);
        activate(&mut w, 20, Some(1));
        t.update(&w);
        reconfigure(&mut t, |c| c.window_rules = vec![to_workspace(5, true)]);
        // App 10 opens window 4 silently on ws 5 while app 10 is in front, then confirms None.
        activate(&mut w, 10, None);
        open(&mut w, 4, 10, STANDARD);
        t.update(&w);
        assert_eq!(t.workspace_of(WindowId(4)), Some(Workspace::numbered(5)));
        w.apply(Event::FocusedWindowChanged {
            pid: Pid(10),
            id: None,
        });
        t.update(&w);
        assert_eq!(shown(&t), 1);
        assert_eq!(t.take_focus(), None);
    }

    // 2. Pinned-only app does not switch workspaces on fallback.
    {
        let mut w = world();
        let mut t = tiling_both();
        open(&mut w, 1, 10, FIXED);
        activate(&mut w, 10, Some(1));
        t.update(&w);
        t.command(&w, Command::Pin(Toggle::On), Some(WindowId(1)));
        t.update(&w);
        t.command(&w, go(3), None);
        t.update(&w);
        open(&mut w, 2, 20, STANDARD);
        activate(&mut w, 20, Some(2));
        t.update(&w);
        w.apply(Event::AppActivated(Pid(10)));
        w.apply(Event::FocusedWindowChanged {
            pid: Pid(10),
            id: None,
        });
        t.update(&w);
        assert_eq!(shown(&t), 3);
        assert_eq!(t.take_focus(), None);
    }

    // 3. Pending focus_asked for the same app suppresses fallback.
    {
        let mut w = world();
        let mut t = tiling_both();
        open(&mut w, 1, 10, STANDARD);
        activate(&mut w, 10, Some(1));
        t.update(&w);
        t.command(&w, go(3), None);
        t.update(&w);
        open(&mut w, 2, 20, STANDARD);
        activate(&mut w, 20, Some(2));
        t.update(&w);
        t.focus_asked(WindowId(1));
        w.apply(Event::AppActivated(Pid(10)));
        w.apply(Event::FocusedWindowChanged {
            pid: Pid(10),
            id: None,
        });
        t.update(&w);
        assert_eq!(shown(&t), 3);
        assert_eq!(t.take_focus(), None);
    }
}

#[test]
fn fallback_handles_popups_special_cover_and_grouped_windows() {
    // 1. Focused child/popup reveals its parent's hidden workspace without stealing focus.
    {
        let mut w = world();
        let mut t = tiling_both();
        open(&mut w, 1, 10, STANDARD);
        activate(&mut w, 10, Some(1));
        t.update(&w);
        t.command(&w, go(3), None);
        t.update(&w);
        open(&mut w, 2, 20, STANDARD);
        activate(&mut w, 20, Some(2));
        t.update(&w);
        w.apply(Event::ServerWindows {
            windows: vec![ServerWindow {
                id: WindowId(11),
                pid: Pid(10),
                bounds: Rect::new(100.0, 100.0, 120.0, 80.0),
                level: 3,
                alpha: 1.0,
                parent: Some(WindowId(1)),
                tags: WindowTags(WindowTags::FLOATING),
                on_screen: true,
                title: None,
            }],
            titles: false,
        });
        activate(&mut w, 10, Some(11));
        assert_eq!(w.focused_window(), None);
        assert_eq!(w.focused_toplevel(), Some(WindowId(1)));
        t.update(&w);
        assert_eq!(shown(&t), 1);
        assert_eq!(t.take_focus(), None, "must not steal focus from the popup");
    }

    // 2. Special workspace covering the target numbered workspace is closed on fallback.
    {
        let mut w = world();
        let mut t = tiling_both();
        open(&mut w, 1, 10, STANDARD);
        activate(&mut w, 10, Some(1));
        t.update(&w);
        t.command(&w, Command::ToggleSpecial(magic()), None);
        t.update(&w);
        open(&mut w, 2, 20, STANDARD);
        activate(&mut w, 20, Some(2));
        t.update(&w);
        assert_eq!(t.open_special(main()), Some(magic()));
        w.apply(Event::AppActivated(Pid(10)));
        w.apply(Event::FocusedWindowChanged {
            pid: Pid(10),
            id: None,
        });
        t.update(&w);
        assert_eq!(t.open_special(main()), None);
        assert_eq!(t.take_focus(), Some(WindowId(1)));
    }

    // 3. Falling back to a hidden member of a group activates that member.
    {
        let mut w = world();
        let mut t = tiling_both();
        open(&mut w, 1, 10, STANDARD);
        activate(&mut w, 10, Some(1));
        t.update(&w);
        t.command(&w, Command::Group(GroupCommand::Toggle), Some(WindowId(1)));
        t.update(&w);
        open(&mut w, 2, 20, STANDARD);
        activate(&mut w, 20, Some(2));
        t.update(&w);
        // Window 2 auto-joins window 1's group; make window 2 the active member so 1 is hidden.
        let gid = t.group_of(WindowId(1)).expect("grouped").id();
        t.command(
            &w,
            Command::Group(GroupCommand::SwitchMember {
                group: gid,
                index: 1,
            }),
            None,
        );
        t.update(&w);
        assert_eq!(
            t.group_of(WindowId(1)).map(|g| g.current()),
            Some(WindowId(2))
        );
        t.command(&w, go(3), None);
        t.update(&w);
        w.apply(Event::AppActivated(Pid(10)));
        w.apply(Event::FocusedWindowChanged {
            pid: Pid(10),
            id: None,
        });
        t.update(&w);
        assert_eq!(shown(&t), 1);
        assert_eq!(t.take_focus(), Some(WindowId(1)));
        assert_eq!(
            t.group_of(WindowId(1)).map(|g| g.current()),
            Some(WindowId(1))
        );
    }
}
