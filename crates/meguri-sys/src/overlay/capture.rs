//! Window pictures as `IOSurface`s, and stand-ins that show one as their layer's
//! contents (`docs/design/gpu-decorations.md`, phase 4).
//!
//! [`super::capture`] already gets an `IOSurface` from WindowServer: it wraps it in a
//! `CGImage`, which costs a copy each time a CPU overlay draws it (`CGContextDrawImage`)
//! and each time [`super::Pixels::of`] reads it. Taken here as the surface itself
//! ([`capture_iosurface`]), it goes into `CALayer.contents` as it is and is read in
//! place ([`CapturedSurface::lock_bgra`]). The capture itself takes as long (about 7 ms
//! for another app's window): both go through ScreenCaptureKit's proxy
//! (`docs/research/calayer-overlays.md`).
//!
//! The proxy is private and resolved at run time: without it [`iossck_supported`] is
//! false and [`super::capture`] stays.

use super::{CaOverlay, Overlays, ca_transaction};
use crate::skylight::ConnectionId;
use block2::RcBlock;
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_core_foundation::{
    CFArray, CFDictionary, CFNumber, CFRetained, CFString, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::CGImage;
use objc2_io_surface::{
    IOSurfaceRef, kIOSurfaceBytesPerElement, kIOSurfaceHeight, kIOSurfacePixelFormat,
    kIOSurfaceWidth,
};
use objc2_quartz_core::{CALayer, CATransaction, kCAGravityResize, kCAGravityTopLeft};
use std::{
    cell::Cell,
    ffi::{c_char, c_void},
    ptr::NonNull,
    sync::OnceLock,
};

/// `'BGRA'`: 8-bit blue, green, red, alpha in memory order, as WindowServer's
/// captures are (alpha premultiplied, no row padding, macOS 26.2).
pub const PIXEL_FORMAT_BGRA: u32 = u32::from_be_bytes(*b"BGRA");

/// As [`super::capture`]'s.
const CAPTURE_OPTIONS: u32 = (1 << 11) | (1 << 8);
const SCREEN_CAPTURE_KIT: &std::ffi::CStr =
    c"/System/Library/Frameworks/ScreenCaptureKit.framework/ScreenCaptureKit";
const RTLD_LAZY: i32 = 1;
const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;
/// `kIOSurfaceLockReadOnly`.
const LOCK_READ_ONLY: u32 = 1;

/// `SLSHWCaptureWindowListToIOSurfaceProxying` (ScreenCaptureKit, macOS 26.2): the
/// windows (raw ids in a CFArray without callbacks), options, 0, the surface's send
/// right out, a flag out, and the rect (`CGRectNull` for whole windows).
type Proxying = unsafe extern "C" fn(
    ConnectionId,
    *const CFArray,
    u32,
    u32,
    *mut u32,
    *mut bool,
    CGRect,
) -> i32;

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn mach_port_deallocate(task: u32, name: u32) -> i32;
    static mach_task_self_: u32;
}

#[link(name = "IOSurface", kind = "framework")]
unsafe extern "C" {
    fn IOSurfaceLookupFromMachPort(port: u32) -> Option<NonNull<IOSurfaceRef>>;
    fn IOSurfaceLock(buffer: &IOSurfaceRef, options: u32, seed: *mut u32) -> i32;
    fn IOSurfaceUnlock(buffer: &IOSurfaceRef, options: u32, seed: *mut u32) -> i32;
}

fn proxying() -> Option<Proxying> {
    static PROXYING: OnceLock<Option<Proxying>> = OnceLock::new();
    *PROXYING.get_or_init(|| {
        // SAFETY: loads a system framework, as SkyLight itself does for this call;
        // the handle is kept for the process.
        unsafe { dlopen(SCREEN_CAPTURE_KIT.as_ptr(), RTLD_LAZY) };
        // SAFETY: a symbol lookup.
        let f = unsafe {
            dlsym(
                RTLD_DEFAULT,
                c"SLSHWCaptureWindowListToIOSurfaceProxying".as_ptr(),
            )
        };
        // SAFETY: the function of this signature (the disassembly of macOS 26.2,
        // `docs/research/calayer-overlays.md`), when found.
        (!f.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, Proxying>(f) })
    })
}

/// Whether [`capture_iosurface`] can work here. Read once.
pub fn iossck_supported() -> bool {
    proxying().is_some()
}

/// Any process's window as [`super::capture`] takes it (its display's scale, corners
/// transparent, as large as its transform shows it), as the surface WindowServer made.
/// None when the proxy is missing or refuses: [`super::capture`] is then the one to use.
pub fn capture_iosurface(cid: ConnectionId, wid: u32) -> Option<CapturedSurface> {
    let capture = proxying()?;
    let mut ids = [wid as usize as *const c_void];
    // SAFETY: one value and no callbacks: the array holds the raw window id, as
    // SkyLight reads it.
    let windows = unsafe { CFArray::new(None, ids.as_mut_ptr(), 1, std::ptr::null()) }?;
    let (mut port, mut flag) = (0_u32, false);
    let null = CGRect::new(
        CGPoint::new(f64::INFINITY, f64::INFINITY),
        CGSize::new(0.0, 0.0),
    );
    // SAFETY: a live array and valid out-pointers.
    let error = unsafe {
        capture(
            cid,
            &*windows,
            CAPTURE_OPTIONS,
            0,
            &mut port,
            &mut flag,
            null,
        )
    };
    if port == 0 {
        return None;
    }
    // SAFETY: a send right given to us. The surface takes a reference of its own.
    let surface = (error == 0)
        .then(|| unsafe { IOSurfaceLookupFromMachPort(port) })
        .flatten();
    // SAFETY: as above; given back whether or not it gave a surface.
    unsafe { mach_port_deallocate(mach_task_self_, port) };
    // SAFETY: looked up (+1).
    let surface = unsafe { CFRetained::from_raw(surface?) };
    (surface.width() > 0 && surface.height() > 0).then_some(CapturedSurface(surface))
}

/// A picture of a window, in an `IOSurface` of its own.
pub struct CapturedSurface(CFRetained<IOSurfaceRef>);

impl CapturedSurface {
    pub fn from_surface(surface: CFRetained<IOSurfaceRef>) -> Self {
        Self(surface)
    }

    /// A picture made here, of `pixel(x, y)` (blue, green, red, alpha bytes, alpha
    /// premultiplied), laid out as WindowServer's captures are.
    pub fn new_bgra(
        width: usize,
        height: usize,
        pixel: impl Fn(usize, usize) -> [u8; 4],
    ) -> Option<Self> {
        let side = |n: usize| i32::try_from(n).ok().filter(|&n| n > 0);
        let (w, h) = (side(width)?, side(height)?);
        // SAFETY: IOSurface's own keys.
        let keys = unsafe {
            [
                kIOSurfaceWidth,
                kIOSurfaceHeight,
                kIOSurfaceBytesPerElement,
                kIOSurfacePixelFormat,
            ]
        };
        let values = [
            CFNumber::new_i32(w),
            CFNumber::new_i32(h),
            CFNumber::new_i32(4),
            CFNumber::new_i64(i64::from(PIXEL_FORMAT_BGRA)),
        ];
        let values: Vec<&CFNumber> = values.iter().map(|v| &**v).collect();
        let properties = CFDictionary::<CFString, CFNumber>::from_slices(&keys, &values);
        // SAFETY: CFString keys and CFNumber values, as IOSurfaceCreate takes them.
        let surface = unsafe { IOSurfaceRef::new(properties.as_opaque()) }?;
        let row = surface.bytes_per_row();
        if row < width * 4 || surface.alloc_size() < row * height {
            return None;
        }
        // SAFETY: our own surface, locked for writing; within its bytes, as checked.
        unsafe {
            if IOSurfaceLock(&surface, 0, std::ptr::null_mut()) != 0 {
                return None;
            }
            let base = surface.base_address().as_ptr().cast::<u8>();
            for y in 0..height {
                for x in 0..width {
                    let bytes = pixel(x, y);
                    base.add(y * row + x * 4)
                        .copy_from_nonoverlapping(bytes.as_ptr(), 4);
                }
            }
            IOSurfaceUnlock(&surface, 0, std::ptr::null_mut());
        }
        Some(Self(surface))
    }

    pub fn surface(&self) -> &IOSurfaceRef {
        &self.0
    }

    /// Pixels.
    pub fn width(&self) -> usize {
        self.0.width()
    }

    pub fn height(&self) -> usize {
        self.0.height()
    }

    pub fn pixel_format(&self) -> u32 {
        self.0.pixel_format()
    }

    /// As [`super::picture_size`].
    pub fn size_pt(&self, scale: f64) -> Option<CGSize> {
        let w = self.width() as f64 / scale;
        let h = self.height() as f64 / scale;
        (w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite()).then(|| CGSize::new(w, h))
    }

    /// For `CALayer.contents`, which takes an `IOSurface` as it is.
    pub fn as_objc_object(&self) -> &AnyObject {
        // SAFETY: `IOSurfaceRef` is toll-free bridged to the `IOSurface` class.
        unsafe { &*(&*self.0 as *const IOSurfaceRef).cast::<AnyObject>() }
    }

    fn retained_object(&self) -> Retained<AnyObject> {
        // SAFETY: a live CF object, which `objc_retain` retains as any object.
        unsafe { Retained::retain(std::ptr::from_ref(self.as_objc_object()).cast_mut()) }
            .expect("a live surface")
    }

    /// Its pixels in place, if they are [`PIXEL_FORMAT_BGRA`] in one plane, until the
    /// guard goes. None for another format: read a `CGImage` of it instead.
    pub fn lock_bgra(&self) -> Option<LockedSurface<'_>> {
        let s = &*self.0;
        if s.pixel_format() != PIXEL_FORMAT_BGRA || s.plane_count() > 1 {
            return None;
        }
        // SAFETY: our own surface; no seed.
        if unsafe { IOSurfaceLock(s, LOCK_READ_ONLY, std::ptr::null_mut()) } != 0 {
            return None;
        }
        let locked = LockedSurface {
            surface: s,
            base: s.base_address().as_ptr().cast::<u8>(),
            width: s.width(),
            height: s.height(),
            row: s.bytes_per_row(),
        };
        let fits = locked.row >= locked.width * 4
            && s.alloc_size() >= locked.row * locked.height
            && s.bytes_per_element() == 4;
        // Unlocked by the guard's drop either way.
        fits.then_some(locked)
    }
}

/// A [`CapturedSurface`] locked for reading, as [`super::Pixels`] reads a copy: the
/// same bytes, in the same order.
pub struct LockedSurface<'a> {
    surface: &'a IOSurfaceRef,
    base: *const u8,
    width: usize,
    height: usize,
    row: usize,
}

impl LockedSurface<'_> {
    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn bytes_per_row(&self) -> usize {
        self.row
    }

    /// From the top left, the 4 bytes in memory order as [`super::Pixels::at`] gives
    /// them: blue, green, red, alpha from the low byte on a little-endian Mac.
    pub fn at(&self, x: usize, y: usize) -> u32 {
        assert!(x < self.width && y < self.height);
        // SAFETY: within the locked surface, checked to hold `row * height` bytes.
        let bytes = unsafe {
            std::ptr::read_unaligned(self.base.add(y * self.row + x * 4).cast::<[u8; 4]>())
        };
        u32::from_ne_bytes(bytes)
    }
}

impl Drop for LockedSurface<'_> {
    fn drop(&mut self) {
        // SAFETY: locked read-only in `lock_bgra`.
        unsafe { IOSurfaceUnlock(self.surface, LOCK_READ_ONLY, std::ptr::null_mut()) };
    }
}

/// A stand-in made a CA overlay, to be kept and reused: a picture is a contents swap,
/// not a redraw. Its `content` layer fills it, transparent where the picture is.
/// To be used and dropped on the thread that made it, as [`CaOverlay`].
pub struct CaStandIn {
    overlay: CaOverlay,
    content: Retained<CALayer>,
    /// What `content` shows: an `IOSurface` or a `CGImage`.
    current: Option<Retained<AnyObject>>,
}

impl CaStandIn {
    /// Ordered out and empty at `frame`. None when [`Overlays::create_ca`] gives none:
    /// the CPU overlay is then the one to use.
    pub fn new(overlays: &Overlays, frame: CGRect, scale: f64) -> Option<Self> {
        let overlay = overlays.create_ca(frame, scale)?;
        let content = ca_transaction(|| {
            let content = CALayer::layer();
            content.setFrame(CGRect::new(CGPoint::ZERO, frame.size));
            content.setContentsScale(scale);
            // SAFETY: a CoreAnimation constant.
            content.setContentsGravity(unsafe { kCAGravityTopLeft });
            content.setMasksToBounds(true);
            content.setBackgroundColor(None);
            let root = overlay.root_layer();
            root.setBackgroundColor(None);
            root.addSublayer(&content);
            content
        });
        Some(Self {
            overlay,
            content,
            current: None,
        })
    }

    pub fn id(&self) -> u32 {
        self.overlay.id()
    }

    pub fn frame(&self) -> CGRect {
        self.overlay.frame()
    }

    pub fn scale(&self) -> f64 {
        self.overlay.scale()
    }

    pub fn overlay(&self) -> &CaOverlay {
        &self.overlay
    }

    /// Shows `surface` from its top left at the stand-in's scale, or `stretch_to_fit`
    /// it to the stand-in as [`super::Overlay::draw_image`] does.
    pub fn set_surface(&mut self, surface: &CapturedSurface, stretch_to_fit: bool) {
        self.show(Some(surface.retained_object()), stretch_to_fit);
    }

    /// As [`CaStandIn::set_surface`]: `CALayer.contents` takes the image as it is.
    pub fn set_cgimage(&mut self, image: &CGImage, stretch_to_fit: bool) {
        // SAFETY: a live CF object, retained as any object; `CGImage` is a valid
        // `CALayer.contents`.
        let image =
            unsafe { Retained::retain(std::ptr::from_ref(image).cast::<AnyObject>().cast_mut()) };
        self.show(image, stretch_to_fit);
    }

    /// Shows nothing, and lets go of what it showed.
    pub fn clear_contents(&mut self) {
        self.show(None, false);
    }

    /// As [`CaOverlay::reshape`], with its content layer.
    pub fn reshape(&mut self, frame: CGRect) -> bool {
        if !self.overlay.reshape(frame) {
            return false;
        }
        let bounds = CGRect::new(CGPoint::ZERO, frame.size);
        ca_transaction(|| self.content.setFrame(bounds));
        true
    }

    /// One commit: a frame shows the old contents or the new. The old ones are let
    /// go once the render server has the new ones, as the `cgs` crate's
    /// `PreviewLayer::set_sample` does (all 1,619 completions came in the probe).
    /// CoreAnimation calls completion blocks on the main thread, from its run loop
    /// (`NSApp.run()` in meguriwm): until it runs, the old contents are kept.
    fn show(&mut self, contents: Option<Retained<AnyObject>>, stretch_to_fit: bool) {
        if contents.is_none() && self.current.is_none() {
            return;
        }
        let old = std::mem::replace(&mut self.current, contents);
        let content = &self.content;
        let current = self.current.as_deref();
        ca_transaction(|| {
            if let Some(old) = old {
                let old = Cell::new(Some(old));
                // SAFETY: `old` is always an `IOSurface` or `CGImage`, both of which
                // are thread-safe to release when Core Animation invokes the completion
                // block on the main thread's run loop.
                let release = RcBlock::new(move || drop(old.take()));
                // SAFETY: within the transaction, which copies the block.
                unsafe { CATransaction::setCompletionBlock(Some(&release)) };
            }
            // SAFETY: CoreAnimation constants.
            let gravity = unsafe {
                if stretch_to_fit {
                    kCAGravityResize
                } else {
                    kCAGravityTopLeft
                }
            };
            content.setContentsGravity(gravity);
            // SAFETY: an `IOSurface`, a `CGImage` or nothing.
            unsafe { content.setContents(current) };
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skylight::{main_connection, query_windows};
    use objc2_core_foundation::CFType;
    use std::{
        thread,
        time::{Duration, Instant},
    };

    /// A surface the test fills itself: pixel (x, y) is `B = x, G = y, R = 7, A = 255`.
    fn bgra_surface(width: usize, height: usize) -> CapturedSurface {
        CapturedSurface::new_bgra(width, height, |x, y| [x as u8, y as u8, 7, 255])
            .expect("a surface")
    }

    fn retain_count(s: &CapturedSurface) -> isize {
        // SAFETY: a CF object.
        let cf = unsafe { &*(s.surface() as *const IOSurfaceRef).cast::<CFType>() };
        objc2_core_foundation::CFGetRetainCount(Some(cf))
    }

    #[test]
    fn the_proxy_is_found_on_this_mac() {
        // ScreenCaptureKit has had it since macOS 14; the answer is kept.
        assert_eq!(iossck_supported(), iossck_supported());
        if !iossck_supported() {
            eprintln!("SLSHWCaptureWindowListToIOSurfaceProxying is missing");
        }
    }

    #[test]
    fn no_window_gives_no_surface() {
        if !iossck_supported() {
            return;
        }
        let overlays = Overlays::new().expect("a connection");
        assert!(capture_iosurface(overlays.connection(), 0).is_none());
    }

    #[test]
    fn a_locked_surface_reads_its_bgra_bytes_in_memory_order() {
        let s = bgra_surface(40, 30);
        assert_eq!(s.pixel_format(), PIXEL_FORMAT_BGRA);
        assert_eq!((s.width(), s.height()), (40, 30));
        let size = s.size_pt(2.0).expect("a size");
        assert_eq!((size.width, size.height), (20.0, 15.0));
        let locked = s.lock_bgra().expect("BGRA");
        assert_eq!((locked.width(), locked.height()), (40, 30));
        assert!(locked.bytes_per_row() >= 40 * 4);
        assert_eq!(locked.at(0, 0), u32::from_ne_bytes([0, 0, 7, 255]));
        assert_eq!(locked.at(39, 29), u32::from_ne_bytes([39, 29, 7, 255]));
        assert_eq!(locked.at(5, 3).to_ne_bytes(), [5, 3, 7, 255]);
    }

    #[test]
    fn a_surface_of_another_format_is_not_read() {
        // SAFETY: IOSurface's own keys.
        let keys = unsafe { [kIOSurfaceWidth, kIOSurfaceHeight, kIOSurfacePixelFormat] };
        let values = [
            CFNumber::new_i32(8),
            CFNumber::new_i32(8),
            CFNumber::new_i64(i64::from(u32::from_be_bytes(*b"RGBA"))),
        ];
        let values: Vec<&CFNumber> = values.iter().map(|v| &**v).collect();
        let properties = CFDictionary::<CFString, CFNumber>::from_slices(&keys, &values);
        // SAFETY: as above.
        let Some(surface) = (unsafe { IOSurfaceRef::new(properties.as_opaque()) }) else {
            return;
        };
        assert!(CapturedSurface::from_surface(surface).lock_bgra().is_none());
    }

    /// Swapped, reshaped and cleared, the stand-in keeps each surface it showed for
    /// the completion of the commit that replaced it (called from the main run loop,
    /// which a test thread does not run), and its window leaves WindowServer when
    /// dropped.
    #[test]
    fn a_ca_stand_in_swaps_reshapes_clears_and_leaves() {
        if !super::super::ca_supported() {
            eprintln!("CAContext or the surface calls are missing: skipped");
            return;
        }
        let overlays = Overlays::new().expect("a connection");
        let frame = CGRect::new(CGPoint::new(-2000.0, -2000.0), CGSize::new(20.0, 15.0));
        let mut s = CaStandIn::new(&overlays, frame, 2.0).expect("a CA stand-in");
        assert_eq!((s.frame(), s.scale()), (frame, 2.0));
        let surfaces: Vec<_> = (0..4).map(|_| bgra_surface(40, 30)).collect();
        let counts = || surfaces.iter().map(retain_count).collect::<Vec<_>>();
        let before = counts();
        for (i, surface) in surfaces.iter().enumerate() {
            s.set_surface(surface, i % 2 == 1);
        }
        let shown = counts();
        assert!(shown[3] > before[3], "the one shown is kept");
        let to = CGRect::new(CGPoint::new(-1900.0, -1950.0), CGSize::new(30.0, 25.0));
        assert!(s.reshape(to));
        assert_eq!(s.frame(), to);
        let layer = s.content.frame();
        assert_eq!((layer.size.width, layer.size.height), (30.0, 25.0));
        s.clear_contents();
        // SAFETY: read back on the thread that set it.
        assert!(unsafe { s.content.contents() }.is_none());
        assert!(s.current.is_none());
        thread::sleep(Duration::from_millis(50));
        let held = counts();
        for (i, (&h, &b)) in held.iter().zip(&before).enumerate() {
            assert!(
                h > b,
                "surface {i} let go before its commit completed: {h} vs {b}"
            );
        }
        s.clear_contents();
        assert_eq!(counts(), held, "clearing nothing changes nothing");
        let wid = s.id();
        drop(s);
        let deadline = Instant::now() + Duration::from_secs(2);
        let left = loop {
            let left = query_windows(main_connection(), &[wid], 0)
                .expect("a query")
                .records
                .len();
            if left == 0 || Instant::now() >= deadline {
                break left;
            }
            thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(left, 0, "still in WindowServer");
    }
}
