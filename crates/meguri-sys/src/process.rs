//! Two synthesized event records after `_SLPSSetFrontProcessWithOptions` make AppKit
//! treat the focus as a user click (yabai `window_manager_make_key_window`, rift
//! `make_key_window`). No AX: a hung app cannot stall the caller.

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct ProcessSerialNumber {
    high: u32,
    low: u32,
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn GetProcessForPID(pid: i32, psn: *mut ProcessSerialNumber) -> i32;
}

#[link(name = "SkyLight", kind = "framework")]
unsafe extern "C" {
    fn _SLPSSetFrontProcessWithOptions(psn: *const ProcessSerialNumber, wid: u32, mode: u32)
    -> i32;
    fn SLPSPostEventRecordTo(psn: *const ProcessSerialNumber, bytes: *const u8) -> i32;
}

/// `kCPSUserGenerated`: the switch counts as the user's.
const USER_GENERATED: u32 = 0x200;

/// The parent process's pid, from the kernel's BSD process info.
pub fn parent_pid(pid: i32) -> Option<i32> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: `info` is a valid buffer of exactly the size given, and `proc_pidinfo`
    // writes at most that many bytes.
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if read != size {
        return None;
    }
    // SAFETY: the exact-size return means the whole struct was filled in.
    let info = unsafe { info.assume_init() };
    let ppid = info.pbi_ppid as i32;
    (ppid > 0 && ppid != pid).then_some(ppid)
}

pub fn focus_window(pid: i32, wid: u32) -> Result<(), String> {
    let mut psn = ProcessSerialNumber::default();
    // SAFETY: valid out-pointer.
    let e = unsafe { GetProcessForPID(pid, &mut psn) };
    if e != 0 {
        return Err(format!("GetProcessForPID returned {e}"));
    }
    // The event record layout is undocumented; these offsets come from yabai and
    // Hammerspoon issue 370: 0x08 is the event kind (1 then 2), 0x3c the window id.
    let mut record = [0u8; 0x100];
    record[0x04] = 0xf8;
    record[0x3a] = 0x10;
    record[0x3c..0x40].copy_from_slice(&wid.to_le_bytes());
    record[0x20..0x30].fill(0xff);
    // SAFETY: `psn` is valid and the record is the 0xf8 bytes the call reads.
    unsafe {
        let e = _SLPSSetFrontProcessWithOptions(&psn, wid, USER_GENERATED);
        if e != 0 {
            return Err(format!("_SLPSSetFrontProcessWithOptions returned {e}"));
        }
        for kind in [1u8, 2] {
            record[0x08] = kind;
            let e = SLPSPostEventRecordTo(&psn, record.as_ptr());
            if e != 0 {
                return Err(format!("SLPSPostEventRecordTo returned {e}"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn parent_pid_reads_the_process_that_spawned_this_one() {
        // SAFETY: `getppid` has no preconditions.
        let parent = unsafe { libc::getppid() };
        assert_eq!(super::parent_pid(std::process::id() as i32), Some(parent));
    }
}
