//! The windows that show the dims, the group bars and the notifications: SkyLight windows of the
//! main connection, each carrying a Core Animation layer tree (`cgs`'s
//! [`CgsWindow`] and [`WindowSurface`]), made and driven on the main thread, which
//! runs `NSApplication` and is otherwise idle.
//!
//! None is an `NSWindow`, so MeguriWM stays `NSApplicationActivationPolicy::Prohibited`:
//! a raw SkyLight window takes no key focus and needs no activation, and the blur is
//! a `CABackdropLayer` in its tree ([`backdrop_blur`]), which WindowServer composites
//! whatever the app's policy (`NSGlassEffectView` would need an `NSWindow`). The
//! windows let events through (`cgs` tags them so), have no shadow, and are made once
//! per display (the dims), per group shown (the bars, whose windows are kept for the
//! next groups once theirs go) or once (the notifications), then only reshaped,
//! ordered in and out: making Core Animation windows is slow
//! (`docs/research/calayer-overlays.md`).
//!
//! Anything WindowServer refuses is warned of once and leaves that decoration out.
//!
//! The main thread never waits for the overlay lock a border or cover worker holds:
//! whatever needs it is put off by a millisecond and tried again, so the
//! notifications, display changes and Core Animation's completions it runs are not
//! held up.

use super::{
    dim::{Anchor, Backdrop, Kind, Place, Scene, Shown, Step},
    groupbar::{self, Corners, GroupBarSpec},
    hud::{self, Hud},
};
use crate::run::warn;
use cgs::compositor::{
    CgsWindow, CgsWindowError, G_CONNECTION, LayerTransaction, WindowSurface, WindowTransaction,
    backdrop_blur,
};
use dispatch2::{DispatchQueue, DispatchTime};
use meguri_core::{Gradient, GroupBarConfig, GroupId, Rect, WindowId};
use meguri_sys::overlay::try_lock_overlays;
use objc2::{MainThreadMarker, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{
    NSFont, NSFontManager, NSFontTraitMask, NSFontWeight, NSFontWeightBlack, NSFontWeightBold,
    NSFontWeightHeavy, NSFontWeightLight, NSFontWeightMedium, NSFontWeightRegular,
    NSFontWeightSemibold, NSFontWeightThin, NSFontWeightUltraLight,
};
use objc2_core_foundation::{CFArray, CFNumber, CFRetained, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_foundation::{NSArray, NSNumber, NSString};
use objc2_quartz_core::{
    CACornerMask, CAGradientLayer, CALayer, CATextLayer, CATransaction, kCAAlignmentCenter,
    kCATruncationEnd,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    mem::ManuallyDrop,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    time::{Duration, Instant},
};

/// One over `NSStatusWindowLevel` (25), where a bar sits: over the apps' windows,
/// their floating panels, and the bar.
const HUD_LEVEL: i32 = 26;
/// The notifications' background: dark and translucent over a blur.
const HUD_BACKGROUND: [f64; 4] = [0.08, 0.08, 0.09, 0.72];
const HUD_BLUR: f64 = 20.0;
const HUD_RADIUS: f64 = 9.0;
/// The longest a timer is set for: one due later wakes then and is set again.
const MAX_DELAY: Duration = Duration::from_secs(86_400);
/// How soon what found the overlay lock held is tried again.
const RETRY: Duration = Duration::from_millis(1);
/// How many windows of bars gone are kept, ordered out, for the groups to come.
const BAR_POOL: usize = 8;
/// The blur under the tabs with `group.groupbar.blur`.
const BAR_BLUR: f64 = 20.0;

#[link(name = "SkyLight", kind = "framework")]
unsafe extern "C" {
    fn SLSMoveWindowsToManagedSpace(cid: i32, windows: &CFArray, space: u64) -> i32;
}

thread_local! {
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
}

pub(super) fn install(_mtm: MainThreadMarker, hud: Arc<Hud>) {
    HOST.with(|h| *h.borrow_mut() = Some(Host::new(hud)));
}

/// Runs `f` on the main thread, once its run loop runs.
pub(super) fn on_main(f: impl FnOnce(&mut Host) + Send + 'static) {
    DispatchQueue::main().exec_async(move || with_host(f));
}

/// Runs `f` on the main thread after `delay`, at most [`MAX_DELAY`].
fn after(delay: Duration, f: impl FnOnce(&mut Host) + Send + 'static) {
    // Never run at once instead: a wake that is due later would wake again at once.
    if let Ok(at) = DispatchTime::try_from(delay.min(MAX_DELAY)) {
        let _ = DispatchQueue::main().after(at, move || with_host(f));
    }
}

fn with_host(f: impl FnOnce(&mut Host) + Send + 'static) {
    HOST.with(|h| {
        let Ok(mut h) = h.try_borrow_mut() else {
            // Run from within another (a run loop spun by AppKit): run it after.
            on_main(f);
            return;
        };
        if let Some(host) = h.as_mut()
            && catch_unwind(AssertUnwindSafe(|| f(host))).is_err()
        {
            warn(format_args!(
                "panic while drawing the dims or notifications"
            ));
        }
    });
}

pub(super) struct Host {
    hud: Arc<Hud>,
    shown: Shown,
    slots: HashMap<u32, Slot>,
    notes: Option<Plate>,
    bars: HashMap<GroupId, BarPlate>,
    /// Windows of bars gone, ordered out, oldest first.
    bar_pool: Vec<BarPlate>,
    bar_config: GroupBarConfig,
    /// A bar's window could not be made: not tried again until the config changes.
    bars_failed: bool,
    place: Option<Place>,
    fade_in: Duration,
    fade_out: Duration,
    /// The time a wake to take expired notifications away is set for.
    wake: Option<Instant>,
    /// The notifications' window could not be placed: not tried again until they go
    /// elsewhere.
    notes_failed: bool,
    /// A scene that found the overlay lock held, and whether windows were ordered
    /// since the scene before it.
    pending: Option<(Scene, bool)>,
    /// A retry of `pending`, or of drawing the notifications, is set.
    retrying: bool,
    notes_retrying: bool,
    warned: bool,
}

#[derive(Default)]
struct Slot {
    frame: Rect,
    scale: f64,
    special: Option<Plate>,
    around: Option<Plate>,
    /// Plates that could not be made are not tried again until the display changes.
    failed: [bool; 2],
}

impl Slot {
    fn plate(&mut self, kind: Kind) -> &mut Option<Plate> {
        match kind {
            Kind::Special => &mut self.special,
            Kind::Around => &mut self.around,
        }
    }
}

/// A window and its layer tree: `body` holds what shows, `tint` the dim's black.
/// Every method but [`Plate::join`] wants the overlay lock held. Dropped surface
/// first, then the window, with the lock if it can be had.
struct Plate {
    surface: ManuallyDrop<WindowSurface>,
    window: ManuallyDrop<CgsWindow>,
    root: Retained<CALayer>,
    body: Retained<CALayer>,
    tint: Retained<CALayer>,
    blur: Option<(f64, Retained<CALayer>)>,
    frame: CGRect,
    scale: f64,
    space: Option<u64>,
    shown: Option<Backdrop>,
    /// Counts the hides, so that one ordering out after its fade knows whether it
    /// was shown again meanwhile.
    hides: u64,
}

fn cg(r: Rect) -> CGRect {
    CGRect::new(
        CGPoint::new(r.origin.x, r.origin.y),
        CGSize::new(r.size.width, r.size.height),
    )
}

fn bounds(size: CGSize) -> CGRect {
    CGRect::new(CGPoint::new(0.0, 0.0), size)
}

fn color([r, g, b, a]: [f64; 4]) -> CFRetained<CGColor> {
    CGColor::new_srgb(r, g, b, a)
}

fn argb(c: u32) -> [f64; 4] {
    let channel = |shift: u32| f64::from((c >> shift) & 0xff) / 255.0;
    [channel(16), channel(8), channel(0), channel(24)]
}

impl Drop for Plate {
    fn drop(&mut self) {
        // Held already when dropped while a scene is shown.
        let _lock = try_lock_overlays();
        {
            let _t = LayerTransaction::disabled().flush_on_commit();
            // SAFETY: an empty list of sublayers.
            unsafe { self.root.setSublayers(None) };
        }
        // SAFETY: dropped once, here, and not used after.
        unsafe {
            ManuallyDrop::drop(&mut self.surface);
            ManuallyDrop::drop(&mut self.window);
        }
    }
}

impl Plate {
    fn new(frame: CGRect, scale: f64) -> Result<Self, CgsWindowError> {
        let window = CgsWindow::new_compositor(frame, 0.0)?;
        window.set_resolution(scale)?;
        window.disable_shadow();
        let root = CALayer::layer();
        let body = CALayer::layer();
        let tint = CALayer::layer();
        {
            let _t = LayerTransaction::disabled();
            for layer in [&root, &body, &tint] {
                layer.setFrame(bounds(frame.size));
                layer.setContentsScale(scale);
            }
            body.setOpacity(0.0);
            tint.setBackgroundColor(Some(&color([0.0, 0.0, 0.0, 1.0])));
            body.addSublayer(&tint);
            root.addSublayer(&body);
        }
        let surface = WindowSurface::new_scaled(window.id(), bounds(frame.size), &root, scale)?;
        window.order_out()?;
        Ok(Self {
            surface: ManuallyDrop::new(surface),
            window: ManuallyDrop::new(window),
            root,
            body,
            tint,
            blur: None,
            frame,
            scale,
            space: None,
            shown: None,
            hides: 0,
        })
    }

    fn fit(&mut self, frame: CGRect, scale: f64) -> Result<(), CgsWindowError> {
        let tx = WindowTransaction::new()?;
        tx.set_rounded_frame(&self.window, frame, 0.0)?;
        self.surface.set_bounds_in(&tx, bounds(frame.size));
        tx.commit();
        self.window.set_resolution(scale)?;
        self.surface.set_scale(scale)?;
        let _t = LayerTransaction::disabled().flush_on_commit();
        let mut layers = vec![&self.root, &self.body, &self.tint];
        if let Some((_, blur)) = &self.blur {
            layers.push(blur);
        }
        for layer in layers {
            layer.setFrame(bounds(frame.size));
            layer.setContentsScale(scale);
        }
        self.frame = frame;
        self.scale = scale;
        Ok(())
    }

    /// Joins the Space the display shows: a window made on another stays there.
    fn join(&mut self, space: Option<u64>) {
        let Some(space) = space.filter(|&s| Some(s) != self.space) else {
            return;
        };
        let windows = CFArray::from_retained_objects(&[CFNumber::new_i32(self.window.id() as i32)]);
        // SAFETY: our own window; the array outlives the call.
        if unsafe { SLSMoveWindowsToManagedSpace(*G_CONNECTION, windows.as_opaque(), space) } == 0 {
            self.space = Some(space);
        }
    }

    fn set_blur(&mut self, radius: f64) {
        if self.blur.as_ref().map_or(0.0, |(r, _)| *r) == radius {
            return;
        }
        let _t = LayerTransaction::disabled();
        if let Some((_, old)) = self.blur.take() {
            old.removeFromSuperlayer();
        }
        if radius > 0.0
            && let Some(layer) = backdrop_blur(radius)
        {
            layer.setFrame(bounds(self.frame.size));
            self.body.insertSublayer_atIndex(&layer, 0);
            self.blur = Some((radius, layer));
        }
    }

    fn show(&mut self, b: Backdrop, reorder: bool, fade: Duration) -> Result<(), CgsWindowError> {
        self.set_blur(b.blur);
        let was = self.shown.replace(b);
        let moved = was.is_none_or(|w| (w.level, w.sublevel) != (b.level, b.sublevel));
        if moved {
            self.window.set_level(b.level)?;
            self.window.set_sublevel(b.sublevel)?;
        }
        // Put at another level or sublevel, it went in front of the windows there.
        if moved || reorder {
            match b.anchor {
                Anchor::Below(wid) => self.window.order_below(Some(wid))?,
                Anchor::Bottom => self.window.order_below(None)?,
                Anchor::Top => self.window.order_above(None)?,
            }
        }
        {
            let _t = LayerTransaction::disabled();
            self.tint.setOpacity(b.alpha);
        }
        fade_to(
            &self.body,
            1.0,
            if was.is_none() { fade } else { Duration::ZERO },
        );
        Ok(())
    }

    /// Fades out, then orders out unless shown again meanwhile.
    fn hide(&mut self, fade: Duration) -> Option<u64> {
        self.shown.take()?;
        self.hides += 1;
        fade_to(&self.body, 0.0, fade);
        if fade.is_zero() {
            let _ = self.window.order_out();
            return None;
        }
        Some(self.hides)
    }

    fn order_out_after(&mut self, hides: u64) {
        if self.shown.is_none() && self.hides == hides {
            let _ = self.window.order_out();
        }
    }
}

fn fade_to(layer: &CALayer, opacity: f32, fade: Duration) {
    CATransaction::begin();
    if fade.is_zero() {
        CATransaction::setDisableActions(true);
    } else {
        CATransaction::setAnimationDuration(fade.as_secs_f64());
    }
    layer.setOpacity(opacity);
    CATransaction::commit();
    CATransaction::flush();
}

impl Host {
    fn new(hud: Arc<Hud>) -> Self {
        Self {
            hud,
            shown: Shown::default(),
            slots: HashMap::new(),
            notes: None,
            bars: HashMap::new(),
            bar_pool: Vec::new(),
            bar_config: GroupBarConfig::default(),
            bars_failed: false,
            place: None,
            fade_in: Duration::ZERO,
            fade_out: Duration::ZERO,
            wake: None,
            notes_failed: false,
            pending: None,
            retrying: false,
            notes_retrying: false,
            warned: false,
        }
    }

    fn failed(&mut self, what: &str, e: CgsWindowError) {
        if !std::mem::replace(&mut self.warned, true) {
            warn(format_args!("could not show {what}: {e}; it is left out"));
        }
    }

    /// Shows `scene` now, or once a worker lets the overlay lock go; a later scene
    /// takes the place of one waiting.
    pub(super) fn apply(&mut self, scene: Scene, restacked: bool) {
        let restacked = restacked || self.pending.take().is_some_and(|(_, r)| r);
        let Some(lock) = try_lock_overlays() else {
            self.pending = Some((scene, restacked));
            if !std::mem::replace(&mut self.retrying, true) {
                after(RETRY, |host| {
                    host.retrying = false;
                    if let Some((scene, restacked)) = host.pending.take() {
                        host.apply(scene, restacked);
                    }
                });
            }
            return;
        };
        self.fade_in = scene.fade_in;
        self.fade_out = scene.fade_out;
        for step in self.shown.steps(&scene.displays, restacked) {
            self.step(step);
        }
        self.show_bars(&scene.groupbars, &scene.groupbar_config, restacked);
        drop(lock);
        if scene.hud != self.place {
            self.place = scene.hud;
            self.notes_failed = false;
            self.draw_notes();
        }
    }

    fn step(&mut self, step: Step) {
        match step {
            Step::Drop { display } => {
                self.slots.remove(&display);
            }
            Step::Fit {
                display,
                frame,
                scale,
            } => {
                let slot = self.slots.entry(display).or_default();
                slot.frame = frame;
                slot.scale = scale;
                slot.failed = [false; 2];
                let mut error = None;
                for plate in [&mut slot.special, &mut slot.around].into_iter().flatten() {
                    if let Err(e) = plate.fit(cg(frame), scale) {
                        error = Some(e);
                    }
                }
                if let Some(e) = error {
                    self.failed("a dim", e);
                }
            }
            Step::Show {
                display,
                kind,
                backdrop,
                space,
                reorder,
            } => {
                let fade = self.fade_in;
                let slot = self.slots.entry(display).or_default();
                let i = kind as usize;
                if slot.plate(kind).is_none() {
                    if slot.failed[i] || slot.scale == 0.0 {
                        return;
                    }
                    match Plate::new(cg(slot.frame), slot.scale) {
                        Ok(p) => *slot.plate(kind) = Some(p),
                        Err(e) => {
                            slot.failed[i] = true;
                            self.failed("a dim", e);
                            return;
                        }
                    }
                }
                let Some(plate) = slot.plate(kind).as_mut() else {
                    return;
                };
                plate.join(space);
                if let Err(e) = plate.show(backdrop, reorder, fade) {
                    self.failed("a dim", e);
                }
            }
            Step::Hide { display, kind } => {
                let fade = self.fade_out;
                let Some(plate) = self
                    .slots
                    .get_mut(&display)
                    .and_then(|s| s.plate(kind).as_mut())
                else {
                    return;
                };
                if let Some(hides) = plate.hide(fade) {
                    order_out_after(fade, display, kind, hides);
                }
            }
        }
    }

    /// Shows `bars`, each in its group's window: one gone goes back to the pool,
    /// one new takes a window from it.
    fn show_bars(&mut self, bars: &[GroupBarSpec], cfg: &GroupBarConfig, restacked: bool) {
        if *cfg != self.bar_config {
            self.bar_config = cfg.clone();
            self.bars_failed = false;
            for bar in self.bars.values_mut().chain(&mut self.bar_pool) {
                bar.drawn = None;
            }
        }
        let gone: Vec<GroupId> = self
            .bars
            .keys()
            .copied()
            .filter(|g| !bars.iter().any(|b| b.group_id == *g))
            .collect();
        for g in gone {
            if let Some(mut bar) = self.bars.remove(&g) {
                bar.hide();
                if self.bar_pool.len() >= BAR_POOL {
                    self.bar_pool.remove(0);
                }
                self.bar_pool.push(bar);
            }
        }
        let mut error = None;
        for spec in bars {
            if !self.bars.contains_key(&spec.group_id) {
                let bar = match self.bar_pool.pop() {
                    Some(bar) => bar,
                    None if self.bars_failed => continue,
                    None => match BarPlate::new(cg(spec.frame), spec.scale) {
                        Ok(bar) => bar,
                        Err(e) => {
                            self.bars_failed = true;
                            error = Some(e);
                            continue;
                        }
                    },
                };
                self.bars.insert(spec.group_id, bar);
            }
            if let Some(bar) = self.bars.get_mut(&spec.group_id)
                && let Err(e) = bar.show(spec, &self.bar_config, restacked)
            {
                error = Some(e);
            }
        }
        if let Some(e) = error {
            self.failed("a group bar", e);
        }
    }

    /// Draws the notifications that show now, and wakes again when the next one's
    /// time is up.
    pub(super) fn draw_notes(&mut self) {
        let Some(_lock) = try_lock_overlays() else {
            if !std::mem::replace(&mut self.notes_retrying, true) {
                after(RETRY, |host| {
                    host.notes_retrying = false;
                    host.draw_notes();
                });
            }
            return;
        };
        // Changes from here on wake it again.
        self.hud.drawing();
        let now = Instant::now();
        let (notes, deadline) = {
            let mut stack = self.hud.stack();
            stack.prune(now);
            let notes: Vec<hud::Note> = stack.live(now).cloned().collect();
            (notes, stack.deadline())
        };
        self.wake_at(deadline);
        let place = self.place.filter(|_| !self.notes_failed);
        let order_out = |host: &Self| {
            if let Some(plate) = &host.notes {
                let _ = plate.window.order_out();
            }
        };
        let (Some(place), false) = (place, notes.is_empty()) else {
            order_out(self);
            return;
        };
        // Made only while they fit: the layout leaves out those below.
        let mut rows: Vec<Row> = Vec::new();
        let mut bottom = None;
        for n in &notes {
            let row = Row::new(n, place.scale);
            let Some(b) = hud::fits(place.area, bottom, row.size.1) else {
                break;
            };
            bottom = Some(b);
            rows.push(row);
        }
        let sizes: Vec<(f64, f64)> = rows.iter().map(|r| r.size).collect();
        let Some((frame, rects)) = hud::layout(place.area, &sizes) else {
            order_out(self);
            return;
        };
        let frame = cg(frame);
        if let Err(e) = self.place_notes(frame, place.scale, place.space) {
            self.notes_failed = true;
            order_out(self);
            self.failed("the notifications", e);
            return;
        }
        let Some(plate) = &self.notes else {
            return;
        };
        {
            let _t = LayerTransaction::disabled().flush_on_commit();
            // SAFETY: an empty list of sublayers.
            unsafe { plate.body.setSublayers(None) };
            for (row, rect) in rows.iter().zip(rects) {
                // Layers go bottom-left up; the layout goes top-left down.
                let y = frame.size.height - rect.origin.y - rect.size.height;
                row.layer.setFrame(CGRect::new(
                    CGPoint::new(rect.origin.x, y),
                    CGSize::new(rect.size.width, rect.size.height),
                ));
                row.lay_out(rect.size.width, rect.size.height);
                plate.body.addSublayer(&row.layer);
            }
        }
    }

    fn place_notes(
        &mut self,
        frame: CGRect,
        scale: f64,
        space: Option<u64>,
    ) -> Result<(), CgsWindowError> {
        match &mut self.notes {
            Some(plate) => {
                if plate.frame != frame || plate.scale != scale {
                    plate.fit(frame, scale)?;
                }
            }
            None => {
                let plate = Plate::new(frame, scale)?;
                {
                    let _t = LayerTransaction::disabled();
                    plate.tint.removeFromSuperlayer();
                    plate.body.setOpacity(1.0);
                }
                plate.window.set_level(HUD_LEVEL)?;
                self.notes = Some(plate);
            }
        }
        let Some(plate) = &mut self.notes else {
            return Ok(());
        };
        plate.join(space);
        plate.window.order_above(None)
    }

    fn wake_at(&mut self, deadline: Option<Instant>) {
        let Some(at) = deadline else {
            return;
        };
        if self.wake.is_some_and(|w| w <= at && w > Instant::now()) {
            return;
        }
        self.wake = Some(at);
        // A little after, so that it is past due when it wakes.
        let delay = at.saturating_duration_since(Instant::now()) + Duration::from_millis(1);
        after(delay, |host| {
            host.wake = None;
            host.draw_notes();
        });
    }
}

/// Orders out a dim whose fade has ended, unless it was shown again meanwhile.
fn order_out_after(delay: Duration, display: u32, kind: Kind, hides: u64) {
    after(delay, move |host| {
        let Some(_lock) = try_lock_overlays() else {
            order_out_after(RETRY, display, kind, hides);
            return;
        };
        if let Some(p) = host
            .slots
            .get_mut(&display)
            .and_then(|s| s.plate(kind).as_mut())
        {
            p.order_out_after(hides);
        }
    });
}

/// A group's bar: its window, where it was ordered (its level, sublevel and the
/// window it is in front of; none while ordered out) and what its layers show.
struct BarPlate {
    plate: Plate,
    ordered: Option<(i32, i32, WindowId)>,
    /// None to draw again.
    drawn: Option<GroupBarSpec>,
}

/// Whether `a` and `b` draw alike: a bar moved, or ordered elsewhere, is not drawn
/// again.
fn same_look(a: &GroupBarSpec, b: &GroupBarSpec) -> bool {
    a.frame.size.approx_eq(&b.frame.size, 0.01)
        && a.scale == b.scale
        && a.locked == b.locked
        && a.focused == b.focused
        && a.tabs == b.tabs
}

impl BarPlate {
    fn new(frame: CGRect, scale: f64) -> Result<Self, CgsWindowError> {
        let plate = Plate::new(frame, scale)?;
        {
            let _t = LayerTransaction::disabled();
            plate.tint.removeFromSuperlayer();
            plate.body.setOpacity(1.0);
        }
        Ok(Self {
            plate,
            ordered: None,
            drawn: None,
        })
    }

    /// Reshaped only when moved or resized, drawn again only when it looks
    /// otherwise, and ordered again when its window may have gone in front of it.
    fn show(
        &mut self,
        spec: &GroupBarSpec,
        cfg: &GroupBarConfig,
        restacked: bool,
    ) -> Result<(), CgsWindowError> {
        let frame = cg(spec.frame);
        if !Rect::approx_eq(&rect_of(self.plate.frame), &spec.frame, 0.01)
            || self.plate.scale != spec.scale
        {
            self.plate.fit(frame, spec.scale)?;
        }
        self.plate.join(spec.space);
        if self.drawn.as_ref().is_none_or(|d| !same_look(d, spec)) {
            self.draw(spec, cfg);
            self.drawn = Some(spec.clone());
        }
        let at = (spec.level, spec.sublevel, spec.anchor);
        let was = self.ordered.replace(at);
        if was.is_none_or(|(level, sublevel, _)| (level, sublevel) != (at.0, at.1)) {
            self.plate.window.set_level(spec.level)?;
            self.plate.window.set_sublevel(spec.sublevel)?;
        }
        // Put at another level or sublevel, it went in front of the windows there.
        if was != Some(at) || restacked {
            self.plate.window.order_above(Some(spec.anchor.0))?;
        }
        Ok(())
    }

    fn hide(&mut self) {
        if self.ordered.take().is_some() {
            let _ = self.plate.window.order_out();
        }
    }

    fn draw(&self, spec: &GroupBarSpec, cfg: &GroupBarConfig) {
        let body = &self.plate.body;
        let height = spec.frame.size.height;
        // Layers go bottom-left up; the layout goes top-left down.
        let flip = |r: Rect| {
            CGRect::new(
                CGPoint::new(r.origin.x, height - r.origin.y - r.size.height),
                CGSize::new(r.size.width, r.size.height),
            )
        };
        let layouts = groupbar::layout_tabs(spec.frame.size, spec.tabs.len(), cfg);
        let count = layouts.len();
        let blur = cfg.blur.then_some(BAR_BLUR);
        let scale = spec.scale;
        let mtm = MainThreadMarker::new();
        let mut fonts: Vec<(u16, Retained<NSFont>)> = Vec::new();
        let _t = LayerTransaction::disabled().flush_on_commit();
        // SAFETY: an empty list of sublayers.
        unsafe { body.setSublayers(None) };
        for (i, (tab, at)) in spec.tabs.iter().zip(&layouts).enumerate() {
            let style = groupbar::tab_style(spec, tab, cfg);
            if at.indicator_rect.area() > 0.0 {
                let fill = CALayer::layer();
                fill.setBackgroundColor(Some(&color(style.indicator.components())));
                let corners = groupbar::corners(i, count, cfg.round_only_edges, cfg.stacked);
                let radius = f64::from(cfg.rounding.max(0));
                body.addSublayer(&tile(
                    flip(at.indicator_rect),
                    fill,
                    radius,
                    corners,
                    blur,
                    scale,
                ));
            }
            if cfg.gradients
                && let Some(strip) = at.strip_rect
            {
                let corners =
                    groupbar::corners(i, count, cfg.gradient_round_only_edges, cfg.stacked);
                let radius = f64::from(cfg.gradient_rounding.max(0));
                let fill = gradient_layer(style.gradient);
                body.addSublayer(&tile(flip(strip), fill, radius, corners, blur, scale));
            }
            if let Some(r) = at.title_rect
                && !tab.title.is_empty()
            {
                let font = match fonts.iter().find(|(w, _)| *w == style.weight) {
                    Some((_, font)) => font.clone(),
                    None => {
                        let font = bar_font(&cfg.font_family, cfg.font_size, style.weight, mtm);
                        fonts.push((style.weight, font.clone()));
                        font
                    }
                };
                let text = title_layer(&tab.title, &font, style.text.components(), scale);
                let line = text.preferredFrameSize().height;
                let r = flip(r);
                text.setFrame(CGRect::new(
                    CGPoint::new(r.origin.x, r.origin.y + (r.size.height - line) / 2.0),
                    CGSize::new(r.size.width, line),
                ));
                body.addSublayer(&text);
            }
        }
    }
}

fn rect_of(r: CGRect) -> Rect {
    Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
}

/// Top-down corners to Core Animation's, whose y goes up.
fn corner_mask(c: Corners) -> CACornerMask {
    let bit = |on: bool, b: usize| if on { b } else { 0 };
    CACornerMask(
        bit(c.bottom_left, 1) | bit(c.bottom_right, 2) | bit(c.top_left, 4) | bit(c.top_right, 8),
    )
}

/// `fill` at `rect`, rounded at `corners` (at most half its height or width), over
/// a blur of `blur`.
fn tile(
    rect: CGRect,
    fill: Retained<CALayer>,
    radius: f64,
    corners: Corners,
    blur: Option<f64>,
    scale: f64,
) -> Retained<CALayer> {
    let radius = radius
        .min(rect.size.height / 2.0)
        .min(rect.size.width / 2.0)
        .max(0.0);
    let round = |layer: &CALayer| {
        layer.setCornerRadius(radius);
        layer.setMaskedCorners(corner_mask(corners));
        layer.setMasksToBounds(radius > 0.0);
        layer.setContentsScale(scale);
    };
    let Some(blur) = blur.and_then(backdrop_blur) else {
        fill.setFrame(rect);
        round(&fill);
        return fill;
    };
    let holder = CALayer::layer();
    holder.setFrame(rect);
    round(&holder);
    holder.setMasksToBounds(true);
    blur.setFrame(bounds(rect.size));
    fill.setFrame(bounds(rect.size));
    fill.setContentsScale(scale);
    holder.addSublayer(&blur);
    holder.addSublayer(&fill);
    holder
}

/// As Hyprland renders `col.*` for `gradients`: vertical from bottom to top,
/// fading a single colour to transparent at the top.
fn gradient_layer(g: &Gradient) -> Retained<CALayer> {
    let layer = CAGradientLayer::layer();
    let stops = g.colors();
    let (colors, locations): (Vec<CFRetained<CGColor>>, Vec<Retained<NSNumber>>) =
        if stops.len() <= 1 {
            let base = g.first().components();
            let top = [base[0], base[1], base[2], 0.0];
            (
                vec![color(base), color(top)],
                vec![NSNumber::new_f64(0.0), NSNumber::new_f64(1.0)],
            )
        } else {
            let last = (stops.len() - 1) as f64;
            (
                stops.iter().map(|c| color(c.components())).collect(),
                (0..stops.len())
                    .map(|i| NSNumber::new_f64(i as f64 / last))
                    .collect(),
            )
        };
    let colors = CFArray::from_retained_objects(&colors);
    // SAFETY: a CFArray is an NSArray (toll-free bridged), of CGColors, which
    // `colors` takes.
    unsafe {
        let colors = &*(CFRetained::as_ptr(&colors).as_ptr() as *const NSArray);
        layer.setColors(Some(colors));
    }
    layer.setLocations(Some(&NSArray::from_retained_slice(&locations)));
    layer.setStartPoint(CGPoint::new(0.5, 0.0));
    layer.setEndPoint(CGPoint::new(0.5, 1.0));
    Retained::into_super(layer)
}

/// `font_family` (the system font when empty or not found) at `font_size` and
/// `weight` (CSS: 400 regular, 700 bold).
fn bar_font(
    family: &str,
    size: i32,
    weight: u16,
    mtm: Option<MainThreadMarker>,
) -> Retained<NSFont> {
    let size = f64::from(size.max(1));
    if !family.is_empty() {
        let name = NSString::from_str(family);
        // NSFontManager's weights go from 1 to 14: 5 is regular, 9 bold.
        let steps = ((f64::from(weight) - 100.0) / 75.0 + 1.0)
            .round()
            .clamp(1.0, 14.0) as isize;
        let found = mtm.and_then(|mtm| {
            NSFontManager::sharedFontManager(mtm).fontWithFamily_traits_weight_size(
                &name,
                NSFontTraitMask(0),
                steps,
                size,
            )
        });
        if let Some(font) = found.or_else(|| NSFont::fontWithName_size(&name, size)) {
            return font;
        }
    }
    NSFont::systemFontOfSize_weight(size, system_weight(weight))
}

fn system_weight(weight: u16) -> NSFontWeight {
    // SAFETY: AppKit's constants, read only.
    unsafe {
        match weight {
            0..=149 => NSFontWeightUltraLight,
            150..=249 => NSFontWeightThin,
            250..=349 => NSFontWeightLight,
            350..=449 => NSFontWeightRegular,
            450..=549 => NSFontWeightMedium,
            550..=649 => NSFontWeightSemibold,
            650..=749 => NSFontWeightBold,
            750..=849 => NSFontWeightHeavy,
            _ => NSFontWeightBlack,
        }
    }
}

/// A title centred in its tab, cut short with an ellipsis.
fn title_layer(s: &str, font: &NSFont, rgba: [f64; 4], scale: f64) -> Retained<CATextLayer> {
    let layer = CATextLayer::layer();
    let string = NSString::from_str(s);
    // SAFETY: an NSFont is a CTFont (toll-free bridged), which `font` takes; the
    // string is an NSString, which `string` takes.
    unsafe {
        layer.setFont(Some(&*(std::ptr::from_ref(font).cast::<CFType>())));
        layer.setString(Some(AsRef::<AnyObject>::as_ref(&*string)));
        layer.setTruncationMode(kCATruncationEnd);
        layer.setAlignmentMode(kCAAlignmentCenter);
    }
    layer.setFontSize(font.pointSize());
    layer.setForegroundColor(Some(&color(rgba)));
    layer.setContentsScale(scale);
    layer
}

/// A notification's layers: a rounded, blurred pill with a stripe of its colour,
/// its icon's glyph and its text.
struct Row {
    layer: Retained<CALayer>,
    blur: Option<Retained<CALayer>>,
    tint_bg: Retained<CALayer>,
    stripe: Retained<CALayer>,
    glyph: Option<(Retained<CATextLayer>, CGSize)>,
    text: (Retained<CATextLayer>, CGSize),
    size: (f64, f64),
}

fn text_layer(s: &str, size: f64, rgba: [f64; 4], scale: f64) -> (Retained<CATextLayer>, CGSize) {
    let layer = CATextLayer::layer();
    let font = NSFont::systemFontOfSize(size);
    let string = NSString::from_str(s);
    // SAFETY: an NSFont is a CTFont (toll-free bridged), which `font` takes; the
    // string is an NSString, which `string` takes.
    unsafe {
        layer.setFont(Some(&*(Retained::as_ptr(&font).cast::<CFType>())));
        layer.setString(Some(AsRef::<AnyObject>::as_ref(&*string)));
        layer.setTruncationMode(kCATruncationEnd);
    }
    layer.setFontSize(size);
    layer.setForegroundColor(Some(&color(rgba)));
    layer.setContentsScale(scale);
    let measured = layer.preferredFrameSize();
    (layer, measured)
}

impl Row {
    fn new(n: &hud::Note, scale: f64) -> Self {
        let tint = argb(n.color);
        let size = if n.font_size.is_finite() && n.font_size > 0.0 {
            n.font_size
        } else {
            hud::FONT_SIZE
        };
        let text = text_layer(&n.text, size, [1.0, 1.0, 1.0, 1.0], scale);
        let glyph = Some(hud::glyph(n.icon))
            .filter(|g| !g.is_empty())
            .map(|g| text_layer(g, size, tint, scale));
        let layer = CALayer::layer();
        layer.setCornerRadius(HUD_RADIUS);
        layer.setMasksToBounds(true);
        layer.setContentsScale(scale);
        let blur = backdrop_blur(HUD_BLUR);
        let tint_bg = CALayer::layer();
        tint_bg.setBackgroundColor(Some(&color(HUD_BACKGROUND)));
        tint_bg.setContentsScale(scale);
        let stripe = CALayer::layer();
        stripe.setBackgroundColor(Some(&color(tint)));
        if let Some(blur) = &blur {
            layer.addSublayer(blur);
        }
        layer.addSublayer(&tint_bg);
        layer.addSublayer(&stripe);
        if let Some((g, _)) = &glyph {
            layer.addSublayer(g);
        }
        layer.addSublayer(&text.0);
        let size = hud::row_size(
            (text.1.width, text.1.height),
            glyph
                .as_ref()
                .map_or((0.0, 0.0), |(_, s)| (s.width, s.height)),
        );
        Self {
            layer,
            blur,
            tint_bg,
            stripe,
            glyph,
            text,
            size,
        }
    }

    fn lay_out(&self, width: f64, height: f64) {
        let full = bounds(CGSize::new(width, height));
        if let Some(blur) = &self.blur {
            blur.setFrame(full);
        }
        self.tint_bg.setFrame(full);
        self.stripe.setFrame(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(hud::STRIPE, height),
        ));
        let mut x = hud::STRIPE + hud::PAD_X;
        let centred = |h: f64| (height - h) / 2.0;
        if let Some((g, s)) = &self.glyph {
            g.setFrame(CGRect::new(CGPoint::new(x, centred(s.height)), *s));
            x += s.width + hud::PAD_X / 2.0;
        }
        let (t, s) = &self.text;
        let w = (width - x - hud::PAD_X).max(0.0);
        t.setFrame(CGRect::new(
            CGPoint::new(x, centred(s.height)),
            CGSize::new(w, s.height),
        ));
    }
}
