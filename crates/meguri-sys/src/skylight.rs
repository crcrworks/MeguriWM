//! Private SkyLight (WindowServer client) functions used in-process, without the Dock
//! bridge. Signatures were cross-checked on macOS 26.2 against public counterparts
//! (`CGWindowListCopyWindowInfo`): see `docs/research/probes`.

use objc2_core_foundation::{
    CFArray, CFNumber, CFRetained, CFString, CFType, CGAffineTransform, CGPoint, CGRect,
};
use std::{ffi::c_void, ptr::NonNull};

pub type ConnectionId = i32;

/// Callback for [`register_notify`]. Runs on the run loop of the thread that owns the
/// connection's notification port (the main thread for the main connection).
pub type NotifyProc = unsafe extern "C" fn(
    event: u32,
    data: *mut c_void,
    len: usize,
    context: *mut c_void,
    cid: ConnectionId,
);

/// Connection notification kinds, as observed on macOS 26.2 with the fixture
/// (docs/research/skylight-observation.md).
pub mod notice {
    // Payload: `u32` window id. Delivered only for windows passed to
    // `request_window_notifications`.
    pub const WINDOW_DESTROYED: u32 = 804;
    pub const WINDOW_MOVED: u32 = 806;
    pub const WINDOW_RESIZED: u32 = 807;
    /// Restacked, including a level change (no notice of its own; 811 is not it).
    pub const WINDOW_REORDERED: u32 = 808;
    /// Shown: restored, unhidden, ordered in (rift: `WindowUnhidden`).
    pub const WINDOW_ORDERED_IN: u32 = 815;
    /// No longer shown: minimized, hidden, ordered out, closed (rift: `WindowHidden`).
    pub const WINDOW_ORDERED_OUT: u32 = 816;

    // Payload: `u64` Space id, then `u32` window id (12 bytes). Delivered for every
    // window, without a subscription.
    /// A window joined a Space: a new window, or a tab brought to the front.
    pub const SPACE_WINDOW_ADDED: u32 = 1325;
    /// A window left a Space: destroyed, or a tab sent to the back.
    pub const SPACE_WINDOW_REMOVED: u32 = 1326;
}

/// The window id in a notification payload, or `None` if the payload is too short.
///
/// # Safety
/// `data` must point to `len` readable bytes (as SkyLight passes them).
pub unsafe fn notice_window(event: u32, data: *const c_void, len: usize) -> Option<u32> {
    let offset = match event {
        notice::SPACE_WINDOW_ADDED | notice::SPACE_WINDOW_REMOVED => size_of::<u64>(),
        _ => 0,
    };
    if data.is_null() || len < offset + size_of::<u32>() {
        return None;
    }
    // SAFETY: in bounds per the check above; the caller vouches for `data`.
    Some(unsafe { data.cast::<u8>().add(offset).cast::<u32>().read_unaligned() })
}

#[link(name = "SkyLight", kind = "framework")]
unsafe extern "C" {
    safe fn SLSMainConnectionID() -> ConnectionId;
    fn SLSRegisterConnectionNotifyProc(
        cid: ConnectionId,
        callback: NotifyProc,
        event: u32,
        context: *mut c_void,
    ) -> i32;
    fn SLSRequestNotificationsForWindows(cid: ConnectionId, windows: *const u32, count: i32)
    -> i32;
    /// The third argument is a flags word, not a count (see [`query_windows`]).
    fn SLSWindowQueryWindows(
        cid: ConnectionId,
        windows: &CFArray,
        flags: u32,
    ) -> Option<NonNull<CFType>>;
    fn SLSWindowQueryResultCopyWindows(query: &CFType) -> Option<NonNull<CFType>>;
    fn SLSWindowIteratorGetCount(iterator: &CFType) -> i32;
    fn SLSWindowIteratorAdvance(iterator: &CFType) -> bool;
    fn SLSWindowIteratorGetWindowID(iterator: &CFType) -> u32;
    fn SLSWindowIteratorGetPID(iterator: &CFType) -> i32;
    fn SLSWindowIteratorGetBounds(iterator: &CFType) -> CGRect;
    fn SLSWindowIteratorGetLevel(iterator: &CFType) -> i32;
    fn SLSWindowIteratorGetAlpha(iterator: &CFType) -> f32;
    fn SLSWindowIteratorGetParentID(iterator: &CFType) -> u32;
    fn SLSWindowIteratorGetTags(iterator: &CFType) -> u64;
    fn SLSWindowIteratorGetAttributes(iterator: &CFType) -> u64;
    fn SLSWindowIteratorCopyTitle(iterator: &CFType) -> Option<NonNull<CFString>>;
    /// `spaces` must not be NULL (it crashes on macOS 26.2); an empty array lists
    /// windows of every Space and of none.
    fn SLSCopyWindowsWithOptionsAndTags(
        cid: ConnectionId,
        owner: u32,
        spaces: &CFArray,
        options: u32,
        set_tags: *mut u64,
        clear_tags: *mut u64,
    ) -> Option<NonNull<CFArray>>;
    fn SLSManagedDisplayGetCurrentSpace(cid: ConnectionId, display_uuid: &CFString) -> u64;
    fn SLSGetWindowTransform(cid: ConnectionId, wid: u32, transform: *mut CGAffineTransform)
    -> i32;
    fn SLSCopySpacesForWindows(
        cid: ConnectionId,
        selector: i32,
        windows: &CFArray,
    ) -> Option<NonNull<CFArray>>;
    /// The window at `point`: the topmost with `direction` 1 and `below` 0, else
    /// the next one under window `below` with `direction` -1 (yabai, rift).
    fn SLSFindWindowAndOwner(
        cid: ConnectionId,
        below: i32,
        direction: i32,
        zero: i32,
        point: *mut CGPoint,
        window_point: *mut CGPoint,
        wid: *mut u32,
        owner: *mut ConnectionId,
    ) -> i32;
    fn SLSConnectionGetPID(cid: ConnectionId, pid: *mut i32) -> i32;
}

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const std::ffi::c_char) -> *mut c_void;
}

/// `RTLD_DEFAULT`: every image loaded.
const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;

/// An iterator getter that returns a new CFArray (+1) or NULL.
type IteratorArray = unsafe extern "C" fn(iterator: &CFType) -> Option<NonNull<CFArray>>;

/// SkyLight refuses window lists longer than this (glide 98d73b3).
pub const MAX_NOTIFICATION_WINDOWS: usize = 1024;

pub fn main_connection() -> ConnectionId {
    SLSMainConnectionID()
}

/// A window's transform: the map from screen points to the window's own points. A
/// window shown at its bounds has `translate(-x, -y)`; WindowServer adds a move's
/// offset to it. Unlike `SLSGetWindowBounds`, it reads the same on every connection,
/// also one that set it (2026-11-15, macOS 26.2).
pub fn window_transform(cid: ConnectionId, wid: u32) -> Option<CGAffineTransform> {
    let mut t = CGAffineTransform {
        a: 0.0,
        b: 0.0,
        c: 0.0,
        d: 0.0,
        tx: 0.0,
        ty: 0.0,
    };
    // SAFETY: a valid out-pointer.
    (unsafe { SLSGetWindowTransform(cid, wid, &mut t) } == 0).then_some(t)
}

/// Registers `callback` for one notification kind.
///
/// # Safety
/// `context` must stay valid for as long as the process runs; there is no unregister
/// path used by MeguriWM.
pub unsafe fn register_notify(
    cid: ConnectionId,
    event: u32,
    callback: NotifyProc,
    context: *mut c_void,
) -> i32 {
    // SAFETY: plain C call; validity of `context` is the caller's contract.
    unsafe { SLSRegisterConnectionNotifyProc(cid, callback, event, context) }
}

/// Replaces the set of windows for which the per-window notifications (804 to 816 in
/// [`notice`]) are delivered. Lists are truncated to [`MAX_NOTIFICATION_WINDOWS`];
/// callers that may exceed it should order the list by priority first.
pub fn request_window_notifications(cid: ConnectionId, windows: &[u32]) -> i32 {
    let n = windows.len().min(MAX_NOTIFICATION_WINDOWS);
    // SAFETY: the pointer/count pair describes a live slice.
    unsafe { SLSRequestNotificationsForWindows(cid, windows.as_ptr(), n as i32) }
}

/// One window as WindowServer reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowRecord {
    pub id: u32,
    /// 0 for windows owned by WindowServer itself.
    pub pid: i32,
    pub bounds: CGRect,
    pub level: i32,
    pub alpha: f32,
    /// 0 when the window has no parent.
    pub parent: u32,
    /// `SLSWindowIteratorGetTags`; bit names in `meguri_core::WindowTags`.
    pub tags: u64,
    /// `SLSWindowIteratorGetAttributes`; see [`ATTRIBUTE_ON_SCREEN`].
    pub attributes: u64,
    /// Only with [`QUERY_TITLES`], and only while the process has screen-recording
    /// access: without it WindowServer returns no title for other apps' windows
    /// (macOS 26.2, like `kCGWindowName`).
    pub title: Option<String>,
}

/// Attribute bit set while a window is ordered in and visible. Cleared while it is
/// minimized, hidden with its app, ordered out, or a background tab. A sheet loses
/// it when its opening animation ends, though it stays on screen (macOS 26.2).
pub const ATTRIBUTE_ON_SCREEN: u64 = 1 << 1;

/// `SLSWindowQueryWindows` flag: also fetch titles (`SLSWindowIteratorCopyTitle`).
///
/// The third argument is a flags word. yabai and glide pass the window count there,
/// which sets this bit for odd counts. Verified on macOS 26.2 (2026-11-14): with
/// 0 or 2 every queried window is returned without titles, with 1 or 3 with titles.
pub const QUERY_TITLES: u32 = 1;

/// Result of [`query_windows`].
#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub records: Vec<WindowRecord>,
    /// The iterator yielded as many windows as it counted. Ids WindowServer no
    /// longer knows are left out of both (verified with released windows), so an
    /// id missing from a complete query is gone; from an incomplete one it may not be.
    pub complete: bool,
}

/// Reads many windows in one WindowServer round trip. Unlike per-window getters,
/// this stays sub-millisecond under rendering load (PoC 1b: 20 windows, p95 0.09 ms).
///
/// `None` means the read itself failed and says nothing about which windows exist.
/// `flags` is 0 or [`QUERY_TITLES`].
pub fn query_windows(cid: ConnectionId, ids: &[u32], flags: u32) -> Option<Query> {
    if ids.is_empty() {
        return Some(Query {
            records: Vec::new(),
            complete: true,
        });
    }
    let numbers: Vec<_> = ids.iter().map(|&id| CFNumber::new_i32(id as i32)).collect();
    let array = CFArray::from_retained_objects(&numbers);
    // SAFETY: the array outlives the call; results are owned (+1) and released by
    // CFRetained.
    unsafe {
        let query = CFRetained::from_raw(SLSWindowQueryWindows(cid, array.as_opaque(), flags)?);
        let iterator = CFRetained::from_raw(SLSWindowQueryResultCopyWindows(&query)?);
        // rift (023cd33) reads the count before the first advance because some reply
        // shapes otherwise look empty. It doubles as a consistency check.
        let count = SLSWindowIteratorGetCount(&iterator);
        let Ok(count) = usize::try_from(count) else {
            return None;
        };
        let mut out = Vec::with_capacity(count.min(ids.len()));
        while SLSWindowIteratorAdvance(&iterator) {
            out.push(WindowRecord {
                id: SLSWindowIteratorGetWindowID(&iterator),
                pid: SLSWindowIteratorGetPID(&iterator),
                bounds: SLSWindowIteratorGetBounds(&iterator),
                level: SLSWindowIteratorGetLevel(&iterator),
                alpha: SLSWindowIteratorGetAlpha(&iterator),
                parent: SLSWindowIteratorGetParentID(&iterator),
                tags: SLSWindowIteratorGetTags(&iterator),
                attributes: SLSWindowIteratorGetAttributes(&iterator),
                title: if flags & QUERY_TITLES != 0 {
                    SLSWindowIteratorCopyTitle(&iterator)
                        .map(|t| CFRetained::from_raw(t).to_string())
                } else {
                    None
                },
            });
        }
        Some(Query {
            complete: out.len() == count,
            records: out,
        })
    }
}

/// `SLSCopyWindowsWithOptionsAndTags` option: also list minimized windows and the
/// windows of hidden apps (0x2 lists only windows that are shown).
const LIST_INCLUDING_HIDDEN: u32 = 0x7;

/// Ids of the windows on `spaces`, of every owner (WindowServer's own included),
/// front to back. Background tabs are on no Space and are not listed. `None` means
/// the call failed.
pub fn list_windows(cid: ConnectionId, spaces: &[u64]) -> Option<Vec<u32>> {
    // An empty array would mean "every Space and none" rather than nothing.
    if spaces.is_empty() {
        return Some(Vec::new());
    }
    let numbers: Vec<_> = spaces
        .iter()
        .map(|&s| CFNumber::new_i64(s as i64))
        .collect();
    let array = CFArray::from_retained_objects(&numbers);
    let (mut set_tags, mut clear_tags) = (0u64, 0u64);
    // SAFETY: the array outlives the call and the tag pointers are valid; the result
    // is owned (+1).
    let list = unsafe {
        CFRetained::from_raw(SLSCopyWindowsWithOptionsAndTags(
            cid,
            0,
            array.as_opaque(),
            LIST_INCLUDING_HIDDEN,
            &mut set_tags,
            &mut clear_tags,
        )?)
    };
    // SAFETY: the list holds CF objects; each is type-checked below.
    let items = unsafe { list.cast_unchecked::<CFType>() };
    Some(
        items
            .iter()
            .filter_map(|item| item.downcast_ref::<CFNumber>()?.as_i64())
            .filter_map(|id| u32::try_from(id).ok())
            .collect(),
    )
}

/// The topmost window at `point` (global top-left points) that process `skip` does
/// not own. WindowServer finds windows that take no events too, such as the
/// borders this process draws; they are passed over. At most 8 are.
pub fn window_at(cid: ConnectionId, point: CGPoint, skip: i32) -> Option<u32> {
    let (mut below, mut direction) = (0u32, 1);
    for _ in 0..8 {
        let (mut at, mut inside) = (point, CGPoint::new(0.0, 0.0));
        let (mut wid, mut owner) = (0u32, 0);
        // SAFETY: valid in and out pointers.
        let err = unsafe {
            SLSFindWindowAndOwner(
                cid,
                below as i32,
                direction,
                0,
                &mut at,
                &mut inside,
                &mut wid,
                &mut owner,
            )
        };
        if err != 0 || wid == 0 {
            return None;
        }
        let mut pid = 0;
        // SAFETY: valid out-pointer.
        if unsafe { SLSConnectionGetPID(owner, &mut pid) } != 0 || pid != skip {
            return Some(wid);
        }
        (below, direction) = (wid, -1);
    }
    None
}

/// Whether WindowServer gives this process the titles of other apps' windows: it
/// needs screen-recording access. Checked with `CGPreflightScreenCaptureAccess`,
/// which never prompts.
pub fn titles_available() -> bool {
    objc2_core_graphics::CGPreflightScreenCaptureAccess()
}

/// The radius of `wid`'s corners in points, as WindowServer rounds them (16 for a
/// standard window on macOS 26.2). `None` if it cannot be read.
///
/// `SLSWindowIteratorGetResolvedCornerRadii` and `…GetCornerRadii` are exported by
/// SkyLight but missing from the SDK's link stub, so they are looked up at run time
/// (JankyBorders reads them this way). Each call returns a new array of the four
/// corners, which the caller releases (macOS 26.2: a second call returns another
/// array, each with one reference).
pub fn corner_radius(cid: ConnectionId, wid: u32) -> Option<f64> {
    static GETTERS: std::sync::OnceLock<[Option<IteratorArray>; 2]> = std::sync::OnceLock::new();
    let getters = GETTERS.get_or_init(|| {
        [
            c"SLSWindowIteratorGetResolvedCornerRadii",
            c"SLSWindowIteratorGetCornerRadii",
        ]
        .map(|name| {
            // SAFETY: a symbol lookup.
            let f = unsafe { dlsym(RTLD_DEFAULT, name.as_ptr()) };
            // SAFETY: SkyLight's getter of this signature, when found.
            (!f.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, IteratorArray>(f) })
        })
    });
    if getters.iter().all(Option::is_none) {
        return None;
    }
    let array = CFArray::from_retained_objects(&[CFNumber::new_i32(wid as i32)]);
    // SAFETY: the array outlives the call; results are owned (+1).
    unsafe {
        let query = CFRetained::from_raw(SLSWindowQueryWindows(cid, array.as_opaque(), 0)?);
        let iterator = CFRetained::from_raw(SLSWindowQueryResultCopyWindows(&query)?);
        if SLSWindowIteratorGetCount(&iterator) != 1 || !SLSWindowIteratorAdvance(&iterator) {
            return None;
        }
        getters.iter().flatten().find_map(|get| {
            let radii = CFRetained::from_raw(get(&iterator)?);
            let radii = radii.cast_unchecked::<CFType>();
            radii
                .iter()
                .find_map(|r| r.downcast_ref::<CFNumber>()?.as_f64())
                .filter(|r| r.is_finite() && *r >= 0.0)
        })
    }
}

/// The Spaces `wid` is on: one for most windows, several for a window on every
/// Space, none for a background tab.
pub fn window_spaces(cid: ConnectionId, wid: u32) -> Vec<u64> {
    let windows = CFArray::from_retained_objects(&[CFNumber::new_i32(wid as i32)]);
    // SAFETY: the array outlives the call; the result is owned (+1). Selector 7: the
    // Spaces of every kind (JankyBorders).
    let Some(spaces) = (unsafe { SLSCopySpacesForWindows(cid, 7, windows.as_opaque()) }) else {
        return Vec::new();
    };
    // SAFETY: owned (+1); its items are type-checked below.
    let spaces = unsafe { CFRetained::from_raw(spaces) };
    // SAFETY: as above.
    unsafe { spaces.cast_unchecked::<CFType>() }
        .iter()
        .filter_map(|s| s.downcast_ref::<CFNumber>()?.as_i64())
        .filter_map(|s| u64::try_from(s).ok().filter(|s| *s != 0))
        .collect()
}

/// The current managed space of the display with the given UUID string.
pub fn current_space(cid: ConnectionId, display_uuid: &CFString) -> Option<u64> {
    // SAFETY: plain C call on a live CFString.
    let id = unsafe { SLSManagedDisplayGetCurrentSpace(cid, display_uuid) };
    (id != 0).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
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
    }

    fn ids(query: Option<Query>) -> Option<(Vec<u32>, bool)> {
        query.map(|q| (q.records.iter().map(|r| r.id).collect(), q.complete))
    }

    #[test]
    fn query_of_unknown_windows_is_empty() {
        let cid = main_connection();
        assert_eq!(ids(query_windows(cid, &[], 0)), Some((vec![], true)));
        // Window ids are allocated upward from small numbers; u32::MAX - 1 is unused.
        assert_eq!(
            ids(query_windows(cid, &[u32::MAX - 1], 0)),
            Some((vec![], true))
        );
        assert_eq!(list_windows(cid, &[]), Some(Vec::new()));
    }

    /// A released window is left out of the result and of its count, also next to
    /// live ones, so the query stays complete (macOS 26.2).
    #[test]
    fn released_windows_drop_out_of_a_complete_query() {
        let cid = main_connection();
        let rect = CGRect::new(
            objc2_core_foundation::CGPoint::new(0.0, 0.0),
            objc2_core_foundation::CGSize::new(10.0, 10.0),
        );
        let mut region = std::ptr::null();
        let (mut live, mut gone) = (0, 0);
        // SAFETY: windows of this test's own connection that are never ordered in;
        // the region is released after use.
        unsafe {
            assert_eq!(CGSNewRegionWithRect(&rect, &mut region), 0);
            assert_eq!(SLSNewWindow(cid, 2, -100.0, -100.0, region, &mut live), 0);
            assert_eq!(SLSNewWindow(cid, 2, -100.0, -100.0, region, &mut gone), 0);
            CFRetained::<CFType>::from_raw(NonNull::new(region.cast_mut().cast()).unwrap());
        }
        assert_eq!(
            ids(query_windows(cid, &[live, gone], 0)),
            Some((vec![live, gone], true))
        );
        // SAFETY: our own window.
        assert_eq!(unsafe { SLSReleaseWindow(cid, gone) }, 0);
        for flags in [0, QUERY_TITLES] {
            assert_eq!(
                ids(query_windows(cid, &[gone, live, u32::MAX - 1], flags)),
                Some((vec![live], true)),
                "flags {flags}"
            );
        }
        // SAFETY: as above.
        unsafe { SLSReleaseWindow(cid, live) };
    }

    #[test]
    fn space_notices_carry_the_window_after_the_space_id() {
        let payload: [u8; 12] = [1, 0, 0, 0, 0, 0, 0, 0, 0x68, 0x06, 0, 0];
        let read = |event, len| unsafe { notice_window(event, payload.as_ptr().cast(), len) };
        assert_eq!(read(notice::SPACE_WINDOW_ADDED, 12), Some(0x668));
        assert_eq!(read(notice::SPACE_WINDOW_REMOVED, 11), None);
        assert_eq!(read(notice::WINDOW_MOVED, 4), Some(1));
        assert_eq!(read(notice::WINDOW_MOVED, 3), None);
    }
}
