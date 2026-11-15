//! Watches the config's files with kqueue, for the automatic reload. Changes that
//! come together (an editor writes a file in several steps, or replaces it) are
//! reported once, after [`QUIET`] without another. A file that is gone is watched
//! through its directory until it is back.

use std::{
    ffi::CString,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

/// How long the files must stay unchanged before a change is reported.
pub const QUIET: Duration = Duration::from_millis(100);

/// The watching thread: [`Watch::set`] tells it what to watch.
pub struct Watch {
    kq: libc::c_int,
    files: Arc<Mutex<Files>>,
}

/// What is watched: the paths asked for, and the descriptors open for them.
#[derive(Default)]
struct Files {
    wanted: Vec<PathBuf>,
    open: Vec<libc::c_int>,
}

impl Files {
    fn sync(&mut self, kq: libc::c_int) {
        let Files { wanted, open } = self;
        sync(kq, open, wanted);
    }
}

fn lock(files: &Mutex<Files>) -> std::sync::MutexGuard<'_, Files> {
    files.lock().unwrap_or_else(|e| e.into_inner())
}

fn kevent(
    kq: libc::c_int,
    changes: &[libc::kevent],
    out: &mut [libc::kevent],
    wait: Option<Duration>,
) -> i32 {
    let timeout = wait.map(|d| libc::timespec {
        tv_sec: d.as_secs() as libc::time_t,
        tv_nsec: d.subsec_nanos() as libc::c_long,
    });
    // SAFETY: the buffers are valid for their lengths.
    unsafe {
        libc::kevent(
            kq,
            changes.as_ptr(),
            changes.len() as i32,
            out.as_mut_ptr(),
            out.len() as i32,
            timeout.as_ref().map_or(std::ptr::null(), |t| t as *const _),
        )
    }
}

fn event(ident: libc::uintptr_t, filter: i16, flags: u16, fflags: u32) -> libc::kevent {
    libc::kevent {
        ident,
        filter,
        flags,
        fflags,
        data: 0,
        udata: std::ptr::null_mut(),
    }
}

impl Watch {
    /// Starts the thread; `changed` runs on it after every burst of changes.
    pub fn spawn(changed: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        // SAFETY: plain syscall.
        let kq = unsafe { libc::kqueue() };
        if kq < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let files = Arc::new(Mutex::new(Files::default()));
        let watched = files.clone();
        thread::Builder::new()
            .name("meguri-config-watch".into())
            .spawn(move || run(kq, &watched, &changed))?;
        Ok(Self { kq, files })
    }

    /// Watches these files (and directories) from now on, instead of the ones
    /// before. They are watched once this returns (a kqueue takes new events while
    /// another thread waits on it), so a change right after it is not missed.
    pub fn set(&self, paths: Vec<PathBuf>) {
        let mut files = lock(&self.files);
        files.wanted = paths;
        files.sync(self.kq);
    }
}

/// Opens `path` for events only.
fn open_events(path: &Path) -> Option<libc::c_int> {
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: a valid path; the descriptor is only for events.
    let fd = unsafe { libc::open(c.as_ptr(), libc::O_EVTONLY | libc::O_CLOEXEC) };
    (fd >= 0).then_some(fd)
}

/// Opens the paths and watches them, closing the ones watched before. A path that
/// cannot be opened (a file deleted, or between an editor's delete and write) is
/// watched through its directory, whose entries change when it comes back.
fn sync(kq: libc::c_int, open: &mut Vec<libc::c_int>, paths: &[PathBuf]) {
    for fd in open.drain(..) {
        // SAFETY: the descriptor is ours; closing it drops its events.
        unsafe { libc::close(fd) };
    }
    let mut dirs: Vec<&Path> = Vec::new();
    for path in paths {
        let fd = match open_events(path) {
            Some(fd) => fd,
            None => {
                let Some(dir) = path.parent().filter(|d| !dirs.contains(d)) else {
                    continue;
                };
                dirs.push(dir);
                match open_events(dir) {
                    Some(fd) => fd,
                    None => continue,
                }
            }
        };
        let watch = event(
            fd as libc::uintptr_t,
            libc::EVFILT_VNODE,
            libc::EV_ADD | libc::EV_CLEAR,
            libc::NOTE_WRITE
                | libc::NOTE_EXTEND
                | libc::NOTE_DELETE
                | libc::NOTE_RENAME
                | libc::NOTE_ATTRIB,
        );
        if kevent(kq, &[watch], &mut [], Some(Duration::ZERO)) < 0 {
            // SAFETY: as above.
            unsafe { libc::close(fd) };
            continue;
        }
        open.push(fd);
    }
}

fn run(kq: libc::c_int, files: &Mutex<Files>, changed: &dyn Fn()) {
    let mut out = [event(0, 0, 0, 0); 16];
    loop {
        let n = kevent(kq, &[], &mut out, None);
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        if n == 0 {
            continue;
        }
        // Let the burst pass: an editor may write, truncate or replace the file.
        while kevent(kq, &[], &mut out, Some(QUIET)) > 0 {}
        // A file replaced is a new one at the same path. Watched again before the
        // reload reads it, so a change after the read is seen.
        lock(files).sync(kq);
        changed();
    }
}
