//! Flexbox layout of a monitor's UI tree (`docs/design/bar.md` §4).
//!
//! `compute_layout` turns a [`MonitorRoot`] into panel-local frames, clip
//! rects, and a [`HitMap`]. Text is measured through [`Measurer`] so tests use
//! a fake and the app uses CoreText.

mod hit;
mod notch;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use taffy::prelude::{
    AlignItems as TAlignItems, AvailableSpace, Dimension, FlexDirection as TFlexDirection,
    JustifyContent as TJustifyContent, LengthPercentage, LengthPercentageAuto, NodeId, Size, Style,
    TaffyTree, auto, length,
};
use taffy::{Overflow, Point};

pub use hit::{FittsBand, FittsEdge, HitEntry, HitMap};
pub use notch::{build_reserve_entries, panel_frame, panel_local_notch, reserve_entry};

use crate::model::{
    AlignItems, Backdrop, BarAnchor, BarConfig, BarPosition, Edges, FlexDirection, FontSpec,
    FontWeight, IconSource, InteractiveFlags, JustifyContent, LayoutProps, MonitorInfo,
    MonitorRoot, NodeKind, NotchCenter, Rect, TransitionSpec, UiNode, VisualStyle,
};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TextMetrics {
    pub width: f64,
    /// Fixed by font metrics (ascent + descent + leading), never by content.
    pub line_height: f64,
    /// Distance from the line box top to the baseline.
    pub baseline: f64,
}

pub trait Measurer {
    fn measure_text(&mut self, text: &str, font: &FontSpec, scale: f64) -> TextMetrics;
    fn measure_ellipsis(&mut self, font: &FontSpec, scale: f64) -> f64;
    /// Box `(w, h)` an icon takes in layout. `sf:` symbols are not square
    /// (`battery.100` is about twice as wide as tall), so the real measurer
    /// answers their configured image size; everything else is `size` square.
    fn measure_icon(
        &mut self,
        _source: &IconSource,
        size: f64,
        _weight: FontWeight,
        _scale: f64,
    ) -> (f64, f64) {
        (size, size)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LayoutContent {
    Container,
    Text {
        content: String,
        font: FontSpec,
        ellipsis: bool,
        /// Untruncated width of `content`.
        text_width: f64,
    },
    Icon {
        source: IconSource,
        size: f64,
        weight: FontWeight,
    },
    Spacer,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayoutNode {
    /// Index of the nearest emitted ancestor in [`ComputedLayout::nodes`].
    pub parent: Option<usize>,
    pub widget_id: u64,
    pub generation: u64,
    pub key: String,
    /// Border box in panel-local points.
    pub frame: Rect,
    /// `frame` inset by the node's padding: where text and icons go.
    pub content_rect: Rect,
    /// Intersection of every `overflow: Hidden` ancestor frame and the panel.
    pub clip_rect: Rect,
    /// Baseline offset from `frame.y` (text only).
    pub baseline: Option<f64>,
    pub truncated: bool,
    pub style: VisualStyle,
    pub hover_style: Option<VisualStyle>,
    pub backdrop: Backdrop,
    pub transition: Option<TransitionSpec>,
    pub interactive: InteractiveFlags,
    pub content: LayoutContent,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ComputedLayout {
    pub panel_frame: Rect,
    pub local_size: (f64, f64),
    /// Panel-local notch span when `notch_mode == Split` applies.
    pub notch: Option<(f64, f64)>,
    /// Back-to-front (parents before children, earlier siblings first).
    pub nodes: Vec<LayoutNode>,
    pub hit_map: HitMap,
}

pub fn compute_layout(
    root: &MonitorRoot,
    monitor: &MonitorInfo,
    config: &BarConfig,
    measurer: &mut dyn Measurer,
) -> ComputedLayout {
    let panel = panel_frame(monitor, config);
    let notch = panel_local_notch(monitor, panel, config);
    let mut b = Builder {
        tree: TaffyTree::new(),
        measured: Measured::new(measurer, monitor.scale),
        skip: HashSet::new(),
        notch_width: notch.map_or(0.0, |(x0, x1)| x1 - x0),
    };

    let root_built = match root {
        MonitorRoot::Slots {
            left,
            center,
            right,
        } => b.build_slots(
            panel,
            notch,
            config.notch_center,
            left.as_deref(),
            center.as_deref(),
            right.as_deref(),
        ),
        MonitorRoot::Custom(node) => b.build_custom(panel, notch, node),
    };

    let measure_tree = &mut b.tree;
    let result = measure_tree.compute_layout_with_measure(
        root_built.id,
        Size {
            width: AvailableSpace::Definite(panel.w as f32),
            height: AvailableSpace::Definite(panel.h as f32),
        },
        |inputs, _id, ctx, style| measure_leaf(inputs, ctx, style),
    );
    debug_assert!(result.is_ok(), "taffy layout failed: {result:?}");

    let panel_rect = Rect::new(0.0, 0.0, panel.w, panel.h);
    let mut nodes = Vec::new();
    let mut hits = Vec::new();
    emit(
        &b.tree,
        &root_built,
        (0.0, 0.0),
        panel_rect,
        None,
        &mut nodes,
        &mut hits,
    );

    ComputedLayout {
        panel_frame: panel,
        local_size: (panel.w, panel.h),
        notch,
        nodes,
        hit_map: HitMap::new(hits, (panel.w, panel.h), fitts_band(monitor, config, panel)),
    }
}

/// The margin band between the panel and the physical screen edge, when the
/// panel hugs that edge (§5.4.1).
///
/// Only the physical edge stops the pointer: a `visible`-anchored top bar
/// sits under the menu bar, so slamming the pointer up lands in the menu
/// bar, not in the band. With the menu bar auto-hidden `visible.y` is the
/// screen edge and the band applies again.
pub fn fitts_band(monitor: &MonitorInfo, config: &BarConfig, panel: Rect) -> Option<FittsBand> {
    const EPS: f64 = 0.5;
    let base = match config.anchor {
        BarAnchor::Visible => monitor.visible,
        BarAnchor::Screen => monitor.bounds,
    };
    let (fitts_edge, on_edge, band, allowed) = match config.position {
        BarPosition::Top => (
            FittsEdge::Top,
            (base.y - monitor.bounds.y).abs() <= EPS,
            panel.y - monitor.bounds.y,
            config.margin.top,
        ),
        BarPosition::Bottom => (
            FittsEdge::Bottom,
            (base.bottom() - monitor.bounds.bottom()).abs() <= EPS,
            monitor.bounds.bottom() - panel.bottom(),
            config.margin.bottom,
        ),
    };
    (on_edge && band >= 0.0 && band <= allowed + EPS).then_some(FittsBand {
        edge: fitts_edge,
        band,
    })
}

// ---------------------------------------------------------------------------
// Measurement cache
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct TextMeasure {
    metrics: TextMetrics,
    /// MinContent width: `"…"` (never wider than the full text) when
    /// `ellipsis`, otherwise the full width.
    min_width: f64,
}

struct Measured<'m> {
    measurer: &'m mut dyn Measurer,
    scale: f64,
    cache: HashMap<*const UiNode, TextMeasure>,
    icons: HashMap<*const UiNode, (f64, f64)>,
}

impl<'m> Measured<'m> {
    fn new(measurer: &'m mut dyn Measurer, scale: f64) -> Self {
        Self {
            measurer,
            scale,
            cache: HashMap::new(),
            icons: HashMap::new(),
        }
    }

    /// `(w, h)` of an icon node (`(0, 0)` for anything else).
    fn icon(&mut self, node: &UiNode) -> (f64, f64) {
        let NodeKind::Icon {
            source,
            size,
            weight,
        } = &node.kind
        else {
            return (0.0, 0.0);
        };
        if let Some(m) = self.icons.get(&std::ptr::from_ref(node)) {
            return *m;
        }
        let m = self
            .measurer
            .measure_icon(source, *size, *weight, self.scale);
        self.icons.insert(std::ptr::from_ref(node), m);
        m
    }

    fn text(&mut self, node: &UiNode) -> TextMeasure {
        let NodeKind::Text {
            content,
            font,
            ellipsis,
        } = &node.kind
        else {
            return TextMeasure {
                metrics: TextMetrics::default(),
                min_width: 0.0,
            };
        };
        if let Some(m) = self.cache.get(&std::ptr::from_ref(node)) {
            return *m;
        }
        let metrics = self.measurer.measure_text(content, font, self.scale);
        let min_width = if *ellipsis {
            self.measurer
                .measure_ellipsis(font, self.scale)
                .min(metrics.width)
        } else {
            metrics.width
        };
        let m = TextMeasure { metrics, min_width };
        self.cache.insert(std::ptr::from_ref(node), m);
        m
    }
}

// ---------------------------------------------------------------------------
// Tree building
// ---------------------------------------------------------------------------

enum Leaf {
    Text {
        width: f64,
        min_width: f64,
        ellipsis: bool,
        line_height: f64,
        /// `padding.top + baseline`, from the border-box top.
        baseline: f64,
    },
    Icon {
        width: f64,
        height: f64,
    },
}

enum Source<'a> {
    /// Root, slot wrappers, and the notch spacer: laid out but never emitted.
    Synthetic,
    User(&'a UiNode, Option<TextMeasure>),
}

struct Built<'a> {
    id: NodeId,
    source: Source<'a>,
    clips: bool,
    children: Vec<Built<'a>>,
}

struct Builder<'m> {
    tree: TaffyTree<Leaf>,
    measured: Measured<'m>,
    /// Items dropped by priority collapsing.
    skip: HashSet<*const UiNode>,
    notch_width: f64,
}

impl<'m> Builder<'m> {
    fn synthetic<'a>(&mut self, style: Style, children: Vec<Built<'a>>) -> Built<'a> {
        let clips = style.overflow.x == Overflow::Hidden;
        let ids: Vec<NodeId> = children.iter().map(|c| c.id).collect();
        let id = self
            .tree
            .new_with_children(style, &ids)
            .expect("taffy node");
        Built {
            id,
            source: Source::Synthetic,
            clips,
            children,
        }
    }

    fn build_custom<'a>(
        &mut self,
        panel: Rect,
        notch: Option<(f64, f64)>,
        node: &'a UiNode,
    ) -> Built<'a> {
        let split = match (notch, &node.kind) {
            (Some(span), NodeKind::Container { children })
                if !self.skip.contains(&std::ptr::from_ref(node)) =>
            {
                children
                    .iter()
                    .position(|c| matches!(c.kind, NodeKind::Notch))
                    .map(|i| (span, i))
            }
            _ => None,
        };
        let built = match split {
            Some((span, i)) => Some(self.build_split_root(panel, span, node, i)),
            None => self.build(node),
        }
        .unwrap_or_else(|| self.synthetic(Style::default(), vec![]));
        // The custom root spans the panel unless it sizes itself.
        let mut style = self.tree.style(built.id).expect("style").clone();
        if node.layout.width.is_none() {
            style.size.width = length(panel.w);
        }
        if node.layout.height.is_none() {
            style.size.height = length(panel.h);
        }
        self.tree.set_style(built.id, style).expect("style");
        built
    }

    /// A custom row with a direct `bar.notch()` child on a split-notch panel:
    /// the children before it go into a fixed box ending at the notch and
    /// those after it into one starting at the notch, so the placeholder
    /// lands on the physical notch whatever the items' widths and the panel
    /// margins. Both boxes clip, like the notch slots of the slot layout.
    fn build_split_root<'a>(
        &mut self,
        panel: Rect,
        (x0, x1): (f64, f64),
        node: &'a UiNode,
        notch_index: usize,
    ) -> Built<'a> {
        let NodeKind::Container { children } = &node.kind else {
            unreachable!("split root is a container");
        };
        let props = &node.layout;
        let mut style = base_style(props);
        style.flex_direction = TFlexDirection::Row;
        style.align_items = props.align_items.map_or(TAlignItems::CENTER, map_align);
        let lead = props.margin.left + props.padding.left + props.gap;
        let trail = props.margin.right + props.padding.right + props.gap;
        let wrapper = |w: f64| Style {
            flex_direction: TFlexDirection::Row,
            align_items: style.align_items,
            justify_content: style.justify_content,
            gap: style.gap,
            overflow: Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            },
            size: Size {
                width: length(w.max(0.0)),
                height: auto(),
            },
            min_size: Size {
                width: length(w.max(0.0)),
                height: auto(),
            },
            flex_grow: 0.0,
            flex_shrink: 0.0,
            ..Default::default()
        };
        let before: Vec<&UiNode> = children[..notch_index].iter().collect();
        let after: Vec<&UiNode> = children[notch_index + 1..].iter().collect();
        let l = self.build_all(&before);
        let notch = self.build(&children[notch_index]);
        let r = self.build_all(&after);
        let left = self.synthetic(wrapper(x0 - lead), l);
        let right = self.synthetic(wrapper(panel.w - x1 - trail), r);
        let built_children: Vec<Built<'a>> = [Some(left), notch, Some(right)]
            .into_iter()
            .flatten()
            .collect();
        if props.overflow_hidden {
            style.overflow = Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            };
        }
        let clips = style.overflow.x == Overflow::Hidden;
        let ids: Vec<NodeId> = built_children.iter().map(|c| c.id).collect();
        let id = self
            .tree
            .new_with_children(style, &ids)
            .expect("taffy node");
        Built {
            id,
            source: Source::User(node, None),
            clips,
            children: built_children,
        }
    }

    fn build_slots<'a>(
        &mut self,
        panel: Rect,
        notch: Option<(f64, f64)>,
        notch_center: NotchCenter,
        left: Option<&'a UiNode>,
        center: Option<&'a UiNode>,
        right: Option<&'a UiNode>,
    ) -> Built<'a> {
        let root_style = Style {
            flex_direction: TFlexDirection::Row,
            align_items: TAlignItems::CENTER,
            size: Size {
                width: length(panel.w),
                height: length(panel.h),
            },
            ..Default::default()
        };
        let slot_style = |justify: TJustifyContent| Style {
            flex_direction: TFlexDirection::Row,
            align_items: TAlignItems::CENTER,
            justify_content: justify,
            overflow: Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            },
            min_size: Size {
                width: length(0.0),
                height: auto(),
            },
            size: Size {
                width: auto(),
                height: length(panel.h),
            },
            flex_shrink: 0.0,
            ..Default::default()
        };

        let children = match notch {
            Some((x0, x1)) => {
                let (left_items, right_items): (Vec<&UiNode>, Vec<&UiNode>) = match notch_center {
                    NotchCenter::Hide => (left.into_iter().collect(), right.into_iter().collect()),
                    NotchCenter::Left => (
                        left.into_iter().chain(center).collect(),
                        right.into_iter().collect(),
                    ),
                    NotchCenter::Right => (
                        left.into_iter().collect(),
                        center.into_iter().chain(right).collect(),
                    ),
                };
                let left_w = x0;
                let right_w = (panel.w - x1).max(0.0);
                self.collapse(&left_items, left_w);
                self.collapse(&right_items, right_w);

                let mut ls = slot_style(TJustifyContent::FLEX_START);
                ls.size.width = length(left_w);
                let mut rs = slot_style(TJustifyContent::FLEX_END);
                rs.size.width = length(right_w);
                let spacer = Style {
                    size: Size {
                        width: length(x1 - x0),
                        height: length(panel.h),
                    },
                    flex_shrink: 0.0,
                    ..Default::default()
                };
                let l = self.build_all(&left_items);
                let r = self.build_all(&right_items);
                vec![
                    self.synthetic(ls, l),
                    self.synthetic(spacer, vec![]),
                    self.synthetic(rs, r),
                ]
            }
            None => {
                let center_items: Vec<&UiNode> = center.into_iter().collect();
                self.collapse(&center_items, panel.w);
                let center_w = self.slot_natural(&center_items).min(panel.w);
                let side_w = ((panel.w - center_w) / 2.0).max(0.0);
                let left_items: Vec<&UiNode> = left.into_iter().collect();
                let right_items: Vec<&UiNode> = right.into_iter().collect();
                self.collapse(&left_items, side_w);
                self.collapse(&right_items, side_w);

                let side = |justify| {
                    let mut s = slot_style(justify);
                    s.flex_grow = 1.0;
                    s.flex_basis = length(0.0);
                    s
                };
                let mut out = Vec::with_capacity(3);
                let l = self.build_all(&left_items);
                out.push(self.synthetic(side(TJustifyContent::FLEX_START), l));
                if center.is_some() {
                    let mut cs = slot_style(TJustifyContent::CENTER);
                    cs.flex_shrink = 1.0;
                    let c = self.build_all(&center_items);
                    out.push(self.synthetic(cs, c));
                }
                let r = self.build_all(&right_items);
                out.push(self.synthetic(side(TJustifyContent::FLEX_END), r));
                out
            }
        };
        self.synthetic(root_style, children)
    }

    fn build_all<'a>(&mut self, items: &[&'a UiNode]) -> Vec<Built<'a>> {
        items.iter().filter_map(|n| self.build(n)).collect()
    }

    fn build<'a>(&mut self, node: &'a UiNode) -> Option<Built<'a>> {
        if self.skip.contains(&std::ptr::from_ref(node)) {
            return None;
        }
        let props = &node.layout;
        let mut style = base_style(props);
        let (built_children, leaf, text) = match &node.kind {
            NodeKind::Container { children } => {
                let built: Vec<Built<'a>> = children.iter().filter_map(|c| self.build(c)).collect();
                if props.flex_shrink == 0.0 && subtree_has_ellipsis(node, &self.skip) {
                    // A shrinkable ellipsis inside must be able to pull its
                    // ancestors in with it.
                    style.flex_shrink = 1.0;
                }
                style.align_items = props.align_items.map_or(TAlignItems::CENTER, map_align);
                (built, None, None)
            }
            NodeKind::Text { ellipsis, .. } => {
                let m = self.measured.text(node);
                if *ellipsis && style.flex_shrink == 0.0 {
                    style.flex_shrink = 1.0;
                }
                let leaf = Leaf::Text {
                    width: m.metrics.width,
                    min_width: m.min_width,
                    ellipsis: *ellipsis,
                    line_height: m.metrics.line_height,
                    baseline: props.padding.top + m.metrics.baseline,
                };
                (vec![], Some(leaf), Some(m))
            }
            NodeKind::Icon { .. } => {
                let (width, height) = self.measured.icon(node);
                (vec![], Some(Leaf::Icon { width, height }), None)
            }
            NodeKind::Spacer => {
                if props.flex_grow == 0.0 && props.width.is_none() {
                    style.flex_grow = 1.0;
                }
                (vec![], None, None)
            }
            NodeKind::Notch => {
                let w = self.notch_width;
                style.size.width = length(w);
                style.min_size.width = length(w);
                style.max_size.width = length(w);
                style.flex_grow = 0.0;
                style.flex_shrink = 0.0;
                let id = self.tree.new_leaf(style).expect("taffy node");
                return Some(Built {
                    id,
                    source: Source::Synthetic,
                    clips: false,
                    children: vec![],
                });
            }
        };
        if matches!(node.kind, NodeKind::Container { .. })
            && (props.overflow_hidden || style.flex_shrink > 0.0)
        {
            style.overflow = Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            };
        }
        let clips = style.overflow.x == Overflow::Hidden;
        let id = match leaf {
            Some(leaf) => self.tree.new_leaf_with_context(style, leaf),
            None => {
                let ids: Vec<NodeId> = built_children.iter().map(|c| c.id).collect();
                self.tree.new_with_children(style, &ids)
            }
        }
        .expect("taffy node");
        Some(Built {
            id,
            source: Source::User(node, text),
            clips,
            children: built_children,
        })
    }

    // -----------------------------------------------------------------------
    // Priority collapsing (§4.1.3)
    // -----------------------------------------------------------------------

    /// Hides low-priority items until the slot's natural (max-content) width
    /// fits `available`. Items are the children of each container slot root.
    /// Collapsible: `priority < 0`, or below the highest priority present.
    /// Lowest priority goes first; ties drop the later item first.
    fn collapse(&mut self, roots: &[&UiNode], available: f64) {
        let items: Vec<&UiNode> = roots
            .iter()
            .filter_map(|r| match &r.kind {
                NodeKind::Container { children } => Some(children.iter()),
                _ => None,
            })
            .flatten()
            .collect();
        let Some(max_p) = items.iter().map(|n| n.layout.priority).max() else {
            return;
        };
        let mut candidates: Vec<(usize, &UiNode)> = items
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, n)| n.layout.priority < 0 || n.layout.priority < max_p)
            .collect();
        candidates.sort_by_key(|&(i, n)| (n.layout.priority, std::cmp::Reverse(i)));
        for (_, n) in candidates {
            if self.slot_natural(roots) <= available + 0.5 {
                return;
            }
            self.skip.insert(std::ptr::from_ref(n));
        }
    }

    fn slot_natural(&mut self, roots: &[&UiNode]) -> f64 {
        roots.iter().map(|r| self.natural_width(r)).sum()
    }

    /// Max-content outer width (margins included) of a non-wrapping subtree.
    fn natural_width(&mut self, node: &UiNode) -> f64 {
        if self.skip.contains(&std::ptr::from_ref(node)) {
            return 0.0;
        }
        let p = &node.layout;
        let content = match &node.kind {
            NodeKind::Container { children } => {
                let mut widths = Vec::with_capacity(children.len());
                for c in children {
                    if !self.skip.contains(&std::ptr::from_ref(c)) {
                        widths.push(self.natural_width(c));
                    }
                }
                match p.direction {
                    FlexDirection::Row => {
                        widths.iter().sum::<f64>() + p.gap * widths.len().saturating_sub(1) as f64
                    }
                    FlexDirection::Column => widths.iter().copied().fold(0.0, f64::max),
                }
            }
            NodeKind::Text { .. } => self.measured.text(node).metrics.width,
            NodeKind::Icon { .. } => self.measured.icon(node).0,
            NodeKind::Spacer => 0.0,
            NodeKind::Notch => return self.notch_width,
        };
        let mut w = p
            .width
            .unwrap_or(content + p.padding.left + p.padding.right);
        if let Some(max) = p.max_width {
            w = w.min(max);
        }
        if let Some(min) = p.min_width {
            w = w.max(min);
        }
        w + p.margin.left + p.margin.right
    }
}

fn subtree_has_ellipsis(node: &UiNode, skip: &HashSet<*const UiNode>) -> bool {
    if skip.contains(&std::ptr::from_ref(node)) {
        return false;
    }
    match &node.kind {
        NodeKind::Text { ellipsis, .. } => *ellipsis,
        NodeKind::Container { children } => children.iter().any(|c| subtree_has_ellipsis(c, skip)),
        _ => false,
    }
}

fn edges_lp(e: Edges) -> taffy::Rect<LengthPercentage> {
    taffy::Rect {
        left: length(e.left),
        right: length(e.right),
        top: length(e.top),
        bottom: length(e.bottom),
    }
}

fn edges_lpa(e: Edges) -> taffy::Rect<LengthPercentageAuto> {
    taffy::Rect {
        left: length(e.left),
        right: length(e.right),
        top: length(e.top),
        bottom: length(e.bottom),
    }
}

fn dim(v: Option<f64>) -> Dimension {
    v.map_or_else(auto, length)
}

fn lpa(v: Option<f64>) -> LengthPercentageAuto {
    v.map_or_else(auto, length)
}

fn map_align(a: AlignItems) -> TAlignItems {
    match a {
        AlignItems::Start => TAlignItems::FLEX_START,
        AlignItems::Center => TAlignItems::CENTER,
        AlignItems::End => TAlignItems::FLEX_END,
        AlignItems::Stretch => TAlignItems::STRETCH,
        AlignItems::Baseline => TAlignItems::BASELINE,
    }
}

fn map_justify(j: JustifyContent) -> TJustifyContent {
    match j {
        JustifyContent::Start => TJustifyContent::FLEX_START,
        JustifyContent::Center => TJustifyContent::CENTER,
        JustifyContent::End => TJustifyContent::FLEX_END,
        JustifyContent::SpaceBetween => TJustifyContent::SPACE_BETWEEN,
        JustifyContent::SpaceAround => TJustifyContent::SPACE_AROUND,
        JustifyContent::SpaceEvenly => TJustifyContent::SPACE_EVENLY,
    }
}

fn base_style(p: &LayoutProps) -> Style {
    Style {
        flex_direction: match p.direction {
            FlexDirection::Row => TFlexDirection::Row,
            FlexDirection::Column => TFlexDirection::Column,
        },
        gap: Size {
            width: length(p.gap),
            height: length(p.gap),
        },
        padding: edges_lp(p.padding),
        margin: edges_lpa(p.margin),
        size: Size {
            width: dim(p.width),
            height: dim(p.height),
        },
        min_size: Size {
            width: lpa(p.min_width),
            height: lpa(p.min_height),
        },
        max_size: Size {
            width: lpa(p.max_width),
            height: lpa(p.max_height),
        },
        flex_grow: p.flex_grow.max(0.0),
        flex_shrink: p.flex_shrink.max(0.0),
        justify_content: p
            .justify_content
            .map_or(TJustifyContent::NORMAL, map_justify),
        ..Default::default()
    }
}

fn measure_leaf(
    inputs: taffy::LayoutInput,
    ctx: Option<&mut Leaf>,
    style: &Style,
) -> taffy::LayoutOutput {
    let ctx = ctx.map(|c| &*c);
    let mut out = taffy::compute_leaf_layout(
        inputs,
        style,
        |_, _| 0.0,
        |known, available| match ctx {
            None => Size {
                width: known.width.unwrap_or(0.0),
                height: known.height.unwrap_or(0.0),
            },
            Some(Leaf::Icon { width, height }) => Size {
                width: known.width.unwrap_or(*width as f32),
                height: known.height.unwrap_or(*height as f32),
            },
            Some(Leaf::Text {
                width,
                min_width,
                ellipsis,
                line_height,
                ..
            }) => {
                let w = known.width.unwrap_or_else(|| match available.width {
                    AvailableSpace::MinContent => *min_width as f32,
                    AvailableSpace::MaxContent => *width as f32,
                    AvailableSpace::Definite(a) if *ellipsis => {
                        (*width as f32).min(a.max(*min_width as f32))
                    }
                    AvailableSpace::Definite(_) => *width as f32,
                });
                Size {
                    width: w,
                    height: known.height.unwrap_or(*line_height as f32),
                }
            }
        },
    );
    if let Some(Leaf::Text { baseline, .. }) = ctx {
        let b = Some(*baseline as f32);
        out.baselines.first = b;
        out.baselines.last = b;
    }
    out
}

// ---------------------------------------------------------------------------
// Output
// ---------------------------------------------------------------------------

/// `frame` inset by `pad`, never negative in size.
pub fn content_rect(frame: Rect, pad: Edges) -> Rect {
    Rect::new(
        frame.x + pad.left,
        frame.y + pad.top,
        (frame.w - pad.left - pad.right).max(0.0),
        (frame.h - pad.top - pad.bottom).max(0.0),
    )
}

fn emit(
    tree: &TaffyTree<Leaf>,
    built: &Built<'_>,
    parent_origin: (f64, f64),
    clip: Rect,
    parent: Option<usize>,
    nodes: &mut Vec<LayoutNode>,
    hits: &mut Vec<HitEntry>,
) {
    let layout = tree.layout(built.id).expect("layout");
    let frame = Rect::new(
        parent_origin.0 + f64::from(layout.location.x),
        parent_origin.1 + f64::from(layout.location.y),
        f64::from(layout.size.width),
        f64::from(layout.size.height),
    );

    let mut child_parent = parent;
    if let Source::User(node, text) = &built.source {
        child_parent = Some(nodes.len());
        let content_w = f64::from(
            layout.size.width
                - layout.padding.left
                - layout.padding.right
                - layout.border.left
                - layout.border.right,
        );
        let (content, baseline, truncated) = match (&node.kind, text) {
            (
                NodeKind::Text {
                    content,
                    font,
                    ellipsis,
                },
                Some(m),
            ) => (
                LayoutContent::Text {
                    content: content.clone(),
                    font: font.clone(),
                    ellipsis: *ellipsis,
                    text_width: m.metrics.width,
                },
                Some(f64::from(layout.padding.top + layout.border.top) + m.metrics.baseline),
                *ellipsis && content_w < m.metrics.width - 0.5,
            ),
            (
                NodeKind::Icon {
                    source,
                    size,
                    weight,
                },
                _,
            ) => (
                LayoutContent::Icon {
                    source: source.clone(),
                    size: *size,
                    weight: *weight,
                },
                None,
                false,
            ),
            (NodeKind::Spacer, _) => (LayoutContent::Spacer, None, false),
            _ => (LayoutContent::Container, None, false),
        };
        nodes.push(LayoutNode {
            parent,
            widget_id: node.widget_id,
            generation: node.generation,
            key: node.key.clone(),
            frame,
            content_rect: content_rect(frame, node.layout.padding),
            clip_rect: clip,
            baseline,
            truncated,
            style: node.style.clone(),
            hover_style: node.hover_style.clone(),
            backdrop: node.backdrop,
            transition: node.transition,
            interactive: node.interactive,
            content,
        });
        if node.interactive.any() || node.hover_style.is_some() {
            let r = frame.intersect(clip);
            if !r.is_empty() {
                hits.push(HitEntry {
                    widget_id: node.widget_id,
                    generation: node.generation,
                    node_key: node.key.clone(),
                    rect: r,
                    visible_rect: r,
                    interactive: node.interactive,
                    has_hover_style: node.hover_style.is_some(),
                });
            }
        }
    }

    let child_clip = if built.clips {
        clip.intersect(frame)
    } else {
        clip
    };
    for child in &built.children {
        emit(
            tree,
            child,
            (frame.x, frame.y),
            child_clip,
            child_parent,
            nodes,
            hits,
        );
    }
}
