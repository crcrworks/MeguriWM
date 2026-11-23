use meguri_ipc::ReserveAnchor;

use super::*;
use crate::model::{ClickButton, Edges, NotchMode};

/// 7pt per char, `"…"` is 7pt, line box `size * 4/3` with the baseline at `size`.
struct FakeMeasurer {
    calls: usize,
}

impl Measurer for FakeMeasurer {
    fn measure_text(&mut self, text: &str, font: &FontSpec, _scale: f64) -> TextMetrics {
        self.calls += 1;
        let size = f64::from(font.size);
        TextMetrics {
            width: 7.0 * text.chars().count() as f64,
            line_height: (size * 4.0 / 3.0).round(),
            baseline: size,
        }
    }

    fn measure_ellipsis(&mut self, _font: &FontSpec, _scale: f64) -> f64 {
        7.0
    }

    /// `sf:wide` is twice as wide as tall, like `battery.100`.
    fn measure_icon(
        &mut self,
        source: &IconSource,
        size: f64,
        _weight: FontWeight,
        _scale: f64,
    ) -> (f64, f64) {
        match source {
            IconSource::SfSymbol(name) if name == "wide" => (size * 2.0, size),
            _ => (size, size),
        }
    }
}

fn fake() -> FakeMeasurer {
    FakeMeasurer { calls: 0 }
}

fn plain_monitor() -> MonitorInfo {
    MonitorInfo {
        uuid: "PLAIN".into(),
        display_id: 1,
        name: "Plain".into(),
        bounds: Rect::new(0.0, 0.0, 1920.0, 1080.0),
        visible: Rect::new(0.0, 24.0, 1920.0, 1056.0),
        scale: 2.0,
        primary: true,
        safe_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        notch: None,
    }
}

/// 14" MacBook-like: notch spans display-local x 660..852.
fn notched_monitor() -> MonitorInfo {
    MonitorInfo {
        uuid: "NOTCH".into(),
        display_id: 2,
        name: "Built-in".into(),
        bounds: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        primary: true,
        safe_top: 38.0,
        aux_top_left_width: 660.0,
        aux_top_right_width: 660.0,
        notch: MonitorInfo::compute_notch(1512.0, 38.0, 660.0, 660.0),
    }
}

/// A second display placed right of the primary, to exercise global X.
fn notched_offset_monitor() -> MonitorInfo {
    let mut m = notched_monitor();
    m.bounds.x = 1920.0;
    m.visible.x = 1920.0;
    m
}

fn screen_config() -> BarConfig {
    BarConfig {
        anchor: BarAnchor::Screen,
        ..BarConfig::default()
    }
}

fn font(size: f32) -> FontSpec {
    FontSpec {
        size,
        ..FontSpec::default()
    }
}

fn text(id: u64, key: &str, content: &str, ellipsis: bool) -> UiNode {
    UiNode::text(id, 1, key, content, font(12.0), ellipsis)
}

fn row(id: u64, key: &str, children: Vec<UiNode>) -> UiNode {
    UiNode::container(id, 1, key, children)
}

fn clickable(mut n: UiNode) -> UiNode {
    n.interactive.click = true;
    n
}

fn with_layout(mut n: UiNode, f: impl FnOnce(&mut LayoutProps)) -> UiNode {
    f(&mut n.layout);
    n
}

fn slots(left: Option<UiNode>, center: Option<UiNode>, right: Option<UiNode>) -> MonitorRoot {
    MonitorRoot::Slots {
        left: left.map(Box::new),
        center: center.map(Box::new),
        right: right.map(Box::new),
    }
}

fn node<'a>(l: &'a ComputedLayout, key: &str) -> &'a LayoutNode {
    l.nodes
        .iter()
        .find(|n| n.key == key)
        .unwrap_or_else(|| panic!("no node {key}"))
}

fn has_node(l: &ComputedLayout, key: &str) -> bool {
    l.nodes.iter().any(|n| n.key == key)
}

fn layout(root: &MonitorRoot, m: &MonitorInfo, c: &BarConfig) -> ComputedLayout {
    compute_layout(root, m, c, &mut fake())
}

// ---------------------------------------------------------------------------
// Placement & reserve
// ---------------------------------------------------------------------------

#[test]
fn panel_frame_visible_and_screen_anchors() {
    let m = plain_monitor();
    let c = BarConfig::default();
    assert_eq!(panel_frame(&m, &c), Rect::new(8.0, 28.0, 1904.0, 32.0));
    assert_eq!(
        panel_frame(&m, &screen_config()),
        Rect::new(8.0, 4.0, 1904.0, 32.0)
    );

    let bottom = BarConfig {
        position: BarPosition::Bottom,
        margin: Edges {
            top: 2.0,
            right: 0.0,
            bottom: 6.0,
            left: 0.0,
        },
        ..BarConfig::default()
    };
    assert_eq!(
        panel_frame(&m, &bottom),
        Rect::new(0.0, 1080.0 - 6.0 - 32.0, 1920.0, 32.0)
    );
}

#[test]
fn panel_frame_width_never_negative() {
    let mut c = BarConfig::default();
    c.margin.left = 1500.0;
    c.margin.right = 1500.0;
    assert_eq!(panel_frame(&plain_monitor(), &c).w, 0.0);
}

#[test]
fn notch_split_span_ignores_panel_margins() {
    for m in [notched_monitor(), notched_offset_monitor()] {
        let mut c = screen_config();
        c.margin.left = 20.0;
        c.margin.right = 4.0;
        let panel = panel_frame(&m, &c);
        assert_eq!(panel.x, m.bounds.x + 20.0);
        let (x0, x1) = panel_local_notch(&m, panel, &c).unwrap();
        // Global notch edges stay exactly at the aux-area boundaries.
        assert_eq!(panel.x + x0, m.bounds.x + 660.0);
        assert_eq!(panel.x + x1, m.bounds.x + 852.0);
    }
}

#[test]
fn notch_only_applies_when_panel_overlaps_it() {
    let m = notched_monitor();
    // Visible anchor sits under the menu bar, below the notch band.
    let c = BarConfig::default();
    let panel = panel_frame(&m, &c);
    assert_eq!(panel.y, 42.0);
    assert_eq!(panel_local_notch(&m, panel, &c), None);

    let bottom = BarConfig {
        position: BarPosition::Bottom,
        ..screen_config()
    };
    let panel = panel_frame(&m, &bottom);
    assert_eq!(panel_local_notch(&m, panel, &bottom), None);

    let plain = plain_monitor();
    let c = screen_config();
    assert_eq!(panel_local_notch(&plain, panel_frame(&plain, &c), &c), None);
}

#[test]
fn notch_below_pushes_panel_under_the_notch() {
    let m = notched_monitor();
    let c = BarConfig {
        notch_mode: NotchMode::Below,
        ..screen_config()
    };
    let panel = panel_frame(&m, &c);
    assert_eq!(panel, Rect::new(8.0, 38.0 + 4.0, 1496.0, 32.0));
    assert_eq!(panel_local_notch(&m, panel, &c), None);

    let r = reserve_entry(&m, &c).unwrap();
    assert_eq!(r.anchor, ReserveAnchor::Bounds);
    // safe_top + margin.top + height + margin.bottom
    assert_eq!(r.insets.top, 38.0 + 4.0 + 32.0);
}

#[test]
fn notch_below_moves_continuously_with_margin_top() {
    let m = notched_monitor();
    let ys: Vec<f64> = [0.0, 10.0, 37.0, 38.0, 39.0, 60.0]
        .into_iter()
        .map(|top| {
            let mut c = BarConfig {
                notch_mode: NotchMode::Below,
                ..screen_config()
            };
            c.margin.top = top;
            panel_frame(&m, &c).y
        })
        .collect();
    assert_eq!(ys, vec![38.0, 48.0, 75.0, 76.0, 77.0, 98.0]);

    // Visible anchor already starts under the notch band: plain margin.
    let mut c = BarConfig {
        notch_mode: NotchMode::Below,
        ..BarConfig::default()
    };
    c.margin.top = 4.0;
    assert_eq!(panel_frame(&m, &c).y, 38.0 + 4.0);
    // No notch: unchanged.
    let mut c = BarConfig {
        notch_mode: NotchMode::Below,
        ..screen_config()
    };
    c.margin.top = 4.0;
    assert_eq!(panel_frame(&plain_monitor(), &c).y, 4.0);
}

#[test]
fn notch_ignore_lays_out_full_width() {
    let m = notched_monitor();
    let c = BarConfig {
        notch_mode: NotchMode::Ignore,
        ..screen_config()
    };
    let panel = panel_frame(&m, &c);
    assert_eq!(panel, Rect::new(8.0, 4.0, 1496.0, 32.0));
    assert_eq!(panel_local_notch(&m, panel, &c), None);
    let l = layout(
        &slots(None, Some(text(1, "c", "center", false)), None),
        &m,
        &c,
    );
    assert_eq!(l.notch, None);
    let c_node = node(&l, "c");
    assert_eq!(c_node.frame.x + c_node.frame.w / 2.0, 1496.0 / 2.0);
}

#[test]
fn reserve_entries_per_anchor() {
    let m = plain_monitor();
    let r = reserve_entry(&m, &BarConfig::default()).unwrap();
    assert_eq!(r.monitor, "PLAIN");
    assert_eq!(r.anchor, ReserveAnchor::Visible);
    assert_eq!(
        (r.insets.top, r.insets.bottom, r.insets.left, r.insets.right),
        (4.0 + 32.0, 0.0, 0.0, 0.0)
    );

    let r = reserve_entry(&m, &screen_config()).unwrap();
    assert_eq!(r.anchor, ReserveAnchor::Bounds);
    assert_eq!(r.insets.top, 36.0);

    let bottom = BarConfig {
        position: BarPosition::Bottom,
        margin: Edges {
            top: 2.0,
            right: 0.0,
            bottom: 6.0,
            left: 0.0,
        },
        ..BarConfig::default()
    };
    let r = reserve_entry(&m, &bottom).unwrap();
    assert_eq!((r.insets.top, r.insets.bottom), (0.0, 6.0 + 32.0 + 2.0));
    let r = reserve_entry(
        &m,
        &BarConfig {
            anchor: BarAnchor::Screen,
            ..bottom.clone()
        },
    )
    .unwrap();
    assert_eq!(r.anchor, ReserveAnchor::Bounds);
    assert_eq!(r.insets.bottom, 40.0);

    let off = BarConfig {
        reserve: false,
        ..BarConfig::default()
    };
    assert!(reserve_entry(&m, &off).is_none());

    let all = build_reserve_entries(&[plain_monitor(), notched_monitor()], &screen_config());
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].monitor, "NOTCH");
    assert!(build_reserve_entries(&[plain_monitor()], &off).is_empty());
}

// ---------------------------------------------------------------------------
// Flexbox
// ---------------------------------------------------------------------------

#[test]
fn three_slots_keep_center_centered_and_sides_shrink() {
    let m = plain_monitor();
    let c = screen_config();
    let long = "x".repeat(200); // 1400pt, wider than a side
    let root = slots(
        Some(text(1, "l", &long, true)),
        Some(text(2, "c", "clock 12:00", false)),
        Some(text(3, "r", "r", false)),
    );
    let l = layout(&root, &m, &c);
    assert_eq!(l.local_size, (1904.0, 32.0));
    let center = node(&l, "c");
    assert_eq!(center.frame.w, 77.0);
    // Integer-pt rounding may move an odd-width center by half a point.
    assert!((center.frame.x + center.frame.w / 2.0 - 1904.0 / 2.0).abs() <= 0.5);

    let side: f64 = (1904.0 - 77.0) / 2.0;
    let left = node(&l, "l");
    assert_eq!(left.frame.x, 0.0);
    assert!(left.frame.right() <= side.ceil(), "{:?}", left.frame);
    assert!(left.truncated);
    assert!(left.clip_rect.right() <= side.ceil());

    let right = node(&l, "r");
    assert_eq!(right.frame.right(), 1904.0);
    assert!(!right.truncated);
}

#[test]
fn center_slot_shrinks_when_panel_is_narrow() {
    let mut m = plain_monitor();
    m.bounds.w = 100.0;
    let c = BarConfig {
        margin: Edges::ZERO,
        ..screen_config()
    };
    let root = slots(None, Some(text(2, "c", &"y".repeat(40), true)), None);
    let l = layout(&root, &m, &c);
    let center = node(&l, "c");
    assert_eq!(center.frame.w, 100.0);
    assert!(center.truncated);
}

#[test]
fn ellipsis_text_shrinks_to_ellipsis_instead_of_overflowing() {
    let m = plain_monitor();
    let c = screen_config();
    let make = |w: f64| {
        MonitorRoot::Custom(Box::new(with_layout(
            row(10, "row", vec![text(1, "t", "abcdefghij", true)]),
            |p| p.width = Some(w),
        )))
    };
    let l = layout(&make(30.0), &m, &c);
    let t = node(&l, "t");
    assert_eq!(t.frame.w, 30.0);
    assert!(t.truncated);
    assert!(matches!(
        t.content,
        LayoutContent::Text { text_width, .. } if text_width == 70.0
    ));

    // Narrower than "…": the floor is the ellipsis glyph, never zero.
    let l = layout(&make(3.0), &m, &c);
    assert_eq!(node(&l, "t").frame.w, 7.0);

    // Plenty of room: untouched.
    let l = layout(&make(200.0), &m, &c);
    let t = node(&l, "t");
    assert_eq!(t.frame.w, 70.0);
    assert!(!t.truncated);
}

#[test]
fn ellipsis_pulls_its_pill_in_with_it() {
    let m = plain_monitor();
    let c = screen_config();
    let pill = with_layout(
        row(5, "pill", vec![text(1, "t", &"z".repeat(30), true)]),
        |p| {
            p.padding = Edges::xy(6.0, 2.0);
        },
    );
    let root = MonitorRoot::Custom(Box::new(with_layout(row(10, "row", vec![pill]), |p| {
        p.width = Some(100.0);
    })));
    let l = layout(&root, &m, &c);
    let pill = node(&l, "pill");
    assert_eq!(pill.frame.w, 100.0);
    let t = node(&l, "t");
    assert_eq!(t.frame.w, 88.0);
    assert!(t.truncated);
}

#[test]
fn non_ellipsis_text_overflows_and_is_clipped_by_slot() {
    let mut m = plain_monitor();
    m.bounds.w = 100.0;
    let c = BarConfig {
        margin: Edges::ZERO,
        ..screen_config()
    };
    let root = slots(Some(text(1, "l", &"w".repeat(20), false)), None, None);
    let l = layout(&root, &m, &c);
    let t = node(&l, "l");
    assert_eq!(t.frame.w, 140.0);
    assert!(!t.truncated);
    assert_eq!(t.clip_rect, Rect::new(0.0, 0.0, 50.0, 32.0));
}

#[test]
fn baselines_align_text_of_different_sizes() {
    let m = plain_monitor();
    let c = screen_config();
    let mut big = text(2, "big", "Big", false);
    if let NodeKind::Text { font, .. } = &mut big.kind {
        *font = self::font(24.0);
    }
    let mut small = text(1, "small", "small", false);
    small.layout.padding.top = 3.0;
    let r = with_layout(row(10, "row", vec![small, big]), |p| {
        p.align_items = Some(AlignItems::Baseline);
    });
    let l = layout(&MonitorRoot::Custom(Box::new(r)), &m, &c);
    let s = node(&l, "small");
    let b = node(&l, "big");
    assert_eq!(s.baseline, Some(3.0 + 12.0));
    assert_eq!(b.baseline, Some(24.0));
    assert_eq!(
        s.frame.y + s.baseline.unwrap(),
        b.frame.y + b.baseline.unwrap()
    );
    // Line box height comes from font metrics, not content.
    assert_eq!(b.frame.h, 32.0);
    assert_eq!(s.frame.h, 16.0 + 3.0);
}

#[test]
fn text_is_measured_once_per_node() {
    let m = notched_monitor();
    let c = screen_config();
    let root = slots(
        Some(row(
            10,
            "l",
            vec![text(1, "a", "aaa", true), text(2, "b", "bbb", false)],
        )),
        None,
        Some(text(3, "r", "r", false)),
    );
    let mut f = fake();
    let _ = compute_layout(&root, &m, &c, &mut f);
    assert_eq!(f.calls, 3);
}

// ---------------------------------------------------------------------------
// Notch split layouts
// ---------------------------------------------------------------------------

fn split_root(center: Option<UiNode>) -> MonitorRoot {
    slots(
        Some(row(10, "left", vec![text(1, "lt", &"L".repeat(150), true)])),
        center,
        Some(row(
            20,
            "right",
            vec![text(2, "rt", &"R".repeat(150), true)],
        )),
    )
}

#[test]
fn notch_split_slots_never_enter_the_notch() {
    let m = notched_monitor();
    let mut c = screen_config();
    c.margin.left = 20.0;
    c.margin.right = 4.0;
    let l = layout(&split_root(None), &m, &c);
    let (x0, x1) = l.notch.unwrap();
    assert_eq!((x0, x1), (640.0, 832.0));

    let left = node(&l, "left");
    assert_eq!(left.frame.x, 0.0);
    assert!(left.frame.right() <= x0);
    let lt = node(&l, "lt");
    assert!(lt.truncated);
    assert!(lt.clip_rect.right() <= x0);

    let right = node(&l, "right");
    assert!(right.frame.x >= x1);
    assert_eq!(right.frame.right(), l.local_size.0);
    assert!(node(&l, "rt").clip_rect.x >= x1);
}

#[test]
fn notch_center_hide_left_right() {
    let m = notched_monitor();
    let center = || Some(text(30, "c", "ctr", false));

    let c = screen_config();
    let l = layout(&split_root(center()), &m, &c);
    assert!(!has_node(&l, "c"));

    let c = BarConfig {
        notch_center: NotchCenter::Left,
        ..screen_config()
    };
    let l = layout(&split_root(center()), &m, &c);
    let (x0, x1) = l.notch.unwrap();
    let ctr = node(&l, "c");
    assert!(ctr.frame.x >= node(&l, "left").frame.right());
    assert!(ctr.frame.right() <= x0);
    // Appended after `left`, so the left items shrank to make room.
    assert!(node(&l, "lt").frame.right() <= ctr.frame.x);

    let c = BarConfig {
        notch_center: NotchCenter::Right,
        ..screen_config()
    };
    let l = layout(&split_root(center()), &m, &c);
    let ctr = node(&l, "c");
    assert_eq!(ctr.frame.x, x1);
    assert!(ctr.frame.right() <= node(&l, "right").frame.x);
}

#[test]
fn custom_row_bar_notch_placeholder_takes_notch_width() {
    let make = || {
        MonitorRoot::Custom(Box::new(row(
            10,
            "row",
            vec![
                with_layout(text(1, "a", "a", false), |p| p.width = Some(100.0)),
                UiNode {
                    kind: NodeKind::Notch,
                    ..UiNode::container(0, 1, "notch", vec![])
                },
                text(2, "b", "bbb", false),
            ],
        )))
    };
    let c = screen_config();
    let l = layout(&make(), &notched_monitor(), &c);
    // Panel starts at x = 8: the notch spans panel-local 652..844 whatever
    // the width of the items before it.
    assert_eq!(l.notch, Some((652.0, 844.0)));
    assert_eq!(node(&l, "a").frame.x, 0.0);
    assert_eq!(node(&l, "b").frame.x, 844.0);
    assert!(!has_node(&l, "notch"));
    assert_eq!(node(&l, "row").frame, Rect::new(0.0, 0.0, 1496.0, 32.0));

    let l = layout(&make(), &plain_monitor(), &c);
    assert_eq!(node(&l, "b").frame.x, 100.0);
}

#[test]
fn custom_row_bar_notch_aligns_under_asymmetric_margins_and_padding() {
    let notch = || UiNode {
        kind: NodeKind::Notch,
        ..UiNode::container(0, 1, "notch", vec![])
    };
    let root = MonitorRoot::Custom(Box::new(with_layout(
        row(
            10,
            "row",
            vec![
                text(1, "a", "aa", false),
                UiNode {
                    kind: NodeKind::Spacer,
                    ..UiNode::container(3, 1, "fill", vec![])
                },
                notch(),
                text(2, "b", "b", false),
                // Far too wide for the right side: clipped, not pushed.
                with_layout(text(4, "huge", "h", false), |p| p.width = Some(2000.0)),
            ],
        ),
        |p| {
            p.padding.left = 6.0;
            p.padding.right = 2.0;
            p.gap = 4.0;
        },
    )));
    let mut c = screen_config();
    c.margin.left = 40.0;
    c.margin.right = 2.0;
    let m = notched_monitor();
    let l = layout(&root, &m, &c);
    let panel = l.panel_frame;
    let (x0, x1) = l.notch.unwrap();
    assert_eq!(panel.x + x0, 660.0);
    assert_eq!(panel.x + x1, 852.0);
    // `a` hugs the padding; the spacer fills up to the gap before the notch.
    assert_eq!(node(&l, "a").frame.x, 6.0);
    let fill = node(&l, "fill").frame;
    assert_eq!(fill.right(), x0 - 4.0);
    // `b` starts one gap after the notch.
    assert_eq!(node(&l, "b").frame.x, x1 + 4.0);
    let huge = node(&l, "huge");
    assert!(huge.clip_rect.right() <= panel.w - 2.0 + 1e-9);
    // Parents are the user nodes, not the synthetic wrappers.
    let row_index = l.nodes.iter().position(|n| n.key == "row").unwrap();
    assert_eq!(node(&l, "a").parent, Some(row_index));
    assert_eq!(node(&l, "b").parent, Some(row_index));
}

#[test]
fn layout_nodes_record_their_real_parent() {
    let inner = with_layout(
        row(
            2,
            "inner",
            vec![with_layout(text(3, "leaf", "overflowing", false), |p| {
                p.width = Some(300.0)
            })],
        ),
        |p| p.width = Some(40.0),
    );
    let root = MonitorRoot::Custom(Box::new(row(1, "outer", vec![inner])));
    let l = layout(&root, &plain_monitor(), &screen_config());
    let idx = |k: &str| l.nodes.iter().position(|n| n.key == k).unwrap();
    assert_eq!(node(&l, "outer").parent, None);
    assert_eq!(node(&l, "inner").parent, Some(idx("outer")));
    // The leaf overflows `inner` and is still its child.
    let leaf = node(&l, "leaf");
    assert!(leaf.frame.w > node(&l, "inner").frame.w);
    assert_eq!(leaf.parent, Some(idx("inner")));

    // Slot wrappers are synthetic: a slot root has no parent.
    let l = layout(
        &slots(
            Some(row(5, "left", vec![text(6, "t", "t", false)])),
            None,
            None,
        ),
        &plain_monitor(),
        &screen_config(),
    );
    assert_eq!(node(&l, "left").parent, None);
    assert_eq!(node(&l, "t").parent, Some(0));
}

#[test]
fn icons_take_the_measured_box() {
    let icon = |key: &str, name: &str| UiNode {
        kind: NodeKind::Icon {
            source: IconSource::SfSymbol(name.into()),
            size: 14.0,
            weight: FontWeight::Regular,
        },
        ..UiNode::container(1, 1, key, vec![])
    };
    let root = MonitorRoot::Custom(Box::new(row(
        10,
        "row",
        vec![icon("w", "wide"), icon("s", "square")],
    )));
    let l = layout(&root, &plain_monitor(), &screen_config());
    assert_eq!(node(&l, "w").frame.w, 28.0);
    assert_eq!(node(&l, "w").frame.h, 14.0);
    assert_eq!(node(&l, "s").frame.x, 28.0);
    assert_eq!(node(&l, "s").frame.w, 14.0);
}

// ---------------------------------------------------------------------------
// Priority collapsing
// ---------------------------------------------------------------------------

fn prio(n: UiNode, p: i32) -> UiNode {
    with_layout(n, |l| l.priority = p)
}

#[test]
fn priority_collapses_low_items_in_narrow_notch_slot() {
    let m = notched_monitor();
    let c = BarConfig {
        margin: Edges::ZERO,
        ..screen_config()
    };
    // Left slot is 660pt; items total 840pt.
    let items = vec![
        prio(text(1, "keep", &"A".repeat(40), false), 1),
        prio(text(2, "mid", &"B".repeat(40), false), 0),
        prio(text(3, "drop", &"C".repeat(40), false), -1),
    ];
    let root = slots(Some(row(10, "left", items)), None, None);
    let l = layout(&root, &m, &c);
    assert!(has_node(&l, "keep"));
    assert!(has_node(&l, "mid"));
    assert!(!has_node(&l, "drop"));

    // Even narrower: two must go, lowest first.
    let items = vec![
        prio(text(1, "keep", &"A".repeat(60), false), 1),
        prio(text(2, "mid", &"B".repeat(40), false), 0),
        prio(text(3, "drop", &"C".repeat(40), false), -1),
    ];
    let l = layout(&slots(Some(row(10, "left", items)), None, None), &m, &c);
    assert!(has_node(&l, "keep"));
    assert!(!has_node(&l, "mid"));
    assert!(!has_node(&l, "drop"));
}

#[test]
fn equal_priorities_never_collapse_and_fitting_slots_keep_everything() {
    let m = notched_monitor();
    let c = BarConfig {
        margin: Edges::ZERO,
        ..screen_config()
    };
    let items = vec![
        text(1, "a", &"A".repeat(60), false),
        text(2, "b", &"B".repeat(60), false),
    ];
    let l = layout(&slots(Some(row(10, "left", items)), None, None), &m, &c);
    assert!(has_node(&l, "a") && has_node(&l, "b"));

    let items = vec![
        prio(text(1, "a", "A", false), 1),
        prio(text(2, "b", "B", false), -1),
    ];
    let l = layout(&slots(Some(row(10, "left", items)), None, None), &m, &c);
    assert!(has_node(&l, "a") && has_node(&l, "b"));
}

#[test]
fn priority_collapse_in_normal_side_slot_accounts_for_center() {
    let mut m = plain_monitor();
    m.bounds.w = 400.0;
    let c = BarConfig {
        margin: Edges::ZERO,
        ..screen_config()
    };
    // Center 140 → sides get 130 each; left items 70 + 70 = 140.
    let items = vec![
        prio(text(1, "keep", &"A".repeat(10), false), 0),
        prio(text(2, "drop", &"B".repeat(10), false), -1),
    ];
    let root = slots(
        Some(row(10, "left", items)),
        Some(text(3, "c", &"C".repeat(20), false)),
        None,
    );
    let l = layout(&root, &m, &c);
    assert!(has_node(&l, "keep"));
    assert!(!has_node(&l, "drop"));
}

// ---------------------------------------------------------------------------
// HitMap
// ---------------------------------------------------------------------------

#[test]
fn hit_map_prefers_frontmost_nested_entry() {
    let m = plain_monitor();
    let c = BarConfig {
        margin: Edges::ZERO,
        ..BarConfig::default()
    };
    let mut pill = with_layout(
        row(5, "pill", vec![clickable(text(1, "child", "child", false))]),
        |p| p.padding = Edges::xy(10.0, 0.0),
    );
    pill.interactive.click = true;
    pill.interactive.scroll = true;
    pill.hover_style = Some(VisualStyle::default());
    let root = MonitorRoot::Custom(Box::new(row(10, "row", vec![pill])));
    let l = layout(&root, &m, &c);
    let child = node(&l, "child").frame;
    let (cx, cy) = (child.x + 2.0, child.y + 2.0);

    let hm = &l.hit_map;
    assert_eq!(hm.entries().len(), 2);
    assert_eq!(hm.entries()[0].node_key, "pill");
    assert_eq!(
        hm.hit_click(cx, cy, ClickButton::Left).unwrap().node_key,
        "child"
    );
    // Child has no scroll / hover: the pill behind it answers.
    assert_eq!(hm.hit_scroll(cx, cy).unwrap().node_key, "pill");
    let hov = hm.hit_hover(cx, cy).unwrap();
    assert_eq!(hov.node_key, "pill");
    assert!(hov.has_hover_style);
    assert!(hm.hit_click(cx, cy, ClickButton::Right).is_none());
    // Pill padding.
    assert_eq!(
        hm.hit_click(3.0, cy, ClickButton::Left).unwrap().node_key,
        "pill"
    );
    // Outside everything.
    assert!(hm.hit_click(500.0, cy, ClickButton::Left).is_none());
}

#[test]
fn hit_map_clips_to_overflow_hidden_ancestors() {
    let m = plain_monitor();
    let c = BarConfig {
        margin: Edges::ZERO,
        ..BarConfig::default()
    };
    let clipper = with_layout(
        row(
            5,
            "clip",
            vec![clickable(text(1, "wide", &"w".repeat(20), false))],
        ),
        |p| {
            p.width = Some(50.0);
            p.overflow_hidden = true;
        },
    );
    let root = MonitorRoot::Custom(Box::new(row(10, "row", vec![clipper])));
    let l = layout(&root, &m, &c);
    let wide = node(&l, "wide");
    assert_eq!(wide.frame.w, 140.0);
    assert_eq!(wide.clip_rect.right(), 50.0);
    let entry = &l.hit_map.entries()[0];
    assert_eq!(entry.visible_rect.w, 50.0);
    let y = wide.frame.y + 1.0;
    assert!(l.hit_map.hit_click(30.0, y, ClickButton::Left).is_some());
    assert!(l.hit_map.hit_click(70.0, y, ClickButton::Left).is_none());

    // Fully clipped entries are dropped.
    let hidden = with_layout(
        row(
            5,
            "clip",
            vec![
                with_layout(text(2, "spacer", "", false), |p| p.width = Some(60.0)),
                clickable(text(1, "gone", "gone", false)),
            ],
        ),
        |p| {
            p.width = Some(50.0);
            p.overflow_hidden = true;
        },
    );
    let l = layout(
        &MonitorRoot::Custom(Box::new(row(10, "row", vec![hidden]))),
        &m,
        &c,
    );
    assert!(l.hit_map.entries().is_empty());
}

#[test]
fn fitts_extends_top_items_to_the_screen_edge() {
    let m = plain_monitor();
    let c = screen_config(); // panel.y = 4 = margin.top
    let item = with_layout(clickable(text(1, "ws", "1", false)), |p| {
        p.width = Some(20.0);
    });
    let root = MonitorRoot::Custom(Box::new(row(10, "row", vec![item])));
    let l = layout(&root, &m, &c);
    let ws = node(&l, "ws").frame;
    assert_eq!(ws.y, 8.0);
    let hm = &l.hit_map;
    assert_eq!(
        hm.fitts(),
        Some(FittsBand {
            edge: FittsEdge::Top,
            band: 4.0
        })
    );
    assert_eq!(
        hm.entries()[0].rect,
        Rect::new(ws.x, 0.0, ws.w, ws.bottom())
    );
    // Inside the panel above the item, and in the margin band above the panel.
    assert!(hm.hit_click(5.0, 2.0, ClickButton::Left).is_some());
    assert!(hm.hit_click(5.0, -4.0, ClickButton::Left).is_some());
    assert!(hm.hit_click(5.0, -4.5, ClickButton::Left).is_none());
    // The bottom edge does not face the screen edge.
    assert!(hm.hit_click(5.0, 31.0, ClickButton::Left).is_none());
    assert!(hm.hit_click(5.0, 32.5, ClickButton::Left).is_none());
}

#[test]
fn fitts_extension_stops_at_a_stacked_neighbour() {
    let m = plain_monitor();
    let c = screen_config();
    let col = with_layout(
        row(
            5,
            "col",
            vec![
                clickable(with_layout(text(1, "upper", "u", false), |p| {
                    p.height = Some(10.0)
                })),
                clickable(with_layout(text(2, "lower", "l", false), |p| {
                    p.height = Some(10.0)
                })),
            ],
        ),
        |p| p.direction = FlexDirection::Column,
    );
    let l = layout(
        &MonitorRoot::Custom(Box::new(row(10, "row", vec![col]))),
        &m,
        &c,
    );
    let upper = node(&l, "upper").frame;
    let lower = node(&l, "lower").frame;
    assert_eq!(upper.bottom(), lower.y);
    let hm = &l.hit_map;
    let u = hm.entries().iter().find(|e| e.node_key == "upper").unwrap();
    let lo = hm.entries().iter().find(|e| e.node_key == "lower").unwrap();
    assert_eq!(u.rect.y, 0.0);
    assert_eq!(lo.rect, lo.visible_rect);
    assert_eq!(
        hm.hit_click(1.0, upper.y + 1.0, ClickButton::Left)
            .unwrap()
            .node_key,
        "upper"
    );
    assert_eq!(
        hm.hit_click(1.0, -1.0, ClickButton::Left).unwrap().node_key,
        "upper"
    );
}

#[test]
fn fitts_bottom_bar_and_detached_bars() {
    let m = plain_monitor();
    let bottom = BarConfig {
        position: BarPosition::Bottom,
        margin: Edges {
            top: 0.0,
            right: 0.0,
            bottom: 3.0,
            left: 0.0,
        },
        ..screen_config()
    };
    let root = MonitorRoot::Custom(Box::new(row(
        10,
        "row",
        vec![with_layout(clickable(text(1, "x", "x", false)), |p| {
            p.width = Some(20.0);
        })],
    )));
    let l = layout(&root, &m, &bottom);
    let hm = &l.hit_map;
    assert_eq!(hm.fitts().unwrap().edge, FittsEdge::Bottom);
    assert_eq!(hm.entries()[0].rect.bottom(), 32.0);
    assert!(hm.hit_click(5.0, 31.5, ClickButton::Left).is_some());
    assert!(hm.hit_click(5.0, 34.0, ClickButton::Left).is_some());
    assert!(hm.hit_click(5.0, 35.5, ClickButton::Left).is_none());
    assert!(hm.hit_click(5.0, 1.0, ClickButton::Left).is_none());

    // Pushed under the notch: far from the screen edge, no band.
    let below = BarConfig {
        notch_mode: NotchMode::Below,
        ..screen_config()
    };
    let l = layout(&root, &notched_monitor(), &below);
    assert!(l.hit_map.fitts().is_none());
    assert!(l.hit_map.hit_click(5.0, -1.0, ClickButton::Left).is_none());
}

#[test]
fn fitts_band_only_on_the_physical_screen_edge() {
    let m = plain_monitor(); // menu bar occupies the top 24pt
    let visible = BarConfig::default();
    let panel = panel_frame(&m, &visible);
    assert_eq!(fitts_band(&m, &visible, panel), None);

    let screen = screen_config();
    let panel = panel_frame(&m, &screen);
    assert_eq!(
        fitts_band(&m, &screen, panel),
        Some(FittsBand {
            edge: FittsEdge::Top,
            band: 4.0
        })
    );

    // Menu bar auto-hidden: `visible` starts at the screen edge again.
    let mut hidden_menu = plain_monitor();
    hidden_menu.visible = hidden_menu.bounds;
    let panel = panel_frame(&hidden_menu, &visible);
    assert_eq!(
        fitts_band(&hidden_menu, &visible, panel),
        Some(FittsBand {
            edge: FittsEdge::Top,
            band: 4.0
        })
    );

    // Bottom bar over a Dock-shortened `visible`: not the physical edge.
    let mut docked = plain_monitor();
    docked.visible.h -= 60.0;
    let bottom = BarConfig {
        position: BarPosition::Bottom,
        ..BarConfig::default()
    };
    let panel = panel_frame(&docked, &bottom);
    assert_eq!(fitts_band(&docked, &bottom, panel), None);
    let panel = panel_frame(&m, &bottom);
    assert_eq!(
        fitts_band(&m, &bottom, panel),
        Some(FittsBand {
            edge: FittsEdge::Bottom,
            band: 0.0
        })
    );
}

#[test]
fn rehit_test_after_tree_update() {
    let m = plain_monitor();
    let c = screen_config();
    let make = |gen_: u64, lead: f64| {
        let mut btn = with_layout(clickable(text(7, "btn", "go", false)), |p| {
            p.width = Some(30.0);
        });
        btn.generation = gen_;
        let lead = with_layout(text(8, "lead", "", false), |p| p.width = Some(lead));
        MonitorRoot::Custom(Box::new(row(10, "row", vec![lead, btn])))
    };
    let pointer = (10.0, 16.0);

    let l1 = layout(&make(1, 0.0), &m, &c);
    let hit = l1
        .hit_map
        .hit_click(pointer.0, pointer.1, ClickButton::Left)
        .unwrap();
    assert_eq!((hit.widget_id, hit.generation), (7, 1));

    // Same pointer, new tree: the button moved away.
    let l2 = layout(&make(2, 100.0), &m, &c);
    assert!(
        l2.hit_map
            .hit_click(pointer.0, pointer.1, ClickButton::Left)
            .is_none()
    );
    let hit = l2
        .hit_map
        .hit_click(110.0, pointer.1, ClickButton::Left)
        .unwrap();
    assert_eq!(hit.generation, 2);
}

#[test]
fn hit_map_rejects_points_outside_panel() {
    let hm = HitMap::new(
        vec![HitEntry {
            widget_id: 1,
            generation: 1,
            node_key: "k".into(),
            rect: Rect::new(0.0, 0.0, 10.0, 10.0),
            visible_rect: Rect::new(0.0, 0.0, 10.0, 10.0),
            interactive: InteractiveFlags {
                middle_click: true,
                ..Default::default()
            },
            has_hover_style: false,
        }],
        (10.0, 10.0),
        None,
    );
    assert!(hm.hit_click(5.0, 5.0, ClickButton::Middle).is_some());
    assert!(hm.hit_click(-1.0, 5.0, ClickButton::Middle).is_none());
    assert!(hm.hit_click(5.0, -1.0, ClickButton::Middle).is_none());
    assert!(hm.hit_click(10.0, 5.0, ClickButton::Middle).is_none());
}

#[test]
fn content_rect_is_the_frame_inset_by_asymmetric_padding() {
    let m = plain_monitor();
    let c = screen_config();
    let t = with_layout(text(1, "t", "abcd", false), |p| {
        p.padding = Edges {
            top: 1.0,
            right: 3.0,
            bottom: 2.0,
            left: 9.0,
        };
    });
    let root = MonitorRoot::Custom(Box::new(row(10, "row", vec![t])));
    let l = layout(&root, &m, &c);
    let t = node(&l, "t");
    assert_eq!(t.frame.w, 9.0 + 28.0 + 3.0);
    let cr = t.content_rect;
    assert_eq!(cr.x, t.frame.x + 9.0);
    assert_eq!(cr.y, t.frame.y + 1.0);
    assert_eq!(cr.w, 28.0);
    assert_eq!(cr.h, t.frame.h - 3.0);
    // The baseline counts from the border box, so it includes the top padding.
    assert_eq!(t.baseline, Some(1.0 + 12.0));
}

#[test]
fn content_rect_never_has_a_negative_size() {
    let r = content_rect(Rect::new(5.0, 5.0, 4.0, 4.0), Edges::uniform(3.0));
    assert_eq!(r, Rect::new(8.0, 8.0, 0.0, 0.0));
}
