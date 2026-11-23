//! The `kqueue` loop: accepts connections, answers requests, and fans the
//! core's feed out to subscribers.

use std::collections::HashMap;
use std::io;
use std::mem;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use meguri_core::ReservedMap;
use meguri_ipc::path::{remove_stale_socket, set_socket_permissions_0600, validate_sun_path};
use meguri_ipc::{
    CAPABILITIES, ConfigReloadedEvent, DispatchResult, ErrorCode, Event, EventItem, HelloResponse,
    MAX_LINE_BYTES, MonitorEvent, PROTOCOL_VERSION, QueryReservesDto, Request, RequestEnvelope,
    ResyncEvent, ShutdownEvent, SocketLock, StateDto, SubmapEvent, SubscribeResponseDto,
    WorkspaceKind, parse_request,
};
use serde_json::{Value, json};

use super::conn::{
    self, Conn, Encoded, Flush, Item, MAX_READ_PER_WAKE, Read, StateShape, Wait, error_line,
    ok_line_raw,
};
use super::dispatch::{self, Action, Context, KnownMonitor, SpecialNames};
use super::kq::{self, Filter, Kqueue, Waker};
use super::reserve::{self, Reserves};
use super::{Backend, IpcFeed, QUERY_WAIT, SocketGuard};
use crate::run::warn;

/// Any DTO as JSON. A macro because `serde` itself is not a dependency here.
macro_rules! to_value {
    ($v:expr) => {
        serde_json::to_value($v).expect("DTOs encode")
    };
}

/// The token of the listening socket; connections count from 1.
const LISTEN: usize = 0;
/// Patterns one connection may subscribe to.
const MAX_PATTERNS: usize = 64;
/// Longest `client` name kept from `hello`.
const MAX_CLIENT_NAME: usize = 128;
/// Connections served at once; past it, the listener is not watched until one
/// closes (new clients wait in the backlog).
pub const MAX_CONNS: usize = 64;
/// How soon accepting is tried again after it ran out of descriptors.
const ACCEPT_RETRY: Duration = Duration::from_millis(250);
/// At most one `accept` failure is logged this often.
const ACCEPT_WARN_EVERY: Duration = Duration::from_secs(10);

type Waiter = (u64, u64);

struct Inflight {
    token: u64,
    /// [`Server::epoch`] when it was asked: a reply may not answer a query sent
    /// after a later dispatch (read-your-writes, §5.2).
    epoch: u64,
    deadline: Instant,
    waiters: Vec<Waiter>,
}

pub struct Server {
    kq: Kqueue,
    listener: UnixListener,
    rx: Receiver<IpcFeed>,
    backend: Box<dyn Backend>,
    conns: HashMap<u64, Conn>,
    next_conn: u64,
    next_token: u64,
    instance: String,
    ready: bool,
    last_seq: u64,
    submap: String,
    monitors: Vec<KnownMonitor>,
    specials: SpecialNames,
    reserves: Reserves,
    pushed: ReservedMap,
    inflight: Option<Inflight>,
    /// Waiting for the query after `inflight`.
    queued: Vec<Waiter>,
    /// Bumped by every command sent to the core.
    epoch: u64,
    dispatches: HashMap<u64, Waiter>,
    /// `submap` dispatches waiting for the configuration's answer.
    submaps: HashMap<u64, Waiter>,
    /// Shared with the core's sink: whether any connection subscribes or is
    /// about to.
    subscribed: Arc<AtomicBool>,
    /// The listener is watched; not while at [`MAX_CONNS`] or out of
    /// descriptors.
    listening: bool,
    /// When to try accepting again while not listening.
    accept_retry: Option<Instant>,
    accept_warned: Option<Instant>,
    /// The reservations changed: told to the core once per wakeup.
    reserved_dirty: bool,
    socket: PathBuf,
    socket_ino: (u64, u64),
}

enum Flow {
    Continue,
    Stop,
}

impl Server {
    /// The server, and what holds its lock and remembers its socket; the lock
    /// must outlive the server, which removes the socket as it finishes.
    pub fn bind(
        path: &Path,
        rx: Receiver<IpcFeed>,
        backend: Box<dyn Backend>,
        submap: String,
        subscribed: Arc<AtomicBool>,
    ) -> Result<(Self, SocketGuard), String> {
        validate_sun_path(path).map_err(|e| e.to_string())?;
        let lock = SocketLock::acquire(path).map_err(|e| e.to_string())?;
        remove_stale_socket(path).map_err(|e| e.to_string())?;
        let listener =
            UnixListener::bind(path).map_err(|e| format!("bind {}: {e}", path.display()))?;
        set_socket_permissions_0600(path).map_err(|e| e.to_string())?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("listener: {e}"))?;
        let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        let guard = SocketGuard::new(path, lock)?;
        let kq = Kqueue::new().map_err(|e| format!("kqueue: {e}"))?;
        kq.add_read(listener.as_raw_fd(), LISTEN)
            .map_err(|e| format!("kqueue: {e}"))?;
        let server = Self {
            kq,
            listener,
            rx,
            backend,
            conns: HashMap::new(),
            next_conn: 1,
            next_token: 1,
            instance: instance_id(),
            ready: false,
            last_seq: 0,
            submap,
            monitors: Vec::new(),
            specials: SpecialNames::default(),
            reserves: Reserves::default(),
            pushed: ReservedMap::default(),
            inflight: None,
            queued: Vec::new(),
            epoch: 0,
            dispatches: HashMap::new(),
            submaps: HashMap::new(),
            subscribed,
            listening: true,
            accept_retry: None,
            accept_warned: None,
            reserved_dirty: false,
            socket: path.to_owned(),
            socket_ino: (meta.dev(), meta.ino()),
        };
        Ok((server, guard))
    }

    pub fn waker(&self) -> Waker {
        self.kq.waker()
    }

    pub fn run(mut self) {
        loop {
            let now = Instant::now();
            let timeout = self
                .next_deadline()
                .map(|d| d.saturating_duration_since(now));
            let ready = match self.kq.wait(timeout) {
                Ok(ready) => ready,
                Err(e) => {
                    warn(format_args!("ipc: kevent: {e}"));
                    break;
                }
            };
            let now = Instant::now();
            // The feed first: a request read below was sent after anything
            // already in the FIFO when the kernel reported it.
            if let Flow::Stop = self.drain_feed(now) {
                break;
            }
            let mut dead = Vec::new();
            for r in ready {
                match (r.filter, r.token) {
                    (Filter::Wake, _) => {}
                    (Filter::Read, LISTEN) => self.accept(now),
                    (Filter::Read, id) => self.on_readable(id as u64, r.eof, now),
                    (Filter::Write, id) => {
                        if r.eof {
                            // What the peer sent before it went is still
                            // handled (a `reserve.clear` and a close).
                            self.on_readable(id as u64, true, now);
                            dead.push(id as u64);
                        }
                    }
                }
            }
            self.tick(now);
            self.flush_all(now, &mut dead);
            for id in dead {
                self.close(id, now);
            }
            self.resume_accept(now);
            self.flush_reserved();
            self.refresh_subscribed();
        }
        self.finish();
    }

    fn token(&mut self) -> u64 {
        let t = self.next_token;
        self.next_token += 1;
        t
    }

    fn next_deadline(&self) -> Option<Instant> {
        let conns = self.conns.values().filter_map(Conn::next_deadline);
        conns
            .chain(self.inflight.as_ref().map(|f| f.deadline))
            .chain(self.reserves.next_expiry())
            .chain(self.accept_retry)
            .min()
    }

    // --- connections -----------------------------------------------------

    fn accept(&mut self, now: Instant) {
        loop {
            if self.conns.len() >= MAX_CONNS {
                self.pause_accept(None);
                return;
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if kq::prepare_stream(&stream).is_err() {
                        continue;
                    }
                    let id = self.next_conn;
                    self.next_conn += 1;
                    if self.kq.add_read(stream.as_raw_fd(), id as usize).is_err() {
                        continue;
                    }
                    let pid = kq::peer_pid(&stream);
                    self.conns.insert(id, Conn::new(stream, pid, now));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                // The client went before it was accepted.
                Err(e) if e.kind() == io::ErrorKind::ConnectionAborted => {}
                Err(e) => {
                    self.warn_accept(&e, now);
                    // Out of descriptors: the listener stays readable and would
                    // spin, so it is not watched for a while.
                    if matches!(e.raw_os_error(), Some(libc::EMFILE | libc::ENFILE)) {
                        self.pause_accept(Some(now + ACCEPT_RETRY));
                    }
                    return;
                }
            }
        }
    }

    fn warn_accept(&mut self, e: &io::Error, now: Instant) {
        if self
            .accept_warned
            .is_none_or(|t| now >= t + ACCEPT_WARN_EVERY)
        {
            self.accept_warned = Some(now);
            warn(format_args!("ipc: accept: {e}"));
        }
    }

    /// Stops watching the listener: until `retry`, or until a connection
    /// closes.
    fn pause_accept(&mut self, retry: Option<Instant>) {
        if self.listening {
            self.listening = false;
            let _ = self.kq.remove_read(self.listener.as_raw_fd());
        }
        if retry.is_some() {
            self.accept_retry = retry;
        }
    }

    /// Watches the listener again once there is room, and a retry is due.
    fn resume_accept(&mut self, now: Instant) {
        if self.listening || self.conns.len() >= MAX_CONNS {
            return;
        }
        if self.accept_retry.is_some_and(|t| t > now) {
            return;
        }
        match self.kq.add_read(self.listener.as_raw_fd(), LISTEN) {
            Ok(()) => {
                self.listening = true;
                self.accept_retry = None;
            }
            Err(_) => self.accept_retry = Some(now + ACCEPT_RETRY),
        }
    }

    /// Reads a chunk at a time and handles the lines it completes, so that
    /// what is buffered stays within a line; at most [`MAX_READ_PER_WAKE`] per
    /// wakeup (the socket stays readable for the rest). On EV_EOF too, what is
    /// left is read first: a client may send `reserve.clear` and close at once.
    fn on_readable(&mut self, id: u64, eof_flag: bool, now: Instant) {
        let mut budget = MAX_READ_PER_WAKE;
        loop {
            let Some(conn) = self.conns.get_mut(&id) else {
                return;
            };
            if conn.read_closed {
                return;
            }
            let read = conn.read_chunk();
            self.handle_lines(id, now);
            let Some(conn) = self.conns.get_mut(&id) else {
                return;
            };
            let eof = match read {
                Read::Data(n) => {
                    budget = budget.saturating_sub(n);
                    false
                }
                Read::Empty => eof_flag,
                Read::Eof | Read::Failed => true,
            };
            if eof || conn.closing {
                conn.read_closed = true;
                let _ = self.kq.remove_read(conn.stream.as_raw_fd());
                return;
            }
            if matches!(read, Read::Empty) || budget == 0 {
                return;
            }
        }
    }

    /// Handles the complete lines buffered; once the connection is closing,
    /// the rest are dropped.
    fn handle_lines(&mut self, id: u64, now: Instant) {
        loop {
            let Some(conn) = self.conns.get_mut(&id) else {
                return;
            };
            if conn.closing {
                return;
            }
            let line = match conn.reader.next_line() {
                Ok(Some(line)) => line.to_owned(),
                Ok(None) => return,
                Err(e) => {
                    conn.fail(None, ErrorCode::InvalidJson, &e.to_string());
                    conn.closing = true;
                    return;
                }
            };
            self.handle(id, &line, now);
        }
    }

    fn flush_all(&mut self, now: Instant, dead: &mut Vec<u64>) {
        for (id, conn) in &mut self.conns {
            let fd = conn.stream.as_raw_fd();
            if conn.over_budget() {
                dead.push(*id);
                continue;
            }
            match conn.flush(now) {
                Flush::Idle => {
                    if conn.write_armed {
                        conn.write_armed = false;
                        let _ = self.kq.set_write(fd, *id as usize, false);
                    }
                    if conn.read_closed && conn.drained() {
                        dead.push(*id);
                    }
                }
                Flush::Blocked => {
                    if !conn.write_armed {
                        conn.write_armed = true;
                        if self.kq.set_write(fd, *id as usize, true).is_err() {
                            dead.push(*id);
                        }
                    }
                    if conn.stalled(now) {
                        dead.push(*id);
                    }
                }
                Flush::Dead => dead.push(*id),
            }
        }
    }

    fn close(&mut self, id: u64, now: Instant) {
        if self.conns.remove(&id).is_some() {
            self.dispatches.retain(|_, (conn, _)| *conn != id);
            self.submaps.retain(|_, (conn, _)| *conn != id);
            self.reserves.disconnect(id, now);
            self.push_reserved();
        }
    }

    fn tick(&mut self, now: Instant) {
        for conn in self.conns.values_mut() {
            for token in conn.expire(now) {
                self.dispatches.remove(&token);
                self.submaps.remove(&token);
            }
        }
        if self.inflight.as_ref().is_some_and(|f| f.deadline <= now) {
            let f = self.inflight.take().expect("checked");
            self.fail_waiters(
                &f.waiters,
                ErrorCode::Timeout,
                "the window manager did not answer in time",
            );
            self.issue_queued(now);
        }
        if self.reserves.expire(now) {
            self.push_reserved();
        }
    }

    fn finish(mut self) {
        for conn in self.conns.values_mut() {
            let _ = conn.flush(Instant::now());
        }
        super::remove_socket(&self.socket, self.socket_ino);
        super::forget_socket(&self.socket);
        self.conns.clear();
        // The lock is the handle's (or held until exit), released after this
        // thread is joined: no other server may bind before the socket is gone.
    }

    /// Tells the core whether to build events for anyone.
    fn refresh_subscribed(&self) {
        let any = self
            .conns
            .values()
            .any(|c| c.filter.is_active() || c.holds > 0);
        self.subscribed.store(any, Ordering::Release);
    }

    fn any_subscribed(&self) -> bool {
        self.conns.values().any(|c| c.filter.is_active())
    }

    // --- requests --------------------------------------------------------

    fn handle(&mut self, id: u64, line: &str, now: Instant) {
        let Some(conn) = self.conns.get_mut(&id) else {
            return;
        };
        // Before parsing: a flood of lines that do not parse is held to the
        // same bounds as requests that do.
        if conn.slots() >= conn::MAX_SLOTS {
            conn.fail(
                None,
                ErrorCode::RateLimited,
                "too many requests outstanding",
            );
            conn.closing = true;
            return;
        }
        let RequestEnvelope { id: rid, request } = match parse_request(line) {
            Ok(env) => env,
            Err(e) => {
                if !conn.bucket.take(now) {
                    conn.fail(e.id, ErrorCode::RateLimited, "request rate exceeded");
                    return;
                }
                conn.fail(e.id, e.code, &e.message);
                return;
            }
        };
        let limited = match &request {
            Request::QueryState
            | Request::QueryMonitors
            | Request::QueryWorkspaces
            | Request::QueryWindows
            | Request::QueryFocused
            | Request::QueryReserves
            | Request::Dispatch(_)
            | Request::ReserveSet(_)
            | Request::ReserveClear(_) => true,
            Request::Subscribe(sub) => sub.initial_state,
            _ => false,
        };
        if limited && !conn.bucket.take(now) {
            conn.fail(Some(rid), ErrorCode::RateLimited, "request rate exceeded");
            return;
        }
        match request {
            Request::Hello(hello) => {
                if hello.protocol != PROTOCOL_VERSION {
                    conn.fail(
                        Some(rid),
                        ErrorCode::UnsupportedProtocol,
                        &format!(
                            "protocol {} is not supported; this server speaks {PROTOCOL_VERSION}",
                            hello.protocol
                        ),
                    );
                    return;
                }
                conn.client = hello.client.map(|mut c| {
                    truncate(&mut c, MAX_CLIENT_NAME);
                    c
                });
                let data = HelloResponse {
                    protocol: PROTOCOL_VERSION,
                    instance: self.instance.clone(),
                    meguriwm_version: env!("CARGO_PKG_VERSION").into(),
                    pid: std::process::id() as i32,
                    ready: self.ready,
                    capabilities: CAPABILITIES.iter().map(|&c| c.to_owned()).collect(),
                };
                conn.ok(rid, to_value!(&data));
            }
            Request::QueryState => {
                self.query(id, rid, StateShape::State, now);
            }
            Request::QueryMonitors => {
                self.query(id, rid, StateShape::Monitors, now);
            }
            Request::QueryWorkspaces => {
                self.query(id, rid, StateShape::Workspaces, now);
            }
            Request::QueryWindows => {
                self.query(id, rid, StateShape::Windows, now);
            }
            Request::QueryFocused => {
                self.query(id, rid, StateShape::Focused, now);
            }
            Request::QueryReserves => {
                let data = QueryReservesDto {
                    reserves: self.reserves.owners(),
                };
                conn.ok(rid, to_value!(&data));
            }
            Request::Dispatch(d) => self.dispatch(id, rid, &d, now),
            Request::Subscribe(sub) => {
                let mut added: Vec<String> = Vec::new();
                for p in &sub.events {
                    if !conn.filter.patterns().contains(p) && !added.contains(p) {
                        added.push(p.clone());
                    }
                }
                if conn.filter.patterns().len() + added.len() > MAX_PATTERNS {
                    conn.fail(
                        Some(rid),
                        ErrorCode::InvalidArgs,
                        &format!("at most {MAX_PATTERNS} event patterns"),
                    );
                    return;
                }
                if let Err(e) = conn.filter.add_patterns(&added) {
                    conn.fail(Some(rid), ErrorCode::InvalidArgs, &e);
                    return;
                }
                // Before the state is asked for: the core builds the events
                // after it.
                self.subscribed.store(true, Ordering::Release);
                if sub.initial_state {
                    let slot = self.query(id, rid, StateShape::Subscribe, now);
                    if let Some(conn) = self.conns.get_mut(&id) {
                        match slot {
                            Some(slot) => conn.added_for(slot, added),
                            // Failed at once (the core is starting).
                            None => conn.roll_back(&added),
                        }
                    }
                } else {
                    let data = SubscribeResponseDto {
                        ready: self.ready,
                        seq: self.last_seq,
                        state: None,
                    };
                    conn.ok(rid, to_value!(&data));
                }
            }
            Request::Unsubscribe(u) => {
                match u.events {
                    Some(events) => conn.filter.remove_patterns(&events),
                    None => conn.filter.clear(),
                }
                if !conn.filter.is_active() {
                    conn.events.clear();
                    conn.held.clear();
                }
                conn.ok(rid, json!({}));
            }
            Request::ReserveSet(set) => {
                if let Err(e) = set.validate().and_then(|()| check_reserve(&set)) {
                    conn.fail(Some(rid), ErrorCode::InvalidArgs, &e);
                    return;
                }
                let (pid, client) = (conn.pid, conn.client.clone());
                match self
                    .reserves
                    .set(id, pid, client, set.key, set.linger_ms, set.entries)
                {
                    Ok(()) => conn.ok(rid, json!({})),
                    Err(e) => {
                        conn.fail(Some(rid), ErrorCode::InvalidArgs, &e);
                        return;
                    }
                }
                self.push_reserved();
            }
            Request::ReserveClear(clear) => {
                self.reserves.clear(id, clear.key.as_deref());
                conn.ok(rid, json!({}));
                self.push_reserved();
            }
        }
    }

    /// A `query.*` or `subscribe(initial_state)`: joins the state query in
    /// flight when no command went to the core since it was asked. The slot
    /// taken, if it still waits.
    fn query(
        &mut self,
        id: u64,
        rid: meguri_ipc::RequestId,
        shape: StateShape,
        now: Instant,
    ) -> Option<u64> {
        let conn = self.conns.get_mut(&id)?;
        let slot = conn.wait(rid, Wait::State(shape), now + QUERY_WAIT);
        let waiter = (id, slot);
        match &mut self.inflight {
            Some(f) if f.epoch == self.epoch => f.waiters.push(waiter),
            Some(_) => self.queued.push(waiter),
            None => self.issue(vec![waiter], now),
        }
        let conn = self.conns.get(&id)?;
        conn.waiting(slot).map(|_| slot)
    }

    fn issue(&mut self, waiters: Vec<Waiter>, now: Instant) {
        let token = self.token();
        match self.backend.request_state(token) {
            Ok(()) => {
                self.inflight = Some(Inflight {
                    token,
                    epoch: self.epoch,
                    deadline: now + QUERY_WAIT,
                    waiters,
                });
            }
            Err((code, message)) => self.fail_waiters(&waiters, code, &message),
        }
    }

    fn issue_queued(&mut self, now: Instant) {
        if self.inflight.is_none() && !self.queued.is_empty() {
            let waiters = mem::take(&mut self.queued);
            self.issue(waiters, now);
        }
    }

    fn fail_waiters(&mut self, waiters: &[Waiter], code: ErrorCode, message: &str) {
        for &(id, slot) in waiters {
            if let Some(conn) = self.conns.get_mut(&id)
                && let Some((rid, _)) = conn.waiting(slot)
            {
                let line = error_line(Some(rid.clone()), code, message);
                conn.fill_failed(slot, line, code);
            }
        }
    }

    fn dispatch(
        &mut self,
        id: u64,
        rid: meguri_ipc::RequestId,
        req: &meguri_ipc::DispatchRequest,
        now: Instant,
    ) {
        let action = dispatch::parse(
            req,
            &mut Context {
                monitors: &self.monitors,
                specials: &mut self.specials,
            },
        );
        let token = self.token();
        let done = match action {
            Err(failure) => Err(failure),
            Ok(Action::Core { command, subject }) => {
                match self
                    .backend
                    .dispatch_core(token, command, subject, req.wait)
                {
                    Ok(()) => {
                        self.epoch += 1;
                        if req.wait {
                            let conn = self.conns.get_mut(&id).expect("handling its request");
                            let slot = conn.wait(rid, Wait::Dispatch { token }, now + QUERY_WAIT);
                            self.dispatches.insert(token, (id, slot));
                            return;
                        }
                        Ok(())
                    }
                    Err(failure) => Err(failure),
                }
            }
            Ok(Action::Submap(name)) => match self.backend.set_submap(token, name) {
                Ok(()) => {
                    let conn = self.conns.get_mut(&id).expect("handling its request");
                    let wait = Wait::Submap {
                        token,
                        wait: req.wait,
                    };
                    let slot = conn.wait(rid, wait, now + QUERY_WAIT);
                    self.submaps.insert(token, (id, slot));
                    return;
                }
                Err(failure) => Err(failure),
            },
            Ok(Action::Reload) => self.backend.reload_config(),
            Ok(Action::Notify {
                text,
                color,
                duration_ms,
                icon,
            }) => self.backend.notify(text, color, duration_ms, icon),
        };
        let conn = self.conns.get_mut(&id).expect("handling its request");
        match done {
            Ok(()) if req.wait => conn.ok(
                rid,
                to_value!(&DispatchResult::Completed {
                    effect: meguri_ipc::DispatchEffect::None,
                    seq: self.last_seq,
                }),
            ),
            Ok(()) => conn.ok(rid, to_value!(&DispatchResult::queued())),
            Err((code, message)) => conn.fail(Some(rid), code, &message),
        }
    }

    // --- the feed --------------------------------------------------------

    fn drain_feed(&mut self, now: Instant) -> Flow {
        loop {
            match self.rx.try_recv() {
                Ok(feed) => {
                    if let Flow::Stop = self.on_feed(feed, now) {
                        return Flow::Stop;
                    }
                }
                Err(TryRecvError::Empty) => return Flow::Continue,
                Err(TryRecvError::Disconnected) => {
                    self.on_feed(IpcFeed::Shutdown, now);
                    return Flow::Stop;
                }
            }
        }
    }

    fn on_feed(&mut self, feed: IpcFeed, now: Instant) -> Flow {
        match feed {
            IpcFeed::Batch {
                seq_from: _,
                seq_to,
                events,
            } => {
                self.see_seq(seq_to);
                self.track_monitors(&events);
                if self.any_subscribed() {
                    let items: Vec<Item> = events
                        .iter()
                        .filter_map(|(seq, event)| self.encode_event(*seq, event, true))
                        .collect();
                    self.broadcast(&items);
                }
            }
            IpcFeed::StateReply {
                token,
                seq,
                ready,
                state,
            } => {
                self.see_seq(seq);
                self.ready |= ready;
                self.learn(&state);
                if self.inflight.as_ref().is_some_and(|f| f.token == token) {
                    let f = self.inflight.take().expect("checked");
                    self.answer(&f.waiters, seq, ready, &Arc::new(state));
                    self.issue_queued(now);
                }
            }
            IpcFeed::DispatchReply {
                token,
                seq,
                effect,
                ok,
                error,
            } => {
                self.see_seq(seq);
                if let Some((id, slot)) = self.dispatches.remove(&token)
                    && let Some(conn) = self.conns.get_mut(&id)
                    && let Some((rid, _)) = conn.waiting(slot)
                {
                    let rid = rid.clone();
                    if ok {
                        let data = to_value!(&DispatchResult::Completed { effect, seq });
                        let line =
                            ok_line_raw(&rid, &serde_json::to_vec(&data).expect("values encode"));
                        conn.fill(slot, line);
                    } else {
                        let (code, message) = error.unwrap_or((
                            ErrorCode::Unavailable,
                            "the command had no effect".into(),
                        ));
                        conn.fill_failed(slot, error_line(Some(rid), code, &message), code);
                    }
                }
            }
            IpcFeed::SubmapReply { token, result } => {
                let seq = self.last_seq;
                if let Some((id, slot)) = self.submaps.remove(&token)
                    && let Some(conn) = self.conns.get_mut(&id)
                    && let Some((rid, Wait::Submap { wait, .. })) = conn.waiting(slot)
                {
                    let rid = rid.clone();
                    match result {
                        Ok(()) => {
                            let data = if wait {
                                to_value!(&DispatchResult::Completed {
                                    effect: meguri_ipc::DispatchEffect::None,
                                    seq,
                                })
                            } else {
                                to_value!(&DispatchResult::queued())
                            };
                            let line = ok_line_raw(
                                &rid,
                                &serde_json::to_vec(&data).expect("values encode"),
                            );
                            conn.fill(slot, line);
                        }
                        Err(e) => {
                            let code = ErrorCode::NotFound;
                            conn.fill_failed(slot, error_line(Some(rid), code, &e), code);
                        }
                    }
                }
            }
            IpcFeed::Ready { seq, state } => {
                self.see_seq(seq);
                self.ready = true;
                self.learn(&state);
                if self.any_subscribed() {
                    let data = self.state_value(&state, seq, true);
                    let item = EventItem {
                        seq,
                        event: "state.reset".into(),
                        data,
                    };
                    if let Some(item) = self.encode_item(&item, true) {
                        self.broadcast(&[item]);
                    }
                }
            }
            IpcFeed::Submap(name) => {
                self.submap = name.clone();
                self.broadcast_event(&Event::KeybindsSubmap(SubmapEvent { name }));
            }
            IpcFeed::ConfigReloaded { ok, errors } => {
                self.broadcast_event(&Event::ConfigReloaded(ConfigReloadedEvent { ok, errors }));
            }
            IpcFeed::Shutdown => {
                self.broadcast_event(&Event::WmShutdown(ShutdownEvent {}));
                for conn in self.conns.values_mut() {
                    conn.fail_all(ErrorCode::ShuttingDown, "the window manager is quitting");
                }
                return Flow::Stop;
            }
        }
        Flow::Continue
    }

    fn see_seq(&mut self, seq: u64) {
        self.last_seq = self.last_seq.max(seq);
    }

    /// One of the server's own events, numbered as the last of the core's.
    fn broadcast_event(&mut self, event: &Event) {
        if self.any_subscribed()
            && let Some(item) = self.encode_event(self.last_seq, event, false)
        {
            self.broadcast(&[item]);
        }
    }

    fn encode_event(&self, seq: u64, event: &Event, from_core: bool) -> Option<Item> {
        let item = EventItem::new(seq, event).ok()?;
        self.encode_item(&item, from_core)
    }

    /// An event too large for a line is told as `ipc.resync`: the client
    /// knows to query again instead of missing it.
    fn encode_item(&self, item: &EventItem, from_core: bool) -> Option<Item> {
        let encoded = encode(item, from_core)?;
        if encoded.json.len() + conn::OVERHEAD < MAX_LINE_BYTES {
            return Some(encoded);
        }
        let resync = Event::IpcResync(ResyncEvent {
            reason: "too_large".into(),
            seq: item.seq,
        });
        let resync = EventItem::new(item.seq, &resync).ok()?;
        encode(&resync, false)
    }

    fn broadcast(&mut self, items: &[Item]) {
        if items.is_empty() {
            return;
        }
        let mut resync = None;
        for conn in self.conns.values_mut() {
            if !conn.filter.is_active() {
                continue;
            }
            let picked: Vec<Item> = items
                .iter()
                .filter(|i| conn.filter.matches(&i.name))
                .cloned()
                .collect();
            if !picked.is_empty() && conn.push_events(picked) {
                let item = resync.get_or_insert_with(|| {
                    let event = Event::IpcResync(ResyncEvent {
                        reason: "overflow".into(),
                        seq: self.last_seq,
                    });
                    EventItem::new(self.last_seq, &event)
                        .ok()
                        .and_then(|i| encode(&i, false))
                });
                if let Some(item) = item {
                    conn.push_events(vec![item.clone()]);
                }
            }
        }
    }

    /// Answers every waiter of one state reply, encoding each shape once.
    fn answer(&mut self, waiters: &[Waiter], seq: u64, ready: bool, state: &Arc<StateDto>) {
        let mut encoded: HashMap<StateShape, Vec<u8>> = HashMap::new();
        for &(id, slot) in waiters {
            let Some(conn) = self.conns.get(&id) else {
                continue;
            };
            let Some((rid, Wait::State(shape))) = conn.waiting(slot) else {
                continue;
            };
            let rid = rid.clone();
            let data = encoded.entry(shape).or_insert_with(|| {
                serde_json::to_vec(&self.shape_value(shape, seq, ready, state))
                    .expect("values encode")
            });
            let line = if data.len() + 64 > MAX_LINE_BYTES {
                error_line(
                    Some(rid),
                    ErrorCode::Unavailable,
                    "the state is larger than a line may be",
                )
            } else {
                ok_line_raw(&rid, data)
            };
            let conn = self.conns.get_mut(&id).expect("looked up above");
            if shape == StateShape::Subscribe {
                conn.held.drop_through(seq);
            }
            conn.fill(slot, line);
        }
    }

    /// `state` as `query.state` sends it: with the submap the server tracks.
    fn state_value(&self, state: &StateDto, seq: u64, ready: bool) -> Value {
        let mut v = to_value!(state);
        v["seq"] = json!(seq);
        v["ready"] = json!(ready);
        v["submap"] = json!(self.submap);
        v
    }

    fn shape_value(&self, shape: StateShape, seq: u64, ready: bool, s: &StateDto) -> Value {
        match shape {
            StateShape::State => self.state_value(s, seq, ready),
            StateShape::Monitors => json!({"ready": ready, "seq": seq, "monitors": s.monitors}),
            StateShape::Workspaces => {
                json!({"ready": ready, "seq": seq, "workspaces": s.workspaces})
            }
            StateShape::Windows => json!({"ready": ready, "seq": seq, "windows": s.windows}),
            StateShape::Focused => {
                let window = s
                    .focused_window
                    .and_then(|id| s.windows.iter().find(|w| w.id == id));
                let workspace = s.workspaces.iter().find(|w| w.focused).map(|w| &w.id);
                json!({
                    "ready": ready,
                    "seq": seq,
                    "window": window,
                    "monitor": s.focused_monitor,
                    "workspace": workspace,
                    "frontmost_app": s.frontmost_app,
                    "submap": self.submap,
                })
            }
            StateShape::Subscribe => json!({
                "ready": ready,
                "seq": seq,
                "state": self.state_value(s, seq, ready),
            }),
        }
    }

    // --- displays and reservations ----------------------------------------

    fn learn(&mut self, state: &StateDto) {
        self.monitors = state
            .monitors
            .iter()
            .map(|m| KnownMonitor {
                uuid: m.uuid.clone(),
                name: m.name.clone(),
            })
            .collect();
        for ws in &state.workspaces {
            if ws.kind == WorkspaceKind::Special {
                self.specials.learn(&ws.name);
            }
        }
        self.push_reserved();
    }

    fn track_monitors(&mut self, events: &[(u64, Event)]) {
        let mut changed = false;
        for (_, e) in events {
            match e {
                Event::MonitorAdded(MonitorEvent { monitor })
                | Event::MonitorChanged(MonitorEvent { monitor }) => {
                    match self.monitors.iter_mut().find(|m| m.uuid == monitor.uuid) {
                        Some(m) => m.name.clone_from(&monitor.name),
                        None => {
                            self.monitors.push(KnownMonitor {
                                uuid: monitor.uuid.clone(),
                                name: monitor.name.clone(),
                            });
                            changed = true;
                        }
                    }
                }
                Event::MonitorRemoved(MonitorEvent { monitor }) => {
                    let before = self.monitors.len();
                    self.monitors.retain(|m| m.uuid != monitor.uuid);
                    changed |= self.monitors.len() != before;
                }
                _ => {}
            }
        }
        if changed {
            self.push_reserved();
        }
    }

    /// The reservations may have changed: told once the wakeup is handled.
    fn push_reserved(&mut self) {
        self.reserved_dirty = true;
    }

    fn flush_reserved(&mut self) {
        if !mem::take(&mut self.reserved_dirty) {
            return;
        }
        let known: Vec<String> = self.monitors.iter().map(|m| m.uuid.clone()).collect();
        let map = self.reserves.synthesize(&known);
        if map != self.pushed {
            self.pushed = map.clone();
            self.backend.set_reserved(map);
        }
    }
}

fn check_reserve(set: &meguri_ipc::ReserveSetRequest) -> Result<(), String> {
    if set.key.is_empty() || set.key.len() > reserve::MAX_TEXT {
        return Err(format!("`key` must be 1 to {} bytes", reserve::MAX_TEXT));
    }
    if set.entries.len() > reserve::MAX_ENTRIES {
        return Err(format!("at most {} entries", reserve::MAX_ENTRIES));
    }
    if let Some(e) = set
        .entries
        .iter()
        .find(|e| e.monitor.is_empty() || e.monitor.len() > reserve::MAX_TEXT)
    {
        return Err(format!("invalid monitor {:?}", e.monitor));
    }
    Ok(())
}

fn encode(item: &EventItem, from_core: bool) -> Option<Item> {
    let json = serde_json::to_vec(item).ok()?;
    let title_of = (item.event == "window.title")
        .then(|| item.data["id"].as_u64())
        .flatten()
        .map(|id| id as u32);
    Some(Arc::new(Encoded {
        seq: item.seq,
        name: item.event.clone(),
        title_of,
        json,
        from_core,
    }))
}

fn truncate(s: &mut String, max: usize) {
    if s.len() > max {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
}

/// A random identifier for this server's life, shaped like a UUID.
fn instance_id() -> String {
    let mut b = [0u8; 16];
    // SAFETY: `b` is writable for its length.
    unsafe { libc::arc4random_buf(b.as_mut_ptr().cast(), b.len()) };
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}
