//! `BackdropHostView`: the back sibling holding glass and blur views
//! (`docs/design/bar.md` §5.1, `docs/research/bar-appkit-probe.md` §4, §6).
//!
//! - `NSGlassEffectView`s go inside the `NSGlassEffectContainerView`'s
//!   `contentView` (the container only merges descendants of its
//!   `contentView`), sized with `setFrame` alone: no constraints, and no
//!   animated frames (the view and the content layers would drift apart).
//! - `NSVisualEffectView`s are `BehindWindow` with `state = Active`: the
//!   default follows the window's key state, and the bar is never key, so
//!   it would stay the flat inactive gray. They are siblings of the glass
//!   container, ordered by [`backdrop_layering`] so a blur bar behind a
//!   glass pill stays behind it.

use std::collections::{HashMap, HashSet};

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSColor, NSGlassEffectContainerView, NSGlassEffectView, NSGlassEffectViewStyle, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
};
use objc2_foundation::{NSArray, NSRect};

use super::{NodeId, ns_rect};
use crate::model::{Backdrop, BlurMaterial, Color, GlassStyle, Rect};

define_class!(
    // SAFETY: NSView has no subclassing requirements, and this class does not
    // implement Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MeguriBarFlippedView"]
    pub struct FlippedView;

    impl FlippedView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl FlippedView {
    pub fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: `-[NSView initWithFrame:]`, which never returns nil.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

/// A backdrop the content layers asked for this frame.
#[derive(Debug, Clone, PartialEq)]
pub struct BackdropItem {
    pub id: NodeId,
    /// Panel-local, already clipped.
    pub rect: Rect,
    pub radius: f64,
    pub backdrop: Backdrop,
    /// Inherited group opacity, `(0, 1]`.
    pub opacity: f32,
}

/// One subview of `BackdropHostView`, back to front.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackdropLayer {
    Blur(NodeId),
    /// The `NSGlassEffectContainerView` holding every glass view.
    Glass,
}

/// Back-to-front subviews of the host for `items` (themselves back to
/// front). All glass shares one container, so a blur can only be behind or
/// in front of all of it: behind when any glass comes after it (it would
/// cover that glass otherwise), in front when it comes after the last glass.
pub fn backdrop_layering(items: &[BackdropItem]) -> Vec<BackdropLayer> {
    let is_glass = |i: &BackdropItem| matches!(i.backdrop, Backdrop::Glass { .. });
    let last_glass = items.iter().rposition(is_glass);
    let blur = |i: &BackdropItem| {
        matches!(i.backdrop, Backdrop::Blur { .. }).then(|| BackdropLayer::Blur(i.id.clone()))
    };
    let Some(last_glass) = last_glass else {
        let mut out: Vec<BackdropLayer> = items.iter().filter_map(blur).collect();
        out.push(BackdropLayer::Glass);
        return out;
    };
    let mut out: Vec<BackdropLayer> = items[..last_glass].iter().filter_map(blur).collect();
    out.push(BackdropLayer::Glass);
    out.extend(items[last_glass + 1..].iter().filter_map(blur));
    out
}

pub fn glass_style(style: GlassStyle) -> NSGlassEffectViewStyle {
    match style {
        GlassStyle::Regular => NSGlassEffectViewStyle::Regular,
        GlassStyle::Clear => NSGlassEffectViewStyle::Clear,
    }
}

pub fn blur_material(material: BlurMaterial) -> NSVisualEffectMaterial {
    match material {
        BlurMaterial::HudWindow => NSVisualEffectMaterial::HUDWindow,
        BlurMaterial::Menu => NSVisualEffectMaterial::Menu,
        BlurMaterial::Popover => NSVisualEffectMaterial::Popover,
        BlurMaterial::Sidebar => NSVisualEffectMaterial::Sidebar,
        BlurMaterial::HeaderView => NSVisualEffectMaterial::HeaderView,
        BlurMaterial::UnderWindowBackground => NSVisualEffectMaterial::UnderWindowBackground,
    }
}

pub fn ns_color(c: Color) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(
        f64::from(c.r),
        f64::from(c.g),
        f64::from(c.b),
        f64::from(c.a),
    )
}

pub struct BackdropHost {
    mtm: MainThreadMarker,
    host: Retained<FlippedView>,
    container: Retained<NSGlassEffectContainerView>,
    glass_content: Retained<FlippedView>,
    glass: HashMap<NodeId, (Retained<NSGlassEffectView>, BackdropItem)>,
    blur: HashMap<NodeId, (Retained<NSVisualEffectView>, BackdropItem)>,
    spacing: f64,
    warned_nested: HashSet<NodeId>,
    /// Last applied host and glass subview orders.
    layering: Vec<BackdropLayer>,
    glass_order: Vec<NodeId>,
}

impl BackdropHost {
    pub fn new(mtm: MainThreadMarker, size: (f64, f64)) -> Self {
        let frame = ns_rect(Rect::new(0.0, 0.0, size.0, size.1));
        let host = FlippedView::new(mtm, frame);
        let container = NSGlassEffectContainerView::initWithFrame(
            NSGlassEffectContainerView::alloc(mtm),
            frame,
        );
        let glass_content = FlippedView::new(mtm, frame);
        container.setContentView(Some(&glass_content));
        container.setSpacing(0.0);
        host.addSubview(&container);
        Self {
            mtm,
            host,
            container,
            glass_content,
            glass: HashMap::new(),
            blur: HashMap::new(),
            spacing: 0.0,
            warned_nested: HashSet::new(),
            layering: vec![BackdropLayer::Glass],
            glass_order: Vec::new(),
        }
    }

    pub fn view(&self) -> &NSView {
        &self.host
    }

    pub fn set_frame(&mut self, origin_y: f64, size: (f64, f64)) {
        let host_frame = ns_rect(Rect::new(0.0, origin_y, size.0, size.1));
        let local = ns_rect(Rect::new(0.0, 0.0, size.0, size.1));
        self.host.setFrame(host_frame);
        self.container.setFrame(local);
        self.glass_content.setFrame(local);
    }

    /// Warns once about each glass node inside another glass node (only the
    /// outer one gets glass, §5.1). A node that stops being nested and comes
    /// back is warned about again.
    pub fn warn_nested(&mut self, nested: &[NodeId]) {
        let now: HashSet<&NodeId> = nested.iter().collect();
        self.warned_nested.retain(|id| now.contains(id));
        for id in nested {
            if self.warned_nested.insert(id.clone()) {
                eprintln!(
                    "meguribar: glass node {}/{} is inside another glass node; only the outer one gets glass",
                    id.0, id.1
                );
            }
        }
    }

    /// Syncs the glass and blur views with `items`. `disabled` (Reduce
    /// Transparency / Low Power) removes them all: the content layers draw
    /// opaque fallbacks instead.
    pub fn apply(&mut self, items: &[BackdropItem], spacing: f64, disabled: bool) {
        if (spacing - self.spacing).abs() > f64::EPSILON {
            self.container.setSpacing(spacing);
            self.spacing = spacing;
        }
        let items: &[BackdropItem] = if disabled { &[] } else { items };

        let mut seen_glass = HashSet::new();
        let mut seen_blur = HashSet::new();
        for item in items {
            match item.backdrop {
                Backdrop::Glass { .. } => {
                    seen_glass.insert(item.id.clone());
                    self.sync_glass(item);
                }
                Backdrop::Blur { .. } => {
                    seen_blur.insert(item.id.clone());
                    self.sync_blur(item);
                }
                Backdrop::None => {}
            }
        }
        self.glass.retain(|id, (view, _)| {
            let keep = seen_glass.contains(id);
            if !keep {
                view.removeFromSuperview();
            }
            keep
        });
        self.blur.retain(|id, (view, _)| {
            let keep = seen_blur.contains(id);
            if !keep {
                view.removeFromSuperview();
            }
            keep
        });
        self.sync_order(items);
    }

    /// Reorders the host's and the glass content's subviews to match
    /// `items`, only when the order changed.
    fn sync_order(&mut self, items: &[BackdropItem]) {
        let layering = backdrop_layering(items);
        if layering != self.layering {
            let views: Vec<&NSView> = layering
                .iter()
                .filter_map(|l| match l {
                    BackdropLayer::Glass => Some(&**self.container),
                    BackdropLayer::Blur(id) => self.blur.get(id).map(|(v, _)| &***v),
                })
                .collect();
            self.host.setSubviews(&NSArray::from_slice(&views));
            self.layering = layering;
        }
        let glass_order: Vec<NodeId> = items
            .iter()
            .filter(|i| matches!(i.backdrop, Backdrop::Glass { .. }))
            .map(|i| i.id.clone())
            .collect();
        if glass_order != self.glass_order {
            let views: Vec<&NSView> = glass_order
                .iter()
                .filter_map(|id| self.glass.get(id).map(|(v, _)| &***v))
                .collect();
            self.glass_content.setSubviews(&NSArray::from_slice(&views));
            self.glass_order = glass_order;
        }
    }

    fn sync_glass(&mut self, item: &BackdropItem) {
        let Backdrop::Glass { style, tint } = item.backdrop else {
            return;
        };
        let frame = ns_rect(item.rect);
        if let Some((view, last)) = self.glass.get_mut(&item.id) {
            if last.rect != item.rect {
                view.setFrame(frame);
            }
            if last.radius != item.radius {
                view.setCornerRadius(item.radius);
            }
            if last.backdrop != item.backdrop {
                view.setStyle(glass_style(style));
                view.setTintColor(tint.map(ns_color).as_deref());
            }
            if last.opacity != item.opacity {
                view.setAlphaValue(f64::from(item.opacity));
            }
            *last = item.clone();
            return;
        }
        let view = NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(self.mtm), frame);
        view.setStyle(glass_style(style));
        view.setCornerRadius(item.radius);
        view.setTintColor(tint.map(ns_color).as_deref());
        view.setAlphaValue(f64::from(item.opacity));
        self.glass_content.addSubview(&view);
        self.glass.insert(item.id.clone(), (view, item.clone()));
    }

    fn sync_blur(&mut self, item: &BackdropItem) {
        let Backdrop::Blur { material } = item.backdrop else {
            return;
        };
        let frame = ns_rect(item.rect);
        if let Some((view, last)) = self.blur.get_mut(&item.id) {
            if last.rect != item.rect {
                view.setFrame(frame);
            }
            if last.backdrop != item.backdrop {
                view.setMaterial(blur_material(material));
            }
            if last.radius != item.radius {
                round_layer(view, item.radius);
            }
            if last.opacity != item.opacity {
                view.setAlphaValue(f64::from(item.opacity));
            }
            *last = item.clone();
            return;
        }
        let view = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(self.mtm), frame);
        view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        view.setState(NSVisualEffectState::Active);
        view.setMaterial(blur_material(material));
        view.setWantsLayer(true);
        round_layer(&view, item.radius);
        view.setAlphaValue(f64::from(item.opacity));
        // Placed for real by `sync_order`.
        self.host.addSubview(&view);
        self.blur.insert(item.id.clone(), (view, item.clone()));
    }

    pub fn glass_count(&self) -> usize {
        self.glass.len()
    }

    pub fn blur_count(&self) -> usize {
        self.blur.len()
    }

    pub fn detach(&mut self) {
        for (view, _) in self.glass.values() {
            view.removeFromSuperview();
        }
        for (view, _) in self.blur.values() {
            view.removeFromSuperview();
        }
        self.glass.clear();
        self.blur.clear();
        self.glass_order.clear();
        self.layering = vec![BackdropLayer::Glass];
        self.host.removeFromSuperview();
    }
}

fn round_layer(view: &NSVisualEffectView, radius: f64) {
    if let Some(layer) = view.layer() {
        layer.setCornerRadius(radius.max(0.0));
        layer.setMasksToBounds(radius > 0.0);
    }
}
