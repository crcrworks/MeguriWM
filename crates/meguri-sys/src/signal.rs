//! Termination signals (SIGHUP, SIGINT, SIGTERM) taken through kqueue, so the
//! process can clean up before it exits instead of dying at once. The signals are
//! ignored, which no thread can undo by leaving them unblocked (threads that system
//! frameworks start included); `EVFILT_SIGNAL` still reports every one sent. One
//! that was ignored already (SIGHUP under `nohup`) stays ignored and unreported.

use std::os::raw::{c_int, c_void};

pub const SIGHUP: c_int = 1;
pub const SIGINT: c_int = 2;
pub const SIGTERM: c_int = 15;
const TERMINATION: [c_int; 3] = [SIGHUP, SIGINT, SIGTERM];

const SIG_IGN: usize = 1;
const EVFILT_SIGNAL: i16 = -6;
const EV_ADD: u16 = 0x0001;
const EV_DELETE: u16 = 0x0002;

/// `struct kevent` (64-bit).
#[repr(C)]
#[derive(Clone, Copy)]
struct KEvent {
    ident: usize,
    filter: i16,
    flags: u16,
    fflags: u32,
    data: isize,
    udata: *mut c_void,
}

unsafe extern "C" {
    fn signal(sig: c_int, handler: usize) -> usize;
    fn kqueue() -> c_int;
    fn kevent(
        kq: c_int,
        changes: *const KEvent,
        nchanges: c_int,
        events: *mut KEvent,
        nevents: c_int,
        timeout: *const c_void,
    ) -> c_int;
}

/// The termination signals, once [`Termination::take`] ignores them.
pub struct Termination {
    kq: c_int,
}

impl Termination {
    /// Ignores the termination signals from now on and starts reporting them to
    /// [`Termination::wait`]. Fails if kqueue does.
    pub fn take() -> std::io::Result<Self> {
        // SAFETY: plain syscalls; the change list is valid for its length.
        unsafe {
            let kq = kqueue();
            if kq < 0 {
                return Err(std::io::Error::last_os_error());
            }
            // Reported before they are ignored, so none sent in between is lost.
            change(kq, &TERMINATION, EV_ADD)?;
            for sig in TERMINATION {
                if signal(sig, SIG_IGN) == SIG_IGN {
                    change(kq, &[sig], EV_DELETE)?;
                }
            }
            Ok(Self { kq })
        }
    }

    /// Waits for the next termination signal and returns it, with how many times it
    /// was sent since the last wait (kqueue folds repeats into one event).
    pub fn wait(&self) -> (c_int, usize) {
        let mut event = KEvent {
            ident: 0,
            filter: 0,
            flags: 0,
            fflags: 0,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        loop {
            // SAFETY: one event slot; no timeout.
            let n = unsafe {
                kevent(
                    self.kq,
                    std::ptr::null(),
                    0,
                    &mut event,
                    1,
                    std::ptr::null(),
                )
            };
            if n == 1 && event.filter == EVFILT_SIGNAL {
                return (event.ident as c_int, event.data.max(1) as usize);
            }
        }
    }
}

/// Adds or deletes (`flags`) the kqueue events of `signals`.
///
/// # Safety
/// `kq` is a kqueue.
unsafe fn change(kq: c_int, signals: &[c_int], flags: u16) -> std::io::Result<()> {
    let changes: Vec<KEvent> = signals
        .iter()
        .map(|&sig| KEvent {
            ident: sig as usize,
            filter: EVFILT_SIGNAL,
            flags,
            fflags: 0,
            data: 0,
            udata: std::ptr::null_mut(),
        })
        .collect();
    // SAFETY: the change list is valid for its length; no events are returned.
    let n = unsafe {
        kevent(
            kq,
            changes.as_ptr(),
            changes.len() as c_int,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        )
    };
    if n < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}
