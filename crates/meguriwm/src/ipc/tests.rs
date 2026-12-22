//! The server over real sockets, against a backend standing in for the core.

use std::io::{self, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use meguri_core::{Command, Monitor, ReservedMap, WindowId, WorkspaceRef};
use meguri_ipc::{
    Client, ClientError, DispatchEffect, DispatchResult, ErrorCode, Event, InsetsDto, LineBuffer,
    MonitorDto, MonitorEvent, RectDto, ReserveAnchor, ReserveEntryDto, StateDto, WindowDto,
    WindowTitleEvent, WorkspaceActiveEvent, WorkspaceDto, WorkspaceKind,
};
use serde_json::{Value, json};

use super::{Backend, IpcFeed, IpcSink, ServerHandle, spawn};

#[derive(Clone, Debug, PartialEq)]
enum Call {
    State(u64),
    Core {
        token: u64,
        command: Command,
        subject: Option<WindowId>,
        wait: bool,
    },
    Reserved(ReservedMap),
    Submap(u64, String),
    Reload,
    Notify(String, Option<u32>, Option<u64>, Option<i32>),
}

#[derive(Default)]
struct Shared {
    calls: Mutex<Vec<Call>>,
    sink: OnceLock<IpcSink>,
    /// Answer state requests and waited dispatches at once.
    auto: AtomicBool,
    starting: AtomicBool,
    seq: AtomicU64,
    state: Mutex<Option<StateDto>>,
    /// Whether the core was to build events when each state was asked for.
    subscribed_when_asked: Mutex<Vec<bool>>,
}

struct Mock(Arc<Shared>);

impl Mock {
    fn record(&self, call: Call) {
        self.0.calls.lock().unwrap().push(call);
    }
}

impl Backend for Mock {
    fn request_state(&self, token: u64) -> Result<(), (ErrorCode, String)> {
        if self.0.starting.load(Ordering::SeqCst) {
            return Err((ErrorCode::Starting, "not attached".into()));
        }
        self.record(Call::State(token));
        let sink = self.0.sink.get().unwrap();
        self.0
            .subscribed_when_asked
            .lock()
            .unwrap()
            .push(sink.has_subscribers());
        if self.0.auto.load(Ordering::SeqCst) {
            let seq = self.0.seq.load(Ordering::SeqCst);
            let state = self
                .0
                .state
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| state(seq, &[]));
            self.0.sink.get().unwrap().send(IpcFeed::StateReply {
                token,
                seq,
                ready: true,
                state,
            });
        }
        Ok(())
    }

    fn dispatch_core(
        &self,
        token: u64,
        command: Command,
        subject: Option<WindowId>,
        wait: bool,
    ) -> Result<(), (ErrorCode, String)> {
        self.record(Call::Core {
            token,
            command,
            subject,
            wait,
        });
        if wait && self.0.auto.load(Ordering::SeqCst) {
            let seq = self.0.seq.fetch_add(1, Ordering::SeqCst) + 1;
            self.0.sink.get().unwrap().send(IpcFeed::DispatchReply {
                token,
                seq,
                effect: DispatchEffect::Relayout,
                ok: true,
                error: None,
            });
        }
        Ok(())
    }

    fn set_reserved(&self, reserved: ReservedMap) {
        self.record(Call::Reserved(reserved));
    }

    /// Answers as the configuration does: the change first, then the reply.
    fn set_submap(&self, token: u64, name: String) -> Result<(), (ErrorCode, String)> {
        self.record(Call::Submap(token, name.clone()));
        if self.0.auto.load(Ordering::SeqCst) {
            let sink = self.0.sink.get().unwrap();
            let result = if name == "missing" {
                Err("no submap missing".into())
            } else {
                sink.send(IpcFeed::Submap(name));
                Ok(())
            };
            sink.send(IpcFeed::SubmapReply { token, result });
        }
        Ok(())
    }

    fn reload_config(&self) -> Result<(), (ErrorCode, String)> {
        self.record(Call::Reload);
        Ok(())
    }

    fn notify(
        &self,
        text: String,
        color: Option<u32>,
        duration_ms: Option<u64>,
        icon: Option<i32>,
    ) -> Result<(), (ErrorCode, String)> {
        self.record(Call::Notify(text, color, duration_ms, icon));
        Ok(())
    }
}

/// A directory of its own, removed with it.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("mgw-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Harness {
    path: PathBuf,
    shared: Arc<Shared>,
    handle: ServerHandle,
    /// Last: removed once the server is stopped.
    _dir: TempDir,
}

const WAIT: Duration = Duration::from_secs(3);

impl Harness {
    fn start(name: &str, auto: bool) -> Self {
        let dir = TempDir::new(name);
        let path = dir.0.join("ipc.sock");
        let shared = Arc::new(Shared::default());
        shared.auto.store(auto, Ordering::SeqCst);
        let handle = spawn(path.clone(), Box::new(Mock(shared.clone())), String::new()).unwrap();
        let _ = shared.sink.set(handle.sink());
        Self {
            path,
            shared,
            handle,
            _dir: dir,
        }
    }

    fn feed(&self, feed: IpcFeed) {
        self.handle.sink().send(feed);
    }

    fn client(&self) -> Client {
        let client = Client::connect_at(&self.path).unwrap();
        client.set_read_timeout(Some(WAIT)).unwrap();
        client
    }

    fn raw(&self) -> Raw {
        Raw::connect(&self.path)
    }

    fn calls(&self) -> Vec<Call> {
        self.shared.calls.lock().unwrap().clone()
    }

    /// Polls until a call matches.
    fn wait_call(&self, pred: impl Fn(&Call) -> bool) -> Call {
        let end = Instant::now() + WAIT;
        loop {
            if let Some(c) = self.calls().into_iter().find(&pred) {
                return c;
            }
            assert!(
                Instant::now() < end,
                "no matching call in {:?}",
                self.calls()
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn state_tokens(&self) -> Vec<u64> {
        self.calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::State(t) => Some(t),
                _ => None,
            })
            .collect()
    }

    fn last_reserved(&self) -> Option<ReservedMap> {
        self.calls().into_iter().rev().find_map(|c| match c {
            Call::Reserved(m) => Some(m),
            _ => None,
        })
    }

    /// Waits until the server has handled everything fed so far: the feed is
    /// drained before the socket that reported this request is read.
    fn sync(&self) {
        self.client().hello("sync", "0").unwrap();
    }
}

/// A connection without the blocking client, for pipelining and raw bytes.
struct Raw {
    stream: UnixStream,
    buf: LineBuffer,
}

impl Raw {
    fn connect(path: &std::path::Path) -> Self {
        let stream = UnixStream::connect(path).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        Self {
            stream,
            buf: LineBuffer::new(),
        }
    }

    fn send(&mut self, lines: &[Value]) {
        let mut bytes = Vec::new();
        for l in lines {
            bytes.extend(serde_json::to_vec(l).unwrap());
            bytes.push(b'\n');
        }
        self.stream.write_all(&bytes).unwrap();
    }

    fn try_recv(&mut self) -> io::Result<Value> {
        loop {
            if let Some(line) = self.buf.next_line().unwrap() {
                return Ok(serde_json::from_str(line).unwrap());
            }
            if self.buf.read_from(&mut self.stream)? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
    }

    fn recv(&mut self) -> Value {
        self.try_recv().unwrap()
    }

    fn quiet_for(&mut self, d: Duration) {
        self.stream.set_read_timeout(Some(d)).unwrap();
        let got = self.try_recv();
        assert!(
            matches!(&got, Err(e) if e.kind() == io::ErrorKind::WouldBlock),
            "{got:?}"
        );
        self.stream.set_read_timeout(Some(WAIT)).unwrap();
    }
}

fn monitor(uuid: &str, name: &str) -> MonitorDto {
    let r = RectDto {
        x: 0.0,
        y: 0.0,
        w: 1512.0,
        h: 982.0,
    };
    MonitorDto {
        uuid: uuid.into(),
        display_id: 1,
        index: 0,
        name: name.into(),
        primary: true,
        bounds: r,
        visible: r,
        effective_visible: r,
        os_reserved: InsetsDto::default(),
        ipc_reserved: InsetsDto::default(),
        clamped: false,
        scale: 2.0,
        current_space: 1,
        fullscreen_space: false,
        focused: true,
        shown: "1".into(),
        special: None,
        numbers: vec!["1".into()],
    }
}

fn window(id: u32) -> WindowDto {
    WindowDto {
        id,
        pid: 42,
        class: "com.example.app".into(),
        title: format!("w{id}"),
        frame: RectDto::default(),
        workspace: "1".into(),
        monitor: "M".into(),
        floating: false,
        pinned: false,
        mapped: true,
        offscreen: false,
        fullscreen: false,
        focused: id == 1,
        layout: None,
        group: None,
    }
}

fn state(seq: u64, monitors: &[&str]) -> StateDto {
    StateDto {
        ready: true,
        seq,
        monitors: monitors.iter().map(|u| monitor(u, u)).collect(),
        workspaces: vec![WorkspaceDto {
            id: "1".into(),
            kind: WorkspaceKind::Number,
            number: Some(1),
            name: "1".into(),
            monitor: monitors.first().map(|m| m.to_string()),
            shown: true,
            focused: true,
            window_count: 2,
            last_window: Some(1),
            tiled_layout: "dwindle".into(),
            group_count: 0,
        }],
        windows: vec![window(1), window(2)],
        focused_window: Some(1),
        focused_monitor: monitors.first().map(|m| m.to_string()),
        frontmost_app: None,
        submap: "core-does-not-know".into(),
    }
}

fn batch(items: Vec<(u64, Event)>) -> IpcFeed {
    IpcFeed::Batch {
        seq_from: items.first().unwrap().0,
        seq_to: items.last().unwrap().0,
        events: items,
    }
}

fn title(seq: u64, id: u32, title: impl Into<String>) -> IpcFeed {
    batch(vec![(
        seq,
        Event::WindowTitle(WindowTitleEvent {
            id,
            title: title.into(),
        }),
    )])
}

fn ws_active(seq: u64, ws: &str) -> IpcFeed {
    batch(vec![(
        seq,
        Event::WorkspaceActive(WorkspaceActiveEvent {
            workspace: ws.into(),
            monitor: "M".into(),
        }),
    )])
}

fn seqs(frame: &Value) -> Vec<u64> {
    frame["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["seq"].as_u64().unwrap())
        .collect()
}

fn server_error(r: Result<impl std::fmt::Debug, ClientError>) -> ErrorCode {
    match r {
        Err(ClientError::Server(e)) => e.code,
        other => panic!("{other:?}"),
    }
}

#[test]
fn hello_handshake_and_protocol_mismatch() {
    let h = Harness::start("hello", true);
    let mut c = h.client();
    let hello = c.hello("tester", "1.0").unwrap();
    assert_eq!(hello.protocol, 1);
    assert_eq!(hello.pid, std::process::id() as i32);
    assert!(!hello.ready);
    assert_eq!(hello.instance.len(), 36);
    assert_eq!(
        hello.capabilities,
        ["query", "dispatch", "subscribe", "reserve"]
    );
    assert_eq!(c.hello("x", "1").unwrap().instance, hello.instance);

    let mut raw = h.raw();
    raw.send(&[json!({"id": 1, "op": "hello", "protocol": 2})]);
    let r = raw.recv();
    assert_eq!(r["id"], 1);
    assert_eq!(r["error"]["code"], "unsupported_protocol");

    raw.send(&[json!({"id": 2, "op": "frobnicate"}), json!([1])]);
    assert_eq!(raw.recv()["error"]["code"], "unknown_op");
    let r = raw.recv();
    assert_eq!(r["id"], Value::Null);
    assert_eq!(r["error"]["code"], "invalid_json");
}

#[test]
fn queries_answer_every_shape_with_the_servers_submap() {
    let h = Harness::start("shapes", true);
    *h.shared.state.lock().unwrap() = Some(state(7, &["MON-A"]));
    h.shared.seq.store(7, Ordering::SeqCst);
    h.feed(IpcFeed::Submap("resize".into()));
    let mut c = h.client();
    let s = c.query_state().unwrap();
    assert_eq!(s.seq, 7);
    assert_eq!(s.submap, "resize");
    assert_eq!(s.windows.len(), 2);
    assert_eq!(c.query_monitors().unwrap().monitors[0].uuid, "MON-A");
    assert_eq!(c.query_workspaces().unwrap().workspaces[0].id, "1");
    assert_eq!(c.query_windows().unwrap().windows.len(), 2);
    let f = c.query_focused().unwrap();
    assert_eq!(f.window.unwrap().id, 1);
    assert_eq!(f.workspace.as_deref(), Some("1"));
    assert_eq!(f.monitor.as_deref(), Some("MON-A"));
    assert_eq!(f.submap, "resize");
    assert!(c.hello("x", "0").unwrap().ready);

    h.shared.starting.store(true, Ordering::SeqCst);
    assert_eq!(server_error(c.query_state()), ErrorCode::Starting);
}

#[test]
fn query_times_out_without_a_reply() {
    let h = Harness::start("timeout", false);
    let mut c = h.client();
    let started = Instant::now();
    assert_eq!(server_error(c.query_state()), ErrorCode::Timeout);
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(240), "{took:?}");
    assert!(took < Duration::from_millis(2500), "{took:?}");
    // The timed-out query does not block the next one.
    assert_eq!(server_error(c.query_windows()), ErrorCode::Timeout);
    assert_eq!(h.state_tokens().len(), 2);
}

#[test]
fn responses_keep_request_order() {
    let h = Harness::start("order", false);
    let mut raw = h.raw();
    raw.send(&[
        json!({"id": 1, "op": "query.state"}),
        json!({"id": 2, "op": "hello", "protocol": 1}),
        json!({"id": 3, "op": "query.reserves"}),
    ]);
    let token = match h.wait_call(|c| matches!(c, Call::State(_))) {
        Call::State(t) => t,
        _ => unreachable!(),
    };
    raw.quiet_for(Duration::from_millis(80));
    h.feed(IpcFeed::StateReply {
        token,
        seq: 3,
        ready: true,
        state: state(3, &[]),
    });
    assert_eq!(raw.recv()["id"], 1);
    assert_eq!(raw.recv()["id"], 2);
    assert_eq!(raw.recv()["id"], 3);
}

#[test]
fn concurrent_queries_share_one_request() {
    let h = Harness::start("coalesce", false);
    let mut raws: Vec<Raw> = (0..3).map(|_| h.raw()).collect();
    for (i, r) in raws.iter_mut().enumerate() {
        r.send(&[json!({"id": i, "op": "query.state"})]);
    }
    raws[0].send(&[json!({"id": 10, "op": "query.windows"})]);
    h.wait_call(|c| matches!(c, Call::State(_)));
    h.sync();
    let tokens = h.state_tokens();
    assert_eq!(tokens.len(), 1, "{tokens:?}");
    h.feed(IpcFeed::StateReply {
        token: tokens[0],
        seq: 5,
        ready: true,
        state: state(5, &[]),
    });
    for (i, r) in raws.iter_mut().enumerate() {
        let resp = r.recv();
        assert_eq!(resp["id"], i);
        assert_eq!(resp["data"]["seq"], 5);
    }
    assert_eq!(
        raws[0].recv()["data"]["windows"].as_array().unwrap().len(),
        2
    );

    // After a dispatch, a query waits for a fresh state instead of joining
    // the one in flight (read-your-writes).
    let mut a = h.raw();
    a.send(&[json!({"id": 1, "op": "query.state"})]);
    h.wait_call(|c| matches!(c, Call::State(t) if *t != tokens[0]));
    a.send(&[
        json!({"id": 2, "op": "dispatch", "name": "focus", "args": {"direction": "l"}}),
        json!({"id": 3, "op": "query.state"}),
    ]);
    h.sync();
    let tokens = h.state_tokens();
    assert_eq!(tokens.len(), 2);
    h.feed(IpcFeed::StateReply {
        token: tokens[1],
        seq: 6,
        ready: true,
        state: state(6, &[]),
    });
    assert_eq!(a.recv()["data"]["seq"], 6);
    assert_eq!(a.recv()["data"]["queued"], true);
    h.wait_call(|c| matches!(c, Call::State(t) if *t > tokens[1]));
    let tokens = h.state_tokens();
    assert_eq!(tokens.len(), 3);
    h.feed(IpcFeed::StateReply {
        token: tokens[2],
        seq: 8,
        ready: true,
        state: state(8, &[]),
    });
    assert_eq!(a.recv()["data"]["seq"], 8);
}

#[test]
fn subscribe_initial_state_is_atomic() {
    let h = Harness::start("subscribe", false);
    let mut raw = h.raw();
    raw.send(&[json!({
        "id": 1, "op": "subscribe", "events": ["workspace.*"], "initial_state": true
    })]);
    let token = match h.wait_call(|c| matches!(c, Call::State(_))) {
        Call::State(t) => t,
        _ => unreachable!(),
    };
    h.feed(ws_active(9, "2"));
    h.feed(ws_active(10, "3"));
    h.feed(title(11, 1, "filtered out"));
    h.feed(ws_active(11, "4"));
    h.feed(IpcFeed::StateReply {
        token,
        seq: 10,
        ready: true,
        state: state(10, &[]),
    });
    h.feed(ws_active(12, "5"));
    let resp = raw.recv();
    assert_eq!(resp["id"], 1);
    assert_eq!(resp["data"]["seq"], 10);
    assert_eq!(resp["data"]["state"]["seq"], 10);
    assert_eq!(resp["data"]["state"]["submap"], "");
    assert_eq!(seqs(&raw.recv()), [11]);
    assert_eq!(seqs(&raw.recv()), [12]);
    raw.quiet_for(Duration::from_millis(50));

    // System events reach every subscriber whatever its patterns.
    h.feed(IpcFeed::ConfigReloaded {
        ok: false,
        errors: vec!["x".into()],
    });
    h.feed(IpcFeed::Ready {
        seq: 13,
        state: state(13, &[]),
    });
    let reset = raw.recv();
    assert_eq!(reset["events"][0]["event"], "state.reset");
    assert_eq!(reset["events"][0]["data"]["seq"], 13);

    raw.send(&[json!({"id": 2, "op": "unsubscribe"})]);
    assert_eq!(raw.recv()["id"], 2);
    h.feed(ws_active(14, "6"));
    raw.quiet_for(Duration::from_millis(50));
}

#[test]
fn subscribe_before_ready_gets_state_reset() {
    let h = Harness::start("notready", false);
    let mut c = h.client();
    let client = std::thread::spawn(move || {
        let r = c.subscribe(&["*"], true).unwrap();
        (c, r)
    });
    let token = match h.wait_call(|c| matches!(c, Call::State(_))) {
        Call::State(t) => t,
        _ => unreachable!(),
    };
    let mut empty = state(0, &[]);
    empty.ready = false;
    empty.windows.clear();
    h.feed(IpcFeed::StateReply {
        token,
        seq: 0,
        ready: false,
        state: empty,
    });
    let (mut c, r) = client.join().unwrap();
    assert!(!r.ready);
    assert!(r.state.unwrap().windows.is_empty());
    h.feed(IpcFeed::Ready {
        seq: 4,
        state: state(4, &["MON-R"]),
    });
    let reset = c.read_event_batch().unwrap();
    let event = reset.events[0].decode().unwrap().unwrap();
    match event {
        meguri_ipc::Event::StateReset(s) => {
            assert!(s.ready);
            assert_eq!(s.windows.len(), 2);
        }
        other => panic!("{other:?}"),
    }
    assert!(c.hello("x", "0").unwrap().ready);
}

fn entry(monitor: &str, anchor: ReserveAnchor, top: f64) -> ReserveEntryDto {
    ReserveEntryDto {
        monitor: monitor.into(),
        anchor,
        insets: InsetsDto {
            top,
            ..Default::default()
        },
    }
}

#[test]
fn reserve_set_replaces_and_waits_for_unknown_monitors() {
    let h = Harness::start("reserve", true);
    h.feed(IpcFeed::Ready {
        seq: 1,
        state: state(1, &["RSV-MON-A"]),
    });
    let mut c = h.client();
    c.hello("bar", "0").unwrap();
    c.reserve_set(
        "top",
        0,
        vec![
            entry("rsv-mon-a", ReserveAnchor::Visible, 30.0),
            entry("RSV-MON-B", ReserveAnchor::Bounds, 10.0),
        ],
    )
    .unwrap();
    let a = Monitor::named("RSV-MON-A");
    let map = h.last_reserved().unwrap();
    assert_eq!(map.monitors.len(), 1);
    assert_eq!(map.of(a).visible.top, 30.0);

    h.feed(batch(vec![(
        2,
        Event::MonitorAdded(MonitorEvent {
            monitor: monitor("RSV-MON-B", "B"),
        }),
    )]));
    h.sync();
    let b = Monitor::named("RSV-MON-B");
    let map = h.last_reserved().unwrap();
    assert_eq!(map.of(b).bounds.top, 10.0);

    let owners = c.query_reserves().unwrap().reserves;
    assert_eq!(owners.len(), 1);
    assert_eq!(owners[0].client.as_deref(), Some("bar"));
    assert_eq!(owners[0].pid, Some(std::process::id() as i32));
    assert_eq!(owners[0].key, "top");

    // Same key: replaced, not merged.
    c.reserve_set("top", 0, vec![entry("*", ReserveAnchor::Visible, 5.0)])
        .unwrap();
    let map = h.last_reserved().unwrap();
    assert!(map.monitors.is_empty());
    assert_eq!(map.global.visible.top, 5.0);

    c.reserve_set("side", 0, vec![entry("*", ReserveAnchor::Bounds, 2.0)])
        .unwrap();
    c.reserve_clear(Some("top")).unwrap();
    let map = h.last_reserved().unwrap();
    assert_eq!(map.global.visible.top, 0.0);
    assert_eq!(map.global.bounds.top, 2.0);
    c.reserve_clear(None).unwrap();
    assert!(h.last_reserved().unwrap().is_empty());

    let bad = InsetsDto {
        top: f64::NAN,
        ..Default::default()
    };
    let mut raw = h.raw();
    raw.send(&[
        json!({"id": 1, "op": "reserve.set", "key": "k", "linger_ms": 4000, "entries": []}),
    ]);
    assert_eq!(raw.recv()["error"]["code"], "invalid_args");
    let e = c.reserve_set(
        "k",
        0,
        vec![ReserveEntryDto {
            monitor: "*".into(),
            anchor: ReserveAnchor::Visible,
            insets: bad,
        }],
    );
    // NaN does not survive JSON at all: the client fails to encode it, or
    // the server rejects it.
    assert!(e.is_err());
}

#[test]
fn disconnect_drops_reservations_without_linger() {
    let h = Harness::start("disconnect", true);
    let mut c = h.client();
    c.reserve_set("top", 0, vec![entry("*", ReserveAnchor::Visible, 30.0)])
        .unwrap();
    assert!(!h.last_reserved().unwrap().is_empty());
    drop(c);
    h.wait_call(|c| matches!(c, Call::Reserved(m) if m.is_empty()));
}

#[test]
fn linger_holds_then_releases_and_reconnect_takes_over() {
    let h = Harness::start("linger", true);
    let e = || vec![entry("*", ReserveAnchor::Visible, 30.0)];
    let mut c = h.client();
    c.reserve_set("bar", 1000, e()).unwrap();
    let dropped = Instant::now();
    drop(c);
    std::thread::sleep(Duration::from_millis(100));
    assert!(!h.last_reserved().unwrap().is_empty());
    assert_eq!(h.client().query_reserves().unwrap().reserves.len(), 1);
    h.wait_call(|c| matches!(c, Call::Reserved(m) if m.is_empty()));
    assert!(dropped.elapsed() >= Duration::from_millis(990));

    // A new connection taking the key before the linger ends keeps the
    // reservation in place throughout.
    let mut c = h.client();
    c.reserve_set("bar", 2000, e()).unwrap();
    let pushes = h.calls().len();
    drop(c);
    std::thread::sleep(Duration::from_millis(50));
    let mut d = h.client();
    d.hello("bar-2", "0").unwrap();
    d.reserve_set("bar", 0, e()).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    let later: Vec<_> = h.calls()[pushes..].to_vec();
    assert!(
        !later.iter().any(|c| matches!(c, Call::Reserved(_))),
        "{later:?}"
    );
    let owners = d.query_reserves().unwrap().reserves;
    assert_eq!(owners.len(), 1);
    assert_eq!(owners[0].client.as_deref(), Some("bar-2"));
}

#[test]
fn requests_sent_right_before_close_are_handled() {
    let h = Harness::start("eof", true);
    let mut c = h.client();
    c.reserve_set("bar", 3000, vec![entry("*", ReserveAnchor::Visible, 30.0)])
        .unwrap();
    let mut raw = h.raw();
    // A clear written on the holder's own socket, closed right after.
    let mut stream = c.stream().try_clone().unwrap();
    drop(c);
    stream
        .write_all(b"{\"id\":9,\"op\":\"reserve.clear\",\"key\":\"bar\"}\n")
        .unwrap();
    drop(stream);
    let started = Instant::now();
    h.wait_call(|c| matches!(c, Call::Reserved(m) if m.is_empty()));
    // Released by the clear, not by the 3 s linger.
    assert!(started.elapsed() < Duration::from_millis(2500));
    raw.send(&[json!({"id": 1, "op": "query.reserves"})]);
    assert_eq!(raw.recv()["data"]["reserves"], json!([]));
}

#[test]
fn a_slow_reader_is_resynced_without_holding_up_others() {
    let h = Harness::start("backpressure", true);
    let mut slow = h.raw();
    slow.send(&[json!({"id": 1, "op": "subscribe", "events": ["window.*"]})]);
    assert_eq!(slow.recv()["id"], 1);
    let mut fast = h.client();
    fast.subscribe(&["window.*"], false).unwrap();

    // Each its own window, so that none coalesce.
    let pad = "x".repeat(400);
    let mut seq = 0;
    for _ in 0..20 {
        for _ in 0..50 {
            seq += 1;
            h.feed(title(seq, seq as u32, pad.clone()));
        }
        // The healthy client keeps up with every round.
        let mut got = 0;
        while got < 50 {
            let b = fast.read_event_batch().unwrap();
            assert!(b.events.iter().all(|e| e.event == "window.title"));
            got += b.events.len();
        }
    }
    h.sync();
    let mut names = Vec::new();
    while let Ok(frame) = slow.try_recv() {
        for e in frame["events"].as_array().unwrap() {
            names.push(e["event"].as_str().unwrap().to_owned());
        }
        slow.stream
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
    }
    assert!(names.iter().any(|n| n == "ipc.resync"), "{}", names.len());
    assert!(names.len() < 1000);
}

#[test]
fn queued_titles_coalesce_per_window() {
    let h = Harness::start("titles", true);
    let mut slow = h.raw();
    slow.send(&[json!({"id": 1, "op": "subscribe", "events": ["window.title"]})]);
    assert_eq!(slow.recv()["id"], 1);
    // Fills the socket so that what follows stays queued.
    let big = "y".repeat(400 * 1024);
    h.feed(title(1, 9, big));
    for i in 0..500u64 {
        h.feed(title(2 + i, 7, format!("t{i}")));
    }
    h.feed(title(600, 8, "other"));
    h.sync();
    let mut titles = Vec::new();
    while titles.last().is_none_or(|(id, _)| *id != 8) {
        for e in slow.recv()["events"].as_array().unwrap() {
            assert_eq!(e["event"], "window.title");
            titles.push((
                e["data"]["id"].as_u64().unwrap(),
                e["data"]["title"].as_str().unwrap().len().min(8),
            ));
        }
    }
    let ids: Vec<_> = titles.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [9, 7, 8], "{titles:?}");
}

#[test]
fn dispatch_routes_and_reports_errors() {
    let h = Harness::start("dispatch", true);
    h.feed(IpcFeed::Ready {
        seq: 1,
        state: state(1, &["DSP-MON"]),
    });
    let mut c = h.client();
    assert_eq!(
        c.dispatch("focus", json!({"workspace": "2"}), false)
            .unwrap(),
        DispatchResult::queued()
    );
    assert!(matches!(
        h.wait_call(|c| matches!(c, Call::Core { .. })),
        Call::Core {
            command: Command::Workspace(WorkspaceRef::Number(2)),
            subject: None,
            wait: false,
            ..
        }
    ));
    match c
        .dispatch("window.move", json!({"workspace": "3", "id": 5}), true)
        .unwrap()
    {
        DispatchResult::Completed { effect, seq } => {
            assert_eq!(effect, DispatchEffect::Relayout);
            assert_eq!(seq, 1);
        }
        other => panic!("{other:?}"),
    }
    assert!(h.calls().iter().any(|c| matches!(
        c,
        Call::Core {
            command: Command::MoveToWorkspace {
                to: WorkspaceRef::Number(3),
                follow: true
            },
            subject: Some(WindowId(5)),
            wait: true,
            ..
        }
    )));
    c.dispatch("window.focus_id", json!({"id": 421}), false)
        .unwrap();
    c.dispatch("focus", json!({"monitor": "dsp-mon"}), false)
        .unwrap();
    assert_eq!(
        server_error(c.dispatch("focus", json!({"monitor": "UNPLUGGED"}), false)),
        ErrorCode::NotFound
    );
    assert_eq!(
        server_error(c.dispatch("focus", json!({"workspace": "0"}), false)),
        ErrorCode::InvalidArgs
    );
    assert_eq!(
        server_error(c.dispatch("focus", json!({"workspace": "42"}), false)),
        ErrorCode::Unavailable
    );
    assert_eq!(
        server_error(c.dispatch("nope", json!({}), false)),
        ErrorCode::InvalidArgs
    );
    c.dispatch("layout", json!({"msg": "move +col"}), false)
        .unwrap();
    assert!(matches!(
        h.wait_call(|c| matches!(
            c,
            Call::Core {
                command: Command::Layout(_),
                ..
            }
        )),
        Call::Core {
            command: Command::Layout(meguri_core::LayoutCommand::Scrolling(
                meguri_core::ScrollingCommand::Move(meguri_core::ScrollMoveArg::NextCol)
            )),
            subject: None,
            ..
        }
    ));
    c.dispatch("set_scrolling_offset", json!({"offset": -40}), false)
        .unwrap();
    assert!(matches!(
        h.wait_call(|c| matches!(
            c,
            Call::Core {
                command: Command::SetScrollingOffset(_),
                ..
            }
        )),
        Call::Core {
            command: Command::SetScrollingOffset(o),
            ..
        } if o.get() == -40.0
    ));
    assert_eq!(
        server_error(c.dispatch("layout", json!({"msg": "swapwithmaster"}), false)),
        ErrorCode::Unavailable
    );

    c.dispatch("submap", json!({"name": "reset"}), false)
        .unwrap();
    assert_eq!(
        server_error(c.dispatch("submap", json!({"name": "missing"}), false)),
        ErrorCode::NotFound
    );
    c.dispatch("reload_config", json!({}), false).unwrap();
    assert!(matches!(
        c.dispatch("notify", json!({"text": "hi", "duration_ms": 500}), true)
            .unwrap(),
        DispatchResult::Completed {
            effect: DispatchEffect::None,
            ..
        }
    ));
    let calls = h.calls();
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, Call::Submap(_, name) if name.is_empty()))
    );
    assert!(calls.contains(&Call::Reload));
    assert!(calls.contains(&Call::Notify("hi".into(), None, Some(500), None)));
    assert!(calls.iter().any(|c| matches!(
        c,
        Call::Core {
            command: Command::FocusWindow(WindowId(421)),
            ..
        }
    )));

    // A waited dispatch the core does not answer times out.
    h.shared.auto.store(false, Ordering::SeqCst);
    assert_eq!(
        server_error(c.dispatch("focus", json!({"direction": "r"}), true)),
        ErrorCode::Timeout
    );
    // One it answers with a failure carries the core's code.
    let mut raw = h.raw();
    raw.send(
        &[json!({"id": 1, "op": "dispatch", "name": "window.focus_id",
        "args": {"id": 3}, "wait": true})],
    );
    let token = match h.wait_call(|c| {
        matches!(
            c,
            Call::Core {
                command: Command::FocusWindow(WindowId(3)),
                ..
            }
        )
    }) {
        Call::Core { token, .. } => token,
        _ => unreachable!(),
    };
    h.feed(IpcFeed::DispatchReply {
        token,
        seq: 2,
        effect: DispatchEffect::None,
        ok: false,
        error: Some((ErrorCode::Unavailable, "minimized".into())),
    });
    assert_eq!(raw.recv()["error"]["code"], "unavailable");
}

#[test]
fn query_and_dispatch_are_rate_limited() {
    let h = Harness::start("rate", true);
    let mut raw = h.raw();
    let lines: Vec<Value> = (0..40)
        .map(|i| json!({"id": i, "op": "query.reserves"}))
        .collect();
    raw.send(&lines);
    let codes: Vec<_> = (0..40)
        .map(|_| raw.recv()["error"]["code"].as_str().map(str::to_owned))
        .collect();
    let limited = codes
        .iter()
        .filter(|c| c.as_deref() == Some("rate_limited"))
        .count();
    // 40 against a burst of 32: at most 8, fewer if it refilled meanwhile.
    assert!((1..=8).contains(&limited), "{codes:?}");
    // `hello` is not limited.
    raw.send(&[json!({"id": "h", "op": "hello", "protocol": 1})]);
    assert_eq!(raw.recv()["ok"], true);
}

#[test]
fn a_second_server_on_the_same_socket_fails() {
    let mut h = Harness::start("lock", true);
    let second = spawn(
        h.path.clone(),
        Box::new(Mock(Arc::new(Shared::default()))),
        String::new(),
    );
    let err = second.err().expect("the lock is held");
    assert!(err.contains("already running"), "{err}");
    // The first is untouched.
    h.client().hello("x", "0").unwrap();

    let mut c = h.client();
    c.subscribe(&["window.title"], false).unwrap();
    h.handle.shutdown();
    let b = c.read_event_batch().unwrap();
    assert_eq!(b.events[0].event, "wm.shutdown");
    assert!(!h.path.exists());
    // Once stopped, the socket can be bound again.
    let again = spawn(
        h.path.clone(),
        Box::new(Mock(Arc::new(Shared::default()))),
        String::new(),
    );
    assert!(again.is_ok());
}

/// Writes `bytes` from a thread of its own, so that the test can read while
/// the server is slow to take them (or stops reading).
fn write_behind(raw: &Raw, bytes: Vec<u8>) -> std::thread::JoinHandle<()> {
    let mut stream = raw.stream.try_clone().unwrap();
    std::thread::spawn(move || {
        for chunk in bytes.chunks(64 * 1024) {
            if stream.write_all(chunk).is_err() {
                return;
            }
        }
    })
}

fn closed(r: io::Result<Value>) -> bool {
    matches!(&r, Err(e) if matches!(
        e.kind(),
        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
    ))
}

#[test]
fn a_line_over_the_limit_is_invalid_json_and_disconnects() {
    let h = Harness::start("long-line", true);
    let mut raw = h.raw();
    let writer = write_behind(&raw, vec![b'x'; meguri_ipc::MAX_LINE_BYTES + 64 * 1024]);
    let r = raw.recv();
    assert_eq!(r["id"], Value::Null);
    assert_eq!(r["error"]["code"], "invalid_json");
    let next = raw.try_recv();
    assert!(closed(next), "disconnected");
    writer.join().unwrap();
    // The server is fine.
    h.client().hello("x", "0").unwrap();
}

#[test]
fn too_many_responses_outstanding_disconnect() {
    let h = Harness::start("slots", false);
    let mut raw = h.raw();
    // The query holds back every response behind it until it times out.
    let mut bytes = b"{\"id\":\"q\",\"op\":\"query.state\"}\n".to_vec();
    for i in 0..super::conn::MAX_SLOTS + 10 {
        bytes.extend(format!("{{\"id\":{i},\"op\":\"hello\",\"protocol\":1}}\n").as_bytes());
        // Lines that do not parse count the same.
        if i % 10 == 0 {
            bytes.extend(b"{nope\n");
        }
    }
    let writer = write_behind(&raw, bytes);
    assert_eq!(raw.recv()["error"]["code"], "timeout");
    let mut answered = 1;
    let last = loop {
        let r = raw.recv();
        answered += 1;
        if r["error"]["message"] == "too many requests outstanding" {
            break r;
        }
    };
    assert_eq!(answered, super::conn::MAX_SLOTS + 1, "{last}");
    assert!(
        closed(raw.try_recv()),
        "the rest is dropped and it is closed"
    );
    writer.join().unwrap();
}

/// A connection over a socket pair, the server's end non-blocking.
fn conn_pair() -> (super::conn::Conn, UnixStream) {
    let (ours, theirs) = UnixStream::pair().unwrap();
    ours.set_nonblocking(true).unwrap();
    theirs.set_nonblocking(true).unwrap();
    (super::conn::Conn::new(ours, None, Instant::now()), theirs)
}

fn encoded(seq: u64, len: usize) -> super::conn::Item {
    Arc::new(super::conn::Encoded {
        seq,
        name: "window.title".into(),
        title_of: None,
        json: vec![b'x'; len],
        from_core: true,
    })
}

#[test]
fn a_stall_is_time_without_progress() {
    use super::conn::{Flush, STALL};
    let (mut conn, mut peer) = conn_pair();
    for seq in 1..=12 {
        assert!(!conn.push_events(vec![encoded(seq, 60 * 1024)]));
    }
    let t0 = Instant::now();
    assert!(matches!(conn.flush(t0), Flush::Blocked));
    assert_eq!(conn.stalled_since, Some(t0));
    assert!(!conn.stalled(t0 + STALL / 2));
    assert!(conn.stalled(t0 + STALL), "dropped once full that long");
    // The peer reads a little: the socket took more, so the stall starts over.
    let mut buf = vec![0; 1024 * 1024];
    let mut read = 0;
    while let Ok(n) = io::Read::read(&mut peer, &mut buf) {
        if n == 0 {
            break;
        }
        read += n;
    }
    assert!(read > 0);
    let t1 = t0 + STALL / 2;
    assert!(matches!(conn.flush(t1), Flush::Blocked));
    assert_eq!(conn.stalled_since, Some(t1));
    assert!(!conn.stalled(t0 + STALL));
    assert!(conn.stalled(t1 + STALL));
}

#[test]
fn the_state_drops_only_the_cores_events_it_already_shows() {
    let mut queue = super::conn::EventQueue::default();
    let own = Arc::new(super::conn::Encoded {
        seq: 3,
        name: "config.reloaded".into(),
        title_of: None,
        json: b"{}".to_vec(),
        from_core: false,
    });
    queue.push(vec![encoded(2, 2), own, encoded(5, 2)]);
    queue.drop_through(4);
    let left: Vec<_> = queue.pop().unwrap().iter().map(|i| i.seq).collect();
    assert_eq!(left, [3, 5]);
}

#[test]
fn a_subscribe_that_cannot_start_takes_its_patterns_back() {
    let h = Harness::start("rollback", false);
    let mut raw = h.raw();
    raw.send(&[json!({"id": 1, "op": "subscribe", "events": ["window.title"]})]);
    assert_eq!(raw.recv()["ok"], true);
    raw.send(&[json!({
        "id": 2, "op": "subscribe", "events": ["window.title", "workspace.*"],
        "initial_state": true
    })]);
    assert_eq!(raw.recv()["error"]["code"], "timeout");
    h.feed(ws_active(1, "2"));
    raw.quiet_for(Duration::from_millis(80));
    h.feed(title(2, 1, "kept"));
    assert_eq!(seqs(&raw.recv()), [2], "what it had before stays");

    h.shared.starting.store(true, Ordering::SeqCst);
    raw.send(&[json!({
        "id": 3, "op": "subscribe", "events": ["workspace.*"], "initial_state": true
    })]);
    assert_eq!(raw.recv()["error"]["code"], "starting");
    h.feed(ws_active(3, "3"));
    raw.quiet_for(Duration::from_millis(80));

    // Patterns it already has do not count again towards the limit.
    let many: Vec<String> = (0..64).map(|i| format!("custom.e{i}")).collect();
    let mut c = h.client();
    c.subscribe(&many, false).unwrap();
    c.subscribe(&many, false).unwrap();
    assert_eq!(
        server_error(c.subscribe(&["custom.more"], false)),
        ErrorCode::InvalidArgs
    );
}

#[test]
fn submap_dispatches_wait_for_the_configuration() {
    let h = Harness::start("submap", true);
    let mut sub = h.client();
    sub.subscribe(&["keybinds.submap"], false).unwrap();
    let mut c = h.client();
    assert_eq!(
        c.dispatch("submap", json!({"name": "resize"}), false)
            .unwrap(),
        DispatchResult::queued()
    );
    // The change came before the answer: what is asked next has it.
    assert_eq!(c.query_state().unwrap().submap, "resize");
    let told = sub.read_event_batch().unwrap();
    assert_eq!(told.events[0].event, "keybinds.submap");
    assert_eq!(told.events[0].data["name"], "resize");
    assert!(matches!(
        c.dispatch("submap", json!({"name": "reset"}), true)
            .unwrap(),
        DispatchResult::Completed {
            effect: DispatchEffect::None,
            ..
        }
    ));
    assert_eq!(c.query_focused().unwrap().submap, "");
    assert_eq!(
        server_error(c.dispatch("submap", json!({"name": "missing"}), true)),
        ErrorCode::NotFound
    );

    // Unanswered, it times out, and a late answer goes nowhere.
    h.shared.auto.store(false, Ordering::SeqCst);
    let started = Instant::now();
    assert_eq!(
        server_error(c.dispatch("submap", json!({"name": "late"}), false)),
        ErrorCode::Timeout
    );
    assert!(started.elapsed() >= Duration::from_millis(240));
    let token = match h.wait_call(|c| matches!(c, Call::Submap(_, n) if n == "late")) {
        Call::Submap(t, _) => t,
        _ => unreachable!(),
    };
    h.feed(IpcFeed::SubmapReply {
        token,
        result: Ok(()),
    });
    c.hello("x", "0").unwrap();
}

#[test]
fn config_reloaded_while_a_subscribe_waits_is_not_dropped_with_the_state() {
    let h = Harness::start("reload-held", false);
    let mut raw = h.raw();
    raw.send(&[json!({
        "id": 1, "op": "subscribe", "events": ["window.*", "config.reloaded"],
        "initial_state": true
    })]);
    let token = match h.wait_call(|c| matches!(c, Call::State(_))) {
        Call::State(t) => t,
        _ => unreachable!(),
    };
    h.feed(IpcFeed::ConfigReloaded {
        ok: false,
        errors: vec!["boom".into()],
    });
    h.feed(title(5, 1, "in the state"));
    h.feed(IpcFeed::StateReply {
        token,
        seq: 10,
        ready: true,
        state: state(10, &[]),
    });
    assert_eq!(raw.recv()["id"], 1);
    let frame = raw.recv();
    let events = frame["events"].as_array().unwrap();
    assert_eq!(events.len(), 1, "{frame}");
    assert_eq!(events[0]["event"], "config.reloaded");
    assert_eq!(events[0]["data"]["ok"], false);
    raw.quiet_for(Duration::from_millis(50));
}

#[test]
fn the_core_is_told_whether_anyone_subscribes() {
    let h = Harness::start("subscribers", true);
    let sink = h.handle.sink();
    assert!(!sink.has_subscribers());
    let mut c = h.client();
    c.hello("x", "0").unwrap();
    assert!(!sink.has_subscribers(), "connected is not subscribed");
    c.subscribe(&["window.*"], true).unwrap();
    assert_eq!(
        *h.shared.subscribed_when_asked.lock().unwrap(),
        [true],
        "set before the state was asked for"
    );
    assert!(sink.has_subscribers());
    c.unsubscribe(None).unwrap();
    let end = Instant::now() + WAIT;
    while sink.has_subscribers() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(2));
    }
    c.subscribe(&["window.*"], false).unwrap();
    assert!(sink.has_subscribers());
    drop(c);
    let end = Instant::now() + WAIT;
    while sink.has_subscribers() {
        assert!(Instant::now() < end, "a closed connection does not count");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn an_event_too_large_for_a_line_is_told_as_a_resync() {
    let h = Harness::start("too-large", true);
    let mut c = h.client();
    c.subscribe(&["window.title"], false).unwrap();
    h.feed(title(1, 1, "z".repeat(meguri_ipc::MAX_LINE_BYTES)));
    h.feed(title(2, 1, "fits"));
    let b = c.read_event_batch().unwrap();
    assert_eq!(b.events[0].event, "ipc.resync");
    assert_eq!(b.events[0].data["reason"], "too_large");
    let b = c.read_event_batch().unwrap();
    assert_eq!(b.events[0].event, "window.title");
}

#[test]
fn past_the_connection_limit_clients_wait_until_one_closes() {
    let h = Harness::start("conns", true);
    let mut held: Vec<Raw> = (0..super::server::MAX_CONNS).map(|_| h.raw()).collect();
    for (i, r) in held.iter_mut().enumerate() {
        r.send(&[json!({"id": i, "op": "hello", "protocol": 1})]);
        assert_eq!(r.recv()["ok"], true);
    }
    // In the backlog, not served.
    let mut waiting = h.raw();
    waiting.send(&[json!({"id": "w", "op": "hello", "protocol": 1})]);
    waiting.quiet_for(Duration::from_millis(100));
    drop(held.pop());
    assert_eq!(waiting.recv()["id"], "w");
}
