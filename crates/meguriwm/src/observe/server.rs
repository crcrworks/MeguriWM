//! WindowServer connection notifications. The callbacks run on the main thread's run
//! loop and only forward a window id; the core re-reads the windows in batches.

use crate::core::Inbox;
use meguri_core::{Event, ServerNotice, WindowId};
use meguri_sys::skylight::{self, ConnectionId, notice};
use std::{
    ffi::c_void,
    sync::{Arc, OnceLock},
};

static INBOX: OnceLock<Arc<Inbox>> = OnceLock::new();

/// 1325/1326 arrive for every window and drive discovery; the rest only for the
/// windows the core subscribes to. 808 (restacked) is needed for level changes: a
/// window lowered from a floating level to the normal one gets no other notice.
const NOTICES: [u32; 8] = [
    notice::WINDOW_DESTROYED,
    notice::WINDOW_MOVED,
    notice::WINDOW_RESIZED,
    notice::WINDOW_REORDERED,
    notice::WINDOW_ORDERED_IN,
    notice::WINDOW_ORDERED_OUT,
    notice::SPACE_WINDOW_ADDED,
    notice::SPACE_WINDOW_REMOVED,
];

/// Registers the window notifications on `cid`. Call once, on the main thread.
pub fn register(cid: ConnectionId, inbox: Arc<Inbox>) -> Result<(), String> {
    INBOX
        .set(inbox)
        .map_err(|_| "server notifications already registered".to_owned())?;
    for event in NOTICES {
        // SAFETY: the callback ignores its context, and the inbox it uses is a static.
        let e = unsafe { skylight::register_notify(cid, event, on_notice, std::ptr::null_mut()) };
        if e != 0 {
            return Err(format!(
                "SLSRegisterConnectionNotifyProc({event}) failed: {e}"
            ));
        }
    }
    Ok(())
}

unsafe extern "C" fn on_notice(
    event: u32,
    data: *mut c_void,
    len: usize,
    _context: *mut c_void,
    _cid: ConnectionId,
) {
    let notice = match event {
        notice::WINDOW_DESTROYED => ServerNotice::Destroyed,
        notice::WINDOW_MOVED => ServerNotice::Moved,
        notice::WINDOW_RESIZED => ServerNotice::Resized,
        notice::WINDOW_REORDERED => ServerNotice::Reordered,
        notice::WINDOW_ORDERED_IN => ServerNotice::OrderedIn,
        notice::WINDOW_ORDERED_OUT => ServerNotice::OrderedOut,
        notice::SPACE_WINDOW_ADDED => ServerNotice::AddedToSpace,
        notice::SPACE_WINDOW_REMOVED => ServerNotice::RemovedFromSpace,
        _ => return,
    };
    // SAFETY: SkyLight passes `len` readable bytes at `data`.
    let Some(id) = (unsafe { skylight::notice_window(event, data, len) }) else {
        return;
    };
    if let Some(inbox) = INBOX.get() {
        inbox.event(Event::Server {
            notice,
            id: WindowId(id),
        });
    }
}
