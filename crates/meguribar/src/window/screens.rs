//! `NSScreen` enumeration and AppKit ↔ CG coordinate conversion
//! (`docs/research/bar-appkit-probe.md` §5).

use std::ptr::NonNull;

use objc2::MainThreadMarker;
use objc2_app_kit::NSScreen;
use objc2_core_foundation::{CFRetained, CFUUID};
use objc2_foundation::{NSNumber, NSRect, ns_string};

use crate::model::{MonitorInfo, Rect};

#[link(name = "ColorSync", kind = "framework")]
unsafe extern "C" {
    fn CGDisplayCreateUUIDFromDisplayID(display: u32) -> Option<NonNull<CFUUID>>;
}

/// AppKit global rect (bottom-left origin, y up) → CG global rect (top-left
/// origin, y down). `primary_height` is `NSScreen.screens[0].frame.height`.
pub fn ns_to_cg_rect(ns: Rect, primary_height: f64) -> Rect {
    Rect::new(ns.x, primary_height - (ns.y + ns.h), ns.w, ns.h)
}

/// Inverse of [`ns_to_cg_rect`] (the formula is its own inverse).
pub fn cg_to_ns_rect(cg: Rect, primary_height: f64) -> Rect {
    Rect::new(cg.x, primary_height - (cg.y + cg.h), cg.w, cg.h)
}

/// AppKit global point → CG global point.
pub fn ns_to_cg_point(x: f64, y: f64, primary_height: f64) -> (f64, f64) {
    (x, primary_height - y)
}

pub(crate) fn rect_from_ns(r: NSRect) -> Rect {
    Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
}

pub(crate) fn rect_to_ns(r: Rect) -> NSRect {
    NSRect::new(
        objc2_foundation::NSPoint::new(r.x, r.y),
        objc2_foundation::NSSize::new(r.w, r.h),
    )
}

/// Every connected screen in global top-left points, plus `H₀`.
///
/// `H₀` comes from `screens[0]` (the screen whose frame origin is (0,0)),
/// never `mainScreen`: that is the screen of the key window, which a bar
/// that never becomes key cannot rely on. Call again on every
/// `NSApplicationDidChangeScreenParametersNotification`; the primary origin
/// moves when displays are plugged in or out.
pub fn enumerate_monitors(mtm: MainThreadMarker) -> (Vec<MonitorInfo>, f64) {
    let screens = NSScreen::screens(mtm);
    let primary_height = screens
        .iter()
        .next()
        .map(|s| s.frame().size.height)
        .unwrap_or(0.0);
    let monitors = screens
        .iter()
        .enumerate()
        .map(|(index, screen)| monitor_info(&screen, index == 0, primary_height))
        .collect();
    (monitors, primary_height)
}

fn monitor_info(screen: &NSScreen, primary: bool, primary_height: f64) -> MonitorInfo {
    let display_id = display_id(screen);
    let bounds = ns_to_cg_rect(rect_from_ns(screen.frame()), primary_height);
    let visible = ns_to_cg_rect(rect_from_ns(screen.visibleFrame()), primary_height);
    let safe_top = screen.safeAreaInsets().top;
    let aux_top_left_width = screen.auxiliaryTopLeftArea().size.width;
    let aux_top_right_width = screen.auxiliaryTopRightArea().size.width;
    MonitorInfo {
        uuid: display_uuid(display_id).unwrap_or_else(|| format!("display-{display_id}")),
        display_id,
        name: screen.localizedName().to_string(),
        bounds,
        visible,
        scale: screen.backingScaleFactor(),
        primary,
        safe_top,
        aux_top_left_width,
        aux_top_right_width,
        notch: MonitorInfo::compute_notch(
            bounds.w,
            safe_top,
            aux_top_left_width,
            aux_top_right_width,
        ),
    }
}

/// `deviceDescription[@"NSScreenNumber"]` is the `CGDirectDisplayID`.
fn display_id(screen: &NSScreen) -> u32 {
    screen
        .deviceDescription()
        .objectForKey(ns_string!("NSScreenNumber"))
        .and_then(|n| n.downcast::<NSNumber>().ok())
        .map(|n| n.unsignedIntValue())
        .unwrap_or(0)
}

/// Stable display UUID, the same string MeguriWM uses for monitors.
pub fn display_uuid(display_id: u32) -> Option<String> {
    // SAFETY: takes any id; returns an owned (+1) CFUUID or null.
    let uuid = unsafe { CGDisplayCreateUUIDFromDisplayID(display_id) }?;
    // SAFETY: the pointer is a +1 reference we now own.
    let uuid = unsafe { CFRetained::from_raw(uuid) };
    CFUUID::new_string(None, Some(&uuid)).map(|s| s.to_string())
}
