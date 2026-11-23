//! Drawing a [`ComputedLayout`] into a bar panel (`docs/design/bar.md` §5).
//!
//! [`PanelRenderer::attach`] adds two siblings to the panel's root view:
//!
//! ```text
//! root_view (BarRootView, flipped)
//!  ├─ [0] BackdropHostView (flipped): NSGlassEffectContainerView.contentView
//!  │       └─ NSGlassEffectView × N, NSVisualEffectView × M
//!  └─ [1] ContentHostView (layer-hosting, geometryFlipped root CALayer)
//!          └─ per node: clip layer → body layer (bg / gradient / border)
//!                                     └─ content layer (text or icon)
//! ```
//!
//! Every apply runs in one `CATransaction` with actions disabled; only nodes
//! with a `transition` get explicit `CABasicAnimation`s, from the
//! presentation values so interrupted animations never jump.
//!
//! Node layers are flat (one clip layer per node, back to front) because
//! [`ComputedLayout`] is flat: frames are panel-local and `clip_rect` already
//! folds in every clipping ancestor. The tree matters only for group
//! opacity and glass nesting, which follow [`LayoutNode::parent`].

mod backdrop;
mod icons;
mod layers;
mod lru;
#[cfg(test)]
mod tests;
mod text;

use std::sync::Arc;

use objc2::rc::Retained;
use objc2::{MainThreadMarker, Message};
use objc2_app_kit::{NSView, NSWindowOrderingMode};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};

pub use backdrop::{BackdropHost, BackdropItem, BackdropLayer, FlippedView, backdrop_layering};
pub use icons::{IconCache, IconImage, IconKey, IconState, fit_rect, symbol_size};
pub use layers::{
    ContentHost, geometry_animates, icon_frame, snap_content_frame, snap_to_pixel, text_placement,
    wants_backdrop,
};
pub use lru::Lru;
pub use text::{
    CoreTextMeasurer, ELLIPSIS, FontMetrics, RenderedText, TEXT_BITMAP_INSET, TextBitmapCache,
    TextKey, create_font, is_system_family, line_has_color_glyphs, line_width, make_line,
};

use crate::layout::{ComputedLayout, LayoutNode};
use crate::model::{Backdrop, Color, Rect, VisualStyle};

/// `(widget_id, key)`: the identity a node's views and layers keep across
/// frames (§5.3).
pub type NodeId = (u64, String);

pub fn node_id(node: &LayoutNode) -> NodeId {
    (node.widget_id, node.key.clone())
}

pub(crate) fn ns_rect(r: Rect) -> CGRect {
    CGRect::new(
        CGPoint::new(r.x, r.y),
        CGSize::new(r.w.max(0.0), r.h.max(0.0)),
    )
}

// ---------------------------------------------------------------------------
// Pure style math
// ---------------------------------------------------------------------------

/// `base ⊕ hover` when `hovered` is this node and it has a hover style.
pub fn effective_style(node: &LayoutNode, hovered: Option<(u64, &str)>) -> VisualStyle {
    match (&node.hover_style, hovered) {
        (Some(hover), Some((id, key))) if id == node.widget_id && key == node.key => {
            node.style.merged(hover)
        }
        _ => node.style.clone(),
    }
}

/// CSS-like gradient angle to `CAGradientLayer` `(startPoint, endPoint)` in
/// the layer's unit space with a top-left origin (the content root is
/// `geometryFlipped`): 0° runs bottom → top, 90° left → right, 180° top →
/// bottom. The line is stretched until it meets the unit square's edges, so
/// 45° runs corner to corner.
pub fn gradient_points(angle_deg: f32) -> ((f64, f64), (f64, f64)) {
    let rad = f64::from(angle_deg).to_radians();
    let (dx, dy) = (rad.sin(), -rad.cos());
    let m = dx.abs().max(dy.abs());
    let (dx, dy) = if m > 1e-9 {
        (dx / m, dy / m)
    } else {
        (0.0, 1.0)
    };
    let clean = |v: f64| if v.abs() < 1e-9 { 0.0 } else { v };
    (
        (clean(0.5 - dx / 2.0), clean(0.5 - dy / 2.0)),
        (clean(0.5 + dx / 2.0), clean(0.5 + dy / 2.0)),
    )
}

/// Corner radius of a node: explicit `radius`, or a pill for glass. Clamped
/// to half the short side.
pub fn node_radius(style: &VisualStyle, backdrop: &Backdrop, frame: Rect) -> f64 {
    let r = match (style.radius, backdrop) {
        (Some(r), _) => r,
        (None, Backdrop::Glass { .. }) => frame.h / 2.0,
        (None, _) => 0.0,
    };
    r.clamp(0.0, (frame.w.min(frame.h) / 2.0).max(0.0))
}

/// Border width in points: a positive width thinner than one device pixel
/// (e.g. `0.5` on a 1x screen) becomes exactly one pixel (`1 / scale`).
pub fn border_width_points(width: f64, scale: f64) -> f64 {
    if !(width.is_finite() && width > 0.0) {
        return 0.0;
    }
    let px = 1.0 / if scale > 0.0 { scale } else { 1.0 };
    width.max(px)
}

/// Source-over compositing of straight-alpha colors.
pub fn composite_over(top: Color, bottom: Color) -> Color {
    let a = top.a + bottom.a * (1.0 - top.a);
    if a <= 0.0 {
        return Color::TRANSPARENT;
    }
    let ch = |t: f32, b: f32| (t * top.a + b * bottom.a * (1.0 - top.a)) / a;
    Color::rgba(
        ch(top.r, bottom.r),
        ch(top.g, bottom.g),
        ch(top.b, bottom.b),
        a,
    )
}

/// The opaque color a glass / blur node gets when Reduce Transparency or Low
/// Power Mode turns backdrops off: its tint (or a dark material gray) over
/// the material gray, fully opaque.
pub fn backdrop_fallback(backdrop: &Backdrop) -> Option<Color> {
    let base = Color::rgba(0.16, 0.16, 0.18, 1.0);
    match backdrop {
        Backdrop::None => None,
        Backdrop::Glass { tint, .. } => Some(match tint {
            Some(t) => composite_over(*t, base),
            None => base,
        }),
        Backdrop::Blur { .. } => Some(base),
    }
}

/// Parent of each node, as `layout::emit` recorded it.
pub fn node_parents(nodes: &[LayoutNode]) -> Vec<Option<usize>> {
    nodes.iter().map(|n| n.parent).collect()
}

/// For each node, whether it is a glass node with a glass ancestor (§5.1:
/// warn and give glass only to the outer one).
pub fn nested_glass(nodes: &[LayoutNode], parents: &[Option<usize>]) -> Vec<bool> {
    let is_glass = |i: usize| matches!(nodes[i].backdrop, Backdrop::Glass { .. });
    let mut has_glass_ancestor = vec![false; nodes.len()];
    for i in 0..nodes.len() {
        if let Some(p) = parents.get(i).copied().flatten() {
            has_glass_ancestor[i] = has_glass_ancestor[p] || is_glass(p);
        }
    }
    (0..nodes.len())
        .map(|i| is_glass(i) && has_glass_ancestor[i])
        .collect()
}

/// Opacity of each node multiplied by its ancestors'.
pub fn inherited_opacity(own: &[f32], parents: &[Option<usize>]) -> Vec<f32> {
    let mut out: Vec<f32> = Vec::with_capacity(own.len());
    for (i, o) in own.iter().enumerate() {
        let up = parents
            .get(i)
            .copied()
            .flatten()
            .and_then(|p| out.get(p).copied())
            .unwrap_or(1.0);
        out.push((o.clamp(0.0, 1.0)) * up);
    }
    out
}

// ---------------------------------------------------------------------------
// PanelRenderer
// ---------------------------------------------------------------------------

/// Owns one panel's backdrop and content views.
pub struct PanelRenderer {
    root_view: Option<Retained<NSView>>,
    backdrop: BackdropHost,
    content: ContentHost,
    origin_y: f64,
    size: (f64, f64),
}

impl PanelRenderer {
    /// Adds `BackdropHostView` at the back and `ContentHostView` at the front
    /// of `root_view` (§5.1).
    pub fn attach(
        mtm: MainThreadMarker,
        root_view: &NSView,
        size: (f64, f64),
        scale: f64,
        icons: Arc<IconCache>,
    ) -> Self {
        let backdrop = BackdropHost::new(mtm, size);
        let content = ContentHost::new(mtm, size, scale, icons);
        root_view.addSubview_positioned_relativeTo(
            backdrop.view(),
            NSWindowOrderingMode::Below,
            None,
        );
        root_view.addSubview_positioned_relativeTo(
            content.view(),
            NSWindowOrderingMode::Above,
            None,
        );
        Self {
            root_view: Some(root_view.retain()),
            backdrop,
            content,
            origin_y: 0.0,
            size,
        }
    }

    pub fn size(&self) -> (f64, f64) {
        self.size
    }

    pub fn resize(&mut self, size: (f64, f64)) {
        if size == self.size {
            return;
        }
        self.size = size;
        layers::with_transaction(|| {
            self.backdrop.set_frame(self.origin_y, size);
            self.content.set_frame(self.origin_y, size);
        });
    }

    pub fn set_backing_scale(&mut self, scale: f64) {
        layers::with_transaction(|| self.content.set_scale(scale));
    }

    pub fn apply(
        &mut self,
        layout: &ComputedLayout,
        hovered: Option<(u64, &str)>,
        scale: f64,
        reduce_transparency: bool,
        low_power_mode: bool,
        glass_spacing: f64,
    ) {
        if self.root_view.is_none() {
            return;
        }
        let origin_y = match layout.hit_map.fitts() {
            Some(crate::layout::FittsBand {
                edge: crate::layout::FittsEdge::Top,
                band,
            }) if band > 0.0 => band,
            _ => 0.0,
        };
        let backdrops_off = reduce_transparency || low_power_mode;
        layers::with_transaction(|| {
            if layout.local_size != self.size || origin_y != self.origin_y {
                self.size = layout.local_size;
                self.origin_y = origin_y;
                self.backdrop.set_frame(self.origin_y, self.size);
                self.content.set_frame(self.origin_y, self.size);
            }
            let plan = self
                .content
                .apply(&layout.nodes, hovered, scale, backdrops_off);
            self.backdrop.warn_nested(&plan.nested_glass);
            self.backdrop
                .apply(&plan.backdrops, glass_spacing, backdrops_off);
        });
    }

    /// Removes both views (monitor disconnect). The renderer is inert after.
    pub fn detach(&mut self) {
        if self.root_view.take().is_none() {
            return;
        }
        layers::with_transaction(|| {
            self.backdrop.detach();
            self.content.detach();
        });
    }

    pub fn glass_count(&self) -> usize {
        self.backdrop.glass_count()
    }

    pub fn blur_count(&self) -> usize {
        self.backdrop.blur_count()
    }

    pub fn layer_count(&self) -> usize {
        self.content.node_count()
    }
}

impl Drop for PanelRenderer {
    fn drop(&mut self) {
        self.detach();
    }
}
