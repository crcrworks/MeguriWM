//! Overlays whose content is a Core Animation layer tree, bound to the window as a
//! surface on the overlays' own connection, as the `cgs` crate 0.5.3 does on the main
//! connection (`docs/research/calayer-overlays.md`). WindowServer's render server
//! draws the layers: a colour change is a layer property, not a redraw of a backing
//! store, and goes through no `SLSDeviceLock`.
//!
//! Making and destroying one costs 10 to 100 times a CPU overlay, and WindowServer
//! grew slower after many (the probe's stall, macOS 26.2): keep them and reuse them,
//! never make one per use.
//!
//! `CAContext` and the surface calls are private and resolved at run time, so that
//! without them [`ca_supported`] is false and the CPU [`Overlay`](super::Overlay) stays.

use super::{
    Overlays, Region, SLSFlushWindowContentRegion, SLSReleaseWindow, SLSSetWindowShape,
    SLWindowContextCreate,
};
use crate::skylight::ConnectionId;
use objc2::{
    msg_send,
    rc::{Retained, autoreleasepool},
    runtime::{AnyClass, AnyObject, Sel},
    sel,
};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGContext};
use objc2_quartz_core::{CALayer, CATransaction};
use std::{
    ffi::{CStr, c_void},
    sync::OnceLock,
};

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const std::ffi::c_char) -> *mut c_void;
}

const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;
/// `SLSBindSurface`'s kind for a CA context (its last argument the context id); 1
/// binds another window.
const BIND_CONTEXT: i32 = 4;

type AddSurface = unsafe extern "C" fn(ConnectionId, u32, *mut u32) -> i32;
type BindSurface = unsafe extern "C" fn(ConnectionId, u32, u32, i32, i32, u32) -> i32;
type SurfaceBounds = unsafe extern "C" fn(ConnectionId, u32, u32, CGRect) -> i32;
type SurfaceResolution = unsafe extern "C" fn(ConnectionId, u32, u32, f64) -> i32;
type SurfaceOpacity = unsafe extern "C" fn(ConnectionId, u32, u32, bool) -> i32;
type OrderSurface = unsafe extern "C" fn(ConnectionId, u32, u32, i32, u32) -> i32;
type RemoveSurface = unsafe extern "C" fn(ConnectionId, u32, u32) -> i32;

struct Api {
    context: &'static AnyClass,
    add: AddSurface,
    bind: BindSurface,
    bounds: SurfaceBounds,
    resolution: SurfaceResolution,
    opacity: SurfaceOpacity,
    order: OrderSurface,
    remove: RemoveSurface,
}

fn symbol(name: &CStr) -> Option<*mut c_void> {
    // SAFETY: a symbol lookup.
    let f = unsafe { dlsym(RTLD_DEFAULT, name.as_ptr()) };
    (!f.is_null()).then_some(f)
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| {
        let context = AnyClass::get(c"CAContext")?;
        let class_methods: [Sel; 2] = [
            sel!(allowsCGSConnections),
            sel!(contextWithCGSConnection:options:),
        ];
        let methods: [Sel; 3] = [sel!(contextId), sel!(setLayer:), sel!(invalidate)];
        if !class_methods
            .iter()
            .all(|&s| context.class_method(s).is_some())
            || !methods
                .iter()
                .all(|&s| context.instance_method(s).is_some())
        {
            return None;
        }
        // SAFETY: SkyLight's functions of these signatures (the cgs crate 0.5.3 and
        // the disassembly of macOS 26.2), when found.
        unsafe {
            Some(Api {
                context,
                add: std::mem::transmute::<*mut c_void, AddSurface>(symbol(c"SLSAddSurface")?),
                bind: std::mem::transmute::<*mut c_void, BindSurface>(symbol(c"SLSBindSurface")?),
                bounds: std::mem::transmute::<*mut c_void, SurfaceBounds>(symbol(
                    c"SLSSetSurfaceBounds",
                )?),
                resolution: std::mem::transmute::<*mut c_void, SurfaceResolution>(symbol(
                    c"SLSSetSurfaceResolution",
                )?),
                opacity: std::mem::transmute::<*mut c_void, SurfaceOpacity>(symbol(
                    c"SLSSetSurfaceOpacity",
                )?),
                order: std::mem::transmute::<*mut c_void, OrderSurface>(symbol(
                    c"SLSOrderSurface",
                )?),
                remove: std::mem::transmute::<*mut c_void, RemoveSurface>(symbol(
                    c"SLSRemoveSurface",
                )?),
            })
        }
    })
    .as_ref()
}

/// Whether [`Overlays::create_ca`] can work here: `CAContext` takes SkyLight
/// connections and every surface call is there. Read once.
pub fn ca_supported() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        api().is_some_and(|api| {
            // SAFETY: a class method of `CAContext` taking nothing and returning BOOL,
            // checked to be there.
            unsafe { msg_send![api.context, allowsCGSConnections] }
        })
    })
}

/// Runs `f`'s layer changes in a transaction of their own, unanimated, and sends it to
/// the render server. The overlay threads have no run loop, so the implicit
/// transaction would never be committed: every change goes through here.
pub fn ca_transaction<R>(f: impl FnOnce() -> R) -> R {
    autoreleasepool(|_| {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let r = f();
        CATransaction::commit();
        CATransaction::flush();
        r
    })
}

/// A window of the overlays' connection whose content is [`CaOverlay::root_layer`],
/// made ordered out and transparent. To be used and dropped on the thread that made
/// it, as its context.
pub struct CaOverlay {
    cid: ConnectionId,
    wid: u32,
    /// 0 until added.
    sid: u32,
    context: Retained<AnyObject>,
    root: Retained<CALayer>,
    frame: CGRect,
    scale: f64,
}

/// Clears WindowServer's freshly allocated backing store before a CA surface is bound
/// and after a size change reallocates it. Otherwise macOS composites the uninitialized
/// store as an opaque white rectangle behind transparent layers (as
/// `cgs::compositor::CgsWindow::clear_backing` does).
fn clear_backing(cid: ConnectionId, wid: u32, size: CGSize) -> bool {
    // SAFETY: our own window; the context is owned (+1) and released right below.
    let Some(context) = (unsafe { SLWindowContextCreate(cid, wid, std::ptr::null()) }) else {
        return false;
    };
    // SAFETY: owned (+1) by `SLWindowContextCreate`.
    let context = unsafe { CFRetained::from_raw(context) };
    let c = Some(&*context);
    CGContext::clear_rect(c, CGRect::new(CGPoint::ZERO, size));
    CGContext::flush(c);
    drop(context);
    // SAFETY: our own window; NULL flushes all of it (best-effort across macOS versions).
    unsafe {
        SLSFlushWindowContentRegion(cid, wid, std::ptr::null());
    }
    true
}

impl Overlays {
    /// As [`Overlays::create`], with a layer tree for its content. None when
    /// [`ca_supported`] is false or WindowServer refuses a step: the CPU overlay is
    /// then the one to use.
    pub fn create_ca(&self, frame: CGRect, scale: f64) -> Option<CaOverlay> {
        if !ca_supported() {
            return None;
        }
        let api = api()?;
        let wid = self.new_window(frame, scale)?;
        if !clear_backing(self.cid, wid, frame.size) {
            // SAFETY: our own window; no context or surface is attached yet.
            unsafe { SLSReleaseWindow(self.cid, wid) };
            return None;
        }
        let context: Option<Retained<AnyObject>> = autoreleasepool(|_| {
            // SAFETY: `+[CAContext contextWithCGSConnection:options:]`, checked to be
            // there: a connection id and no options; the result is autoreleased, and
            // retained here.
            unsafe {
                msg_send![
                    api.context,
                    contextWithCGSConnection: self.cid as u32,
                    options: Option::<&AnyObject>::None
                ]
            }
        });
        let Some(context) = context else {
            // SAFETY: our own window.
            unsafe { SLSReleaseWindow(self.cid, wid) };
            return None;
        };
        let bounds = CGRect::new(CGPoint::ZERO, frame.size);
        let root = ca_transaction(|| {
            let root = CALayer::layer();
            root.setFrame(bounds);
            root.setContentsScale(scale);
            // SAFETY: `-[CAContext setLayer:]`, checked to be there.
            let () = unsafe { msg_send![&*context, setLayer: &*root] };
            root
        });
        let mut o = CaOverlay {
            cid: self.cid,
            wid,
            sid: 0,
            context,
            root,
            frame,
            scale,
        };
        // SAFETY: `-[CAContext contextId]`, checked to be there.
        let context_id: u32 = unsafe { msg_send![&*o.context, contextId] };
        let mut sid = 0;
        // SAFETY: our own window; a valid out-pointer.
        if unsafe { (api.add)(self.cid, wid, &mut sid) } != 0 || sid == 0 {
            // Dropped without a surface to remove.
            return None;
        }
        o.sid = sid;
        // SAFETY: our own window and surface. Dropped on an error, which removes the
        // surface first.
        let bound = unsafe {
            (api.bind)(self.cid, wid, sid, BIND_CONTEXT, 0, context_id) == 0
                && (api.bounds)(self.cid, wid, sid, bounds) == 0
                && (api.resolution)(self.cid, wid, sid, scale) == 0
                && (api.opacity)(self.cid, wid, sid, false) == 0
                && (api.order)(self.cid, wid, sid, 1, 0) == 0
        };
        if !bound {
            return None;
        }
        CATransaction::flush();
        Some(o)
    }
}

impl CaOverlay {
    pub fn id(&self) -> u32 {
        self.wid
    }

    /// As last set here (global top-left points).
    pub fn frame(&self) -> CGRect {
        self.frame
    }

    /// The backing scale it was made for.
    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// The layer that fills it, for sublayers and contents. Change it only within
    /// [`ca_transaction`].
    pub fn root_layer(&self) -> &CALayer {
        &self.root
    }

    /// Fills it with a solid sRGB `color` (`[r, g, b, a]`), as one commit: a frame
    /// shows the old colour or the new one.
    pub fn set_background_color(&self, color: [f64; 4]) {
        let [r, g, b, a] = color;
        let color = CGColor::new_srgb(r, g, b, a);
        ca_transaction(|| self.root.setBackgroundColor(Some(&color)));
    }

    /// Its window's shape, its surface and its root layer to `frame`'s size, and the
    /// window to its origin. Nothing is to be drawn again.
    pub fn reshape(&mut self, frame: CGRect) -> bool {
        self.reshape_with(frame, |_, _| {})
    }

    /// As [`CaOverlay::reshape`], with `f`'s changes to the layers (given the root and
    /// its new bounds) in the same transaction as the root's new frame: no frame shows
    /// the layers laid out for one size in a root of the other. `f` runs only once the
    /// window and its surface took the new shape.
    pub fn reshape_with(&mut self, frame: CGRect, f: impl FnOnce(&CALayer, CGRect)) -> bool {
        let Some(api) = api() else {
            return false;
        };
        let bounds = CGRect::new(CGPoint::ZERO, frame.size);
        let Some(region) = Region::new(bounds) else {
            return false;
        };
        // SAFETY: our own window and surface; the region outlives the call.
        let ok = unsafe {
            SLSSetWindowShape(
                self.cid,
                self.wid,
                frame.origin.x as f32,
                frame.origin.y as f32,
                region.0,
            ) == 0
                && (api.bounds)(self.cid, self.wid, self.sid, bounds) == 0
        };
        if ok {
            if bounds.size != self.frame.size && !clear_backing(self.cid, self.wid, bounds.size) {
                return false;
            }
            ca_transaction(|| {
                self.root.setFrame(bounds);
                f(&self.root, bounds);
            });
            self.frame = frame;
        }
        ok
    }
}

impl Drop for CaOverlay {
    /// The context leaves the window before the window goes, as cgs does: the surface,
    /// then the layer, then the context, then the window.
    fn drop(&mut self) {
        if let Some(api) = api()
            && self.sid != 0
        {
            // SAFETY: our own window and surface (an error if the connection is gone).
            unsafe { (api.remove)(self.cid, self.wid, self.sid) };
        }
        // SAFETY: `-[CAContext setLayer:]` and `-[CAContext invalidate]`, checked to be
        // there when it was made.
        ca_transaction(|| {
            let () = unsafe { msg_send![&*self.context, setLayer: Option::<&CALayer>::None] };
        });
        autoreleasepool(|_| {
            // SAFETY: as above.
            let () = unsafe { msg_send![&*self.context, invalidate] };
            CATransaction::flush();
        });
        // SAFETY: our own window (an error if the connection is already gone).
        unsafe { SLSReleaseWindow(self.cid, self.wid) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skylight::{main_connection, query_windows};
    use objc2_core_foundation::CGSize;
    use std::{
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn a_transaction_gives_back_what_its_changes_give() {
        assert_eq!(ca_transaction(|| 7), 7);
    }

    /// As `released_overlays_leave_window_server`, for the CA overlays: their surface
    /// and context go before the window, and the window goes.
    #[test]
    fn released_ca_overlays_leave_window_server() {
        if !ca_supported() {
            eprintln!("CAContext or the surface calls are missing: skipped");
            return;
        }
        let _guard = crate::overlay::lock_overlays();
        let overlays = Overlays::new().expect("a connection");
        let frame = CGRect::new(CGPoint::new(-2000.0, -2000.0), CGSize::new(100.0, 80.0));
        let mut released = Vec::new();
        for _ in 0..10 {
            let pair = [(); 2].map(|_| overlays.create_ca(frame, 1.0).expect("a CA overlay"));
            for o in &pair {
                o.set_background_color([1.0, 0.5, 0.0, 1.0]);
            }
            released.extend(pair.iter().map(CaOverlay::id));
            drop(pair);
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        let left = loop {
            let left: Vec<u32> = query_windows(main_connection(), &released, 0)
                .expect("a query")
                .records
                .iter()
                .map(|r| r.id)
                .collect();
            if left.is_empty() || Instant::now() >= deadline {
                break left;
            }
            thread::sleep(Duration::from_millis(20));
        };
        assert!(
            left.is_empty(),
            "still in WindowServer: {left:?} of {}",
            released.len()
        );
    }

    #[test]
    fn a_ca_overlay_reshapes_without_a_redraw() {
        if !ca_supported() {
            eprintln!("CAContext or the surface calls are missing: skipped");
            return;
        }
        let _guard = crate::overlay::lock_overlays();
        let overlays = Overlays::new().expect("a connection");
        let frame = CGRect::new(CGPoint::new(-2000.0, -2000.0), CGSize::new(1.0, 1.0));
        let mut o = overlays.create_ca(frame, 2.0).expect("a CA overlay");
        assert_eq!(o.scale(), 2.0);
        o.set_background_color([0.2, 0.4, 0.6, 1.0]);
        let to = CGRect::new(CGPoint::new(-1900.0, -1950.0), CGSize::new(40.0, 30.0));
        assert!(o.reshape(to));
        assert_eq!(o.frame(), to);
        let layer = o.root_layer().frame();
        assert_eq!((layer.size.width, layer.size.height), (40.0, 30.0));
    }
}
