//! `dwindle.*` and Hyprland's dwindle layout messages, through [`Tiling`].

use super::*;
use crate::layout::{DwindleCommand, LayoutCommand};

const TOP: Rect = Rect::new(0.0, 30.0, 1000.0, 295.0);
const BOTTOM: Rect = Rect::new(0.0, 335.0, 1000.0, 295.0);
const RIGHT_TOP: Rect = Rect::new(505.0, 30.0, 495.0, 295.0);
const RIGHT_BOTTOM: Rect = Rect::new(505.0, 335.0, 495.0, 295.0);

fn msg(cmd: LayoutCommand) -> Command {
    Command::Layout(cmd)
}

fn preselect(dir: Option<Direction>) -> Command {
    msg(LayoutCommand::Dwindle(DwindleCommand::Preselect(dir)))
}

fn preserving() -> Tiling {
    let mut t = tiling();
    reconfigure(&mut t, |c| c.dwindle.preserve_split = true);
    t
}

fn order(t: &Tiling, ws: Workspace) -> Vec<u32> {
    t.trees[&ws].windows().iter().map(|w| w.0).collect()
}

fn one() -> Workspace {
    Workspace::numbered(1)
}

const W1: Option<WindowId> = Some(WindowId(1));
const W2: Option<WindowId> = Some(WindowId(2));
const W3: Option<WindowId> = Some(WindowId(3));

#[test]
fn every_layout_message_acts_on_the_split_above_the_window() {
    let mut world = world();
    let mut t = preserving();
    tiles(&mut t, &mut world, &[1, 2]);
    let toggle = msg(LayoutCommand::Dwindle(DwindleCommand::ToggleSplit));
    assert_eq!(t.command(&world, toggle, W2), Effect::Relayout);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, TOP), (2, BOTTOM)]);
    let swap = msg(LayoutCommand::Dwindle(DwindleCommand::SwapSplit));
    assert_eq!(t.command(&world, swap, W2), Effect::Relayout);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, BOTTOM), (2, TOP)]);
    let rotate = msg(LayoutCommand::Dwindle(DwindleCommand::RotateSplit(1)));
    assert_eq!(t.command(&world, rotate, W1), Effect::Relayout);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, LEFT), (2, RIGHT)]);
    let ratio = msg(LayoutCommand::Dwindle(DwindleCommand::SplitRatio {
        value: crate::layout::SplitRatioArg::new(1.5).unwrap(),
        exact: true,
    }));
    assert_eq!(t.command(&world, ratio, W1), Effect::Relayout);
    assert_eq!(t.command(&world, ratio, W1), Effect::None, "already");
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [
            (1, Rect::new(0.0, 30.0, 745.0, 600.0)),
            (2, Rect::new(755.0, 30.0, 245.0, 600.0)),
        ]
    );
    // 1 | (2 over 3); 3 to the root takes the place of 1, on its side.
    tiles(&mut t, &mut world, &[3]);
    assert_eq!(order(&t, one()), [1, 2, 3]);
    let to_root = msg(LayoutCommand::Dwindle(DwindleCommand::MoveToRoot {
        unstable: false,
    }));
    assert_eq!(t.command(&world, to_root, W3), Effect::Relayout);
    assert_eq!(order(&t, one()), [2, 1, 3]);
    assert_eq!(
        t.command(&world, to_root, W3),
        Effect::None,
        "a part of the root"
    );
    assert_eq!(
        t.command(&world, preselect(Some(Direction::Down)), W3),
        Effect::None
    );
    assert_eq!(t.preselect.get(&one()), Some(&Direction::Down));
    assert_eq!(t.command(&world, preselect(None), W3), Effect::None);
    assert_eq!(t.preselect.get(&one()), None);
    // Nothing for a floating window, nor a window out of scope.
    put(&mut world, 4, FIXED, FLOAT);
    open(&mut world, 5, 20, STANDARD);
    t.update(&world);
    for id in [4, 5] {
        assert_eq!(t.command(&world, toggle, Some(WindowId(id))), Effect::None);
    }
}

#[test]
fn a_toggled_split_turns_back_unless_splits_are_preserved() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    let toggle = msg(LayoutCommand::Dwindle(DwindleCommand::ToggleSplit));
    assert_eq!(t.command(&world, toggle, W1), Effect::None);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, LEFT), (2, RIGHT)]);
    // As the configuration reloads, the split is kept from then on.
    reconfigure(&mut t, |c| c.dwindle.preserve_split = true);
    assert_eq!(t.command(&world, toggle, W1), Effect::Relayout);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, TOP), (2, BOTTOM)]);
    reconfigure(&mut t, |c| c.dwindle.preserve_split = false);
    assert_eq!(sorted(frames(&mut t, &world)), [(1, LEFT), (2, RIGHT)]);
}

/// A toggle while a tree is still being rebuilt from a session is the user's
/// change: the shape saved does not undo it at the next update.
#[test]
fn a_split_toggled_while_a_session_is_taken_up_stays() {
    let mut world = world();
    let mut t = preserving();
    tiles(&mut t, &mut world, &[1, 2, 3]);
    let session = saved(&t, &world);
    let mut later = self::world();
    let mut again = preserving();
    again.resume(session);
    open(&mut later, 1, 10, STANDARD);
    open(&mut later, 2, 10, STANDARD);
    open(&mut later, 3, 10, STANDARD | WindowTags::MINIATURIZED);
    again.update(&later);
    assert!(!again.saved.layouts.is_empty(), "3 is not back yet");
    assert_eq!(sorted(frames(&mut again, &later)), [(1, LEFT), (2, RIGHT)]);
    let toggle = msg(LayoutCommand::Dwindle(DwindleCommand::ToggleSplit));
    assert_eq!(again.command(&later, toggle, W1), Effect::Relayout);
    assert!(again.saved.layouts.is_empty());
    again.update(&later);
    assert_eq!(sorted(frames(&mut again, &later)), [(1, TOP), (2, BOTTOM)]);
}

/// Hidden workspaces follow the shape of their boxes too, so a reload that
/// preserves splits keeps what they would show.
#[test]
fn a_hidden_workspace_keeps_the_orientations_it_would_be_laid_out_with() {
    let mut world = world();
    let mut t = tiling();
    // 1 | (2 over 3), then hidden.
    tiles(&mut t, &mut world, &[1, 2, 3]);
    t.command(&world, go(2), None);
    t.update(&world);
    close(&mut world, 1);
    t.update(&world);
    reconfigure(&mut t, |c| c.dwindle.preserve_split = true);
    t.command(&world, go(1), None);
    assert_eq!(sorted(frames(&mut t, &world)), [(2, LEFT), (3, RIGHT)]);
    assert!(t.session(&world).write().contains("tree 1 sh0.5 w2 w3\n"));
}

#[test]
fn a_preselect_waits_for_a_window_to_split_and_is_used_up_by_it() {
    for permanent in [false, true] {
        let mut world = world();
        let mut t = preserving();
        reconfigure(&mut t, |c| {
            c.dwindle.permanent_direction_override = permanent
        });
        t.update(&world);
        let down = preselect(Some(Direction::Down));
        assert_eq!(t.command(&world, down, None), Effect::None);
        assert_eq!(t.preselect.get(&one()), Some(&Direction::Down));
        tiles(&mut t, &mut world, &[1]);
        assert_eq!(t.preselect.get(&one()), Some(&Direction::Down), "no split");
        tiles(&mut t, &mut world, &[2]);
        assert_eq!(sorted(frames(&mut t, &world)), [(1, TOP), (2, BOTTOM)]);
        assert_eq!(t.preselect.contains_key(&one()), permanent);
        tiles(&mut t, &mut world, &[3]);
        let lower = if permanent {
            [
                (2, Rect::new(0.0, 335.0, 1000.0, 140.0)),
                (3, Rect::new(0.0, 485.0, 1000.0, 145.0)),
            ]
        } else {
            [
                (2, Rect::new(0.0, 335.0, 495.0, 295.0)),
                (3, Rect::new(505.0, 335.0, 495.0, 295.0)),
            ]
        };
        assert_eq!(sorted(frames(&mut t, &world))[1..], lower, "{permanent}");
    }
}

#[test]
fn a_preselect_goes_to_the_special_workspace_open() {
    let mut world = world();
    let mut t = preserving();
    tiles(&mut t, &mut world, &[1]);
    t.command(&world, toggle(), None);
    t.update(&world);
    let up = preselect(Some(Direction::Up));
    assert_eq!(t.command(&world, up, None), Effect::None);
    assert_eq!(t.preselect.get(&scratch()), Some(&Direction::Up));
    assert_eq!(t.preselect.get(&one()), None);
    // The workspace of the window given, though; an unknown id does nothing.
    t.command(&world, preselect(Some(Direction::Left)), W1);
    assert_eq!(t.preselect.get(&one()), Some(&Direction::Left));
    t.command(
        &world,
        preselect(Some(Direction::Down)),
        Some(WindowId(999)),
    );
    assert_eq!(t.preselect.get(&scratch()), Some(&Direction::Up));
    assert_eq!(t.preselect.get(&one()), Some(&Direction::Left));
    tiles(&mut t, &mut world, &[2, 3]);
    assert_eq!(t.workspace_of(WindowId(3)), Some(scratch()));
    assert_eq!(order(&t, scratch()), [3, 2]);
    assert_eq!(sorted(frames(&mut t, &world))[1..], [(2, BOTTOM), (3, TOP)]);
}

#[test]
fn moving_a_window_onto_its_sibling_swaps_them_across_their_split() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    settle(&mut t, &mut world);
    assert_eq!(
        t.command(&world, Command::Move(Direction::Left), W2),
        Effect::Relayout
    );
    assert_eq!(sorted(frames(&mut t, &world)), [(1, RIGHT), (2, LEFT)]);

    let mut world = self::world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2, 3]);
    settle(&mut t, &mut world);
    assert_eq!(
        t.command(&world, Command::Move(Direction::Up), W3),
        Effect::Relayout
    );
    assert_eq!(order(&t, one()), [1, 3, 2]);
    assert_eq!(
        sorted(frames(&mut t, &world)),
        [(1, LEFT), (2, RIGHT_BOTTOM), (3, RIGHT_TOP)]
    );
    assert!(t.preselect.is_empty(), "a move is no preselect");
}

#[test]
fn stacked_windows_moved_up_and_down_stay_stacked_when_splits_are_preserved() {
    let mut world = world();
    let mut t = preserving();
    tiles(&mut t, &mut world, &[1, 2]);
    t.command(
        &world,
        msg(LayoutCommand::Dwindle(DwindleCommand::ToggleSplit)),
        W1,
    );
    settle(&mut t, &mut world);
    t.command(&world, preselect(Some(Direction::Right)), W1);
    assert_eq!(
        t.command(&world, Command::Move(Direction::Up), W2),
        Effect::Relayout
    );
    assert_eq!(sorted(frames(&mut t, &world)), [(1, BOTTOM), (2, TOP)]);
    settle(&mut t, &mut world);
    assert_eq!(
        t.command(&world, Command::Move(Direction::Down), W2),
        Effect::Relayout
    );
    assert_eq!(sorted(frames(&mut t, &world)), [(1, TOP), (2, BOTTOM)]);
    assert_eq!(
        t.preselect.get(&one()),
        Some(&Direction::Right),
        "a move leaves a preselect alone"
    );
}

#[test]
fn a_session_saved_mid_drag_keeps_the_orientation_of_each_split() {
    let mut world = world();
    let mut t = preserving();
    tiles(&mut t, &mut world, &[1, 2]);
    t.command(
        &world,
        msg(LayoutCommand::Dwindle(DwindleCommand::ToggleSplit)),
        W1,
    );
    tiles(&mut t, &mut world, &[3]);
    // 1 over (2 | 3).
    let before = sorted(frames(&mut t, &world));
    assert_eq!(before[0], (1, TOP));
    settle(&mut t, &mut world);
    assert!(t.begin_drag(&world, Grab::Move, WindowId(1), at(500.0, 100.0)));
    t.drag_to(&world, at(300.0, 500.0));
    t.update(&world);
    assert_eq!(t.carrying(), Some(WindowId(1)));
    let text = t.session(&world).write();
    assert!(text.contains("tree 1 sv0.5 w1 sh0.5 w2 w3\n"), "{text}");
    let mut again = preserving();
    again.resume(saved(&t, &world));
    assert_eq!(sorted(frames(&mut again, &world)), before);
}

#[test]
fn a_precise_mouse_move_drops_a_tile_on_the_side_it_is_let_go() {
    for precise in [false, true] {
        let mut world = world();
        let mut t = tiling();
        reconfigure(&mut t, |c| c.dwindle.precise_mouse_move = precise);
        tiles(&mut t, &mut world, &[1, 2]);
        settle(&mut t, &mut world);
        assert!(t.begin_drag(&world, Grab::Move, WindowId(1), at(200.0, 300.0)));
        // Over the top of 2, which has the whole area without 1.
        t.drag_to(&world, at(750.0, 100.0));
        t.end_drag(&world);
        let expected = if precise {
            [(1, TOP), (2, BOTTOM)]
        } else {
            [(1, RIGHT), (2, LEFT)]
        };
        assert_eq!(sorted(frames(&mut t, &world)), expected, "{precise}");
    }
}

#[test]
fn a_session_of_version_2_takes_the_orientations_of_the_first_layout() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2, 3]);
    let before = sorted(frames(&mut t, &world));
    let text = t
        .session(&world)
        .write()
        .replace("meguriwm-session 4", "meguriwm-session 2")
        .replace(" sh", " s")
        .replace(" sv", " s");
    assert!(text.contains("tree 1 s0.5 w1 s0.5 w2 w3\n"), "{text}");
    let session = Session::parse(&text).expect("version 2 reads");
    let mut again = preserving();
    again.resume(session);
    assert_eq!(sorted(frames(&mut again, &world)), before);
    assert!(
        again
            .session(&world)
            .write()
            .contains("tree 1 sh0.5 w1 sv0.5 w2 w3\n")
    );
    // Preserved from then on.
    reconfigure(&mut again, |c| c.dwindle.split_width_multiplier = 3.0);
    assert_eq!(sorted(frames(&mut again, &world)), before);
}
