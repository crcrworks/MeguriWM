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
        [(1, VISIBLE), (2, Rect::new(105.0, 60.0, 495.0, 600.0))]
    );
    assert_eq!(t.drag_to(&world, at(310.0, 340.0)), Effect::Relayout);
    assert_eq!(t.take_picked_up(), None);
    assert_eq!(
        frames(&mut t, &world)[1],
        (2, Rect::new(115.0, 70.0, 495.0, 600.0))
    );
    assert_eq!(t.end_drag(&world), Some((WindowId(2), Grab::Move)));
    assert_eq!(t.dragging(), None);
    assert!(t.is_tiled(WindowId(2)));
    assert_eq!(sorted(frames(&mut t, &world)), [(1, RIGHT), (2, LEFT)]);
}

/// Picking a tile up keeps the grabbed point under the pointer: the offset from
/// that point to the window's top-left corner is saved at the start and stays the
/// same as the pointer moves, instead of centring the window on the pointer.
#[test]
fn moving_a_tile_keeps_the_grabbed_point_under_the_pointer() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    let press = at(700.0, 40.0);
    let frame = frames(&mut t, &world)[1].1;
    assert_eq!(frame, RIGHT);
    let offset = Point {
        x: press.x - frame.origin.x,
        y: press.y - frame.origin.y,
    };
    assert!(t.begin_drag(&world, Grab::Move, WindowId(2), press));
    assert_eq!(t.drag_to(&world, at(300.0, 330.0)), Effect::Relayout);
    let carried = frames(&mut t, &world)[1].1;
    assert_eq!(carried, Rect::new(105.0, 320.0, 495.0, 600.0));
    assert_eq!(
        Point {
            x: 300.0 - carried.origin.x,
            y: 330.0 - carried.origin.y,
        },
        offset,
        "the grabbed point stays under the pointer"
    );
    assert_eq!(t.drag_to(&world, at(600.0, 200.0)), Effect::Relayout);
    let moved = frames(&mut t, &world)[1].1;
    assert_eq!(moved, Rect::new(405.0, 190.0, 495.0, 600.0));
    assert_eq!(
        Point {
            x: 600.0 - moved.origin.x,
            y: 200.0 - moved.origin.y,
        },
        offset,
        "the offset is kept through the drag"
    );
    assert_eq!(t.end_drag(&world), Some((WindowId(2), Grab::Move)));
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
    let carried = Rect::new(305.0, 60.0, 495.0, 600.0);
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

/// A plain left press in a tile's title bar takes it to move, the gap beside it to
/// resize: without Option, as the pointer's own gestures.
#[test]
fn a_plain_press_takes_a_title_bar_to_move_and_a_gap_to_resize() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    // The window's frame has the border taken off (none here), so 1 is LEFT and 2
    // RIGHT: 505 x 30 is in 2's title bar, 500 x 300 is in the gap between them.
    let at_point = |t: &Tiling, p| t.plain_grabs(&world, p);
    assert_eq!(
        at_point(&t, at(700.0, 40.0)),
        [PlainGrab {
            id: WindowId(2),
            kind: PlainKind::Move,
            area: RIGHT,
        }]
    );
    // Two points into the gap from the left of 2: its left edge, and only its left
    // edge, so the press is not also a vertical resize.
    assert_eq!(
        at_point(&t, at(503.0, 300.0)),
        [PlainGrab {
            id: WindowId(2),
            kind: PlainKind::Resize([Some(Direction::Left), None]),
            area: RIGHT,
        }],
        "the gap takes the nearer side of it"
    );
    // Inside 2 but not in its title bar, away from any edge: nothing.
    assert_eq!(at_point(&t, at(700.0, 300.0)), []);
    // The outer gap takes the outer edge.
    assert_eq!(
        at_point(&t, at(2.0, 300.0)),
        [PlainGrab {
            id: WindowId(1),
            kind: PlainKind::Resize([Some(Direction::Left), None]),
            area: LEFT,
        }]
    );
    // A corner takes the side the drag can move, where the press is outside 1
    // (above it: 1 starts at 30). Both tiles are as tall as the area, so neither has
    // a split up or down: the top edge moves nothing, and only the left side is
    // offered.
    assert_eq!(
        at_point(&t, at(3.0, 27.0)),
        [PlainGrab {
            id: WindowId(1),
            kind: PlainKind::Resize([Some(Direction::Left), None]),
            area: LEFT,
        }]
    );
    // A press in the title bar just inside the top edge still takes the edge that
    // can move: the left side of 1 here, as the vertical one has nothing to move.
    assert_eq!(
        at_point(&t, at(3.0, 33.0))[0].kind,
        PlainKind::Resize([Some(Direction::Left), None])
    );
    // Clear of the edges, the top strip of a tile as tall as the area moves it: the
    // vertical edge there would resize nothing, so the press is the title bar's.
    assert_eq!(at_point(&t, at(200.0, 33.0))[0].kind, PlainKind::Move);
    // Below the edge band the title bar moves the tile.
    assert_eq!(
        at_point(&t, at(400.0, 50.0))[0].kind,
        PlainKind::Move,
        "down in the title bar, clear of the edges"
    );
    // Stacked tiles do have a split up and down: their top and bottom edges resize.
    let mut stacked_world = super::world();
    let mut stacked = tiling();
    tiles(&mut stacked, &mut stacked_world, &[1, 2, 3, 4]);
    settle(&mut stacked, &mut stacked_world);
    // 1 is as tall as the area; 2 sits over (3 | 4), and the split between them is
    // the one their bottom and top edges move.
    assert_eq!(
        stacked.plain_grabs(&stacked_world, at(520.0, 323.0))[0].kind,
        PlainKind::Resize([None, Some(Direction::Down)]),
        "2's bottom edge, against 3 and 4"
    );
    assert_eq!(
        stacked.plain_grabs(&stacked_world, at(520.0, 333.0))[0].kind,
        PlainKind::Resize([None, Some(Direction::Up)]),
        "3's top edge, against 2"
    );
    // And it moves: 2's bottom edge dragged 20 points up takes 20 from 2.
    let grab = stacked.plain_grabs(&stacked_world, at(520.0, 323.0))[0];
    assert!(stacked.begin_plain_drag(&stacked_world, grab.id, grab.kind, at(520.0, 323.0)));
    assert_eq!(
        stacked.drag_to(&stacked_world, at(520.0, 303.0)),
        Effect::Relayout
    );
    assert_eq!(
        sorted(frames(&mut stacked, &stacked_world))[1]
            .1
            .size
            .height,
        275.0,
        "2 gives 20 points up"
    );
    stacked.end_drag(&stacked_world);
}

#[test]
fn a_plain_drag_on_an_edge_resizes_the_tile_it_belongs_to() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    // As a plain press takes the left edge of 2, and moves it 40 points left.
    let grab = t.plain_grabs(&world, at(503.0, 300.0))[0];
    assert!(t.begin_plain_drag(&world, grab.id, grab.kind, at(503.0, 300.0)));
    assert_eq!(t.dragging(), Some((WindowId(2), Grab::Resize)));
    assert_eq!(t.drag_to(&world, at(463.0, 300.0)), Effect::Relayout);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [
            (1, Rect::new(0.0, 30.0, 455.0, 600.0)),
            (2, Rect::new(465.0, 30.0, 535.0, 600.0)),
        ],
        "1 gives up 40 points, and 2's right side stays"
    );
    t.end_drag(&world);
    // The title bar moves it instead.
    let grab = t.plain_grabs(&world, at(700.0, 40.0))[0];
    assert_eq!(grab.kind, PlainKind::Move);
    assert!(t.begin_plain_drag(&world, grab.id, grab.kind, at(700.0, 40.0)));
    assert_eq!(t.dragging(), Some((WindowId(2), Grab::Move)));
    assert_eq!(t.drag_to(&world, at(200.0, 300.0)), Effect::Relayout);
    assert_eq!(t.take_picked_up(), Some(WindowId(2)));
    assert_eq!(t.end_drag(&world), Some((WindowId(2), Grab::Move)));
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [
            (1, Rect::new(505.0, 30.0, 495.0, 600.0)),
            (2, Rect::new(0.0, 30.0, 495.0, 600.0)),
        ],
        "let go over the left half of 1, it takes that half"
    );
}

#[test]
fn floating_parked_and_hidden_tiles_are_never_plain_grabbed() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    // A floating window is the app's, edge and title bar alike.
    float_at(&mut t, &mut world, 1, FLOAT);
    assert!(
        t.plain_grabs(&world, at(700.0, 40.0))
            .iter()
            .all(|g| g.id != WindowId(1))
    );
    assert!(
        t.plain_grabs(&world, at(FLOAT.origin.x, FLOAT.origin.y + 4.0))
            .iter()
            .all(|g| g.id != WindowId(1))
    );
    // A tile of a hidden workspace is parked, and no press finds it there.
    let mut elsewhere = super::world();
    let mut hidden = tiling();
    tiles(&mut hidden, &mut elsewhere, &[1, 2]);
    settle(&mut hidden, &mut elsewhere);
    assert_eq!(
        hidden.command(&elsewhere, go(2), None),
        Effect::Switched(None)
    );
    hidden.update(&elsewhere);
    assert!(
        hidden.plain_grabs(&elsewhere, at(700.0, 40.0)).is_empty(),
        "hidden"
    );
}

#[test]
fn plain_grabs_follow_the_mouse_settings() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    for (drag_title_bar, resize_on_border, taller, edges) in [
        (true, true, true, true),
        (false, true, false, true),
        (true, false, true, false),
        (false, false, false, false),
    ] {
        reconfigure(&mut t, |c| {
            c.mouse.drag_title_bar = drag_title_bar;
            c.mouse.resize_on_border = resize_on_border;
        });
        let what = format!("{drag_title_bar} {resize_on_border}");
        assert_eq!(
            t.plain_grabs(&world, at(700.0, 40.0))
                .iter()
                .any(|g| g.kind == PlainKind::Move),
            taller,
            "{what}"
        );
        // A point three points into the gap, which no title bar reaches.
        assert_eq!(
            t.plain_grabs(&world, at(508.0, 300.0))
                .iter()
                .any(|g| matches!(g.kind, PlainKind::Resize(_))),
            edges,
            "{what}"
        );
    }
    // The inside band reaches as far in as macOS resizes from, and turning the
    // settings off leaves every press the app's.
    reconfigure(&mut t, |c| {
        c.mouse.drag_title_bar = true;
        c.mouse.resize_on_border = true;
    });
    assert!(
        matches!(
            t.plain_grabs(&world, at(513.0, 300.0))[0].kind,
            PlainKind::Resize(_)
        ),
        "8 points inside 2's left edge is still its edge"
    );
    reconfigure(&mut t, |c| c.mouse.resize_on_border = false);
    assert_eq!(t.plain_grabs(&world, at(513.0, 300.0)), []);
    reconfigure(&mut t, |c| c.mouse.drag_title_bar = false);
    assert_eq!(t.plain_grabs(&world, at(700.0, 40.0)), []);
}

#[test]
fn the_tap_decides_plain_presses_from_the_tiles_it_was_last_told_about() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    let targets = t.plain_targets(&world);
    assert!(targets.takes(at(700.0, 40.0)), "a title bar");
    assert!(targets.takes(at(503.0, 300.0)), "a gap");
    assert!(!targets.takes(at(700.0, 300.0)), "the middle of a tile");
    // Its settings come along with it.
    reconfigure(&mut t, |c| {
        c.mouse.drag_title_bar = false;
        c.mouse.resize_on_border = false;
    });
    let none = t.plain_targets(&world);
    assert!(!none.takes(at(700.0, 40.0)));
    assert!(!none.takes(at(503.0, 300.0)));
}

/// The tap also needs the kind of grab and the app it belongs to: a title bar is only
/// the tile's when the app does not draw it itself (a browser's tab strip), and that
/// is asked per app. The offer is the one `plain_grabs` makes to the core.
#[test]
fn the_tap_is_told_which_grab_and_which_app_a_press_takes() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    let targets = t.plain_targets(&world);
    assert_eq!(
        targets.hit(at(700.0, 40.0)),
        Some((PlainHit::TitleBar, Pid(10))),
        "a title bar"
    );
    assert_eq!(
        targets.hit(at(503.0, 300.0)),
        Some((PlainHit::Edge, Pid(10))),
        "the gap beside 2"
    );
    assert_eq!(targets.hit(at(700.0, 300.0)), None, "the middle of a tile");
    let grabs = t.plain_grabs(&world, at(700.0, 40.0));
    assert_eq!(grabs.len(), 1);
    assert_eq!(grabs[0].id, WindowId(2));
    assert_eq!(grabs[0].kind, PlainKind::Move);
    let grabs = t.plain_grabs(&world, at(503.0, 300.0));
    assert!(matches!(grabs[0].kind, PlainKind::Resize(_)));
}

/// A floating window over a tile is the app's to drag: no plain press in it is taken
/// for the tile's underneath.
#[test]
fn a_floating_window_stops_a_plain_press_from_taking_the_tile_under_it() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1]);
    settle(&mut t, &mut world);
    // Floating over the tile's title bar.
    float_at(&mut t, &mut world, 9, FLOAT);
    put(&mut world, 9, FIXED, Rect::new(100.0, 25.0, 300.0, 200.0));
    t.update(&world);
    let targets = t.plain_targets(&world);
    assert!(
        targets.takes(at(400.0, 40.0)),
        "beside it, the tile's title bar is still the tap's"
    );
    assert!(
        !targets.takes(at(200.0, 40.0)),
        "over the floating window it is not"
    );
}

/// A floating window WindowServer passes over does not hold presses: the alpha the app
/// gave it is 0 (not transparent pixels it draws, nor the system alpha MeguriWM fades
/// with), so the tile (or the desktop in the gap) is what is there. Left in, its frame
/// vetoed the press and the drag never began — the Option+A workspace's OpenBot
/// window, alpha 0 and 960 points wide, covered its only split.
#[test]
fn an_invisible_floating_window_does_not_stop_a_plain_edge_grab() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    let over_both = Rect::new(400.0, 30.0, 300.0, 600.0);
    open_with_alpha(&mut world, 9, 10, FIXED, over_both, 0.0);
    t.update(&world);
    assert_eq!(world.window(WindowId(9)).map(|w| w.frame), Some(over_both));
    assert!(!t.is_tiled(WindowId(9)), "it floats there");
    let targets = t.plain_targets(&world);
    assert!(
        targets.takes(at(503.0, 300.0)),
        "the split is the tiles', not the invisible window's"
    );
    let grab = t.plain_grabs(&world, at(503.0, 300.0))[0];
    assert!(t.begin_plain_drag(&world, grab.id, grab.kind, at(503.0, 300.0)));
    assert_eq!(t.dragging(), Some((WindowId(2), Grab::Resize)));
    t.end_drag(&world);
    // Shown, the same window holds the press again.
    open_with_alpha(&mut world, 9, 10, FIXED, over_both, 1.0);
    t.update(&world);
    let targets = t.plain_targets(&world);
    assert!(
        !targets.takes(at(503.0, 300.0)),
        "a visible one is the app's"
    );
}

/// The only tile of a workspace has no split in either direction, so an edge drag
/// would move nothing: the tap leaves those presses to the app rather than
/// swallowing a gesture that does nothing.
#[test]
fn a_lone_tile_offers_no_edge_to_resize() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1]);
    settle(&mut t, &mut world);
    let lone = frames(&mut t, &world)[0].1;
    for point in [
        at(lone.origin.x - 2.0, 300.0),
        at(lone.max_x() + 2.0, 300.0),
        at(400.0, lone.origin.y - 2.0),
        at(400.0, lone.max_y() + 2.0),
    ] {
        assert!(
            t.plain_grabs(&world, point).is_empty(),
            "{point:?}: nothing to move, so no grab"
        );
        assert!(!t.plain_targets(&world).takes(point), "{point:?}");
        assert!(!t.begin_plain_drag(
            &world,
            WindowId(1),
            PlainKind::Resize([Some(Direction::Left), None]),
            point
        ));
    }
    // Its title bar still moves it.
    assert!(matches!(
        t.plain_grabs(&world, at(400.0, 40.0))[0].kind,
        PlainKind::Move
    ));
}

/// A tile as wide as the area — the top of a display split top and bottom — has no
/// split to its left or right, and none above it: only its bottom edge can move
/// anything, and the others stay the app's rather than being swallowed.
#[test]
fn a_full_width_row_takes_only_the_side_with_a_split_below_it() {
    let mut world = world_on(vec![display(
        1,
        "1",
        "",
        Rect::new(0.0, 0.0, 600.0, 1000.0),
        7,
    )]);
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    let rows = frames(&mut t, &world);
    let upper = rows.iter().find(|(id, _)| *id == 1).expect("1").1;
    assert_eq!(upper.size.width, 600.0, "1 is as wide as the area");
    for at in [
        at(upper.origin.x + 2.0, upper.origin.y + 100.0),
        at(upper.max_x() - 2.0, upper.origin.y + 100.0),
    ] {
        assert_eq!(t.plain_grabs(&world, at), [], "{at:?}: nothing beside it");
        assert!(!t.plain_targets(&world).takes(at), "{at:?}");
    }
    // 2 is below it, so the bottom edge moves that split, and so does the top edge
    // (the side on the border of the area moves the opposite one instead).
    assert_eq!(
        t.plain_grabs(&world, at(300.0, upper.max_y() - 2.0))[0].kind,
        PlainKind::Resize([None, Some(Direction::Down)])
    );
    assert_eq!(
        t.plain_grabs(&world, at(300.0, upper.origin.y + 2.0))[0].kind,
        PlainKind::Resize([None, Some(Direction::Up)])
    );
    assert!(
        t.plain_targets(&world)
            .takes(at(300.0, upper.max_y() - 2.0))
    );
}
