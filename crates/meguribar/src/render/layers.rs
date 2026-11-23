//! `ContentHostView`: the front, layer-hosting sibling (§5.1, §5.3).
//!
//! The view hosts a root `CALayer` given with `setLayer` before
//! `setWantsLayer(true)` (so AppKit keeps it instead of making its own) with
//! `geometryFlipped`, so layout frames go in unchanged. The view itself is
//! flipped, as in the probe: AppKit resets the hosted layer's
//! `geometryFlipped` to match a non-flipped view. It never gets subviews. Per node, back to front:
//!
//! - clip layer: `frame = clip_rect`, `masksToBounds` (every clipping
//!   ancestor is already folded into `clip_rect`);
//! - body layer: the border box, with `backgroundColor`, border, corner
//!   radius, and opacity; a `CAGradientLayer` sublayer for gradients;
//! - content layer: text or icon. A8 masks show through a solid layer
//!   colored with `text_color` / `icon_color`, so color changes animate
//!   without re-rasterizing; RGBA images (emoji lines, app icons) are the
//!   layer's `contents`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, Message};
use objc2_app_kit::NSView;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect};
use objc2_core_graphics::{CGColor, CGImage};
use objc2_foundation::{NSArray, NSNumber, NSString, NSValue};
use objc2_quartz_core::{
    CABasicAnimation, CAGradientLayer, CALayer, CAMediaTiming, CAMediaTimingFunction,
    CATransaction, kCAMediaTimingFunctionEaseInEaseOut,
};

use super::backdrop::{BackdropItem, FlippedView};
use super::icons::{IconCache, IconImage, IconState};
use super::text::{RenderedText, TEXT_BITMAP_INSET, TextBitmapCache};
use super::{
    NodeId, backdrop_fallback, border_width_points, composite_over, effective_style,
    gradient_points, inherited_opacity, nested_glass, node_id, node_parents, node_radius, ns_rect,
};
use crate::layout::{LayoutContent, LayoutNode};
use crate::model::{Backdrop, Color, Gradient, Rect};

/// Backdrops at or below this inherited opacity are not drawn at all.
const BACKDROP_MIN_OPACITY: f32 = 0.001;

/// Runs `f` in a `CATransaction` with implicit actions disabled: manual
/// layers would otherwise animate every change for 0.25 s.
pub fn with_transaction<R>(f: impl FnOnce() -> R) -> R {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    let r = f();
    CATransaction::commit();
    r
}

pub fn cg_color(c: Color) -> CFRetained<CGColor> {
    CGColor::new_srgb(
        f64::from(c.r),
        f64::from(c.g),
        f64::from(c.b),
        f64::from(c.a),
    )
}

fn as_object<T: AsRef<AnyObject> + ?Sized>(v: &T) -> &AnyObject {
    v.as_ref()
}

/// What the backdrop host must show this frame.
#[derive(Debug, Default)]
pub struct ApplyPlan {
    pub backdrops: Vec<BackdropItem>,
    /// Glass nodes inside another glass node (drawn without glass).
    pub nested_glass: Vec<NodeId>,
}

#[derive(Debug, Clone)]
enum ContentImage {
    Mask(CFRetained<CGImage>),
    Color(CFRetained<CGImage>),
}

impl ContentImage {
    fn image(&self) -> &CGImage {
        match self {
            Self::Mask(i) | Self::Color(i) => i,
        }
    }

    fn same(&self, other: &Self) -> bool {
        matches!(
            (self, other),
            (Self::Mask(_), Self::Mask(_)) | (Self::Color(_), Self::Color(_))
        ) && std::ptr::eq(self.image(), other.image())
    }
}

#[derive(Debug, Clone)]
struct Content {
    /// In body coordinates.
    frame: Rect,
    /// Mask tint (unused for color images).
    color: Color,
    image: ContentImage,
}

/// Model values last applied to a node, for diffing and animation.
#[derive(Debug, Clone)]
struct Applied {
    clip: Rect,
    /// Body frame in clip coordinates.
    body: Rect,
    bg: Option<Color>,
    gradient: Option<Gradient>,
    border_color: Option<Color>,
    border_width: f64,
    radius: f64,
    opacity: f32,
    content: Option<Content>,
}

struct NodeLayers {
    clip: Retained<CALayer>,
    body: Retained<CALayer>,
    gradient: Option<Retained<CAGradientLayer>>,
    content: Option<(Retained<CALayer>, Retained<CALayer>)>,
    last: Applied,
}

pub struct ContentHost {
    view: Retained<FlippedView>,
    root: Retained<CALayer>,
    nodes: HashMap<NodeId, NodeLayers>,
    order: Vec<NodeId>,
    text: TextBitmapCache,
    icons: Arc<IconCache>,
    scale: f64,
}

impl ContentHost {
    pub fn new(mtm: MainThreadMarker, size: (f64, f64), scale: f64, icons: Arc<IconCache>) -> Self {
        let frame = ns_rect(Rect::new(0.0, 0.0, size.0, size.1));
        let view = FlippedView::new(mtm, frame);
        let root = CALayer::new();
        root.setGeometryFlipped(true);
        root.setFrame(frame);
        root.setContentsScale(scale);
        // Layer-hosting: the layer first, then `wantsLayer` (probe §4).
        view.setLayer(Some(&root));
        view.setWantsLayer(true);
        Self {
            view,
            root,
            nodes: HashMap::new(),
            order: Vec::new(),
            text: TextBitmapCache::new(),
            icons,
            scale: sane_scale(scale),
        }
    }

    pub fn view(&self) -> &NSView {
        &self.view
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn set_frame(&mut self, origin_y: f64, size: (f64, f64)) {
        let view_frame = ns_rect(Rect::new(0.0, origin_y, size.0, size.1));
        let local = ns_rect(Rect::new(0.0, 0.0, size.0, size.1));
        self.view.setFrame(view_frame);
        self.root.setFrame(local);
    }

    pub fn set_scale(&mut self, scale: f64) {
        let scale = sane_scale(scale);
        if scale == self.scale {
            return;
        }
        self.scale = scale;
        self.text.clear();
        self.root.setContentsScale(scale);
        for n in self.nodes.values_mut() {
            for l in [&n.clip, &n.body] {
                l.setContentsScale(scale);
            }
            if let Some(g) = &n.gradient {
                g.setContentsScale(scale);
            }
            if let Some((content, mask)) = &n.content {
                content.setContentsScale(scale);
                mask.setContentsScale(scale);
            }
            // Forces new bitmaps at the new scale on the next apply.
            n.last.content = None;
        }
    }

    pub fn detach(&mut self) {
        for n in self.nodes.values() {
            n.clip.removeFromSuperlayer();
        }
        self.nodes.clear();
        self.order.clear();
        self.view.removeFromSuperview();
    }

    /// Diffs `nodes` into the layer tree (call inside [`with_transaction`]).
    pub fn apply(
        &mut self,
        nodes: &[LayoutNode],
        hovered: Option<(u64, &str)>,
        scale: f64,
        backdrops_off: bool,
    ) -> ApplyPlan {
        self.set_scale(scale);
        let scale = self.scale;
        let parents = node_parents(nodes);
        let nested = nested_glass(nodes, &parents);
        let styles: Vec<_> = nodes.iter().map(|n| effective_style(n, hovered)).collect();
        let own_opacity: Vec<f32> = styles.iter().map(|s| s.opacity.unwrap_or(1.0)).collect();
        let opacity = inherited_opacity(&own_opacity, &parents);

        let mut plan = ApplyPlan::default();
        let mut seen: HashSet<NodeId> = HashSet::new();
        let mut order: Vec<NodeId> = Vec::with_capacity(nodes.len());

        for (i, node) in nodes.iter().enumerate() {
            let mut id = node_id(node);
            let mut dup = 1;
            while seen.contains(&id) {
                dup += 1;
                id = (node.widget_id, format!("{}#{dup}", node.key));
            }
            seen.insert(id.clone());

            let style = &styles[i];
            let backdrop = if nested[i] {
                plan.nested_glass.push(id.clone());
                Backdrop::None
            } else {
                node.backdrop
            };
            let radius = node_radius(style, &backdrop, node.frame);
            let visible = node.frame.intersect(node.clip_rect);
            if wants_backdrop(&backdrop, backdrops_off, visible, opacity[i]) {
                plan.backdrops.push(BackdropItem {
                    id: id.clone(),
                    rect: visible,
                    radius,
                    backdrop,
                    opacity: opacity[i],
                });
            }

            let mut bg = style.bg;
            if backdrops_off && let Some(fallback) = backdrop_fallback(&backdrop) {
                bg = Some(composite_over(bg.unwrap_or(Color::TRANSPARENT), fallback));
            }
            let border_color = style.border_color.filter(|c| c.a > 0.0);
            let border_width = if border_color.is_some() {
                border_width_points(style.border_width.unwrap_or(0.0), scale)
            } else {
                0.0
            };
            let content = self.content_for(node, style, scale);
            let draws = bg.is_some_and(|c| c.a > 0.0)
                || style.gradient.is_some()
                || border_width > 0.0
                || content.is_some();
            if !draws || node.clip_rect.is_empty() {
                continue;
            }

            let clip = node.clip_rect;
            let desired = Applied {
                clip,
                body: Rect::new(
                    node.frame.x - clip.x,
                    node.frame.y - clip.y,
                    node.frame.w,
                    node.frame.h,
                ),
                bg,
                gradient: style.gradient.clone(),
                border_color,
                border_width,
                radius,
                opacity: opacity[i],
                content,
            };
            let animate = node
                .transition
                .map(|t| t.duration_s)
                .filter(|d| d.is_finite() && *d > 0.0);
            let geometry = geometry_animates(&backdrop, backdrops_off);
            match self.nodes.get_mut(&id) {
                Some(layers) => update(layers, desired, animate, geometry, scale),
                None => {
                    let layers = create(desired, scale);
                    self.nodes.insert(id.clone(), layers);
                }
            }
            order.push(id);
        }

        let live: HashSet<&NodeId> = order.iter().collect();
        self.nodes.retain(|id, n| {
            let keep = live.contains(id);
            if !keep {
                n.clip.removeFromSuperlayer();
            }
            keep
        });
        if order != self.order {
            let clips: Vec<&CALayer> = order.iter().map(|id| &*self.nodes[id].clip).collect();
            let array = NSArray::from_slice(&clips);
            // SAFETY: an array of CALayers that this host owns.
            unsafe { self.root.setSublayers(Some(&array)) };
            self.order = order;
        }
        plan
    }

    fn content_for(
        &mut self,
        node: &LayoutNode,
        style: &crate::model::VisualStyle,
        scale: f64,
    ) -> Option<Content> {
        match &node.content {
            LayoutContent::Text {
                content,
                font,
                text_width,
                ..
            } => {
                let fm = self.text.font_metrics(font);
                let top = node.baseline.map_or(0.0, |b| b - fm.ascent);
                let (x, max_width) = text_placement(node, *text_width);
                let color = style.text_color.unwrap_or(Color::WHITE);
                let rendered = self.text.render(content, font, max_width, scale, color)?;
                let (lw, lh) = rendered.logical_size();
                let frame = snap_content_frame(
                    node.frame,
                    Rect::new(x - TEXT_BITMAP_INSET, top - TEXT_BITMAP_INSET, lw, lh),
                    scale,
                );
                Some(Content {
                    frame,
                    color,
                    image: match rendered {
                        RenderedText::AlphaMask { image, .. } => ContentImage::Mask(image),
                        RenderedText::Rgba { image, .. } => ContentImage::Color(image),
                    },
                })
            }
            LayoutContent::Icon {
                source,
                size,
                weight,
            } => {
                let IconState::Ready(img) = self.icons.lookup(source, *size, *weight, scale) else {
                    return None;
                };
                let (pw, ph) = img.pixel_size();
                let frame = snap_content_frame(
                    node.frame,
                    icon_frame(node, pw as f64 / scale, ph as f64 / scale),
                    scale,
                );
                let color = style
                    .icon_color
                    .or(style.text_color)
                    .unwrap_or(Color::WHITE);
                Some(Content {
                    frame,
                    color,
                    image: match img {
                        IconImage::Mask(i) => ContentImage::Mask(i),
                        IconImage::Color(i) => ContentImage::Color(i),
                    },
                })
            }
            LayoutContent::Container | LayoutContent::Spacer => None,
        }
    }
}

/// Left edge of a text line in body coordinates (the node's border box) and
/// the width it is truncated to. The line starts at the content box; an
/// untruncated line narrower than the content box (a fixed `width`) is
/// centered in it.
pub fn text_placement(node: &LayoutNode, text_width: f64) -> (f64, Option<f64>) {
    let content = node.content_rect;
    let x = content.x - node.frame.x;
    if node.truncated {
        (x, Some(content.w))
    } else {
        (x + ((content.w - text_width) / 2.0).max(0.0), None)
    }
}

/// An icon's `w x h` frame in body coordinates: centered in the content box.
pub fn icon_frame(node: &LayoutNode, w: f64, h: f64) -> Rect {
    let content = node.content_rect;
    Rect::new(
        content.x - node.frame.x + (content.w - w) / 2.0,
        content.y - node.frame.y + (content.h - h) / 2.0,
        w,
        h,
    )
}

/// `v` rounded to the nearest device pixel.
pub fn snap_to_pixel(v: f64, scale: f64) -> f64 {
    let scale = sane_scale(scale);
    (v * scale).round() / scale
}

/// Moves a content frame (body coordinates) so its panel-local origin sits
/// on a device pixel: a bitmap drawn pixel for pixel at a fractional
/// position is resampled bilinearly, which blurs A8 text on 1x screens.
pub fn snap_content_frame(body: Rect, local: Rect, scale: f64) -> Rect {
    Rect::new(
        snap_to_pixel(body.x + local.x, scale) - body.x,
        snap_to_pixel(body.y + local.y, scale) - body.y,
        local.w,
        local.h,
    )
}

/// Whether a node gets a glass / blur view this frame: it has a backdrop,
/// backdrops are on, and it is visible (on screen and not faded out by its
/// group opacity).
pub fn wants_backdrop(
    backdrop: &Backdrop,
    backdrops_off: bool,
    visible: Rect,
    opacity: f32,
) -> bool {
    !matches!(backdrop, Backdrop::None)
        && !backdrops_off
        && !visible.is_empty()
        && opacity > BACKDROP_MIN_OPACITY
}

/// Whether a node's layers may animate position and size. A node with a
/// glass or blur view behind it never does: AppKit views move with
/// `setFrame` at once, so animated layers would drift off their backdrop.
pub fn geometry_animates(backdrop: &Backdrop, backdrops_off: bool) -> bool {
    backdrops_off || matches!(backdrop, Backdrop::None)
}

fn sane_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn opt_cg(c: Option<Color>) -> Option<CFRetained<CGColor>> {
    c.map(cg_color)
}

fn create(desired: Applied, scale: f64) -> NodeLayers {
    let clip = CALayer::new();
    clip.setMasksToBounds(true);
    clip.setContentsScale(scale);
    let body = CALayer::new();
    body.setContentsScale(scale);
    clip.addSublayer(&body);
    let mut layers = NodeLayers {
        clip,
        body,
        gradient: None,
        content: None,
        last: desired.clone(),
    };
    set_geometry(&layers, &desired);
    set_paint(&mut layers, &desired, scale);
    set_content(&mut layers, desired.content.as_ref(), scale);
    layers
}

fn set_geometry(layers: &NodeLayers, d: &Applied) {
    layers.clip.setFrame(ns_rect(d.clip));
    layers.body.setFrame(ns_rect(d.body));
    if let Some(g) = &layers.gradient {
        g.setFrame(ns_rect(Rect::new(0.0, 0.0, d.body.w, d.body.h)));
    }
}

fn set_paint(layers: &mut NodeLayers, d: &Applied, scale: f64) {
    let body = &layers.body;
    body.setBackgroundColor(opt_cg(d.bg).as_deref());
    body.setCornerRadius(d.radius);
    body.setBorderWidth(d.border_width);
    body.setBorderColor(opt_cg(d.border_color).as_deref());
    body.setOpacity(d.opacity);
    match &d.gradient {
        Some(gradient) => {
            let g = layers.gradient.get_or_insert_with(|| {
                let g = CAGradientLayer::new();
                g.setContentsScale(scale);
                g.setMasksToBounds(true);
                // SAFETY: inserting our own layer.
                layers.body.insertSublayer_atIndex(&g, 0);
                g
            });
            g.setFrame(ns_rect(Rect::new(0.0, 0.0, d.body.w, d.body.h)));
            g.setCornerRadius(d.radius);
            set_gradient(g, gradient);
        }
        None => {
            if let Some(g) = layers.gradient.take() {
                g.removeFromSuperlayer();
            }
        }
    }
}

fn set_gradient(layer: &CAGradientLayer, gradient: &Gradient) {
    let colors: Vec<CFRetained<CGColor>> =
        gradient.stops.iter().map(|(_, c)| cg_color(*c)).collect();
    let objs: Vec<&AnyObject> = colors.iter().map(|c| as_object(&**c)).collect();
    let colors_array = NSArray::from_slice(&objs);
    let locations: Vec<Retained<NSNumber>> = gradient
        .stops
        .iter()
        .map(|(p, _)| NSNumber::new_f64(f64::from(p.clamp(0.0, 1.0))))
        .collect();
    let locations = NSArray::from_retained_slice(&locations);
    let ((sx, sy), (ex, ey)) = gradient_points(gradient.angle_deg);
    // SAFETY: an array of CGColors, as `colors` requires.
    unsafe { layer.setColors(Some(&colors_array)) };
    layer.setLocations(Some(&locations));
    layer.setStartPoint(CGPoint::new(sx, sy));
    layer.setEndPoint(CGPoint::new(ex, ey));
}

fn set_content(layers: &mut NodeLayers, content: Option<&Content>, scale: f64) {
    let Some(c) = content else {
        if let Some((layer, _)) = &layers.content {
            layer.setHidden(true);
        }
        return;
    };
    let (layer, mask) = layers.content.get_or_insert_with(|| {
        let layer = CALayer::new();
        let mask = CALayer::new();
        layer.setContentsScale(scale);
        mask.setContentsScale(scale);
        layers.body.addSublayer(&layer);
        (layer, mask)
    });
    layer.setHidden(false);
    layer.setFrame(ns_rect(c.frame));
    match &c.image {
        ContentImage::Mask(image) => {
            mask.setFrame(ns_rect(Rect::new(0.0, 0.0, c.frame.w, c.frame.h)));
            mask.setContentsScale(scale);
            // SAFETY: a CGImage is valid layer contents.
            unsafe {
                mask.setContents(Some(as_object(&**image)));
                layer.setContents(None);
                layer.setMask(Some(mask));
            }
            layer.setBackgroundColor(Some(&cg_color(c.color)));
        }
        ContentImage::Color(image) => {
            layer.setBackgroundColor(None);
            // SAFETY: a CGImage is valid layer contents.
            unsafe {
                layer.setMask(None);
                layer.setContents(Some(as_object(&**image)));
            }
        }
    }
}

/// Applies `d` over the last values, with explicit animations for changed
/// animatable properties when `duration` is set.
fn update(
    layers: &mut NodeLayers,
    d: Applied,
    duration: Option<f64>,
    geometry_animates: bool,
    scale: f64,
) {
    let last = layers.last.clone();
    if let Some(dur) = duration {
        animate_body(layers, &last, &d, dur, geometry_animates);
    }
    if last.clip != d.clip || last.body != d.body {
        set_geometry(layers, &d);
    }
    let paint_changed = last.bg != d.bg
        || last.gradient != d.gradient
        || last.border_color != d.border_color
        || last.border_width != d.border_width
        || last.radius != d.radius
        || last.opacity != d.opacity
        || last.body.w != d.body.w
        || last.body.h != d.body.h;
    if paint_changed {
        set_paint(layers, &d, scale);
    }
    let content_changed = match (&last.content, &d.content) {
        (None, None) => false,
        (Some(a), Some(b)) => a.frame != b.frame || a.color != b.color || !a.image.same(&b.image),
        _ => true,
    };
    if content_changed {
        if let (Some(dur), Some((layer, _)), Some(old), Some(new)) =
            (duration, &layers.content, &last.content, &d.content)
        {
            animate_content(layer, old, new, dur, geometry_animates);
        }
        set_content(layers, d.content.as_ref(), scale);
    }
    layers.last = d;
}

fn basic_animation(key: &str, duration: f64) -> Retained<CABasicAnimation> {
    let anim = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str(key)));
    anim.setDuration(duration);
    // SAFETY: a documented timing function name.
    let timing =
        CAMediaTimingFunction::functionWithName(unsafe { kCAMediaTimingFunctionEaseInEaseOut });
    anim.setTimingFunction(Some(&timing));
    anim
}

fn add_animation(layer: &CALayer, key: &str, from: &AnyObject, to: &AnyObject, duration: f64) {
    let anim = basic_animation(key, duration);
    // SAFETY: values of the type the key path animates.
    unsafe {
        anim.setFromValue(Some(from));
        anim.setToValue(Some(to));
    }
    layer.addAnimation_forKey(&anim, Some(&NSString::from_str(key)));
}

/// Current on-screen value: the presentation layer when an animation is in
/// flight, the model value otherwise.
fn presented(layer: &CALayer) -> Retained<CALayer> {
    // SAFETY: plain getter; `None` when nothing was committed yet.
    unsafe { layer.presentationLayer() }.unwrap_or_else(|| layer.retain())
}

fn animate_color(
    layer: &CALayer,
    key: &str,
    from: Option<Retained<CGColor>>,
    to: Option<Color>,
    dur: f64,
) {
    let clear = cg_color(Color::TRANSPARENT);
    let to = cg_color(to.unwrap_or(Color::TRANSPARENT));
    match &from {
        Some(f) => add_animation(layer, key, as_object(&**f), as_object(&*to), dur),
        None => add_animation(layer, key, as_object(&*clear), as_object(&*to), dur),
    }
}

fn animate_body(layers: &NodeLayers, last: &Applied, d: &Applied, dur: f64, geometry: bool) {
    let body = &layers.body;
    let pres = presented(body);
    if last.bg != d.bg {
        animate_color(body, "backgroundColor", pres.backgroundColor(), d.bg, dur);
    }
    if last.border_color != d.border_color {
        animate_color(body, "borderColor", pres.borderColor(), d.border_color, dur);
    }
    if last.opacity != d.opacity {
        let from = NSNumber::new_f32(pres.opacity());
        let to = NSNumber::new_f32(d.opacity);
        add_animation(body, "opacity", &from, &to, dur);
    }
    if geometry && last.body != d.body && last.clip == d.clip {
        let to = ns_rect(d.body);
        let to_pos = CGPoint::new(
            to.origin.x + to.size.width / 2.0,
            to.origin.y + to.size.height / 2.0,
        );
        let to_bounds = CGRect::new(CGPoint::ZERO, to.size);
        // SAFETY: NSValue boxes of CGPoint / CGRect, as `position` / `bounds` take.
        unsafe {
            if last.body.x != d.body.x
                || last.body.y != d.body.y
                || last.body.w != d.body.w
                || last.body.h != d.body.h
            {
                let from = NSValue::valueWithPoint(pres.position());
                let to = NSValue::valueWithPoint(to_pos);
                add_animation(body, "position", &from, &to, dur);
            }
            if last.body.w != d.body.w || last.body.h != d.body.h {
                let from = NSValue::valueWithRect(pres.bounds());
                let to = NSValue::valueWithRect(to_bounds);
                add_animation(body, "bounds", &from, &to, dur);
            }
        }
    }
}

fn animate_content(layer: &CALayer, old: &Content, new: &Content, dur: f64, geometry: bool) {
    let pres = presented(layer);
    let both_masks =
        matches!(old.image, ContentImage::Mask(_)) && matches!(new.image, ContentImage::Mask(_));
    if both_masks && old.color != new.color {
        animate_color(
            layer,
            "backgroundColor",
            pres.backgroundColor(),
            Some(new.color),
            dur,
        );
    }
    if geometry
        && (old.frame.x != new.frame.x || old.frame.y != new.frame.y)
        && old.frame.w == new.frame.w
        && old.frame.h == new.frame.h
    {
        let to = ns_rect(new.frame);
        let to_pos = CGPoint::new(
            to.origin.x + to.size.width / 2.0,
            to.origin.y + to.size.height / 2.0,
        );
        // SAFETY: NSValue boxes of CGPoint, as `position` takes.
        unsafe {
            let from = NSValue::valueWithPoint(pres.position());
            let to = NSValue::valueWithPoint(to_pos);
            add_animation(layer, "position", &from, &to, dur);
        }
    }
}
