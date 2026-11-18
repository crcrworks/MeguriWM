//! Display enumeration through public CoreGraphics plus the SkyLight current-space query.

use crate::skylight::{self, ConnectionId};
use objc2_core_foundation::{CFRetained, CFUUID, CGPoint, CGRect};
use objc2_core_graphics::{CGDisplayBounds, CGGetActiveDisplayList};
use std::{ffi::c_void, ptr::NonNull};

#[link(name = "ColorSync", kind = "framework")]
unsafe extern "C" {
    fn CGDisplayCreateUUIDFromDisplayID(display: u32) -> Option<NonNull<CFUUID>>;
}

type ReconfigurationCallback =
    unsafe extern "C-unwind" fn(display: u32, flags: u32, info: *mut c_void);

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGDisplayMirrorsDisplay(display: u32) -> u32;
    fn CGWarpMouseCursorPosition(at: CGPoint) -> i32;
    fn CGAssociateMouseAndMouseCursorPosition(connected: u8) -> i32;
    fn CGDisplayRegisterReconfigurationCallback(
        callback: ReconfigurationCallback,
        info: *mut c_void,
    ) -> i32;
}

/// `kCGDisplayBeginConfigurationFlag`: the display is about to change.
const BEGIN_CONFIGURATION: u32 = 1;

/// Calls `f` on the main thread each time a display is about to change (`true`),
/// and once it changed (`false`). The first call comes before macOS moves windows
/// for the change, and before AppKit reports the new screens. Never undone.
pub fn on_reconfiguration(f: impl Fn(bool) + 'static) -> bool {
    unsafe extern "C-unwind" fn call(_display: u32, flags: u32, info: *mut c_void) {
        // SAFETY: `info` is the leaked closure below, only called on the main thread.
        let f = unsafe { &*info.cast::<Box<dyn Fn(bool)>>() };
        f(flags & BEGIN_CONFIGURATION != 0);
    }
    let f: Box<Box<dyn Fn(bool)>> = Box::new(Box::new(f));
    // SAFETY: the closure lives for the rest of the process.
    unsafe { CGDisplayRegisterReconfigurationCallback(call, Box::into_raw(f).cast()) == 0 }
}

/// Moves the pointer to `at` (global top-left points) without posting an event.
/// The mouse is associated with the pointer again at once: after a warp, macOS
/// otherwise holds the pointer still for a moment.
pub fn warp_pointer(at: CGPoint) -> bool {
    // SAFETY: plain calls with values.
    unsafe { CGWarpMouseCursorPosition(at) == 0 && CGAssociateMouseAndMouseCursorPosition(1) == 0 }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DisplayRecord {
    pub id: u32,
    /// Global top-left coordinates.
    pub bounds: CGRect,
    pub uuid: Option<String>,
    pub current_space: Option<u64>,
}

/// The active displays, the main one first, but those that mirror another.
pub fn active_displays(cid: ConnectionId) -> Vec<DisplayRecord> {
    let mut ids = [0u32; 32];
    let mut count = 0u32;
    // SAFETY: the buffer holds `ids.len()` entries.
    let e = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if e.0 != 0 {
        return Vec::new();
    }
    ids[..count as usize]
        .iter()
        // Not a display that mirrors another: the one it mirrors stands for both, as
        // one place on the screen.
        // SAFETY: takes any id; 0 (`kCGNullDirectDisplay`) when it mirrors none.
        .filter(|&&id| unsafe { CGDisplayMirrorsDisplay(id) } == 0)
        .map(|&id| {
            // SAFETY: returns an owned (+1) CFUUID or null.
            let uuid = unsafe { CGDisplayCreateUUIDFromDisplayID(id) }
                .map(|p| unsafe { CFRetained::from_raw(p) })
                .and_then(|u| CFUUID::new_string(None, Some(&u)));
            DisplayRecord {
                id,
                bounds: CGDisplayBounds(id),
                current_space: uuid
                    .as_deref()
                    .and_then(|u| skylight::current_space(cid, u)),
                uuid: uuid.map(|u| u.to_string()),
            }
        })
        .collect()
}

/// What CoreGraphics says of a display's hardware and mode.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hardware {
    /// The mode's size in pixels.
    pub pixel_width: usize,
    pub pixel_height: usize,
    /// Hz; 0 when the display does not say (some built-in panels).
    pub refresh_rate: f64,
    /// The size of the panel in millimetres; 0 when unknown.
    pub width_mm: f64,
    pub height_mm: f64,
    pub serial: u32,
    /// Degrees clockwise.
    pub rotation: f64,
    pub built_in: bool,
}

/// The hardware of display `id`. Reads CoreGraphics' own copy of the mode, so it
/// costs no round trip to WindowServer.
pub fn hardware(id: u32) -> Hardware {
    use objc2_core_graphics::{
        CGDisplayCopyDisplayMode, CGDisplayIsBuiltin, CGDisplayMode, CGDisplayRotation,
        CGDisplayScreenSize, CGDisplaySerialNumber,
    };
    let mode = CGDisplayCopyDisplayMode(id);
    let mode = mode.as_deref();
    let size = CGDisplayScreenSize(id);
    Hardware {
        pixel_width: CGDisplayMode::pixel_width(mode),
        pixel_height: CGDisplayMode::pixel_height(mode),
        refresh_rate: CGDisplayMode::refresh_rate(mode),
        width_mm: size.width,
        height_mm: size.height,
        serial: CGDisplaySerialNumber(id),
        rotation: CGDisplayRotation(id),
        built_in: CGDisplayIsBuiltin(id),
    }
}
