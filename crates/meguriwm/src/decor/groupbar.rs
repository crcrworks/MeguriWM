//! Hyprland's group bars, as `CHyprGroupBarDecoration` draws them: a strip of tabs
//! above the window a group shows, one per member (a row per member when
//! `group.groupbar.stacked`), each an indicator with its title (or a gradient)
//! above it.

use meguri_core::{Color, Gradient, GroupBarConfig, GroupId, Point, Rect, Size, WindowId};
use meguri_sys::input::{MomentumPhase, ScrollEvent, ScrollPhase};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct GroupBarTab {
    pub window: WindowId,
    pub title: String,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GroupBarSpec {
    pub group_id: GroupId,
    pub anchor: WindowId,
    /// Global top-left points.
    pub frame: Rect,
    pub scale: f64,
    pub space: Option<u64>,
    pub level: i32,
    pub sublevel: i32,
    pub locked: bool,
    pub focused: bool,
    pub tabs: Vec<GroupBarTab>,
}

impl GroupBarSpec {
    fn current(&self) -> usize {
        self.tabs.iter().position(|t| t.active).unwrap_or(0)
    }
}

/// Where one tab goes, in points from the bar's top-left corner, y down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabLayout {
    pub hit_rect: Rect,
    pub indicator_rect: Rect,
    pub strip_rect: Option<Rect>,
    pub title_rect: Option<Rect>,
}

fn px(n: i32) -> f64 {
    f64::from(n.max(0))
}

/// As Hyprland lays them out: side by side, `gaps_in` apart, or stacked a row per
/// member, the first at the top. Each row from the bottom: `gaps_out`, the
/// indicator, `indicator_gap`, the strip ([`GroupBarConfig::row_height`]).
pub fn layout_tabs(bar: Size, tab_count: usize, cfg: &GroupBarConfig) -> Vec<TabLayout> {
    if tab_count == 0 {
        return Vec::new();
    }
    let strip_height = if cfg.gradients || cfg.render_titles {
        px(cfg.height)
    } else {
        0.0
    };
    let indicator = px(cfg.indicator_height);
    let out = px(cfg.gaps_out);
    let row = cfg.row_height();
    let n = tab_count as f64;
    let (width, step) = if cfg.stacked {
        (bar.width, 0.0)
    } else {
        let gap = px(cfg.gaps_in);
        (((bar.width - gap * (n - 1.0)) / n).max(0.0), gap)
    };
    (0..tab_count)
        .map(|i| {
            let (x, bottom) = if cfg.stacked {
                (0.0, bar.height - (n - 1.0 - i as f64) * row)
            } else {
                (i as f64 * (width + step), bar.height)
            };
            let indicator_rect = Rect::new(x, bottom - out - indicator, width, indicator);
            let strip_rect =
                (strip_height > 0.0).then(|| Rect::new(x, bottom - row, width, strip_height));
            let title_rect = strip_rect.filter(|_| cfg.render_titles).map(|s| {
                let pad = px(cfg.text_padding);
                Rect::new(
                    s.origin.x + pad,
                    s.origin.y - f64::from(cfg.text_offset),
                    (s.size.width - 2.0 * pad).max(0.0),
                    s.size.height,
                )
            });
            let hit_rect = if cfg.stacked {
                Rect::new(x, bottom - row, width, row - out)
            } else {
                Rect::new(x, 0.0, width, bar.height)
            };
            TabLayout {
                hit_rect,
                indicator_rect,
                strip_rect,
                title_rect,
            }
        })
        .collect()
}

/// The corners of a tab rounded, top-down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Corners {
    pub top_left: bool,
    pub top_right: bool,
    pub bottom_left: bool,
    pub bottom_right: bool,
}

impl Corners {
    pub const ALL: Self = Self {
        top_left: true,
        top_right: true,
        bottom_left: true,
        bottom_right: true,
    };
}

/// `round_only_edges` (or `gradient_round_only_edges`): only the bar's outer
/// corners are rounded, those of the first and last tab (top and bottom row when
/// stacked); a single tab is rounded all round.
pub fn corners(index: usize, count: usize, only_edges: bool, stacked: bool) -> Corners {
    if !only_edges || count <= 1 {
        return Corners::ALL;
    }
    let (first, last) = (index == 0, index + 1 == count);
    if stacked {
        Corners {
            top_left: first,
            top_right: first,
            bottom_left: last,
            bottom_right: last,
        }
    } else {
        Corners {
            top_left: first,
            top_right: last,
            bottom_left: first,
            bottom_right: last,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabStyle<'a> {
    /// `col.*`'s first colour, as Hyprland fills the indicator.
    pub indicator: Color,
    pub gradient: &'a Gradient,
    pub text: Color,
    pub weight: u16,
}

/// As Hyprland: a tab is active only while its window has the focus, so a group
/// not focused shows every tab inactive. A text colour left at -1 is that of the
/// tab unlocked (`text_color` for the active one).
pub fn tab_style<'a>(
    spec: &GroupBarSpec,
    tab: &GroupBarTab,
    cfg: &'a GroupBarConfig,
) -> TabStyle<'a> {
    let active = tab.active && spec.focused;
    let gradient = match (spec.locked, active) {
        (false, true) => &cfg.col_active,
        (false, false) => &cfg.col_inactive,
        (true, true) => &cfg.col_locked_active,
        (true, false) => &cfg.col_locked_inactive,
    };
    let inactive = cfg.text_color_inactive.unwrap_or(cfg.text_color);
    let text = match (spec.locked, active) {
        (false, true) => cfg.text_color,
        (false, false) => inactive,
        (true, true) => cfg.text_color_locked_active.unwrap_or(cfg.text_color),
        (true, false) => cfg.text_color_locked_inactive.unwrap_or(inactive),
    };
    TabStyle {
        indicator: gradient.first(),
        gradient,
        text,
        weight: if active {
            cfg.font_weight_active
        } else {
            cfg.font_weight_inactive
        },
    }
}

#[derive(Clone, Debug, PartialEq)]
struct HitBar {
    group: GroupId,
    frame: Rect,
    level: i32,
    sublevel: i32,
    current: usize,
    /// Global.
    tabs: Vec<(Rect, WindowId)>,
    covered: Vec<Rect>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GroupBarHitMap {
    bars: Vec<HitBar>,
    scrolling: bool,
    middle_click_close: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabHit {
    pub group: GroupId,
    pub index: usize,
    pub window: WindowId,
}

impl GroupBarHitMap {
    pub fn new(
        specs: &[GroupBarSpec],
        cfg: &GroupBarConfig,
        covering: impl Fn(&GroupBarSpec) -> Vec<Rect>,
    ) -> Self {
        let bars = specs
            .iter()
            .map(|s| {
                let o = s.frame.origin;
                HitBar {
                    group: s.group_id,
                    frame: s.frame,
                    level: s.level,
                    sublevel: s.sublevel,
                    current: s.current(),
                    tabs: layout_tabs(s.frame.size, s.tabs.len(), cfg)
                        .iter()
                        .zip(&s.tabs)
                        .map(|(l, t)| (l.hit_rect.offset(o.x, o.y), t.window))
                        .collect(),
                    covered: covering(s),
                }
            })
            .collect();
        Self {
            bars,
            scrolling: cfg.scrolling,
            middle_click_close: cfg.middle_click_close,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.bars.is_empty()
    }

    pub fn middle_click_close(&self) -> bool {
        self.middle_click_close
    }

    fn bar_at(&self, at: Point) -> Option<&HitBar> {
        self.bars
            .iter()
            .filter(|b| b.frame.contains(at) && !b.covered.iter().any(|c| c.contains(at)))
            .max_by_key(|b| (b.level, b.sublevel))
    }

    pub fn on_bar(&self, at: Point) -> bool {
        self.bar_at(at).is_some()
    }

    pub fn hit_tab(&self, at: Point) -> Option<TabHit> {
        let bar = self.bar_at(at)?;
        let (index, &(_, window)) = bar
            .tabs
            .iter()
            .enumerate()
            .find(|(_, (r, _))| r.contains(at))?;
        Some(TabHit {
            group: bar.group,
            index,
            window,
        })
    }

    /// The tab the group shows, for a click between tabs: as Hyprland, it focuses
    /// the group's window.
    pub fn hit_current(&self, at: Point) -> Option<TabHit> {
        let bar = self.bar_at(at)?;
        let &(_, window) = bar.tabs.get(bar.current)?;
        Some(TabHit {
            group: bar.group,
            index: bar.current,
            window,
        })
    }

    pub fn hit_scroll(&self, at: Point) -> Option<ScrollHit> {
        if !self.scrolling {
            return None;
        }
        self.bar_at(at).map(|b| ScrollHit {
            group: b.group,
            current: b.current,
            count: b.tabs.len(),
        })
    }
}

pub const SCROLL_STEP: f64 = 15.0;
const PENDING_STEP_TTL: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollHit {
    pub group: GroupId,
    pub current: usize,
    pub count: usize,
}

/// Turns scrolls on a bar into steps through its tabs, round from the last to the
/// first as Hyprland's `moveCurrent`: a wheel notch is one, a trackpad's points
/// count up to [`SCROLL_STEP`] each. Scrolling the content down or right (a negative
/// delta, natural scrolling or not) goes to the next tab, as a wheel turned down
/// does in Hyprland. A momentum's events step nothing: a flick would run through
/// every tab.
#[derive(Debug, Default)]
pub struct ScrollStepper {
    group: Option<GroupId>,
    sum: f64,
    stepped: Option<PendingStep>,
}

/// Steps sent that the bar may not show yet: until it does, the next goes on from
/// the last, not from the tab the bar still shows. `path` runs from the tab shown
/// when they began to the last one stepped to.
#[derive(Clone, Debug)]
struct PendingStep {
    group: GroupId,
    path: Vec<usize>,
    at: Instant,
}

/// The most steps kept pending; older ones the bar has shown long since.
const PENDING_STEPS: usize = 8;

impl ScrollStepper {
    pub fn step(&mut self, bar: ScrollHit, e: &ScrollEvent) -> Option<usize> {
        let forward = self.direction(bar.group, e)?;
        let n = bar.count;
        if n == 0 {
            return None;
        }
        // The bar showing a tab off the steps pending, the tab was switched
        // otherwise (a click, a binding) meanwhile.
        let mut path = match self.stepped.take() {
            Some(p)
                if p.group == bar.group
                    && p.path.iter().all(|&i| i < n)
                    && e.at.saturating_duration_since(p.at) < PENDING_STEP_TTL
                    && p.path.contains(&bar.current) =>
            {
                p.path
            }
            _ => vec![bar.current],
        };
        let from = *path.last()?;
        let to = if forward {
            (from + 1) % n
        } else {
            (from + n - 1) % n
        };
        path.push(to);
        if path.len() > PENDING_STEPS {
            path.remove(0);
        }
        self.stepped = Some(PendingStep {
            group: bar.group,
            path,
            at: e.at,
        });
        Some(to)
    }

    /// The tab was switched by a click: a step pending no longer stands.
    pub fn reset(&mut self) {
        self.stepped = None;
    }

    fn direction(&mut self, group: GroupId, e: &ScrollEvent) -> Option<bool> {
        let delta = if e.delta_y.abs() >= e.delta_x.abs() {
            e.delta_y
        } else {
            e.delta_x
        };
        let fresh = self.group != Some(group)
            || !e.continuous
            || matches!(e.phase, ScrollPhase::Began | ScrollPhase::MayBegin);
        if fresh {
            self.group = Some(group);
            self.sum = 0.0;
        }
        if !e.continuous {
            return (delta != 0.0).then_some(delta < 0.0);
        }
        if e.momentum != MomentumPhase::None {
            self.sum = 0.0;
            return None;
        }
        self.sum += delta;
        if self.sum.abs() < SCROLL_STEP {
            return None;
        }
        let forward = self.sum < 0.0;
        self.sum -= SCROLL_STEP.copysign(self.sum);
        Some(forward)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meguri_sys::input::Modifiers;
    use objc2_core_foundation::CGPoint;

    fn cfg() -> GroupBarConfig {
        GroupBarConfig::default()
    }

    fn tab(id: u32, active: bool) -> GroupBarTab {
        GroupBarTab {
            window: WindowId(id),
            title: format!("w{id}"),
            active,
        }
    }

    fn spec(group: u64, frame: Rect, ids: &[u32], current: usize) -> GroupBarSpec {
        GroupBarSpec {
            group_id: GroupId(group),
            anchor: WindowId(ids[current]),
            frame,
            scale: 2.0,
            space: Some(7),
            level: 0,
            sublevel: 0,
            locked: false,
            focused: true,
            tabs: ids
                .iter()
                .enumerate()
                .map(|(i, &id)| tab(id, i == current))
                .collect(),
        }
    }

    #[test]
    fn tabs_share_the_width_with_titles_over_their_indicators() {
        let c = cfg();
        let tabs = layout_tabs(
            Size {
                width: 302.0,
                height: 21.0,
            },
            3,
            &c,
        );
        assert_eq!(tabs.len(), 3);
        let w = 298.0 / 3.0;
        for (i, t) in tabs.iter().enumerate() {
            let x = i as f64 * (w + 2.0);
            assert_eq!(t.hit_rect, Rect::new(x, 0.0, w, 21.0), "the whole column");
            assert_eq!(
                t.indicator_rect,
                Rect::new(x, 16.0, w, 3.0),
                "3 high, gaps_out above the window"
            );
            assert_eq!(t.strip_rect, Some(Rect::new(x, 2.0, w, 14.0)));
            assert_eq!(t.title_rect, t.strip_rect, "no padding nor offset");
        }
        assert!(tabs[2].hit_rect.max_x() <= 302.0 + 1e-9);
    }

    #[test]
    fn the_title_takes_its_padding_offset_and_the_indicator_gap() {
        let c = GroupBarConfig {
            text_padding: 5,
            text_offset: 3,
            indicator_gap: 4,
            ..cfg()
        };
        let row = c.row_height();
        assert_eq!(row, 23.0);
        let t = layout_tabs(
            Size {
                width: 100.0,
                height: row + 2.0,
            },
            1,
            &c,
        )[0];
        assert_eq!(t.indicator_rect, Rect::new(0.0, 20.0, 100.0, 3.0));
        assert_eq!(
            t.strip_rect,
            Some(Rect::new(0.0, 2.0, 100.0, 14.0)),
            "the gap between it and the indicator"
        );
        assert_eq!(
            t.title_rect,
            Some(Rect::new(5.0, -1.0, 90.0, 14.0)),
            "raised by text_offset, text_padding off each side"
        );
    }

    #[test]
    fn without_titles_only_a_gradient_takes_a_strip() {
        let bare = GroupBarConfig {
            render_titles: false,
            ..cfg()
        };
        let t = layout_tabs(
            Size {
                width: 100.0,
                height: 7.0,
            },
            1,
            &bare,
        )[0];
        assert_eq!(t.strip_rect, None);
        assert_eq!(t.title_rect, None);
        assert_eq!(t.indicator_rect, Rect::new(0.0, 2.0, 100.0, 3.0));
        let gradients = GroupBarConfig {
            gradients: true,
            ..bare
        };
        let t = layout_tabs(
            Size {
                width: 100.0,
                height: 21.0,
            },
            1,
            &gradients,
        )[0];
        assert_eq!(t.strip_rect, Some(Rect::new(0.0, 2.0, 100.0, 14.0)));
        assert_eq!(t.title_rect, None, "the gradient alone");
        let both = GroupBarConfig {
            render_titles: true,
            ..gradients
        };
        let t = layout_tabs(
            Size {
                width: 100.0,
                height: 21.0,
            },
            1,
            &both,
        )[0];
        assert_eq!(t.title_rect, t.strip_rect, "the title on the gradient");
    }

    #[test]
    fn stacked_tabs_go_a_row_each_the_first_at_the_top() {
        let c = GroupBarConfig {
            stacked: true,
            ..cfg()
        };
        let height = c.reserved_height(3);
        assert_eq!(height, 59.0);
        let tabs = layout_tabs(
            Size {
                width: 200.0,
                height,
            },
            3,
            &c,
        );
        for (i, t) in tabs.iter().enumerate() {
            let top = 2.0 + 19.0 * i as f64;
            assert_eq!(t.strip_rect, Some(Rect::new(0.0, top, 200.0, 14.0)));
            assert_eq!(t.indicator_rect, Rect::new(0.0, top + 14.0, 200.0, 3.0));
            assert_eq!(
                t.hit_rect,
                Rect::new(0.0, top, 200.0, 17.0),
                "the row less the gap below it"
            );
        }
        assert_eq!(tabs[2].indicator_rect.max_y() + 2.0, height);
        assert!(
            layout_tabs(
                Size {
                    width: 200.0,
                    height
                },
                0,
                &c
            )
            .is_empty()
        );
    }

    #[test]
    fn only_the_outer_corners_round_with_round_only_edges() {
        assert_eq!(corners(1, 3, false, false), Corners::ALL);
        assert_eq!(corners(0, 1, true, false), Corners::ALL, "a single tab");
        let first = corners(0, 3, true, false);
        assert!(first.top_left && first.bottom_left && !first.top_right && !first.bottom_right);
        assert_eq!(corners(1, 3, true, false), Corners::default());
        let last = corners(2, 3, true, false);
        assert!(last.top_right && last.bottom_right && !last.top_left);
        let top = corners(0, 2, true, true);
        assert!(top.top_left && top.top_right && !top.bottom_left);
        let bottom = corners(1, 2, true, true);
        assert!(bottom.bottom_left && bottom.bottom_right && !bottom.top_right);
    }

    #[test]
    fn a_tab_is_active_only_while_its_window_has_the_focus() {
        let c = GroupBarConfig {
            text_color_inactive: Some(Color::argb(0xff111111)),
            text_color_locked_inactive: None,
            font_weight_active: 700,
            ..cfg()
        };
        let mut s = spec(1, Rect::new(0.0, 0.0, 100.0, 21.0), &[1, 2], 0);
        let style = tab_style(&s, &s.tabs[0], &c);
        assert_eq!(style.indicator, c.col_active.first());
        assert_eq!((style.text, style.weight), (c.text_color, 700));
        let other = tab_style(&s, &s.tabs[1], &c);
        assert_eq!(other.indicator, c.col_inactive.first());
        assert_eq!((other.text, other.weight), (Color::argb(0xff111111), 400));
        s.focused = false;
        assert_eq!(
            tab_style(&s, &s.tabs[0], &c).indicator,
            c.col_inactive.first(),
            "unfocused, every tab is inactive"
        );
        s.locked = true;
        let locked = tab_style(&s, &s.tabs[0], &c);
        assert_eq!(locked.indicator, c.col_locked_inactive.first());
        assert_eq!(
            locked.text,
            Color::argb(0xff111111),
            "locked inactive falls back to inactive"
        );
        s.focused = true;
        let locked = tab_style(&s, &s.tabs[0], &c);
        assert_eq!(locked.gradient, &c.col_locked_active);
        assert_eq!(
            locked.text, c.text_color,
            "locked active falls back to active"
        );
    }

    #[test]
    fn clicks_find_the_tab_under_them_and_none_in_the_gaps() {
        let c = cfg();
        let frame = Rect::new(100.0, 50.0, 302.0, 21.0);
        let map = GroupBarHitMap::new(&[spec(4, frame, &[10, 11, 12], 1)], &c, |_| Vec::new());
        assert!(!map.is_empty());
        let at = |x, y| Point { x, y };
        assert_eq!(
            map.hit_tab(at(100.0, 50.0)),
            Some(TabHit {
                group: GroupId(4),
                index: 0,
                window: WindowId(10),
            })
        );
        assert_eq!(
            map.hit_tab(at(250.0, 60.0)),
            Some(TabHit {
                group: GroupId(4),
                index: 1,
                window: WindowId(11),
            })
        );
        assert_eq!(
            map.hit_tab(at(401.9, 70.9)),
            Some(TabHit {
                group: GroupId(4),
                index: 2,
                window: WindowId(12),
            })
        );
        assert_eq!(map.hit_tab(at(402.0, 60.0)), None, "past its right edge");
        assert_eq!(
            map.hit_tab(at(200.0, 71.0)),
            None,
            "below it, on the window"
        );
        assert_eq!(map.hit_tab(at(200.0, 49.9)), None, "above it");
        assert_eq!(map.hit_tab(at(200.0, 60.0)), None);
        assert!(map.on_bar(at(200.0, 60.0)));
        assert_eq!(
            map.hit_current(at(200.0, 60.0)),
            Some(TabHit {
                group: GroupId(4),
                index: 1,
                window: WindowId(11),
            }),
            "a click between tabs focuses the one shown"
        );
        assert!(map.middle_click_close());
        assert!(GroupBarHitMap::default().is_empty());
    }

    #[test]
    fn windows_in_front_of_a_bar_take_their_clicks() {
        let c = cfg();
        let tiled = spec(1, Rect::new(0.0, 0.0, 300.0, 21.0), &[1, 2], 0);
        let mut floating = spec(2, Rect::new(200.0, 10.0, 300.0, 21.0), &[3, 4], 1);
        floating.sublevel = 5;
        let map = GroupBarHitMap::new(&[tiled, floating], &c, |s| {
            if s.group_id == GroupId(1) {
                vec![Rect::new(50.0, 0.0, 20.0, 20.0)]
            } else {
                Vec::new()
            }
        });
        let at = |x, y| Point { x, y };
        assert_eq!(map.hit_tab(at(60.0, 5.0)), None, "a window covers it");
        assert!(!map.on_bar(at(60.0, 5.0)));
        assert_eq!(
            map.hit_tab(at(10.0, 5.0)).map(|h| h.group),
            Some(GroupId(1))
        );
        assert_eq!(
            map.hit_tab(at(250.0, 15.0)).map(|h| h.group),
            Some(GroupId(2)),
            "the bar of the higher sublevel where they overlap"
        );
    }

    #[test]
    fn scrolls_and_middle_clicks_follow_their_settings() {
        let frame = Rect::new(0.0, 0.0, 300.0, 21.0);
        let specs = [spec(9, frame, &[1, 2], 1)];
        let at = Point { x: 10.0, y: 10.0 };
        let on = GroupBarHitMap::new(&specs, &cfg(), |_| Vec::new());
        assert_eq!(
            on.hit_scroll(at),
            Some(ScrollHit {
                group: GroupId(9),
                current: 1,
                count: 2
            })
        );
        assert_eq!(on.hit_scroll(Point { x: 10.0, y: 30.0 }), None);
        let off = GroupBarConfig {
            scrolling: false,
            middle_click_close: false,
            ..cfg()
        };
        let off = GroupBarHitMap::new(&specs, &off, |_| Vec::new());
        assert_eq!(off.hit_scroll(at), None);
        assert!(!off.middle_click_close());
        assert!(off.hit_tab(at).is_some(), "clicks still work");
    }

    fn scroll(
        dy: f64,
        continuous: bool,
        phase: ScrollPhase,
        momentum: MomentumPhase,
    ) -> ScrollEvent {
        ScrollEvent {
            continuous,
            phase,
            momentum,
            delta_x: 0.0,
            delta_y: dy,
            modifiers: Modifiers::default(),
            location: CGPoint::ZERO,
            at: Instant::now(),
        }
    }

    #[test]
    fn a_wheel_notch_is_a_tab_and_a_trackpad_goes_by_its_points() {
        let g = GroupId(1);
        let mut s = ScrollStepper::default();
        let notch = |dy| scroll(dy, false, ScrollPhase::None, MomentumPhase::None);
        assert_eq!(s.direction(g, &notch(-1.0)), Some(true), "down: the next");
        assert_eq!(
            s.direction(g, &notch(3.0)),
            Some(false),
            "up: the one before"
        );
        assert_eq!(s.direction(g, &notch(0.0)), None);
        let swipe = |dy, phase| scroll(dy, true, phase, MomentumPhase::None);
        assert_eq!(s.direction(g, &swipe(-6.0, ScrollPhase::Began)), None);
        assert_eq!(s.direction(g, &swipe(-6.0, ScrollPhase::Changed)), None);
        assert_eq!(
            s.direction(g, &swipe(-6.0, ScrollPhase::Changed)),
            Some(true),
            "past 15 points"
        );
        assert_eq!(
            s.direction(g, &swipe(-12.0, ScrollPhase::Changed)),
            Some(true),
            "3 + 12"
        );
        assert_eq!(
            s.direction(g, &swipe(10.0, ScrollPhase::Changed)),
            None,
            "back to 10"
        );
        assert_eq!(
            s.direction(g, &swipe(-10.0, ScrollPhase::Began)),
            None,
            "a new swipe starts from nothing"
        );
        assert_eq!(
            s.direction(g, &swipe(30.0, ScrollPhase::Changed)),
            Some(false),
            "-10 + 30"
        );
        let coast = scroll(-40.0, true, ScrollPhase::None, MomentumPhase::Continue);
        assert_eq!(s.direction(g, &coast), None, "momentum steps nothing");
        assert_eq!(
            s.direction(g, &swipe(-10.0, ScrollPhase::Changed)),
            None,
            "nor counts"
        );
        assert_eq!(
            s.direction(GroupId(2), &swipe(-10.0, ScrollPhase::Changed)),
            None,
            "another bar starts from nothing"
        );
        let mut sideways = swipe(1.0, ScrollPhase::Changed);
        sideways.delta_x = -30.0;
        assert_eq!(
            s.direction(GroupId(2), &sideways),
            Some(true),
            "the larger axis counts: content scrolled right"
        );
    }

    #[test]
    fn steps_go_round_and_on_from_the_last_one_until_the_bar_catches_up() {
        let notch = |dy, at| ScrollEvent {
            at,
            ..scroll(dy, false, ScrollPhase::None, MomentumPhase::None)
        };
        let t = Instant::now();
        let bar = ScrollHit {
            group: GroupId(1),
            current: 2,
            count: 3,
        };
        let mut s = ScrollStepper::default();
        assert_eq!(
            s.step(bar, &notch(-1.0, t)),
            Some(0),
            "past the last, the first"
        );
        assert_eq!(
            s.step(bar, &notch(-1.0, t + Duration::from_millis(5))),
            Some(1),
            "from the one stepped to, the bar not told yet"
        );
        assert_eq!(
            s.step(bar, &notch(1.0, t + Duration::from_millis(10))),
            Some(0)
        );
        assert_eq!(s.step(bar, &notch(0.0, t)), None);
        let later = t + Duration::from_secs(2);
        assert_eq!(
            s.step(bar, &notch(1.0, later)),
            Some(1),
            "long after, from the one the bar shows"
        );
        let other = ScrollHit {
            group: GroupId(2),
            current: 0,
            count: 2,
        };
        assert_eq!(
            s.step(other, &notch(1.0, later)),
            Some(1),
            "before the first, the last"
        );
    }

    #[test]
    fn a_tab_switched_otherwise_while_a_step_is_pending_is_stepped_from() {
        let notch = |at| ScrollEvent {
            at,
            ..scroll(-1.0, false, ScrollPhase::None, MomentumPhase::None)
        };
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let at = |current| ScrollHit {
            group: GroupId(1),
            current,
            count: 3,
        };
        let mut s = ScrollStepper::default();
        assert_eq!(s.step(at(2), &notch(t)), Some(0));
        assert_eq!(
            s.step(at(1), &notch(ms(250))),
            Some(2),
            "tab 1 clicked meanwhile: on from it"
        );
        assert_eq!(s.step(at(2), &notch(ms(300))), Some(0), "the bar caught up");
        assert_eq!(s.step(at(0), &notch(ms(310))), Some(1), "caught up again");
        s.reset();
        assert_eq!(
            s.step(at(0), &notch(ms(320))),
            Some(1),
            "a click forgets the step pending"
        );
    }

    #[test]
    fn steps_go_on_while_the_bar_is_more_than_one_behind() {
        let notch = |at| ScrollEvent {
            at,
            ..scroll(-1.0, false, ScrollPhase::None, MomentumPhase::None)
        };
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let at = |current| ScrollHit {
            group: GroupId(1),
            current,
            count: 5,
        };
        let mut s = ScrollStepper::default();
        assert_eq!(s.step(at(0), &notch(t)), Some(1));
        assert_eq!(s.step(at(0), &notch(ms(5))), Some(2), "not told yet");
        assert_eq!(s.step(at(1), &notch(ms(10))), Some(3), "told of the first");
        assert_eq!(s.step(at(1), &notch(ms(15))), Some(4));
        assert_eq!(s.step(at(3), &notch(ms(20))), Some(0), "round");
    }
}
