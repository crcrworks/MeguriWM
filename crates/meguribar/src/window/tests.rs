use objc2_app_kit::{NSEventPhase, NSWindowCollectionBehavior};

use super::root_view::scroll_phase;
use super::*;
use crate::layout::{HitEntry, HitMap};
use crate::model::{
    BarAnchor, BarLevel, BarPosition, InputEvent, InteractiveFlags, Modifiers, Rect,
};

// ---------------------------------------------------------------------------
// Coordinates
// ---------------------------------------------------------------------------

fn round_trip(cg: Rect, h0: f64) {
    let ns = cg_to_ns_rect(cg, h0);
    assert_eq!(ns_to_cg_rect(ns, h0), cg);
    assert_eq!(cg_to_ns_rect(ns_to_cg_rect(ns, h0), h0), ns);
}

#[test]
fn single_display_matches_cg_display_bounds() {
    // Probe §5: DELL 3440×1440, frame (0,0) → CGDisplayBounds (0,0).
    let h0 = 1440.0;
    let frame = Rect::new(0.0, 0.0, 3440.0, 1440.0);
    assert_eq!(ns_to_cg_rect(frame, h0), frame);
    // visibleFrame (0,0 3440×1410): the 30pt menu-bar band is cut off the top.
    let visible = ns_to_cg_rect(Rect::new(0.0, 0.0, 3440.0, 1410.0), h0);
    assert_eq!(visible, Rect::new(0.0, 30.0, 3440.0, 1410.0));
    // The probe panel (200,1270 800×40) is at CG (200,130).
    assert_eq!(
        ns_to_cg_rect(Rect::new(200.0, 1270.0, 800.0, 40.0), h0),
        Rect::new(200.0, 130.0, 800.0, 40.0)
    );
    round_trip(Rect::new(200.0, 130.0, 800.0, 40.0), h0);
}

#[test]
fn secondary_below_primary() {
    // Built-in 1800×1169 under a 1440-tall external: AppKit y = -1169.
    let h0 = 1440.0;
    let ns = Rect::new(978.0, -1169.0, 1800.0, 1169.0);
    assert_eq!(
        ns_to_cg_rect(ns, h0),
        Rect::new(978.0, 1440.0, 1800.0, 1169.0)
    );
    round_trip(Rect::new(978.0, 1440.0, 1800.0, 1169.0), h0);
}

#[test]
fn secondary_above_primary() {
    let h0 = 1117.0;
    let ns = Rect::new(-200.0, 1117.0, 2560.0, 1440.0);
    assert_eq!(
        ns_to_cg_rect(ns, h0),
        Rect::new(-200.0, -1440.0, 2560.0, 1440.0)
    );
    round_trip(Rect::new(-200.0, -1440.0, 2560.0, 1440.0), h0);
}

#[test]
fn secondary_left_and_right_of_primary() {
    let h0 = 1440.0;
    // Left, bottoms aligned, shorter screen.
    let left = Rect::new(-1920.0, 0.0, 1920.0, 1080.0);
    assert_eq!(
        ns_to_cg_rect(left, h0),
        Rect::new(-1920.0, 360.0, 1920.0, 1080.0)
    );
    // Right, tops aligned.
    let right = Rect::new(3440.0, 360.0, 1920.0, 1080.0);
    assert_eq!(
        ns_to_cg_rect(right, h0),
        Rect::new(3440.0, 0.0, 1920.0, 1080.0)
    );
    round_trip(Rect::new(-1920.0, 360.0, 1920.0, 1080.0), h0);
    round_trip(Rect::new(3440.0, 0.0, 1920.0, 1080.0), h0);
}

#[test]
fn primary_height_change_moves_every_cg_rect() {
    // Same AppKit rect, new primary (e.g. after unplugging): CG y shifts by ΔH₀.
    let ns = Rect::new(0.0, 100.0, 500.0, 40.0);
    let a = ns_to_cg_rect(ns, 1440.0);
    let b = ns_to_cg_rect(ns, 1169.0);
    assert_eq!(a.y - b.y, 1440.0 - 1169.0);
    assert_eq!((a.x, a.w, a.h), (b.x, b.w, b.h));
    round_trip(a, 1440.0);
    round_trip(b, 1169.0);
}

#[test]
fn point_conversion_flips_y() {
    assert_eq!(ns_to_cg_point(10.0, 1440.0, 1440.0), (10.0, 0.0));
    assert_eq!(ns_to_cg_point(10.0, 0.0, 1440.0), (10.0, 1440.0));
}

// ---------------------------------------------------------------------------
// Hover
// ---------------------------------------------------------------------------

const UUID: &str = "MON";

fn entry(widget_id: u64, key: &str, rect: Rect, flags: InteractiveFlags, style: bool) -> HitEntry {
    HitEntry {
        widget_id,
        generation: 1,
        node_key: key.into(),
        rect,
        visible_rect: rect,
        interactive: flags,
        has_hover_style: style,
    }
}

fn hover_flags() -> InteractiveFlags {
    InteractiveFlags {
        hover: true,
        ..Default::default()
    }
}

fn map(entries: Vec<HitEntry>) -> HitMap {
    HitMap::new(entries, (400.0, 32.0), None)
}

fn hover(widget_id: u64, key: &str, entered: bool) -> InputEvent {
    InputEvent::Hover {
        monitor_uuid: UUID.into(),
        widget_id,
        generation: 1,
        node_key: key.into(),
        entered,
    }
}

#[test]
fn hover_enter_move_switch_exit() {
    let m = map(vec![
        entry(
            1,
            "a",
            Rect::new(0.0, 0.0, 100.0, 32.0),
            hover_flags(),
            false,
        ),
        entry(
            2,
            "b",
            Rect::new(100.0, 0.0, 100.0, 32.0),
            hover_flags(),
            true,
        ),
    ]);
    let mut t = HoverTracker::new(UUID);

    let d = t.on_pointer_move(10.0, 10.0, &m);
    assert!(d.visual_changed);
    assert_eq!(d.events, vec![hover(1, "a", true)]);
    assert_eq!(t.hovered_node(), Some((1, "a".into())));

    // Same node: nothing new.
    let d = t.on_pointer_move(50.0, 20.0, &m);
    assert_eq!(d, HoverDelta::default());

    let d = t.on_pointer_move(150.0, 10.0, &m);
    assert!(d.visual_changed);
    assert_eq!(d.events, vec![hover(1, "a", false), hover(2, "b", true)]);

    // Empty space: exit only.
    let d = t.on_pointer_move(300.0, 10.0, &m);
    assert!(d.visual_changed);
    assert_eq!(d.events, vec![hover(2, "b", false)]);
    assert_eq!(t.hovered_node(), None);

    // Still nothing: no change.
    assert_eq!(t.on_pointer_move(310.0, 10.0, &m), HoverDelta::default());

    t.on_pointer_move(150.0, 10.0, &m);
    let d = t.on_pointer_exit();
    assert!(d.visual_changed);
    assert_eq!(d.events, vec![hover(2, "b", false)]);
    assert_eq!(t.last_pointer(), None);
}

#[test]
fn hover_style_only_changes_visuals_without_events() {
    let m = map(vec![entry(
        1,
        "a",
        Rect::new(0.0, 0.0, 100.0, 32.0),
        InteractiveFlags::default(),
        true,
    )]);
    let mut t = HoverTracker::new(UUID);
    let d = t.on_pointer_move(10.0, 10.0, &m);
    assert!(d.visual_changed);
    assert!(d.events.is_empty());
    let d = t.on_pointer_exit();
    assert!(d.visual_changed);
    assert!(d.events.is_empty());
}

#[test]
fn retest_follows_layout_under_a_stationary_pointer() {
    let a = Rect::new(0.0, 0.0, 100.0, 32.0);
    let mut t = HoverTracker::new(UUID);
    t.on_pointer_move(
        50.0,
        10.0,
        &map(vec![entry(1, "a", a, hover_flags(), false)]),
    );

    // Re-render with a new generation of the same node: no events.
    let mut same = entry(1, "a", a, hover_flags(), false);
    same.generation = 2;
    let d = t.retest(&map(vec![same]));
    assert_eq!(d, HoverDelta::default());
    assert_eq!(t.current().map(|c| c.generation), Some(2));

    // "a" moved away and "b" slid under the pointer.
    let m = map(vec![
        entry(
            1,
            "a",
            Rect::new(200.0, 0.0, 100.0, 32.0),
            hover_flags(),
            false,
        ),
        entry(2, "b", a, hover_flags(), false),
    ]);
    let d = t.retest(&m);
    assert!(d.visual_changed);
    let mut exit_a = hover(1, "a", false);
    if let InputEvent::Hover { generation, .. } = &mut exit_a {
        *generation = 2;
    }
    assert_eq!(d.events, vec![exit_a, hover(2, "b", true)]);

    // The hovered node disappears.
    let d = t.retest(&map(vec![]));
    assert!(d.visual_changed);
    assert_eq!(d.events, vec![hover(2, "b", false)]);
    assert_eq!(t.hovered_node(), None);
    assert_eq!(t.last_pointer(), Some((50.0, 10.0)));
}

#[test]
fn retest_without_pointer_is_inert() {
    let mut t = HoverTracker::new(UUID);
    let m = map(vec![entry(
        1,
        "a",
        Rect::new(0.0, 0.0, 400.0, 32.0),
        hover_flags(),
        false,
    )]);
    assert_eq!(t.retest(&m), HoverDelta::default());
}

#[test]
fn handler_added_by_rerender_gets_enter() {
    let a = Rect::new(0.0, 0.0, 100.0, 32.0);
    let mut t = HoverTracker::new(UUID);
    t.on_pointer_move(
        10.0,
        10.0,
        &map(vec![entry(1, "a", a, InteractiveFlags::default(), true)]),
    );
    let d = t.retest(&map(vec![entry(1, "a", a, hover_flags(), true)]));
    assert!(!d.visual_changed);
    assert_eq!(d.events, vec![hover(1, "a", true)]);
    // Removing the handler again sends nothing.
    let d = t.retest(&map(vec![entry(
        1,
        "a",
        a,
        InteractiveFlags::default(),
        true,
    )]));
    assert_eq!(d, HoverDelta::default());
}

// ---------------------------------------------------------------------------
// Scroll
// ---------------------------------------------------------------------------

fn scroll_entry(widget_id: u64, key: &str, momentum: bool) -> HitEntry {
    entry(
        widget_id,
        key,
        Rect::new(0.0, 0.0, 100.0, 32.0),
        InteractiveFlags {
            scroll: true,
            scroll_momentum: momentum,
            ..Default::default()
        },
        false,
    )
}

fn precise(dy: f64) -> ScrollInput {
    ScrollInput {
        delta_y: dy,
        precise: true,
        phase: ScrollPhase::Changed,
        ..Default::default()
    }
}

fn steps(ev: Option<InputEvent>) -> Option<i32> {
    match ev {
        Some(InputEvent::Scroll { steps, .. }) => Some(steps),
        None => None,
        Some(other) => panic!("unexpected {other:?}"),
    }
}

#[test]
fn precise_deltas_accumulate_with_remainder() {
    let e = scroll_entry(1, "ws", false);
    let mut acc = ScrollAccumulator::new(UUID, 20.0, false);
    assert_eq!(steps(acc.feed(Some(&e), &precise(8.0))), None);
    assert_eq!(steps(acc.feed(Some(&e), &precise(8.0))), None);
    assert_eq!(steps(acc.feed(Some(&e), &precise(8.0))), Some(1));
    assert!((acc.accumulated() - 4.0).abs() < 1e-9);
    // A big swipe yields several steps and keeps the remainder.
    assert_eq!(steps(acc.feed(Some(&e), &precise(41.0))), Some(2));
    assert!((acc.accumulated() - 5.0).abs() < 1e-9);
}

#[test]
fn precise_negative_direction_and_sign_change() {
    let e = scroll_entry(1, "ws", false);
    let mut acc = ScrollAccumulator::new(UUID, 20.0, false);
    assert_eq!(steps(acc.feed(Some(&e), &precise(-15.0))), None);
    assert_eq!(steps(acc.feed(Some(&e), &precise(-10.0))), Some(-1));
    assert!((acc.accumulated() + 5.0).abs() < 1e-9);
    // Reversing first cancels the remainder.
    assert_eq!(steps(acc.feed(Some(&e), &precise(20.0))), None);
    assert_eq!(steps(acc.feed(Some(&e), &precise(5.0))), Some(1));
}

#[test]
fn scroll_event_carries_identity_inverted_and_modifiers() {
    let e = scroll_entry(7, "vol", false);
    let mut acc = ScrollAccumulator::new(UUID, 20.0, false);
    let mods = Modifiers {
        shift: true,
        ..Default::default()
    };
    let input = ScrollInput {
        inverted: true,
        modifiers: mods,
        ..precise(25.0)
    };
    assert_eq!(
        acc.feed(Some(&e), &input),
        Some(InputEvent::Scroll {
            monitor_uuid: UUID.into(),
            widget_id: 7,
            generation: 1,
            node_key: "vol".into(),
            steps: 1,
            inverted: true,
            modifiers: mods,
        })
    );
    let input = ScrollInput {
        inverted: false,
        ..precise(25.0)
    };
    assert!(matches!(
        acc.feed(Some(&e), &input),
        Some(InputEvent::Scroll {
            inverted: false,
            ..
        })
    ));
}

#[test]
fn momentum_is_ignored_by_default() {
    let e = scroll_entry(1, "ws", false);
    let mut acc = ScrollAccumulator::new(UUID, 20.0, false);
    let m = ScrollInput {
        momentum: true,
        phase: ScrollPhase::None,
        ..precise(100.0)
    };
    assert_eq!(steps(acc.feed(Some(&e), &m)), None);
    assert_eq!(acc.accumulated(), 0.0);
}

#[test]
fn momentum_forwarded_when_enabled_by_config_or_node() {
    let m = ScrollInput {
        momentum: true,
        phase: ScrollPhase::None,
        ..precise(45.0)
    };
    let plain = scroll_entry(1, "ws", false);
    let mut acc = ScrollAccumulator::new(UUID, 20.0, true);
    assert_eq!(steps(acc.feed(Some(&plain), &m)), Some(2));

    let opted_in = scroll_entry(2, "vol", true);
    let mut acc = ScrollAccumulator::new(UUID, 20.0, false);
    assert_eq!(steps(acc.feed(Some(&opted_in), &m)), Some(2));
}

#[test]
fn target_switch_and_phase_reset_the_accumulator() {
    let a = scroll_entry(1, "a", false);
    let b = scroll_entry(1, "b", false);
    let mut acc = ScrollAccumulator::new(UUID, 20.0, false);
    acc.feed(Some(&a), &precise(15.0));
    assert_eq!(steps(acc.feed(Some(&b), &precise(10.0))), None);
    assert!((acc.accumulated() - 10.0).abs() < 1e-9);

    // A new gesture starts from zero.
    let began = ScrollInput {
        phase: ScrollPhase::Began,
        ..precise(5.0)
    };
    acc.feed(Some(&b), &began);
    assert!((acc.accumulated() - 5.0).abs() < 1e-9);

    // The end of a gesture drops the remainder.
    let ended = ScrollInput {
        phase: ScrollPhase::Ended,
        ..precise(5.0)
    };
    assert_eq!(steps(acc.feed(Some(&b), &ended)), None);
    assert_eq!(acc.accumulated(), 0.0);

    // Leaving every scroll target resets too.
    acc.feed(Some(&b), &precise(15.0));
    assert_eq!(steps(acc.feed(None, &precise(15.0))), None);
    assert_eq!(acc.accumulated(), 0.0);
}

#[test]
fn wheel_ticks_are_integer_steps() {
    let e = scroll_entry(1, "ws", false);
    let mut acc = ScrollAccumulator::new(UUID, 20.0, false);
    let wheel = |dy: f64| ScrollInput {
        delta_y: dy,
        ..Default::default()
    };
    assert_eq!(steps(acc.feed(Some(&e), &wheel(0.1))), Some(1));
    assert_eq!(steps(acc.feed(Some(&e), &wheel(-0.3))), Some(-1));
    assert_eq!(steps(acc.feed(Some(&e), &wheel(1.0))), Some(1));
    assert_eq!(steps(acc.feed(Some(&e), &wheel(3.4))), Some(3));
    assert_eq!(steps(acc.feed(Some(&e), &wheel(0.0))), None);
}

#[test]
fn horizontal_delta_is_used_when_vertical_is_zero() {
    let e = scroll_entry(1, "ws", false);
    let mut acc = ScrollAccumulator::new(UUID, 20.0, false);
    let h = ScrollInput {
        delta_x: -25.0,
        ..precise(0.0)
    };
    assert_eq!(steps(acc.feed(Some(&e), &h)), Some(1));
}

#[test]
fn invalid_threshold_falls_back_to_default() {
    let mut acc = ScrollAccumulator::new(UUID, 0.0, false);
    assert_eq!(acc.threshold(), 20.0);
    acc.set_config(f64::NAN, false);
    assert_eq!(acc.threshold(), 20.0);
    acc.set_config(10.0, false);
    assert_eq!(acc.threshold(), 10.0);
}

#[test]
fn appkit_phases_map_to_scroll_phases() {
    assert_eq!(scroll_phase(NSEventPhase::None), ScrollPhase::None);
    assert_eq!(scroll_phase(NSEventPhase::Began), ScrollPhase::Began);
    assert_eq!(scroll_phase(NSEventPhase::MayBegin), ScrollPhase::Began);
    assert_eq!(scroll_phase(NSEventPhase::Changed), ScrollPhase::Changed);
    assert_eq!(scroll_phase(NSEventPhase::Stationary), ScrollPhase::Changed);
    assert_eq!(scroll_phase(NSEventPhase::Ended), ScrollPhase::Ended);
    assert_eq!(scroll_phase(NSEventPhase::Cancelled), ScrollPhase::Ended);
}

// ---------------------------------------------------------------------------
// Panel
// ---------------------------------------------------------------------------

#[test]
fn collection_behavior_is_fixed_and_never_moves_to_active_space() {
    let base = NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::Stationary
        | NSWindowCollectionBehavior::IgnoresCycle;
    let hidden = collection_behavior_for(true);
    assert_eq!(hidden, base);
    assert_eq!(hidden.0, 0x51);
    let shown = collection_behavior_for(false);
    assert_eq!(
        shown,
        base | NSWindowCollectionBehavior::FullScreenAuxiliary
    );
    assert_eq!(shown.0, 0x151);
    for b in [hidden, shown] {
        assert!(!b.contains(NSWindowCollectionBehavior::MoveToActiveSpace));
    }
}

fn fade_config() -> BarConfig {
    BarConfig {
        fade_on_menubar_hover: true,
        anchor: BarAnchor::Screen,
        level: BarLevel::BelowMenubar,
        position: BarPosition::Top,
        ..Default::default()
    }
}

#[test]
fn fade_applies_only_to_a_top_screen_bar_below_the_menu_bar() {
    assert!(fade_applies(&fade_config()));
    assert!(!fade_applies(&BarConfig {
        fade_on_menubar_hover: false,
        ..fade_config()
    }));
    assert!(!fade_applies(&BarConfig {
        anchor: BarAnchor::Visible,
        ..fade_config()
    }));
    assert!(!fade_applies(&BarConfig {
        level: BarLevel::Status,
        ..fade_config()
    }));
    assert!(!fade_applies(&BarConfig {
        position: BarPosition::Bottom,
        ..fade_config()
    }));
}

#[test]
fn menubar_fade_hysteresis() {
    let screen = Rect::new(0.0, 0.0, 3440.0, 1440.0);
    let panel = Rect::new(8.0, 4.0, 3424.0, 32.0);
    let mut f = MenubarFade::default();

    assert_eq!(f.update(true, Some((100.0, 10.0)), screen, panel), None);
    assert_eq!(
        f.update(true, Some((100.0, 2.0)), screen, panel),
        Some(true)
    );
    assert!(f.is_faded());
    // Stays faded while the pointer is within the menu bar / panel band.
    assert_eq!(f.update(true, Some((100.0, 30.0)), screen, panel), None);
    assert_eq!(f.update(true, Some((100.0, 36.0)), screen, panel), None);
    assert_eq!(
        f.update(true, Some((100.0, 37.0)), screen, panel),
        Some(false)
    );

    // Another screen or a disabled config restores the bar.
    f.update(true, Some((100.0, 0.0)), screen, panel);
    assert_eq!(
        f.update(true, Some((4000.0, 0.0)), screen, panel),
        Some(false)
    );
    f.update(true, Some((100.0, 0.0)), screen, panel);
    assert_eq!(
        f.update(false, Some((100.0, 0.0)), screen, panel),
        Some(false)
    );
    assert_eq!(f.update(true, None, screen, panel), None);
}

#[test]
fn menubar_fade_on_a_secondary_screen_uses_its_own_top() {
    let screen = Rect::new(978.0, 1440.0, 1800.0, 1169.0);
    let panel = Rect::new(986.0, 1444.0, 1784.0, 32.0);
    let mut f = MenubarFade::default();
    assert_eq!(
        f.update(true, Some((1000.0, 1441.0)), screen, panel),
        Some(true)
    );
    assert_eq!(
        f.update(true, Some((1000.0, 1500.0)), screen, panel),
        Some(false)
    );
}

// ---------------------------------------------------------------------------
// Fitts band window
// ---------------------------------------------------------------------------

fn clickable_entry(rect: Rect) -> HitEntry {
    entry(
        1,
        "btn",
        rect,
        InteractiveFlags {
            click: true,
            ..Default::default()
        },
        false,
    )
}

#[test]
fn window_grows_over_a_top_fitts_band() {
    let panel = Rect::new(8.0, 4.0, 400.0, 32.0);
    let band = FittsBand {
        edge: FittsEdge::Top,
        band: 4.0,
    };
    let (window, offset_y) = window_frame_for_fitts(panel, Some(band));
    assert_eq!(window, Rect::new(8.0, 0.0, 400.0, 36.0));
    assert_eq!(offset_y, 4.0);

    // Window-local flipped Y → bar-local Y = window Y - offset_y.
    let hm = HitMap::new(
        vec![clickable_entry(Rect::new(0.0, 8.0, 20.0, 16.0))],
        (400.0, 32.0),
        Some(band),
    );
    let view_y = |window_y: f64| window_y - offset_y;
    // The topmost window row (the screen edge) is in the band and hits.
    assert_eq!(view_y(0.0), -4.0);
    assert!(
        hm.hit_click(5.0, view_y(0.0), crate::model::ClickButton::Left)
            .is_some()
    );
    // The panel's own rows are unchanged.
    assert!(
        hm.hit_click(5.0, view_y(4.0 + 10.0), crate::model::ClickButton::Left)
            .is_some()
    );
    assert!(
        hm.hit_click(5.0, view_y(35.9), crate::model::ClickButton::Left)
            .is_none()
    );
}

#[test]
fn window_grows_over_a_bottom_fitts_band() {
    let panel = Rect::new(0.0, 1080.0 - 3.0 - 32.0, 400.0, 32.0);
    let band = FittsBand {
        edge: FittsEdge::Bottom,
        band: 3.0,
    };
    let (window, origin_y) = window_frame_for_fitts(panel, Some(band));
    assert_eq!(window, Rect::new(0.0, panel.y, 400.0, 35.0));
    assert_eq!(window.bottom(), 1080.0);
    assert_eq!(origin_y, 0.0);
    let hm = HitMap::new(
        vec![clickable_entry(Rect::new(0.0, 8.0, 20.0, 16.0))],
        (400.0, 32.0),
        Some(band),
    );
    assert!(
        hm.hit_click(5.0, 34.5, crate::model::ClickButton::Left)
            .is_some()
    );
}

#[test]
fn window_matches_the_panel_without_a_band() {
    let panel = Rect::new(8.0, 28.0, 400.0, 32.0);
    assert_eq!(window_frame_for_fitts(panel, None), (panel, 0.0));
    let flush = FittsBand {
        edge: FittsEdge::Top,
        band: 0.0,
    };
    assert_eq!(window_frame_for_fitts(panel, Some(flush)), (panel, 0.0));
}

#[test]
fn retest_uses_the_refreshed_pointer() {
    let a = Rect::new(0.0, 0.0, 100.0, 32.0);
    let b = Rect::new(100.0, 0.0, 100.0, 32.0);
    let m = map(vec![
        entry(1, "a", a, hover_flags(), false),
        entry(2, "b", b, hover_flags(), false),
    ]);
    let mut t = HoverTracker::new(UUID);
    t.on_pointer_move(50.0, 10.0, &m);
    assert_eq!(t.hovered_node(), Some((1, "a".into())));
    // The panel moved under a stationary pointer: it is now over "b".
    t.set_pointer(Some((150.0, 10.0)));
    let d = t.retest(&m);
    assert_eq!(d.events, vec![hover(1, "a", false), hover(2, "b", true)]);
    // Moved out from under the pointer entirely.
    t.set_pointer(None);
    let d = t.retest(&m);
    assert_eq!(d.events, vec![hover(2, "b", false)]);
    assert_eq!(t.hovered_node(), None);
}

#[test]
fn pointer_monitor_follows_drags_too() {
    let mask = pointer_event_mask();
    for m in [
        NSEventMask::MouseMoved,
        NSEventMask::LeftMouseDragged,
        NSEventMask::RightMouseDragged,
        NSEventMask::OtherMouseDragged,
    ] {
        assert!(mask.contains(m));
    }
}
