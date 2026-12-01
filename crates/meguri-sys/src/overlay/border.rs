//! Core Animation border layers (`CAShapeLayer`, `CAGradientLayer`, `borderangle`, `glow`).
//!
//! A [`CaBorder`] is a [`CaOverlay`] whose root holds, top-left first like the CPU
//! overlay's drawing:
//!
//! - a glow, Hyprland 0.57's inner one (`inner_glow.glsl`): four rasterized edge strips
//!   along the window's inner perimeter, each holding a layer with only a shadow cast in
//!   from `shadowPath` (everything around the window), with the top and bottom strips
//!   masked to the rounded corners so it lights the window's edge and nothing outside it
//!   without re-blurring the whole interior on every frame;
//! - the solid ring: a `CAShapeLayer` stroking the rounded rectangle, with elliptical
//!   corners as [`meguri_core::border::ring`] gives them while the window is scaled;
//! - or, for two colours or more, an 8-piece ring: four bare `CAGradientLayer` straight
//!   bars (clipped by `masksToBounds`, no mask layer) and four small local-masked corner
//!   boxes, each carrying a `CAGradientLayer` offset to the ring's outer box so every
//!   piece shares the same Hyprland gradient points (`gradient.glsl`) and `borderangle`
//!   `CAKeyframeAnimation` without allocating a full-window offscreen mask pass.
//!
//! Every change goes in one [`ca_transaction`]: a frame shows the old look or the new.
//! None reshapes the window but [`CaBorder::reshape`], which lays out and sets the new
//! look in the reshape's own transaction (60 s of reshapes at 380 per second slowed
//! WindowServer down, `docs/design/gpu-decorations.md` §5). A turning gradient is
//! animated by the render server, with nothing sent from here.

use super::{CaOverlay, Overlays, ca_transaction};
use crate::skylight::ConnectionId;
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_core_foundation::{CFRetained, CGAffineTransform, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGMutablePath, CGPath};
use objc2_foundation::{NSArray, NSString, NSValue};
use objc2_quartz_core::{
    CAAnimation, CAAnimationGroup, CAFrameRateRange, CAGradientLayer, CAKeyframeAnimation, CALayer,
    CAMediaTiming, CAShapeLayer, kCAAnimationLinear, kCAFillRuleEvenOdd,
};
use std::{
    ffi::{CStr, c_void},
    sync::OnceLock,
    time::{Duration, Instant},
};

/// The animation key of a turning gradient.
const SPIN: &str = "meguri.spin";
/// Keyframes of a full turn, the first and the last at the same angle. Between two,
/// the gradient's points move in a straight line: 36 keep it within a few hundredths of
/// the box of Hyprland's at every angle.
pub const SPIN_KEYFRAMES: usize = 36;
/// Target steps per full `borderangle` turn (~3° per frame), clamped to
/// [`SPIN_MIN_FPS`]..=[`SPIN_MAX_FPS`] so slow loops do not wake WindowServer at
/// 120–144 Hz while fast turns stay smooth.
const SPIN_STEPS_PER_TURN: f64 = 120.0;
const SPIN_MIN_FPS: f64 = 30.0;
const SPIN_MAX_FPS: f64 = 60.0;

/// What a border shows. While WindowServer scales the overlay from `bounds` to
/// `outset(shown, width)` during a resize, the ring and inner glow are compensated in
/// overlay-local coordinates so every edge keeps `width` and `radius` on screen without
/// reshaping the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BorderLook<'a> {
    /// The overlay's own bounds size (points), before WindowServer's transform.
    pub bounds: CGSize,
    /// The screen-space size of the window the border frames (points). Equal to
    /// `bounds - 2 * width` at rest.
    pub shown: CGSize,
    /// Screen-space inner corner radii of the window (points).
    pub radius: CGSize,
    /// Screen-space border thickness on every side (points).
    pub width: f64,
    /// sRGB with alpha, evenly spaced from start to end; one is a solid ring. Sample a
    /// gradient finely (as [`meguri_core::border::Gradient::at`]) for it to mix as
    /// Hyprland's does, in OkLab: `CAGradientLayer` mixes in sRGB between these.
    pub colors: &'a [[f64; 4]],
    /// Degrees: 0 runs left to right, 90 top to bottom.
    pub angle: f64,
    pub glow: Option<GlowLook>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlowLook {
    pub color: [f64; 4],
    /// The shadow's blur radius (points), in from the window's edge.
    pub radius: f64,
}

/// How a gradient border turns.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spin {
    Still,
    /// A full turn over `Duration` each time [`CaBorder::spin_once`] is called.
    Once(Duration),
    /// A full turn per `Duration`, for ever.
    Loop(Duration),
}

/// The unit-space start and end points of a `CAGradientLayer` whose colours run along
/// `angle` (degrees, top-left coordinates) as Hyprland's `gradient.glsl` lays them:
/// folded into the first quadrant, a point `(x, y)` of the box is `x (1 - s) + y s`
/// along (`s` the sine), and the box mirrored for the other quadrants. The corner it
/// starts from is 0 and the opposite one 1, at every angle.
///
/// The points sit either side of the box's centre (which is always halfway), rather
/// than on its corners: the same gradient, but points that move on smoothly as the
/// angle crosses from one quadrant to the next, for the keyframes of a turn.
pub fn gradient_points(angle: f64) -> (CGPoint, CGPoint) {
    let a = angle.rem_euclid(360.0);
    let s = a.to_radians().sin().abs();
    // `(1 - s, s)` over its squared length: a `CAGradientLayer` projects onto
    // `end - start` and divides by its squared length.
    let d = (1.0 - s).powi(2) + s * s;
    let (ex, ey) = ((1.0 - s) / d, s / d);
    let sign = |flip: bool| if flip { -1.0 } else { 1.0 };
    let (vx, vy) = (ex * sign(a > 90.0 && a <= 270.0), ey * sign(a > 180.0));
    (
        CGPoint::new(0.5 - vx / 2.0, 0.5 - vy / 2.0),
        CGPoint::new(0.5 + vx / 2.0, 0.5 + vy / 2.0),
    )
}

/// The gradient's points over a full turn from `angle`, [`SPIN_KEYFRAMES`] apart.
pub fn spin_keyframes(angle: f64) -> Vec<(CGPoint, CGPoint)> {
    (0..=SPIN_KEYFRAMES)
        .map(|i| gradient_points(angle + 360.0 * i as f64 / SPIN_KEYFRAMES as f64))
        .collect()
}

pub struct CaBorder {
    overlay: CaOverlay,
    /// Apart from the overlay, so that a reshape's transaction can lay them out.
    layers: Layers,
}

struct GlowStrip {
    clip: Retained<CALayer>,
    /// Present on the top and bottom strips (which carry the rounded corners); left and
    /// right lie strictly inside the straight edges and need no mask.
    mask: Option<Retained<CAShapeLayer>>,
    glow: Retained<CALayer>,
}

struct GradientBar {
    clip: Retained<CALayer>,
    gradient: Retained<CAGradientLayer>,
}

struct GradientCorner {
    clip: Retained<CALayer>,
    mask: Retained<CAShapeLayer>,
    gradient: Retained<CAGradientLayer>,
}

struct Layers {
    /// The cut as last set ([`CaBorder::set_cut`]), overlay-local top-left points on
    /// whole pixels; None shows the whole overlay. Each piece is clipped to it in place
    /// (`stroke_cut`, and the frames of the gradient and glow pieces) rather than by a
    /// window-sized `masksToBounds` ancestor: one of those above the masked corners
    /// made Core Animation render the whole overlay offscreen on every frame of a turn
    /// or a fade.
    cut_local: Option<CGRect>,
    scale: f64,
    /// Flipped, so that its sublayers lay out in top-left points as the ring does. A
    /// direct sublayer of the root, never clipped.
    flip: Retained<CALayer>,
    glow_box: Retained<CALayer>,
    glow_strips: [GlowStrip; 4],
    /// Holds only `stroke`: the cut itself while there is one (`masksToBounds`, frame
    /// and bounds at it), else the whole overlay, unclipped. A solid ring never turns,
    /// so this clip costs nothing per frame.
    stroke_cut: Retained<CALayer>,
    stroke: Retained<CAShapeLayer>,
    gradient_box: Retained<CALayer>,
    gradient_bars: [GradientBar; 4],
    gradient_corners: [GradientCorner; 4],
    spin: Spin,
    /// Hidden borders (`Op::Hide`) pause their turning animation until shown again.
    visible: bool,
    /// The turn running on the gradient layers, if any.
    running: Option<Running>,
    shown: Option<Shown>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Running {
    looping: bool,
    duration: Duration,
    /// The angle its keyframes start from.
    angle: f64,
    since: Instant,
}

impl Running {
    fn done(&self, now: Instant) -> bool {
        !self.looping && now.saturating_duration_since(self.since) >= self.duration
    }
}

/// What was last set, so that only what changed is set again.
#[derive(Clone, Debug, PartialEq)]
struct Shown {
    geometry: [f64; 7],
    colors: Vec<[f64; 4]>,
    angle: f64,
    glow: Option<GlowLook>,
}

impl Overlays {
    /// A [`CaOverlay`] dressed as a border, ordered out and transparent; None as
    /// [`Overlays::create_ca`].
    pub fn create_ca_border(&self, frame: CGRect, scale: f64) -> Option<CaBorder> {
        let overlay = self.create_ca(frame, scale)?;
        Some(CaBorder::dress(overlay))
    }
}

impl CaBorder {
    fn dress(overlay: CaOverlay) -> Self {
        let scale = overlay.scale();
        let bounds = CGRect::new(CGPoint::ZERO, overlay.frame().size);
        ca_transaction(|| {
            let flip = CALayer::layer();
            flip.setGeometryFlipped(true);
            flip.setContentsScale(scale);

            let glow_box = CALayer::layer();
            glow_box.setContentsScale(scale);
            let glow_strips = std::array::from_fn(|i| {
                let clip = CALayer::layer();
                clip.setMasksToBounds(true);
                clip.setShouldRasterize(true);
                clip.setRasterizationScale(scale);
                clip.setContentsScale(scale);
                let mask = (i < 2).then(|| {
                    let m = CAShapeLayer::layer();
                    m.setContentsScale(scale);
                    // SAFETY: mask of no other layer.
                    unsafe { clip.setMask(Some(&m)) };
                    m
                });
                let glow = CALayer::layer();
                glow.setContentsScale(scale);
                glow.setShadowOffset(CGSize::new(0.0, 0.0));
                glow.setShadowOpacity(1.0);
                clip.addSublayer(&glow);
                glow_box.addSublayer(&clip);
                GlowStrip { clip, mask, glow }
            });

            let stroke_cut = CALayer::layer();
            stroke_cut.setContentsScale(scale);
            let stroke = CAShapeLayer::layer();
            stroke.setContentsScale(scale);
            stroke.setStrokeColor(None);
            // SAFETY: a QuartzCore constant.
            stroke.setFillRule(unsafe { kCAFillRuleEvenOdd });

            let gradient_box = CALayer::layer();
            gradient_box.setContentsScale(scale);
            let gradient_bars = std::array::from_fn(|_| {
                let clip = CALayer::layer();
                clip.setMasksToBounds(true);
                clip.setContentsScale(scale);
                let gradient = CAGradientLayer::layer();
                gradient.setContentsScale(scale);
                clip.addSublayer(&gradient);
                gradient_box.addSublayer(&clip);
                GradientBar { clip, gradient }
            });
            let white = CGColor::new_srgb(1.0, 1.0, 1.0, 1.0);
            let gradient_corners = std::array::from_fn(|_| {
                let clip = CALayer::layer();
                clip.setMasksToBounds(true);
                clip.setContentsScale(scale);
                let mask = CAShapeLayer::layer();
                mask.setContentsScale(scale);
                mask.setStrokeColor(None);
                mask.setFillColor(Some(&white));
                // SAFETY: a QuartzCore constant.
                mask.setFillRule(unsafe { kCAFillRuleEvenOdd });
                // SAFETY: mask of no other layer.
                unsafe { clip.setMask(Some(&mask)) };
                let gradient = CAGradientLayer::layer();
                gradient.setContentsScale(scale);
                clip.addSublayer(&gradient);
                gradient_box.addSublayer(&clip);
                GradientCorner {
                    clip,
                    mask,
                    gradient,
                }
            });

            flip.addSublayer(&glow_box);
            stroke_cut.addSublayer(&stroke);
            flip.addSublayer(&stroke_cut);
            flip.addSublayer(&gradient_box);
            glow_box.setHidden(true);
            gradient_box.setHidden(true);
            overlay.root_layer().addSublayer(&flip);
            let layers = Layers {
                cut_local: None,
                scale,
                flip,
                glow_box,
                glow_strips,
                stroke_cut,
                stroke,
                gradient_box,
                gradient_bars,
                gradient_corners,
                spin: Spin::Still,
                visible: true,
                running: None,
                shown: None,
            };
            layers.lay_out(bounds);
            CaBorder { overlay, layers }
        })
    }

    pub fn id(&self) -> u32 {
        self.overlay.id()
    }

    pub fn overlay(&self) -> &CaOverlay {
        &self.overlay
    }

    /// As last reshaped (global top-left points); moves by transaction do not count.
    pub fn frame(&self) -> CGRect {
        self.overlay.frame()
    }

    pub fn scale(&self) -> f64 {
        self.overlay.scale()
    }

    /// Its window's shape and its layers to `frame`, and `look` on them, in the one
    /// transaction of the reshape: no frame shows the ring laid out for the old size
    /// in the new one. Never during a motion or a drag but for a window resized.
    pub fn reshape(&mut self, frame: CGRect, look: &BorderLook) -> bool {
        let layers = &mut self.layers;
        self.overlay.reshape_with(frame, |_, bounds| {
            layers.lay_out(bounds);
            // Everything follows the size.
            layers.shown = None;
            layers.set_look(look);
        })
    }

    /// Its window's shape and its layers to `frame`, for one not on screen (from the
    /// pool): the next [`CaBorder::set_look`] sets everything.
    pub fn reshape_unseen(&mut self, frame: CGRect) -> bool {
        let layers = &mut self.layers;
        self.overlay.reshape_with(frame, |_, bounds| {
            layers.lay_out(bounds);
            layers.shown = None;
        })
    }

    /// Sets what changed of `look`, in one transaction; the window keeps its shape.
    pub fn set_look(&mut self, look: &BorderLook) {
        if self.layers.shown.as_ref() == Some(&Shown::of(look)) {
            return;
        }
        ca_transaction(|| self.layers.set_look(look));
    }

    /// How a gradient turns from now on; a solid ring never does.
    pub fn set_spin(&mut self, spin: Spin) {
        if self.layers.spin == spin {
            return;
        }
        self.layers.spin = spin;
        ca_transaction(|| self.layers.sync_spin(Instant::now()));
    }

    /// Pauses any active `borderangle` animation while the border window is hidden, and
    /// resumes a looping spin when shown again.
    pub fn set_visible(&mut self, visible: bool) {
        if self.layers.visible == visible {
            return;
        }
        self.layers.visible = visible;
        ca_transaction(|| self.layers.sync_spin(Instant::now()));
    }

    /// A single turn of the gradient (`borderangle` without `loop`, as its window is
    /// made or focused). Nothing for a solid ring, unless it spins [`Spin::Once`], or
    /// while a turn is already on its way, as Hyprland's `onWindowFocus`.
    pub fn spin_once(&mut self) {
        let l = &mut self.layers;
        let Spin::Once(duration) = l.spin else {
            return;
        };
        let Some(angle) = l
            .shown
            .as_ref()
            .filter(|s| s.colors.len() > 1)
            .map(|s| s.angle)
        else {
            return;
        };
        l.visible = true;
        let now = Instant::now();
        if duration.is_zero() || l.running.is_some_and(|r| !r.done(now)) && l.has_turn() {
            return;
        }
        let running = Running {
            looping: false,
            duration,
            angle,
            since: now,
        };
        ca_transaction(|| l.start(running, now));
    }

    /// Shows only `local` of the overlay (top-left points in it, snapped to whole
    /// pixels), as a viewport cuts the window it rings; None shows all of it. The
    /// window keeps its shape, and a reshape keeps the cut.
    pub fn set_cut(&mut self, local: Option<CGRect>) {
        let local = local.map(|r| snap(r, self.layers.scale));
        if self.layers.cut_local == local {
            return;
        }
        self.layers.cut_local = local;
        let bounds = CGRect::new(CGPoint::ZERO, self.overlay.frame().size);
        let l = &self.layers;
        ca_transaction(|| {
            l.lay_out_stroke_cut(bounds);
            // Only the frames and masks of the pieces change: their colours and any turn
            // under way stay as they are.
            if let Some(shown) = &l.shown {
                let geo = Geometry::from_shown(shown);
                if shown.colors.len() >= 2 {
                    l.lay_out_gradient(&geo);
                }
                if shown.glow.is_some() {
                    l.set_glow(shown.glow, Some(&geo));
                }
            }
        });
    }

    /// Back to nothing shown, for the pool: no animation, no glow, no look kept, no cut.
    pub fn reset(&mut self) {
        let l = &mut self.layers;
        l.cut_local = None;
        let bounds = CGRect::new(CGPoint::ZERO, self.overlay.frame().size);
        ca_transaction(|| {
            l.lay_out_stroke_cut(bounds);
            for g in l.gradients() {
                g.removeAllAnimations();
            }
            l.glow_box.setHidden(true);
            l.gradient_box.setHidden(true);
            l.stroke.setHidden(true);
        });
        l.spin = Spin::Still;
        l.visible = true;
        l.running = None;
        l.shown = None;
    }
}

/// Each edge of `r` to the nearest of `scale`'s pixels.
fn snap(r: CGRect, scale: f64) -> CGRect {
    let s = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let on = |v: f64| (v * s).round() / s;
    let (x0, y0) = (on(r.origin.x), on(r.origin.y));
    let (x1, y1) = (
        on(r.origin.x + r.size.width),
        on(r.origin.y + r.size.height),
    );
    CGRect::new(
        CGPoint::new(x0, y0),
        CGSize::new((x1 - x0).max(0.0), (y1 - y0).max(0.0)),
    )
}

/// `r` within `cut` (both in the same top-left points); `r` itself for None. Empty
/// (zero width or height) where they do not meet.
fn cut_to(r: CGRect, cut: Option<CGRect>) -> CGRect {
    let Some(c) = cut else {
        return r;
    };
    let x0 = r.origin.x.max(c.origin.x);
    let y0 = r.origin.y.max(c.origin.y);
    let x1 = (r.origin.x + r.size.width).min(c.origin.x + c.size.width);
    let y1 = (r.origin.y + r.size.height).min(c.origin.y + c.size.height);
    CGRect::new(
        CGPoint::new(x0, y0),
        CGSize::new((x1 - x0).max(0.0), (y1 - y0).max(0.0)),
    )
}

fn is_empty(r: CGRect) -> bool {
    r.size.width <= 0.0 || r.size.height <= 0.0
}

impl Shown {
    fn of(look: &BorderLook) -> Self {
        Shown {
            geometry: [
                look.bounds.width,
                look.bounds.height,
                look.shown.width,
                look.shown.height,
                look.radius.width,
                look.radius.height,
                look.width,
            ],
            colors: look.colors.to_vec(),
            angle: look.angle,
            glow: look.glow,
        }
    }
}

/// Overlay-local ring geometry compensated for WindowServer's `(sx, sy)` scale from
/// `bounds` to `outset(shown, width)`.
struct Geometry {
    outer: CGRect,
    outer_r: CGSize,
    inner: CGRect,
    inner_r: CGSize,
    /// Screen-space window size and inner radii (for the glow layer before `1/sx, 1/sy`).
    shown: CGSize,
    shown_r: CGSize,
    sx: f64,
    sy: f64,
}

impl Geometry {
    fn of(look: &BorderLook) -> Self {
        Self::new(look.bounds, look.shown, look.radius, look.width)
    }

    /// As [`Geometry::of`] the look `shown` was made of.
    fn from_shown(shown: &Shown) -> Self {
        let [bw, bh, sw, sh, rw, rh, w] = shown.geometry;
        Self::new(
            CGSize::new(bw, bh),
            CGSize::new(sw, sh),
            CGSize::new(rw, rh),
            w,
        )
    }

    fn new(bounds: CGSize, shown: CGSize, radius: CGSize, width: f64) -> Self {
        let bw = bounds.width.max(0.0);
        let bh = bounds.height.max(0.0);
        let sw = shown.width.max(0.0);
        let sh = shown.height.max(0.0);
        let w = width.max(0.0);
        let vw = sw + 2.0 * w;
        let vh = sh + 2.0 * w;
        let sx = if bw > 0.0 && vw > 0.0 { vw / bw } else { 1.0 };
        let sy = if bh > 0.0 && vh > 0.0 { vh / bh } else { 1.0 };
        let rx_in = radius.width.clamp(0.0, sw / 2.0);
        let ry_in = radius.height.clamp(0.0, sh / 2.0);
        let rx_out = (rx_in + w).clamp(0.0, vw / 2.0);
        let ry_out = (ry_in + w).clamp(0.0, vh / 2.0);
        let outer = CGRect::new(CGPoint::ZERO, CGSize::new(bw, bh));
        let outer_r = CGSize::new(rx_out / sx, ry_out / sy);
        let wx = (w / sx).min(bw / 2.0);
        let wy = (w / sy).min(bh / 2.0);
        let inner = CGRect::new(
            CGPoint::new(wx, wy),
            CGSize::new((bw - 2.0 * wx).max(0.0), (bh - 2.0 * wy).max(0.0)),
        );
        let inner_r = CGSize::new(rx_in / sx, ry_in / sy);
        Self {
            outer,
            outer_r,
            inner,
            inner_r,
            shown: CGSize::new(sw, sh),
            shown_r: CGSize::new(rx_in, ry_in),
            sx,
            sy,
        }
    }
}

/// Within a transaction, all of them.
impl Layers {
    fn gradients(&self) -> impl Iterator<Item = &CAGradientLayer> {
        self.gradient_bars
            .iter()
            .map(|b| &*b.gradient)
            .chain(self.gradient_corners.iter().map(|c| &*c.gradient))
    }

    fn lay_out(&self, bounds: CGRect) {
        for l in [
            &*self.flip,
            &self.glow_box,
            &self.stroke,
            &self.gradient_box,
        ] {
            l.setFrame(bounds);
        }
        self.lay_out_stroke_cut(bounds);
    }

    /// `stroke_cut` at the cut, in `flip`'s top-left points, with bounds of the same
    /// origin so that `stroke`, at the full `bounds`, stays where it is on screen; at
    /// all of `bounds` and unclipped without one.
    fn lay_out_stroke_cut(&self, bounds: CGRect) {
        let r = self.cut_local.unwrap_or(bounds);
        self.stroke_cut.setMasksToBounds(self.cut_local.is_some());
        self.stroke_cut.setFrame(r);
        self.stroke_cut.setBounds(r);
    }

    fn set_look(&mut self, look: &BorderLook) {
        let shown = Shown::of(look);
        if self.shown.as_ref() == Some(&shown) {
            return;
        }
        let last = self.shown.take();
        let moved = last.as_ref().is_none_or(|l| l.geometry != shown.geometry);
        let solid = look.colors.len() < 2;
        let was_solid = last.as_ref().is_none_or(|l| l.colors.len() < 2);
        let need_grad_geo = !solid && (moved || was_solid);
        let geo = (moved || need_grad_geo || last.as_ref().is_none_or(|l| l.glow != shown.glow))
            .then(|| Geometry::of(look));
        if moved && let Some(g) = &geo {
            let path = ring_path(g.outer, g.outer_r, g.inner, g.inner_r);
            self.stroke.setPath(Some(&path));
        }
        if need_grad_geo && let Some(g) = &geo {
            self.lay_out_gradient(g);
        }
        let recolored = last.as_ref().is_none_or(|l| l.colors != shown.colors);
        if solid {
            if recolored {
                let c = look.colors.first().copied().unwrap_or([0.0; 4]);
                self.stroke.setFillColor(Some(&cg_color(c)));
            }
        } else {
            if recolored {
                set_colors_all(self.gradients(), look.colors);
            }
            if recolored || last.as_ref().is_none_or(|l| l.angle != shown.angle) {
                let (start, end) = gradient_points(look.angle);
                for g in self.gradients() {
                    g.setStartPoint(start);
                    g.setEndPoint(end);
                }
            }
        }
        self.stroke.setHidden(!solid);
        self.gradient_box.setHidden(solid);
        self.set_glow(look.glow, geo.as_ref());
        self.shown = Some(shown);
        self.sync_spin(Instant::now());
    }

    /// Splits the gradient ring into 4 unmasked straight bars and 4 small local-masked
    /// corner boxes, each containing a `CAGradientLayer` offset to the ring's outer box.
    /// This avoids a full-window offscreen `CAShapeLayer` mask pass on every `borderangle`
    /// frame while keeping pixel-identical gradient alignment across all 8 pieces.
    fn lay_out_gradient(&self, g: &Geometry) {
        let bw = g.outer.size.width;
        let bh = g.outer.size.height;
        let wx = g.inner.origin.x;
        let wy = g.inner.origin.y;
        let cx = g
            .outer_r
            .width
            .max(wx + g.inner_r.width)
            .ceil()
            .min(bw / 2.0);
        let cy = g
            .outer_r
            .height
            .max(wy + g.inner_r.height)
            .ceil()
            .min(bh / 2.0);
        let bar_w = (bw - 2.0 * cx).max(0.0);
        let bar_h = (bh - 2.0 * cy).max(0.0);
        let bars = [
            CGRect::new(CGPoint::new(cx, 0.0), CGSize::new(bar_w, wy)),
            CGRect::new(CGPoint::new(cx, bh - wy), CGSize::new(bar_w, wy)),
            CGRect::new(CGPoint::new(0.0, cy), CGSize::new(wx, bar_h)),
            CGRect::new(CGPoint::new(bw - wx, cy), CGSize::new(wx, bar_h)),
        ];
        for (bar, rect) in self.gradient_bars.iter().zip(bars) {
            let rect = cut_to(rect, self.cut_local);
            let empty = is_empty(rect);
            bar.clip.setHidden(empty);
            if !empty {
                bar.clip.setFrame(rect);
                bar.gradient.setFrame(CGRect::new(
                    CGPoint::new(-rect.origin.x, -rect.origin.y),
                    CGSize::new(bw, bh),
                ));
            }
        }
        let corners = [
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(cx, cy)),
            CGRect::new(CGPoint::new(bw - cx, 0.0), CGSize::new(cx, cy)),
            CGRect::new(CGPoint::new(0.0, bh - cy), CGSize::new(cx, cy)),
            CGRect::new(CGPoint::new(bw - cx, bh - cy), CGSize::new(cx, cy)),
        ];
        for (i, (corner, orig)) in self.gradient_corners.iter().zip(corners).enumerate() {
            let rect = cut_to(orig, self.cut_local);
            let empty = is_empty(rect);
            corner.clip.setHidden(empty);
            if !empty {
                corner.clip.setFrame(rect);
                corner.mask.setFrame(CGRect::new(CGPoint::ZERO, rect.size));
                // The ring's corner where it was before the cut moved the box's origin.
                let dx = orig.origin.x - rect.origin.x;
                let dy = orig.origin.y - rect.origin.y;
                let ox = dx + if (i & 1) != 0 { -cx } else { 0.0 };
                let oy = dy + if (i & 2) != 0 { -cy } else { 0.0 };
                let local_outer =
                    CGRect::new(CGPoint::new(ox, oy), CGSize::new(2.0 * cx, 2.0 * cy));
                let local_inner = CGRect::new(
                    CGPoint::new(ox + wx, oy + wy),
                    CGSize::new(
                        (2.0 * cx - 2.0 * wx).max(0.0),
                        (2.0 * cy - 2.0 * wy).max(0.0),
                    ),
                );
                let path = ring_path(local_outer, g.outer_r, local_inner, g.inner_r);
                corner.mask.setPath(Some(&path));
                corner.gradient.setFrame(CGRect::new(
                    CGPoint::new(-rect.origin.x, -rect.origin.y),
                    CGSize::new(bw, bh),
                ));
            }
        }
    }

    /// The glow strips for `glow` laid out to `geo` (and the cut), or only shown again
    /// as they were for None.
    fn set_glow(&self, glow: Option<GlowLook>, geo: Option<&Geometry>) {
        let Some(glow) = glow.filter(|g| g.color[3] > 0.0 && g.radius > 0.0) else {
            self.glow_box.setHidden(true);
            return;
        };
        if let Some(g) = geo {
            let iw = g.inner.size.width;
            let ih = g.inner.size.height;
            if iw <= 0.0 || ih <= 0.0 {
                self.glow_box.setHidden(true);
                return;
            }
            let window = CGRect::new(CGPoint::ZERO, g.shown);
            // Far enough past the window that its blur fades out before the outer edge.
            let reach = 3.0 * glow.radius + 1.0;
            let shadow_path = surround(window, g.shown_r, reach);
            let [r, g_c, b, a] = glow.color;
            let shadow_color = CGColor::new_srgb(r, g_c, b, 1.0);
            let opacity = a.clamp(0.0, 1.0) as f32;
            let transform = CGAffineTransform {
                a: 1.0 / g.sx,
                b: 0.0,
                c: 0.0,
                d: 1.0 / g.sy,
                tx: 0.0,
                ty: 0.0,
            };
            let edge_x = (reach / g.sx).max(g.inner_r.width).ceil().min(iw / 2.0);
            let edge_y = (reach / g.sy).max(g.inner_r.height).ceil().min(ih / 2.0);
            let ix = g.inner.origin.x;
            let iy = g.inner.origin.y;
            let mid_h = (ih - 2.0 * edge_y).max(0.0);
            let strips = [
                CGRect::new(CGPoint::new(ix, iy), CGSize::new(iw, edge_y)),
                CGRect::new(CGPoint::new(ix, iy + ih - edge_y), CGSize::new(iw, edge_y)),
                CGRect::new(CGPoint::new(ix, iy + edge_y), CGSize::new(edge_x, mid_h)),
                CGRect::new(
                    CGPoint::new(ix + iw - edge_x, iy + edge_y),
                    CGSize::new(edge_x, mid_h),
                ),
            ];
            let center = CGPoint::new(
                g.outer.origin.x + g.outer.size.width / 2.0,
                g.outer.origin.y + g.outer.size.height / 2.0,
            );
            for (i, (strip, orig)) in self.glow_strips.iter().zip(strips).enumerate() {
                let rect = cut_to(orig, self.cut_local);
                let empty = is_empty(rect);
                strip.clip.setHidden(empty);
                if empty {
                    continue;
                }
                strip.clip.setFrame(rect);
                if let Some(mask) = &strip.mask {
                    mask.setFrame(CGRect::new(CGPoint::ZERO, rect.size));
                    let oy = if i == 0 { 0.0 } else { -edge_y };
                    let mask_rect = CGRect::new(
                        CGPoint::new(
                            orig.origin.x - rect.origin.x,
                            oy + orig.origin.y - rect.origin.y,
                        ),
                        CGSize::new(iw, 2.0 * edge_y),
                    );
                    mask.setPath(Some(&rounded(mask_rect, g.inner_r)));
                }
                strip.glow.setBounds(window);
                strip.glow.setPosition(CGPoint::new(
                    center.x - rect.origin.x,
                    center.y - rect.origin.y,
                ));
                strip.glow.setAffineTransform(transform);
                strip.glow.setShadowPath(Some(&shadow_path));
                strip.glow.setShadowColor(Some(&shadow_color));
                strip.glow.setShadowOpacity(opacity);
                strip.glow.setShadowRadius(glow.radius);
            }
        }
        self.glow_box.setHidden(false);
    }

    fn has_turn(&self) -> bool {
        let key = NSString::from_str(SPIN);
        // SAFETY: a key of ours.
        self.gradients()
            .any(|g| unsafe { g.animationForKey(&key) }.is_some())
    }

    /// The turn that fits the spin and the gradient shown: a loop starts, one that no
    /// longer fits stops, and one under way follows a new angle from where it is.
    fn sync_spin(&mut self, now: Instant) {
        let angle = self
            .shown
            .as_ref()
            .filter(|s| s.colors.len() > 1)
            .map(|s| s.angle);
        let wanted_loop = match self.spin {
            Spin::Loop(d) if self.visible && angle.is_some() && !d.is_zero() => Some(d),
            _ => None,
        };
        if let Some(r) = self.running {
            let fits = self.visible
                && if r.looping {
                    wanted_loop == Some(r.duration)
                } else {
                    angle.is_some() && self.spin == Spin::Once(r.duration) && !r.done(now)
                };
            if !fits {
                let key = NSString::from_str(SPIN);
                for g in self.gradients() {
                    g.removeAnimationForKey(&key);
                }
                self.running = None;
            }
        }
        let Some(angle) = angle.filter(|_| self.visible) else {
            return;
        };
        match self.running {
            Some(r) if r.angle != angle => self.start(Running { angle, ..r }, now),
            None if let Some(duration) = wanted_loop => self.start(
                Running {
                    looping: true,
                    duration,
                    angle,
                    since: now,
                },
                now,
            ),
            _ => {}
        }
    }

    /// `running` on every gradient piece, from as far as it has come by `now`.
    fn start(&mut self, running: Running, now: Instant) {
        let elapsed = now.saturating_duration_since(running.since);
        let anim = turn(running, elapsed);
        let key = NSString::from_str(SPIN);
        for g in self.gradients() {
            g.addAnimation_forKey(&anim, Some(&key));
        }
        self.running = Some(running);
    }
}

unsafe extern "C" {
    /// QuartzCore's clock, the one animations' `beginTime`s are in.
    fn CACurrentMediaTime() -> f64;
}

/// Preferred frame rate for `borderangle`: ~3° per step, clamped to 30..=60 fps.
fn spin_frame_rate(duration: Duration) -> f32 {
    let secs = duration.as_secs_f64().max(f64::EPSILON);
    (SPIN_STEPS_PER_TURN / secs).clamp(SPIN_MIN_FPS, SPIN_MAX_FPS) as f32
}

/// A full turn of the gradient's points from `running.angle`, `elapsed` into it.
fn turn(running: Running, elapsed: Duration) -> Retained<CAAnimationGroup> {
    let frames = spin_keyframes(running.angle);
    let duration = running.duration.as_secs_f64();
    let fps = spin_frame_rate(running.duration);
    let range = CAFrameRateRange {
        minimum: fps,
        maximum: fps,
        preferred: fps,
    };
    let points = |key: &str, pick: fn(&(CGPoint, CGPoint)) -> CGPoint| {
        let a = CAKeyframeAnimation::animationWithKeyPath(Some(&NSString::from_str(key)));
        // SAFETY: `NSValue`s of `CGPoint`s, as a gradient layer's points take.
        let values: Vec<Retained<NSValue>> = frames
            .iter()
            .map(|f| unsafe { NSValue::valueWithPoint(pick(f)) })
            .collect();
        let values: Vec<&AnyObject> = values.iter().map(|v| v.as_ref()).collect();
        // SAFETY: as above.
        unsafe { a.setValues(Some(&NSArray::from_slice(&values))) };
        // SAFETY: a constant of QuartzCore.
        a.setCalculationMode(unsafe { kCAAnimationLinear });
        // Within a group, each takes a duration of its own (0.25 s otherwise).
        a.setDuration(duration);
        a.setPreferredFrameRateRange(range);
        a
    };
    let start = points("startPoint", |f| f.0);
    let end = points("endPoint", |f| f.1);
    let group = CAAnimationGroup::animation();
    let both: [&CAAnimation; 2] = [start.as_ref(), end.as_ref()];
    group.setAnimations(Some(&NSArray::from_slice(&both)));
    group.setDuration(duration);
    group.setPreferredFrameRateRange(range);
    let secs = elapsed.as_secs_f64();
    if running.looping {
        // A loop wraps round: `timeOffset` starts it part way through.
        group.setTimeOffset(secs % duration.max(f64::EPSILON));
        group.setRepeatCount(f32::INFINITY);
        group.setRemovedOnCompletion(false);
    } else {
        // `timeOffset` would wrap a single turn round to its start: begin it earlier.
        if secs > 0.0 {
            // SAFETY: QuartzCore's clock.
            group.setBeginTime(unsafe { CACurrentMediaTime() } - secs);
        }
        group.setRepeatCount(1.0);
        group.setRemovedOnCompletion(true);
    }
    group
}

fn cg_color([r, g, b, a]: [f64; 4]) -> CFRetained<CGColor> {
    CGColor::new_srgb(r, g, b, a)
}

fn set_colors_all<'a>(layers: impl IntoIterator<Item = &'a CAGradientLayer>, colors: &[[f64; 4]]) {
    let colors: Vec<CFRetained<CGColor>> = colors.iter().map(|&c| cg_color(c)).collect();
    // SAFETY: a `CGColorRef` is an Objective-C object (toll-free bridged), as
    // `colors` takes them.
    let objects: Vec<&AnyObject> = colors
        .iter()
        .map(|c| unsafe { &*(&**c as *const CGColor).cast::<AnyObject>() })
        .collect();
    let array = NSArray::from_slice(&objects);
    for layer in layers {
        // SAFETY: an array of `CGColorRef`s; no locations, so evenly spaced.
        unsafe { layer.setColors(Some(&array)) };
        layer.setLocations(None);
    }
}

fn clamp_radius(rect: CGRect, radius: CGSize) -> (f64, f64) {
    (
        radius.width.clamp(0.0, (rect.size.width / 2.0).max(0.0)),
        radius.height.clamp(0.0, (rect.size.height / 2.0).max(0.0)),
    )
}

fn rounded(rect: CGRect, radius: CGSize) -> CFRetained<CGPath> {
    let rect = CGRect::new(
        rect.origin,
        CGSize::new(rect.size.width.max(0.0), rect.size.height.max(0.0)),
    );
    let (rx, ry) = clamp_radius(rect, radius);
    // SAFETY: a valid rectangle and radii within half its sides.
    unsafe { CGPath::with_rounded_rect(rect, rx, ry, std::ptr::null()) }
}

/// The filled ring between `outer` and `inner`, the inner subpath wound opposite to the
/// outer so both even-odd and non-zero rules leave the interior hollow.
fn ring_path(
    outer: CGRect,
    outer_r: CGSize,
    inner: CGRect,
    inner_r: CGSize,
) -> CFRetained<CGMutablePath> {
    let outer = CGRect::new(
        outer.origin,
        CGSize::new(outer.size.width.max(0.0), outer.size.height.max(0.0)),
    );
    let (orx, ory) = clamp_radius(outer, outer_r);
    let path = CGMutablePath::new();
    // SAFETY: valid rectangle and clamped radii.
    unsafe {
        CGMutablePath::add_rounded_rect(Some(&path), std::ptr::null(), outer, orx, ory);
    }
    if inner.size.width > 0.0 && inner.size.height > 0.0 {
        let (irx, iry) = clamp_radius(inner, inner_r);
        let mirror = CGAffineTransform {
            a: -1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx: 2.0 * (inner.origin.x + inner.size.width / 2.0),
            ty: 0.0,
        };
        // SAFETY: valid rectangle, clamped radii, valid mirror transform.
        unsafe {
            CGMutablePath::add_rounded_rect(Some(&path), &mirror, inner, irx, iry);
        }
    }
    path
}

/// Everything within `reach` of the rounded rectangle `rect`, but it: the rectangle
/// winds the other way round from the frame around it, so that it is a hole under the
/// non-zero rule a `shadowPath` is filled with as under the even-odd one.
fn surround(rect: CGRect, radius: CGSize, reach: f64) -> CFRetained<CGMutablePath> {
    let rect = CGRect::new(
        rect.origin,
        CGSize::new(rect.size.width.max(0.0), rect.size.height.max(0.0)),
    );
    let outer = inset(rect, CGSize::new(0.0, 0.0), -reach).0;
    let (rx, ry) = clamp_radius(rect, radius);
    // Mirrored left to right about its centre: the same shape, wound back.
    let mirror = CGAffineTransform {
        a: -1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 2.0 * (rect.origin.x + rect.size.width / 2.0),
        ty: 0.0,
    };
    let path = CGMutablePath::new();
    // SAFETY: valid rectangles, radii within half their sides, a valid transform.
    unsafe {
        CGMutablePath::add_rect(Some(&path), std::ptr::null(), outer);
        CGMutablePath::add_rounded_rect(Some(&path), &mirror, rect, rx, ry);
    }
    path
}

/// `rect` and its radii `by` in on every side (out when negative).
fn inset(rect: CGRect, radius: CGSize, by: f64) -> (CGRect, CGSize) {
    (
        CGRect::new(
            CGPoint::new(rect.origin.x + by, rect.origin.y + by),
            CGSize::new(
                (rect.size.width - 2.0 * by).max(0.0),
                (rect.size.height - 2.0 * by).max(0.0),
            ),
        ),
        CGSize::new((radius.width - by).max(0.0), (radius.height - by).max(0.0)),
    )
}

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const std::ffi::c_char) -> *mut c_void;
}

type RemoveFromOrderingGroup = unsafe extern "C" fn(ConnectionId, u32) -> i32;

fn remove_from_ordering_group() -> Option<RemoveFromOrderingGroup> {
    static F: OnceLock<Option<RemoveFromOrderingGroup>> = OnceLock::new();
    *F.get_or_init(|| {
        const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;
        let name: &CStr = c"SLSRemoveFromOrderingGroup";
        // SAFETY: a symbol lookup.
        let f = unsafe { dlsym(RTLD_DEFAULT, name.as_ptr()) };
        // SAFETY: SkyLight's `SLSRemoveFromOrderingGroup(cid, wid)` (as yabai declares
        // it), when found.
        (!f.is_null())
            .then(|| unsafe { std::mem::transmute::<*mut c_void, RemoveFromOrderingGroup>(f) })
    })
}

/// Takes `wid` out of the ordering group it went into with a window, if it is in one
/// and WindowServer lets this connection: a pooled border made a child of another
/// window followed that one, not the last (`docs/design/gpu-decorations.md` §6 #3),
/// so this only tidies up. Resolved at run time; false when it is missing or refused.
/// (`SLSRemoveWindowFromWindowOrderingGroup` is not in macOS 26.2.)
pub fn detach_ordering_group(cid: ConnectionId, wid: u32) -> bool {
    remove_from_ordering_group()
        // SAFETY: our own window (an error for one in no group).
        .is_some_and(|f| unsafe { f(cid, wid) } == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::ca_supported;

    fn near(a: CGPoint, b: (f64, f64)) -> bool {
        (a.x - b.0).abs() < 1e-9 && (a.y - b.1).abs() < 1e-9
    }

    /// How far along a `CAGradientLayer` with these points puts `(x, y)` of its box.
    fn along((start, end): (CGPoint, CGPoint), x: f64, y: f64) -> f64 {
        let (dx, dy) = (end.x - start.x, end.y - start.y);
        ((x - start.x) * dx + (y - start.y) * dy) / (dx * dx + dy * dy)
    }

    /// `gradient.glsl`'s `getOkColorForCoordArray1`, before it scales by the stops.
    fn hyprland(x: f64, y: f64, degrees: f64) -> f64 {
        let angle = degrees.rem_euclid(360.0).to_radians();
        let (mut x, mut y) = (x, y);
        let a = if angle > 270f64.to_radians() {
            y = 1.0 - y;
            2.0 * std::f64::consts::PI - angle
        } else if angle > std::f64::consts::PI {
            x = 1.0 - x;
            y = 1.0 - y;
            angle - std::f64::consts::PI
        } else if angle > std::f64::consts::FRAC_PI_2 {
            x = 1.0 - x;
            std::f64::consts::PI - angle
        } else {
            angle
        };
        let s = a.sin();
        y * s + x * (1.0 - s)
    }

    #[test]
    fn gradient_points_are_hyprland_s() {
        let r2 = std::f64::consts::FRAC_1_SQRT_2;
        let d45 = (1.0 - r2).powi(2) + 0.5;
        let (x45, y45) = ((1.0 - r2) / d45, r2 / d45);
        // Each as `end - start` (from the corner the colours start at in Hyprland).
        let cases = [
            (0.0, (1.0, 0.0)),
            (30.0, (1.0, 1.0)),
            (45.0, (x45, y45)),
            (90.0, (0.0, 1.0)),
            (135.0, (-x45, y45)),
            (180.0, (-1.0, 0.0)),
            (270.0, (0.0, -1.0)),
            (-90.0, (0.0, -1.0)),
            (360.0, (1.0, 0.0)),
        ];
        for (angle, (vx, vy)) in cases {
            let (start, end) = gradient_points(angle);
            assert!(
                near(start, (0.5 - vx / 2.0, 0.5 - vy / 2.0))
                    && near(end, (0.5 + vx / 2.0, 0.5 + vy / 2.0)),
                "{angle}: {start:?} {end:?}"
            );
        }
        // Hyprland's corners: 0 at the top left for 0° to 90°, at the top right for
        // 90° to 180°, the bottom right to 270° and the bottom left to 360°.
        for (angle, (x, y)) in [
            (0.0, (0.0, 0.0)),
            (30.0, (0.0, 0.0)),
            (135.0, (1.0, 0.0)),
            (200.0, (1.0, 1.0)),
            (300.0, (0.0, 1.0)),
        ] {
            let p = gradient_points(angle);
            assert!(along(p, x, y).abs() < 1e-9, "{angle}");
            assert!((along(p, 1.0 - x, 1.0 - y) - 1.0).abs() < 1e-9, "{angle}");
        }
        // At every angle and every point of the box, as Hyprland's shader.
        for angle in (0..72).map(|i| i as f64 * 5.0 + 1.0) {
            let points = gradient_points(angle);
            for (x, y) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0), (0.3, 0.8)] {
                let (ca, hl) = (along(points, x, y), hyprland(x, y, angle));
                assert!((ca - hl).abs() < 1e-9, "{angle} at ({x}, {y}): {ca} {hl}");
            }
        }
    }

    #[test]
    fn a_turn_runs_its_keyframes_round_over_the_whole_box() {
        for angle in [0.0, 30.0, 45.0, 123.0, 300.0] {
            let frames = spin_keyframes(angle);
            assert_eq!(frames.len(), SPIN_KEYFRAMES + 1);
            let (first, last) = (frames[0], frames[SPIN_KEYFRAMES]);
            assert!(near(first.0, (last.0.x, last.0.y)) && near(first.1, (last.1.x, last.1.y)));
            assert_eq!(first, gradient_points(angle));
            let corners = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)];
            for f in &frames {
                let t: Vec<f64> = corners.iter().map(|&(x, y)| along(*f, x, y)).collect();
                let (lo, hi) = t
                    .iter()
                    .fold((f64::MAX, f64::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
                // The start colour at one corner, the end at the opposite one.
                assert!(lo.abs() < 1e-9 && (hi - 1.0).abs() < 1e-9, "{f:?}: {t:?}");
            }
            // Halfway between two keyframes, as the render server shows it: the ends
            // still reach about the corners.
            for w in frames.windows(2) {
                let mid =
                    |a: CGPoint, b: CGPoint| CGPoint::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0);
                let m = (mid(w[0].0, w[1].0), mid(w[0].1, w[1].1));
                for (x, y) in corners {
                    let t = along(m, x, y);
                    assert!((-0.02..=1.02).contains(&t), "{m:?} at ({x}, {y}): {t}");
                }
            }
        }
    }

    #[test]
    fn insets_keep_radii_and_never_go_negative() {
        let r = CGRect::new(CGPoint::new(1.0, 1.0), CGSize::new(10.0, 6.0));
        let (out, radius) = inset(r, CGSize::new(3.0, 2.0), -1.0);
        assert_eq!(
            (out.origin.x, out.size.width, radius.width, radius.height),
            (0.0, 12.0, 4.0, 3.0)
        );
        let (tiny, radius) = inset(r, CGSize::new(1.0, 1.0), 4.0);
        assert_eq!((tiny.size.height, radius.width), (0.0, 0.0));
        assert_eq!(clamp_radius(r, CGSize::new(9.0, 9.0)), (5.0, 3.0));
    }

    /// The inner glow's shadow comes from all around the window and not from within
    /// it, under either fill rule.
    #[test]
    fn the_glow_s_shadow_is_cast_in_from_around_the_window() {
        let window = CGRect::new(CGPoint::new(10.0, 10.0), CGSize::new(100.0, 60.0));
        let path = surround(window, CGSize::new(12.0, 12.0), 20.0);
        for eo in [false, true] {
            // SAFETY: a valid path and no transform.
            let inside = |x: f64, y: f64| unsafe {
                CGPath::contains_point(Some(&path), std::ptr::null(), CGPoint::new(x, y), eo)
            };
            assert!(!inside(60.0, 40.0), "the window ({eo})");
            assert!(!inside(12.0, 40.0), "within its left edge ({eo})");
            assert!(inside(5.0, 40.0), "left of it ({eo})");
            assert!(inside(11.0, 11.0), "past its rounded corner ({eo})");
            assert!(
                inside(-9.0, -9.0) && !inside(-11.0, 40.0),
                "within reach ({eo})"
            );
        }
    }

    #[test]
    fn compensated_ring_keeps_constant_screen_width_and_circular_corners_under_scale() {
        let look = BorderLook {
            bounds: CGSize::new(108.0, 108.0), // drawn 100x100 + 2*4
            shown: CGSize::new(300.0, 50.0),   // 3x wider, 0.5x shorter!
            radius: CGSize::new(12.0, 12.0),
            width: 4.0,
            colors: &[[1.0, 1.0, 1.0, 1.0]],
            angle: 0.0,
            glow: None,
        };
        let g = Geometry::of(&look);
        let path = ring_path(g.outer, g.outer_r, g.inner, g.inner_r);
        // After WindowServer scales by (g.sx, g.sy), every side is 4.0 pt thick on screen.
        let screen_left = g.inner.origin.x * g.sx;
        let screen_top = g.inner.origin.y * g.sy;
        let screen_right = (g.outer.size.width - (g.inner.origin.x + g.inner.size.width)) * g.sx;
        let screen_bottom = (g.outer.size.height - (g.inner.origin.y + g.inner.size.height)) * g.sy;
        for side in [screen_left, screen_top, screen_right, screen_bottom] {
            assert!((side - 4.0).abs() < 1e-9, "side={side}");
        }
        // Inner and outer corners stay circular (12 pt and 16 pt) on screen.
        assert!((g.inner_r.width * g.sx - 12.0).abs() < 1e-9);
        assert!((g.inner_r.height * g.sy - 12.0).abs() < 1e-9);
        assert!((g.outer_r.width * g.sx - 16.0).abs() < 1e-9);
        assert!((g.outer_r.height * g.sy - 16.0).abs() < 1e-9);
        // Point-in-ring check in overlay-local space: hollow inside, filled on edges.
        let in_ring = |x: f64, y: f64| unsafe {
            CGPath::contains_point(Some(&path), std::ptr::null(), CGPoint::new(x, y), true)
        };
        assert!(!in_ring(54.0, 54.0), "interior is hollow");
        assert!(in_ring(g.inner.origin.x / 2.0, 54.0), "left edge filled");
        assert!(in_ring(54.0, g.inner.origin.y / 2.0), "top edge filled");
        assert!(!in_ring(0.5, 0.5), "outside rounded corner is clear");
    }

    /// Made, dressed, recoloured, turned, reshaped, reset and dropped, as a pool uses
    /// one, without WindowServer or Core Animation refusing a step.
    #[test]
    fn a_ca_border_takes_every_look_and_reshapes() {
        if !ca_supported() {
            eprintln!("CAContext or the surface calls are missing: skipped");
            return;
        }
        let _guard = crate::overlay::lock_overlays();
        let overlays = Overlays::new().expect("a connection");
        let frame = CGRect::new(CGPoint::new(-2000.0, -2000.0), CGSize::new(120.0, 90.0));
        let mut b = overlays.create_ca_border(frame, 2.0).expect("a CA border");
        let mut look = BorderLook {
            bounds: frame.size,
            shown: CGSize::new(116.0, 86.0),
            radius: CGSize::new(10.0, 6.0),
            width: 2.0,
            colors: &[[1.0, 0.0, 0.0, 1.0]],
            angle: 0.0,
            glow: None,
        };
        b.set_look(&look);
        let l = &b.layers;
        assert!(!l.stroke.isHidden() && l.gradient_box.isHidden());
        let two = [[1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]];
        look.colors = &two;
        look.angle = 45.0;
        look.glow = Some(GlowLook {
            color: [0.2, 0.8, 1.0, 0.9],
            radius: 5.0,
        });
        b.set_look(&look);
        let l = &b.layers;
        assert!(l.stroke.isHidden() && !l.gradient_box.isHidden() && !l.glow_box.isHidden());
        // Every piece's gradient layer spans the ring's outer box, clipped to its piece.
        for g in l.gradients() {
            assert_eq!(g.frame().size, frame.size);
        }
        b.set_spin(Spin::Loop(Duration::from_secs(2)));
        assert!(b.layers.has_turn() && b.layers.running.is_some_and(|r| r.looping));
        // Hiding pauses the spin; showing resumes it.
        b.set_visible(false);
        assert!(!b.layers.has_turn() && b.layers.running.is_none());
        b.set_visible(true);
        assert!(b.layers.has_turn() && b.layers.running.is_some_and(|r| r.looping));
        let to = CGRect::new(CGPoint::new(-1900.0, -1950.0), CGSize::new(60.0, 40.0));
        look.bounds = to.size;
        look.shown = CGSize::new(56.0, 36.0);
        assert!(b.reshape(to, &look));
        assert_eq!(b.frame(), to);
        let l = &b.layers;
        assert_eq!(l.flip.frame().size.width, 60.0);
        for g in l.gradients() {
            assert_eq!(g.frame().size, to.size);
        }
        assert!(l.shown.as_ref().is_some_and(|s| s.geometry[2] == 56.0));
        assert!(l.has_turn(), "a loop keeps turning through a reshape");
        // A new angle restarts the loop from where it is, not from its start.
        let since = l.running.unwrap().since;
        look.angle = 90.0;
        b.set_look(&look);
        let r = b.layers.running.unwrap();
        assert_eq!((r.angle, r.since), (90.0, since));
        b.set_spin(Spin::Still);
        assert!(!b.layers.has_turn() && b.layers.running.is_none());
        b.set_spin(Spin::Once(Duration::from_millis(500)));
        assert!(!b.layers.has_turn(), "a single turn waits for its focus");
        b.spin_once();
        let first = b.layers.running.expect("a turn");
        assert!(b.layers.has_turn());
        b.spin_once();
        assert_eq!(b.layers.running, Some(first), "not again while under way");
        b.reset();
        assert!(b.layers.glow_box.isHidden() && b.layers.shown.is_none());
        assert!(!b.layers.has_turn() && b.layers.running.is_none());
        let _ = detach_ordering_group(overlays.connection(), b.id());
    }

    fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
        CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
    }

    #[test]
    fn a_cut_snaps_to_pixels_and_meets_each_piece() {
        assert_eq!(
            snap(rect(0.3, 1.2, 10.4, 5.0), 2.0),
            rect(0.5, 1.0, 10.0, 5.0)
        );
        assert_eq!(
            snap(rect(0.4, 0.0, 10.0, 5.0), 1.0),
            rect(0.0, 0.0, 10.0, 5.0)
        );
        let piece = rect(10.0, 0.0, 40.0, 4.0);
        assert_eq!(cut_to(piece, None), piece);
        assert_eq!(
            cut_to(piece, Some(rect(0.0, 0.0, 30.0, 90.0))),
            rect(10.0, 0.0, 20.0, 4.0)
        );
        assert_eq!(
            cut_to(piece, Some(rect(5.0, 2.0, 100.0, 100.0))),
            rect(10.0, 2.0, 40.0, 2.0)
        );
        assert!(is_empty(cut_to(piece, Some(rect(60.0, 0.0, 10.0, 10.0)))));
        assert!(is_empty(cut_to(piece, Some(rect(0.0, 4.0, 100.0, 10.0)))));
    }

    /// No layer above the gradient's masked corners or the glow clips: each piece is cut
    /// on its own, so a turn or a fade never renders the whole overlay offscreen.
    fn assert_nothing_clips_the_whole(b: &CaBorder) {
        let l = &b.layers;
        let root = b.overlay.root_layer();
        // SAFETY: read on the thread that made them, nothing changing them meanwhile.
        let subs = unsafe { root.sublayers() }.expect("the root's sublayers");
        assert!(subs.iter().any(|s| std::ptr::eq(&*s, &*l.flip)));
        assert!(
            l.flip
                .superlayer()
                .is_some_and(|s| std::ptr::eq(&*s, &*root))
        );
        assert!(!root.masksToBounds());
        assert!(!l.flip.masksToBounds());
        assert!(!l.gradient_box.masksToBounds());
        assert!(!l.glow_box.masksToBounds());
    }

    #[test]
    fn a_ca_border_keeps_its_cut_through_a_reshape_and_drops_it_on_reset() {
        if !ca_supported() {
            eprintln!("CAContext or the surface calls are missing: skipped");
            return;
        }
        let _guard = crate::overlay::lock_overlays();
        let overlays = Overlays::new().expect("a connection");
        let frame = CGRect::new(CGPoint::new(-2000.0, -2000.0), CGSize::new(120.0, 90.0));
        let mut b = overlays.create_ca_border(frame, 2.0).expect("a CA border");
        let full = CGRect::new(CGPoint::ZERO, frame.size);
        assert_nothing_clips_the_whole(&b);
        assert!(!b.layers.stroke_cut.masksToBounds());
        assert_eq!(b.layers.stroke_cut.frame(), full);
        let local = rect(10.2, 20.0, 50.0, 30.1);
        b.set_cut(Some(local));
        let want = snap(local, 2.0);
        assert_eq!(b.layers.cut_local, Some(want));
        assert!(b.layers.stroke_cut.masksToBounds());
        assert_eq!(b.layers.stroke_cut.frame(), want);
        assert_eq!(b.layers.stroke_cut.bounds(), want);
        // stroke still covers the whole overlay in the cut's own coordinates.
        assert_eq!(b.layers.stroke.frame(), full);
        assert_eq!(b.layers.flip.frame(), full);
        assert_nothing_clips_the_whole(&b);
        let to = CGRect::new(CGPoint::new(-1900.0, -1950.0), CGSize::new(120.0, 60.0));
        assert!(b.reshape_unseen(to));
        assert_eq!(b.layers.cut_local, Some(want));
        assert_eq!(b.layers.stroke_cut.frame(), want);
        assert!(b.layers.stroke_cut.masksToBounds());
        let look = BorderLook {
            bounds: to.size,
            shown: CGSize::new(116.0, 56.0),
            radius: CGSize::new(8.0, 8.0),
            width: 2.0,
            colors: &[[1.0, 0.0, 0.0, 1.0]],
            angle: 0.0,
            glow: None,
        };
        assert!(b.reshape(to, &look));
        assert_eq!(b.layers.cut_local, Some(want));
        assert_eq!(b.layers.stroke_cut.frame(), want);
        b.reset();
        assert_eq!(b.layers.cut_local, None);
        assert!(!b.layers.stroke_cut.masksToBounds());
        assert_eq!(
            b.layers.stroke_cut.frame(),
            CGRect::new(CGPoint::ZERO, to.size)
        );
        assert_nothing_clips_the_whole(&b);
        let _ = detach_ordering_group(overlays.connection(), b.id());
    }

    #[test]
    fn a_cut_clips_each_gradient_and_glow_piece_in_place() {
        if !ca_supported() {
            eprintln!("CAContext or the surface calls are missing: skipped");
            return;
        }
        let _guard = crate::overlay::lock_overlays();
        let overlays = Overlays::new().expect("a connection");
        let frame = CGRect::new(CGPoint::new(-2000.0, -2000.0), CGSize::new(120.0, 90.0));
        let mut b = overlays.create_ca_border(frame, 2.0).expect("a CA border");
        let two = [[1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]];
        let look = BorderLook {
            bounds: frame.size,
            shown: CGSize::new(112.0, 82.0),
            radius: CGSize::new(10.0, 10.0),
            width: 4.0,
            colors: &two,
            angle: 30.0,
            glow: Some(GlowLook {
                color: [0.2, 0.8, 1.0, 0.9],
                radius: 3.0,
            }),
        };
        b.set_look(&look);
        b.set_spin(Spin::Loop(Duration::from_secs(2)));
        assert!(b.layers.has_turn());
        let frames = |b: &CaBorder| {
            let l = &b.layers;
            let bars: Vec<_> = l
                .gradient_bars
                .iter()
                .map(|p| (p.clip.isHidden(), p.clip.frame()))
                .collect();
            let corners: Vec<_> = l
                .gradient_corners
                .iter()
                .map(|p| (p.clip.isHidden(), p.clip.frame(), p.mask.frame()))
                .collect();
            let glows: Vec<_> = l
                .glow_strips
                .iter()
                .map(|p| (p.clip.isHidden(), p.clip.frame(), p.glow.position()))
                .collect();
            (bars, corners, glows)
        };
        let uncut = frames(&b);
        assert!(uncut.0.iter().all(|(h, _)| !h));
        assert!(uncut.1.iter().all(|(h, _, _)| !h));
        assert!(uncut.2.iter().all(|(h, _, _)| !h));
        let corner_w = uncut.1[0].1.size.width;

        // The left half, cutting into the top-left corner box from below.
        let left = rect(0.0, 6.0, 60.0, 84.0);
        b.set_cut(Some(left));
        assert_nothing_clips_the_whole(&b);
        let l = &b.layers;
        // The right bar and right corners lie wholly outside.
        assert!(l.gradient_bars[3].clip.isHidden());
        assert!(l.gradient_corners[1].clip.isHidden());
        assert!(l.gradient_corners[3].clip.isHidden());
        // The top bar lies above the cut, the bottom one is cut to its left half.
        assert!(l.gradient_bars[0].clip.isHidden());
        let bottom = &l.gradient_bars[1];
        assert!(!bottom.clip.isHidden());
        let c = bottom.clip.frame();
        assert_eq!(c.origin.x, uncut.0[1].1.origin.x);
        assert_eq!(c.origin.x + c.size.width, 60.0);
        assert_eq!(
            bottom.gradient.frame(),
            CGRect::new(CGPoint::new(-c.origin.x, -c.origin.y), frame.size)
        );
        // The left bar is whole; the bottom-left corner too.
        assert!(!l.gradient_bars[2].clip.isHidden());
        assert_eq!(l.gradient_bars[2].clip.frame(), uncut.0[2].1);
        assert_eq!(l.gradient_corners[2].clip.frame(), uncut.1[2].1);
        // The top-left corner box shrinks to the cut, its mask with it, and its ring
        // stays where it was on screen.
        let tl = &l.gradient_corners[0];
        assert!(!tl.clip.isHidden());
        let cf = tl.clip.frame();
        assert_eq!(cf, rect(0.0, 6.0, corner_w, uncut.1[0].1.size.height - 6.0));
        assert_eq!(tl.mask.frame(), CGRect::new(CGPoint::ZERO, cf.size));
        let path = tl.mask.path().expect("a corner path");
        let bbox = CGPath::bounding_box(Some(&path));
        assert!(
            (bbox.origin.y + 6.0).abs() < 1e-9 && bbox.origin.x.abs() < 1e-9,
            "the ring's corner moved up by the cut: {bbox:?}"
        );
        assert_eq!(
            tl.gradient.frame(),
            CGRect::new(CGPoint::new(0.0, -6.0), frame.size)
        );
        // Glow: the right strip is outside; the top and bottom ones are cut, their
        // shadows kept in place on screen.
        assert!(l.glow_strips[3].clip.isHidden());
        assert!(!l.glow_strips[2].clip.isHidden());
        for i in [0, 1] {
            let s = &l.glow_strips[i];
            assert!(!s.clip.isHidden());
            let r = s.clip.frame();
            assert!(r.origin.x + r.size.width <= 60.0);
            let (_, was, was_pos) = uncut.2[i];
            let p = s.glow.position();
            assert_eq!(p.x + r.origin.x, was_pos.x + was.origin.x);
            assert_eq!(p.y + r.origin.y, was_pos.y + was.origin.y);
            let m = s.mask.as_ref().expect("a mask");
            assert_eq!(m.frame(), CGRect::new(CGPoint::ZERO, r.size));
        }
        assert!(l.has_turn(), "a cut keeps the turn under way");

        b.set_cut(None);
        assert_eq!(frames(&b), uncut);
        assert!(!b.layers.stroke_cut.masksToBounds());
        assert!(b.layers.has_turn());
        let _ = detach_ordering_group(overlays.connection(), b.id());
    }

    #[test]
    fn spin_frame_rate_stays_bounded_between_30_and_60_fps() {
        assert_eq!(spin_frame_rate(Duration::from_secs(10)), 30.0);
        assert_eq!(spin_frame_rate(Duration::from_secs(4)), 30.0);
        assert_eq!(spin_frame_rate(Duration::from_secs(3)), 40.0);
        assert_eq!(spin_frame_rate(Duration::from_secs(2)), 60.0);
        assert_eq!(spin_frame_rate(Duration::from_millis(500)), 60.0);
    }
}
