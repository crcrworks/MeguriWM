//! Icon images by [`IconSource`] (`docs/design/bar.md` §5.2).
//!
//! `sf:` symbols come from the system catalog in memory and are drawn at once
//! into an A8 mask (tinted by the layer, so `icon_color` changes are free) at
//! their configured size, which is rarely square ([`symbol_size`]); other
//! icons are aspect-fit into a `size x size` square.
//! `app:` and `file:` touch the disk, so they load on a worker thread: the
//! first lookup answers [`IconState::Pending`] (draw an empty `size x size`
//! box), the worker caches the image and calls `on_ready` (which asks the main
//! thread for a redraw), and the next lookup answers [`IconState::Ready`].
//! Failures are cached too (bounded), so a broken path costs one disk lookup,
//! not one per frame.

use std::collections::HashSet;
use std::ptr;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use objc2::AllocAnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{NSImage, NSImageSymbolConfiguration, NSRunningApplication, NSWorkspace};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_foundation::{NSRect, NSString};

use super::lru::Lru;
use crate::model::{FontWeight, IconSource};

pub const ICON_CACHE_CAPACITY: usize = 256;
pub const ICON_FAILURE_CAPACITY: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IconKey {
    pub source: IconSource,
    pub size_bits: u64,
    pub weight: FontWeight,
    pub scale_bits: u64,
}

impl IconKey {
    pub fn new(source: &IconSource, size: f64, weight: FontWeight, scale: f64) -> Self {
        Self {
            source: source.clone(),
            size_bits: size.to_bits(),
            weight,
            scale_bits: scale.to_bits(),
        }
    }

    fn size(&self) -> f64 {
        f64::from_bits(self.size_bits)
    }

    fn scale(&self) -> f64 {
        f64::from_bits(self.scale_bits)
    }

    fn pixels(&self) -> usize {
        (self.size() * self.scale()).ceil().max(1.0) as usize
    }
}

/// A decoded icon: `size * scale` pixels square, or the symbol's configured
/// size in pixels for `sf:`. `CGImage` is thread-safe,
/// so this crosses from the worker to the main thread.
#[derive(Debug, Clone)]
pub enum IconImage {
    /// A8 alpha mask (`sf:` symbols): show as the `mask` of a solid layer
    /// colored with `icon_color`.
    Mask(CFRetained<CGImage>),
    /// Full-color premultiplied BGRA (`app:`, `file:`).
    Color(CFRetained<CGImage>),
}

impl IconImage {
    pub fn image(&self) -> &CGImage {
        match self {
            Self::Mask(i) | Self::Color(i) => i,
        }
    }

    pub fn is_mask(&self) -> bool {
        matches!(self, Self::Mask(_))
    }

    pub fn pixel_size(&self) -> (usize, usize) {
        let i = Some(self.image());
        (CGImage::width(i), CGImage::height(i))
    }
}

#[derive(Debug, Clone)]
pub enum IconState {
    /// Loading on the worker; reserve the box and draw nothing.
    Pending,
    Ready(IconImage),
    /// Not found or not decodable (cached; draw nothing).
    Failed,
}

impl IconState {
    pub fn is_pending(&self) -> bool {
        matches!(self, Self::Pending)
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }

    pub fn is_failed(&self) -> bool {
        matches!(self, Self::Failed)
    }
}

struct State {
    ready: Lru<IconKey, IconImage>,
    failed: Lru<IconKey, ()>,
    pending: HashSet<IconKey>,
    disk_loads: u64,
}

struct Shared {
    state: Mutex<State>,
    on_ready: Arc<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub struct IconCache {
    shared: Arc<Shared>,
    worker: Mutex<Option<Sender<IconKey>>>,
}

impl IconCache {
    /// `on_ready` runs on the worker thread after each finished load
    /// (success or failure).
    pub fn new(on_ready: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    ready: Lru::new(ICON_CACHE_CAPACITY),
                    failed: Lru::new(ICON_FAILURE_CAPACITY),
                    pending: HashSet::new(),
                    disk_loads: 0,
                }),
                on_ready,
            }),
            worker: Mutex::new(None),
        }
    }

    /// The icon for `source` at `size` points and `scale`. Never blocks on
    /// disk: `app:` / `file:` answer `Pending` until the worker is done.
    pub fn lookup(
        &self,
        source: &IconSource,
        size: f64,
        weight: FontWeight,
        scale: f64,
    ) -> IconState {
        if !(size.is_finite() && size > 0.0) {
            return IconState::Failed;
        }
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let key = IconKey::new(source, size, weight, scale);
        {
            let mut st = self.shared.lock();
            if let Some(img) = st.ready.get(&key) {
                return IconState::Ready(img.clone());
            }
            if st.failed.get(&key).is_some() {
                return IconState::Failed;
            }
            if st.pending.contains(&key) {
                return IconState::Pending;
            }
            if !matches!(source, IconSource::SfSymbol(_)) {
                st.pending.insert(key.clone());
            }
        }
        if let IconSource::SfSymbol(name) = source {
            let loaded = autoreleasepool(|_| load_symbol(name, &key));
            let mut st = self.shared.lock();
            return match loaded {
                Some(img) => {
                    st.ready.insert(key, img.clone());
                    IconState::Ready(img)
                }
                None => {
                    st.failed.insert(key, ());
                    IconState::Failed
                }
            };
        }
        self.enqueue(key);
        IconState::Pending
    }

    fn enqueue(&self, key: IconKey) {
        let mut worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        let key = match worker.as_ref() {
            Some(tx) => match tx.send(key) {
                Ok(()) => return,
                Err(e) => e.0,
            },
            None => key,
        };
        let (tx, rx) = channel::<IconKey>();
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name("meguribar-icons".into())
            .spawn(move || {
                while let Ok(key) = rx.recv() {
                    let loaded = autoreleasepool(|_| load_from_disk(&key));
                    {
                        let mut st = shared.lock();
                        st.pending.remove(&key);
                        st.disk_loads += 1;
                        match loaded {
                            Some(img) => st.ready.insert(key, img),
                            None => st.failed.insert(key, ()),
                        }
                    }
                    (shared.on_ready)();
                }
            });
        if spawned.is_ok() && tx.send(key.clone()).is_ok() {
            *worker = Some(tx);
        } else {
            let mut st = self.shared.lock();
            st.pending.remove(&key);
            st.failed.insert(key, ());
        }
    }

    /// Forgets cached failures (e.g. after an app was installed).
    pub fn forget_failures(&self) {
        self.shared.lock().failed.clear();
    }

    /// Drops every cached image (e.g. after a backing-scale change).
    pub fn clear(&self) {
        let mut st = self.shared.lock();
        st.ready.clear();
        st.failed.clear();
    }

    /// Disk loads the worker has finished (for tests and diagnostics).
    pub fn disk_loads(&self) -> u64 {
        self.shared.lock().disk_loads
    }

    pub fn pending_len(&self) -> usize {
        self.shared.lock().pending.len()
    }
}

// ---------------------------------------------------------------------------
// Loading
// ---------------------------------------------------------------------------

/// The system symbol `name` configured at `size` points and `weight`.
fn symbol_image(name: &str, size: f64, weight: FontWeight) -> Option<Retained<NSImage>> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        None,
    )?;
    let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(
        size,
        weight.as_apple_weight(),
    );
    Some(image.imageWithSymbolConfiguration(&config).unwrap_or(image))
}

/// Point size `(w, h)` of a configured system symbol, `None` when the symbol
/// does not exist.
pub fn symbol_size(name: &str, size: f64, weight: FontWeight) -> Option<(f64, f64)> {
    if !(size.is_finite() && size > 0.0) {
        return None;
    }
    autoreleasepool(|_| {
        let s = symbol_image(name, size, weight)?.size();
        (s.width > 0.0 && s.height > 0.0).then_some((s.width, s.height))
    })
}

fn load_symbol(name: &str, key: &IconKey) -> Option<IconImage> {
    let image = symbol_image(name, key.size(), key.weight)?;
    let natural = image.size();
    let (pw, ph) = if natural.width > 0.0 && natural.height > 0.0 {
        (
            (natural.width * key.scale()).ceil().max(1.0) as usize,
            (natural.height * key.scale()).ceil().max(1.0) as usize,
        )
    } else {
        (key.pixels(), key.pixels())
    };
    draw_fitted(&image, pw, ph, true).map(IconImage::Mask)
}

fn load_from_disk(key: &IconKey) -> Option<IconImage> {
    let image = match &key.source {
        IconSource::SfSymbol(name) => return load_symbol(name, key),
        IconSource::File(path) => {
            let path = expand_tilde(path);
            if !std::fs::metadata(&path).is_ok_and(|m| m.is_file()) {
                return None;
            }
            NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(&path))?
        }
        IconSource::AppBundle(bundle_id) => {
            let ws = NSWorkspace::sharedWorkspace();
            let url = ws.URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle_id))?;
            ws.iconForFile(&*url.path()?)
        }
        IconSource::AppPid(pid) => {
            let app = NSRunningApplication::runningApplicationWithProcessIdentifier(*pid)?;
            match app.icon() {
                Some(icon) => icon,
                None => NSWorkspace::sharedWorkspace().iconForFile(&*app.bundleURL()?.path()?),
            }
        }
    };
    let px = key.pixels();
    draw_fitted(&image, px, px, false).map(IconImage::Color)
}

fn expand_tilde(path: &str) -> String {
    match path.strip_prefix("~/") {
        Some(rest) => match std::env::var_os("HOME") {
            Some(home) => format!("{}/{rest}", home.to_string_lossy()),
            None => path.to_owned(),
        },
        None => path.to_owned(),
    }
}

/// Fits `image` (aspect preserved, centered) into a `pw x ph` bitmap: A8
/// when `mask`, premultiplied BGRA in sRGB otherwise.
fn draw_fitted(image: &NSImage, pw: usize, ph: usize, mask: bool) -> Option<CFRetained<CGImage>> {
    let natural = image.size();
    let mut proposed = NSRect::new(CGPoint::ZERO, CGSize::new(pw as f64, ph as f64));
    // SAFETY: a valid rect pointer; no context or hints.
    let cg = unsafe { image.CGImageForProposedRect_context_hints(&mut proposed, None, None) }?;
    let ctx = if mask {
        // SAFETY: NULL data lets CG allocate; A8, no color space.
        unsafe {
            CGBitmapContextCreate(
                ptr::null_mut(),
                pw,
                ph,
                8,
                pw,
                None,
                CGImageAlphaInfo::Only.0,
            )
        }
    } else {
        // SAFETY: CG's documented color space name.
        let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
        // SAFETY: NULL data lets CG allocate; premultiplied BGRA.
        unsafe {
            CGBitmapContextCreate(
                ptr::null_mut(),
                pw,
                ph,
                8,
                pw * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
            )
        }
    }?;
    let (nw, nh) = if natural.width > 0.0 && natural.height > 0.0 {
        (natural.width, natural.height)
    } else {
        (
            CGImage::width(Some(&cg)) as f64,
            CGImage::height(Some(&cg)) as f64,
        )
    };
    let rect = fit_rect_in(nw, nh, pw as f64, ph as f64);
    CGContext::draw_image(Some(&ctx), rect, Some(&cg));
    CGBitmapContextCreateImage(Some(&ctx))
}

/// Aspect-fit `(w, h)` centered in a `box_px` square.
pub fn fit_rect(w: f64, h: f64, box_px: f64) -> CGRect {
    fit_rect_in(w, h, box_px, box_px)
}

/// Aspect-fit `(w, h)` centered in a `bw x bh` box.
pub fn fit_rect_in(w: f64, h: f64, bw: f64, bh: f64) -> CGRect {
    if w <= 0.0 || h <= 0.0 {
        return CGRect::new(CGPoint::ZERO, CGSize::new(bw, bh));
    }
    let k = (bw / w).min(bh / h);
    let (dw, dh) = (w * k, h * k);
    CGRect::new(
        CGPoint::new((bw - dw) / 2.0, (bh - dh) / 2.0),
        CGSize::new(dw, dh),
    )
}
