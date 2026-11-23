//! One client connection: what it sent, what it is owed, and what it is sent.
//!
//! Responses go out in request order: each request takes a [`Slot`] at the
//! back of `replies`, and a slot still waiting on the core holds back every
//! response behind it. Events do not wait behind responses; they sit in a
//! bounded [`EventQueue`] until the socket takes them, which is where slow
//! readers are coalesced and, past the bounds, resynced (§2-2).

use std::collections::VecDeque;
use std::io::{self, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use meguri_ipc::{
    ErrorCode, LineBuffer, MAX_LINE_BYTES, RequestId, ResponseEnvelope, SubscriptionFilter,
    encode_line,
};

/// Events queued per connection before they are dropped for `ipc.resync`.
pub const QUEUE_EVENTS: usize = 256;
pub const QUEUE_BYTES: usize = 1024 * 1024;
/// Bytes moved from the event queue to the socket buffer at a time; events past
/// it stay queued, where they can still be coalesced.
const CHUNK: usize = 64 * 1024;
/// Responses a connection may have outstanding.
pub const MAX_SLOTS: usize = 1024;
/// Bytes of responses a connection may leave unread before it is dropped,
/// counting those still queued behind a slot that waits.
const MAX_OUT: usize = 8 * 1024 * 1024;
/// Bytes read from one connection per wakeup, so that one client sending
/// without end cannot starve the others (the socket stays readable).
pub const MAX_READ_PER_WAKE: usize = 256 * 1024;

/// `query.*` / `dispatch` budget: a burst, then a steady rate.
const BURST: f64 = 32.0;
const RATE: f64 = 120.0;

/// One event, encoded once for every connection it goes to.
#[derive(Debug)]
pub struct Encoded {
    pub seq: u64,
    pub name: String,
    /// The window of a `window.title`, which only the latest value matters for.
    pub title_of: Option<u32>,
    pub json: Vec<u8>,
    /// Numbered by the core, so a state with that `seq` already shows it. The
    /// server's own events (`keybinds.submap`, `config.reloaded`, …) are not.
    pub from_core: bool,
}

pub type Item = Arc<Encoded>;

/// Events in the order they arrived; each `Vec` was one core batch.
#[derive(Default)]
pub struct EventQueue {
    batches: VecDeque<Vec<Item>>,
    events: usize,
    bytes: usize,
}

pub enum Pushed {
    Queued,
    /// The bounds were passed; everything queued was dropped.
    Overflowed,
}

impl EventQueue {
    pub fn is_empty(&self) -> bool {
        self.batches.is_empty()
    }

    /// Queues one batch, first dropping older `window.title`s of the same
    /// windows. Past the bounds, the whole queue is dropped and the caller
    /// queues an `ipc.resync` in its place.
    pub fn push(&mut self, batch: Vec<Item>) -> Pushed {
        if batch.is_empty() {
            return Pushed::Queued;
        }
        for item in &batch {
            if let Some(id) = item.title_of {
                self.remove(|old| old.title_of == Some(id));
            }
        }
        self.events += batch.len();
        self.bytes += batch.iter().map(|i| i.json.len()).sum::<usize>();
        self.batches.push_back(batch);
        if self.events > QUEUE_EVENTS || self.bytes > QUEUE_BYTES {
            self.clear();
            return Pushed::Overflowed;
        }
        Pushed::Queued
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Drops the core's events up to and including `seq` (they are in a state
    /// just sent); the server's own events are not in it, and stay.
    pub fn drop_through(&mut self, seq: u64) {
        self.remove(|item| item.from_core && item.seq <= seq);
    }

    fn remove(&mut self, mut drop: impl FnMut(&Encoded) -> bool) {
        let (mut events, mut bytes) = (0, 0);
        for batch in &mut self.batches {
            batch.retain(|item| !drop(item));
            events += batch.len();
            bytes += batch.iter().map(|i| i.json.len()).sum::<usize>();
        }
        self.batches.retain(|b| !b.is_empty());
        self.events = events;
        self.bytes = bytes;
    }

    pub fn pop(&mut self) -> Option<Vec<Item>> {
        let batch = self.batches.pop_front()?;
        self.events -= batch.len();
        self.bytes -= batch.iter().map(|i| i.json.len()).sum::<usize>();
        Some(batch)
    }

    pub fn append(&mut self, other: &mut Self) {
        while let Some(batch) = other.pop() {
            self.events += batch.len();
            self.bytes += batch.iter().map(|i| i.json.len()).sum::<usize>();
            self.batches.push_back(batch);
        }
    }
}

/// What a waiting slot waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    /// The coalesced state query, answered in one of these shapes.
    State(StateShape),
    /// A `dispatch` with `wait: true`.
    Dispatch { token: u64 },
    /// A `submap` dispatch, answered once the configuration has it; `wait` is
    /// the request's.
    Submap { token: u64, wait: bool },
}

impl Wait {
    /// The token the core or the configuration answers with.
    fn token(self) -> Option<u64> {
        match self {
            Self::Dispatch { token } | Self::Submap { token, .. } => Some(token),
            Self::State(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StateShape {
    State,
    Monitors,
    Workspaces,
    Windows,
    Focused,
    /// `subscribe` with `initial_state`: holds events back until it is sent.
    Subscribe,
}

pub enum Slot {
    Ready {
        line: Vec<u8>,
        /// A `subscribe` reply: events held for it may follow once it is out.
        releases_hold: bool,
    },
    Waiting {
        id: u64,
        request: RequestId,
        wait: Wait,
        deadline: Instant,
    },
}

/// A token bucket.
pub struct Bucket {
    tokens: f64,
    at: Instant,
}

impl Bucket {
    fn new(now: Instant) -> Self {
        Self {
            tokens: BURST,
            at: now,
        }
    }

    pub fn take(&mut self, now: Instant) -> bool {
        let dt = now.saturating_duration_since(self.at).as_secs_f64();
        self.at = now;
        self.tokens = (self.tokens + dt * RATE).min(BURST);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

pub struct Conn {
    pub stream: UnixStream,
    pub pid: Option<i32>,
    pub client: Option<String>,
    pub reader: LineBuffer,
    pub filter: SubscriptionFilter,
    pub bucket: Bucket,
    replies: VecDeque<Slot>,
    /// Bytes of the ready responses in `replies`.
    reply_bytes: usize,
    next_slot: u64,
    /// The patterns each `subscribe(initial_state)` still waiting added, taken
    /// back if it fails.
    added: Vec<(u64, Vec<String>)>,
    pub events: EventQueue,
    /// Events held while a `subscribe` with `initial_state` is unsent (§5.3).
    pub held: EventQueue,
    /// Unsent `subscribe` replies holding events.
    pub holds: usize,
    out: Vec<u8>,
    out_at: usize,
    pub write_armed: bool,
    /// Since when bytes have been waiting for the socket.
    pub stalled_since: Option<Instant>,
    /// The peer sent EOF: no more requests, but owed responses still go out.
    pub read_closed: bool,
    /// Close once what is owed has been written (a framing error).
    pub closing: bool,
}

pub enum Read {
    Data(usize),
    /// Nothing more for now.
    Empty,
    /// The peer is done sending.
    Eof,
    Failed,
}

pub enum Flush {
    /// Everything is written.
    Idle,
    /// The socket is full; watch it for room.
    Blocked,
    /// The connection is dead or misbehaving.
    Dead,
}

impl Conn {
    pub fn new(stream: UnixStream, pid: Option<i32>, now: Instant) -> Self {
        Self {
            stream,
            pid,
            client: None,
            reader: LineBuffer::new(),
            filter: SubscriptionFilter::new(),
            bucket: Bucket::new(now),
            replies: VecDeque::new(),
            reply_bytes: 0,
            next_slot: 1,
            added: Vec::new(),
            events: EventQueue::default(),
            held: EventQueue::default(),
            holds: 0,
            out: Vec::new(),
            out_at: 0,
            write_armed: false,
            stalled_since: None,
            read_closed: false,
            closing: false,
        }
    }

    pub fn slots(&self) -> usize {
        self.replies.len()
    }

    pub fn reply(&mut self, line: Vec<u8>) {
        self.reply_bytes += line.len();
        self.replies.push_back(Slot::Ready {
            line,
            releases_hold: false,
        });
    }

    pub fn ok(&mut self, id: RequestId, data: serde_json::Value) {
        let line = match encode_line(&ResponseEnvelope::success(id.clone(), data))
            .map_err(|e| e.to_string())
        {
            Ok(line) => line,
            Err(e) => error_line(Some(id), ErrorCode::Unavailable, &e),
        };
        self.reply(line);
    }

    pub fn fail(&mut self, id: Option<RequestId>, code: ErrorCode, message: &str) {
        self.reply(error_line(id, code, message));
    }

    /// Takes a slot to fill later; returns its id.
    pub fn wait(&mut self, request: RequestId, wait: Wait, deadline: Instant) -> u64 {
        let id = self.next_slot;
        self.next_slot += 1;
        if wait == Wait::State(StateShape::Subscribe) {
            self.holds += 1;
        }
        self.replies.push_back(Slot::Waiting {
            id,
            request,
            wait,
            deadline,
        });
        id
    }

    /// The waiting slot `slot`, if it still waits.
    pub fn waiting(&self, slot: u64) -> Option<(&RequestId, Wait)> {
        self.replies.iter().find_map(|s| match s {
            Slot::Waiting {
                id, request, wait, ..
            } if *id == slot => Some((request, *wait)),
            _ => None,
        })
    }

    /// Fills a waiting slot.
    pub fn fill(&mut self, slot: u64, line: Vec<u8>) {
        self.fill_slot(slot, line, false);
    }

    /// Fills a waiting slot with an error. A `subscribe(initial_state)` that
    /// could not start (the core is starting or did not answer) takes back
    /// the patterns it added.
    pub fn fill_failed(&mut self, slot: u64, line: Vec<u8>, code: ErrorCode) {
        self.fill_slot(
            slot,
            line,
            matches!(code, ErrorCode::Starting | ErrorCode::Timeout),
        );
    }

    fn fill_slot(&mut self, slot: u64, line: Vec<u8>, roll_back: bool) {
        let len = line.len();
        let Some(s) = self
            .replies
            .iter_mut()
            .find(|s| matches!(s, Slot::Waiting { id, .. } if *id == slot))
        else {
            return;
        };
        let Slot::Waiting { wait, .. } = s else {
            unreachable!()
        };
        let releases_hold = *wait == Wait::State(StateShape::Subscribe);
        *s = Slot::Ready {
            line,
            releases_hold,
        };
        self.reply_bytes += len;
        self.settle_added(slot, roll_back);
    }

    /// Forgets what `slot` added, or takes it back.
    fn settle_added(&mut self, slot: u64, roll_back: bool) {
        let Some(i) = self.added.iter().position(|(s, _)| *s == slot) else {
            return;
        };
        let (_, patterns) = self.added.swap_remove(i);
        if roll_back {
            self.roll_back(&patterns);
        }
    }

    /// Takes back patterns a failed `subscribe` added.
    pub fn roll_back(&mut self, patterns: &[String]) {
        self.filter.remove_patterns(patterns);
        if !self.filter.is_active() {
            self.events.clear();
            self.held.clear();
        }
    }

    /// The patterns `slot`, a `subscribe(initial_state)`, added.
    pub fn added_for(&mut self, slot: u64, patterns: Vec<String>) {
        if !patterns.is_empty() {
            self.added.push((slot, patterns));
        }
    }

    /// Fails every slot whose deadline passed; returns the dispatch and submap
    /// tokens freed.
    pub fn expire(&mut self, now: Instant) -> Vec<u64> {
        let mut tokens = Vec::new();
        let mut expired = Vec::new();
        for s in &mut self.replies {
            if let Slot::Waiting {
                id,
                request,
                wait,
                deadline,
            } = s
                && *deadline <= now
            {
                tokens.extend(wait.token());
                let releases_hold = *wait == Wait::State(StateShape::Subscribe);
                let line = error_line(
                    Some(request.clone()),
                    ErrorCode::Timeout,
                    "the window manager did not answer in time",
                );
                self.reply_bytes += line.len();
                expired.push(*id);
                *s = Slot::Ready {
                    line,
                    releases_hold,
                };
            }
        }
        for slot in expired {
            self.settle_added(slot, true);
        }
        tokens
    }

    /// Fails every waiting slot with `code`.
    pub fn fail_all(&mut self, code: ErrorCode, message: &str) {
        for s in &mut self.replies {
            if let Slot::Waiting { request, wait, .. } = s {
                let releases_hold = *wait == Wait::State(StateShape::Subscribe);
                let line = error_line(Some(request.clone()), code, message);
                self.reply_bytes += line.len();
                *s = Slot::Ready {
                    line,
                    releases_hold,
                };
            }
        }
        self.added.clear();
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        let waits = self.replies.iter().filter_map(|s| match s {
            Slot::Waiting { deadline, .. } => Some(*deadline),
            Slot::Ready { .. } => None,
        });
        waits.chain(self.stalled_since.map(|t| t + STALL)).min()
    }

    /// Queues events, held back while a `subscribe` reply is unsent. Returns
    /// whether the queue overflowed and wants an `ipc.resync`.
    pub fn push_events(&mut self, batch: Vec<Item>) -> bool {
        let queue = if self.holds > 0 {
            &mut self.held
        } else {
            &mut self.events
        };
        matches!(queue.push(batch), Pushed::Overflowed)
    }

    /// Whether everything owed is written.
    pub fn drained(&self) -> bool {
        self.out_at >= self.out.len() && self.replies.is_empty() && self.events.is_empty()
    }

    /// Moves what may go out into the socket buffer and writes as much as the
    /// socket takes.
    pub fn flush(&mut self, now: Instant) -> Flush {
        loop {
            if self.out_at >= self.out.len() {
                self.out.clear();
                self.out_at = 0;
                self.fill_out();
                if self.out.is_empty() {
                    self.stalled_since = None;
                    return Flush::Idle;
                }
            }
            match (&self.stream).write(&self.out[self.out_at..]) {
                Ok(0) => return Flush::Dead,
                Ok(n) => {
                    self.out_at += n;
                    // A stall is time without progress, not since the first
                    // time the socket was full.
                    self.stalled_since = None;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    self.stalled_since.get_or_insert(now);
                    return Flush::Blocked;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return Flush::Dead,
            }
        }
    }

    /// Whether the socket has been full for too long.
    pub fn stalled(&self, now: Instant) -> bool {
        self.stalled_since.is_some_and(|t| now >= t + STALL)
    }

    /// Whether more responses are unread or queued than a connection may have.
    pub fn over_budget(&self) -> bool {
        self.out.len() - self.out_at + self.reply_bytes > MAX_OUT
    }

    fn fill_out(&mut self) {
        while self.out.len() < CHUNK
            && let Some(Slot::Ready { .. }) = self.replies.front()
        {
            let Some(Slot::Ready {
                line,
                releases_hold,
            }) = self.replies.pop_front()
            else {
                unreachable!()
            };
            self.reply_bytes -= line.len();
            self.out.extend_from_slice(&line);
            if releases_hold {
                self.holds -= 1;
                if self.holds == 0 {
                    self.events.append(&mut self.held);
                }
            }
        }
        while self.out.len() < CHUNK
            && let Some(batch) = self.events.pop()
        {
            write_batch(&mut self.out, &batch);
        }
    }

    /// Reads once from the socket.
    pub fn read_chunk(&mut self) -> Read {
        let mut stream = &self.stream;
        match self.reader.read_from(&mut stream) {
            Ok(0) => Read::Eof,
            Ok(n) => Read::Data(n),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Read::Empty,
            // Reset by the peer: what it sent before is still handled.
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => Read::Eof,
            Err(_) => Read::Failed,
        }
    }
}

/// A connection whose socket stayed full this long is dropped.
pub const STALL: Duration = Duration::from_secs(5);

pub fn error_line(id: Option<RequestId>, code: ErrorCode, message: &str) -> Vec<u8> {
    encode_line(&ResponseEnvelope::failure(id, code, message)).expect("error responses encode")
}

/// `{"id":<id>,"ok":true,"data":<data>}\n` around data already encoded once
/// for every waiter.
pub fn ok_line_raw(id: &RequestId, data: &[u8]) -> Vec<u8> {
    let id = serde_json::to_vec(id).expect("ids encode");
    let mut line = Vec::with_capacity(data.len() + id.len() + 24);
    line.extend_from_slice(b"{\"id\":");
    line.extend_from_slice(&id);
    line.extend_from_slice(b",\"ok\":true,\"data\":");
    line.extend_from_slice(data);
    line.extend_from_slice(b"}\n");
    line
}

/// Writes one batch frame, split so that no line passes the line limit; an
/// event too large for a line on its own (the server replaces those with
/// `ipc.resync` before they get here) is left out.
/// Room a batch frame takes besides its events.
pub const OVERHEAD: usize = 96;

fn write_batch(out: &mut Vec<u8>, batch: &[Item]) {
    let mut start = 0;
    while start < batch.len() {
        let mut end = start;
        let mut len = OVERHEAD;
        while end < batch.len() && len + batch[end].json.len() < MAX_LINE_BYTES {
            len += batch[end].json.len() + 1;
            end += 1;
        }
        if end == start {
            start += 1;
            continue;
        }
        let items = &batch[start..end];
        out.extend_from_slice(
            format!(
                "{{\"seq_from\":{},\"seq_to\":{},\"events\":[",
                items[0].seq,
                items[items.len() - 1].seq
            )
            .as_bytes(),
        );
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                out.push(b',');
            }
            out.extend_from_slice(&item.json);
        }
        out.extend_from_slice(b"]}\n");
        start = end;
    }
}
