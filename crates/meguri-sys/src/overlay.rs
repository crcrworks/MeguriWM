//! Overlays live on a SkyLight connection of their own ([`Overlays`]), so that holding
//! back its screen updates while a window is reshaped and redrawn
//! ([`Overlays::hold_updates`]) holds back nothing else. When the process exits,
//! WindowServer destroys them with the connection.

pub mod border;
mod ca;
pub mod capture;

pub use ca::{CaOverlay, ca_supported, ca_transaction};

use crate::skylight::ConnectionId;
use objc2_core_foundation::{
    CFArray, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGAffineTransform,
    CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBlendMode, CGContext, CGDataProvider, CGImage, CGInterpolationQuality, CGLayer, CGPath,
    CGPreflightScreenCaptureAccess,
};
use std::{
    ffi::c_void,
    mem::ManuallyDrop,
    ptr::NonNull,
    sync::{Mutex, MutexGuard},
};

/// Serializes overlay creation, drawing and commits across threads: concurrent
/// `SLSDeviceLock` / `SLSTransaction` calls stall 500 ms in `_SLSTransactionWaitSource`.
static OVERLAY_LOCK: Mutex<()> = Mutex::new(());

pub fn lock_overlays() -> MutexGuard<'static, ()> {
    OVERLAY_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Non-blocking variant for the main thread so it never stalls `NSApplication`
/// notifications or Core Animation completion blocks while a worker holds the lock.
pub fn try_lock_overlays() -> Option<MutexGuard<'static, ()>> {
    match OVERLAY_LOCK.try_lock() {
        Ok(guard) => Some(guard),
        Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

/// `SLSSetWindowTags`, as JankyBorders: bit 1 floats it above normal windows' handling,
/// bit 9 lets events through. Bit 3 must stay clear: with it the window takes the
/// clicks over it even with bit 9 (clicked under a border of `meguriwm run`, macOS 26.2).
const TAGS: u64 = (1 << 1) | (1 << 9);
/// The shadow property JankyBorders sets to 0 so that its borders have no shadow.
const SHADOW_DENSITY: &str = "com.apple.WindowShadowDensity";
/// `kCGBackingStoreBuffered`.
const BUFFERED: i32 = 2;
/// `SLSHWCaptureWindowList` options, as yabai (b2dc8b4) captures a window for the
/// proxy it animates.
const CAPTURE_OPTIONS: u32 = (1 << 11) | (1 << 8);

#[link(name = "SkyLight", kind = "framework")]
unsafe extern "C" {
    fn SLSNewConnection(zero: i32, cid: *mut ConnectionId) -> i32;
    fn SLSReleaseConnection(cid: ConnectionId) -> i32;
    fn SLSNewWindow(
        cid: ConnectionId,
        kind: i32,
        x: f32,
        y: f32,
        region: *const c_void,
        wid: *mut u32,
    ) -> i32;
    fn SLSReleaseWindow(cid: ConnectionId, wid: u32) -> i32;
    fn CGSNewRegionWithRect(rect: *const CGRect, region: *mut *const c_void) -> i32;
    fn CGSNewRegionWithRectList(
        rects: *const CGRect,
        count: u32,
        region: *mut *const c_void,
    ) -> i32;
    fn SLSSetWindowShape(cid: ConnectionId, wid: u32, x: f32, y: f32, region: *const c_void)
    -> i32;
    fn SLSSetWindowResolution(cid: ConnectionId, wid: u32, resolution: f64) -> i32;
    fn SLSSetWindowOpacity(cid: ConnectionId, wid: u32, opaque: bool) -> i32;
    fn SLSSetWindowTags(cid: ConnectionId, wid: u32, tags: *const u64, size: i32) -> i32;
    fn SLSWindowSetShadowProperties(wid: u32, properties: &CFDictionary) -> i32;
    fn SLWindowContextCreate(
        cid: ConnectionId,
        wid: u32,
        options: *const c_void,
    ) -> Option<NonNull<CGContext>>;
    fn SLSFlushWindowContentRegion(cid: ConnectionId, wid: u32, dirty: *const c_void) -> i32;
    fn SLSWindowFreezeWithOptions(cid: ConnectionId, wid: u32, options: *const c_void) -> i32;
    fn SLSWindowThaw(cid: ConnectionId, wid: u32) -> i32;
    fn SLSDisableUpdate(cid: ConnectionId) -> i32;
    fn SLSReenableUpdate(cid: ConnectionId) -> i32;
    fn SLSTransactionCreate(cid: ConnectionId) -> Option<NonNull<CFType>>;
    fn SLSTransactionOrderWindow(tx: &CFType, wid: u32, order: i32, relative: u32) -> i32;
    fn SLSTransactionSetWindowLevel(tx: &CFType, wid: u32, level: i32) -> i32;
    fn SLSTransactionSetWindowSubLevel(tx: &CFType, wid: u32, sublevel: i32);
    fn SLSTransactionSetWindowAlpha(tx: &CFType, wid: u32, alpha: f32) -> i32;
    fn SLSTransactionMoveWindowWithGroup(tx: &CFType, wid: u32, point: CGPoint) -> i32;
    fn SLSTransactionSetWindowTransform(
        tx: &CFType,
        wid: u32,
        zero: i32,
        also_zero: i32,
        transform: CGAffineTransform,
    ) -> i32;
    fn SLSTransactionCommit(tx: &CFType, synchronous: i32) -> i32;
    fn SLSMoveWindowsToManagedSpace(cid: ConnectionId, windows: &CFArray, space: u64) -> i32;
    fn SLSHWCaptureWindowList(
        cid: ConnectionId,
        windows: *const u32,
        count: i32,
        options: u32,
    ) -> Option<NonNull<CFArray>>;
}

pub fn capture_allowed() -> bool {
    CGPreflightScreenCaptureAccess()
}

/// Any process's window, at its display's scale, corners transparent, as large as its
/// transform shows it (1 x 2 px at a 1 pt point, macOS 26.2). About 8 ms at 300 x 232
/// pt, 8 to 25 ms at 2107 x 1386 pt, 107 ms for VS Code right after it resized.
pub fn capture(cid: ConnectionId, wid: u32) -> Option<CFRetained<CGImage>> {
    // SAFETY: one valid window id; the result is owned (+1).
    let images = unsafe { SLSHWCaptureWindowList(cid, &wid, 1, CAPTURE_OPTIONS) }?;
    // SAFETY: owned (+1); its items are type-checked below.
    let images = unsafe { CFRetained::from_raw(images) };
    // SAFETY: as above.
    let images = unsafe { images.cast_unchecked::<CFType>() };
    let first = images.get(0)?;
    first.downcast::<CGImage>().ok()
}

pub fn picture_size(image: &CGImage, scale: f64) -> Option<CGSize> {
    let w = CGImage::width(Some(image)) as f64 / scale;
    let h = CGImage::height(Some(image)) as f64 / scale;
    (w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite()).then(|| CGSize::new(w, h))
}

/// In the picture's own component order: fit to compare [`capture`]s, not to read
/// colours from. About 1 ms to read 2107 x 1386 px (macOS 26.2).
pub struct Pixels {
    data: CFRetained<CFData>,
    width: usize,
    height: usize,
    row: usize,
    info: u32,
}

impl Pixels {
    pub fn of(image: &CGImage) -> Option<Self> {
        let image = Some(image);
        if CGImage::bits_per_pixel(image) != 32 || CGImage::bits_per_component(image) != 8 {
            return None;
        }
        let data = CGDataProvider::data(CGImage::data_provider(image).as_deref())?;
        let (width, height) = (CGImage::width(image), CGImage::height(image));
        let row = CGImage::bytes_per_row(image);
        let info = CGImage::bitmap_info(image).0;
        (row >= width * 4 && data.len() >= row * height).then_some(Self {
            data,
            width,
            height,
            row,
            info,
        })
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    /// The picture's `CGBitmapInfo`: where each component is among a pixel's bytes.
    pub fn bitmap_info(&self) -> u32 {
        self.info
    }

    /// From the top left.
    pub fn at(&self, x: usize, y: usize) -> u32 {
        debug_assert!(x < self.width && y < self.height);
        // SAFETY: a copy of the pixels of our own, which nothing changes.
        let bytes = unsafe { self.data.as_bytes_unchecked() };
        let i = y * self.row + x * 4;
        u32::from_ne_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]])
    }
}

fn no_shadow() -> CFRetained<CFDictionary<CFString, CFNumber>> {
    let key = CFString::from_static_str(SHADOW_DENSITY);
    let zero = CFNumber::new_i32(0);
    CFDictionary::from_slices(&[&*key], &[&*zero])
}

struct Region(*const c_void);

impl Region {
    fn new(rect: CGRect) -> Option<Self> {
        let mut region = std::ptr::null();
        // SAFETY: valid pointers; the region is owned (+1) and released in Drop.
        (unsafe { CGSNewRegionWithRect(&rect, &mut region) } == 0 && !region.is_null())
            .then_some(Self(region))
    }

    fn of(rects: &[CGRect]) -> Option<Self> {
        let mut region = std::ptr::null();
        // SAFETY: as above, with `rects.len()` rectangles.
        (unsafe { CGSNewRegionWithRectList(rects.as_ptr(), rects.len() as u32, &mut region) } == 0
            && !region.is_null())
        .then_some(Self(region))
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        // SAFETY: a CF object created (+1) by `CGSNewRegionWithRect`.
        unsafe { CFRetained::<CFType>::from_raw(NonNull::new_unchecked(self.0.cast_mut().cast())) };
    }
}

pub struct Overlays {
    cid: ConnectionId,
}

impl Overlays {
    pub fn new() -> Option<Self> {
        let mut cid = 0;
        // SAFETY: valid out-pointer.
        (unsafe { SLSNewConnection(0, &mut cid) } == 0 && cid != 0).then_some(Self { cid })
    }

    pub fn connection(&self) -> ConnectionId {
        self.cid
    }

    /// A new overlay at `frame` (global top-left points), ordered out and blank.
    /// `scale` is the backing scale of the display it is on.
    pub fn create(&self, frame: CGRect, scale: f64) -> Option<Overlay> {
        let wid = self.new_window(frame, scale)?;
        // SAFETY: a window of our own connection; the context is owned (+1).
        let context = unsafe { SLWindowContextCreate(self.cid, wid, std::ptr::null()) };
        let Some(context) = context else {
            // SAFETY: our own window.
            unsafe { SLSReleaseWindow(self.cid, wid) };
            return None;
        };
        Some(Overlay {
            cid: self.cid,
            wid,
            // SAFETY: owned (+1) by the create call.
            context: ManuallyDrop::new(unsafe { CFRetained::from_raw(context) }),
            frame,
        })
    }

    /// An empty window of our own at `frame`, ordered out, as every overlay starts:
    /// see-through, events passing through it, without a shadow.
    fn new_window(&self, frame: CGRect, scale: f64) -> Option<u32> {
        let region = Region::new(CGRect::new(CGPoint::ZERO, frame.size))?;
        let mut wid = 0;
        // SAFETY: a window of our own connection; valid pointers.
        let created = unsafe {
            SLSNewWindow(
                self.cid,
                BUFFERED,
                frame.origin.x as f32,
                frame.origin.y as f32,
                region.0,
                &mut wid,
            )
        };
        if created != 0 || wid == 0 {
            return None;
        }
        // SAFETY: as above.
        unsafe {
            SLSSetWindowResolution(self.cid, wid, scale);
            SLSSetWindowOpacity(self.cid, wid, false);
            SLSSetWindowTags(self.cid, wid, &TAGS, 64);
            SLSWindowSetShadowProperties(wid, no_shadow().as_opaque());
        }
        Some(wid)
    }

    pub fn transaction(&self) -> Option<Transaction> {
        // SAFETY: owned (+1) by the create call.
        unsafe { SLSTransactionCreate(self.cid).map(|t| Transaction(CFRetained::from_raw(t))) }
    }

    /// A new window joins the current Space, which need not be the one of the window
    /// it borders; `space` comes from [`crate::skylight::window_spaces`].
    pub fn move_to_space(&self, wid: u32, space: u64) -> bool {
        let windows = CFArray::from_retained_objects(&[CFNumber::new_i32(wid as i32)]);
        // SAFETY: our own window; the array outlives the call.
        unsafe { SLSMoveWindowsToManagedSpace(self.cid, windows.as_opaque(), space) == 0 }
    }

    /// So that a reshape, its redraw and its placement appear together. While any
    /// overlay is on screen, the release waits for a display refresh (8 to 9 ms at
    /// 144 Hz in `examples/border.rs`), so hold once for many changes.
    pub fn hold_updates(&self) -> UpdateHold {
        // SAFETY: plain call on our own connection.
        unsafe { SLSDisableUpdate(self.cid) };
        UpdateHold(self.cid)
    }
}

impl Drop for Overlays {
    fn drop(&mut self) {
        // SAFETY: our own connection; its windows go with it.
        unsafe { SLSReleaseConnection(self.cid) };
    }
}

pub struct UpdateHold(ConnectionId);

impl Drop for UpdateHold {
    fn drop(&mut self) {
        // SAFETY: matches the `SLSDisableUpdate` of `hold_updates`.
        unsafe { SLSReenableUpdate(self.0) };
    }
}

pub struct Overlay {
    cid: ConnectionId,
    wid: u32,
    context: ManuallyDrop<CFRetained<CGContext>>,
    frame: CGRect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ring {
    /// The rectangle the stroke is centred on, in the overlay's own points.
    pub rect: CGRect,
    pub radius: CGSize,
    pub width: f64,
    /// Red, green, blue and alpha, each 0..=1 (sRGB).
    pub color: [f64; 4],
    /// Only this part of the overlay is stroked (overlay-local top-left points), as a
    /// viewport cuts the window it rings; None strokes all of it. The window keeps its
    /// shape.
    pub cut: Option<CGRect>,
}

impl Overlay {
    pub fn id(&self) -> u32 {
        self.wid
    }

    /// As last set here (global top-left points).
    pub fn frame(&self) -> CGRect {
        self.frame
    }

    /// Its pixels are undefined, and what it shows stays frozen, until it is drawn
    /// again (as JankyBorders does).
    pub fn reshape(&mut self, frame: CGRect) -> bool {
        let Some(region) = Region::new(CGRect::new(CGPoint::ZERO, frame.size)) else {
            return false;
        };
        // SAFETY: our own window; the region outlives the call. `paint` thaws it.
        let ok = unsafe {
            SLSWindowFreezeWithOptions(self.cid, self.wid, std::ptr::null());
            SLSSetWindowShape(
                self.cid,
                self.wid,
                frame.origin.x as f32,
                frame.origin.y as f32,
                region.0,
            )
        } == 0;
        if ok {
            self.frame = frame;
        }
        ok
    }

    pub fn draw_image(&self, image: &CGImage) {
        let all = CGRect::new(CGPoint::ZERO, self.frame.size);
        let c = Some(&**self.context);
        CGContext::clear_rect(c, all);
        CGContext::draw_image(c, all, Some(image));
        CGContext::flush(c);
        // SAFETY: our own window; NULL flushes all of it. Thawing a window that is not
        // frozen does nothing.
        unsafe {
            SLSFlushWindowContentRegion(self.cid, self.wid, std::ptr::null());
            SLSWindowThaw(self.cid, self.wid);
        }
    }

    /// Only for an overlay ordered out or just frozen by [`Overlay::reshape`] (as
    /// JankyBorders): a frame composited between clear and stroke shows no ring (see
    /// [`Overlay::redraw`]). Whether that freeze hides it is unmeasured; without one it did not.
    pub fn draw(&self, ring: Ring) {
        let c = Some(&**self.context);
        CGContext::save_g_state(c);
        CGContext::clear_rect(c, CGRect::new(CGPoint::ZERO, self.frame.size));
        stroke(c, ring, self.frame.size.height);
        CGContext::flush(c);
        CGContext::restore_g_state(c);
        self.flush(None);
    }

    /// [`Overlay::draw`] with the window frozen until its flush thaws it, so an
    /// overlay on screen (a cut coming or going) shows the old ring or the new, never
    /// the cleared one.
    pub fn draw_frozen(&self, ring: Ring) {
        // SAFETY: our own window; `draw`'s flush thaws it.
        unsafe { SLSWindowFreezeWithOptions(self.cid, self.wid, std::ptr::null()) };
        self.draw(ring);
    }

    /// Fills the whole overlay with a solid sRGB `color` (`[r, g, b, a]`).
    pub fn fill(&self, color: [f64; 4]) {
        let all = CGRect::new(CGPoint::ZERO, self.frame.size);
        let c = Some(&**self.context);
        CGContext::save_g_state(c);
        CGContext::clear_rect(c, all);
        CGContext::set_rgb_fill_color(c, color[0], color[1], color[2], color[3]);
        CGContext::fill_rect(c, all);
        CGContext::flush(c);
        CGContext::restore_g_state(c);
        self.flush(None);
    }

    /// `last` is the ring drawn last; they differ only in colour and corners, and the
    /// overlay may be on screen.
    ///
    /// WindowServer composites pixels mid-draw: clearing the band then stroking left
    /// frames with no ring (3 in 60 focus changes with 800 ms fades, 60 Hz, macOS
    /// 26.2), and `SLSWindowFreezeWithOptions` did not stop it. So each strip is drawn
    /// in its own layer and copied in one go: a frame shows old and new colours, never none.
    pub fn redraw(&self, ring: Ring, last: Ring) {
        let c = Some(&**self.context);
        let strips =
            band(ring, ring.radius.height.max(last.radius.height)).map(|r| on_pixels(c, r));
        for r in strips {
            if r.size.width <= 0.0 || r.size.height <= 0.0 {
                continue;
            }
            // SAFETY: no auxiliary info. A layer of the overlay's context has its
            // resolution, its colour space and, as checked, its orientation.
            let layer = unsafe { CGLayer::with_context(c, r.size, None) };
            let Some(lc) = layer.as_deref().and_then(|l| CGLayer::context(Some(l))) else {
                CGContext::save_g_state(c);
                CGContext::clip_to_rect(c, r);
                CGContext::clear_rect(c, r);
                stroke(c, ring, self.frame.size.height);
                CGContext::restore_g_state(c);
                continue;
            };
            let lc = Some(&*lc);
            // The strip is on whole pixels, so the layer's pixels are the overlay's.
            CGContext::clear_rect(lc, CGRect::new(CGPoint::ZERO, r.size));
            CGContext::translate_ctm(lc, -r.origin.x, -r.origin.y);
            stroke(lc, ring, self.frame.size.height);
            CGContext::save_g_state(c);
            CGContext::set_blend_mode(c, CGBlendMode::Copy);
            CGContext::set_interpolation_quality(c, CGInterpolationQuality::None);
            CGContext::draw_layer_in_rect(c, r, layer.as_deref());
            CGContext::restore_g_state(c);
        }
        CGContext::flush(c);
        let region = Region::of(&strips);
        self.flush(region.as_ref());
    }

    fn flush(&self, dirty: Option<&Region>) {
        let dirty = dirty.map_or(std::ptr::null(), |d| d.0);
        // SAFETY: our own window; NULL flushes all of it. Thawing a window that is not
        // frozen does nothing.
        unsafe {
            SLSFlushWindowContentRegion(self.cid, self.wid, dirty);
            SLSWindowThaw(self.cid, self.wid);
        }
    }
}

/// `height`: the overlay's, to put `ring.cut` (top-left) in the context's bottom-left
/// points.
fn stroke(c: Option<&CGContext>, ring: Ring, height: f64) {
    if let Some(cut) = ring.cut {
        CGContext::clip_to_rect(c, cut_in_context(cut, height));
    }
    let [r, g, b, a] = ring.color;
    CGContext::set_rgb_stroke_color(c, r, g, b, a);
    CGContext::set_line_width(c, ring.width);
    let size = ring.rect.size;
    let rx = ring.radius.width.clamp(0.0, size.width / 2.0);
    let ry = ring.radius.height.clamp(0.0, size.height / 2.0);
    // SAFETY: a valid rectangle and radii within half its sides.
    let path = unsafe { CGPath::with_rounded_rect(ring.rect, rx, ry, std::ptr::null()) };
    CGContext::add_path(c, Some(&path));
    CGContext::stroke_path(c);
}

fn cut_in_context(cut: CGRect, height: f64) -> CGRect {
    CGRect::new(
        CGPoint::new(cut.origin.x, height - (cut.origin.y + cut.size.height)),
        cut.size,
    )
}

fn on_pixels(c: Option<&CGContext>, r: CGRect) -> CGRect {
    let d = CGContext::convert_rect_to_device_space(c, r);
    let (x0, y0) = (d.origin.x.floor(), d.origin.y.floor());
    let (x1, y1) = (
        (d.origin.x + d.size.width).ceil(),
        (d.origin.y + d.size.height).ceil(),
    );
    CGContext::convert_rect_to_user_space(
        c,
        CGRect::new(CGPoint::new(x0, y0), CGSize::new(x1 - x0, y1 - y0)),
    )
}

/// Four rectangles that cover every pixel `ring` touches, and those of a ring like it
/// with corners `radius` tall: strips along its edges, the top and bottom ones as deep
/// as the corners.
fn band(ring: Ring, radius: f64) -> [CGRect; 4] {
    // A pixel of slack for antialiasing.
    let half = ring.width / 2.0 + 1.0;
    let deep = radius + half;
    let r = ring.rect;
    let (x0, y0) = (r.origin.x - half, r.origin.y - half);
    let (w, h) = (r.size.width + 2.0 * half, r.size.height + 2.0 * half);
    let side_h = (h - 2.0 * (deep + half)).max(0.0);
    [
        CGRect::new(CGPoint::new(x0, y0), CGSize::new(w, deep + half)),
        CGRect::new(
            CGPoint::new(x0, y0 + h - deep - half),
            CGSize::new(w, deep + half),
        ),
        CGRect::new(
            CGPoint::new(x0, y0 + deep + half),
            CGSize::new(2.0 * half, side_h),
        ),
        CGRect::new(
            CGPoint::new(x0 + w - 2.0 * half, y0 + deep + half),
            CGSize::new(2.0 * half, side_h),
        ),
    ]
}

impl Drop for Overlay {
    /// Releases the drawing context, then the window, as JankyBorders and yabai do.
    /// The other way round, of two released one after the other on the same
    /// connection, the second now and then stayed in WindowServer, on screen if it
    /// was, until the process exited: 19 of 100 pairs in `examples/overlay_release.rs`
    /// (macOS 26.2), none this way.
    fn drop(&mut self) {
        // SAFETY: dropped only here, and not used after.
        unsafe { ManuallyDrop::drop(&mut self.context) };
        // SAFETY: our own window (an error if the connection is already gone).
        unsafe { SLSReleaseWindow(self.cid, self.wid) };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Above = 1,
    Below = -1,
    Out = 0,
}

pub struct Transaction(CFRetained<CFType>);

impl Transaction {
    /// `relative` 0 means all windows of `wid`'s level.
    pub fn order(&self, wid: u32, order: Order, relative: u32) {
        // SAFETY: a live transaction.
        unsafe { SLSTransactionOrderWindow(&self.0, wid, order as i32, relative) };
    }

    pub fn set_level(&self, wid: u32, level: i32) {
        // SAFETY: a live transaction.
        unsafe { SLSTransactionSetWindowLevel(&self.0, wid, level) };
    }

    /// Orders `wid` among the windows of its level by `sublevel`: above those of a
    /// lower one and below those of a higher one, whatever raises them. It goes to
    /// the front of its new sublevel.
    pub fn set_sublevel(&self, wid: u32, sublevel: i32) {
        // SAFETY: a live transaction.
        unsafe { SLSTransactionSetWindowSubLevel(&self.0, wid, sublevel) };
    }

    /// 0 to 1 (1 when made).
    pub fn set_alpha(&self, wid: u32, alpha: f32) {
        // SAFETY: a live transaction.
        unsafe { SLSTransactionSetWindowAlpha(&self.0, wid, alpha) };
    }

    pub fn move_to(&self, wid: u32, origin: CGPoint) {
        // SAFETY: a live transaction.
        unsafe { SLSTransactionMoveWindowWithGroup(&self.0, wid, origin) };
    }

    pub fn reset_transform(&self, wid: u32, frame: CGRect) {
        let t = CGAffineTransform {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx: -frame.origin.x,
            ty: -frame.origin.y,
        };
        // SAFETY: a live transaction.
        unsafe { SLSTransactionSetWindowTransform(&self.0, wid, 0, 0, t) };
    }

    pub fn commit(self) {
        // SAFETY: a live transaction; asynchronous commit.
        unsafe { SLSTransactionCommit(&self.0, 0) };
    }
}

pub fn outset(r: CGRect, by: f64) -> CGRect {
    CGRect::new(
        CGPoint::new(r.origin.x - by, r.origin.y - by),
        CGSize::new(r.size.width + 2.0 * by, r.size.height + 2.0 * by),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skylight::{main_connection, query_windows};
    use std::{
        thread,
        time::{Duration, Instant},
    };

    /// With the window released before its context, 3 to 9 of these 40 stayed in
    /// WindowServer (10 runs, macOS 26.2).
    #[test]
    fn released_overlays_leave_window_server() {
        let overlays = Overlays::new().expect("a connection");
        let frame = CGRect::new(CGPoint::new(-2000.0, -2000.0), CGSize::new(100.0, 80.0));
        let ring = Ring {
            rect: CGRect::new(CGPoint::new(1.0, 1.0), CGSize::new(98.0, 78.0)),
            radius: CGSize::new(9.0, 9.0),
            width: 1.0,
            color: [1.0, 1.0, 1.0, 1.0],
            cut: None,
        };
        let mut released = Vec::new();
        for _ in 0..20 {
            let pair = [(); 2].map(|_| overlays.create(frame, 1.0).expect("an overlay"));
            for o in &pair {
                o.draw(ring);
            }
            released.extend(pair.iter().map(Overlay::id));
            drop(pair);
        }
        // A release reaches the other connections as a message, a little later.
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
    fn a_cut_is_clipped_in_bottom_left_points() {
        let r = |x, y, w, h| CGRect::new(CGPoint::new(x, y), CGSize::new(w, h));
        assert_eq!(
            cut_in_context(r(5.0, 10.0, 50.0, 30.0), 80.0),
            r(5.0, 40.0, 50.0, 30.0)
        );
    }

    #[test]
    fn a_cut_ring_draws_frozen_and_redraws() {
        let overlays = Overlays::new().expect("a connection");
        let frame = CGRect::new(CGPoint::new(-2000.0, -2000.0), CGSize::new(100.0, 80.0));
        let o = overlays.create(frame, 1.0).expect("an overlay");
        let ring = Ring {
            rect: CGRect::new(CGPoint::new(1.0, 1.0), CGSize::new(98.0, 78.0)),
            radius: CGSize::new(9.0, 9.0),
            width: 1.0,
            color: [1.0, 1.0, 1.0, 1.0],
            cut: Some(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(40.0, 80.0))),
        };
        o.draw_frozen(ring);
        o.redraw(
            Ring {
                color: [1.0, 0.0, 0.0, 1.0],
                ..ring
            },
            ring,
        );
        o.draw_frozen(Ring { cut: None, ..ring });
    }
}
