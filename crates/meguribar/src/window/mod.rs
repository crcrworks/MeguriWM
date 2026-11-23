//! Bar windows, screens, and AppKit observers (`docs/design/bar.md` §3, §5.4).
//!
//! Everything here is main-thread only. Findings this module follows are in
//! `docs/research/bar-appkit-probe.md`.

mod input;
mod panel;
mod root_view;
mod screens;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{
    NSApplication, NSApplicationDidChangeScreenParametersNotification,
    NSApplicationDidHideNotification, NSApplicationWillTerminateNotification, NSEvent, NSEventMask,
    NSView, NSWindowDidChangeBackingPropertiesNotification,
    NSWindowDidChangeOcclusionStateNotification, NSWindowOcclusionState, NSWorkspace,
    NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSNotificationName, NSOperationQueue, NSProcessInfo,
    NSProcessInfoPowerStateDidChangeNotification,
};

pub use input::{
    HoverDelta, HoverTarget, HoverTracker, ScrollAccumulator, ScrollInput, ScrollPhase,
};
pub use panel::{
    FADE_ENTER_PT, MENUBAR_BAND_PT, MeguriBarPanel, MenubarFade, collection_behavior_for,
    fade_applies,
};
pub use root_view::{BarRootView, HoverVisualCallback, InputCallback};
pub use screens::{cg_to_ns_rect, display_uuid, enumerate_monitors, ns_to_cg_point, ns_to_cg_rect};

use crate::layout::{FittsBand, FittsEdge, HitMap};
use crate::model::{BarConfig, InputEvent, Rect};

/// A block observer on the main queue, removed on drop.
struct MainObserver {
    center: Retained<NSNotificationCenter>,
    token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl MainObserver {
    fn add(
        center: Retained<NSNotificationCenter>,
        name: &NSNotificationName,
        object: Option<&AnyObject>,
        f: impl Fn(&NSNotification) + 'static,
    ) -> Self {
        let block = RcBlock::new(move |note: NonNull<NSNotification>| {
            // SAFETY: the notification center passes a valid notification.
            f(unsafe { note.as_ref() });
        });
        let queue = NSOperationQueue::mainQueue();
        // SAFETY: the block only ever runs on the main queue, where its
        // non-`Send` captures live, and the token is removed on drop.
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(name),
                object,
                Some(&queue),
                &block,
            )
        };
        Self { center, token }
    }
}

impl Drop for MainObserver {
    fn drop(&mut self) {
        // SAFETY: `token` was returned by `addObserverForName:` on this center.
        unsafe {
            let token = &*Retained::as_ptr(&self.token).cast::<AnyObject>();
            self.center.removeObserver(token);
        }
    }
}

/// `(monitor_uuid, is_drawing_visible)`.
pub type VisibilityCallback = Rc<dyn Fn(&str, bool)>;
/// `(monitor_uuid, backing_scale)`.
pub type BackingCallback = Rc<dyn Fn(&str, f64)>;

/// Callbacks a [`BarWindow`] reports through, all on the main thread.
#[derive(Clone)]
pub struct BarWindowHandlers {
    pub on_input: InputCallback,
    pub on_hover_visual_change: HoverVisualCallback,
    /// `(monitor_uuid, is_drawing_visible)` after an occlusion change.
    pub on_visibility_changed: VisibilityCallback,
    /// `(monitor_uuid, backing_scale)`: refresh `contentsScale` and caches.
    pub on_backing_changed: BackingCallback,
}

impl Default for BarWindowHandlers {
    fn default() -> Self {
        Self {
            on_input: Rc::new(|_: InputEvent| {}),
            on_hover_visual_change: Rc::new(|_, _| {}),
            on_visibility_changed: Rc::new(|_, _| {}),
            on_backing_changed: Rc::new(|_, _| {}),
        }
    }
}

/// The window frame for a panel whose layout is `panel_frame` (global
/// top-left points), and the root view's bounds origin Y.
///
/// The Fitts band lies outside the drawn panel, between it and the screen
/// edge; the window grows over it so clicks and hovers there reach
/// Returns `(window_frame, content_offset_y)` for `panel_frame` grown to cover
/// `fitts`. `BarRootView` keeps its standard `(0, 0)` bounds origin and shifts
/// pointer coordinates by `-content_offset_y`, while `PanelRenderer` positions
/// `BackdropHostView` and `ContentHostView` at `(0, content_offset_y)` so the
/// visible bar stays on `panel_frame` and clicks in the top margin band map to
/// `y ∈ [-band, 0)` as [`HitMap`] expects.
pub fn window_frame_for_fitts(panel_frame: Rect, fitts: Option<FittsBand>) -> (Rect, f64) {
    match fitts {
        Some(FittsBand {
            edge: FittsEdge::Top,
            band,
        }) if band > 0.0 => (
            Rect::new(
                panel_frame.x,
                panel_frame.y - band,
                panel_frame.w,
                panel_frame.h + band,
            ),
            band,
        ),
        Some(FittsBand {
            edge: FittsEdge::Bottom,
            band,
        }) if band > 0.0 => (
            Rect::new(
                panel_frame.x,
                panel_frame.y,
                panel_frame.w,
                panel_frame.h + band,
            ),
            0.0,
        ),
        _ => (panel_frame, 0.0),
    }
}

/// One bar panel per monitor, matched by display UUID.
///
/// Dropping it removes its observers and orders the panel out, so a panel
/// whose display was unplugged never drifts onto another screen (§3.2).
pub struct BarWindow {
    monitor_uuid: String,
    panel: Retained<MeguriBarPanel>,
    root: Retained<BarRootView>,
    /// Panel frame (without the Fitts band), global top-left points.
    frame: Cell<Rect>,
    fitts: Cell<Option<FittsBand>>,
    fade_enabled: Cell<bool>,
    fade: Cell<MenubarFade>,
    _observers: Vec<MainObserver>,
}

impl BarWindow {
    /// Creates the panel hidden; call [`Self::show`] once content is in place.
    pub fn new(
        mtm: MainThreadMarker,
        monitor_uuid: &str,
        cg_frame: Rect,
        primary_height: f64,
        config: &BarConfig,
        handlers: BarWindowHandlers,
    ) -> Self {
        let ns_frame = screens::rect_to_ns(cg_to_ns_rect(cg_frame, primary_height));
        let panel = MeguriBarPanel::new(mtm, ns_frame, config);
        let local = screens::rect_to_ns(Rect::new(0.0, 0.0, cg_frame.w, cg_frame.h));
        let root = BarRootView::new(
            mtm,
            monitor_uuid,
            local,
            config.scroll_threshold,
            config.scroll_momentum,
        );
        root.set_on_input(handlers.on_input.clone());
        root.set_on_hover_visual_change(handlers.on_hover_visual_change.clone());
        panel.setContentView(Some(&root));

        let center = NSNotificationCenter::defaultCenter();
        let object: &AnyObject = &panel;
        let weak = Weak::from_retained(&panel);
        let uuid = monitor_uuid.to_owned();
        let on_visibility = handlers.on_visibility_changed;
        let occlusion = MainObserver::add(
            center.clone(),
            // SAFETY: AppKit's notification name constant.
            unsafe { NSWindowDidChangeOcclusionStateNotification },
            Some(object),
            move |_| {
                if let Some(p) = weak.load() {
                    let visible = p.occlusionState().contains(NSWindowOcclusionState::Visible);
                    p.set_occluded(!visible);
                    on_visibility(&uuid, p.is_visible_for_drawing());
                }
            },
        );
        let weak = Weak::from_retained(&panel);
        let uuid = monitor_uuid.to_owned();
        let on_backing = handlers.on_backing_changed;
        let backing = MainObserver::add(
            center,
            // SAFETY: AppKit's notification name constant.
            unsafe { NSWindowDidChangeBackingPropertiesNotification },
            Some(object),
            move |_| {
                if let Some(p) = weak.load() {
                    on_backing(&uuid, p.backingScaleFactor());
                }
            },
        );

        Self {
            monitor_uuid: monitor_uuid.to_owned(),
            panel,
            root,
            frame: Cell::new(cg_frame),
            fitts: Cell::new(None),
            fade_enabled: Cell::new(fade_applies(config)),
            fade: Cell::new(MenubarFade::default()),
            _observers: vec![occlusion, backing],
        }
    }

    pub fn root_view(&self) -> Retained<NSView> {
        Retained::into_super(self.root.clone())
    }

    pub fn bar_root_view(&self) -> &BarRootView {
        &self.root
    }

    pub fn panel(&self) -> &MeguriBarPanel {
        &self.panel
    }

    pub fn monitor_uuid(&self) -> &str {
        &self.monitor_uuid
    }

    /// Current panel frame in global top-left points (the window itself
    /// also covers the Fitts band, see [`window_frame_for_fitts`]).
    pub fn frame(&self) -> Rect {
        self.frame.get()
    }

    pub fn fitts(&self) -> Option<FittsBand> {
        self.fitts.get()
    }

    /// Moves the panel to `cg_frame`, grown over the Fitts band.
    /// `primary_height` must be re-read after every screen change.
    ///
    /// The hover tracker then takes the live pointer position, so the next
    /// [`Self::set_hit_map`] re-tests where the pointer is now rather than
    /// where it was relative to the old frame.
    pub fn set_frame(&self, cg_frame: Rect, fitts: Option<FittsBand>, primary_height: f64) {
        self.frame.set(cg_frame);
        self.fitts.set(fitts);
        let (window, offset_y) = window_frame_for_fitts(cg_frame, fitts);
        let ns = screens::rect_to_ns(cg_to_ns_rect(window, primary_height));
        self.panel.setFrame_display(ns, true);
        self.root.set_content_offset_y(offset_y);
        self.root.refresh_pointer();
    }

    pub fn apply_config(&self, config: &BarConfig) {
        self.panel.apply_config(config);
        self.root
            .set_scroll_config(config.scroll_threshold, config.scroll_momentum);
        let enabled = fade_applies(config);
        self.fade_enabled.set(enabled);
        if !enabled {
            self.update_menubar_fade(None, Rect::ZERO);
        }
    }

    pub fn show(&self) {
        self.panel.show();
    }

    pub fn hide(&self) {
        self.panel.hide();
    }

    pub fn set_hit_map(&self, hit_map: HitMap) -> bool {
        self.root.set_hit_map(hit_map)
    }

    pub fn hovered_node(&self) -> Option<(u64, String)> {
        self.root.hovered_node()
    }

    /// Skip layout and drawing while this is false; redraw when it turns true.
    pub fn is_drawing_visible(&self) -> bool {
        self.panel.is_visible_for_drawing()
    }

    pub fn backing_scale(&self) -> f64 {
        self.panel.backingScaleFactor()
    }

    /// Drives `fade_on_menubar_hover` from the global pointer (CG points;
    /// `None` when unknown) and this bar's monitor bounds. A no-op unless
    /// [`fade_applies`] to the current config.
    pub fn update_menubar_fade(&self, pointer: Option<(f64, f64)>, screen_bounds: Rect) {
        let mut fade = self.fade.get();
        let changed = fade.update(
            self.fade_enabled.get(),
            pointer,
            screen_bounds,
            self.frame.get(),
        );
        self.fade.set(fade);
        if let Some(faded) = changed {
            self.panel.set_menubar_faded(faded);
            if faded {
                // Ignoring mouse events, the panel gets no `mouseExited:`.
                self.root.clear_hover();
            }
        }
    }

    pub fn is_menubar_faded(&self) -> bool {
        self.fade.get().is_faded()
    }
}

impl Drop for BarWindow {
    fn drop(&mut self) {
        self._observers.clear();
        self.panel.orderOut(None);
        self.panel.close();
    }
}

/// Process-wide observers, registered on the main thread and removed on drop.
pub struct AppObservers {
    _observers: Vec<MainObserver>,
}

impl AppObservers {
    /// `on_low_power_changed` follows Low Power Mode whether or not any
    /// widget subscribes to `sys.battery`. `on_will_terminate` runs when
    /// AppKit terminates the app (AppleScript `quit`, logout), which exits
    /// the process without returning from `run`.
    pub fn new(
        mtm: MainThreadMarker,
        on_screens_changed: impl Fn() + 'static,
        on_accessibility_changed: impl Fn(bool) + 'static,
        on_low_power_changed: impl Fn(bool) + 'static,
        on_will_terminate: impl Fn() + 'static,
    ) -> Self {
        let center = NSNotificationCenter::defaultCenter();
        let screens = MainObserver::add(
            center.clone(),
            // SAFETY: AppKit's notification name constant.
            unsafe { NSApplicationDidChangeScreenParametersNotification },
            None,
            move |_| on_screens_changed(),
        );
        // Another app's "Hide Others" (⌥⌘H) may hide this accessory app;
        // bring the bars back without activating (probe §3).
        let hide = MainObserver::add(
            center.clone(),
            // SAFETY: AppKit's notification name constant.
            unsafe { NSApplicationDidHideNotification },
            None,
            move |_| NSApplication::sharedApplication(mtm).unhideWithoutActivation(),
        );
        let accessibility = MainObserver::add(
            NSWorkspace::sharedWorkspace().notificationCenter(),
            // SAFETY: AppKit's notification name constant.
            unsafe { NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification },
            None,
            move |_| on_accessibility_changed(reduce_transparency_enabled()),
        );
        // Posted on whatever thread changed the state; the block runs on main.
        let low_power = MainObserver::add(
            center.clone(),
            // SAFETY: Foundation's notification name constant.
            unsafe { NSProcessInfoPowerStateDidChangeNotification },
            None,
            move |_| on_low_power_changed(low_power_mode_enabled()),
        );
        let terminate = MainObserver::add(
            center,
            // SAFETY: AppKit's notification name constant.
            unsafe { NSApplicationWillTerminateNotification },
            None,
            move |_| on_will_terminate(),
        );
        Self {
            _observers: vec![screens, hide, accessibility, low_power, terminate],
        }
    }
}

/// Low Power Mode: glass and blur fall back to opaque colors.
pub fn low_power_mode_enabled() -> bool {
    NSProcessInfo::processInfo().isLowPowerModeEnabled()
}

/// "Reduce transparency": glass and blur fall back to opaque colors.
pub fn reduce_transparency_enabled() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceTransparency()
}

/// Global pointer position from every move and drag (other apps' and ours),
/// for `fade_on_menubar_hover` where the pointer is outside the panel.
/// Mouse monitors need no Accessibility permission.
pub struct PointerMonitor {
    monitors: Vec<Retained<AnyObject>>,
}

impl PointerMonitor {
    /// `f` receives the pointer in CG global points (`primary_height` is
    /// read on each event, so pass a getter that tracks screen changes).
    pub fn new(
        _mtm: MainThreadMarker,
        primary_height: impl Fn() -> f64 + 'static,
        f: impl Fn(f64, f64) + 'static,
    ) -> Self {
        let report = Rc::new(move || {
            let p = NSEvent::mouseLocation();
            let (x, y) = ns_to_cg_point(p.x, p.y, primary_height());
            f(x, y);
        });
        let mask = pointer_event_mask();
        let mut monitors = Vec::new();
        let global_report = Rc::clone(&report);
        let global = RcBlock::new(move |_: NonNull<NSEvent>| global_report());
        if let Some(m) = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &global) {
            monitors.push(m);
        }
        let local = RcBlock::new(move |e: NonNull<NSEvent>| -> *mut NSEvent {
            report();
            e.as_ptr()
        });
        // SAFETY: the handler returns the event unchanged; monitors are
        // removed on drop, on the main thread that installed them.
        if let Some(m) =
            unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &local) }
        {
            monitors.push(m);
        }
        Self { monitors }
    }
}

/// Moves and drags: a drag (e.g. a window dragged up to the menu bar) moves
/// the pointer without any `mouseMoved`.
pub fn pointer_event_mask() -> NSEventMask {
    NSEventMask::MouseMoved
        | NSEventMask::LeftMouseDragged
        | NSEventMask::RightMouseDragged
        | NSEventMask::OtherMouseDragged
}

impl Drop for PointerMonitor {
    fn drop(&mut self) {
        for m in self.monitors.drain(..) {
            // SAFETY: `m` was returned by `addGlobal/LocalMonitorForEvents…`.
            unsafe { NSEvent::removeMonitor(&m) };
        }
    }
}
