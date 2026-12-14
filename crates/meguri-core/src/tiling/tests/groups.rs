use super::*;
use crate::border::BorderKind;
use crate::group::{DragIntoGroup, GroupBarRect, GroupCommand, GroupId};
use crate::session::SavedGroup;
use crate::window_rule::{BorderColor, Dynamic, GroupRule, Static};
use crate::{Color, Gradient, LayoutKind};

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

fn open_focused(t: &mut Tiling, world: &mut World, id: u32) {
    open(world, id, 10, STANDARD);
    focus(world, id);
    t.update(world);
}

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
    assert_eq!(tree(&t, 1), [2]);
    assert!(t.is_tiled(WindowId(1)));
    assert_eq!(on(&t, 1), Some(1));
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
    assert_eq!(members(&t, 1), [3, 2, 1], "swapped round the end");
    assert_eq!(current(&t, 1), Some(3));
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
    reconfigure(&mut t, |c| c.window_rules = vec![group_rule("invade")]);
    focus(&mut world, 2);
    t.update(&world);
    open_focused(&mut t, &mut world, 4);
    assert_eq!(members(&t, 1), [1, 2, 4]);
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
fn a_window_a_rule_denies_joins_none() {
    let mut world = world();
    let mut t = started(&mut world);
    group(&mut t, &world, GroupCommand::Toggle, 1);
    reconfigure(&mut t, |c| c.window_rules = vec![group_rule("deny")]);
    open_focused(&mut t, &mut world, 2);
    assert_eq!(members(&t, 1), [1]);
    assert!(t.is_denied_from_group(WindowId(2)));
    assert_eq!(t.border_kind(WindowId(2)), BorderKind::NoGroup);
    assert_eq!(tree(&t, 1), [1, 2]);
    assert_eq!(group(&mut t, &world, GroupCommand::Toggle, 2), Effect::None);
}

#[test]
fn denying_from_group_denies_the_group_of_the_window_and_only_one() {
    let mut world = world();
    let mut t = started(&mut world);
    let deny = GroupCommand::DenyFromGroup(Toggle::On);
    assert_eq!(group(&mut t, &world, deny, 1), Effect::None, "in no group");
    assert!(!t.is_denied_from_group(WindowId(1)));
    group(&mut t, &world, GroupCommand::Toggle, 1);
    assert_eq!(group(&mut t, &world, deny, 1), Effect::Relayout);
    assert_eq!(group(&mut t, &world, deny, 1), Effect::None);
    assert!(t.group_of(WindowId(1)).unwrap().is_denied());
    assert_eq!(t.border_kind(WindowId(1)), BorderKind::Group);
    open_focused(&mut t, &mut world, 2);
    assert_eq!(members(&t, 1), [1], "a group denied takes no window");
    assert_eq!(tree(&t, 1), [1, 2]);
    reconfigure(&mut t, |c| {
        c.window_rules = vec![group_rule("invade")];
        c.group.ignore_group_lock = true;
    });
    focus(&mut world, 1);
    t.update(&world);
    open_focused(&mut t, &mut world, 3);
    assert_eq!(members(&t, 1), [1], "neither invaded nor the lock ignored");
    assert_eq!(
        group(
            &mut t,
            &world,
            GroupCommand::DenyFromGroup(Toggle::Toggle),
            1
        ),
        Effect::Relayout
    );
    assert!(!t.group_of(WindowId(1)).unwrap().is_denied());
    assert!(!t.is_denied_from_group(WindowId(1)));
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
    group(&mut t, &world, GroupCommand::DenyFromGroup(Toggle::On), 2);
    assert_eq!(group(&mut t, &world, into, 1), Effect::None);
    group(&mut t, &world, GroupCommand::DenyFromGroup(Toggle::Off), 2);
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
    open_focused(&mut t, &mut world, 3);
    assert_eq!(members(&t, 2), [2, 3]);
    reconfigure(&mut t, |c| c.window_rules = vec![group_rule("new lock")]);
    open_focused(&mut t, &mut world, 4);
    assert_eq!(members(&t, 2), [2, 3]);
    assert_eq!(members(&t, 4), [4]);
    assert_eq!(t.border_kind(WindowId(4)), BorderKind::GroupLocked);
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
    open_focused(&mut t, &mut world, 2);
    reconfigure(&mut t, |c| c.gap_rules = vec![wide_rule("w[tv1]")]);
    assert_eq!(visible(&mut t, &world), [(2, below_bar(narrow))]);
    reconfigure(&mut t, |c| c.gap_rules = vec![wide_rule("w[t1]")]);
    assert_eq!(
        visible(&mut t, &world),
        [(2, below_bar(narrow))],
        "a group counts once"
    );
    reconfigure(&mut t, |c| c.gap_rules = vec![wide_rule("w[1]")]);
    assert_eq!(visible(&mut t, &world), [(2, below_bar(narrow))]);
    reconfigure(&mut t, |c| c.gap_rules = vec![wide_rule("w[tg1]")]);
    assert_eq!(visible(&mut t, &world), [(2, below_bar(narrow))]);
    let facts = t.facts(Workspace::numbered(1));
    assert_eq!((facts.tiled, facts.groups, facts.tiled_groups), (1, 1, 1));
    assert_eq!(t.workspace_groups(Workspace::numbered(1)), [gid(&t, 1)]);
}

#[test]
fn closing_the_member_showing_shows_the_one_before_in_its_place() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    open_focused(&mut t, &mut world, 3);
    group(&mut t, &world, GroupCommand::Active(2), 3);
    close(&mut world, 2);
    assert_eq!(visible(&mut t, &world), [(1, below_bar(VISIBLE))]);
    assert_eq!(members(&t, 1), [1, 3]);
    assert_eq!(current(&t, 1), Some(1));
    close(&mut world, 1);
    assert_eq!(
        visible(&mut t, &world),
        [(3, below_bar(VISIBLE))],
        "the first gone, the new first"
    );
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
fn floating_the_member_showing_floats_the_group_whole_and_back() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    settle(&mut t, &mut world);
    assert_eq!(
        t.command(&world, Command::Float(Toggle::Toggle), W2),
        Effect::Relayout
    );
    settle(&mut t, &mut world);
    assert_eq!(members(&t, 1), [1, 2]);
    assert_eq!(current(&t, 1), Some(2));
    assert!(!t.is_tiled(WindowId(1)) && !t.is_tiled(WindowId(2)));
    assert!(t.workspace_layout(Workspace::numbered(1)).is_none());
    assert!(t.is_group_hidden(WindowId(1)));
    assert!(!t.is_parked(WindowId(2)));
    assert!(
        t.group_bars()
            .iter()
            .any(|b| b.floating && b.current == WindowId(2))
    );
    t.command(&world, Command::Float(Toggle::Toggle), W2);
    settle(&mut t, &mut world);
    assert_eq!(members(&t, 1), [1, 2]);
    assert!(t.is_tiled(WindowId(1)) && t.is_tiled(WindowId(2)));
    assert_eq!(tree(&t, 1), [2]);
    assert_eq!(visible(&mut t, &world), [(2, below_bar(VISIBLE))]);
}

#[test]
fn a_floating_group_tiles_whole() {
    let mut world = world();
    let mut t = tiling();
    put(&mut world, 1, FIXED, Rect::new(100.0, 100.0, 300.0, 200.0));
    put(&mut world, 2, FIXED, FLOAT);
    t.update(&world);
    group(&mut t, &world, GroupCommand::Toggle, 1);
    group(&mut t, &world, GroupCommand::MoveInto(Direction::Left), 2);
    settle(&mut t, &mut world);
    assert_eq!(members(&t, 1), [1, 2]);
    t.command(&world, Command::Float(Toggle::Off), W2);
    settle(&mut t, &mut world);
    assert_eq!(members(&t, 1), [1, 2]);
    assert!(t.is_tiled(WindowId(1)) && t.is_tiled(WindowId(2)));
    assert_eq!(tree(&t, 1), [2]);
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
    focus(&mut world, 1);
    t.update(&world);
    assert_eq!(current(&t, 1), Some(1));
    assert_eq!(visible(&mut t, &world), [(1, below_bar(VISIBLE))]);
    assert!(t.is_group_hidden(WindowId(2)));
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
fn a_tile_lifted_from_a_group_takes_its_group_along() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    reconfigure(&mut t, |c| c.group.auto_group = false);
    open_focused(&mut t, &mut world, 3);
    settle(&mut t, &mut world);
    assert!(t.begin_drag(&world, Grab::Move, WindowId(2), at(200.0, 300.0)));
    t.drag_to(&world, at(220.0, 300.0));
    t.update(&world);
    assert_eq!(members(&t, 1), [1, 2]);
    assert!(t.is_parked(WindowId(1)));
    assert!(t.is_tiled(WindowId(1)), "waits as a tile");
    t.drag_to(&world, at(900.0, 300.0));
    t.update(&world);
    t.end_drag(&world);
    t.update(&world);
    assert_eq!(members(&t, 1), [1, 2]);
    assert_eq!(current(&t, 1), Some(2));
    assert_eq!(tree(&t, 1), [2, 3]);
    assert!(t.is_tiled(WindowId(1)) && t.is_parked(WindowId(1)));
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
    group(&mut t, &world, GroupCommand::DenyFromGroup(Toggle::On), 2);
    reconfigure(&mut t, |c| {
        c.group.auto_group = false;
        c.window_rules = vec![group_rule("deny")];
    });
    open_focused(&mut t, &mut world, 3);
    reconfigure(&mut t, |c| c.window_rules.clear());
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
            denied: true,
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
    assert!(again.group_of(WindowId(1)).unwrap().is_denied());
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
    session.windows.retain(|w| w.id != WindowId(2));
    close(&mut world, 2);
    let mut again = tiling();
    again.resume(session);
    assert_eq!(visible(&mut again, &world), [(1, below_bar(VISIBLE))]);
    assert_eq!(members(&again, 1), [1]);
}

#[test]
fn moving_to_a_workspace_takes_the_whole_group() {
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
    t.command(&world, silently(2), W2);
    assert_eq!(visible(&mut t, &world), []);
    assert_eq!(members(&t, 1), [1, 2]);
    assert_eq!(current(&t, 1), Some(2));
    assert!(t.group_of(WindowId(1)).unwrap().is_locked());
    assert_eq!((on(&t, 1), on(&t, 2)), (Some(2), Some(2)));
    assert_eq!(tree(&t, 2), [2]);
    assert!(t.workspace_layout(Workspace::numbered(1)).is_none());
    t.command(&world, go(2), None);
    assert_eq!(visible(&mut t, &world), [(2, below_bar(VISIBLE))]);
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
fn only_every_group_locked_holds_a_window_in_and_add_merges_source_group() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    open_focused(&mut t, &mut world, 5);
    let g1 = gid(&t, 1);
    let all = |toggle| Command::Group(GroupCommand::Lock { all: true, toggle });
    t.command(&world, all(Toggle::On), None);
    assert_eq!(
        group(&mut t, &world, GroupCommand::MoveOut(None), 5),
        Effect::None
    );
    assert_eq!(members(&t, 1), [1, 2, 5]);
    t.command(&world, all(Toggle::Off), None);
    group(
        &mut t,
        &world,
        GroupCommand::Lock {
            all: false,
            toggle: Toggle::On,
        },
        5,
    );
    assert_eq!(
        group(&mut t, &world, GroupCommand::MoveOut(None), 5),
        Effect::FocusAndRelayout(WindowId(5)),
        "its own lock does not"
    );
    assert_eq!(members(&t, 1), [1, 2]);
    assert!(t.group_of(WindowId(1)).unwrap().is_locked());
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

// ---- Regressions: floating groups ---------------------------------------------

const A: Rect = Rect::new(100.0, 100.0, 300.0, 200.0);

/// Floating windows 1 (at [`A`]) and 2 (at [`FLOAT`]) grouped, 2 showing at [`A`],
/// the platform caught up.
fn floating_pair(world: &mut World) -> Tiling {
    let mut t = tiling();
    put(world, 1, FIXED, A);
    put(world, 2, FIXED, FLOAT);
    t.update(world);
    group(&mut t, world, GroupCommand::Toggle, 1);
    group(&mut t, world, GroupCommand::MoveInto(Direction::Left), 2);
    settle(&mut t, world);
    assert_eq!(members(&t, 1), [1, 2]);
    assert_eq!(visible(&mut t, world), [(2, A)]);
    t
}

fn frame_now(world: &World, id: u32) -> Rect {
    world.window(WindowId(id)).unwrap().frame
}

#[test]
fn closing_a_floating_member_showing_shows_the_next_where_it_was_last() {
    let mut world = world();
    let mut t = floating_pair(&mut world);
    let moved = Rect::new(200.0, 150.0, 300.0, 200.0);
    put(&mut world, 2, FIXED, moved);
    t.update(&world);
    close(&mut world, 2);
    assert_eq!(visible(&mut t, &world), [(1, moved)]);
    assert_eq!(members(&t, 1), [1]);
}

#[test]
fn a_floating_group_left_alone_unparks_its_members_where_it_shows() {
    let mut world = world();
    let mut t = floating_pair(&mut world);
    let moved = Rect::new(200.0, 150.0, 300.0, 200.0);
    put(&mut world, 2, FIXED, moved);
    t.update(&world);
    let out: Vec<(u32, Rect)> = t
        .unparked(&world)
        .iter()
        .map(|t| (t.id.0, t.frame))
        .collect();
    assert_eq!(out, [(1, moved)]);
}

#[test]
fn a_floating_member_not_showing_minimized_comes_back_out_of_its_corner() {
    let mut world = world();
    let mut t = floating_pair(&mut world);
    let corner = frame_now(&world, 1);
    assert!(workspace::hidden(corner, world.displays()));
    put(&mut world, 1, FIXED | WindowTags::MINIATURIZED, corner);
    t.update(&world);
    assert!(t.is_away(WindowId(1)));
    assert_eq!(members(&t, 2), [2]);
    put(&mut world, 1, FIXED, corner);
    assert_eq!(visible(&mut t, &world), [(1, A), (2, A)]);
}

#[test]
fn a_floating_member_taken_out_on_a_workspace_not_shown_comes_back_with_it() {
    let mut world = world();
    let mut t = floating_pair(&mut world);
    let g = gid(&t, 1);
    t.command(&world, go(2), None);
    settle(&mut t, &mut world);
    let out = t.command(
        &world,
        Command::Group(GroupCommand::RemoveFromGroup {
            group: g,
            window: WindowId(1),
        }),
        None,
    );
    assert_eq!(out, Effect::Relayout, "nothing parked focused");
    settle(&mut t, &mut world);
    t.command(&world, go(1), None);
    assert_eq!(visible(&mut t, &world), [(1, A), (2, A)]);
}

#[test]
fn a_floating_bar_at_the_top_of_the_display_is_cut_not_laid_over_the_window() {
    let mut world = world();
    let mut t = tiling();
    let high = Rect::new(100.0, 35.0, 300.0, 200.0);
    put(&mut world, 1, FIXED, high);
    t.update(&world);
    group(&mut t, &world, GroupCommand::Toggle, 1);
    t.update(&world);
    assert_eq!(
        t.group_bars(),
        [GroupBarRect {
            group_id: gid(&t, 1),
            current: WindowId(1),
            rect: Rect::new(100.0, 30.0, 300.0, 5.0),
            floating: true,
        }]
    );
    put(&mut world, 1, FIXED, Rect::new(100.0, 30.0, 300.0, 200.0));
    t.update(&world);
    assert!(t.group_bars().is_empty(), "no room left for it");
}

#[test]
fn a_window_opening_joins_a_floating_group_focused_and_floats() {
    let mut world = world();
    let mut t = tiling();
    put(&mut world, 1, FIXED, A);
    focus(&mut world, 1);
    t.update(&world);
    group(&mut t, &world, GroupCommand::Toggle, 1);
    open_focused(&mut t, &mut world, 2);
    assert_eq!(members(&t, 1), [1, 2]);
    assert_eq!(current(&t, 1), Some(2));
    assert!(!t.is_tiled(WindowId(2)));
    settle(&mut t, &mut world);
    assert_eq!(visible(&mut t, &world), [(2, A)]);
}

#[test]
fn a_window_floating_by_itself_or_floated_into_tiles_opens_out_of_the_group() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    put(&mut world, 3, FIXED, FLOAT);
    focus(&mut world, 3);
    t.update(&world);
    assert_eq!(members(&t, 1), [1, 2], "a window that floats by itself");
    assert!(t.group_of(WindowId(3)).is_none());
    focus(&mut world, 2);
    t.update(&world);
    reconfigure(&mut t, |c| {
        c.window_rules = vec![window_rule(vec![Static::Float(true)])]
    });
    open_focused(&mut t, &mut world, 4);
    assert_eq!(members(&t, 1), [1, 2], "floated into a group tiled");
    assert!(t.group_of(WindowId(4)).is_none());
}

#[test]
fn a_window_floated_by_a_rule_opens_into_a_floating_group() {
    let mut world = world();
    let mut t = tiling();
    put(&mut world, 1, FIXED, A);
    focus(&mut world, 1);
    t.update(&world);
    group(&mut t, &world, GroupCommand::Toggle, 1);
    reconfigure(&mut t, |c| {
        c.window_rules = vec![window_rule(vec![Static::Float(true)])]
    });
    open_focused(&mut t, &mut world, 2);
    assert_eq!(members(&t, 1), [1, 2]);
    assert_eq!(current(&t, 1), Some(2));
    assert!(!t.is_tiled(WindowId(2)));
}

#[test]
fn a_window_opening_behind_joins_the_group_without_showing() {
    let mut world = world();
    let mut t = tiling_both();
    open(&mut world, 1, 10, STANDARD);
    focus(&mut world, 1);
    t.update(&world);
    group(&mut t, &world, GroupCommand::Toggle, 1);
    open(&mut world, 2, 20, STANDARD);
    t.update(&world);
    assert_eq!(members(&t, 1), [1, 2]);
    assert_eq!(current(&t, 1), Some(1), "the tab focused stays");
    assert_eq!(tree(&t, 1), [1]);
    assert_eq!(visible(&mut t, &world), [(1, below_bar(VISIBLE))]);
    assert!(t.is_group_hidden(WindowId(2)));
}

// ---- Regressions: locks, denial, focus ------------------------------------------

#[test]
fn a_window_of_a_locked_group_goes_into_no_other_but_is_taken_out_by_id() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    reconfigure(&mut t, |c| c.group.auto_group = false);
    open_focused(&mut t, &mut world, 3);
    group(&mut t, &world, GroupCommand::Toggle, 3);
    let (g1, g3) = (gid(&t, 1), gid(&t, 3));
    let lock = GroupCommand::Lock {
        all: false,
        toggle: Toggle::On,
    };
    group(&mut t, &world, lock, 2);
    let add = Command::Group(GroupCommand::AddToGroup {
        group: g3,
        window: WindowId(2),
        index: None,
    });
    assert_eq!(t.command(&world, add, None), Effect::None);
    assert_eq!(members(&t, 1), [1, 2]);
    assert!(t.group(g1).unwrap().is_locked(), "its lock is kept");
    assert_eq!(
        group(
            &mut t,
            &world,
            GroupCommand::MoveOrGroup(Direction::Right),
            2
        ),
        Effect::Relayout,
        "only moved"
    );
    assert_eq!((members(&t, 1), members(&t, 3)), (vec![1, 2], vec![3]));
    let remove = Command::Group(GroupCommand::RemoveFromGroup {
        group: g1,
        window: WindowId(1),
    });
    assert_eq!(
        t.command(&world, remove, None),
        Effect::FocusAndRelayout(WindowId(1))
    );
    assert_eq!(members(&t, 2), [2]);
    reconfigure(&mut t, |c| c.group.ignore_group_lock = true);
    assert_eq!(
        t.command(&world, add, None),
        Effect::FocusAndRelayout(WindowId(2))
    );
    assert_eq!(members(&t, 3), [3, 2]);
}

#[test]
fn group_on_movetoworkspace_needs_the_group_alone_there() {
    let mut world = world();
    let mut t = started(&mut world);
    reconfigure(&mut t, |c| c.group.auto_group = false);
    open_focused(&mut t, &mut world, 2);
    open_focused(&mut t, &mut world, 3);
    t.command(&world, silently(2), Some(WindowId(2)));
    t.command(&world, silently(2), Some(WindowId(3)));
    group(&mut t, &world, GroupCommand::Toggle, 2);
    reconfigure(&mut t, |c| c.group.group_on_movetoworkspace = true);
    t.command(&world, silently(2), W1);
    t.update(&world);
    assert_eq!(members(&t, 2), [2]);
    assert!(t.group_of(WindowId(1)).is_none());
    assert_eq!(tree(&t, 2), [1, 2, 3]);
}

#[test]
fn moving_silently_into_a_group_leaves_the_focus_where_it_is() {
    let (mut t, world) = two_displays();
    group(&mut t, &world, GroupCommand::Toggle, 2);
    reconfigure(&mut t, |c| c.group.group_on_movetoworkspace = true);
    let effect = t.command(&world, silently(2), W1);
    assert_eq!(members(&t, 2), [2, 1]);
    assert_eq!(t.focused_monitor(), Some(upper()));
    assert_ne!(effect, Effect::FocusAndRelayout(WindowId(1)));
}

#[test]
fn adding_to_a_group_on_a_workspace_not_shown_focuses_nothing() {
    let mut world = world();
    let mut t = started(&mut world);
    reconfigure(&mut t, |c| c.group.auto_group = false);
    open_focused(&mut t, &mut world, 2);
    group(&mut t, &world, GroupCommand::Toggle, 2);
    t.command(&world, silently(2), W2);
    let add = Command::Group(GroupCommand::AddToGroup {
        group: gid(&t, 2),
        window: WindowId(1),
        index: None,
    });
    assert_eq!(t.command(&world, add, None), Effect::Relayout);
    assert_eq!(members(&t, 2), [2, 1]);
    assert_eq!(on(&t, 1), Some(2));
}

#[test]
fn the_wheel_switches_a_tab_and_focuses_only_a_group_focused() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    reconfigure(&mut t, |c| c.group.auto_group = false);
    open_focused(&mut t, &mut world, 3);
    let g = gid(&t, 1);
    let switch = |index| Command::Group(GroupCommand::SwitchMember { group: g, index });
    assert_eq!(t.command(&world, switch(0), None), Effect::Relayout);
    assert_eq!(current(&t, 1), Some(1));
    focus(&mut world, 1);
    t.update(&world);
    assert_eq!(
        t.command(&world, switch(1), None),
        Effect::FocusAndRelayout(WindowId(2))
    );
    assert_eq!(t.command(&world, switch(1), None), Effect::None);
    assert_eq!(t.command(&world, switch(7), None), Effect::None);
}

#[test]
fn focus_cycles_left_and_right_only_and_round_a_group_alone() {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    open_focused(&mut t, &mut world, 3);
    reconfigure(&mut t, |c| c.group.movefocus_cycles_groupfirst = true);
    let to = |dir| Command::Focus(dir);
    assert_eq!(
        t.command(&world, to(Direction::Right), Some(WindowId(3))),
        Effect::FocusAndRelayout(WindowId(1)),
        "round the end, nothing that way"
    );
    assert_eq!(
        t.command(&world, to(Direction::Left), Some(WindowId(1))),
        Effect::FocusAndRelayout(WindowId(3))
    );
    reconfigure(&mut t, |c| c.group.groupbar.stacked = true);
    t.command(&world, to(Direction::Down), Some(WindowId(3)));
    assert_eq!(current(&t, 1), Some(3), "not down the rows");
    assert_eq!(
        t.command(&world, to(Direction::Left), Some(WindowId(3))),
        Effect::FocusAndRelayout(WindowId(2))
    );
}

#[test]
fn a_window_pinned_is_unpinned_as_it_becomes_a_group() {
    let mut world = world();
    let mut t = tiling();
    pinned_window(&mut t, &mut world);
    assert_eq!(
        group(&mut t, &world, GroupCommand::Toggle, 1),
        Effect::Relayout
    );
    assert!(!t.is_pinned(WindowId(1)));
    reconfigure(&mut t, |c| {
        c.window_rules = vec![window_rule(vec![
            Static::Pin(true),
            Static::Group(GroupRule::parse("set")),
        ])]
    });
    put(&mut world, 2, FIXED, A);
    t.update(&world);
    assert_eq!(members(&t, 2), [2]);
    assert!(!t.is_pinned(WindowId(2)));
}

#[test]
fn a_window_always_a_group_is_one_again_back_from_minimized() {
    let mut world = world();
    let mut t = started(&mut world);
    reconfigure(&mut t, |c| {
        c.window_rules = vec![group_rule("set always lock always")]
    });
    open_focused(&mut t, &mut world, 2);
    assert_eq!(members(&t, 2), [2]);
    open(&mut world, 2, 10, STANDARD | WindowTags::MINIATURIZED);
    t.update(&world);
    assert!(t.is_away(WindowId(2)));
    assert!(t.group_of(WindowId(2)).is_none());
    open(&mut world, 2, 10, STANDARD);
    t.update(&world);
    assert_eq!(members(&t, 2), [2]);
    assert!(t.group_of(WindowId(2)).unwrap().is_locked());
}

// ---- Regressions: moving and dragging --------------------------------------------

#[test]
fn moving_a_denied_window_or_grouping_toward_a_group_only_moves_it() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1]);
    group(&mut t, &world, GroupCommand::Toggle, 1);
    reconfigure(&mut t, |c| {
        c.window_rules = vec![group_rule("deny")];
        c.group.ignore_group_lock = true;
    });
    tiles(&mut t, &mut world, &[2]);
    reconfigure(&mut t, |c| c.window_rules.clear());
    assert_eq!(
        group(
            &mut t,
            &world,
            GroupCommand::MoveOrGroup(Direction::Left),
            2
        ),
        Effect::Relayout
    );
    assert_eq!(members(&t, 1), [1]);
    assert_eq!(visible(&mut t, &world), [(1, below_bar(RIGHT)), (2, LEFT)]);
}

#[test]
fn moving_or_grouping_keeps_the_last_member_of_a_group_always_one() {
    let mut world = world();
    let mut t = started(&mut world);
    reconfigure(&mut t, |c| c.window_rules = vec![group_rule("set always")]);
    open_focused(&mut t, &mut world, 2);
    assert_eq!(members(&t, 2), [2]);
    group(
        &mut t,
        &world,
        GroupCommand::MoveOrGroup(Direction::Right),
        2,
    );
    assert_eq!(members(&t, 2), [2], "toward nothing");
}

#[test]
fn a_window_the_user_floated_is_one_to_move_into_the_group_of() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    float_at(&mut t, &mut world, 1, A);
    float_at(&mut t, &mut world, 2, FLOAT);
    group(&mut t, &world, GroupCommand::Toggle, 1);
    assert_eq!(
        group(&mut t, &world, GroupCommand::MoveInto(Direction::Left), 2),
        Effect::FocusAndRelayout(WindowId(2))
    );
    assert_eq!(members(&t, 1), [1, 2]);
}

#[test]
fn a_group_on_the_lower_display_moves_up_onto_the_upper_one() {
    let (mut t, mut world) = two_displays();
    group(&mut t, &world, GroupCommand::Toggle, 2);
    settle(&mut t, &mut world);
    assert_eq!(
        t.command(&world, Command::Move(Direction::Up), W2),
        Effect::Relayout
    );
    assert_eq!(on(&t, 2), Some(1));
}

#[test]
fn moving_out_left_on_a_tape_puts_the_window_in_a_column_left_of_its_group() {
    let mut world = world();
    let mut t = tiling();
    reconfigure(&mut t, |c| c.layout = LayoutKind::Scrolling);
    open_focused(&mut t, &mut world, 1);
    open_focused(&mut t, &mut world, 2);
    group(&mut t, &world, GroupCommand::Toggle, 2);
    open_focused(&mut t, &mut world, 3);
    assert_eq!(members(&t, 2), [2, 3]);
    group(
        &mut t,
        &world,
        GroupCommand::MoveOut(Some(Direction::Left)),
        3,
    );
    let order: Vec<u32> = t
        .workspace_layout(Workspace::numbered(1))
        .unwrap()
        .windows()
        .iter()
        .map(|w| w.0)
        .collect();
    assert_eq!(order, [1, 3, 2]);
}

#[test]
fn a_group_peeking_in_from_out_of_view_shows_its_bar_cut_at_the_display() {
    use crate::layout::{ColResizeArg, FiniteF64, LayoutCommand, ScrollingCommand};
    let mut world = world();
    let mut t = tiling();
    reconfigure(&mut t, |c| c.layout = LayoutKind::Scrolling);
    tiles(&mut t, &mut world, &[1, 2, 3]);
    group(&mut t, &world, GroupCommand::Toggle, 3);
    focus(&mut world, 2);
    t.update(&world);
    let wide = ScrollingCommand::ColResize {
        arg: ColResizeArg::ExactRatio(FiniteF64::new(0.667).unwrap()),
        all: false,
    };
    t.command(&world, Command::Layout(LayoutCommand::Scrolling(wide)), W2);
    t.update(&world);
    focus(&mut world, 1);
    t.update(&world);
    focus(&mut world, 2);
    t.update(&world);
    assert!(t.scroll_hints()[&WindowId(3)].peek_transform);
    let bounds = world.displays()[0].bounds;
    let bar = t
        .group_bars()
        .iter()
        .find(|b| b.current == WindowId(3))
        .expect("its bar shows");
    assert!(bar.rect.max_x() <= bounds.max_x() && bar.rect.size.width > 0.0);
}

/// Groups 1 (window 3 showing, left) and 2 (right).
fn two_groups() -> (Tiling, World) {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[1, 2]);
    group(&mut t, &world, GroupCommand::Toggle, 1);
    group(&mut t, &world, GroupCommand::Toggle, 2);
    tiles(&mut t, &mut world, &[3]);
    let add = Command::Group(GroupCommand::AddToGroup {
        group: gid(&t, 1),
        window: WindowId(3),
        index: None,
    });
    t.command(&world, add, None);
    settle(&mut t, &mut world);
    assert_eq!(
        visible(&mut t, &world),
        [(2, below_bar(RIGHT)), (3, below_bar(LEFT))]
    );
    (t, world)
}

fn drag(t: &mut Tiling, world: &mut World, id: u32, from: Point, to: Point) {
    assert!(t.begin_drag(world, Grab::Move, WindowId(id), from));
    t.drag_to(world, at(from.x + 20.0, from.y));
    settle(t, world);
    t.drag_to(world, to);
    t.update(world);
    t.end_drag(world);
    t.update(world);
}

#[test]
fn a_group_dragged_onto_another_goes_into_it_whole() {
    let (mut t, mut world) = two_groups();
    drag(&mut t, &mut world, 3, at(200.0, 300.0), at(700.0, 300.0));
    assert_eq!(members(&t, 2), [2, 1, 3]);
    assert_eq!(current(&t, 2), Some(3));
    assert_eq!(tree(&t, 1), [3]);
}

#[test]
fn a_locked_group_dragged_onto_another_stays_whole() {
    let (mut t, mut world) = two_groups();
    let lock = GroupCommand::Lock {
        all: false,
        toggle: Toggle::On,
    };
    group(&mut t, &world, lock, 3);
    drag(&mut t, &mut world, 3, at(200.0, 300.0), at(700.0, 300.0));
    assert_eq!((members(&t, 1), members(&t, 2)), (vec![1, 3], vec![2]));
    assert!(t.group_of(WindowId(1)).unwrap().is_locked());
    assert_eq!(tree(&t, 1), [2, 3]);
}

#[test]
fn a_window_let_go_over_a_special_workspace_goes_into_its_group_not_the_one_under() {
    let mut world = world();
    let mut t = tiling();
    tiles(&mut t, &mut world, &[2]);
    group(&mut t, &world, GroupCommand::Toggle, 2);
    tiles(&mut t, &mut world, &[3]);
    t.command(
        &world,
        move_to(WorkspaceRef::Special(magic()), true),
        Some(WindowId(3)),
    );
    t.update(&world);
    group(&mut t, &world, GroupCommand::Toggle, 3);
    tiles(&mut t, &mut world, &[4]);
    assert_eq!(t.workspace_of(WindowId(4)), Some(scratch()));
    settle(&mut t, &mut world);
    let centre = |t: &Tiling, id: u32| {
        t.targets()
            .iter()
            .find(|x| x.id == WindowId(id))
            .unwrap()
            .frame
            .center()
    };
    let (from, to) = (centre(&t, 4), centre(&t, 3));
    drag(&mut t, &mut world, 4, from, to);
    assert_eq!(members(&t, 3), [3, 4]);
    assert_eq!(members(&t, 2), [2]);
}

// ---- Regressions: the session ------------------------------------------------------

#[test]
fn a_window_of_the_session_now_another_process_s_joins_no_group_and_is_not_denied() {
    let mut world = world();
    let t = grouped_pair(&mut world);
    let mut session = saved(&t, &world);
    for w in session.windows.iter_mut().filter(|w| w.id == WindowId(2)) {
        w.pid = Pid(20);
        w.denied = true;
    }
    let mut again = tiling();
    again.resume(session);
    again.update(&world);
    assert_eq!(members(&again, 1), [1]);
    assert!(again.group_of(WindowId(2)).is_none());
    assert!(!again.is_denied_from_group(WindowId(2)));
}

/// Group [1, 2, 3] showing 3 next to window 4, saved, 3 then closed: the session
/// taken up again before it comes back.
fn resumed_without_3() -> (Tiling, World, Vec<(u32, Rect)>) {
    let mut world = world();
    let mut t = grouped_pair(&mut world);
    open_focused(&mut t, &mut world, 3);
    reconfigure(&mut t, |c| c.group.auto_group = false);
    open_focused(&mut t, &mut world, 4);
    settle(&mut t, &mut world);
    let before = visible(&mut t, &world);
    let session = saved(&t, &world);
    close(&mut world, 3);
    let mut again = tiling();
    again.resume(session);
    again.update(&world);
    assert_eq!(members(&again, 1), [1, 2]);
    (again, world, before)
}

#[test]
fn a_member_of_the_session_back_late_shows_again_in_its_place() {
    let (mut t, mut world, before) = resumed_without_3();
    assert_eq!(
        saved(&t, &world).groups,
        [SavedGroup {
            current: 2,
            locked: false,
            denied: false,
            members: vec![WindowId(1), WindowId(2), WindowId(3)],
        }],
        "still to come"
    );
    open(&mut world, 3, 10, STANDARD);
    t.update(&world);
    assert_eq!(members(&t, 1), [1, 2, 3]);
    assert_eq!(current(&t, 1), Some(3));
    assert_eq!(visible(&mut t, &world), before);
}

#[test]
fn a_member_of_the_session_back_late_waits_through_tabs_switched_and_shows_not() {
    let (mut t, mut world, _) = resumed_without_3();
    let shown = current(&t, 1).unwrap();
    group(&mut t, &world, GroupCommand::Next, shown);
    let chosen = current(&t, 1);
    open(&mut world, 3, 10, STANDARD);
    t.update(&world);
    assert_eq!(members(&t, 1), [1, 2, 3]);
    assert_eq!(current(&t, 1), chosen, "the tab chosen stays");
}
