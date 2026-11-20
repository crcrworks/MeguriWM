use super::*;

#[test]
fn dragging_a_tile_moves_the_sides_nearest_the_press() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    // In the upper left quarter of 2: its left side follows; its top is the
    // border of the area.
    assert!(t.begin_drag(&world, Grab::Resize, WindowId(2), at(600.0, 100.0)));
    assert_eq!(t.dragging(), Some((WindowId(2), Grab::Resize)));
    assert_eq!(t.drag_to(&world, at(550.0, 90.0)), Effect::Relayout);
    assert_eq!(
        frames(&mut t, &world),
        [
            (1, Rect::new(0.0, 30.0, 445.0, 600.0)),
            (2, Rect::new(455.0, 30.0, 545.0, 600.0)),
        ]
    );
    // From where the press was, not from the last position.
    t.drag_to(&world, at(700.0, 300.0));
    assert_eq!(
        frames(&mut t, &world)[0].1,
        Rect::new(0.0, 30.0, 595.0, 600.0)
    );
    assert_eq!(t.drag_to(&world, at(700.0, 100.0)), Effect::None);
    assert_eq!(t.end_drag(&world), Some((WindowId(2), Grab::Resize)));
    assert_eq!(t.drag_to(&world, at(800.0, 100.0)), Effect::None);
    // 1's left side is the border: its right side follows instead.
    assert!(t.begin_drag(&world, Grab::Resize, WindowId(1), at(100.0, 100.0)));
    t.drag_to(&world, at(50.0, 100.0));
    assert_eq!(
        frames(&mut t, &world)[0].1,
        Rect::new(0.0, 30.0, 545.0, 600.0)
    );
}

#[test]
fn dragging_one_side_of_a_tile_keeps_the_others_where_they_were() {
    let mut world = world();
    let mut t = tiling();
    // 1 | 2 over (3 | 4).
    tiles(&mut t, &mut world, &[1, 2, 3, 4]);
    assert_eq!(
        sorted(frames(&mut t, &world))[2..],
        [
            (3, Rect::new(505.0, 335.0, 240.0, 295.0)),
            (4, Rect::new(755.0, 335.0, 245.0, 295.0)),
        ]
    );
    assert!(t.begin_drag(&world, Grab::Resize, WindowId(3), at(550.0, 400.0)));
    // Not as far as 450: the box of 2 over (3 | 4) would turn square, and split
    // side by side.
    t.drag_to(&world, at(460.0, 400.0));
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [
            (1, Rect::new(0.0, 30.0, 405.0, 600.0)),
            (2, Rect::new(415.0, 30.0, 585.0, 295.0)),
            (3, Rect::new(415.0, 335.0, 330.0, 295.0)),
            (4, Rect::new(755.0, 335.0, 245.0, 295.0)),
        ]
    );
    t.drag_to(&world, at(460.0, 300.0));
    assert_eq!(
        sorted(frames(&mut t, &world))[1..],
        [
            (2, Rect::new(415.0, 30.0, 585.0, 195.0)),
            (3, Rect::new(415.0, 235.0, 330.0, 395.0)),
            (4, Rect::new(755.0, 235.0, 245.0, 395.0)),
        ]
    );
}

#[test]
fn dragging_a_floating_window_moves_its_sides_down_to_a_minimum() {
    let mut world = world();
    let mut t = tiling();
    let floated = FLOAT;
    put(&mut world, 1, STANDARD, floated);
    float_at(&mut t, &mut world, 1, floated);
    assert!(t.begin_drag(&world, Grab::Resize, WindowId(1), at(620.0, 120.0)));
    assert_eq!(t.drag_to(&world, at(570.0, 70.0)), Effect::Relayout);
    assert_eq!(
        frames(&mut t, &world),
        [(1, Rect::new(550.0, 50.0, 350.0, 250.0))]
    );
    assert_eq!(t.drag_to(&world, at(570.0, 70.0)), Effect::None);
    t.drag_to(&world, at(900.0, 400.0));
    assert_eq!(
        frames(&mut t, &world),
        [(1, Rect::new(880.0, 280.0, 20.0, 20.0))]
    );
    t.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(1)));
    t.update(&world);
    assert_eq!(t.drag_to(&world, at(600.0, 100.0)), Effect::None);
    assert_eq!(t.dragging(), None);
}

#[test]
fn only_shown_windows_in_scope_a_grab_would_act_on_can_be_dragged() {
    for grab in [Grab::Move, Grab::Resize] {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 20, STANDARD);
        put(&mut world, 2, FIXED, FLOAT);
        open(&mut world, 3, 10, STANDARD);
        t.update(&world);
        let begin = |t: &mut Tiling, id| t.begin_drag(&world, grab, WindowId(id), at(150.0, 150.0));
        assert!(!begin(&mut t, 1), "out of scope");
        assert!(!begin(&mut t, 9), "unknown");
        assert_eq!(
            t.begin_drag(&world, grab, WindowId(2), at(650.0, 150.0)),
            grab == Grab::Move,
            "a fixed size moves but does not resize"
        );
        t.end_drag(&world);
        assert!(begin(&mut t, 3));
        t.command(&world, go(2), None);
        t.update(&world);
        assert_eq!(t.drag_to(&world, at(300.0, 150.0)), Effect::None);
        assert_eq!(t.dragging(), None);
        assert!(!begin(&mut t, 3), "parked");
    }
}

#[test]
fn moving_a_tile_lifts_it_out_until_it_is_let_go_by_the_pointer() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    // Pressed and let go without moving: nothing changes.
    assert!(t.begin_drag(&world, Grab::Move, WindowId(2), at(700.0, 300.0)));
    assert_eq!(t.end_drag(&world), Some((WindowId(2), Grab::Move)));
    assert_eq!(t.take_picked_up(), None);
    assert!(t.is_tiled(WindowId(2)));
    assert!(t.begin_drag(&world, Grab::Move, WindowId(2), at(700.0, 300.0)));
    assert_eq!(t.dragging(), Some((WindowId(2), Grab::Move)));
    assert_eq!(sorted(frames(&mut t, &world)), [(1, LEFT), (2, RIGHT)]);
    assert_eq!(t.take_picked_up(), None);
    assert_eq!(t.drag_to(&world, at(300.0, 330.0)), Effect::Relayout);
    assert_eq!(t.take_picked_up(), Some(WindowId(2)));
    assert!(!t.is_tiled(WindowId(2)));
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [(1, VISIBLE), (2, Rect::new(53.0, 30.0, 495.0, 600.0))]
    );
    assert_eq!(t.drag_to(&world, at(310.0, 340.0)), Effect::Relayout);
    assert_eq!(t.take_picked_up(), None);
    assert_eq!(
        frames(&mut t, &world)[1],
        (2, Rect::new(63.0, 40.0, 495.0, 600.0))
    );
    assert_eq!(t.end_drag(&world), Some((WindowId(2), Grab::Move)));
    assert_eq!(t.dragging(), None);
    assert!(t.is_tiled(WindowId(2)));
    assert_eq!(sorted(frames(&mut t, &world)), [(1, RIGHT), (2, LEFT)]);
}

#[test]
fn a_tile_let_go_splits_the_window_nearest_the_pointer_on_its_side() {
    let mut world = world();
    let mut t = tiling();
    // 1 | (2 over 3).
    tiles(&mut t, &mut world, &[1, 2, 3]);
    settle(&mut t, &mut world);
    assert!(t.begin_drag(&world, Grab::Move, WindowId(1), at(200.0, 300.0)));
    // Without 1, 2 | 3 side by side; let go over the lower half of 3 (taller
    // than wide), 1 goes below it.
    t.drag_to(&world, at(750.0, 500.0));
    t.end_drag(&world);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [
            (1, Rect::new(505.0, 335.0, 495.0, 295.0)),
            (2, LEFT),
            (3, Rect::new(505.0, 30.0, 495.0, 295.0)),
        ]
    );
}

/// Floating a tile while it is carried lets it go first, as in Hyprland. Its
/// frame is still where it was picked up (only its look moved), so that is not
/// where it floats.
#[test]
fn floating_a_carried_tile_floats_it_where_it_was_let_go() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    assert!(t.begin_drag(&world, Grab::Move, WindowId(2), at(700.0, 300.0)));
    t.drag_to(&world, at(300.0, 330.0));
    t.update(&world);
    // What the core does on the command: the drag ends, then the float.
    assert_eq!(t.end_drag(&world), Some((WindowId(2), Grab::Move)));
    t.update(&world);
    assert_eq!(
        t.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(2))),
        Effect::Relayout
    );
    assert_eq!(world.window(WindowId(2)).unwrap().frame, RIGHT);
    let floated = Rect::new(98.0, 230.0, 300.0, 200.0);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, VISIBLE), (2, floated)]);
    assert!(!t.is_tiled(WindowId(2)));
    put(&mut world, 2, STANDARD, floated);
    t.update(&world);
    put(&mut world, 2, STANDARD, Rect::new(40.0, 50.0, 300.0, 200.0));
    assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
}

#[test]
fn moving_a_floating_window_holds_it_where_pressed_and_leaves_it_where_let_go() {
    let mut world = world();
    let mut t = tiling();
    let float = FLOAT;
    put(&mut world, 1, FIXED, float);
    t.update(&world);
    assert!(t.begin_drag(&world, Grab::Move, WindowId(1), at(650.0, 150.0)));
    t.drag_to(&world, at(500.0, 250.0));
    let moved = Rect::new(450.0, 200.0, 300.0, 200.0);
    assert_eq!(frames(&mut t, &world), [(1, moved)]);
    assert_eq!(t.end_drag(&world), Some((WindowId(1), Grab::Move)));
    assert_eq!(frames(&mut t, &world), [(1, moved)]);
    put(&mut world, 1, FIXED, moved);
    assert_eq!(frames(&mut t, &world), [(1, moved)]);
    put(&mut world, 1, FIXED, float);
    assert_eq!(frames(&mut t, &world), []);
}

#[test]
fn a_carried_window_goes_along_to_the_workspace_shown_and_keeps_the_focus() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    focus(&mut world, 2);
    t.update(&world);
    assert!(t.begin_drag(&world, Grab::Move, WindowId(2), at(700.0, 300.0)));
    t.drag_to(&world, at(500.0, 330.0));
    assert_eq!(t.command(&world, go(2), None), Effect::Switched(None));
    let parked = Rect::new(999.0, 629.0, 495.0, 600.0);
    let carried = Rect::new(253.0, 30.0, 495.0, 600.0);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, parked), (2, carried)]);
    assert!(!t.is_parked(WindowId(2)));
    t.end_drag(&world);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, parked), (2, VISIBLE)]);
    assert_eq!(t.workspace_of(WindowId(2)), Some(Workspace::numbered(2)));
}

#[test]
fn a_tile_let_go_over_another_display_joins_the_workspace_shown_there() {
    let mut world = world();
    side_by_side(&mut world);
    let mut t = tiling();
    open_at(&mut world, 1, Rect::new(100.0, 100.0, 300.0, 200.0));
    t.update(&world);
    open_at(&mut world, 2, Rect::new(200.0, 100.0, 300.0, 200.0));
    settle(&mut t, &mut world);
    assert!(t.begin_drag(&world, Grab::Move, WindowId(2), at(700.0, 300.0)));
    t.drag_to(&world, at(1500.0, 300.0));
    t.end_drag(&world);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [(1, VISIBLE), (2, Rect::new(1000.0, 30.0, 1000.0, 600.0))]
    );
    assert_eq!(t.workspace_of(WindowId(2)), Some(Workspace::numbered(2)));
}

#[test]
fn a_carried_window_that_leaves_ends_the_move() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    assert!(t.begin_drag(&world, Grab::Move, WindowId(2), at(700.0, 300.0)));
    t.drag_to(&world, at(500.0, 330.0));
    put(&mut world, 2, STANDARD | WindowTags::MINIATURIZED, RIGHT);
    assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
    assert_eq!(t.dragging(), None);
    put(&mut world, 2, STANDARD, RIGHT);
    assert_eq!(frames(&mut t, &world).len(), 2);
    assert!(t.is_tiled(WindowId(2)));
}
