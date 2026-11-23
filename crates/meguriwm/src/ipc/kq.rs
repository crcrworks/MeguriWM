//! A small `kqueue` wrapper for the IPC thread: readiness of the listening and
//! client sockets, and an `EVFILT_USER` trigger other threads pull to wake it.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

/// The `EVFILT_USER` identifier of the wakeup trigger.
const WAKE_IDENT: usize = 0;

/// What became ready.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Read,
    Write,
    Wake,
}

/// One readiness event: `token` is what the descriptor was registered with.
#[derive(Clone, Copy, Debug)]
pub struct Ready {
    pub token: usize,
    pub filter: Filter,
    /// The peer closed its end (`EV_EOF`). Bytes may still be readable.
    pub eof: bool,
}

pub struct Kqueue {
    fd: Arc<OwnedFd>,
    buf: Vec<libc::kevent>,
}

// SAFETY: the only pointers in `buf` are `udata`, which hold plain integer
// tokens and are never dereferenced.
unsafe impl Send for Kqueue {}

fn kevent(ident: usize, filter: i16, flags: u16, fflags: u32, token: usize) -> libc::kevent {
    libc::kevent {
        ident,
        filter,
        flags,
        fflags,
        data: 0,
        udata: token as *mut libc::c_void,
    }
}

fn apply(kq: RawFd, change: libc::kevent) -> io::Result<()> {
    // SAFETY: one valid change, no event list.
    let n = unsafe { libc::kevent(kq, &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

impl Kqueue {
    pub fn new() -> io::Result<Self> {
        // SAFETY: no preconditions.
        let raw = unsafe { libc::kqueue() };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a fresh descriptor nothing else owns.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        set_cloexec(raw)?;
        apply(
            raw,
            kevent(
                WAKE_IDENT,
                libc::EVFILT_USER,
                libc::EV_ADD | libc::EV_CLEAR,
                0,
                0,
            ),
        )?;
        Ok(Self {
            fd: Arc::new(fd),
            buf: Vec::with_capacity(64),
        })
    }

    /// A handle any thread can pull to wake [`wait`](Self::wait).
    pub fn waker(&self) -> Waker {
        Waker(self.fd.clone())
    }

    pub fn add_read(&self, fd: RawFd, token: usize) -> io::Result<()> {
        apply(
            self.fd.as_raw_fd(),
            kevent(fd as usize, libc::EVFILT_READ, libc::EV_ADD, 0, token),
        )
    }

    /// Stops reporting `fd` readable (after its peer stopped sending).
    pub fn remove_read(&self, fd: RawFd) -> io::Result<()> {
        apply(
            self.fd.as_raw_fd(),
            kevent(fd as usize, libc::EVFILT_READ, libc::EV_DELETE, 0, 0),
        )
    }

    /// Watches `fd` for room to write, or stops. Only connections with bytes left
    /// to send are watched: an idle socket is always writable and would spin.
    pub fn set_write(&self, fd: RawFd, token: usize, on: bool) -> io::Result<()> {
        let flags = if on {
            libc::EV_ADD | libc::EV_ENABLE
        } else {
            libc::EV_DISABLE
        };
        apply(
            self.fd.as_raw_fd(),
            kevent(fd as usize, libc::EVFILT_WRITE, flags, 0, token),
        )
    }

    /// Blocks until something is ready or `timeout` passes (`None` waits for
    /// ever), and hands back what is ready.
    pub fn wait(&mut self, timeout: Option<Duration>) -> io::Result<Vec<Ready>> {
        let ts = timeout.map(|t| libc::timespec {
            tv_sec: t.as_secs().min(i64::MAX as u64) as libc::time_t,
            tv_nsec: libc::c_long::from(t.subsec_nanos() as i32),
        });
        let ts_ptr = ts.as_ref().map_or(std::ptr::null(), |t| t as *const _);
        self.buf.clear();
        let cap = self.buf.capacity();
        // SAFETY: `buf` has room for `cap` events; the kernel fills `n` of them.
        let n = unsafe {
            libc::kevent(
                self.fd.as_raw_fd(),
                std::ptr::null(),
                0,
                self.buf.as_mut_ptr(),
                cap as libc::c_int,
                ts_ptr,
            )
        };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                return Ok(Vec::new());
            }
            return Err(err);
        }
        // SAFETY: the kernel initialised the first `n` entries.
        unsafe { self.buf.set_len(n as usize) };
        Ok(self
            .buf
            .iter()
            .filter_map(|ev| {
                let filter = match ev.filter {
                    libc::EVFILT_READ => Filter::Read,
                    libc::EVFILT_WRITE => Filter::Write,
                    libc::EVFILT_USER => Filter::Wake,
                    _ => return None,
                };
                Some(Ready {
                    token: ev.udata as usize,
                    filter,
                    eof: ev.flags & libc::EV_EOF != 0,
                })
            })
            .collect())
    }
}

/// Wakes the IPC thread from any thread. Pulling it again before the thread runs
/// only wakes it once.
#[derive(Clone)]
pub struct Waker(Arc<OwnedFd>);

impl Waker {
    pub fn wake(&self) {
        let _ = apply(
            self.0.as_raw_fd(),
            kevent(WAKE_IDENT, libc::EVFILT_USER, 0, libc::NOTE_TRIGGER, 0),
        );
    }
}

fn set_cloexec(fd: RawFd) -> io::Result<()> {
    // SAFETY: `fd` is a valid descriptor.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// What every accepted socket gets: non-blocking, closed across `exec` (so the
/// apps MeguriWM launches do not inherit it), and `EPIPE` instead of `SIGPIPE`.
pub fn prepare_stream(stream: &UnixStream) -> io::Result<()> {
    stream.set_nonblocking(true)?;
    let fd = stream.as_raw_fd();
    set_cloexec(fd)?;
    let on: libc::c_int = 1;
    // SAFETY: `on` lives across the call and its size is passed.
    let r = unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_NOSIGPIPE,
            (&on as *const libc::c_int).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The connected peer's PID (`LOCAL_PEERPID`), for `query.reserves`.
pub fn peer_pid(stream: &UnixStream) -> Option<i32> {
    let mut pid: libc::pid_t = 0;
    let mut len = size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: `pid` and `len` are valid for writes of the sizes given.
    let r = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&mut pid as *mut libc::pid_t).cast(),
            &mut len,
        )
    };
    (r == 0 && pid > 0).then_some(pid)
}
