//! Display enumeration through public CoreGraphics plus the SkyLight current-space query.

use crate::skylight::{self, ConnectionId};
use objc2_core_foundation::{CFRetained, CFUUID, CGRect};
use objc2_core_graphics::{CGDisplayBounds, CGGetActiveDisplayList};
use std::ptr::NonNull;

#[link(name = "ColorSync", kind = "framework")]
unsafe extern "C" {
    fn CGDisplayCreateUUIDFromDisplayID(display: u32) -> Option<NonNull<CFUUID>>;
}

#[derive(Clone, Debug, PartialEq)]
pub struct DisplayRecord {
    pub id: u32,
    /// Global top-left coordinates.
    pub bounds: CGRect,
    pub uuid: Option<String>,
    pub current_space: Option<u64>,
}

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
