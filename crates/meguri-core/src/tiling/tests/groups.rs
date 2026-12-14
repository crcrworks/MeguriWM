use super::*;
use crate::border::BorderKind;
use crate::group::{DragIntoGroup, GroupBarRect, GroupCommand, GroupId};
use crate::session::SavedGroup;
use crate::window_rule::{BorderColor, Dynamic, GroupRule, Static};
use crate::{Color, Gradient, LayoutKind};

/// What a group's bar takes off the top of its place by default: a row of 19 and
/// the upper gap of 2.
const BAR: f64 = 21.0;
const W1: Option<WindowId> = Some(WindowId(1));
const W2: Option<WindowId> = Some(WindowId(2));

fn below_bar(r: Rect) -> Rect {
    Rect::new(
        r.origin.x,
        r.origin.y + BAR,
        r.size.width,
        r.size.height - BAR,
    )
}

fn bar_over(r: Rect) -> Rect {
    Rect::new(r.origin.x, r.origin.y, r.size.width, BAR)
}

fn group(t: &mut Tiling, world: &World, cmd: GroupCommand, subject: u32) -> Effect {
    t.command(world, Command::Group(cmd), Some(WindowId(subject)))
}

fn members(t: &Tiling, id: u32) -> Vec<u32> {
    t.group_of(WindowId(id))
        .map(|g| g.members().iter().map(|m| m.0).collect())
        .unwrap_or_default()
}

fn current(t: &Tiling, id: u32) -> Option<u32> {
    t.group_of(WindowId(id)).map(|g| g.current().0)
}

fn gid(t: &Tiling, id: u32) -> GroupId {
    t.group_of(WindowId(id)).expect("in a group").id()
}

/// Laid out again: the windows not parked.
fn visible(t: &mut Tiling, world: &World) -> Vec<(u32, Rect)> {
    let all = frames(t, world);
    sorted(
        all.into_iter()
            .filter(|(id, _)| !t.is_parked(WindowId(*id)))
            .collect(),
    )
}

fn tree(t: &Tiling, n: u8) -> Vec<u32> {
    let mut ids: Vec<u32> = t
        .workspace_layout(Workspace::numbered(n))
        .map(|l| l.windows().iter().map(|w| w.0).collect())
        .unwrap_or_default();
    ids.sort_unstable();
    ids
}

/// Opened and focused, as macOS focuses a window as it opens.
fn open_focused(t: &mut Tiling, world: &mut World, id: u32) {
    open(world, id, 10, STANDARD);
    focus(world, id);
    t.update(world);
}

/// Window 1 made a group, then 2 opened into it: 2 shows, focused.
fn grouped_pair(world: &mut World) -> Tiling {
    let mut t = started(world);
    group(&mut t, world, GroupCommand::Toggle, 1);
    open_focused(&mut t, world, 2);
    t
}

fn group_rule(text: &str) -> WindowRule {
    window_rule(vec![Static::Group(GroupRule::parse(text))])
}

#[test]
fn toggling_makes_a_group_of_one_with_a_bar_and_takes_it_apart() {
    let mut world = world();
    let mut t = started(&mut world);
    assert_eq!(
        group(&mut t, &world, GroupCommand::Toggle, 1),
        Effect::Relayout
    );
    assert_eq!(members(&t, 1), [1]);
    assert_eq!(frames(&mut t, &world), [(1, below_bar(VISIBLE))]);
    assert_eq!(
        t.group_bars(),
        [GroupBarRect {
            group_id: gid(&t, 1),
            current: WindowId(1),
            rect: bar_over(VISIBLE),
            floating: false,
        }]
    );
    assert_eq!(t.border_kind(WindowId(1)), BorderKind::Group);
    assert_eq!(
        group(&mut t, &world, GroupCommand::Toggle, 1),
        Effect::Relayout
    );
    assert!(t.groups().is_empty());
    assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
    assert!(t.group_bars().is_empty());
    assert_eq!(t.border_kind(WindowId(1)), BorderKind::Normal);
}

#[test]
fn a_window_opened_next_to_a_group_joins_it_and_shows_in_its_place() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    assert_eq!(members(&t, 1), [1, 2]);
    assert_eq!(current(&t, 1), Some(2));
    assert_eq!(visible(&mut t, &world), [(2, below_bar(VISIBLE))]);
    assert!(t.is_group_hidden(WindowId(1)) && t.is_parked(WindowId(1)));
    // Still a tile of the workspace, though not in its tree.
    assert_eq!(tree(&t, 1), [2]);
    assert!(t.is_tiled(WindowId(1)));
    assert_eq!(on(&t, 1), Some(1));
    // Without auto_group, a new window splits as any other.
    reconfigure(&mut t, |c| c.group.auto_group = false);
    open_focused(&mut t, &mut world, 3);
    assert_eq!(members(&t, 1), [1, 2]);
    assert_eq!(tree(&t, 1), [2, 3]);
}

#[test]
fn switching_goes_round_the_members_and_by_index() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    open_focused(&mut t, &mut world, 3);
    assert_eq!(members(&t, 1), [1, 2, 3], "after the one showing");
    assert_eq!(current(&t, 1), Some(3));
    assert_eq!(
        group(&mut t, &world, GroupCommand::Next, 3),
        Effect::FocusAndRelayout(WindowId(1))
    );
    assert_eq!(visible(&mut t, &world), [(1, below_bar(VISIBLE))]);
    assert_eq!(tree(&t, 1), [1]);
    assert!(t.is_group_hidden(WindowId(3)));
    assert_eq!(
        group(&mut t, &world, GroupCommand::Prev, 1),
        Effect::FocusAndRelayout(WindowId(3))
    );
    assert_eq!(
        group(&mut t, &world, GroupCommand::Active(2), 3),
        Effect::FocusAndRelayout(WindowId(2))
    );
    assert_eq!(
        group(&mut t, &world, GroupCommand::Active(2), 2),
        Effect::None
    );
    assert_eq!(
        group(&mut t, &world, GroupCommand::Active(9), 2),
        Effect::None
    );
    assert_eq!(
        group(&mut t, &world, GroupCommand::Active(0), 2),
        Effect::FocusAndRelayout(WindowId(3)),
        "0 is the last"
    );
    // A member not showing takes no command.
    assert_eq!(group(&mut t, &world, GroupCommand::Next, 1), Effect::None);
}

#[test]
fn moving_a_member_reorders_the_tabs() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    open_focused(&mut t, &mut world, 3);
    assert_eq!(
        group(
            &mut t,
            &world,
            GroupCommand::MoveWindow { forward: false },
            3
        ),
        Effect::Relayout
    );
    assert_eq!(members(&t, 1), [1, 3, 2]);
    assert_eq!(current(&t, 1), Some(3));
    group(
        &mut t,
        &world,
        GroupCommand::MoveWindow { forward: true },
        3,
    );
    group(
        &mut t,
        &world,
        GroupCommand::MoveWindow { forward: true },
        3,
    );
    assert_eq!(members(&t, 1), [3, 1, 2], "round the end");
}

#[test]
fn a_locked_group_takes_no_window_unless_the_lock_is_ignored_or_invaded() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    let lock = GroupCommand::Lock {
        all: false,
        toggle: Toggle::On,
    };
    assert_eq!(group(&mut t, &world, lock, 2), Effect::Relayout);
    assert_eq!(group(&mut t, &world, lock, 2), Effect::None);
    assert_eq!(t.border_kind(WindowId(2)), BorderKind::GroupLocked);
    open_focused(&mut t, &mut world, 3);
    assert_eq!(members(&t, 1), [1, 2]);
    assert_eq!(tree(&t, 1), [2, 3]);
    // `invade` opens into it.
    reconfigure(&mut t, |c| c.window_rules = vec![group_rule("invade")]);
    focus(&mut world, 2);
    t.update(&world);
    open_focused(&mut t, &mut world, 4);
    assert_eq!(members(&t, 1), [1, 2, 4]);
    // And with the lock ignored, any window.
    reconfigure(&mut t, |c| {
        c.window_rules.clear();
        c.group.ignore_group_lock = true;
    });
    open_focused(&mut t, &mut world, 5);
    assert_eq!(members(&t, 1), [1, 2, 4, 5]);
}

#[test]
fn every_group_locked_takes_no_window_and_needs_no_subject() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    let lock = Command::Group(GroupCommand::Lock {
        all: true,
        toggle: Toggle::Toggle,
    });
    assert_eq!(t.command(&world, lock, None), Effect::Relayout);
    assert!(t.groups().global_lock());
    assert_eq!(t.border_kind(WindowId(2)), BorderKind::GroupLocked);
    open_focused(&mut t, &mut world, 3);
    assert_eq!(members(&t, 1), [1, 2]);
    assert_eq!(t.command(&world, lock, None), Effect::Relayout);
    assert_eq!(t.border_kind(WindowId(2)), BorderKind::Group);
}

#[test]
fn a_window_denied_from_groups_joins_none() {
    let mut world = world();
    let mut t = started(&mut world);
    let deny = GroupCommand::DenyFromGroup(Toggle::On);
    assert_eq!(group(&mut t, &world, deny, 1), Effect::Relayout);
    assert!(t.is_denied_from_group(WindowId(1)));
    assert_eq!(t.border_kind(WindowId(1)), BorderKind::NoGroup);
    assert_eq!(group(&mut t, &world, GroupCommand::Toggle, 1), Effect::None);
    assert!(t.groups().is_empty());
    assert_eq!(
        group(
            &mut t,
            &world,
            GroupCommand::DenyFromGroup(Toggle::Toggle),
            1
        ),
        Effect::Relayout
    );
    assert_eq!(
        group(&mut t, &world, GroupCommand::Toggle, 1),
        Effect::Relayout
    );
    // Not one in a group, as Hyprland's.
    assert_eq!(group(&mut t, &world, deny, 1), Effect::None);
    // A rule's `deny`: it does not join the group it opens next to.
    reconfigure(&mut t, |c| c.window_rules = vec![group_rule("deny")]);
    open_focused(&mut t, &mut world, 2);
    assert_eq!(members(&t, 1), [1]);
    assert!(t.is_denied_from_group(WindowId(2)));
    assert_eq!(tree(&t, 1), [1, 2]);
}

#[test]
fn moving_into_the_group_that_way_shows_the_window_in_its_place() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    assert_eq!(
        group(&mut t, &world, GroupCommand::MoveInto(Direction::Right), 1),
        Effect::None,
        "no group there"
    );
    group(&mut t, &world, GroupCommand::Toggle, 2);
    assert_eq!(
        group(&mut t, &world, GroupCommand::MoveInto(Direction::Right), 1),
        Effect::FocusAndRelayout(WindowId(1))
    );
    assert_eq!(members(&t, 2), [2, 1]);
    assert_eq!(visible(&mut t, &world), [(1, below_bar(VISIBLE))]);
    assert_eq!(tree(&t, 1), [1]);
}

#[test]
fn moving_into_a_locked_group_or_from_a_denied_window_does_nothing() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    group(&mut t, &world, GroupCommand::Toggle, 2);
    let lock = GroupCommand::Lock {
        all: false,
        toggle: Toggle::On,
    };
    group(&mut t, &world, lock, 2);
    let into = GroupCommand::MoveInto(Direction::Right);
    assert_eq!(group(&mut t, &world, into, 1), Effect::None);
    reconfigure(&mut t, |c| c.group.ignore_group_lock = true);
    group(&mut t, &world, GroupCommand::DenyFromGroup(Toggle::On), 1);
    assert_eq!(group(&mut t, &world, into, 1), Effect::None);
    group(&mut t, &world, GroupCommand::DenyFromGroup(Toggle::Off), 1);
    assert_eq!(
        group(&mut t, &world, into, 1),
        Effect::FocusAndRelayout(WindowId(1))
    );
}

#[test]
fn moving_into_or_creating_makes_a_group_of_the_window_that_way() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    assert_eq!(
        group(
            &mut t,
            &world,
            GroupCommand::MoveIntoOrCreate(Direction::Right),
            1
        ),
        Effect::FocusAndRelayout(WindowId(1))
    );
    assert_eq!(members(&t, 2), [2, 1]);
    assert_eq!(current(&t, 2), Some(1));
}

#[test]
fn moving_out_puts_the_window_next_to_its_group() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    assert_eq!(
        group(&mut t, &world, GroupCommand::MoveOut(None), 2),
        Effect::FocusAndRelayout(WindowId(2))
    );
    assert_eq!(members(&t, 1), [1]);
    assert!(t.group_of(WindowId(2)).is_none());
    assert_eq!(visible(&mut t, &world), [(1, below_bar(LEFT)), (2, RIGHT)]);
    // Back in, then out to the left; the focus staying with the group.
    reconfigure(&mut t, |c| c.group.focus_removed_window = false);
    group(&mut t, &world, GroupCommand::MoveInto(Direction::Left), 2);
    assert_eq!(members(&t, 1), [1, 2]);
    assert_eq!(
        group(
            &mut t,
            &world,
            GroupCommand::MoveOut(Some(Direction::Left)),
            2
        ),
        Effect::FocusAndRelayout(WindowId(1))
    );
    assert_eq!(visible(&mut t, &world), [(1, below_bar(RIGHT)), (2, LEFT)]);
    // Alone in its group, the group is taken away.
    assert_eq!(
        group(&mut t, &world, GroupCommand::MoveOut(None), 1),
        Effect::Relayout
    );
    assert!(t.groups().is_empty());
}

#[test]
fn taking_a_group_apart_tiles_every_member() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    open_focused(&mut t, &mut world, 3);
    assert_eq!(
        group(&mut t, &world, GroupCommand::Toggle, 3),
        Effect::Relayout
    );
    assert!(t.groups().is_empty());
    assert_eq!(tree(&t, 1), [1, 2, 3]);
    assert_eq!(visible(&mut t, &world).len(), 3);
}

#[test]
fn moving_or_grouping_goes_into_a_group_that_way_or_out_of_its_own() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    // Neither in a group: a move.
    assert_eq!(
        group(
            &mut t,
            &world,
            GroupCommand::MoveOrGroup(Direction::Right),
            1
        ),
        Effect::Relayout
    );
    assert_eq!(visible(&mut t, &world), [(1, RIGHT), (2, LEFT)]);
    // Into the group that way.
    group(&mut t, &world, GroupCommand::Toggle, 2);
    assert_eq!(
        group(
            &mut t,
            &world,
            GroupCommand::MoveOrGroup(Direction::Left),
            1
        ),
        Effect::FocusAndRelayout(WindowId(1))
    );
    assert_eq!(members(&t, 2), [2, 1]);
    // Nothing that way: out of its group.
    assert_eq!(
        group(
            &mut t,
            &world,
            GroupCommand::MoveOrGroup(Direction::Left),
            1
        ),
        Effect::FocusAndRelayout(WindowId(1))
    );
    assert_eq!(members(&t, 2), [2]);
    assert_eq!(visible(&mut t, &world), [(1, LEFT), (2, below_bar(RIGHT))]);
}

#[test]
fn moving_or_grouping_toward_a_window_takes_it_out_of_its_group_unless_locked() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    reconfigure(&mut t, |c| c.group.auto_group = false);
    open_focused(&mut t, &mut world, 3);
    assert_eq!(visible(&mut t, &world), [(2, below_bar(LEFT)), (3, RIGHT)]);
    let lock = GroupCommand::Lock {
        all: false,
        toggle: Toggle::On,
    };
    group(&mut t, &world, lock, 2);
    let toward = GroupCommand::MoveOrGroup(Direction::Right);
    assert_eq!(group(&mut t, &world, toward, 2), Effect::Relayout, "a move");
    assert_eq!(members(&t, 1), [1, 2]);
    assert_eq!(visible(&mut t, &world), [(2, below_bar(RIGHT)), (3, LEFT)]);
    group(
        &mut t,
        &world,
        GroupCommand::Lock {
            all: false,
            toggle: Toggle::Off,
        },
        2,
    );
    assert_eq!(
        group(
            &mut t,
            &world,
            GroupCommand::MoveOrGroup(Direction::Left),
            2
        ),
        Effect::FocusAndRelayout(WindowId(2))
    );
    assert_eq!(members(&t, 1), [1]);
    assert_eq!(tree(&t, 1), [1, 2, 3]);
}

#[test]
fn group_rules_open_windows_as_groups_and_keep_them_out_of_others() {
    let mut world = world();
    let mut t = started(&mut world);
    reconfigure(&mut t, |c| c.window_rules = vec![group_rule("set")]);
    open_focused(&mut t, &mut world, 2);
    assert_eq!(members(&t, 2), [2], "a group of its own");
    // Opened next to it, it joins rather than make its own.
    open_focused(&mut t, &mut world, 3);
    assert_eq!(members(&t, 2), [2, 3]);
    // `new`: a group of its own, never into the one focused.
    reconfigure(&mut t, |c| c.window_rules = vec![group_rule("new lock")]);
    open_focused(&mut t, &mut world, 4);
    assert_eq!(members(&t, 2), [2, 3]);
    assert_eq!(members(&t, 4), [4]);
    assert_eq!(t.border_kind(WindowId(4)), BorderKind::GroupLocked);
    // `barred`: into none.
    reconfigure(&mut t, |c| c.window_rules = vec![group_rule("barred")]);
    open_focused(&mut t, &mut world, 5);
    assert!(t.group_of(WindowId(5)).is_none());
}

#[test]
fn a_group_match_follows_whether_the_window_is_in_a_group() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    let red = Gradient::solid(Color::argb(0xffff0000));
    let mut matcher = window_rule::Match::default();
    matcher.set(window_rule::Prop::Group(true));
    reconfigure(&mut t, |c| {
        c.window_rules = vec![WindowRule {
            matcher,
            statics: Vec::new(),
            dynamics: vec![Dynamic::BorderColor(BorderColor {
                active: Some(red),
                inactive: None,
            })],
        }]
    });
    assert_eq!(
        t.border(&world, WindowId(1), None),
        Some(BorderColor::default())
    );
    group(&mut t, &world, GroupCommand::Toggle, 1);
    assert_eq!(
        t.border(&world, WindowId(1), None).and_then(|b| b.active),
        Some(red)
    );
    assert_eq!(
        t.border(&world, WindowId(2), None),
        Some(BorderColor::default())
    );
}

#[test]
fn workspace_rules_count_groups_and_only_the_members_showing() {
    let mut world = world();
    let mut t = started(&mut world);
    reconfigure(&mut t, |c| c.gap_rules = vec![wide_rule("w[g1]")]);
    assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
    group(&mut t, &world, GroupCommand::Toggle, 1);
    let narrow = Rect::new(300.0, 30.0, 400.0, 600.0);
    assert_eq!(frames(&mut t, &world), [(1, below_bar(narrow))]);
    // Two tiles, one showing: one visible, as smart gaps count.
    open_focused(&mut t, &mut world, 2);
    reconfigure(&mut t, |c| c.gap_rules = vec![wide_rule("w[tv1]")]);
    assert_eq!(visible(&mut t, &world), [(2, below_bar(narrow))]);
    reconfigure(&mut t, |c| c.gap_rules = vec![wide_rule("w[t1]")]);
    assert_eq!(visible(&mut t, &world), [(2, below_bar(VISIBLE))]);
    reconfigure(&mut t, |c| c.gap_rules = vec![wide_rule("w[tg1]")]);
    assert_eq!(visible(&mut t, &world), [(2, below_bar(narrow))]);
    let facts = t.facts(Workspace::numbered(1));
    assert_eq!(
        (
            facts.tiled,
            facts.hidden_tiled,
            facts.groups,
            facts.tiled_groups
        ),
        (2, 1, 1, 1)
    );
    assert_eq!(t.workspace_groups(Workspace::numbered(1)), [gid(&t, 1)]);
}

#[test]
fn closing_the_member_showing_shows_the_next_in_its_place() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    open_focused(&mut t, &mut world, 3);
    group(&mut t, &world, GroupCommand::Active(2), 3);
    // 1, 2 (showing), 3: the one after it shows.
    close(&mut world, 2);
    assert_eq!(visible(&mut t, &world), [(3, below_bar(VISIBLE))]);
    assert_eq!(members(&t, 1), [1, 3]);
    // One not showing goes without a trace.
    close(&mut world, 1);
    assert_eq!(visible(&mut t, &world), [(3, below_bar(VISIBLE))]);
    assert_eq!(members(&t, 3), [3]);
    close(&mut world, 3);
    t.update(&world);
    assert!(t.groups().is_empty());
}

#[test]
fn a_member_gone_away_leaves_its_group_and_comes_back_on_its_own() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    open(&mut world, 2, 10, STANDARD | WindowTags::MINIATURIZED);
    t.update(&world);
    assert!(t.is_away(WindowId(2)));
    assert_eq!(members(&t, 1), [1]);
    assert_eq!(visible(&mut t, &world), [(1, below_bar(VISIBLE))]);
    open(&mut world, 2, 10, STANDARD);
    t.update(&world);
    assert!(t.group_of(WindowId(2)).is_none());
    assert_eq!(tree(&t, 1), [1, 2]);
}

#[test]
fn floating_the_member_showing_takes_it_out_and_a_group_of_one_floats_whole() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    settle(&mut t, &mut world);
    assert_eq!(
        t.command(&world, Command::Float(Toggle::Toggle), W2),
        Effect::Relayout
    );
    t.update(&world);
    assert!(t.group_of(WindowId(2)).is_none());
    assert!(!t.is_tiled(WindowId(2)));
    assert_eq!(tree(&t, 1), [1]);
    assert_eq!(members(&t, 1), [1]);
    assert!(!t.is_parked(WindowId(1)));
    // A group of one floats with its window, and tiles back.
    settle(&mut t, &mut world);
    t.command(&world, Command::Float(Toggle::Toggle), W1);
    settle(&mut t, &mut world);
    assert!(!t.is_tiled(WindowId(1)));
    assert_eq!(members(&t, 1), [1]);
    assert!(
        t.group_bars()
            .iter()
            .any(|b| b.floating && b.current == WindowId(1))
    );
    t.command(&world, Command::Float(Toggle::Toggle), W1);
    t.update(&world);
    assert!(t.is_tiled(WindowId(1)));
    assert_eq!(members(&t, 1), [1]);
}

#[test]
fn a_floating_group_shows_each_member_where_the_last_one_was() {
    let mut world = world();
    let mut t = tiling();
    let a = Rect::new(100.0, 100.0, 300.0, 200.0);
    let b = Rect::new(600.0, 100.0, 300.0, 200.0);
    put(&mut world, 1, FIXED, a);
    put(&mut world, 2, FIXED, b);
    t.update(&world);
    group(&mut t, &world, GroupCommand::Toggle, 1);
    assert_eq!(
        group(&mut t, &world, GroupCommand::MoveInto(Direction::Left), 2),
        Effect::FocusAndRelayout(WindowId(2))
    );
    assert_eq!(members(&t, 1), [1, 2]);
    assert!(!t.is_tiled(WindowId(2)));
    settle(&mut t, &mut world);
    assert_eq!(visible(&mut t, &world), [(2, a)]);
    assert!(t.is_group_hidden(WindowId(1)));
    assert_eq!(
        t.group_bars(),
        [GroupBarRect {
            group_id: gid(&t, 1),
            current: WindowId(2),
            rect: Rect::new(100.0, 100.0 - BAR, 300.0, BAR),
            floating: true,
        }]
    );
    group(&mut t, &world, GroupCommand::Next, 2);
    settle(&mut t, &mut world);
    assert_eq!(visible(&mut t, &world), [(1, a)]);
}

#[test]
fn focusing_a_member_not_showing_shows_it() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    // Cmd-Tab to the window parked.
    focus(&mut world, 1);
    t.update(&world);
    assert_eq!(current(&t, 1), Some(1));
    assert_eq!(visible(&mut t, &world), [(1, below_bar(VISIBLE))]);
    assert!(t.is_group_hidden(WindowId(2)));
    // `focuswindow`.
    assert_eq!(
        t.command(&world, Command::FocusWindow(WindowId(2)), None),
        Effect::FocusAndRelayout(WindowId(2))
    );
    assert_eq!(current(&t, 1), Some(2));
    assert_eq!(tree(&t, 1), [2]);
}

#[test]
fn a_group_on_a_tape_keeps_its_column() {
    let mut world = world();
    let mut t = tiling();
    reconfigure(&mut t, |c| c.layout = LayoutKind::Scrolling);
    open_focused(&mut t, &mut world, 1);
    open_focused(&mut t, &mut world, 2);
    assert_eq!(visible(&mut t, &world), [(1, LEFT), (2, RIGHT)]);
    group(&mut t, &world, GroupCommand::Toggle, 2);
    open_focused(&mut t, &mut world, 3);
    assert_eq!(members(&t, 2), [2, 3]);
    assert_eq!(visible(&mut t, &world), [(1, LEFT), (3, below_bar(RIGHT))]);
    let tape = t.workspace_layout(Workspace::numbered(1)).unwrap();
    assert_eq!(tape.scrolling().unwrap().len(), 2);
    assert_eq!(
        t.scroll_hints().get(&WindowId(3)).map(|h| h.logical),
        Some(below_bar(RIGHT))
    );
    assert!(t.group_bars().iter().any(|b| b.rect == bar_over(RIGHT)));
    group(&mut t, &world, GroupCommand::Next, 3);
    assert_eq!(visible(&mut t, &world), [(1, LEFT), (2, below_bar(RIGHT))]);
    assert!(t.scroll_hints().get(&WindowId(3)).is_none());
}

#[test]
fn no_bar_takes_no_room() {
    let mut world = world();
    let mut t = started(&mut world);
    reconfigure(&mut t, |c| c.group.groupbar.enabled = false);
    group(&mut t, &world, GroupCommand::Toggle, 1);
    assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
    assert!(t.group_bars().is_empty());
    reconfigure(&mut t, |c| {
        c.group.groupbar.enabled = true;
        c.group.groupbar.disable_when_only = true;
    });
    assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
    open_focused(&mut t, &mut world, 2);
    assert_eq!(visible(&mut t, &world), [(2, below_bar(VISIBLE))]);
}

/// 1 dragged by its middle and let go at `to`, over 2 (a group) filling the area.
fn drag_onto_group(t: &mut Tiling, world: &mut World, to: Point) {
    assert!(t.begin_drag(world, Grab::Move, WindowId(1), at(200.0, 300.0)));
    t.drag_to(world, at(250.0, 300.0));
    settle(t, world);
    t.drag_to(world, to);
    t.update(world);
    t.end_drag(world);
    t.update(world);
}

fn dragging_pair() -> (Tiling, World) {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    group(&mut t, &world, GroupCommand::Toggle, 2);
    settle(&mut t, &mut world);
    (t, world)
}

#[test]
fn a_tile_let_go_over_a_group_joins_it() {
    let (mut t, mut world) = dragging_pair();
    drag_onto_group(&mut t, &mut world, at(700.0, 300.0));
    assert_eq!(members(&t, 2), [2, 1]);
    assert_eq!(current(&t, 2), Some(1));
    assert_eq!(tree(&t, 1), [1]);
}

#[test]
fn only_into_groupbar_takes_a_window_let_go_over_the_bar() {
    let (mut t, mut world) = dragging_pair();
    reconfigure(&mut t, |c| {
        c.group.drag_into_group = DragIntoGroup::OnlyIntoGroupbar
    });
    drag_onto_group(&mut t, &mut world, at(700.0, 300.0));
    assert_eq!(members(&t, 2), [2]);
    assert_eq!(tree(&t, 1), [1, 2]);
    settle(&mut t, &mut world);
    drag_onto_group(&mut t, &mut world, at(700.0, 40.0));
    assert_eq!(members(&t, 2), [2, 1]);
}

#[test]
fn drag_into_group_disabled_takes_none() {
    let (mut t, mut world) = dragging_pair();
    reconfigure(&mut t, |c| {
        c.group.drag_into_group = DragIntoGroup::Disabled
    });
    drag_onto_group(&mut t, &mut world, at(700.0, 40.0));
    assert_eq!(members(&t, 2), [2]);
    assert_eq!(tree(&t, 1), [1, 2]);
}

#[test]
fn a_tile_lifted_out_of_a_group_leaves_the_next_in_its_place() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    settle(&mut t, &mut world);
    assert!(t.begin_drag(&world, Grab::Move, WindowId(2), at(500.0, 300.0)));
    t.drag_to(&world, at(520.0, 300.0));
    assert_eq!(members(&t, 1), [1]);
    assert!(t.group_of(WindowId(2)).is_none());
    t.update(&world);
    assert!(!t.is_parked(WindowId(1)));
}

#[test]
fn groups_locks_and_denials_come_back_with_the_session() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    group(
        &mut t,
        &world,
        GroupCommand::Lock {
            all: false,
            toggle: Toggle::On,
        },
        2,
    );
    reconfigure(&mut t, |c| c.group.auto_group = false);
    open_focused(&mut t, &mut world, 3);
    group(&mut t, &world, GroupCommand::DenyFromGroup(Toggle::On), 3);
    t.command(
        &world,
        Command::Group(GroupCommand::Lock {
            all: true,
            toggle: Toggle::On,
        }),
        None,
    );
    settle(&mut t, &mut world);
    let before = visible(&mut t, &world);
    let session = saved(&t, &world);
    assert_eq!(
        session.groups,
        [SavedGroup {
            current: 1,
            locked: true,
            members: vec![WindowId(1), WindowId(2)],
        }]
    );
    assert!(session.lock_groups);
    assert!(
        session
            .windows
            .iter()
            .any(|w| w.id == WindowId(3) && w.denied)
    );
    let mut again = tiling();
    again.resume(session);
    assert_eq!(visible(&mut again, &world), before);
    assert_eq!(members(&again, 1), [1, 2]);
    assert_eq!(current(&again, 1), Some(2));
    assert!(again.group_of(WindowId(1)).unwrap().is_locked());
    assert!(again.groups().global_lock());
    assert!(again.is_denied_from_group(WindowId(3)));
    assert!(again.is_group_hidden(WindowId(1)));
    assert_eq!(tree(&again, 1), [2, 3]);
}

#[test]
fn a_member_of_a_session_not_back_yet_shows_another() {
    let mut world = world();
    let t = grouped_pair(&mut world);
    let mut session = saved(&t, &world);
    // 2 (showing) closed while MeguriWM was not running.
    session.windows.retain(|w| w.id != WindowId(2));
    close(&mut world, 2);
    let mut again = tiling();
    again.resume(session);
    assert_eq!(visible(&mut again, &world), [(1, below_bar(VISIBLE))]);
    assert_eq!(members(&again, 1), [1]);
}

#[test]
fn moving_to_a_workspace_takes_the_window_out_of_its_group() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    t.command(&world, silently(2), W2);
    assert_eq!(visible(&mut t, &world), [(1, below_bar(VISIBLE))]);
    assert_eq!(members(&t, 1), [1]);
    assert!(t.group_of(WindowId(2)).is_none());
    assert_eq!(on(&t, 2), Some(2));
}

#[test]
fn group_on_movetoworkspace_puts_the_window_into_the_group_there() {
    let mut world = world();
    let mut t = started(&mut world);
    reconfigure(&mut t, |c| c.group.auto_group = false);
    open_focused(&mut t, &mut world, 2);
    t.command(&world, silently(2), W2);
    t.command(&world, go(2), None);
    t.update(&world);
    group(&mut t, &world, GroupCommand::Toggle, 2);
    t.command(&world, go(1), None);
    t.update(&world);
    reconfigure(&mut t, |c| c.group.group_on_movetoworkspace = true);
    t.command(&world, silently(2), W1);
    t.update(&world);
    assert_eq!(members(&t, 2), [2, 1]);
    assert_eq!(on(&t, 1), Some(2));
    assert_eq!(tree(&t, 2), [1]);
}

#[test]
fn focus_cycles_the_group_first_when_asked() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    open_focused(&mut t, &mut world, 3);
    reconfigure(&mut t, |c| c.group.auto_group = false);
    open_focused(&mut t, &mut world, 4);
    // 1, 2, 3 (showing) on the left, 4 on the right.
    group(&mut t, &world, GroupCommand::Active(1), 3);
    let right = Command::Focus(Direction::Right);
    assert_eq!(
        t.command(&world, right, Some(WindowId(1))),
        Effect::Focus(WindowId(4)),
        "off unless asked"
    );
    reconfigure(&mut t, |c| c.group.movefocus_cycles_groupfirst = true);
    assert_eq!(
        t.command(&world, right, Some(WindowId(1))),
        Effect::FocusAndRelayout(WindowId(2))
    );
    assert_eq!(
        t.command(&world, right, Some(WindowId(2))),
        Effect::FocusAndRelayout(WindowId(3))
    );
    t.update(&world);
    assert_eq!(
        t.command(&world, right, Some(WindowId(3))),
        Effect::Focus(WindowId(4)),
        "past the last tab"
    );
}

#[test]
fn groups_take_windows_and_show_members_by_id() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    reconfigure(&mut t, |c| c.group.auto_group = false);
    open_focused(&mut t, &mut world, 3);
    let g = gid(&t, 1);
    let by_id = |t: &mut Tiling, world: &World, cmd| t.command(world, Command::Group(cmd), None);
    assert_eq!(
        by_id(
            &mut t,
            &world,
            GroupCommand::AddToGroup {
                group: g,
                window: WindowId(3),
                index: Some(0),
            }
        ),
        Effect::FocusAndRelayout(WindowId(3))
    );
    assert_eq!(members(&t, 1), [3, 1, 2]);
    assert_eq!(tree(&t, 1), [3]);
    assert_eq!(
        by_id(
            &mut t,
            &world,
            GroupCommand::RemoveFromGroup {
                group: g,
                window: WindowId(1),
            }
        ),
        Effect::FocusAndRelayout(WindowId(1))
    );
    assert_eq!(members(&t, 3), [3, 2]);
    assert_eq!(tree(&t, 1), [1, 3]);
    assert_eq!(
        by_id(
            &mut t,
            &world,
            GroupCommand::FocusMember { group: g, index: 1 }
        ),
        Effect::FocusAndRelayout(WindowId(2))
    );
    assert_eq!(current(&t, 3), Some(2));
    assert_eq!(
        by_id(
            &mut t,
            &world,
            GroupCommand::FocusMember { group: g, index: 5 }
        ),
        Effect::None
    );
    // A locked group takes none.
    group(
        &mut t,
        &world,
        GroupCommand::Lock {
            all: false,
            toggle: Toggle::On,
        },
        2,
    );
    assert_eq!(
        by_id(
            &mut t,
            &world,
            GroupCommand::AddToGroup {
                group: g,
                window: WindowId(1),
                index: None,
            }
        ),
        Effect::None
    );
}

#[test]
fn move_out_of_group_respects_lock_and_add_merges_source_group() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    let g1 = gid(&t, 1);
    group(
        &mut t,
        &world,
        GroupCommand::Lock {
            all: false,
            toggle: Toggle::On,
        },
        2,
    );
    assert_eq!(
        group(&mut t, &world, GroupCommand::MoveOut(None), 2),
        Effect::None
    );
    assert_eq!(members(&t, 1), [1, 2]);
    group(
        &mut t,
        &world,
        GroupCommand::Lock {
            all: false,
            toggle: Toggle::Off,
        },
        2,
    );
    reconfigure(&mut t, |c| c.group.auto_group = false);
    open_focused(&mut t, &mut world, 3);
    group(&mut t, &world, GroupCommand::Toggle, 3);
    reconfigure(&mut t, |c| c.group.auto_group = true);
    open_focused(&mut t, &mut world, 4);
    assert_eq!(members(&t, 3), [3, 4]);
    let effect = t.command(
        &world,
        Command::Group(GroupCommand::AddToGroup {
            group: g1,
            window: WindowId(3),
            index: Some(1),
        }),
        None,
    );
    assert_eq!(effect, Effect::FocusAndRelayout(WindowId(4)));
    assert_eq!(members(&t, 1), [1, 3, 4, 2]);
    assert_eq!(current(&t, 1), Some(4));
}

#[test]
fn members_not_showing_come_out_where_their_group_shows_as_meguriwm_stops() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    settle(&mut t, &mut world);
    let out: Vec<(u32, Rect)> = t
        .unparked(&world)
        .iter()
        .map(|t| (t.id.0, t.frame))
        .collect();
    assert_eq!(out, [(1, below_bar(VISIBLE))]);
}
