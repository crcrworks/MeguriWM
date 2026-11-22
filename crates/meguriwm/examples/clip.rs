//! Can the Dock bridge show another app's window at its own size, cut to a rectangle
//! of the screen (`Fit::Shift`, `Clip`), and give it back whole?
//!
//! The ten checks of the non-stretch resize design (docs/design/non-stretch-resize.md
//! §4.1), numbered as there:
//!
//!  1. Shift (top-left and bottom-right anchors) with a clip: the transform Dock sets.
//!  2. FILL: an axis smaller than the rectangle is stretched to it, never shrunk.
//!  3. The clip stays on the screen while the translation moves the content (pixels).
//!  4. `SLSHWCaptureWindowList` of a translated, clipped window is the whole window.
//!  5. RESET releases the clip and gives the shadow back (pixels).
//!  6. Clipping and releasing (NULL) 20 times leaves the same Dock.
//!  7. A clip of a connection that closes is released by the bridge; with
//!     `--sigterm-dock`, one of a Dock that is terminated is released by WindowServer.
//!  8. BELOW orders this process's window right below the fixture's.
//!  9. Rounded corners of the clip region at the display's backing scale.
//! 10. A click outside the clip goes to the window behind it.
//!
//! Transforms are read with `SLSGetWindowTransform`, orders with `CGWindowListCreate`,
//! pixels of the screen with `CGDisplayCreateImageForRect` (looked up at run time: the
//! macOS 15 SDK made it unavailable) or else `screencapture -x -R`. The fixture sits on
//! a backdrop of this process (magenta), so that what is not the window is known.
//!
//! Only the fixture apps' windows and this process's windows are touched; the fixture
//! ends where it started, at its own transform and unclipped. Item 10 clicks a second
//! fixture's window (unless `--no-click`), which takes focus from the app you are
//! using. `--sigterm-dock` sends SIGTERM to the current Dock (its pid alone); launchd
//! starts a new one without the bridge, so inject it again afterwards (`meguriwm dock
//! inject`). Run it on a test display (`tools/fixture/with_virtual_display.py`), once
//! at scale 1 and once at scale 2 for item 9. Needs the Dock bridge of this build and
//! the screen recording permission for the pixels.
//!
//! usage: cargo run --example clip -- <MeguriFixture binary> [--sigterm-dock]
//!        [--no-click] [--only 1,2,...]

#[path = "common/fixture.rs"]
mod fixture;

use fixture::{Fixture, rect};
use meguri_dock::{Anchor, Axes, Clip, DockClient, Fit, MoveStatus, Show, WindowUpdate};
use meguri_sys::{
    display, input,
    overlay::{self, Overlay, Overlays, outset},
    skylight::{self, ConnectionId},
};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSWorkspace};
use objc2_core_foundation::{CGAffineTransform, CGPoint, CGRect, CGSize};
use std::{
    collections::BTreeSet,
    ffi::c_void,
    process::Command,
    sync::OnceLock,
    thread,
    time::{Duration, Instant},
};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCreate(option: u32, relative_to: u32) -> *const c_void;
    fn CGGetDisplaysWithPoint(at: CGPoint, max: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGImageGetWidth(image: *const c_void) -> usize;
    fn CGImageGetHeight(image: *const c_void) -> usize;
    fn CGImageRelease(image: *const c_void);
    fn CGColorSpaceCreateDeviceRGB() -> *const c_void;
    fn CGColorSpaceRelease(space: *const c_void);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: *const c_void,
        info: u32,
    ) -> *const c_void;
    fn CGContextDrawImage(context: *const c_void, rect: CGRect, image: *const c_void);
    fn CGContextRelease(context: *const c_void);
    fn CGEventCreateMouseEvent(
        source: *const c_void,
        kind: u32,
        at: CGPoint,
        button: u32,
    ) -> *const c_void;
    fn CGEventPost(tap: u32, event: *const c_void);
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageSourceCreateWithData(data: *const c_void, options: *const c_void) -> *const c_void;
    fn CGImageSourceCreateImageAtIndex(
        source: *const c_void,
        index: usize,
        options: *const c_void,
    ) -> *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: *const c_void;
    fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, return_after: bool) -> i32;
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, i: isize) -> *const c_void;
    fn CFDataCreate(allocator: *const c_void, bytes: *const u8, length: isize) -> *const c_void;
    fn CFRelease(cf: *const c_void);
}

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const std::ffi::c_char) -> *mut c_void;
}
/// `RTLD_DEFAULT`.
const DEFAULT: *mut c_void = -2isize as *mut c_void;

const ON_SCREEN_ONLY: u32 = 1;
const LEFT_DOWN: u32 = 1;
const LEFT_UP: u32 = 2;
const HID_TAP: u32 = 0;
/// `kCGImageAlphaPremultipliedLast`: R, G, B, A in memory.
const RGBA: u32 = 1;
/// How far the backdrop reaches past the fixture's window: room for the shadow bands
/// (to 90 pt) and the shifts below (to 60 pt).
const MARGIN: f64 = 110.0;
/// For a committed change to reach the screen before it is pictured (60 Hz: 5 frames).
const SETTLE: Duration = Duration::from_millis(80);
const BACKDROP: [f64; 4] = [1.0, 0.0, 1.0, 1.0];
const PLATE: [f64; 4] = [0.0, 1.0, 1.0, 1.0];
const RADIUS: f64 = 24.0;
/// Of the radius, how far in along each axis a rounded corner's first pixel on the
/// diagonal is (1 - 1/√2 ≈ 0.293; Test 5 of the probe read 7 pt at 24 pt).
const CORNER_INSET: f64 = 0.29;

type DisplayRect = unsafe extern "C" fn(u32, CGRect) -> *const c_void;

struct Checks(u32);

impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        println!("{} {what}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            self.0 += 1;
        }
    }
}

/// Pixels as R, G, B, A (premultiplied, device RGB), from the top left.
struct Bitmap {
    width: usize,
    height: usize,
    data: Vec<u8>,
}

impl Bitmap {
    /// Draws `image` (a CGImage) into a bitmap of known layout.
    fn of(image: *const c_void) -> Option<Self> {
        // SAFETY: a live CGImage; the context draws into `data`, which outlives it.
        unsafe {
            let (width, height) = (CGImageGetWidth(image), CGImageGetHeight(image));
            if width == 0 || height == 0 {
                return None;
            }
            let mut data = vec![0u8; width * height * 4];
            let space = CGColorSpaceCreateDeviceRGB();
            let context = CGBitmapContextCreate(
                data.as_mut_ptr().cast(),
                width,
                height,
                8,
                width * 4,
                space,
                RGBA,
            );
            CGColorSpaceRelease(space);
            if context.is_null() {
                return None;
            }
            CGContextDrawImage(context, rect(0.0, 0.0, width as f64, height as f64), image);
            CGContextRelease(context);
            Some(Self {
                width,
                height,
                data,
            })
        }
    }

    fn at(&self, x: usize, y: usize) -> [u8; 4] {
        let i = (y * self.width + x) * 4;
        self.data[i..i + 4].try_into().unwrap()
    }

    fn transparent(&self) -> f64 {
        let clear = self
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] == 0)
            .count();
        clear as f64 / (self.width * self.height) as f64
    }
}

/// Of the screen: `rect` in global top-left points, `scale` pixels to a point.
struct Shot {
    rect: CGRect,
    scale: f64,
    pixels: Bitmap,
}

impl Shot {
    fn px(&self, x: f64, y: f64) -> (isize, isize) {
        (
            ((x - self.rect.origin.x) * self.scale).floor() as isize,
            ((y - self.rect.origin.y) * self.scale).floor() as isize,
        )
    }

    fn get(&self, x: isize, y: isize) -> Option<[u8; 4]> {
        (x >= 0 && y >= 0 && (x as usize) < self.pixels.width && (y as usize) < self.pixels.height)
            .then(|| self.pixels.at(x as usize, y as usize))
    }

    /// The global point at the centre of pixel `x, y`.
    fn point(&self, x: usize, y: usize) -> CGPoint {
        CGPoint::new(
            self.rect.origin.x + (x as f64 + 0.5) / self.scale,
            self.rect.origin.y + (y as f64 + 0.5) / self.scale,
        )
    }

    /// The bounding box of what is not the backdrop, in global points.
    fn window_box(&self) -> Option<CGRect> {
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        for y in 0..self.pixels.height {
            for x in 0..self.pixels.width {
                if !backdrop(self.pixels.at(x, y)) {
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
                }
            }
        }
        (x0 != usize::MAX).then(|| {
            rect(
                self.rect.origin.x + x0 as f64 / self.scale,
                self.rect.origin.y + y0 as f64 / self.scale,
                (x1 - x0 + 1) as f64 / self.scale,
                (y1 - y0 + 1) as f64 / self.scale,
            )
        })
    }

    /// Mean brightness (0..=255) of the pixels in `r` (global points).
    fn brightness(&self, r: CGRect) -> Option<f64> {
        let (x0, y0) = self.px(r.origin.x, r.origin.y);
        let (x1, y1) = self.px(r.origin.x + r.size.width, r.origin.y + r.size.height);
        let (mut sum, mut n) = (0.0, 0usize);
        for y in y0..y1 {
            for x in x0..x1 {
                if let Some(p) = self.get(x, y) {
                    sum += (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0;
                    n += 1;
                }
            }
        }
        (n > 0).then(|| sum / n as f64)
    }

    /// How much darker (0..=1) the band 2 to 24 pt off each edge of `b` is than the band
    /// 70 to 90 pt off it, as Test 5 of the probe measured the shadow: bottom, top,
    /// left, right. 0 is no shadow.
    fn shadow(&self, b: CGRect) -> [f64; 4] {
        let (x, y, w, h) = (b.origin.x, b.origin.y, b.size.width, b.size.height);
        let (along_x, along_w) = (x + 30.0, (w - 60.0).max(1.0));
        let (along_y, along_h) = (y + 30.0, (h - 60.0).max(1.0));
        let bands = [
            (
                rect(along_x, y + h + 2.0, along_w, 22.0),
                rect(along_x, y + h + 70.0, along_w, 20.0),
            ),
            (
                rect(along_x, y - 24.0, along_w, 22.0),
                rect(along_x, y - 90.0, along_w, 20.0),
            ),
            (
                rect(x - 24.0, along_y, 22.0, along_h),
                rect(x - 90.0, along_y, 20.0, along_h),
            ),
            (
                rect(x + w + 2.0, along_y, 22.0, along_h),
                rect(x + w + 70.0, along_y, 20.0, along_h),
            ),
        ];
        bands.map(
            |(near, far)| match (self.brightness(near), self.brightness(far)) {
                (Some(n), Some(f)) if f > 0.0 => (1.0 - n / f).max(0.0),
                _ => f64::NAN,
            },
        )
    }

    /// Of the pixels in `inside` (global points), the share that match `picture` (the
    /// window pictured at its own size) drawn with its top left at `origin`, 1:1.
    fn matches(&self, inside: CGRect, picture: &Bitmap, origin: CGPoint) -> f64 {
        let (x0, y0) = self.px(inside.origin.x + 1.0, inside.origin.y + 1.0);
        let (x1, y1) = self.px(
            inside.origin.x + inside.size.width - 1.0,
            inside.origin.y + inside.size.height - 1.0,
        );
        let (mut same, mut n) = (0usize, 0usize);
        for y in y0.max(0)..y1 {
            for x in x0.max(0)..x1 {
                let Some(s) = self.get(x, y) else { continue };
                let p = self.point(x as usize, y as usize);
                let wx = ((p.x - origin.x) * self.scale).floor();
                let wy = ((p.y - origin.y) * self.scale).floor();
                if wx < 0.0 || wy < 0.0 {
                    continue;
                }
                let (wx, wy) = (wx as usize, wy as usize);
                if wx >= picture.width || wy >= picture.height {
                    continue;
                }
                let w = picture.at(wx, wy);
                if w[3] < 250 {
                    continue;
                }
                n += 1;
                if (0..3).all(|i| s[i].abs_diff(w[i]) <= 24) {
                    same += 1;
                }
            }
        }
        if n == 0 { 0.0 } else { same as f64 / n as f64 }
    }

    /// How many pixels in `inside` differ between this and `other` (of the same rect).
    fn differ(&self, other: &Shot, inside: CGRect) -> usize {
        let (x0, y0) = self.px(inside.origin.x + 1.0, inside.origin.y + 1.0);
        let (x1, y1) = self.px(
            inside.origin.x + inside.size.width - 1.0,
            inside.origin.y + inside.size.height - 1.0,
        );
        let mut n = 0;
        for y in y0.max(0)..y1 {
            for x in x0.max(0)..x1 {
                if let (Some(a), Some(b)) = (self.get(x, y), other.get(x, y))
                    && (0..3).any(|i| a[i].abs_diff(b[i]) > 24)
                {
                    n += 1;
                }
            }
        }
        n
    }
}

/// The backdrop's magenta, also darkened by a shadow.
fn backdrop(p: [u8; 4]) -> bool {
    let (r, g, b) = (p[0] as u32, p[1] as u32, p[2] as u32);
    r >= 40 && b >= 40 && g * 3 < r.min(b) && r.abs_diff(b) * 4 <= r.max(b)
}

fn display_at(p: CGPoint) -> Option<u32> {
    let (mut id, mut n) = (0u32, 0u32);
    // SAFETY: room for one display id.
    (unsafe { CGGetDisplaysWithPoint(p, 1, &mut id, &mut n) } == 0 && n == 1).then_some(id)
}

fn center(r: CGRect) -> CGPoint {
    CGPoint::new(
        r.origin.x + r.size.width / 2.0,
        r.origin.y + r.size.height / 2.0,
    )
}

/// Pixels a point on display `id`.
fn display_scale(id: u32) -> f64 {
    // SAFETY: plain call.
    let bounds = unsafe { CGDisplayBounds(id) };
    let hw = display::hardware(id);
    if bounds.size.width > 0.0 && hw.pixel_width > 0 {
        hw.pixel_width as f64 / bounds.size.width
    } else {
        1.0
    }
}

fn legacy_capture() -> Option<DisplayRect> {
    static F: OnceLock<Option<DisplayRect>> = OnceLock::new();
    *F.get_or_init(|| {
        // SAFETY: a symbol lookup; CoreGraphics' function of this signature when found.
        let f = unsafe { dlsym(DEFAULT, c"CGDisplayCreateImageForRect".as_ptr()) };
        (!f.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, DisplayRect>(f) })
    })
}

/// What is on the screen in `r` (global points, on one display).
fn shot(r: CGRect) -> Option<Shot> {
    static VIA: OnceLock<&str> = OnceLock::new();
    let id = display_at(center(r))?;
    let mut via = "CGDisplayCreateImageForRect";
    let mut image = std::ptr::null();
    if let Some(f) = legacy_capture() {
        // SAFETY: plain call; the image is owned (+1).
        let d = unsafe { CGDisplayBounds(id) };
        image = unsafe {
            f(
                id,
                rect(
                    r.origin.x - d.origin.x,
                    r.origin.y - d.origin.y,
                    r.size.width,
                    r.size.height,
                ),
            )
        };
    }
    if image.is_null() {
        via = "screencapture";
        image = screencapture(r)?;
    }
    VIA.get_or_init(|| {
        println!("screen pictures via {via}");
        via
    });
    let pixels = Bitmap::of(image);
    // SAFETY: owned (+1) above.
    unsafe { CGImageRelease(image) };
    let pixels = pixels?;
    Some(Shot {
        rect: r,
        scale: pixels.width as f64 / r.size.width,
        pixels,
    })
}

/// A CGImage (+1) of `r` from `screencapture`, without its sound or the cursor.
fn screencapture(r: CGRect) -> Option<*const c_void> {
    let path = std::env::temp_dir().join(format!("meguri-clip-{}.png", std::process::id()));
    let ok = Command::new("/usr/sbin/screencapture")
        .args([
            "-x",
            "-t",
            "png",
            "-R",
            &format!(
                "{},{},{},{}",
                r.origin.x, r.origin.y, r.size.width, r.size.height
            ),
        ])
        .arg(&path)
        .status()
        .is_ok_and(|s| s.success());
    let bytes = ok.then(|| std::fs::read(&path).ok()).flatten();
    let _ = std::fs::remove_file(&path);
    let bytes = bytes?;
    // SAFETY: the data copies `bytes`; every object is released once, the image is
    // returned owned (+1).
    unsafe {
        let data = CFDataCreate(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize);
        if data.is_null() {
            return None;
        }
        let source = CGImageSourceCreateWithData(data, std::ptr::null());
        CFRelease(data);
        if source.is_null() {
            return None;
        }
        let image = CGImageSourceCreateImageAtIndex(source, 0, std::ptr::null());
        CFRelease(source);
        (!image.is_null()).then_some(image)
    }
}

/// `SLSHWCaptureWindowList`, as `cover::Paint` pictures a window.
fn picture(cid: ConnectionId, wid: u32) -> Option<Bitmap> {
    let image = overlay::capture(cid, wid)?;
    Bitmap::of(&*image as *const _ as *const c_void)
}

/// Ids of the windows on screen, front to back.
fn on_screen() -> Vec<u32> {
    // SAFETY: the array is owned (+1) and released; its values are window ids.
    unsafe {
        let array = CGWindowListCreate(ON_SCREEN_ONLY, 0);
        if array.is_null() {
            return Vec::new();
        }
        let ids = (0..CFArrayGetCount(array))
            .map(|i| CFArrayGetValueAtIndex(array, i) as usize as u32)
            .collect();
        CFRelease(array);
        ids
    }
}

fn in_front(front: u32, back: u32) -> Option<bool> {
    let order = on_screen();
    let f = order.iter().position(|&w| w == front)?;
    let b = order.iter().position(|&w| w == back)?;
    Some(f < b)
}

fn right_below(window: u32, below: u32) -> bool {
    let order = on_screen();
    matches!(order.iter().position(|&w| w == window), Some(i) if order.get(i + 1) == Some(&below))
}

fn click(at: CGPoint) {
    // SAFETY: the events are owned (+1) and released after posting.
    unsafe {
        for kind in [LEFT_DOWN, LEFT_UP] {
            let e = CGEventCreateMouseEvent(std::ptr::null(), kind, at, 0);
            assert!(!e.is_null(), "create a mouse event");
            CGEventPost(HID_TAP, e);
            CFRelease(e);
            thread::sleep(Duration::from_millis(30));
        }
    }
}

fn server_frame(cid: ConnectionId, wid: u32) -> Option<CGRect> {
    skylight::query_windows(cid, &[wid], 0).and_then(|q| q.records.first().map(|r| r.bounds))
}

fn sized(cid: ConnectionId, wid: u32) -> CGRect {
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(b) = server_frame(cid, wid)
            && b.size.width > 0.0
            && b.size.height > 0.0
        {
            return b;
        }
        assert!(Instant::now() < until, "the fixture window has no size");
        thread::sleep(Duration::from_millis(20));
    }
}

fn level(cid: ConnectionId, wid: u32) -> i32 {
    skylight::query_windows(cid, &[wid], 0)
        .and_then(|q| q.records.first().map(|r| r.level))
        .expect("read the window")
}

fn transform(cid: ConnectionId, wid: u32) -> Option<[f64; 6]> {
    skylight::window_transform(cid, wid)
        .map(|t: CGAffineTransform| [t.a, t.b, t.c, t.d, t.tx, t.ty])
}

fn matches(t: Option<[f64; 6]>, want: [f64; 6]) -> bool {
    t.is_some_and(|got| {
        got.iter()
            .zip(want)
            .enumerate()
            .all(|(i, (g, w))| (g - w).abs() <= if i < 4 { 1e-3 } else { 0.5 })
    })
}

fn fmt(t: Option<[f64; 6]>) -> String {
    t.map_or("unread".into(), |t| {
        format!(
            "[{:.4} {:.4} {:.4} {:.4} | {:.2} {:.2}]",
            t[0], t[1], t[2], t[3], t[4], t[5]
        )
    })
}

/// The transform of a window shown at its own bounds `b`.
fn own(b: CGRect) -> [f64; 6] {
    [1.0, 0.0, 0.0, 1.0, -b.origin.x, -b.origin.y]
}

/// What the bridge sets for [`Fit::Shift`] (non-stretch-resize.md §2.3,
/// `translated_transform`), with the window `b` large.
fn shifted(b: CGSize, v: CGRect, anchor: Anchor, fill: bool) -> [f64; 6] {
    let (vx, vy, vw, vh) = (v.origin.x, v.origin.y, v.size.width, v.size.height);
    let (mut sx, mut sy) = (1.0, 1.0);
    let x0 = if fill && b.width < vw {
        sx = b.width / vw;
        vx
    } else if anchor.right {
        vx + vw - b.width
    } else {
        vx
    };
    let y0 = if fill && b.height < vh {
        sy = b.height / vh;
        vy
    } else if anchor.bottom {
        vy + vh - b.height
    } else {
        vy
    };
    [sx, 0.0, 0.0, sy, -x0 * sx, -y0 * sy]
}

fn near(a: CGRect, b: CGRect, tolerance: f64) -> bool {
    (a.origin.x - b.origin.x).abs() <= tolerance
        && (a.origin.y - b.origin.y).abs() <= tolerance
        && (a.size.width - b.size.width).abs() <= tolerance
        && (a.size.height - b.size.height).abs() <= tolerance
}

fn fmt_rect(r: Option<CGRect>) -> String {
    r.map_or("none".into(), |r| {
        format!(
            "{},{} {}x{}",
            r.origin.x, r.origin.y, r.size.width, r.size.height
        )
    })
}

fn inset(r: CGRect, dx: f64, dy: f64) -> CGRect {
    rect(
        r.origin.x + dx,
        r.origin.y + dy,
        r.size.width - 2.0 * dx,
        r.size.height - 2.0 * dy,
    )
}

fn at(v: CGRect) -> Show {
    Show::At {
        x: v.origin.x,
        y: v.origin.y,
        width: v.size.width,
        height: v.size.height,
    }
}

fn clip_to(r: CGRect, radius: f64, scale: f64) -> Clip {
    Clip::To {
        x: r.origin.x,
        y: r.origin.y,
        width: r.size.width,
        height: r.size.height,
        radius,
        scale,
    }
}

const TOP_LEFT: Anchor = Anchor {
    right: false,
    bottom: false,
};
const BOTTOM_RIGHT: Anchor = Anchor {
    right: true,
    bottom: true,
};

/// `window` shown at `v` at its own size, cut to `clip`; `fill` stretches both axes.
fn shift(window: u32, v: CGRect, anchor: Anchor, fill: bool, clip: Clip) -> WindowUpdate {
    WindowUpdate {
        fit: Fit::Shift {
            anchor,
            fill: Axes { x: fill, y: fill },
        },
        clip,
        ..WindowUpdate::shown(window, at(v))
    }
}

fn clip_only(window: u32, clip: Clip) -> WindowUpdate {
    WindowUpdate {
        clip,
        ..WindowUpdate::shown(window, Show::Keep)
    }
}

fn reset(window: u32) -> WindowUpdate {
    WindowUpdate::shown(window, Show::Reset)
}

/// A window of this process filled with `color`, ordered out.
fn solid(overlays: &Overlays, frame: CGRect, scale: f64, color: [f64; 4]) -> Overlay {
    let ov = overlays.create(frame, scale).expect("overlay");
    ov.fill(color);
    ov
}

struct Args {
    binary: String,
    sigterm: bool,
    click: bool,
    only: Option<BTreeSet<u32>>,
}

fn args() -> Args {
    const USAGE: &str = "usage: clip <MeguriFixture binary> [--sigterm-dock] [--no-click] \
                         [--only 1,2,...]";
    let mut it = std::env::args().skip(1);
    let mut a = Args {
        binary: String::new(),
        sigterm: false,
        click: true,
        only: None,
    };
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--sigterm-dock" => a.sigterm = true,
            "--no-click" => a.click = false,
            "--only" => {
                let list = it.next().expect(USAGE);
                let items = list
                    .split(',')
                    .map(|n| {
                        n.trim()
                            .parse::<u32>()
                            .ok()
                            .filter(|n| (1..=10).contains(n))
                    })
                    .collect::<Option<BTreeSet<_>>>()
                    .expect("--only takes item numbers 1 to 10");
                a.only = Some(items);
            }
            _ if a.binary.is_empty() && !arg.starts_with("--") => a.binary = arg,
            _ => panic!("{USAGE}"),
        }
    }
    assert!(!a.binary.is_empty(), "{USAGE}");
    a
}

struct Run {
    cid: ConnectionId,
    dock: DockClient,
    statuses: Vec<MoveStatus>,
    c: Checks,
    wid: u32,
    b0: CGRect,
    scale: f64,
}

impl Run {
    fn send(&mut self, updates: &[WindowUpdate]) -> Result<Vec<MoveStatus>, String> {
        self.dock
            .update(updates, false, &mut self.statuses)
            .map_err(|e| e.to_string())?;
        Ok(self.statuses.clone())
    }

    fn one(&mut self, u: WindowUpdate) -> Result<MoveStatus, String> {
        self.send(&[u]).map(|s| s[0])
    }

    /// Sends `u` and checks it was applied.
    fn apply(&mut self, u: WindowUpdate, what: &str) -> bool {
        let status = self.one(u);
        let ok = status == Ok(MoveStatus::Moved);
        self.c.check(ok, &format!("{what} ({status:?})"));
        ok
    }

    fn back(&mut self, what: &str) {
        let wid = self.wid;
        let status = self.one(reset(wid));
        let b0 = self.b0;
        let t = transform(self.cid, wid);
        self.c.check(
            status == Ok(MoveStatus::Moved) && matches(t, own(b0)),
            &format!(
                "{what}: reset to its own transform ({status:?}, {})",
                fmt(t)
            ),
        );
    }

    /// The window and the backdrop around it, as far as the shadow bands reach.
    fn look(&self) -> Option<Shot> {
        thread::sleep(SETTLE);
        shot(outset(self.b0, MARGIN - 10.0))
    }

    /// Checks the visible window is `want` (±1 px).
    fn seen(&mut self, s: Option<&Shot>, want: CGRect, what: &str) -> bool {
        let got = s.and_then(Shot::window_box);
        let ok = got.is_some_and(|g| near(g, want, 1.0 / self.scale + 0.01));
        self.c.check(
            ok,
            &format!(
                "{what}: the window is seen at {} (wanted {})",
                fmt_rect(got),
                fmt_rect(Some(want))
            ),
        );
        ok
    }

    /// Unclipped windows include WindowServer's 1 pt outer rim (`outset(want, 1)`).
    fn is_unclipped(&self, g: CGRect, want: CGRect) -> bool {
        let tol = 1.0 / self.scale + 0.01;
        near(g, want, tol) || near(g, outset(want, 1.0), tol)
    }

    fn seen_unclipped(&mut self, s: Option<&Shot>, want: CGRect, what: &str) -> bool {
        let got = s.and_then(Shot::window_box);
        let ok = got.is_some_and(|g| self.is_unclipped(g, want));
        self.c.check(
            ok,
            &format!(
                "{what}: the window is seen at {} (wanted {} or +1pt rim)",
                fmt_rect(got),
                fmt_rect(Some(want))
            ),
        );
        ok
    }

    fn picture_or_fail(&mut self, what: &str) -> Option<Bitmap> {
        let p = picture(self.cid, self.wid);
        if p.is_none() {
            self.c.check(
                false,
                &format!("{what}: SLSHWCaptureWindowList pictured the window"),
            );
        }
        p
    }

    fn shot_or_fail(&mut self, what: &str) -> Option<Shot> {
        let s = self.look();
        if s.is_none() {
            self.c.check(
                false,
                &format!("{what}: pictured the screen (screen recording permission?)"),
            );
        }
        s
    }

    fn shift_transform(&mut self) {
        let (wid, b0, scale) = (self.wid, self.b0, self.scale);
        let v = inset(b0, 40.0, 30.0);
        for (anchor, name) in [(TOP_LEFT, "top-left"), (BOTTOM_RIGHT, "bottom-right")] {
            let what = format!("1 shift {name}");
            if !self.apply(
                shift(wid, v, anchor, false, clip_to(v, 0.0, scale)),
                &format!("{what}: applied"),
            ) {
                continue;
            }
            let want = shifted(b0.size, v, anchor, false);
            let t = transform(self.cid, wid);
            let (x0, y0) = (-want[4], -want[5]);
            self.c.check(
                matches(t, want),
                &format!(
                    "{what}: [1 0 0 1 | -x0 -y0] with x0,y0 = {x0},{y0}: {}",
                    fmt(t)
                ),
            );
            let b = server_frame(self.cid, wid);
            self.c.check(
                b.is_some_and(|b| near(b, b0, 0.5)),
                &format!("{what}: the bounds stay ({})", fmt_rect(b)),
            );
            self.back(&what);
        }
    }

    fn fill(&mut self) {
        let (wid, b0, scale) = (self.wid, self.b0, self.scale);
        let (w, h) = (b0.size.width, b0.size.height);
        let cases = [
            (
                "wider rectangle, top-left, fill: x stretched, y 1:1",
                rect(b0.origin.x - 20.0, b0.origin.y, w + 60.0, h - 40.0),
                TOP_LEFT,
                true,
            ),
            (
                "larger rectangle, bottom-right, fill: both stretched, anchors unused",
                rect(b0.origin.x - 30.0, b0.origin.y - 20.0, w + 60.0, h + 40.0),
                BOTTOM_RIGHT,
                true,
            ),
            (
                "larger rectangle, bottom-right, no fill: 1:1 against the anchors",
                rect(b0.origin.x - 30.0, b0.origin.y - 20.0, w + 60.0, h + 40.0),
                BOTTOM_RIGHT,
                false,
            ),
            (
                "smaller rectangle, bottom-right, fill: 1:1 (never shrunk)",
                inset(b0, 30.0, 20.0),
                BOTTOM_RIGHT,
                true,
            ),
        ];
        for (name, v, anchor, fill) in cases {
            let what = format!("2 {name}");
            if !self.apply(
                shift(wid, v, anchor, fill, clip_to(v, 0.0, scale)),
                &format!("{what}: applied"),
            ) {
                continue;
            }
            let want = shifted(b0.size, v, anchor, fill);
            let t = transform(self.cid, wid);
            let sx_ok = if fill && w < v.size.width {
                (want[0] - w / v.size.width).abs() < 1e-9
            } else {
                want[0] == 1.0
            };
            self.c.check(
                sx_ok && matches(t, want),
                &format!("{what}: wanted {}, read {}", fmt(Some(want)), fmt(t)),
            );
            self.back(&what);
        }
    }

    /// 3 and 4: what is seen stays on the clip as the content moves under it, and the
    /// window's picture stays whole.
    fn pinned(&mut self, items: &BTreeSet<u32>) {
        let (wid, b0, scale) = (self.wid, self.b0, self.scale);
        let clip = inset(b0, 50.0, 40.0);
        let whole = self.picture_or_fail("3, 4 before");
        if let Some(p) = &whole {
            let (pw, ph) = (p.width as f64 / scale, p.height as f64 / scale);
            println!(
                "4 picture at its own transform: {}x{} px ({pw}x{ph} pt), transparent {:.4}",
                p.width,
                p.height,
                p.transparent()
            );
        }
        // The content's top left: first on the clip's, then 30, 30 pt up and left of it.
        let origins = [
            CGPoint::new(clip.origin.x, clip.origin.y),
            CGPoint::new(b0.origin.x + 20.0, b0.origin.y + 10.0),
        ];
        let mut shots = Vec::new();
        for (i, o) in origins.into_iter().enumerate() {
            let what = format!("3 shift {} with the clip kept", i + 1);
            let v = rect(o.x, o.y, clip.size.width, clip.size.height);
            if !self.apply(
                shift(wid, v, TOP_LEFT, false, clip_to(clip, 0.0, scale)),
                &format!("{what}: applied"),
            ) {
                continue;
            }
            let t = transform(self.cid, wid);
            self.c.check(
                matches(t, [1.0, 0.0, 0.0, 1.0, -o.x, -o.y]),
                &format!("{what}: translated to {},{} ({})", o.x, o.y, fmt(t)),
            );
            if items.contains(&3)
                && let Some(s) = self.shot_or_fail(&what)
            {
                self.seen(Some(&s), clip, &what);
                if let Some(p) = &whole {
                    let m = s.matches(clip, p, o);
                    self.c.check(
                        m >= 0.9,
                        &format!("{what}: inside the clip, the window 1:1 from {},{} ({m:.3} of the pixels match)", o.x, o.y),
                    );
                }
                shots.push(s);
            }
            if items.contains(&4) {
                self.whole(whole.as_ref(), &format!("4 translated by {i}, clipped"));
            }
        }
        if let [a, b] = shots.as_slice() {
            let n = a.differ(b, clip);
            self.c.check(
                n >= 20,
                &format!("3 the content moved inside the clip ({n} pixels differ)"),
            );
        }
        if items.contains(&4) {
            // Far off: the bottom-right anchor puts most of the window left of and above
            // a small clip.
            let v = rect(
                b0.origin.x - 40.0,
                b0.origin.y - 30.0,
                b0.size.width * 0.5,
                b0.size.height * 0.5,
            );
            if self.apply(
                shift(wid, v, BOTTOM_RIGHT, false, clip_to(v, 0.0, scale)),
                "4 shifted bottom-right, mostly off its clip: applied",
            ) {
                self.whole(
                    whole.as_ref(),
                    "4 shifted bottom-right, mostly off its clip",
                );
            }
        }
        self.back("3, 4");
    }

    fn whole(&mut self, before: Option<&Bitmap>, what: &str) {
        let Some(before) = before else { return };
        let Some(now) = self.picture_or_fail(what) else {
            return;
        };
        let size = (now.width, now.height) == (before.width, before.height);
        let want = (
            (self.b0.size.width * self.scale).round() as usize,
            (self.b0.size.height * self.scale).round() as usize,
        );
        let own_size = now.width.abs_diff(want.0) <= 1 && now.height.abs_diff(want.1) <= 1;
        let (t0, t1) = (before.transparent(), now.transparent());
        let same = if size {
            let n = now
                .data
                .as_chunks::<4>()
                .0
                .iter()
                .zip(before.data.as_chunks::<4>().0)
                .filter(|(a, b)| (0..4).all(|i| a[i].abs_diff(b[i]) <= 24))
                .count();
            n as f64 / (now.width * now.height) as f64
        } else {
            0.0
        };
        self.c.check(
            size && own_size && (t1 - t0).abs() <= 0.005 && same >= 0.98,
            &format!(
                "{what}: pictured whole, {}x{} px (own {}x{}), transparent {t1:.4} (before \
                 {t0:.4}), {same:.3} of the pixels as before",
                now.width, now.height, want.0, want.1
            ),
        );
    }

    fn reset_unclips(&mut self) {
        let (wid, b0, scale) = (self.wid, self.b0, self.scale);
        let clip = inset(b0, 40.0, 30.0);
        let Some(before) = self.shot_or_fail("5 before") else {
            return;
        };
        let s0 = before.shadow(b0);
        self.c.check(
            s0[0] > 0.05,
            &format!("5 before: the window has a shadow (bottom, top, left, right {s0:.3?})"),
        );
        self.seen_unclipped(Some(&before), b0, "5 before");
        if !self.apply(
            shift(wid, b0, TOP_LEFT, false, clip_to(clip, 0.0, scale)),
            "5 clipped in place: applied",
        ) {
            return;
        }
        let clipped = self.shot_or_fail("5 clipped");
        self.seen(clipped.as_ref(), clip, "5 clipped");
        if let Some(s) = &clipped {
            let (around_window, around_clip) = (s.shadow(b0), s.shadow(clip));
            let none = |s: [f64; 4]| s.iter().all(|d| *d < 0.02);
            self.c.check(
                none(around_window) && none(around_clip),
                &format!(
                    "5 clipped: no shadow (around the window {around_window:.3?}, around the \
                     clip {around_clip:.3?})"
                ),
            );
        }
        self.back("5");
        let after = self.shot_or_fail("5 after reset");
        self.seen_unclipped(after.as_ref(), b0, "5 after reset: unclipped");
        if let Some(s) = &after {
            let s1 = s.shadow(b0);
            self.c.check(
                s1[0] >= 0.5 * s0[0],
                &format!("5 after reset: the shadow is back ({s1:.3?}, before {s0:.3?})"),
            );
        }
    }

    fn repeat_release(&mut self) {
        let (wid, b0, scale) = (self.wid, self.b0, self.scale);
        let clip = inset(b0, 40.0, 30.0);
        let first = self.dock.hello().process;
        let mut wrong = Vec::new();
        for i in 0..20 {
            let on = self.one(shift(wid, b0, TOP_LEFT, false, clip_to(clip, 0.0, scale)));
            let off = self.one(clip_only(wid, Clip::Release));
            if on != Ok(MoveStatus::Moved) || off != Ok(MoveStatus::Moved) {
                wrong.push(format!("{i}: {on:?} {off:?}"));
            }
        }
        self.c.check(
            wrong.is_empty(),
            &format!("6 clip and release 20 times: all applied {wrong:?}"),
        );
        let info = self.dock.info();
        // SAFETY: plain call; signal 0 only checks the process is there.
        let alive = unsafe { libc::kill(first.pid, 0) } == 0;
        self.c.check(
            alive && info.as_ref().is_ok_and(|i| i.process == first),
            &format!(
                "6 the same Dock (pid {}, alive {alive}) answers HELLO ({:?})",
                first.pid,
                info.map(|i| i.process.pid)
            ),
        );
        if let Some(s) = self.shot_or_fail("6 released") {
            self.seen_unclipped(Some(&s), b0, "6 released (still shown at its own place)");
        }
        self.back("6");
    }

    fn closed_connection(&mut self, pid: i32) {
        let (wid, b0, scale) = (self.wid, self.b0, self.scale);
        let clip = inset(b0, 40.0, 30.0);
        let mut second = DockClient::connect().expect("second connection");
        second.manage(&[pid]).expect("MANAGE");
        let mut statuses = Vec::new();
        let status = second
            .update(
                &[clip_only(wid, clip_to(clip, 0.0, scale))],
                false,
                &mut statuses,
            )
            .map(|()| statuses[0]);
        self.c.check(
            matches!(status, Ok(MoveStatus::Moved)),
            &format!("7 clipped on a second connection ({status:?})"),
        );
        let clipped = self.shot_or_fail("7 second connection");
        self.seen(clipped.as_ref(), clip, "7 second connection");
        drop(second);
        let closed = Instant::now();
        let mut got = None;
        while closed.elapsed() < Duration::from_secs(3) {
            got = self.look();
            if got
                .as_ref()
                .and_then(Shot::window_box)
                .is_some_and(|g| self.is_unclipped(g, b0))
            {
                break;
            }
        }
        let ok = self.seen_unclipped(got.as_ref(), b0, "7 the second connection closed: released");
        if ok {
            println!(
                "7 released within {:.0}ms of closing (pictures included)",
                closed.elapsed().as_secs_f64() * 1e3
            );
        }
        if let Some(s) = &got {
            let sh = s.shadow(b0);
            self.c.check(
                sh[0] > 0.05,
                &format!("7 the second connection closed: shadow back ({sh:.3?})"),
            );
        }
    }

    /// Ends the run's Dock: nothing may be asked of `self.dock` after.
    fn terminated_dock(&mut self) {
        let (wid, b0, scale) = (self.wid, self.b0, self.scale);
        let clip = inset(b0, 40.0, 30.0);
        let dock = self.dock.hello().process;
        // SAFETY: plain call.
        let uid = unsafe { libc::getuid() };
        let name = Command::new("/bin/ps")
            .args(["-o", "comm=", "-p", &dock.pid.to_string()])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        if dock.uid != uid || !name.ends_with("/Dock") {
            self.c.check(
                false,
                &format!("7 SIGTERM: pid {} is this user's Dock ({name:?})", dock.pid),
            );
            return;
        }
        if !self.apply(
            clip_only(wid, clip_to(clip, 0.0, scale)),
            "7 SIGTERM: clipped",
        ) {
            return;
        }
        let clipped = self.shot_or_fail("7 SIGTERM: before");
        self.seen(clipped.as_ref(), clip, "7 SIGTERM: before");
        let me = std::process::id() as i32;
        let outside = CGPoint::new(b0.origin.x + 10.0, b0.origin.y + 10.0);
        let hit_before = skylight::window_at(self.cid, outside, me);
        self.c.check(
            hit_before != Some(wid),
            &format!(
                "7 SIGTERM: hit test outside clip misses fixture before SIGTERM ({hit_before:?})"
            ),
        );
        println!("7 SIGTERM to Dock pid {}", dock.pid);
        // SAFETY: plain call, to the one process checked above.
        let sent = unsafe { libc::kill(dock.pid, libc::SIGTERM) } == 0;
        self.c.check(sent, "7 SIGTERM: sent");
        let since = Instant::now();
        let mut respawned = None;
        while since.elapsed() < Duration::from_secs(15) {
            // SAFETY: as above.
            let gone = unsafe { libc::kill(dock.pid, 0) } != 0;
            let new = Command::new("/usr/bin/pgrep")
                .args(["-x", "-U", &uid.to_string(), "Dock"])
                .output()
                .ok()
                .and_then(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .filter_map(|l| l.trim().parse::<i32>().ok())
                        .find(|p| *p != dock.pid)
                });
            if gone && new.is_some() {
                respawned = new;
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        self.c.check(
            respawned.is_some(),
            &format!(
                "7 SIGTERM: launchd started another Dock ({respawned:?}) in {:.1}s",
                since.elapsed().as_secs_f64()
            ),
        );
        let since = Instant::now();
        let mut hit_after = None;
        while since.elapsed() < Duration::from_secs(3) {
            hit_after = skylight::window_at(self.cid, outside, me);
            if hit_after == Some(wid) {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        self.c.check(
            hit_after == Some(wid),
            &format!(
                "7 SIGTERM: WindowServer released the clip of the Dock that went (outside hit {hit_after:?}, wanted Some({wid}))"
            ),
        );
        let t = transform(self.cid, wid);
        self.c.check(
            matches(t, own(b0)),
            &format!("7 SIGTERM: at its own transform ({})", fmt(t)),
        );
        println!("7 the bridge went with that Dock: inject it again (`meguriwm dock inject`)");
    }

    fn below(&mut self, overlays: &Overlays, space: Option<u64>) {
        let (wid, b0, scale) = (self.wid, self.b0, self.scale);
        let plate = solid(overlays, b0, scale, PLATE);
        if let Some(space) = space {
            overlays.move_to_space(plate.id(), space);
        }
        let tx = overlays.transaction().expect("transaction");
        tx.set_level(plate.id(), level(self.cid, wid));
        tx.commit();
        let v = b0;
        let below = |window: u32, under: u32| {
            WindowUpdate::shown(
                window,
                Show::Below {
                    x: v.origin.x,
                    y: v.origin.y,
                    width: v.size.width,
                    height: v.size.height,
                    window: under,
                },
            )
        };
        let status = self.one(below(wid, plate.id()));
        self.c.check(
            status == Ok(MoveStatus::Refused),
            &format!("8 BELOW of another process's window is refused ({status:?})"),
        );
        if self.apply(below(plate.id(), wid), "8 BELOW the fixture: applied") {
            let until = Instant::now() + Duration::from_millis(500);
            while !right_below(wid, plate.id()) && Instant::now() < until {
                thread::sleep(Duration::from_millis(5));
            }
            let order = on_screen();
            let at = |w| order.iter().position(|&x| x == w);
            self.c.check(
                right_below(wid, plate.id()),
                &format!(
                    "8 the plate is right below the fixture's window (fixture at {:?}, plate at {:?})",
                    at(wid),
                    at(plate.id())
                ),
            );
            let t = transform(self.cid, plate.id());
            self.c.check(
                matches(t, own(b0)),
                &format!("8 the plate shown 1:1 on the rectangle ({})", fmt(t)),
            );
        }
        self.apply(
            WindowUpdate::shown(plate.id(), Show::Away),
            "8 the plate sent away",
        );
        thread::sleep(SETTLE);
        self.c.check(
            !on_screen().contains(&plate.id()),
            "8 the plate is off screen",
        );
    }

    fn corners(&mut self) {
        let (wid, b0, scale) = (self.wid, self.b0, self.scale);
        let clip = inset(b0, 30.0, 30.0);
        println!(
            "9 display scale {scale} (run once at 1 and once at 2 for both): radius {RADIUS} pt"
        );
        for radius in [0.0, RADIUS] {
            let what = format!("9 radius {radius}");
            if !self.apply(
                clip_only(wid, clip_to(clip, radius, scale)),
                &format!("{what}: clipped"),
            ) {
                continue;
            }
            thread::sleep(SETTLE);
            let Some(s) = shot(outset(clip, 8.0)) else {
                self.c.check(false, &format!("{what}: pictured the screen"));
                continue;
            };
            self.seen(Some(&s), clip, &what);
            let insets = corner_insets(&s, clip, (radius * scale).ceil() as usize + 4);
            let want = CORNER_INSET * radius * scale;
            let exact = (1.0 - std::f64::consts::FRAC_1_SQRT_2) * radius * scale;
            let ok = insets
                .iter()
                .all(|i| i.is_some_and(|i| (i as f64 - want).abs() <= 1.0 + 1e-9));
            self.c.check(
                ok,
                &format!(
                    "{what}: corner insets tl, tr, bl, br {insets:?} px, wanted {want:.2} ± 1 px \
                     (r(1 - 1/√2) = {exact:.2} px; {:.2} pt)",
                    want / scale
                ),
            );
            // The middles of the edges are not cut.
            let mid = [
                CGPoint::new(
                    clip.origin.x + clip.size.width / 2.0,
                    clip.origin.y + 0.5 / scale,
                ),
                CGPoint::new(
                    clip.origin.x + clip.size.width / 2.0,
                    clip.origin.y + clip.size.height - 0.5 / scale,
                ),
                CGPoint::new(
                    clip.origin.x + 0.5 / scale,
                    clip.origin.y + clip.size.height / 2.0,
                ),
                CGPoint::new(
                    clip.origin.x + clip.size.width - 0.5 / scale,
                    clip.origin.y + clip.size.height / 2.0,
                ),
            ];
            let edges = mid.iter().all(|p| {
                let (x, y) = s.px(p.x, p.y);
                s.get(x, y).is_some_and(|px| !backdrop(px))
            });
            self.c
                .check(edges, &format!("{what}: the middles of the edges are seen"));
        }
        self.apply(clip_only(wid, Clip::Release), "9 released");
    }

    fn click_through(&mut self, binary: &str, fixture_pid: i32, real: bool) {
        let (wid, b0, scale) = (self.wid, self.b0, self.scale);
        let rear = Fixture::start(binary);
        let _ = sized(self.cid, rear.wid);
        let own_pid = std::process::id() as i32;
        self.dock
            .manage(&[fixture_pid, rear.pid, own_pid])
            .expect("MANAGE rear");
        let _ = self.dock.update(
            &[WindowUpdate {
                move_to: Some((b0.origin.x, b0.origin.y)),
                ..WindowUpdate::shown(rear.wid, Show::Keep)
            }],
            true,
            &mut self.statuses,
        );
        let rb = sized(self.cid, rear.wid);
        println!(
            "10 rear fixture pid {} window {} at {}",
            rear.pid,
            rear.wid,
            fmt_rect(Some(rb))
        );
        self.apply(
            WindowUpdate::shown(wid, Show::Raise),
            "10 the front fixture raised",
        );
        let until = Instant::now() + Duration::from_millis(500);
        while in_front(wid, rear.wid) != Some(true) && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
        let clip = rect(
            b0.origin.x + b0.size.width / 2.0,
            b0.origin.y,
            b0.size.width / 2.0,
            b0.size.height,
        );
        let outside = CGPoint::new(
            b0.origin.x + b0.size.width * 0.25,
            b0.origin.y + b0.size.height * 0.6,
        );
        let inside = CGPoint::new(
            b0.origin.x + b0.size.width * 0.75,
            b0.origin.y + b0.size.height * 0.6,
        );
        let contains = |r: CGRect, p: CGPoint| {
            p.x > r.origin.x
                && p.y > r.origin.y
                && p.x < r.origin.x + r.size.width
                && p.y < r.origin.y + r.size.height
        };
        let me = std::process::id() as i32;
        let cid = self.cid;
        let hit = |p| skylight::window_at(cid, p, me);
        let ready = in_front(wid, rear.wid) == Some(true)
            && contains(rb, outside)
            && hit(outside) == Some(wid);
        self.c.check(
            ready,
            &format!(
                "10 front in front of rear, both under {outside:?}, which hits the front ({:?})",
                hit(outside)
            ),
        );
        if !ready
            || !self.apply(
                clip_only(wid, clip_to(clip, 0.0, scale)),
                "10 the front clipped to its right half",
            )
        {
            return;
        }
        thread::sleep(SETTLE);
        let (out_hit, in_hit) = (hit(outside), hit(inside));
        self.c.check(
            out_hit == Some(rear.wid),
            &format!("10 hit test outside the clip finds the rear ({out_hit:?})"),
        );
        self.c.check(
            in_hit == Some(wid),
            &format!("10 hit test inside the clip finds the front ({in_hit:?})"),
        );
        if !real {
            println!("10 skip the click (--no-click)");
        } else if out_hit == Some(rear.wid) {
            let back = input::pointer();
            click(outside);
            if let Some(back) = back {
                display::warp_pointer(back);
            }
            let until = Instant::now() + Duration::from_secs(1);
            let front = || {
                NSWorkspace::sharedWorkspace()
                    .frontmostApplication()
                    .map(|a| a.processIdentifier())
            };
            while front() != Some(rear.pid) && Instant::now() < until {
                thread::sleep(Duration::from_millis(10));
            }
            let f = front();
            self.c.check(
                f == Some(rear.pid),
                &format!("10 the click went to the rear: its app is in front ({f:?})"),
            );
            self.c.check(
                in_front(rear.wid, wid) == Some(true),
                "10 and the rear's window came in front of the front's",
            );
        } else {
            self.c.check(
                false,
                "10 click: the rear is not under the point, not clicked",
            );
        }
        self.apply(clip_only(wid, Clip::Release), "10 released");
        drop(rear);
        self.dock
            .manage(&[fixture_pid, own_pid])
            .expect("restore MANAGE");
    }
}

fn main() {
    let mtm = MainThreadMarker::new().expect("main thread");
    let _app = NSApplication::sharedApplication(mtm);
    let args = args();
    let items = args
        .only
        .clone()
        .unwrap_or_else(|| (1..=10).collect::<BTreeSet<u32>>());
    let cid = skylight::main_connection();
    let fixture = Fixture::start(&args.binary);
    let wid = fixture.wid;
    let mut dock = DockClient::connect().expect("Dock bridge (run `meguriwm dock inject`)");
    let hello = dock.info().expect("HELLO");
    assert!(
        hello.can_clip(),
        "payload cannot clip (capabilities {:#x})",
        hello.capabilities
    );
    let own_pid = std::process::id() as i32;
    dock.manage(&[fixture.pid, own_pid]).expect("MANAGE");
    let b0_orig = sized(cid, wid);
    let display = display_at(center(b0_orig)).expect("the fixture's display");
    let d_bounds = unsafe { CGDisplayBounds(display) };
    let scale = display_scale(display);
    let has_margin = b0_orig.origin.x >= d_bounds.origin.x + MARGIN
        && b0_orig.origin.y >= d_bounds.origin.y + MARGIN
        && b0_orig.origin.x + b0_orig.size.width + MARGIN
            <= d_bounds.origin.x + d_bounds.size.width
        && b0_orig.origin.y + b0_orig.size.height + MARGIN
            <= d_bounds.origin.y + d_bounds.size.height;
    let b0 = if has_margin {
        b0_orig
    } else {
        let cx = (d_bounds.origin.x + (d_bounds.size.width - b0_orig.size.width) / 2.0).round();
        let cy = (d_bounds.origin.y + (d_bounds.size.height - b0_orig.size.height) / 2.0).round();
        let mut st = Vec::new();
        dock.update(
            &[WindowUpdate {
                move_to: Some((cx, cy)),
                ..WindowUpdate::shown(wid, Show::Keep)
            }],
            true,
            &mut st,
        )
        .expect("center fixture");
        sized(cid, wid)
    };
    println!(
        "fixture pid {} window {wid} at {} (orig {}) on display {display} ({}) at scale {scale}; Dock pid {}",
        fixture.pid,
        fmt_rect(Some(b0)),
        fmt_rect(Some(b0_orig)),
        fmt_rect(Some(d_bounds)),
        hello.process.pid
    );
    if !overlay::capture_allowed() {
        println!("no screen recording permission: the pixel checks fail");
    }
    let mut run = Run {
        cid,
        dock,
        statuses: Vec::new(),
        c: Checks(0),
        wid,
        b0,
        scale,
    };
    let me = std::process::id() as i32;
    let top = skylight::window_at(cid, center(b0), me);
    run.c.check(
        top == Some(wid),
        &format!("the fixture's window is on top at its centre ({top:?})"),
    );
    run.c.check(
        matches(transform(cid, wid), own(b0)),
        "it starts at the transform of its own bounds",
    );

    let overlays = Overlays::new().expect("overlay connection");
    let space = skylight::window_spaces(cid, wid).first().copied();
    let backdrop_rect = outset(b0, MARGIN);
    let backdrop = solid(&overlays, backdrop_rect, scale, BACKDROP);
    if let Some(space) = space {
        overlays.move_to_space(backdrop.id(), space);
    }
    let tx = overlays.transaction().expect("transaction");
    tx.set_level(backdrop.id(), level(cid, wid));
    tx.commit();
    let _ = run.one(WindowUpdate::shown(
        backdrop.id(),
        Show::Below {
            x: backdrop_rect.origin.x,
            y: backdrop_rect.origin.y,
            width: backdrop_rect.size.width,
            height: backdrop_rect.size.height,
            window: wid,
        },
    ));
    let until = Instant::now() + Duration::from_millis(500);
    while !right_below(wid, backdrop.id()) && Instant::now() < until {
        thread::sleep(Duration::from_millis(5));
    }
    run.c.check(
        right_below(wid, backdrop.id()),
        "the backdrop is right below the fixture's window",
    );
    // Pump the main run loop so SLWindowContextCreate commits the backdrop's backing store.
    unsafe {
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.08, false);
    }

    if items.contains(&1) {
        run.shift_transform();
    }
    if items.contains(&2) {
        run.fill();
    }
    if items.contains(&3) || items.contains(&4) {
        run.pinned(&items);
    }
    if items.contains(&5) {
        run.reset_unclips();
    }
    if items.contains(&6) {
        run.repeat_release();
    }
    if items.contains(&7) {
        run.closed_connection(fixture.pid);
    }
    if items.contains(&8) {
        run.below(&overlays, space);
    }
    if items.contains(&9) {
        run.corners();
    }
    if items.contains(&10) {
        run.click_through(&args.binary, fixture.pid, args.click);
    }
    let dock_alive = if items.contains(&7) && args.sigterm {
        run.terminated_dock();
        false
    } else {
        if items.contains(&7) {
            println!("7 skip SIGTERM to Dock (no --sigterm-dock)");
        }
        true
    };
    if dock_alive {
        let status = run.one(reset(wid));
        run.c.check(
            status == Ok(MoveStatus::Moved) && matches(transform(cid, wid), own(b0)),
            &format!("the fixture ends at its own transform, unclipped ({status:?})"),
        );
        if !has_margin {
            let _ = run.one(WindowUpdate {
                move_to: Some((b0_orig.origin.x, b0_orig.origin.y)),
                ..WindowUpdate::shown(wid, Show::Keep)
            });
        }
    }
    let end = server_frame(cid, wid);
    let expected_end = if dock_alive { b0_orig } else { b0 };
    run.c.check(
        end.is_some_and(|e| near(e, expected_end, 0.5)),
        &format!("the window ends where it started ({})", fmt_rect(end)),
    );
    let failed = run.c.0;
    // The bridge gives back what this connection changed when it closes.
    drop(run);
    drop(backdrop);
    drop(overlays);
    drop(fixture);
    if failed == 0 {
        println!("all checks passed");
    } else {
        println!("{failed} checks failed");
        std::process::exit(1);
    }
}

/// For each corner of `clip` (tl, tr, bl, br), how many pixels in along both axes the
/// first pixel of the window on the diagonal is; `None` if none within `max`.
fn corner_insets(s: &Shot, clip: CGRect, max: usize) -> [Option<usize>; 4] {
    let (l, t) = s.px(clip.origin.x, clip.origin.y);
    let (r, b) = s.px(
        clip.origin.x + clip.size.width,
        clip.origin.y + clip.size.height,
    );
    let (r, b) = (r - 1, b - 1);
    let walk = |x: isize, y: isize, dx: isize, dy: isize| {
        (0..max as isize).find_map(|i| {
            s.get(x + dx * i, y + dy * i)
                .filter(|p| !backdrop(*p))
                .map(|_| i as usize)
        })
    };
    [
        walk(l, t, 1, 1),
        walk(r, t, -1, 1),
        walk(l, b, 1, -1),
        walk(r, b, -1, -1),
    ]
}
