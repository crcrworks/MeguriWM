use super::*;

#[test]
fn the_whole_scope_takes_regular_apps_but_the_excluded_ones_and_its_own() {
    let app = |pid, bundle: Option<&str>, policy| AppInfo {
        pid: Pid(pid),
        bundle_id: bundle.map(Into::into),
        name: String::new(),
        policy,
        hidden: false,
    };
    let scope = Scope::all(["com.example.excluded".to_owned()], Pid(99));
    let regular = ActivationPolicy::Regular;
    assert!(scope.contains(&app(1, Some("com.example.app"), regular)));
    assert!(scope.contains(&app(2, None, regular)));
    assert!(!scope.contains(&app(3, Some("com.example.excluded"), regular)));
    assert!(!scope.contains(&app(99, None, regular)));
    assert!(!scope.contains(&app(
        4,
        Some("com.example.agent"),
        ActivationPolicy::Accessory
    )));
}

#[test]
fn tiled_windows_keep_their_border_inside_their_share() {
    let mut world = world();
    let mut t = tiling_with(Settings {
        border: 2.0,
        ..Settings::default()
    });
    open(&mut world, 1, 10, STANDARD);
    open(&mut world, 2, 10, STANDARD);
    // Shares of 495 + 10 + 495; the borders' outer edges keep the gap.
    assert_eq!(
        frames(&mut t, &world),
        [
            (1, Rect::new(2.0, 32.0, 491.0, 596.0)),
            (2, Rect::new(507.0, 32.0, 491.0, 596.0)),
        ]
    );
}

#[test]
fn windows_leave_and_rejoin_the_tree() {
    let mut world = world();
    let mut t = tiling();
    open(&mut world, 1, 10, STANDARD);
    open(&mut world, 2, 10, STANDARD);
    let both = frames(&mut t, &world);
    assert_eq!(both.len(), 2);
    assert_eq!(both[0].1, Rect::new(0.0, 30.0, 495.0, 600.0));
    open(&mut world, 2, 10, STANDARD | WindowTags::MINIATURIZED);
    assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
    open(&mut world, 2, 10, STANDARD);
    assert_eq!(frames(&mut t, &world), both);
    close(&mut world, 1);
    assert_eq!(frames(&mut t, &world), [(2, VISIBLE)]);
}

#[test]
fn workspace_rules_set_the_gaps_by_the_tiles_a_workspace_has() {
    let mut world = world();
    let mut t = tiling_ruled(vec![gap_rule("w[tv1]", 300.0), gap_rule("w[tv2]", 150.0)]);
    open(&mut world, 1, 10, STANDARD);
    let alone = [(1, Rect::new(300.0, 30.0, 400.0, 600.0))];
    assert_eq!(frames(&mut t, &world), alone);
    open(&mut world, 3, 10, FIXED);
    assert_eq!(frames(&mut t, &world), alone);
    open(&mut world, 2, 10, STANDARD);
    assert_eq!(
        frames(&mut t, &world),
        [
            (1, Rect::new(150.0, 30.0, 345.0, 600.0)),
            (2, Rect::new(505.0, 30.0, 345.0, 600.0)),
        ]
    );
    open(&mut world, 4, 10, STANDARD);
    let three = frames(&mut t, &world);
    assert_eq!(three.len(), 3);
    assert!(
        three.iter().any(|(_, r)| r.origin.x == 0.0),
        "no rule: gaps_out 0"
    );
    open(&mut world, 4, 10, STANDARD | WindowTags::MINIATURIZED);
    open(&mut world, 2, 10, STANDARD | WindowTags::MINIATURIZED);
    assert_eq!(frames(&mut t, &world), alone);
}

#[test]
fn a_new_tile_goes_where_the_gaps_before_it_put_the_boxes() {
    // One tile has a tall box (400 x 600), two a wide one: as in Hyprland, the
    // box laid out so far decides the half, so the pointer at the top right puts
    // the new window in the first half, which two tiles lay out on the left.
    let mut world = world();
    let mut t = tiling_ruled(vec![gap_rule("w[t1]", 300.0)]);
    t.set_pointer(Box::new(|| Some(Point { x: 990.0, y: 40.0 })));
    open(&mut world, 1, 10, STANDARD);
    t.update(&world);
    open(&mut world, 2, 10, STANDARD);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [
            (1, Rect::new(505.0, 30.0, 495.0, 600.0)),
            (2, Rect::new(0.0, 30.0, 495.0, 600.0)),
        ]
    );
}

#[test]
fn a_layout_area_overrides_the_visible_frame_of_its_display() {
    let mut world = world();
    let area = Rect::new(600.0, 300.0, 300.0, 200.0);
    let mut t = tiling_with(Settings {
        area: Some(area),
        ..Settings::default()
    });
    open(&mut world, 1, 10, STANDARD);
    assert_eq!(frames(&mut t, &world), [(1, area)]);
    let mut world2 = world_on(vec![display(
        2,
        "2",
        "",
        Rect::new(2000.0, 0.0, 1000.0, 630.0),
        8,
    )]);
    let mut t = tiling_with(Settings {
        area: Some(area),
        ..Settings::default()
    });
    open_at(&mut world2, 1, Rect::new(2100.0, 100.0, 300.0, 200.0));
    assert_eq!(frames(&mut t, &world2), []);
}

#[test]
fn a_window_focused_as_it_opens_splits_the_one_focused_before() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    t.set_pointer(Box::new(|| Some(Point { x: 600.0, y: 100.0 })));
    focus(&mut world, 2);
    t.update(&world);
    // 3 opens focused: it splits 2, the active window before it, on the side of
    // the pointer (2 is taller than wide, the pointer above its middle).
    open(&mut world, 3, 10, STANDARD);
    focus(&mut world, 3);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [
            (1, Rect::new(0.0, 30.0, 495.0, 600.0)),
            (2, Rect::new(505.0, 335.0, 495.0, 295.0)),
            (3, Rect::new(505.0, 30.0, 495.0, 295.0)),
        ]
    );
}

#[test]
fn without_an_active_tile_a_new_window_splits_the_one_by_the_pointer() {
    let mut world = world();
    let mut t = tiling();
    t.set_pointer(Box::new(|| Some(Point { x: 900.0, y: 600.0 })));
    tiles(&mut t, &mut world, &[1, 2, 3]);
    open(&mut world, 4, 10, STANDARD);
    let after = sorted(frames(&mut t, &world));
    assert_eq!(after[2], (3, Rect::new(505.0, 335.0, 240.0, 295.0)));
    assert_eq!(after[3], (4, Rect::new(755.0, 335.0, 245.0, 295.0)));
    // A window moved to another workspace is the active one itself: it splits
    // the window by the pointer there, on the pointer's side.
    focus(&mut world, 1);
    t.update(&world);
    t.command(
        &world,
        move_to(WorkspaceRef::Number(2), true),
        Some(WindowId(1)),
    );
    focus(&mut world, 2);
    t.update(&world);
    t.command(
        &world,
        move_to(WorkspaceRef::Number(2), true),
        Some(WindowId(2)),
    );
    assert_eq!(
        sorted(frames(&mut t, &world))[..2],
        [
            (1, Rect::new(0.0, 30.0, 495.0, 600.0)),
            (2, Rect::new(505.0, 30.0, 495.0, 600.0)),
        ]
    );
}
