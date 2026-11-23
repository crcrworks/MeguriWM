//! MeguriWM IPC client for the bar (`docs/design/bar.md` §2.2, §3.2, §7).
//!
//! One thread (`meguribar-ipc`) owns the socket and waits on a `kqueue` for
//! the socket, a wakeup pipe the bar writes to after queueing a
//! [`WmCommand`], and — while disconnected — the socket's parent directory,
//! so a starting `meguriwm` is picked up as soon as it binds instead of at
//! the next backoff tick.
//!
//! The thread keeps a [`WmState`] mirror and reports every change through the
//! `on_update` callback as a [`WmUpdate`] carrying a full snapshot.

mod state;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, VecDeque};
use std::ffi::CString;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use meguri_ipc::{
    DispatchRequest, EventBatch, HelloRequest, HelloResponse, LineBuffer, MAX_LINGER_MS,
    PROTOCOL_VERSION, Request, RequestEnvelope, RequestId, ReserveClearRequest, ReserveEntryDto,
    ReserveSetRequest, ResponseEnvelope, ServerMessage, StateDto, SubscribeRequest,
    SubscribeResponseDto, decode_data, encode_line_into, is_core_event, resolve_socket_path,
    validate_sun_path,
};
use serde_json::json;

pub use state::{BatchOutcome, WmState, empty_state};

use crate::model::{WmCommand, WmUpdate};

const CLIENT_NAME: &str = "meguribar";
/// Retry delay after a connect lost the race between `bind` and `listen`
/// of a socket that just appeared.
const LISTEN_RACE_RETRY: Duration = Duration::from_millis(50);
/// A peer that stops reading gets dropped rather than buffered forever.
const MAX_WRITE_BUFFER: usize = 8 * 1024 * 1024;

macro_rules! warn {
    ($($arg:tt)*) => { eprintln!("meguribar: ipc: {}", format_args!($($arg)*)) };
}

/// Timings of the reconnect loop.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tuning {
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
    /// How long `hello` and `subscribe` may take before the connection is
    /// dropped and retried.
    pub handshake_timeout: Duration,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            initial_backoff: Duration::from_millis(100),
            max_backoff: Duration::from_secs(2),
            handshake_timeout: Duration::from_secs(5),
        }
    }
}

/// Handle to the IPC thread. Dropping it shuts the thread down.
pub struct WmClient {
    tx: Sender<WmCommand>,
    waker: OwnedFd,
    thread: Option<JoinHandle<()>>,
}

impl WmClient {
    /// Starts the IPC thread. `socket_path` overrides the usual resolution
    /// (`MEGURIWM_SOCKET`, then the per-user default). MeguriWM need not be
    /// running: the thread keeps retrying and reports
    /// [`WmUpdate::Disconnected`] meanwhile.
    pub fn spawn(
        socket_path: Option<PathBuf>,
        on_update: impl Fn(WmUpdate) + Send + 'static,
    ) -> io::Result<Self> {
        Self::spawn_tuned(socket_path, Tuning::default(), on_update)
    }

    pub(crate) fn spawn_tuned(
        socket_path: Option<PathBuf>,
        tuning: Tuning,
        on_update: impl Fn(WmUpdate) + Send + 'static,
    ) -> io::Result<Self> {
        let path = resolve_socket_path(socket_path.as_deref());
        if let Err(err) = validate_sun_path(&path) {
            warn!("{err}");
        }
        let kq = Kqueue::new()?;
        let (wake_r, wake_w) = make_pipe()?;
        kq.change(
            wake_r.as_raw_fd() as usize,
            libc::EVFILT_READ,
            libc::EV_ADD,
            0,
        )?;
        let (tx, rx) = mpsc::channel();
        let worker = Worker {
            path,
            tuning,
            kq,
            wake_r,
            rx,
            on_update: Box::new(on_update),
            state: WmState::new(),
            reserves: BTreeMap::new(),
            peer: None,
            last_seq: 0,
            backoff: tuning.initial_backoff,
            disconnect_reported: false,
            exiting: false,
            dir_watch: None,
            failed_file: None,
        };
        let thread = std::thread::Builder::new()
            .name("meguribar-ipc".into())
            .spawn(move || worker.run())?;
        Ok(Self {
            tx,
            waker: wake_w,
            thread: Some(thread),
        })
    }

    /// Queues a command for the IPC thread. Never blocks.
    pub fn send(&self, cmd: WmCommand) {
        if self.tx.send(cmd).is_ok() {
            wake(&self.waker);
        }
    }

    /// Closes the connection and waits for the thread to exit.
    pub fn shutdown(self) {
        drop(self);
    }
}

impl Drop for WmClient {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = self.tx.send(WmCommand::Shutdown);
            wake(&self.waker);
            let _ = thread.join();
        }
    }
}

fn wake(fd: &OwnedFd) {
    // A full pipe already holds a pending wakeup, so `EAGAIN` is fine.
    let byte = 1u8;
    unsafe { libc::write(fd.as_raw_fd(), (&raw const byte).cast(), 1) };
}

// ---------------------------------------------------------------------------
// OS helpers
// ---------------------------------------------------------------------------

fn cvt(ret: libc::c_int) -> io::Result<libc::c_int> {
    if ret < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(ret)
    }
}

fn set_cloexec(fd: RawFd) -> io::Result<()> {
    let flags = cvt(unsafe { libc::fcntl(fd, libc::F_GETFD) })?;
    cvt(unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) })?;
    Ok(())
}

fn set_nonblock(fd: RawFd) -> io::Result<()> {
    let flags = cvt(unsafe { libc::fcntl(fd, libc::F_GETFL) })?;
    cvt(unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) })?;
    Ok(())
}

/// A pipe with both ends close-on-exec and non-blocking (Darwin has no `pipe2`).
fn make_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    cvt(unsafe { libc::pipe(fds.as_mut_ptr()) })?;
    let (r, w) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    for fd in [&r, &w] {
        set_cloexec(fd.as_raw_fd())?;
        set_nonblock(fd.as_raw_fd())?;
    }
    Ok((r, w))
}

fn drain_pipe(fd: &OwnedFd) {
    let mut buf = [0u8; 64];
    while unsafe { libc::read(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
}

/// Connects and prepares the socket: non-blocking, close-on-exec (set
/// explicitly rather than trusting std's default), and no `SIGPIPE`.
fn connect_socket(path: &Path) -> io::Result<UnixStream> {
    let stream = UnixStream::connect(path)?;
    let fd = stream.as_raw_fd();
    set_cloexec(fd)?;
    stream.set_nonblocking(true)?;
    let one: libc::c_int = 1;
    cvt(unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_NOSIGPIPE,
            (&raw const one).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    })?;
    Ok(stream)
}

fn open_event_only(dir: &Path) -> io::Result<OwnedFd> {
    let c = CString::new(dir.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let fd = cvt(unsafe { libc::open(c.as_ptr(), libc::O_EVTONLY | libc::O_CLOEXEC) })?;
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Identifies one socket file: a new `bind` gets a new change time even if
/// the inode number is reused.
type FileId = (u64, u64, i64, i64);

fn socket_file_id(path: &Path) -> Option<FileId> {
    std::fs::symlink_metadata(path)
        .ok()
        .map(|m| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()))
}

struct Kqueue(OwnedFd);

impl Kqueue {
    fn new() -> io::Result<Self> {
        let fd = cvt(unsafe { libc::kqueue() })?;
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        set_cloexec(fd.as_raw_fd())?;
        Ok(Self(fd))
    }

    fn change(&self, ident: usize, filter: i16, flags: u16, fflags: u32) -> io::Result<()> {
        let ev = libc::kevent {
            ident,
            filter,
            flags,
            fflags,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        cvt(unsafe {
            libc::kevent(
                self.0.as_raw_fd(),
                &ev,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        })?;
        Ok(())
    }

    /// Waits until `deadline` (forever for `None`). `EINTR` returns no events.
    fn wait(&self, out: &mut [libc::kevent], deadline: Option<Instant>) -> io::Result<usize> {
        let ts = deadline.map(|d| {
            let left = d.saturating_duration_since(Instant::now());
            libc::timespec {
                tv_sec: left.as_secs() as libc::time_t,
                tv_nsec: left.subsec_nanos() as libc::c_long,
            }
        });
        let n = unsafe {
            libc::kevent(
                self.0.as_raw_fd(),
                std::ptr::null(),
                0,
                out.as_mut_ptr(),
                out.len() as libc::c_int,
                ts.as_ref().map_or(std::ptr::null(), |t| t),
            )
        };
        match cvt(n) {
            Ok(n) => Ok(n as usize),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => Ok(0),
            Err(err) => Err(err),
        }
    }
}

fn empty_kevent() -> libc::kevent {
    libc::kevent {
        ident: 0,
        filter: 0,
        flags: 0,
        fflags: 0,
        data: 0,
        udata: std::ptr::null_mut(),
    }
}

// ---------------------------------------------------------------------------
// Connection
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct ReserveSpec {
    linger_ms: u32,
    entries: Vec<ReserveEntryDto>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    AwaitHello,
    AwaitSubscribe,
    Live,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    Hello,
    Subscribe,
    QueryState,
    Other(&'static str),
}

enum Wake {
    Exit,
    Appeared,
    Timeout,
}

/// Why a connection ends.
#[derive(Debug)]
enum Close {
    Peer(String),
    Exit,
}

struct Conn {
    stream: UnixStream,
    rbuf: LineBuffer,
    wbuf: Vec<u8>,
    wpos: usize,
    write_armed: bool,
    next_id: i64,
    inflight: VecDeque<(i64, Pending)>,
    phase: Phase,
    /// What this connection has told the server; reservations belong to a
    /// connection, so a new one starts empty.
    sent_reserves: BTreeMap<String, ReserveSpec>,
    resync_inflight: bool,
    handshake_deadline: Option<Instant>,
}

impl Conn {
    fn fd(&self) -> usize {
        self.stream.as_raw_fd() as usize
    }

    fn request(&mut self, request: Request, pending: Pending) {
        let id = self.next_id;
        self.next_id += 1;
        let envelope = RequestEnvelope::new(id, request);
        match encode_line_into(&mut self.wbuf, &envelope) {
            Ok(()) => self.inflight.push_back((id, pending)),
            Err(err) => warn!("cannot encode {}: {err}", envelope.request.op()),
        }
    }

    fn live(&mut self) -> Option<&mut Self> {
        (self.phase == Phase::Live).then_some(self)
    }

    /// Writes as much as the socket takes.
    fn flush(&mut self) -> Result<(), Close> {
        while self.wpos < self.wbuf.len() {
            match self.stream.write(&self.wbuf[self.wpos..]) {
                Ok(0) => return Err(Close::Peer("socket closed while writing".into())),
                Ok(n) => self.wpos += n,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(Close::Peer(format!("write: {err}"))),
            }
        }
        if self.wpos == self.wbuf.len() {
            self.wbuf.clear();
            self.wpos = 0;
        } else if self.wpos > self.wbuf.len() / 2 {
            self.wbuf.drain(..self.wpos);
            self.wpos = 0;
        }
        if self.wbuf.len() - self.wpos > MAX_WRITE_BUFFER {
            return Err(Close::Peer("server stopped reading".into()));
        }
        Ok(())
    }

    fn has_output(&self) -> bool {
        self.wpos < self.wbuf.len()
    }
}

// ---------------------------------------------------------------------------
// Worker
// ---------------------------------------------------------------------------

struct Worker {
    path: PathBuf,
    tuning: Tuning,
    kq: Kqueue,
    wake_r: OwnedFd,
    rx: Receiver<WmCommand>,
    on_update: Box<dyn Fn(WmUpdate) + Send>,
    state: WmState,
    /// Reservations the bar wants, sent on every connection.
    reserves: BTreeMap<String, ReserveSpec>,
    /// `(instance, pid)` of the last server that answered `hello`.
    peer: Option<(String, i32)>,
    /// Core events at or below this `seq` are already in [`Self::state`].
    last_seq: u64,
    backoff: Duration,
    disconnect_reported: bool,
    exiting: bool,
    dir_watch: Option<OwnedFd>,
    /// The socket file a connect last failed on, so directory noise does not
    /// retry a stale socket over and over.
    failed_file: Option<FileId>,
}

impl Worker {
    fn emit(&self, update: WmUpdate) {
        (self.on_update)(update);
    }

    fn run(mut self) {
        let mut delay = Duration::ZERO;
        // The socket file is new to us: the first attempt, or one the
        // directory watch just saw appear.
        let mut fresh = true;
        loop {
            if !delay.is_zero() {
                match self.wait_for_retry(delay) {
                    Wake::Exit => break,
                    Wake::Appeared => fresh = true,
                    Wake::Timeout => fresh = false,
                }
            }
            if self.exiting {
                break;
            }
            match connect_socket(&self.path) {
                Ok(stream) => {
                    self.failed_file = None;
                    self.dir_watch = None;
                    match self.serve(stream) {
                        Close::Exit => break,
                        Close::Peer(reason) => {
                            if !self.disconnect_reported {
                                warn!("disconnected: {reason}");
                            }
                        }
                    }
                    self.report_disconnect();
                    delay = self.next_backoff();
                }
                Err(err) => {
                    self.failed_file = socket_file_id(&self.path);
                    self.report_disconnect();
                    // A socket that just appeared may not be listening yet.
                    delay = if err.kind() == io::ErrorKind::ConnectionRefused && fresh {
                        LISTEN_RACE_RETRY
                    } else {
                        self.next_backoff()
                    };
                }
            }
        }
    }

    fn next_backoff(&mut self) -> Duration {
        let delay = self.backoff;
        self.backoff = (self.backoff * 2).min(self.tuning.max_backoff);
        delay
    }

    fn report_disconnect(&mut self) {
        if !self.disconnect_reported {
            self.disconnect_reported = true;
            self.emit(WmUpdate::Disconnected);
        }
    }

    fn ensure_dir_watch(&mut self) {
        if self.dir_watch.is_some() {
            return;
        }
        let Some(dir) = self.path.parent().filter(|d| !d.as_os_str().is_empty()) else {
            return;
        };
        let Ok(fd) = open_event_only(dir) else {
            return;
        };
        let fflags = libc::NOTE_WRITE
            | libc::NOTE_RENAME
            | libc::NOTE_EXTEND
            | libc::NOTE_ATTRIB
            | libc::NOTE_DELETE;
        match self.kq.change(
            fd.as_raw_fd() as usize,
            libc::EVFILT_VNODE,
            libc::EV_ADD | libc::EV_CLEAR,
            fflags,
        ) {
            Ok(()) => self.dir_watch = Some(fd),
            Err(err) => warn!("cannot watch {}: {err}", dir.display()),
        }
    }

    /// Sleeps up to `delay`, handling commands meanwhile, and returns early
    /// when a new socket file shows up.
    fn wait_for_retry(&mut self, delay: Duration) -> Wake {
        let deadline = Instant::now() + delay;
        let mut events = [empty_kevent(); 8];
        loop {
            self.ensure_dir_watch();
            let n = match self.kq.wait(&mut events, Some(deadline)) {
                Ok(n) => n,
                Err(err) => {
                    warn!("kevent: {err}");
                    std::thread::sleep(delay.min(self.tuning.max_backoff));
                    return if self.exiting {
                        Wake::Exit
                    } else {
                        Wake::Timeout
                    };
                }
            };
            let mut appeared = false;
            for ev in &events[..n] {
                if ev.ident == self.wake_r.as_raw_fd() as usize && ev.filter == libc::EVFILT_READ {
                    self.drain_commands(None);
                } else if ev.filter == libc::EVFILT_VNODE {
                    if ev.fflags & (libc::NOTE_DELETE | libc::NOTE_RENAME) != 0 {
                        // The directory itself went away or moved.
                        self.dir_watch = None;
                    }
                    match socket_file_id(&self.path) {
                        // Gone: whatever shows up next is new.
                        None => self.failed_file = None,
                        id => appeared |= id != self.failed_file,
                    }
                }
            }
            if self.exiting {
                return Wake::Exit;
            }
            if appeared {
                return Wake::Appeared;
            }
            if Instant::now() >= deadline {
                return Wake::Timeout;
            }
        }
    }

    fn drain_commands(&mut self, mut conn: Option<&mut Conn>) {
        drain_pipe(&self.wake_r);
        loop {
            match self.rx.try_recv() {
                Ok(cmd) => {
                    self.command(cmd, conn.as_deref_mut());
                    if self.exiting {
                        return;
                    }
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.exiting = true;
                    return;
                }
            }
        }
    }

    fn command(&mut self, cmd: WmCommand, conn: Option<&mut Conn>) {
        match cmd {
            WmCommand::SetReserves {
                key,
                linger_ms,
                entries,
            } => {
                let spec = ReserveSpec {
                    linger_ms: linger_ms.min(MAX_LINGER_MS),
                    entries,
                };
                if let Some(conn) = conn.and_then(Conn::live) {
                    send_reserve(conn, &key, &spec);
                }
                self.reserves.insert(key, spec);
            }
            WmCommand::ClearReserves { key } => {
                let live = conn.and_then(Conn::live);
                match key {
                    Some(key) => {
                        self.reserves.remove(&key);
                        if let Some(conn) = live
                            && conn.sent_reserves.remove(&key).is_some()
                        {
                            conn.request(
                                Request::ReserveClear(ReserveClearRequest { key: Some(key) }),
                                Pending::Other("reserve.clear"),
                            );
                        }
                    }
                    None => {
                        self.reserves.clear();
                        if let Some(conn) = live
                            && !conn.sent_reserves.is_empty()
                        {
                            conn.sent_reserves.clear();
                            conn.request(
                                Request::ReserveClear(ReserveClearRequest { key: None }),
                                Pending::Other("reserve.clear"),
                            );
                        }
                    }
                }
            }
            WmCommand::Dispatch { name, args } => {
                if let Some(conn) = conn {
                    dispatch(conn, name, args);
                }
            }
            WmCommand::Notify { title, body } => {
                if let Some(conn) = conn {
                    let text = format_notify_text(&title, &body);
                    dispatch(conn, "notify".into(), json!({"text": text}));
                }
            }
            WmCommand::Shutdown => self.exiting = true,
        }
    }

    fn serve(&mut self, stream: UnixStream) -> Close {
        let mut conn = Conn {
            stream,
            rbuf: LineBuffer::new(),
            wbuf: Vec::new(),
            wpos: 0,
            write_armed: false,
            next_id: 1,
            inflight: VecDeque::new(),
            phase: Phase::AwaitHello,
            sent_reserves: BTreeMap::new(),
            resync_inflight: false,
            handshake_deadline: Some(Instant::now() + self.tuning.handshake_timeout),
        };
        let fd = conn.fd();
        let registered = self
            .kq
            .change(fd, libc::EVFILT_READ, libc::EV_ADD, 0)
            .and_then(|()| {
                self.kq
                    .change(fd, libc::EVFILT_WRITE, libc::EV_ADD | libc::EV_DISABLE, 0)
            });
        if let Err(err) = registered {
            return Close::Peer(format!("kevent register: {err}"));
        }
        conn.request(
            Request::Hello(HelloRequest {
                protocol: PROTOCOL_VERSION,
                client: Some(CLIENT_NAME.into()),
                version: Some(env!("CARGO_PKG_VERSION").into()),
            }),
            Pending::Hello,
        );
        let close = match self.serve_loop(&mut conn) {
            Ok(()) => Close::Exit,
            Err(close) => close,
        };
        if matches!(close, Close::Exit) {
            // Best effort: whatever the socket takes right now.
            let _ = conn.flush();
        }
        close
    }

    fn serve_loop(&mut self, conn: &mut Conn) -> Result<(), Close> {
        let mut events = [empty_kevent(); 8];
        let fd = conn.fd();
        loop {
            conn.flush()?;
            let want_write = conn.has_output();
            if want_write != conn.write_armed {
                let flag = if want_write {
                    libc::EV_ENABLE
                } else {
                    libc::EV_DISABLE
                };
                self.kq
                    .change(fd, libc::EVFILT_WRITE, flag, 0)
                    .map_err(|e| Close::Peer(format!("kevent: {e}")))?;
                conn.write_armed = want_write;
            }
            let deadline = conn.handshake_deadline;
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return Err(Close::Peer("handshake timed out".into()));
            }
            let n = self
                .kq
                .wait(&mut events, deadline)
                .map_err(|e| Close::Peer(format!("kevent: {e}")))?;
            for ev in &events[..n] {
                if ev.ident == self.wake_r.as_raw_fd() as usize && ev.filter == libc::EVFILT_READ {
                    self.drain_commands(Some(conn));
                    if self.exiting {
                        return Ok(());
                    }
                } else if ev.ident == fd && ev.filter == libc::EVFILT_READ {
                    self.read(conn)?;
                }
                // EVFILT_WRITE needs nothing beyond the flush at the top.
            }
        }
    }

    fn read(&mut self, conn: &mut Conn) -> Result<(), Close> {
        loop {
            match conn.rbuf.read_from(&mut conn.stream) {
                Ok(0) => return Err(Close::Peer("server closed the connection".into())),
                Ok(_) => self.process_lines(conn)?,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(err) => return Err(Close::Peer(format!("read: {err}"))),
            }
        }
    }

    fn process_lines(&mut self, conn: &mut Conn) -> Result<(), Close> {
        loop {
            let msg = match conn.rbuf.next_line() {
                Ok(Some(line)) => serde_json::from_str::<ServerMessage>(line),
                Ok(None) => return Ok(()),
                Err(err) => return Err(Close::Peer(format!("framing: {err}"))),
            };
            match msg {
                Ok(ServerMessage::Response(resp)) => self.response(conn, resp)?,
                Ok(ServerMessage::Events(batch)) => self.events(conn, &batch),
                Err(err) => {
                    warn!("undecodable server line: {err}");
                    if conn.phase == Phase::Live {
                        request_resync(conn);
                    }
                }
            }
        }
    }

    fn response(&mut self, conn: &mut Conn, resp: ResponseEnvelope) -> Result<(), Close> {
        let Some((id, pending)) = conn.inflight.pop_front() else {
            warn!("response {:?} without a request", resp.id);
            return Ok(());
        };
        if resp
            .id
            .as_ref()
            .is_some_and(|got| *got != RequestId::Int(id))
        {
            warn!("response id {:?} does not match request {id}", resp.id);
        }
        let result = resp.into_result();
        match pending {
            Pending::Hello => {
                let hello = result
                    .map_err(|e| Close::Peer(format!("hello: {e}")))
                    .and_then(|data| {
                        decode_data::<HelloResponse>(data)
                            .map_err(|e| Close::Peer(format!("hello: {e}")))
                    })?;
                self.on_hello(conn, hello)
            }
            Pending::Subscribe => {
                let sub = result
                    .map_err(|e| Close::Peer(format!("subscribe: {e}")))
                    .and_then(|data| {
                        decode_data::<SubscribeResponseDto>(data)
                            .map_err(|e| Close::Peer(format!("subscribe: {e}")))
                    })?;
                self.on_subscribed(conn, sub);
                Ok(())
            }
            Pending::QueryState => {
                conn.resync_inflight = false;
                match result.map(decode_data::<StateDto>) {
                    Ok(Ok(state)) => {
                        let seq = state.seq;
                        self.reset_state(state, seq);
                    }
                    Ok(Err(err)) => warn!("query.state: {err}"),
                    Err(err) => warn!("query.state: {err}"),
                }
                Ok(())
            }
            Pending::Other(op) => {
                if let Err(err) = result {
                    warn!("{op}: {err}");
                }
                Ok(())
            }
        }
    }

    fn on_hello(&mut self, conn: &mut Conn, hello: HelloResponse) -> Result<(), Close> {
        if hello.protocol != PROTOCOL_VERSION {
            return Err(Close::Peer(format!(
                "server speaks protocol {}, not {PROTOCOL_VERSION}",
                hello.protocol
            )));
        }
        let identity = (hello.instance.clone(), hello.pid);
        if self.peer.as_ref() != Some(&identity) {
            // A different MeguriWM numbers its events from scratch.
            self.last_seq = 0;
            self.peer = Some(identity);
        }
        self.disconnect_reported = false;
        self.emit(WmUpdate::Connected {
            instance: hello.instance,
            pid: hello.pid,
        });
        conn.request(
            Request::Subscribe(SubscribeRequest {
                events: vec!["*".into()],
                initial_state: true,
            }),
            Pending::Subscribe,
        );
        conn.phase = Phase::AwaitSubscribe;
        conn.handshake_deadline = Some(Instant::now() + self.tuning.handshake_timeout);
        Ok(())
    }

    fn on_subscribed(&mut self, conn: &mut Conn, sub: SubscribeResponseDto) {
        let state = sub.state.unwrap_or_else(|| StateDto {
            ready: sub.ready,
            seq: sub.seq,
            ..empty_state()
        });
        self.reset_state(state, sub.seq);
        conn.phase = Phase::Live;
        conn.handshake_deadline = None;
        self.backoff = self.tuning.initial_backoff;
        // Reservations belong to a connection: a new one, even to the same
        // MeguriWM, has to claim them again.
        for (key, spec) in &self.reserves {
            send_reserve(conn, key, spec);
        }
    }

    fn reset_state(&mut self, state: StateDto, seq: u64) {
        self.state.reset(state);
        self.last_seq = seq;
        self.emit(WmUpdate::StateReset {
            seq,
            state: Box::new(self.state.snapshot()),
        });
    }

    fn events(&mut self, conn: &mut Conn, batch: &EventBatch) {
        if conn.phase != Phase::Live {
            return;
        }
        let last_seq = self.last_seq;
        let kept = batch.events.iter().filter(|item| {
            // A reset numbered as the event before it (an older MeguriWM)
            // still replaces the state: only older resets are stale.
            if item.event == "state.reset" {
                item.seq >= last_seq
            } else {
                !is_core_event(&item.event) || item.seq > last_seq
            }
        });
        let out = self.state.apply_items(kept);
        if let Some(seq) = out.max_core_seq {
            self.last_seq = self.last_seq.max(seq);
        }
        if out.state_reset {
            self.emit(WmUpdate::StateReset {
                seq: self.state.state().seq,
                state: Box::new(self.state.snapshot()),
            });
        } else if !out.event_names.is_empty() {
            self.emit(WmUpdate::Events {
                seq_to: batch.seq_to,
                state: Box::new(self.state.snapshot()),
                event_names: out.event_names,
            });
        }
        if let Some((ok, errors)) = out.config_reloaded {
            self.emit(WmUpdate::ConfigReloaded { ok, errors });
        }
        if out.needs_resync {
            request_resync(conn);
        }
    }
}

fn send_reserve(conn: &mut Conn, key: &str, spec: &ReserveSpec) {
    // Same value as last sent on this connection: sending it again would only
    // bounce back as `monitor.changed` (bar.md §3.2).
    if conn.sent_reserves.get(key) == Some(spec) {
        return;
    }
    conn.request(
        Request::ReserveSet(ReserveSetRequest {
            key: key.to_owned(),
            linger_ms: spec.linger_ms,
            entries: spec.entries.clone(),
        }),
        Pending::Other("reserve.set"),
    );
    conn.sent_reserves.insert(key.to_owned(), spec.clone());
}

fn dispatch(conn: &mut Conn, name: String, args: serde_json::Value) {
    conn.request(
        Request::Dispatch(DispatchRequest {
            name,
            args,
            wait: false,
        }),
        Pending::Other("dispatch"),
    );
}

/// At most one `query.state` in flight.
fn request_resync(conn: &mut Conn) {
    if !conn.resync_inflight {
        conn.resync_inflight = true;
        conn.request(Request::QueryState, Pending::QueryState);
    }
}

/// Formats `WmCommand::Notify` into MeguriWM's `notify` `text` argument,
/// capping length to the server's 4096-byte limit on a UTF-8 char boundary.
fn format_notify_text(title: &str, body: &str) -> String {
    const MAX_BYTES: usize = 4096;
    let mut text = match (title.is_empty(), body.is_empty()) {
        (true, _) => body.to_owned(),
        (_, true) => title.to_owned(),
        (false, false) => format!("{title}: {body}"),
    };
    if text.len() > MAX_BYTES {
        let mut end = MAX_BYTES;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}
