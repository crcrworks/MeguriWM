//! Workspaces laid out as a scrolling tape, through [`Tiling`]. Columns of half the
//! display are 495 wide, 10 apart: two fill it.

use super::*;
use crate::layout::{
    ColResizeArg, DwindleCommand, FiniteF64, LayoutCommand, LayoutKind, ScrollingCommand,
};
use crate::rule::{Filter, LayoutRule};
use crate::scrolling::{FocusTrigger, ScrollFocusArg};
use crate::workspace::{HIDDEN_WITHIN, hidden};

const W1: Option<WindowId> = Some(WindowId(1));
const W2: Option<WindowId> = Some(WindowId(2));
const W3: Option<WindowId> = Some(WindowId(3));
const TOP: Rect = Rect::new(0.0, 30.0, 1000.0, 295.0);
const BOTTOM: Rect = Rect::new(0.0, 335.0, 1000.0, 295.0);

fn scrolling() -> Tiling {
    let mut t = tiling();
    reconfigure(&mut t, |c| c.layout = LayoutKind::Scrolling);
    t
}

fn scroll(cmd: ScrollingCommand) -> Command {
    Command::Layout(LayoutCommand::Scrolling(cmd))
}

fn rule(filter: &str, layout: LayoutKind) -> LayoutRule {
    LayoutRule::new(Filter::parse(filter).unwrap(), layout).unwrap()
}

/// Windows 1, 2 and 3 in columns of their own, 3 focused: 1 out of view left.
fn three(world: &mut World) -> Tiling {
    let mut t = scrolling();
    tiles(&mut t, world, &[1, 2, 3]);
    t
}

fn camera(t: &Tiling, ws: u8) -> f64 {
    t.scrolling_cameras()
        .iter()
        .find(|c| c.workspace == Workspace::numbered(ws))
        .map(|c| c.camera_x)
        .expect("a tape shown")
}

fn column(x: f64) -> Rect {
    Rect::new(x, 30.0, 495.0, 600.0)
}

#[test]
fn columns_fill_the_display_by_halves_and_one_out_of_view_is_parked() {
    let mut world = world();
    let mut t = scrolling();
    tiles(&mut t, &mut world, &[1]);
    assert_eq!(frames(&mut t, &world), [(1, VISIBLE)], "alone, it fills it");
    tiles(&mut t, &mut world, &[2]);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, LEFT), (2, RIGHT)]);
    tiles(&mut t, &mut world, &[3]);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [(1, PARKED), (2, column(0.0)), (3, column(505.0))]
    );
    assert!(t.is_viewport_offscreen(WindowId(1)));
    assert!(!t.is_workspace_hidden(WindowId(1)));
    assert!(t.is_physically_parked(WindowId(1)) && t.is_parked(WindowId(1)));
    assert!(!t.is_parked(WindowId(2)));
    let hint = t.scroll_hints()[&WindowId(1)];
    assert_eq!(hint.logical, column(-505.0));
    assert_eq!((hint.col_idx, hint.tile_idx), (0, 0));
    assert!(hint.on_active_tape);
    assert_eq!(hint.camera_x, 505.0);
    assert_eq!(t.scroll_hints().len(), 3);
    let cam = t.scrolling_cameras()[0];
    assert_eq!(cam.camera_x, 505.0);
    assert_eq!(cam.camera_range, (0.0, 505.0));
    assert_eq!((cam.active_col, cam.columns), (2, 3));
    assert_eq!(cam.active_window, W3);
    assert_eq!(
        t.workspace_layout_kind(Workspace::numbered(1)),
        LayoutKind::Scrolling
    );
    let (kind, info) = t.window_layout_info(WindowId(2), &world).unwrap();
    assert_eq!(kind, LayoutKind::Scrolling);
    let info = info.unwrap();
    assert_eq!((info.column_index, info.index_in_column), (1, 0));
    assert!((info.width - 0.5).abs() < 1e-9, "the share asked for");
}

#[test]
fn a_tile_out_of_view_still_takes_commands_and_unparks_inside_the_display() {
    let mut world = world();
    let mut t = three(&mut world);
    assert_eq!(
        t.command(&world, Command::Resize { x: 50, y: 0 }, W1),
        Effect::Relayout,
        "parked out of view, not hidden"
    );
    t.update(&world);
    assert!(!t.is_viewport_offscreen(WindowId(1)), "into view");
    let mut world = self::world();
    let t = three(&mut world);
    assert_eq!(
        t.unparked(&world)
            .iter()
            .map(|x| (x.id.0, x.frame))
            .collect::<Vec<_>>(),
        [(1, LEFT)]
    );
}

#[test]
fn focus_along_the_tape_moves_the_camera_only_for_a_column_out_of_view() {
    let mut world = world();
    let mut t = three(&mut world);
    assert_eq!(
        t.command(&world, Command::Focus(Direction::Left), W3),
        Effect::Focus(WindowId(2))
    );
    assert_eq!(
        t.command(&world, Command::Focus(Direction::Left), W2),
        Effect::FocusAndRelayout(WindowId(1))
    );
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [(1, LEFT), (2, RIGHT), (3, PARKED)]
    );
    assert_eq!(camera(&t, 1), 0.0);
    // A layout message needs no tile focused.
    assert_eq!(
        t.command(
            &world,
            scroll(ScrollingCommand::Focus(ScrollFocusArg::Last)),
            None
        ),
        Effect::FocusAndRelayout(WindowId(3))
    );
    t.update(&world);
    assert_eq!(camera(&t, 1), 505.0);
}

#[test]
fn focus_past_the_end_of_the_tape_goes_to_the_display_that_way_then_round() {
    let mut world = world();
    side_by_side(&mut world);
    let mut t = tiling();
    reconfigure(&mut t, |c| {
        c.layout_rules = vec![rule("1", LayoutKind::Scrolling)];
    });
    for id in 1..=3 {
        open(&mut world, id, 10, STANDARD);
    }
    // Before the first update, each joins the workspace of its own display.
    open_at(&mut world, 4, Rect::new(1100.0, 100.0, 300.0, 200.0));
    t.update(&world);
    assert_eq!(on(&t, 4), Some(2));
    assert!(t.is_viewport_offscreen(WindowId(1)));
    // From the other display, the window shown nearest, not the one parked in the
    // corner of the tape's display.
    assert_eq!(
        t.command(&world, Command::Focus(Direction::Left), Some(WindowId(4))),
        Effect::Focus(WindowId(3))
    );
    assert_eq!(
        t.command(&world, Command::Focus(Direction::Right), W3),
        Effect::Focus(WindowId(4))
    );
    reconfigure(&mut t, |c| c.monitors.direction_fallback = false);
    t.update(&world);
    assert_eq!(
        t.command(&world, Command::Focus(Direction::Right), W3),
        Effect::FocusAndRelayout(WindowId(1)),
        "round the tape"
    );
}

#[test]
fn focusing_a_window_of_a_hidden_tape_aligns_its_camera_before_it_slides_in() {
    let mut world = world();
    let mut t = three(&mut world);
    t.command(&world, go(2), None);
    t.update(&world);
    assert!(t.is_workspace_hidden(WindowId(1)));
    assert!(!t.is_viewport_offscreen(WindowId(1)));
    assert_eq!(
        t.command(&world, Command::Focus(Direction::Left), W1),
        Effect::None,
        "hidden: no command"
    );
    assert_eq!(
        t.command(&world, Command::FocusWindow(WindowId(1)), None),
        Effect::Switched(Some(WindowId(1)))
    );
    assert_eq!(frame_of(&mut t, &world, 1), Some(LEFT));
    assert_eq!(camera(&t, 1), 0.0);
}

#[test]
fn focus_macos_reports_brings_the_window_into_view() {
    let mut world = world();
    let mut t = three(&mut world);
    focus(&mut world, 3);
    t.update(&world);
    focus(&mut world, 1);
    assert_eq!(frame_of(&mut t, &world, 1), Some(LEFT));
    // A click held on a window partly in view waits to be let go of.
    t.command(&world, Command::Resize { x: 100, y: 0 }, W2);
    let partly = Rect::new(-100.0, 30.0, 495.0, 600.0);
    assert_eq!(frame_of(&mut t, &world, 1), Some(partly));
    focus(&mut world, 2);
    t.update(&world);
    t.set_pointer_held(true);
    focus(&mut world, 1);
    assert_eq!(frame_of(&mut t, &world, 1), Some(partly));
    t.set_pointer_held(false);
    assert!(t.focus_scrolling_window(WindowId(1), FocusTrigger::Click, &world));
    assert_eq!(frame_of(&mut t, &world, 1), Some(LEFT));
}

#[test]
fn moving_a_window_takes_its_column_along_or_expels_it() {
    let mut world = world();
    let mut t = scrolling();
    tiles(&mut t, &mut world, &[1, 2]);
    assert_eq!(
        t.command(&world, Command::Move(Direction::Left), W2),
        Effect::Relayout
    );
    assert_eq!(sorted(frames(&mut t, &world)), [(1, RIGHT), (2, LEFT)]);
    assert_eq!(
        t.command(&world, Command::Move(Direction::Left), W2),
        Effect::None,
        "at the end, no display that way"
    );
    // 1 into the column of 2, under it.
    assert_eq!(
        t.command(
            &world,
            scroll(ScrollingCommand::Consume { right: true }),
            W2
        ),
        Effect::Relayout
    );
    assert_eq!(sorted(frames(&mut t, &world)), [(1, BOTTOM), (2, TOP)]);
    assert_eq!(
        t.command(&world, Command::Move(Direction::Down), W2),
        Effect::Relayout
    );
    assert_eq!(sorted(frames(&mut t, &world)), [(1, TOP), (2, BOTTOM)]);
    assert_eq!(
        t.command(&world, Command::Move(Direction::Right), W2),
        Effect::Relayout,
        "out of a column of two"
    );
    assert_eq!(sorted(frames(&mut t, &world)), [(1, LEFT), (2, RIGHT)]);
}

#[test]
fn moving_a_window_past_the_end_of_the_tape_takes_it_to_the_display_that_way() {
    let mut world = world();
    side_by_side(&mut world);
    let mut t = scrolling();
    tiles(&mut t, &mut world, &[1, 2]);
    assert_eq!(
        t.command(&world, Command::Move(Direction::Right), W2),
        Effect::Relayout
    );
    let there = t.shown(Monitor::named("2"));
    assert!(there.is_some());
    assert_eq!(on(&t, 2), there);
    assert_eq!(frame_of(&mut t, &world, 1), Some(VISIBLE));
}

#[test]
fn swap_and_resize_act_on_columns() {
    let mut world = world();
    let mut t = three(&mut world);
    assert_eq!(
        t.command(&world, Command::Swap(Direction::Left), W3),
        Effect::Relayout
    );
    t.update(&world);
    let order: Vec<WindowId> = t
        .workspace_layout(Workspace::numbered(1))
        .unwrap()
        .windows();
    assert_eq!(order, [WindowId(1), WindowId(3), WindowId(2)]);

    let mut world = self::world();
    let mut t = scrolling();
    tiles(&mut t, &mut world, &[1, 2]);
    assert_eq!(
        t.command(&world, Command::Resize { x: 100, y: 0 }, W2),
        Effect::Relayout
    );
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [
            (1, Rect::new(-100.0, 30.0, 495.0, 600.0)),
            (2, Rect::new(405.0, 30.0, 595.0, 600.0)),
        ],
        "brought into view, the one left of it cut at the edge"
    );
    assert_eq!(
        t.command(
            &world,
            scroll(ScrollingCommand::ColResize {
                arg: ColResizeArg::ExactRatio(FiniteF64::new(0.5).unwrap()),
                all: false,
            }),
            W2
        ),
        Effect::Relayout
    );
    t.update(&world);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [
            (1, Rect::new(-100.0, 30.0, 495.0, 600.0)),
            (2, Rect::new(405.0, 30.0, 495.0, 600.0)),
        ],
        "in view: the camera stays"
    );
}

#[test]
fn a_dropped_tile_opens_a_column_at_the_sides_of_one_and_joins_it_in_the_middle() {
    let mut world = world();
    let mut t = scrolling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    assert!(t.begin_drag(&world, Grab::Move, WindowId(1), at(200.0, 300.0)));
    t.drag_to(&world, at(500.0, 500.0));
    settle(&mut t, &mut world);
    t.end_drag(&world);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, BOTTOM), (2, TOP)]);
    settle(&mut t, &mut world);
    assert!(t.begin_drag(&world, Grab::Move, WindowId(1), at(500.0, 500.0)));
    t.drag_to(&world, at(100.0, 300.0));
    settle(&mut t, &mut world);
    t.end_drag(&world);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, LEFT), (2, RIGHT)]);
}

#[test]
fn a_tile_out_of_view_is_not_picked_up() {
    let mut world = world();
    let mut t = three(&mut world);
    assert!(!t.begin_drag(&world, Grab::Move, WindowId(1), at(1000.0, 630.0)));
    assert!(t.begin_drag(&world, Grab::Resize, WindowId(3), at(990.0, 300.0)));
    t.drag_to(&world, at(940.0, 300.0));
    let order = sorted(frames(&mut t, &world));
    assert_eq!(
        order[2],
        (3, Rect::new(505.0, 30.0, 445.0, 600.0)),
        "right edge"
    );
}

#[test]
fn a_window_away_comes_back_to_its_column() {
    let mut world = world();
    let mut t = scrolling();
    tiles(&mut t, &mut world, &[1, 2]);
    t.command(
        &world,
        scroll(ScrollingCommand::Consume { right: false }),
        W2,
    );
    tiles(&mut t, &mut world, &[3]);
    open(&mut world, 1, 10, STANDARD | WindowTags::MINIATURIZED);
    t.update(&world);
    assert!(t.is_away(WindowId(1)));
    open(&mut world, 1, 10, STANDARD);
    t.update(&world);
    let tape = t.workspace_layout(Workspace::numbered(1)).unwrap();
    let cols: Vec<Vec<WindowId>> = tape
        .scrolling()
        .unwrap()
        .columns()
        .iter()
        .map(|c| c.windows().collect())
        .collect();
    assert_eq!(cols, [vec![WindowId(2), WindowId(1)], vec![WindowId(3)]]);
}

#[test]
fn a_column_moves_to_another_workspace_whole() {
    let mut world = world();
    let mut t = three(&mut world);
    t.command(
        &world,
        scroll(ScrollingCommand::Consume { right: false }),
        W3,
    );
    let to = scroll(ScrollingCommand::MoveColToWorkspace {
        to: WorkspaceRef::Number(2),
        follow: false,
    });
    assert_eq!(t.command(&world, to, W3), Effect::Relayout);
    assert_eq!(
        (on(&t, 2), on(&t, 3), on(&t, 1)),
        (Some(2), Some(2), Some(1))
    );
    t.command(&world, go(2), None);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [(1, PARKED), (2, BOTTOM), (3, TOP)]
    );
}

#[test]
fn layouts_differ_by_workspace_and_follow_a_reload_with_their_windows() {
    assert!(LayoutRule::new(Filter::parse("w[tv1]").unwrap(), LayoutKind::Scrolling).is_err());
    let mut world = world();
    let mut t = tiling();
    reconfigure(&mut t, |c| {
        c.layout_rules = vec![rule("r[1-1]", LayoutKind::Scrolling)]
    });
    tiles(&mut t, &mut world, &[1, 2, 3]);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [(1, PARKED), (2, column(0.0)), (3, column(505.0))]
    );
    t.command(&world, go(2), None);
    tiles(&mut t, &mut world, &[4, 5]);
    assert_eq!(
        t.workspace_layout_kind(Workspace::numbered(2)),
        LayoutKind::Dwindle
    );
    let dwindle = sorted(frames(&mut t, &world));
    assert_eq!(&dwindle[3..], [(4, LEFT), (5, RIGHT)]);
    // A dwindle message on a tape, a scrolling one on a tree: nothing.
    let toggle = Command::Layout(LayoutCommand::Dwindle(DwindleCommand::ToggleSplit));
    let center = scroll(ScrollingCommand::Center);
    assert_eq!(t.command(&world, center, Some(WindowId(5))), Effect::None);
    t.command(&world, go(1), None);
    t.update(&world);
    assert_eq!(t.command(&world, toggle, W3), Effect::None);

    reconfigure(&mut t, |c| c.layout_rules.clear());
    t.update(&world);
    assert_eq!(
        t.workspace_layout_kind(Workspace::numbered(1)),
        LayoutKind::Dwindle
    );
    assert_eq!(
        t.workspace_layout(Workspace::numbered(1))
            .unwrap()
            .windows(),
        [WindowId(1), WindowId(2), WindowId(3)]
    );
    reconfigure(&mut t, |c| c.layout = LayoutKind::Scrolling);
    t.update(&world);
    let tape = t.workspace_layout(Workspace::numbered(1)).unwrap();
    assert_eq!(tape.kind(), LayoutKind::Scrolling);
    assert_eq!(tape.scrolling().unwrap().len(), 3);
    assert_eq!(
        t.workspace_layout_kind(Workspace::numbered(2)),
        LayoutKind::Scrolling
    );
}

#[test]
fn the_tape_of_a_special_workspace_open_takes_the_offset_and_the_messages() {
    let mut world = world();
    let mut t = three(&mut world);
    assert_eq!(t.get_scrolling_offset(&world), Some(505.0));
    t.command(&world, toggle(), None);
    tiles(&mut t, &mut world, &[4]);
    assert_eq!(t.workspace_of(WindowId(4)), Some(scratch()));
    assert_eq!(t.get_scrolling_offset(&world), Some(0.0));
    assert!(t.set_scrolling_offset(-30.0, &world));
    assert_eq!(
        t.get_scrolling_offset(&world),
        Some(0.0),
        "a column alone stays in view"
    );
    tiles(&mut t, &mut world, &[5]);
    assert!(t.set_scrolling_offset(-30.0, &world));
    assert!(!t.set_scrolling_offset(f64::NAN, &world));
    assert_eq!(t.get_scrolling_offset(&world), Some(-30.0));
    t.update(&world);
    assert_eq!(camera(&t, 1), 505.0, "the tape under it stays");
    assert_eq!(
        t.command(&world, scroll(ScrollingCommand::FitIntoView), None),
        Effect::Relayout
    );
    assert_eq!(t.get_scrolling_offset(&world), Some(0.0));
    let set = Command::SetScrollingOffset(FiniteF64::new(12.0).unwrap());
    assert_eq!(t.command(&world, set, None), Effect::Relayout);
    assert_eq!(t.get_scrolling_offset(&world), Some(12.0));

    let mut world = self::world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1]);
    assert_eq!(t.get_scrolling_offset(&world), None, "a tree");
    assert!(!t.set_scrolling_offset(0.0, &world));
}

#[test]
fn an_app_that_will_not_go_narrower_widens_its_column() {
    let mut world = world();
    let mut t = scrolling();
    tiles(&mut t, &mut world, &[1, 2]);
    assert!(t.report_min_width(WindowId(2), 700.0, &world));
    assert!(!t.report_min_width(WindowId(2), 700.0, &world), "already");
    assert_eq!(
        frame_of(&mut t, &world, 2),
        Some(Rect::new(300.0, 30.0, 700.0, 600.0))
    );
}

#[test]
fn a_swipe_comes_to_rest_on_a_column() {
    let mut world = world();
    let mut t = three(&mut world);
    let (ws, work, cx, range) = t.scrolling_workspace_at(at(500.0, 300.0), &world).unwrap();
    assert_eq!(ws, Workspace::numbered(1));
    assert_eq!(work, VISIBLE);
    assert_eq!((cx, range), (505.0, (0.0, 505.0)));
    assert_eq!(
        t.scrolling_display_bounds(&world),
        [world.displays()[0].bounds]
    );
    assert!(t.scrolling_set_live_camera(ws, 40.0, &world));
    let (to, window, warp) = t.scrolling_finish_swipe(ws, 40.0, 0.0, &world).unwrap();
    assert_eq!(to, 0.0);
    assert_eq!(window, W1);
    assert!(warp, "no pointer known");
    assert_eq!(frame_of(&mut t, &world, 1), Some(LEFT));

    let mut world = self::world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1]);
    assert!(t.scrolling_workspace_at(at(500.0, 300.0), &world).is_none());
    assert!(t.scrolling_display_bounds(&world).is_empty());
}

#[test]
fn a_tape_reads_back_from_the_session_as_it_was() {
    let mut world = world();
    let mut t = three(&mut world);
    t.command(
        &world,
        scroll(ScrollingCommand::Consume { right: false }),
        W3,
    );
    let before = sorted(frames(&mut t, &world));
    let session = saved(&t, &world);
    assert!(
        t.session(&world).write().contains("tape 1 "),
        "{}",
        t.session(&world).write()
    );
    let mut again = scrolling();
    again.resume(session);
    let mut later = self::world();
    for id in [3, 1, 2] {
        open(&mut later, id, 10, STANDARD);
        again.update(&later);
    }
    assert_eq!(sorted(frames(&mut again, &later)), before);

    // A window gone: its column closes up around it.
    let mut again = scrolling();
    again.resume(saved(&t, &world));
    let mut later = self::world();
    open(&mut later, 1, 10, STANDARD);
    open(&mut later, 3, 10, STANDARD);
    again.update(&later);
    let tape = again.workspace_layout(Workspace::numbered(1)).unwrap();
    assert_eq!(tape.windows(), [WindowId(1), WindowId(3)]);
}

#[test]
fn a_tile_carried_is_saved_on_its_tape_where_it_was() {
    let mut world = world();
    let mut t = scrolling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    let before = t.session(&world).layouts;
    assert!(t.begin_drag(&world, Grab::Move, WindowId(1), at(200.0, 300.0)));
    t.drag_to(&world, at(600.0, 300.0));
    t.update(&world);
    assert_eq!(t.session(&world).layouts, before);
}

fn tape_of(t: &Tiling, n: u8) -> &crate::scrolling::Scrolling {
    t.workspace_layout(Workspace::numbered(n))
        .and_then(WorkspaceLayout::scrolling)
        .expect("a tape")
}

/// Every window of a workspace is a tile of its layout, and has a target.
fn none_lost(t: &Tiling, world: &World) {
    for w in world.windows() {
        let ws = t.workspace_of(w.id).expect("in a workspace");
        if t.is_tiled(w.id) {
            assert!(
                t.workspace_layout(ws).is_some_and(|l| l.contains(w.id)),
                "{:?} in no layout",
                w.id
            );
        }
        assert!(t.targets().iter().any(|x| x.id == w.id), "{:?}", w.id);
    }
}

#[test]
fn a_reload_then_a_move_or_an_arrival_before_the_next_update_loses_no_window() {
    // Moved to a workspace whose tree is to be a tape now.
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    t.command(&world, go(2), None);
    tiles(&mut t, &mut world, &[3]);
    t.command(&world, go(1), None);
    t.update(&world);
    reconfigure(&mut t, |c| c.layout = LayoutKind::Scrolling);
    t.command(&world, silently(2), W1);
    assert_eq!(on(&t, 1), Some(2));
    assert!(tape_of(&t, 2).contains(WindowId(1)));
    t.update(&world);
    none_lost(&t, &world);

    // A column moved to one.
    let mut world = self::world();
    let mut t = tiling();
    reconfigure(&mut t, |c| {
        c.layout_rules = vec![rule("1", LayoutKind::Scrolling)];
    });
    tiles(&mut t, &mut world, &[1, 2]);
    t.command(&world, go(2), None);
    tiles(&mut t, &mut world, &[3]);
    t.command(&world, go(1), None);
    t.update(&world);
    reconfigure(&mut t, |c| c.layout = LayoutKind::Scrolling);
    let to = scroll(ScrollingCommand::MoveColToWorkspace {
        to: WorkspaceRef::Number(2),
        follow: false,
    });
    assert_eq!(t.command(&world, to, W2), Effect::Relayout);
    assert_eq!(on(&t, 2), Some(2));
    assert!(tape_of(&t, 2).contains(WindowId(2)) && tape_of(&t, 2).contains(WindowId(3)));
    t.update(&world);
    none_lost(&t, &world);

    // A window arriving at the first update after it.
    let mut world = self::world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    reconfigure(&mut t, |c| c.layout = LayoutKind::Scrolling);
    open(&mut world, 4, 10, STANDARD);
    t.update(&world);
    assert!(tape_of(&t, 1).contains(WindowId(4)));
    none_lost(&t, &world);
}

#[test]
fn a_tape_taken_up_without_a_window_keeps_what_changed_since() {
    let mut world = world();
    let t = three(&mut world);
    let session = saved(&t, &world);

    let mut again = scrolling();
    again.resume(session.clone());
    let mut later = self::world();
    open(&mut later, 1, 10, STANDARD);
    open(&mut later, 3, 10, STANDARD);
    again.update(&later);
    // Window 2 is still to come: macOS focuses 1, its app keeps 3 wide.
    focus(&mut later, 1);
    again.update(&later);
    assert!(again.report_min_width(WindowId(3), 700.0, &later));
    for _ in 0..3 {
        again.update(&later);
    }
    let tape = tape_of(&again, 1);
    assert_eq!(tape.active_window(), W1);
    assert_eq!(tape.columns()[1].tiles[0].observed_min_width, Some(700.0));
    // It comes: into its place, the rest as it was.
    open(&mut later, 2, 10, STANDARD);
    again.update(&later);
    let tape = tape_of(&again, 1);
    assert_eq!(
        tape.windows().collect::<Vec<_>>(),
        [WindowId(1), WindowId(2), WindowId(3)]
    );
    assert_eq!(tape.active_window(), W1);
    assert_eq!(tape.columns()[2].tiles[0].observed_min_width, Some(700.0));

    // Inhibited and moved by hand meanwhile.
    let mut again = scrolling();
    again.resume(session);
    let mut later = self::world();
    open(&mut later, 1, 10, STANDARD);
    open(&mut later, 3, 10, STANDARD);
    again.update(&later);
    again.command(
        &later,
        scroll(ScrollingCommand::InhibitScroll(Toggle::On)),
        None,
    );
    assert!(again.set_scrolling_offset(100.0, &later));
    for _ in 0..3 {
        again.update(&later);
    }
    let tape = tape_of(&again, 1);
    assert!(tape.inhibit_scroll());
    assert_eq!(again.get_scrolling_offset(&later), Some(100.0));
    open(&mut later, 2, 10, STANDARD);
    again.update(&later);
    assert!(tape_of(&again, 1).inhibit_scroll());
    assert_eq!(again.get_scrolling_offset(&later), Some(100.0));
}

#[test]
fn focus_back_on_a_tape_brings_its_active_column_into_view_and_the_pointer_onto_it() {
    let mut world = world();
    side_by_side(&mut world);
    let mut t = scrolling();
    tiles(&mut t, &mut world, &[1, 2, 3]);
    assert!(t.set_scrolling_offset(0.0, &world));
    t.update(&world);
    assert!(t.is_viewport_offscreen(WindowId(3)));
    let right = Command::FocusMonitor(MonitorRef::Direction(Direction::Right));
    let left = Command::FocusMonitor(MonitorRef::Direction(Direction::Left));
    t.command(&world, right, None);
    t.update(&world);
    t.take_warp(&world);
    assert_eq!(
        t.command(&world, left, None),
        Effect::FocusAndRelayout(WindowId(3))
    );
    t.update(&world);
    assert!(!t.is_viewport_offscreen(WindowId(3)));
    let warp = t.take_warp(&world).expect("a warp");
    assert!(world.displays()[0].bounds.contains(warp), "{warp:?}");
    assert_eq!(Some(warp), frame_of(&mut t, &world, 3).map(|r| r.center()));

    // Inhibited, focus goes to a column out of view: the pointer to the display's
    // middle, not to the corner it is parked in.
    let mut world = self::world();
    let mut t = three(&mut world);
    t.command(
        &world,
        scroll(ScrollingCommand::InhibitScroll(Toggle::On)),
        None,
    );
    t.command(&world, Command::Focus(Direction::Left), W3);
    assert_eq!(
        t.command(&world, Command::Focus(Direction::Left), W2),
        Effect::Focus(WindowId(1))
    );
    t.update(&world);
    assert!(t.is_viewport_offscreen(WindowId(1)));
    assert_eq!(t.take_warp(&world), Some(VISIBLE.center()));
}

#[test]
fn a_tile_out_of_view_floats_inside_the_display() {
    let mut world = world();
    let mut t = three(&mut world);
    settle(&mut t, &mut world);
    assert_eq!(world.window(WindowId(1)).unwrap().frame, PARKED);
    t.command(&world, Command::Float(Toggle::Toggle), W1);
    let frame = frame_of(&mut t, &world, 1).unwrap();
    assert!(VISIBLE.contains(frame.center()), "{frame:?}");
    // Over where its column was, at the left, not in the corner it was parked in.
    assert!(LEFT.contains(frame.center()), "{frame:?}");
    assert!(!t.is_tiled(WindowId(1)));

    // Its app makes it one that cannot tile.
    let mut world = self::world();
    let mut t = three(&mut world);
    settle(&mut t, &mut world);
    put(&mut world, 1, FIXED, PARKED);
    let frame = frame_of(&mut t, &world, 1).unwrap();
    assert!(VISIBLE.contains(frame.center()), "{frame:?}");
}

#[test]
fn a_scrolling_width_rule_holds_for_a_window_moved_onto_a_tape() {
    let mut world = world();
    let mut t = tiling();
    let width = crate::scrolling::ColumnWidth::Proportion(0.3);
    reconfigure(&mut t, |c| {
        c.layout_rules = vec![rule("1", LayoutKind::Scrolling)];
        c.window_rules = vec![window_rule(vec![window_rule::Static::ScrollingWidth(
            Some(width),
        )])];
    });
    tiles(&mut t, &mut world, &[1]);
    t.command(&world, go(2), None);
    tiles(&mut t, &mut world, &[2]);
    assert_eq!(on(&t, 2), Some(2));
    t.command(&world, silently(1), W2);
    t.update(&world);
    let tape = tape_of(&t, 1);
    let (c, _) = tape.column_of(WindowId(2)).unwrap();
    assert_eq!(tape.columns()[c].width, width);
}

/// Windows 1, 2 and 3, 2 widened to 0.667 and centred: a sliver of 1 and of 3
/// past either edge.
fn centred_wide(world: &mut World) -> Tiling {
    let mut t = three(world);
    focus(world, 2);
    t.update(world);
    assert_eq!(
        t.command(
            world,
            scroll(ScrollingCommand::ColResize {
                arg: ColResizeArg::ExactRatio(FiniteF64::new(0.667).unwrap()),
                all: false,
            }),
            W2
        ),
        Effect::Relayout
    );
    t.update(world);
    // Focused again, it is centred at its new width.
    focus(world, 1);
    t.update(world);
    focus(world, 2);
    t.update(world);
    t
}

/// Each window's target is where macOS keeps it: shown, its centre and most of it
/// on its display, past no edge another display adjoins; else hidden.
fn stationary(t: &Tiling, world: &World, d: &Display) {
    for x in t.targets() {
        let f = x.frame;
        if hidden(f, world.displays()) {
            continue;
        }
        let on = d.bounds.intersection(&f);
        assert!(d.bounds.contains(f.center()), "{}: {f}", x.id.0);
        assert!(on.area() * 2.0 > f.area(), "{}: {f}", x.id.0);
        for o in world.displays().iter().filter(|o| o.id != d.id) {
            assert!(o.bounds.intersection(&f).area() <= 0.0, "{}: {f}", x.id.0);
        }
    }
}

#[test]
fn slivers_beside_a_centred_column_are_parked_and_shown_cut_at_rest() {
    let mut world = world();
    let mut t = centred_wide(&mut world);
    let bounds = world.displays()[0].bounds;
    let hint = t.scroll_hints()[&WindowId(2)];
    assert!(
        (hint.logical.center().x - bounds.center().x).abs() < 1.0,
        "centred"
    );
    for _ in 0..2 {
        for id in [1, 3] {
            let hint = t.scroll_hints()[&WindowId(id)];
            let on = bounds.intersection(&hint.logical);
            assert!(on.size.width > HIDDEN_WITHIN, "{id}: {:?}", hint);
            assert!(on.area() * 2.0 <= hint.logical.area(), "{id}: {:?}", hint);
            assert_eq!(hint.viewport_clip, Some(bounds), "{id}");
            assert!(hint.peek_transform, "{id}");
            assert!(t.is_viewport_offscreen(WindowId(id)), "{id}");
            assert!(t.is_physically_parked(WindowId(id)), "{id}");
            let frame = t.targets().iter().find(|x| x.id.0 == id).unwrap().frame;
            assert!(hidden(frame, world.displays()), "{id}: {frame}");
            assert_eq!(frame.size, hint.logical.size, "{id}: one to one");
        }
        let hint = t.scroll_hints()[&WindowId(2)];
        assert!(hint.viewport_clip.is_none() && !hint.peek_transform);
        stationary(&t, &world, &world.displays()[0]);
        // Where the platform put them, they stay.
        settle(&mut t, &mut world);
        t.update(&world);
    }
    // On quitting, put back within the display.
    let back: Vec<u32> = t.unparked(&world).iter().map(|x| x.id.0).collect();
    assert!(back.contains(&1) && back.contains(&3), "{back:?}");

    // Without the Dock's transform, parked and not shown.
    for change in [
        (|c: &mut TilingConfig| c.can_transform = false) as fn(&mut TilingConfig),
        |c: &mut TilingConfig| c.can_clip = false,
    ] {
        let mut world = self::world();
        let mut t = centred_wide(&mut world);
        reconfigure(&mut t, change);
        t.update(&world);
        for id in [1, 3] {
            let hint = t.scroll_hints()[&WindowId(id)];
            assert!(!hint.peek_transform && hint.viewport_clip.is_none(), "{id}");
            assert!(t.is_physically_parked(WindowId(id)), "{id}");
        }
        stationary(&t, &world, &world.displays()[0]);
    }
}

#[test]
fn a_sliver_past_an_edge_another_display_adjoins_is_parked_and_shown_cut() {
    let left = display(1, "LEFT", "Left", Rect::new(0.0, 0.0, 1000.0, 630.0), 7);
    let right = display(
        2,
        "RIGHT",
        "Right",
        Rect::new(1000.0, 0.0, 1000.0, 630.0),
        8,
    );
    for can in [true, false] {
        let mut world = world_on(vec![left.clone(), right.clone()]);
        let mut t = scrolling();
        reconfigure(&mut t, |c| c.can_transform = can);
        tiles(&mut t, &mut world, &[1, 2]);
        focus(&mut world, 2);
        t.update(&world);
        // 2 widened, brought into view: 1 cut at the left edge, free; ...
        t.command(&world, Command::Resize { x: 100, y: 0 }, W2);
        t.update(&world);
        let hint = t.scroll_hints()[&WindowId(1)];
        assert_eq!(hint.logical, Rect::new(-100.0, 30.0, 495.0, 600.0));
        assert!(!hint.peek_transform, "put there: no display that way");
        // ... focused, 1 brought into view: 2 past the right edge, onto the other.
        focus(&mut world, 1);
        t.update(&world);
        let hint = t.scroll_hints()[&WindowId(2)];
        let on = left.bounds.intersection(&hint.logical);
        assert!(on.size.width > HIDDEN_WITHIN, "{:?}", hint);
        assert!(hint.logical.max_x() > left.bounds.max_x(), "{:?}", hint);
        assert_eq!(hint.peek_transform, can, "{:?}", hint);
        assert_eq!(hint.viewport_clip, can.then_some(left.bounds));
        assert!(t.is_physically_parked(WindowId(2)));
        let frame = t.targets().iter().find(|x| x.id.0 == 2).unwrap().frame;
        if can {
            assert_eq!(frame.size, hint.logical.size);
        }
        stationary(&t, &world, &left);
    }
}

#[test]
fn a_column_out_of_view_is_not_shown_cut() {
    let mut world = world();
    let mut t = scrolling();
    tiles(&mut t, &mut world, &[1, 2, 3, 4]);
    let hint = t.scroll_hints()[&WindowId(1)];
    assert!(
        world.displays()[0]
            .bounds
            .intersection(&hint.logical)
            .size
            .width
            <= HIDDEN_WITHIN
    );
    assert!(!hint.peek_transform && hint.viewport_clip.is_none());
    assert!(t.is_physically_parked(WindowId(1)));
}

#[test]
fn a_sliver_parked_in_a_left_corner_at_another_size_keeps_its_point_on_the_display() {
    let mut world = world();
    let mut t = centred_wide(&mut world);
    settle(&mut t, &mut world);
    let bounds = world.displays()[0].bounds;
    let hint = t.scroll_hints()[&WindowId(1)];
    assert!(hint.peek_transform, "{hint:?}");
    // Parked in the left corner wider than its place (as it was before a resize):
    // kept there at its new size, its right edge would be off the display.
    let wide = 800.0;
    let corner = Rect::new(
        bounds.origin.x - wide + workspace::REVEAL,
        bounds.max_y() - workspace::REVEAL,
        wide,
        hint.logical.size.height,
    );
    put(&mut world, 1, STANDARD, corner);
    t.update(&world);
    let frame = t.targets().iter().find(|x| x.id.0 == 1).unwrap().frame;
    assert_eq!(frame.size, hint.logical.size, "one to one");
    assert!(hidden(frame, world.displays()), "{frame}");
    let on = bounds.intersection(&frame);
    assert!(on.size.width > 0.0 && on.size.height > 0.0, "{frame}");
}

/// Which sides of a tape tile a plain edge drag moves: the column's width from its
/// left or right, and its share of the column from its top or bottom only against
/// the tile above or below it. A tape has no opposite side to stand in (as a dwindle
/// tile does), so a side with no tile there moves nothing, and is the app's.
fn plain_resize_at(t: &Tiling, world: &World, at: Point) -> Option<[Option<Direction>; 2]> {
    match t.plain_grabs(world, at).first().map(|g| g.kind) {
        Some(PlainKind::Resize(sides)) => Some(sides),
        _ => None,
    }
}

#[test]
fn a_plain_press_on_a_tape_tile_takes_only_the_sides_that_move() {
    // The only tile of the only column: left and right resize the column; nothing
    // is above or below it.
    let mut world = world();
    let mut t = scrolling();
    tiles(&mut t, &mut world, &[1]);
    settle(&mut t, &mut world);
    let lone = frames(&mut t, &world)[0].1;
    for at in [
        at(lone.origin.x - 2.0, 300.0),
        at(lone.max_x() + 2.0, 300.0),
    ] {
        assert!(plain_resize_at(&t, &world, at).is_some(), "{at:?}");
        assert!(t.plain_targets(&world).takes(at), "{at:?}");
    }
    // A press 2 points inside the bottom edge is past the title bar: nothing there.
    assert_eq!(t.plain_grabs(&world, at(300.0, lone.max_y() - 2.0)), []);
    assert!(!t.plain_targets(&world).takes(at(300.0, lone.max_y() - 2.0)));
    // The top edge is inside the title bar, which moves the tile; it is no resize.
    assert!(plain_resize_at(&t, &world, at(300.0, lone.origin.y + 2.0)).is_none());

    // Two tiles in one column: 2 on top of 1. The top one moves its bottom edge,
    // the bottom one its top, and neither moves the side facing the area's border.
    let mut paired = super::world();
    let mut t = scrolling();
    tiles(&mut t, &mut paired, &[1, 2]);
    settle(&mut t, &mut paired);
    // 1 focused, so 2's column is the one to its right, and comes under it.
    focus(&mut paired, 1);
    t.update(&paired);
    assert_eq!(
        t.command(
            &paired,
            scroll(ScrollingCommand::Consume { right: true }),
            W1
        ),
        Effect::Relayout
    );
    settle(&mut t, &mut paired);
    let both = frames(&mut t, &paired);
    assert_eq!(both.len(), 2, "{both:?}");
    let mut by_y: Vec<(WindowId, Rect)> = both
        .iter()
        .map(|&(id, frame)| (WindowId(id), frame))
        .collect();
    by_y.sort_by(|a, b| a.1.origin.y.total_cmp(&b.1.origin.y));
    let (top_id, top) = by_y[0];
    let (bottom_id, bottom) = by_y[1];
    assert_eq!(top.size.width, bottom.size.width, "one column");
    assert!(top.max_y() < bottom.origin.y, "stacked");
    assert!(plain_resize_at(&t, &paired, at(300.0, top.max_y() - 2.0)).is_some());
    assert!(plain_resize_at(&t, &paired, at(300.0, bottom.origin.y + 2.0)).is_some());
    // The top tile has nothing above it, the bottom one nothing below: those edges
    // would move nothing, so they stay the app's.
    assert!(plain_resize_at(&t, &paired, at(300.0, top.origin.y + 2.0)).is_none());
    assert_eq!(t.plain_grabs(&paired, at(300.0, bottom.max_y() - 2.0)), []);
    assert!(
        !t.plain_targets(&paired)
            .takes(at(300.0, bottom.max_y() - 2.0))
    );
    // Left and right of either still resize the column.
    for at in [
        at(top.origin.x - 2.0, 300.0),
        at(bottom.max_x() + 2.0, 300.0),
    ] {
        assert!(plain_resize_at(&t, &paired, at).is_some(), "{at:?}");
    }
    // And the split between them really moves.
    let at_bottom = at(300.0, top.max_y() - 2.0);
    let grab = t.plain_grabs(&paired, at_bottom)[0];
    assert_eq!(grab.id, top_id);
    assert!(t.begin_plain_drag(&paired, grab.id, grab.kind, at_bottom));
    assert_eq!(
        t.drag_to(&paired, at(300.0, top.max_y() - 40.0)),
        Effect::Relayout
    );
    let after = frames(&mut t, &paired);
    let top_after = after.iter().find(|(id, _)| *id == top_id.0).expect("top");
    assert!(
        top_after.1.size.height < top.size.height,
        "{bottom_id:?} below; {top:?} -> {:?}",
        top_after.1
    );
    let _ = bottom_id;
    t.end_drag(&paired);
}
