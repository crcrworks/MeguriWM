//! `bar.exec`: asynchronous `/bin/sh -c` runner on one `kqueue` worker thread.
//!
//! - Children are spawned with `POSIX_SPAWN_CLOEXEC_DEFAULT`, so only stdin
//!   (`/dev/null`), stdout and stderr survive into the child; the IPC socket
//!   can never leak into a grandchild that outlives the bar.
//! - Each child leads its own process group, so timeouts, restarts and
//!   `cancel_all` reach background grandchildren via `killpg`
//!   (`SIGTERM`, then `SIGKILL` 200 ms later).
//! - stdout / stderr are captured up to 64 KiB each and drained past that.
//! - Every submitted request gets exactly one [`ExecResult`]: one that is
//!   dropped, superseded or cancelled before it could finish gets
//!   [`ExecResult::dropped`], so the Lua side can let go of its callback.
//!   Only a shutdown, which takes the Lua side down too, ends them silently.

use std::collections::{HashMap, VecDeque};
use std::ffi::{CString, OsStr};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::model::{ExecDedupe, ExecRequest, ExecResult};

pub const OUTPUT_CAP: usize = 64 * 1024;
pub const MAX_CONCURRENT: usize = 16;
pub const KILL_GRACE: Duration = Duration::from_millis(200);

enum Cmd {
    Submit(ExecRequest),
    CancelAll,
    Shutdown,
}

struct Shared {
    cmds: Mutex<VecDeque<Cmd>>,
    #[cfg(test)]
    peak_running: std::sync::atomic::AtomicUsize,
}

pub struct ExecRunner {
    shared: Arc<Shared>,
    wake_w: OwnedFd,
    thread: Option<JoinHandle<()>>,
}

impl ExecRunner {
    pub fn spawn(on_result: impl Fn(ExecResult) + Send + 'static) -> io::Result<Self> {
        let (wake_r, wake_w) = pipe_cloexec()?;
        set_nonblock(wake_r.as_raw_fd())?;
        set_nonblock(wake_w.as_raw_fd())?;
        // SAFETY: plain syscall.
        let kq = unsafe { libc::kqueue() };
        if kq < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `kq` is a fresh descriptor we own.
        let kq = unsafe { OwnedFd::from_raw_fd(kq) };
        set_cloexec(kq.as_raw_fd())?;
        kev_add_read(kq.as_raw_fd(), wake_r.as_raw_fd())?;

        let shared = Arc::new(Shared {
            cmds: Mutex::new(VecDeque::new()),
            #[cfg(test)]
            peak_running: std::sync::atomic::AtomicUsize::new(0),
        });
        let mut worker = Worker {
            kq,
            wake_r,
            on_result: Box::new(on_result),
            shared: Arc::clone(&shared),
            procs: HashMap::new(),
            fd_owner: HashMap::new(),
            queue: VecDeque::new(),
            pending: HashMap::new(),
            kills: Vec::new(),
        };
        let thread = std::thread::Builder::new()
            .name("meguribar-exec".into())
            .spawn(move || worker.run())?;
        Ok(Self {
            shared,
            wake_w,
            thread: Some(thread),
        })
    }

    pub fn submit(&self, req: ExecRequest) {
        self.send(Cmd::Submit(req));
    }

    /// Kills every running command and drops queued ones; each of them is
    /// answered with [`ExecResult::dropped`] instead of its callback.
    pub fn cancel_all(&self) {
        self.send(Cmd::CancelAll);
    }

    pub fn shutdown(mut self) {
        self.stop();
    }

    #[cfg(test)]
    pub(crate) fn peak_running(&self) -> usize {
        self.shared
            .peak_running
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    fn send(&self, cmd: Cmd) {
        self.shared
            .cmds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(cmd);
        // A full pipe already guarantees a pending wakeup.
        // SAFETY: writing one byte from a valid buffer.
        unsafe { libc::write(self.wake_w.as_raw_fd(), [1u8].as_ptr().cast(), 1) };
    }

    fn stop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.send(Cmd::Shutdown);
            let _ = thread.join();
        }
    }
}

impl Drop for ExecRunner {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Disposition {
    Normal,
    TimedOut,
    /// Cancelled or replaced by a `Restart`: answered as dropped once reaped.
    Cancelled,
}

struct Capture {
    fd: Option<OwnedFd>,
    buf: Vec<u8>,
    /// More was written than [`OUTPUT_CAP`] kept.
    capped: bool,
}

impl Capture {
    fn new(fd: OwnedFd) -> Self {
        Self {
            fd: Some(fd),
            buf: Vec::new(),
            capped: false,
        }
    }

    fn text(self) -> String {
        let mut buf = self.buf;
        if self.capped {
            trim_partial_utf8(&mut buf);
        }
        lossy(buf)
    }
}

struct Proc {
    req: ExecRequest,
    out: Capture,
    err: Capture,
    deadline: Option<Instant>,
    disposition: Disposition,
}

impl Proc {
    fn live_key(&self) -> Option<&str> {
        (self.disposition != Disposition::Cancelled)
            .then_some(self.req.key.as_deref())
            .flatten()
    }
}

struct Worker {
    kq: OwnedFd,
    wake_r: OwnedFd,
    on_result: Box<dyn Fn(ExecResult) + Send>,
    shared: Arc<Shared>,
    procs: HashMap<libc::pid_t, Proc>,
    fd_owner: HashMap<RawFd, libc::pid_t>,
    queue: VecDeque<ExecRequest>,
    /// Latest coalesced request per key, started once the running one exits.
    pending: HashMap<String, ExecRequest>,
    /// Process groups awaiting their `SIGKILL` escalation.
    kills: Vec<(libc::pid_t, Instant)>,
}

impl Worker {
    fn run(&mut self) {
        // SAFETY: zeroed `kevent` structs are valid out buffers.
        let mut events: [libc::kevent; 64] = unsafe { std::mem::zeroed() };
        loop {
            let timeout = self.next_wakeup().map(|at| {
                let d = at.saturating_duration_since(Instant::now());
                libc::timespec {
                    tv_sec: d.as_secs() as libc::time_t,
                    tv_nsec: libc::c_long::from(d.subsec_nanos() as i32),
                }
            });
            let tp = timeout
                .as_ref()
                .map_or(std::ptr::null(), std::ptr::from_ref);
            // SAFETY: valid buffers.
            let n = unsafe {
                libc::kevent(
                    self.kq.as_raw_fd(),
                    std::ptr::null(),
                    0,
                    events.as_mut_ptr(),
                    events.len() as libc::c_int,
                    tp,
                )
            };
            if n < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            for ev in &events[..n as usize] {
                match ev.filter {
                    libc::EVFILT_READ if ev.ident as RawFd == self.wake_r.as_raw_fd() => {
                        if !self.handle_commands() {
                            self.shutdown_all();
                            return;
                        }
                    }
                    libc::EVFILT_READ => self.on_readable(ev.ident as RawFd),
                    libc::EVFILT_PROC => self.on_exit(ev.ident as libc::pid_t),
                    _ => {}
                }
            }
            self.handle_timers(Instant::now());
            self.schedule();
        }
    }

    fn next_wakeup(&self) -> Option<Instant> {
        let deadlines = self.procs.values().filter_map(|p| p.deadline);
        let kills = self.kills.iter().map(|&(_, at)| at);
        deadlines.chain(kills).min()
    }

    /// Returns `false` on shutdown.
    fn handle_commands(&mut self) -> bool {
        let mut drain = [0u8; 256];
        // SAFETY: reading into a valid buffer from a non-blocking pipe.
        while unsafe {
            libc::read(
                self.wake_r.as_raw_fd(),
                drain.as_mut_ptr().cast(),
                drain.len(),
            )
        } > 0
        {}
        let cmds: Vec<Cmd> = self
            .shared
            .cmds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
            .collect();
        for cmd in cmds {
            match cmd {
                Cmd::Submit(req) => self.submit(req),
                Cmd::CancelAll => self.cancel_all(),
                Cmd::Shutdown => return false,
            }
        }
        true
    }

    fn key_running(&self, key: &str) -> bool {
        self.procs.values().any(|p| p.live_key() == Some(key))
    }

    fn submit(&mut self, req: ExecRequest) {
        let Some(key) = req.key.clone() else {
            self.queue.push_back(req);
            return;
        };
        let queued = self
            .queue
            .iter()
            .position(|q| q.key.as_deref() == Some(&key));
        match req.dedupe {
            ExecDedupe::Drop => {
                if self.key_running(&key) || queued.is_some() || self.pending.contains_key(&key) {
                    self.dropped(req.id);
                } else {
                    self.queue.push_back(req);
                }
            }
            ExecDedupe::Restart => {
                let victims: Vec<_> = self
                    .procs
                    .iter()
                    .filter(|(_, p)| p.live_key() == Some(&key))
                    .map(|(&pid, _)| pid)
                    .collect();
                for pid in victims {
                    self.terminate(pid, Disposition::Cancelled);
                }
                if let Some(old) = self.pending.remove(&key) {
                    self.dropped(old.id);
                }
                let mut superseded = Vec::new();
                self.queue.retain(|q| {
                    let same = q.key.as_deref() == Some(&key);
                    if same {
                        superseded.push(q.id);
                    }
                    !same
                });
                for id in superseded {
                    self.dropped(id);
                }
                self.queue.push_back(req);
            }
            ExecDedupe::Coalesce => {
                if self.key_running(&key) {
                    if let Some(old) = self.pending.insert(key, req) {
                        self.dropped(old.id);
                    }
                } else if let Some(i) = queued {
                    let old = std::mem::replace(&mut self.queue[i], req);
                    self.dropped(old.id);
                } else {
                    self.queue.push_back(req);
                }
            }
        }
    }

    /// Answers a request that will never run (or never finish) to its end.
    fn dropped(&self, id: u64) {
        (self.on_result)(ExecResult::dropped(id));
    }

    fn cancel_all(&mut self) {
        let queued: Vec<_> = self
            .queue
            .drain(..)
            .chain(self.pending.drain().map(|(_, r)| r))
            .map(|r| r.id)
            .collect();
        for id in queued {
            self.dropped(id);
        }
        let pids: Vec<_> = self
            .procs
            .iter()
            .filter(|(_, p)| p.disposition != Disposition::Cancelled)
            .map(|(&pid, _)| pid)
            .collect();
        for pid in pids {
            self.terminate(pid, Disposition::Cancelled);
        }
    }

    fn terminate(&mut self, pid: libc::pid_t, disposition: Disposition) {
        let Some(p) = self.procs.get_mut(&pid) else {
            return;
        };
        p.disposition = disposition;
        p.deadline = None;
        // SAFETY: plain syscall; the child leads group `pid`.
        unsafe { libc::killpg(pid, libc::SIGTERM) };
        self.kills.push((pid, Instant::now() + KILL_GRACE));
    }

    fn handle_timers(&mut self, now: Instant) {
        let expired: Vec<_> = self
            .procs
            .iter()
            .filter(|(_, p)| p.deadline.is_some_and(|d| d <= now))
            .map(|(&pid, _)| pid)
            .collect();
        for pid in expired {
            self.terminate(pid, Disposition::TimedOut);
        }
        self.kills.retain(|&(pgid, at)| {
            if at > now {
                return true;
            }
            // SAFETY: plain syscall; ESRCH once the whole group is gone is fine.
            unsafe { libc::killpg(pgid, libc::SIGKILL) };
            false
        });
    }

    fn schedule(&mut self) {
        while self.procs.len() < MAX_CONCURRENT {
            let Some(req) = self.queue.pop_front() else {
                break;
            };
            if let Err(e) = self.start(req.clone()) {
                (self.on_result)(ExecResult {
                    id: req.id,
                    ok: false,
                    code: None,
                    stdout: String::new(),
                    stderr: format!("bar.exec: failed to spawn /bin/sh: {e}"),
                    timed_out: false,
                    dropped: false,
                });
            }
        }
        #[cfg(test)]
        self.shared
            .peak_running
            .fetch_max(self.procs.len(), std::sync::atomic::Ordering::Relaxed);
    }

    fn start(&mut self, req: ExecRequest) -> io::Result<()> {
        let (pid, out_r, err_r) = spawn_sh(&req)?;
        let deadline =
            (req.timeout_ms > 0).then(|| Instant::now() + Duration::from_millis(req.timeout_ms));
        let kq = self.kq.as_raw_fd();
        let _ = kev_add_read(kq, out_r.as_raw_fd());
        let _ = kev_add_read(kq, err_r.as_raw_fd());
        self.fd_owner.insert(out_r.as_raw_fd(), pid);
        self.fd_owner.insert(err_r.as_raw_fd(), pid);
        self.procs.insert(
            pid,
            Proc {
                req,
                out: Capture::new(out_r),
                err: Capture::new(err_r),
                deadline,
                disposition: Disposition::Normal,
            },
        );
        if kev_add_exit(kq, pid).is_err() {
            // Already gone (ESRCH): reap right away.
            self.on_exit(pid);
        }
        Ok(())
    }

    fn on_readable(&mut self, fd: RawFd) {
        let Some(&pid) = self.fd_owner.get(&fd) else {
            return;
        };
        let Some(p) = self.procs.get_mut(&pid) else {
            return;
        };
        for cap in [&mut p.out, &mut p.err] {
            if cap.fd.as_ref().is_some_and(|f| f.as_raw_fd() == fd) && !drain(cap) {
                self.fd_owner.remove(&fd);
                cap.fd = None;
            }
        }
    }

    fn on_exit(&mut self, pid: libc::pid_t) {
        if !self.procs.contains_key(&pid) {
            return;
        }
        // Even unreaped, the child gives its slot back: a lost one is never
        // waited for again.
        let status = reap(pid);
        let Some(mut p) = self.procs.remove(&pid) else {
            return;
        };
        // The child has exited, so everything it wrote is already in the
        // pipes; background grandchildren may keep them open forever.
        for cap in [&mut p.out, &mut p.err] {
            if let Some(fd) = cap.fd.take() {
                drain(cap);
                self.fd_owner.remove(&fd.as_raw_fd());
            }
        }
        if p.disposition != Disposition::Cancelled
            && let Some(key) = p.req.key.as_deref()
            && let Some(next) = self.pending.remove(key)
        {
            self.queue.push_back(next);
        }
        let id = p.req.id;
        let result = match (p.disposition, status) {
            (Disposition::Cancelled, _) => ExecResult::dropped(id),
            (Disposition::TimedOut, _) => ExecResult {
                id,
                ok: false,
                code: None,
                stdout: p.out.text(),
                stderr: p.err.text(),
                timed_out: true,
                dropped: false,
            },
            (Disposition::Normal, Ok(status)) => {
                let code = libc::WIFEXITED(status).then(|| libc::WEXITSTATUS(status));
                ExecResult {
                    id,
                    ok: code == Some(0),
                    code,
                    stdout: p.out.text(),
                    stderr: p.err.text(),
                    timed_out: false,
                    dropped: false,
                }
            }
            (Disposition::Normal, Err(e)) => {
                let mut stderr = p.err.text();
                stderr.push_str(&format!("bar.exec: lost the exit status of /bin/sh: {e}"));
                ExecResult {
                    id,
                    ok: false,
                    code: None,
                    stdout: p.out.text(),
                    stderr,
                    timed_out: false,
                    dropped: false,
                }
            }
        };
        (self.on_result)(result);
    }

    fn shutdown_all(&mut self) {
        self.queue.clear();
        self.pending.clear();
        let pids: Vec<_> = self.procs.keys().copied().collect();
        for &pid in &pids {
            // SAFETY: plain syscall.
            unsafe { libc::killpg(pid, libc::SIGTERM) };
        }
        let give_up = Instant::now() + KILL_GRACE;
        let mut alive: Vec<_> = pids;
        while !alive.is_empty() && Instant::now() < give_up {
            alive.retain(|&pid| reap_nohang(pid).is_none());
            if !alive.is_empty() {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        for pgid in self
            .procs
            .keys()
            .copied()
            .chain(self.kills.drain(..).map(|k| k.0))
        {
            // SAFETY: plain syscall.
            unsafe { libc::killpg(pgid, libc::SIGKILL) };
        }
        for pid in alive {
            let mut status = 0;
            // SAFETY: the child was just sent SIGKILL, so this returns promptly.
            unsafe { libc::waitpid(pid, &mut status, 0) };
        }
        self.procs.clear();
        self.fd_owner.clear();
    }
}

/// Drops the start of a character cut off at the end of `buf`, so a capture
/// cut mid-character does not end in U+FFFD.
pub(super) fn trim_partial_utf8(buf: &mut Vec<u8>) {
    let tail = buf.len().saturating_sub(3);
    let Some(lead) = (tail..buf.len()).rev().find(|&i| buf[i] & 0xC0 != 0x80) else {
        return;
    };
    let width = match buf[lead] {
        b if b & 0xE0 == 0xC0 => 2,
        b if b & 0xF0 == 0xE0 => 3,
        b if b & 0xF8 == 0xF0 => 4,
        _ => return,
    };
    if lead + width > buf.len() {
        buf.truncate(lead);
    }
}

fn lossy(buf: Vec<u8>) -> String {
    String::from_utf8(buf).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Reads until `EAGAIN`; returns `false` at EOF or on error.
fn drain(cap: &mut Capture) -> bool {
    let Some(fd) = cap.fd.as_ref().map(AsRawFd::as_raw_fd) else {
        return false;
    };
    let mut buf = [0u8; 16 * 1024];
    loop {
        // SAFETY: reading into a valid buffer.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n > 0 {
            let room = OUTPUT_CAP.saturating_sub(cap.buf.len());
            cap.capped |= n as usize > room;
            cap.buf.extend_from_slice(&buf[..(n as usize).min(room)]);
            continue;
        }
        if n == 0 {
            return false;
        }
        return match io::Error::last_os_error().kind() {
            io::ErrorKind::Interrupted => continue,
            io::ErrorKind::WouldBlock => true,
            _ => false,
        };
    }
}

fn reap_nohang(pid: libc::pid_t) -> Option<libc::c_int> {
    let mut status = 0;
    // SAFETY: plain syscall on our own child.
    let r = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
    (r == pid).then_some(status)
}

/// Reaps a child that `kqueue` reported as exited.
pub(super) fn reap(pid: libc::pid_t) -> io::Result<libc::c_int> {
    // `NOTE_EXIT` can be observed a moment before the zombie is waitable.
    for _ in 0..200 {
        let mut status = 0;
        // SAFETY: plain syscall on our own child.
        let r = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if r == pid {
            return Ok(status);
        }
        if r < 0 {
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
            continue;
        }
        std::thread::sleep(Duration::from_micros(500));
    }
    // Still running after all (`start` found no exit event to wait for): it
    // is killed rather than left holding its slot.
    // SAFETY: plain syscalls; `pid` is our unreaped child leading its group.
    unsafe { libc::killpg(pid, libc::SIGKILL) };
    loop {
        let mut status = 0;
        // SAFETY: as above; SIGKILL makes this return promptly.
        let r = unsafe { libc::waitpid(pid, &mut status, 0) };
        if r == pid {
            return Ok(status);
        }
        let e = io::Error::last_os_error();
        if r >= 0 || e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

fn kev_change(kq: RawFd, ident: usize, filter: i16, fflags: u32) -> io::Result<()> {
    let change = libc::kevent {
        ident,
        filter,
        flags: libc::EV_ADD | libc::EV_CLEAR,
        fflags,
        data: 0,
        udata: std::ptr::null_mut(),
    };
    // SAFETY: one valid change, no event buffer.
    let r = unsafe { libc::kevent(kq, &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn kev_add_read(kq: RawFd, fd: RawFd) -> io::Result<()> {
    kev_change(kq, fd as usize, libc::EVFILT_READ, 0)
}

fn kev_add_exit(kq: RawFd, pid: libc::pid_t) -> io::Result<()> {
    kev_change(kq, pid as usize, libc::EVFILT_PROC, libc::NOTE_EXIT)
}

fn set_cloexec(fd: RawFd) -> io::Result<()> {
    // SAFETY: plain fcntl.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn set_nonblock(fd: RawFd) -> io::Result<()> {
    // SAFETY: plain fcntl.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// `(read, write)` with `FD_CLOEXEC` on both ends (macOS has no `pipe2`).
fn pipe_cloexec() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as RawFd; 2];
    // SAFETY: valid out array.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fresh descriptors we own.
    let (r, w) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    set_cloexec(r.as_raw_fd())?;
    set_cloexec(w.as_raw_fd())?;
    Ok((r, w))
}

fn env_entry(k: &OsStr, v: &OsStr) -> Option<CString> {
    if k.is_empty() || k.as_bytes().contains(&b'=') {
        return None;
    }
    let mut bytes = Vec::with_capacity(k.len() + v.len() + 1);
    bytes.extend_from_slice(k.as_bytes());
    bytes.push(b'=');
    bytes.extend_from_slice(v.as_bytes());
    CString::new(bytes).ok()
}

fn build_env(req: &ExecRequest) -> Vec<CString> {
    // An override that cannot be passed (NUL in it) leaves the inherited value
    // alone rather than unsetting it: losing `PATH` breaks every command.
    let overrides: Vec<(&str, CString)> = req
        .env
        .iter()
        .filter_map(|(k, v)| match env_entry(OsStr::new(k), OsStr::new(v)) {
            Some(entry) => Some((k.as_str(), entry)),
            None => {
                eprintln!("meguribar: bar.exec: cannot set env {k:?}; keeping the inherited one");
                None
            }
        })
        .collect();
    let mut env: Vec<CString> = std::env::vars_os()
        .filter(|(k, _)| {
            !k.to_str()
                .is_some_and(|k| overrides.iter().any(|(o, _)| *o == k))
        })
        .filter_map(|(k, v)| env_entry(&k, &v))
        .collect();
    env.extend(overrides.into_iter().map(|(_, entry)| entry));
    env
}

type SpawnOutput = (libc::pid_t, OwnedFd, OwnedFd);

/// Spawns `/bin/sh -c req.cmd` in a new process group with only fds 0-2.
fn spawn_sh(req: &ExecRequest) -> io::Result<SpawnOutput> {
    let cmd = CString::new(req.cmd.as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "command contains NUL"))?;
    let env = build_env(req);
    let mut envp: Vec<*mut libc::c_char> = env.iter().map(|e| e.as_ptr().cast_mut()).collect();
    envp.push(std::ptr::null_mut());
    let argv: [*mut libc::c_char; 4] = [
        c"/bin/sh".as_ptr().cast_mut(),
        c"-c".as_ptr().cast_mut(),
        cmd.as_ptr().cast_mut(),
        std::ptr::null_mut(),
    ];

    let (out_r, out_w) = pipe_cloexec()?;
    let (err_r, err_w) = pipe_cloexec()?;
    set_nonblock(out_r.as_raw_fd())?;
    set_nonblock(err_r.as_raw_fd())?;

    // SAFETY: attr / file actions are initialised before use and destroyed on
    // every path; all pointers outlive the `posix_spawn` call.
    unsafe {
        let mut attr: libc::posix_spawnattr_t = std::ptr::null_mut();
        let mut fa: libc::posix_spawn_file_actions_t = std::ptr::null_mut();
        check(libc::posix_spawnattr_init(&mut attr))?;
        if let Err(e) = check(libc::posix_spawn_file_actions_init(&mut fa)) {
            libc::posix_spawnattr_destroy(&mut attr);
            return Err(e);
        }
        let result = (|| -> io::Result<libc::pid_t> {
            let flags = libc::POSIX_SPAWN_SETPGROUP
                | libc::POSIX_SPAWN_CLOEXEC_DEFAULT
                | libc::POSIX_SPAWN_SETSIGMASK
                | libc::POSIX_SPAWN_SETSIGDEF;
            check(libc::posix_spawnattr_setflags(
                &mut attr,
                flags as libc::c_short,
            ))?;
            check(libc::posix_spawnattr_setpgroup(&mut attr, 0))?;
            let mut empty: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut empty);
            check(libc::posix_spawnattr_setsigmask(&mut attr, &empty))?;
            // Rust ignores SIGPIPE; restore defaults so shell pipelines behave.
            let mut all: libc::sigset_t = std::mem::zeroed();
            libc::sigfillset(&mut all);
            check(libc::posix_spawnattr_setsigdefault(&mut attr, &all))?;

            check(libc::posix_spawn_file_actions_addopen(
                &mut fa,
                0,
                c"/dev/null".as_ptr(),
                libc::O_RDONLY,
                0,
            ))?;
            check(libc::posix_spawn_file_actions_adddup2(
                &mut fa,
                out_w.as_raw_fd(),
                1,
            ))?;
            check(libc::posix_spawn_file_actions_adddup2(
                &mut fa,
                err_w.as_raw_fd(),
                2,
            ))?;

            let mut pid: libc::pid_t = 0;
            check(libc::posix_spawn(
                &mut pid,
                c"/bin/sh".as_ptr(),
                &fa,
                &attr,
                argv.as_ptr(),
                envp.as_ptr(),
            ))?;
            Ok(pid)
        })();
        libc::posix_spawn_file_actions_destroy(&mut fa);
        libc::posix_spawnattr_destroy(&mut attr);
        let pid = result?;
        drop(out_w);
        drop(err_w);
        Ok((pid, out_r, err_r))
    }
}

fn check(rc: libc::c_int) -> io::Result<()> {
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(rc))
    }
}
