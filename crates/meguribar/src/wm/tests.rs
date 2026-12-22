use std::io::{BufRead, BufReader, Write as _};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use meguri_ipc::{
    AppActiveEvent, ConfigReloadedEvent, Event, EventBatch, EventItem, FrontmostAppDto,
    HelloResponse, InsetsDto, MonitorDto, MonitorEvent, MonitorFocusedEvent, RectDto, Request,
    RequestEnvelope, ReserveAnchor, ReserveEntryDto, ResponseEnvelope, ResyncEvent,
    SpecialActiveEvent, StateDto, SubmapEvent, SubscribeResponseDto, WindowActiveEvent, WindowDto,
    WindowEvent, WindowFloatEvent, WindowFullscreenEvent, WindowMinimizeEvent, WindowMoveEvent,
    WindowPinEvent, WindowTitleEvent, WorkspaceActiveEvent, WorkspaceDto, WorkspaceKind,
    WorkspacesChangedEvent,
};
use serde_json::json;

use super::*;

const WAIT: Duration = Duration::from_secs(3);

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn monitor(uuid: &str, index: u32, shown: &str) -> MonitorDto {
    let rect = RectDto {
        x: f64::from(index) * 1000.0,
        y: 0.0,
        w: 1000.0,
        h: 800.0,
    };
    MonitorDto {
        uuid: uuid.into(),
        display_id: index + 1,
        index,
        name: format!("Display {index}"),
        primary: index == 0,
        bounds: rect,
        visible: rect,
        effective_visible: rect,
        os_reserved: InsetsDto::default(),
        ipc_reserved: InsetsDto::default(),
        clamped: false,
        scale: 2.0,
        current_space: 1,
        fullscreen_space: false,
        focused: false,
        shown: shown.into(),
        special: None,
        numbers: vec![shown.into()],
    }
}

fn workspace(id: &str, monitor: &str) -> WorkspaceDto {
    let special = id.strip_prefix("special:");
    WorkspaceDto {
        id: id.into(),
        kind: if special.is_some() {
            WorkspaceKind::Special
        } else {
            WorkspaceKind::Number
        },
        number: id.parse().ok(),
        name: special.unwrap_or(id).into(),
        monitor: Some(monitor.into()),
        shown: false,
        focused: false,
        window_count: 0,
        last_window: None,
        tiled_layout: "dwindle".into(),
        group_count: 0,
    }
}

fn window(id: u32, ws: &str, monitor: &str) -> WindowDto {
    WindowDto {
        id,
        pid: 100,
        class: "fixture".into(),
        title: format!("win {id}"),
        frame: RectDto::default(),
        workspace: ws.into(),
        monitor: monitor.into(),
        floating: false,
        pinned: false,
        mapped: true,
        offscreen: false,
        fullscreen: false,
        focused: false,
        layout: None,
        group: None,
    }
}

/// Two monitors: A shows "1" and is focused, B shows "2".
fn sample_state(seq: u64) -> StateDto {
    let mut a = monitor("A", 0, "1");
    a.focused = true;
    let b = monitor("B", 1, "2");
    let mut ws1 = workspace("1", "A");
    ws1.shown = true;
    ws1.focused = true;
    let mut ws2 = workspace("2", "B");
    ws2.shown = true;
    let mut w1 = window(1, "1", "A");
    w1.focused = true;
    StateDto {
        ready: true,
        seq,
        monitors: vec![a, b],
        workspaces: vec![
            ws1,
            ws2,
            workspace("3", "A"),
            workspace("special:term", "A"),
        ],
        windows: vec![w1, window(2, "2", "B")],
        focused_window: Some(1),
        focused_monitor: Some("A".into()),
        frontmost_app: None,
        submap: String::new(),
    }
}

fn item(seq: u64, event: Event) -> EventItem {
    EventItem::new(seq, &event).unwrap()
}

fn batch(items: Vec<EventItem>) -> EventBatch {
    EventBatch::new(items).unwrap()
}

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A fresh directory under the temp dir, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("mgb-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn socket(&self) -> PathBuf {
        self.0.join("s.sock")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Server {
    listener: UnixListener,
}

impl Server {
    fn bind(path: &Path) -> Self {
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path).unwrap();
        listener.set_nonblocking(true).unwrap();
        Self { listener }
    }

    fn accept(&self) -> Peer {
        let deadline = Instant::now() + WAIT;
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => return Peer::new(stream),
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "no client connected");
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(err) => panic!("accept: {err}"),
            }
        }
    }

    fn assert_no_connection(&self, within: Duration) {
        std::thread::sleep(within);
        assert!(self.listener.accept().is_err(), "unexpected connection");
    }
}

struct Peer {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Peer {
    fn new(stream: UnixStream) -> Self {
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        let writer = stream.try_clone().unwrap();
        Self {
            reader: BufReader::new(stream),
            writer,
        }
    }

    fn recv(&mut self) -> RequestEnvelope {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).expect("request in time");
        assert!(n > 0, "client closed the connection");
        meguri_ipc::parse_request(line.trim_end()).unwrap()
    }

    /// `None` when nothing arrives within `within`.
    fn try_recv(&mut self, within: Duration) -> Option<RequestEnvelope> {
        self.reader
            .get_ref()
            .set_read_timeout(Some(within))
            .unwrap();
        let mut line = String::new();
        let got = self.reader.read_line(&mut line);
        self.reader.get_ref().set_read_timeout(Some(WAIT)).unwrap();
        match got {
            Ok(n) if n > 0 => Some(meguri_ipc::parse_request(line.trim_end()).unwrap()),
            _ => None,
        }
    }

    fn send<T: serde::Serialize>(&mut self, value: &T) {
        let mut line = serde_json::to_vec(value).unwrap();
        line.push(b'\n');
        self.writer.write_all(&line).unwrap();
    }

    fn reply(&mut self, req: &RequestEnvelope, data: serde_json::Value) {
        self.send(&ResponseEnvelope::success(req.id.clone(), data));
    }

    /// Answers `hello` and `subscribe` as MeguriWM `instance` would.
    fn handshake(&mut self, instance: &str, pid: i32, state: &StateDto) {
        let hello = self.recv();
        let Request::Hello(h) = &hello.request else {
            panic!("expected hello, got {:?}", hello.request);
        };
        assert_eq!(h.protocol, PROTOCOL_VERSION);
        assert_eq!(h.client.as_deref(), Some("meguribar"));
        assert_eq!(h.version.as_deref(), Some(env!("CARGO_PKG_VERSION")));
        let data = HelloResponse {
            protocol: PROTOCOL_VERSION,
            instance: instance.into(),
            meguriwm_version: "0.1.0".into(),
            pid,
            ready: true,
            capabilities: vec![],
        };
        self.reply(&hello, serde_json::to_value(data).unwrap());

        let sub = self.recv();
        let Request::Subscribe(s) = &sub.request else {
            panic!("expected subscribe, got {:?}", sub.request);
        };
        assert_eq!(s.events, vec!["*".to_string()]);
        assert!(s.initial_state);
        let data = SubscribeResponseDto {
            ready: state.ready,
            seq: state.seq,
            state: Some(state.clone()),
        };
        self.reply(&sub, serde_json::to_value(data).unwrap());
    }
}

struct Harness {
    client: Option<WmClient>,
    updates: Receiver<WmUpdate>,
}

impl Harness {
    fn spawn(path: &Path, tuning: Tuning) -> Self {
        let (tx, updates) = mpsc::channel();
        let client = WmClient::spawn_tuned(Some(path.to_owned()), tuning, move |u| {
            let _ = tx.send(u);
        })
        .unwrap();
        Self {
            client: Some(client),
            updates,
        }
    }

    fn client(&self) -> &WmClient {
        self.client.as_ref().unwrap()
    }

    fn next(&self) -> WmUpdate {
        self.updates.recv_timeout(WAIT).expect("an update in time")
    }

    fn expect_connected(&self, instance: &str, pid: i32) {
        match self.next() {
            WmUpdate::Connected {
                instance: i,
                pid: p,
            } => {
                assert_eq!((i.as_str(), p), (instance, pid));
            }
            other => panic!("expected Connected, got {other:?}"),
        }
    }

    fn expect_reset(&self) -> (u64, StateDto) {
        match self.next() {
            WmUpdate::StateReset { seq, state } => (seq, *state),
            other => panic!("expected StateReset, got {other:?}"),
        }
    }
}

fn fast() -> Tuning {
    Tuning {
        initial_backoff: Duration::from_millis(20),
        max_backoff: Duration::from_millis(50),
        handshake_timeout: Duration::from_secs(3),
    }
}

/// Backoff so long that only the directory watch can reconnect in time.
fn slow() -> Tuning {
    Tuning {
        initial_backoff: Duration::from_secs(60),
        max_backoff: Duration::from_secs(60),
        handshake_timeout: Duration::from_secs(3),
    }
}

fn reserve_cmd(top: f64) -> WmCommand {
    WmCommand::SetReserves {
        key: "bar".into(),
        linger_ms: 500,
        entries: vec![ReserveEntryDto {
            monitor: "*".into(),
            anchor: ReserveAnchor::Visible,
            insets: InsetsDto {
                top,
                ..InsetsDto::default()
            },
        }],
    }
}

fn expect_reserve_set(req: &RequestEnvelope, top: f64) {
    let Request::ReserveSet(r) = &req.request else {
        panic!("expected reserve.set, got {:?}", req.request);
    };
    assert_eq!(r.key, "bar");
    assert_eq!(r.linger_ms, 500);
    assert_eq!(r.entries[0].insets.top, top);
}

// ---------------------------------------------------------------------------
// WmState
// ---------------------------------------------------------------------------

#[test]
fn monitor_events() {
    let mut st = WmState::new();
    st.reset(sample_state(1));

    let mut c = monitor("C", 2, "3");
    assert!(st.apply_event(&Event::MonitorAdded(MonitorEvent { monitor: c.clone() })));
    assert_eq!(st.state().monitors.len(), 3);
    assert_eq!(st.state().monitors[2].uuid, "C");
    // `3` lives on A in the fixture but C now shows it: shown follows the
    // workspace's own monitor, so it stays hidden.
    assert!(!st.state().workspaces[2].shown);

    c.scale = 1.0;
    assert!(st.apply_event(&Event::MonitorChanged(MonitorEvent { monitor: c.clone() })));
    assert_eq!(st.state().monitors[2].scale, 1.0);
    assert!(!st.apply_event(&Event::MonitorChanged(MonitorEvent { monitor: c.clone() })));

    assert!(st.apply_event(&Event::MonitorFocused(MonitorFocusedEvent {
        monitor: "B".into()
    })));
    let s = st.state();
    assert_eq!(s.focused_monitor.as_deref(), Some("B"));
    assert!(!s.monitors[0].focused && s.monitors[1].focused);
    assert!(
        !s.workspaces[0].focused,
        "1 is no longer on the focused monitor"
    );
    assert!(s.workspaces[1].focused, "2 is shown on B");

    assert!(st.apply_event(&Event::MonitorRemoved(MonitorEvent { monitor: c })));
    assert_eq!(st.state().monitors.len(), 2);
    let b = st.state().monitors[1].clone();
    assert!(st.apply_event(&Event::MonitorRemoved(MonitorEvent { monitor: b })));
    assert_eq!(st.state().focused_monitor, None);
}

#[test]
fn workspace_events() {
    let mut st = WmState::new();
    st.reset(sample_state(1));

    assert!(
        st.apply_event(&Event::WorkspaceActive(WorkspaceActiveEvent {
            workspace: "3".into(),
            monitor: "A".into(),
        }))
    );
    let s = st.state();
    assert_eq!(s.monitors[0].shown, "3");
    assert!(!s.workspaces[0].shown && !s.workspaces[0].focused);
    assert!(s.workspaces[2].shown && s.workspaces[2].focused);
    assert!(s.workspaces[1].shown && !s.workspaces[1].focused);

    assert!(
        st.apply_event(&Event::WorkspaceSpecialActive(SpecialActiveEvent {
            workspace: Some("special:term".into()),
            monitor: "A".into(),
        }))
    );
    let s = st.state();
    assert_eq!(s.monitors[0].special.as_deref(), Some("special:term"));
    assert!(s.workspaces[3].shown && s.workspaces[3].focused);
    assert!(s.workspaces[2].shown && !s.workspaces[2].focused, "covered");

    assert!(
        st.apply_event(&Event::WorkspaceSpecialActive(SpecialActiveEvent {
            workspace: None,
            monitor: "A".into(),
        }))
    );
    let s = st.state();
    assert_eq!(s.monitors[0].special, None);
    assert!(!s.workspaces[3].shown);
    assert!(s.workspaces[2].focused);

    // Unknown monitor: nothing to update.
    assert!(
        !st.apply_event(&Event::WorkspaceActive(WorkspaceActiveEvent {
            workspace: "1".into(),
            monitor: "Z".into(),
        }))
    );

    let replacement = vec![workspace("7", "A")];
    assert!(
        st.apply_event(&Event::WorkspaceChanged(WorkspacesChangedEvent {
            workspaces: replacement.clone(),
        }))
    );
    assert_eq!(st.state().workspaces, replacement);
    assert!(
        !st.apply_event(&Event::WorkspaceChanged(WorkspacesChangedEvent {
            workspaces: replacement,
        }))
    );
}

#[test]
fn window_events() {
    let mut st = WmState::new();
    st.reset(sample_state(1));

    assert!(st.apply_event(&Event::WindowOpen(WindowEvent {
        window: window(5, "1", "A"),
    })));
    assert!(st.apply_event(&Event::WindowOpen(WindowEvent {
        window: window(3, "1", "A"),
    })));
    let ids: Vec<u32> = st.state().windows.iter().map(|w| w.id).collect();
    assert_eq!(ids, [1, 2, 3, 5]);

    assert!(st.apply_event(&Event::WindowActive(WindowActiveEvent {
        window: Some(window(3, "1", "A")),
        reason: 0,
    })));
    let s = st.state();
    assert_eq!(s.focused_window, Some(3));
    let focused: Vec<u32> = s
        .windows
        .iter()
        .filter(|w| w.focused)
        .map(|w| w.id)
        .collect();
    assert_eq!(focused, [3]);

    // Focus on a window the mirror has not seen yet adds it.
    assert!(st.apply_event(&Event::WindowActive(WindowActiveEvent {
        window: Some(window(9, "2", "B")),
        reason: 1,
    })));
    assert_eq!(st.state().windows.last().unwrap().id, 9);
    assert!(st.state().windows.last().unwrap().focused);

    assert!(st.apply_event(&Event::WindowTitle(WindowTitleEvent {
        id: 9,
        title: "new".into(),
    })));
    assert!(!st.apply_event(&Event::WindowTitle(WindowTitleEvent {
        id: 9,
        title: "new".into(),
    })));
    assert!(!st.apply_event(&Event::WindowTitle(WindowTitleEvent {
        id: 404,
        title: "x".into(),
    })));

    assert!(
        st.apply_event(&Event::WindowMoveToWorkspace(WindowMoveEvent {
            id: 9,
            workspace: "3".into(),
            monitor: "A".into(),
        }))
    );
    assert!(st.apply_event(&Event::WindowMinimize(WindowMinimizeEvent {
        id: 9,
        minimized: true,
    })));
    assert!(st.apply_event(&Event::WindowFloat(WindowFloatEvent {
        id: 9,
        floating: true,
    })));
    assert!(st.apply_event(&Event::WindowPin(WindowPinEvent {
        id: 9,
        pinned: true,
    })));
    assert!(
        st.apply_event(&Event::WindowFullscreen(WindowFullscreenEvent {
            id: 9,
            fullscreen: true,
            monitor: "B".into(),
        }))
    );
    let w = st.state().windows.iter().find(|w| w.id == 9).unwrap();
    assert_eq!(w.title, "new");
    assert_eq!(w.workspace, "3");
    assert!(!w.mapped && w.floating && w.pinned && w.fullscreen);
    assert_eq!(w.monitor, "B");

    assert!(st.apply_event(&Event::WindowClose(WindowEvent {
        window: window(9, "3", "B"),
    })));
    assert_eq!(st.state().focused_window, None);
    assert!(st.state().windows.iter().all(|w| w.id != 9));

    // Nothing was focused any more, so clearing focus changes nothing.
    assert!(!st.apply_event(&Event::WindowActive(WindowActiveEvent {
        window: None,
        reason: 0,
    })));
    assert!(st.state().windows.iter().all(|w| !w.focused));
}

#[test]
fn app_submap_and_reset_events() {
    let mut st = WmState::new();
    assert!(!st.state().ready);
    let app = FrontmostAppDto {
        pid: 7,
        bundle_id: Some("com.example".into()),
        name: "Example".into(),
        managed: false,
    };
    assert!(st.apply_event(&Event::AppActive(AppActiveEvent {
        app: Some(app.clone())
    })));
    assert_eq!(st.state().frontmost_app, Some(app));
    assert!(st.apply_event(&Event::KeybindsSubmap(SubmapEvent {
        name: "resize".into()
    })));
    assert_eq!(st.state().submap, "resize");

    assert!(st.apply_event(&Event::StateReset(sample_state(9))));
    assert_eq!(st.snapshot(), sample_state(9));
    assert!(!st.apply_event(&Event::ConfigReloaded(ConfigReloadedEvent {
        ok: true,
        errors: vec![],
    })));
}

#[test]
fn apply_batch_reports_control_events() {
    let mut st = WmState::new();
    st.reset(sample_state(10));
    let b = batch(vec![
        item(
            11,
            Event::WorkspaceActive(WorkspaceActiveEvent {
                workspace: "3".into(),
                monitor: "A".into(),
            }),
        ),
        item(
            11,
            Event::ConfigReloaded(ConfigReloadedEvent {
                ok: false,
                errors: vec!["bad".into()],
            }),
        ),
        item(
            11,
            Event::IpcResync(ResyncEvent {
                reason: "overflow".into(),
                seq: 11,
            }),
        ),
        EventItem {
            seq: 11,
            event: "future.thing".into(),
            data: json!({}),
        },
    ]);
    let out = st.apply_batch(&b);
    assert_eq!(out.event_names, ["workspace.active", "future.thing"]);
    assert!(out.changed && out.needs_resync && !out.state_reset && !out.shutdown);
    assert_eq!(out.config_reloaded, Some((false, vec!["bad".to_string()])));
    assert_eq!(st.state().seq, 11);

    let out = st.apply_batch(&batch(vec![item(12, Event::StateReset(sample_state(12)))]));
    assert!(out.state_reset);
    assert_eq!(st.state().seq, 12);

    // A payload that does not decode leaves the mirror suspect.
    let out = st.apply_items(&[EventItem {
        seq: 13,
        event: "window.title".into(),
        data: json!({"id": "nope"}),
    }]);
    assert!(out.needs_resync);
}

// ---------------------------------------------------------------------------
// Worker
// ---------------------------------------------------------------------------

#[test]
fn handshake_then_events() {
    let dir = TempDir::new();
    let server = Server::bind(&dir.socket());
    let h = Harness::spawn(&dir.socket(), fast());
    let mut peer = server.accept();
    peer.handshake("inst-1", 42, &sample_state(100));

    h.expect_connected("inst-1", 42);
    let (seq, state) = h.expect_reset();
    assert_eq!(seq, 100);
    assert_eq!(state, sample_state(100));

    // seq 100 is already in the initial state; the submap (non-core) is kept
    // even at the same seq.
    peer.send(&batch(vec![
        item(
            100,
            Event::WindowTitle(WindowTitleEvent {
                id: 1,
                title: "stale".into(),
            }),
        ),
        item(
            100,
            Event::KeybindsSubmap(SubmapEvent {
                name: "resize".into(),
            }),
        ),
    ]));
    match h.next() {
        WmUpdate::Events {
            seq_to,
            state,
            event_names,
        } => {
            assert_eq!(seq_to, 100);
            assert_eq!(event_names, ["keybinds.submap"]);
            assert_eq!(state.submap, "resize");
            assert_eq!(state.windows[0].title, "win 1");
        }
        other => panic!("expected Events, got {other:?}"),
    }

    peer.send(&batch(vec![
        item(
            101,
            Event::WorkspaceActive(WorkspaceActiveEvent {
                workspace: "3".into(),
                monitor: "A".into(),
            }),
        ),
        item(
            102,
            Event::WindowActive(WindowActiveEvent {
                window: None,
                reason: 0,
            }),
        ),
    ]));
    match h.next() {
        WmUpdate::Events {
            seq_to,
            state,
            event_names,
        } => {
            assert_eq!(seq_to, 102);
            assert_eq!(event_names, ["workspace.active", "window.active"]);
            assert_eq!(state.monitors[0].shown, "3");
            assert_eq!(state.focused_window, None);
            assert_eq!(state.seq, 102);
        }
        other => panic!("expected Events, got {other:?}"),
    }

    peer.send(&batch(vec![item(
        102,
        Event::ConfigReloaded(ConfigReloadedEvent {
            ok: true,
            errors: vec![],
        }),
    )]));
    assert_eq!(
        h.next(),
        WmUpdate::ConfigReloaded {
            ok: true,
            errors: vec![]
        }
    );

    peer.send(&batch(vec![item(
        103,
        Event::StateReset(sample_state(103)),
    )]));
    let (seq, state) = h.expect_reset();
    assert_eq!((seq, state), (103, sample_state(103)));

    // Commands go out as requests.
    h.client().send(WmCommand::Dispatch {
        name: "focus".into(),
        args: json!({"workspace": "2"}),
    });
    let req = peer.recv();
    let Request::Dispatch(d) = &req.request else {
        panic!("expected dispatch, got {:?}", req.request);
    };
    assert_eq!(
        (d.name.as_str(), &d.args, d.wait),
        ("focus", &json!({"workspace": "2"}), false)
    );
    peer.reply(&req, json!({"queued": true}));

    h.client().send(WmCommand::Notify {
        title: "t".into(),
        body: "b".into(),
    });
    let req = peer.recv();
    let Request::Dispatch(d) = &req.request else {
        panic!("expected dispatch, got {:?}", req.request);
    };
    assert_eq!(d.name, "notify");
    assert_eq!(d.args, json!({"text": "t: b"}));
}

/// Connected to a MeguriWM still laying its windows out, the `state.reset` that
/// follows makes the state ready whether it is numbered after the subscribe
/// `seq` or (from an older server) as that same `seq`.
#[test]
fn state_reset_after_a_not_ready_subscribe_is_kept() {
    for reset_seq in [100, 101] {
        let dir = TempDir::new();
        let server = Server::bind(&dir.socket());
        let h = Harness::spawn(&dir.socket(), fast());
        let mut peer = server.accept();
        let mut starting = sample_state(100);
        starting.ready = false;
        peer.handshake("inst-1", 42, &starting);
        h.expect_connected("inst-1", 42);
        let (_, state) = h.expect_reset();
        assert!(!state.ready);

        peer.send(&batch(vec![item(
            reset_seq,
            Event::StateReset(sample_state(reset_seq)),
        )]));
        let (seq, state) = h.expect_reset();
        assert_eq!(seq, reset_seq);
        assert!(state.ready, "reset at seq {reset_seq}");
        assert_eq!(state, sample_state(reset_seq));

        // An older reset is still stale.
        peer.send(&batch(vec![item(
            reset_seq - 1,
            Event::StateReset(starting.clone()),
        )]));
        peer.send(&batch(vec![item(
            reset_seq,
            Event::KeybindsSubmap(SubmapEvent {
                name: "resize".into(),
            }),
        )]));
        match h.next() {
            WmUpdate::Events { state, .. } => {
                assert!(state.ready);
                assert_eq!(state.submap, "resize");
            }
            other => panic!("expected Events, got {other:?}"),
        }
    }
}

#[test]
fn reserves_are_deduplicated_and_resent_on_reconnect() {
    let dir = TempDir::new();
    let server = Server::bind(&dir.socket());
    let h = Harness::spawn(&dir.socket(), fast());

    // Wanted before any connection: sent once subscribed.
    h.client().send(reserve_cmd(36.0));
    let mut peer = server.accept();
    peer.handshake("inst-1", 1, &sample_state(1));
    h.expect_connected("inst-1", 1);
    h.expect_reset();
    let req = peer.recv();
    expect_reserve_set(&req, 36.0);
    peer.reply(&req, json!({}));

    // The same value again is not sent; the dispatch after it shows the
    // client already moved on.
    h.client().send(reserve_cmd(36.0));
    h.client().send(WmCommand::Dispatch {
        name: "marker".into(),
        args: json!({}),
    });
    let req = peer.recv();
    assert!(matches!(&req.request, Request::Dispatch(d) if d.name == "marker"));
    peer.reply(&req, json!({"queued": true}));

    // A new value is.
    h.client().send(reserve_cmd(40.0));
    let req = peer.recv();
    expect_reserve_set(&req, 40.0);
    peer.reply(&req, json!({}));

    // MeguriWM restarts: a new instance gets the reservation again.
    drop(peer);
    assert_eq!(h.next(), WmUpdate::Disconnected);
    let mut peer = server.accept();
    peer.handshake("inst-2", 2, &sample_state(1));
    h.expect_connected("inst-2", 2);
    h.expect_reset();
    let req = peer.recv();
    expect_reserve_set(&req, 40.0);
    peer.reply(&req, json!({}));

    // Clearing sends reserve.clear once; a second clear has nothing to do.
    h.client().send(WmCommand::ClearReserves {
        key: Some("bar".into()),
    });
    let req = peer.recv();
    assert!(matches!(&req.request, Request::ReserveClear(c) if c.key.as_deref() == Some("bar")));
    peer.reply(&req, json!({}));
    h.client().send(WmCommand::ClearReserves {
        key: Some("bar".into()),
    });
    assert!(peer.try_recv(Duration::from_millis(150)).is_none());

    // Cleared reservations are not resent after a reconnect.
    drop(peer);
    assert_eq!(h.next(), WmUpdate::Disconnected);
    let mut peer = server.accept();
    peer.handshake("inst-2", 2, &sample_state(1));
    h.expect_connected("inst-2", 2);
    h.expect_reset();
    assert!(peer.try_recv(Duration::from_millis(150)).is_none());
}

#[test]
fn same_instance_reconnect_resends_reserves() {
    let dir = TempDir::new();
    let server = Server::bind(&dir.socket());
    let h = Harness::spawn(&dir.socket(), fast());
    let mut peer = server.accept();
    peer.handshake("inst", 1, &sample_state(1));
    h.expect_connected("inst", 1);
    h.expect_reset();
    h.client().send(reserve_cmd(30.0));
    let req = peer.recv();
    expect_reserve_set(&req, 30.0);

    drop(peer);
    assert_eq!(h.next(), WmUpdate::Disconnected);
    let mut peer = server.accept();
    peer.handshake("inst", 1, &sample_state(1));
    h.expect_connected("inst", 1);
    h.expect_reset();
    expect_reserve_set(&peer.recv(), 30.0);
}

#[test]
fn directory_watch_reconnects_without_waiting_for_backoff() {
    let dir = TempDir::new();
    let h = Harness::spawn(&dir.socket(), slow());
    // Not running yet: reported once.
    assert_eq!(h.next(), WmUpdate::Disconnected);
    std::thread::sleep(Duration::from_millis(100));

    let started = Instant::now();
    let server = Server::bind(&dir.socket());
    let mut peer = server.accept();
    assert!(started.elapsed() < Duration::from_secs(2));
    peer.handshake("inst", 1, &sample_state(1));
    h.expect_connected("inst", 1);
    h.expect_reset();
    assert!(h.updates.try_recv().is_err(), "Disconnected only once");
}

#[test]
fn stale_socket_does_not_spin_on_directory_noise() {
    let dir = TempDir::new();
    // A socket file nobody listens on, as a crashed MeguriWM leaves it.
    drop(UnixListener::bind(dir.socket()).unwrap());
    let h = Harness::spawn(&dir.socket(), slow());
    assert_eq!(h.next(), WmUpdate::Disconnected);
    for i in 0..5 {
        std::fs::write(dir.0.join(format!("noise{i}")), b"x").unwrap();
    }
    std::thread::sleep(Duration::from_millis(200));
    // Replacing the socket is noticed right away.
    let server = Server::bind(&dir.socket());
    let mut peer = server.accept();
    peer.handshake("inst", 1, &sample_state(1));
    h.expect_connected("inst", 1);
}

#[test]
fn resync_queries_state_once() {
    let dir = TempDir::new();
    let server = Server::bind(&dir.socket());
    let h = Harness::spawn(&dir.socket(), fast());
    let mut peer = server.accept();
    peer.handshake("inst", 1, &sample_state(5));
    h.expect_connected("inst", 1);
    h.expect_reset();

    let resync = || {
        batch(vec![item(
            7,
            Event::IpcResync(ResyncEvent {
                reason: "overflow".into(),
                seq: 7,
            }),
        )])
    };
    peer.send(&resync());
    peer.send(&resync());
    let req = peer.recv();
    assert!(matches!(req.request, Request::QueryState));
    // Coalesced: the second resync waits for the answer to the first.
    assert!(peer.try_recv(Duration::from_millis(150)).is_none());

    let mut fresh = sample_state(9);
    fresh.submap = "after".into();
    peer.reply(&req, serde_json::to_value(&fresh).unwrap());
    let (seq, state) = h.expect_reset();
    assert_eq!(seq, 9);
    assert_eq!(state, fresh);

    // Core events the fresh state already holds are dropped.
    peer.send(&batch(vec![item(
        9,
        Event::WindowTitle(WindowTitleEvent {
            id: 1,
            title: "stale".into(),
        }),
    )]));
    peer.send(&batch(vec![item(
        10,
        Event::WindowTitle(WindowTitleEvent {
            id: 1,
            title: "fresh".into(),
        }),
    )]));
    match h.next() {
        WmUpdate::Events { seq_to, state, .. } => {
            assert_eq!(seq_to, 10);
            assert_eq!(state.windows[0].title, "fresh");
        }
        other => panic!("expected Events, got {other:?}"),
    }
}

#[test]
fn socket_and_pipe_are_close_on_exec() {
    let dir = TempDir::new();
    let server = Server::bind(&dir.socket());
    let stream = connect_socket(&dir.socket()).unwrap();
    let _peer = server.accept();
    let fd = stream.as_raw_fd();
    let fdflags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    assert!(fdflags & libc::FD_CLOEXEC != 0);
    let flflags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    assert!(flflags & libc::O_NONBLOCK != 0);

    let (r, w) = make_pipe().unwrap();
    for fd in [r.as_raw_fd(), w.as_raw_fd()] {
        assert!(unsafe { libc::fcntl(fd, libc::F_GETFD) } & libc::FD_CLOEXEC != 0);
        assert!(unsafe { libc::fcntl(fd, libc::F_GETFL) } & libc::O_NONBLOCK != 0);
    }
}

#[test]
fn shutdown_is_prompt_while_disconnected() {
    let dir = TempDir::new();
    let mut h = Harness::spawn(&dir.socket(), slow());
    assert_eq!(h.next(), WmUpdate::Disconnected);
    // Stored while disconnected; nothing to observe but it must not block.
    h.client().send(reserve_cmd(10.0));
    let started = Instant::now();
    h.client.take().unwrap().shutdown();
    assert!(started.elapsed() < Duration::from_millis(500));
}

#[test]
fn shutdown_is_prompt_while_connected() {
    let dir = TempDir::new();
    let server = Server::bind(&dir.socket());
    let mut h = Harness::spawn(&dir.socket(), slow());
    let mut peer = server.accept();
    peer.handshake("inst", 1, &sample_state(1));
    h.expect_connected("inst", 1);
    h.expect_reset();

    let started = Instant::now();
    h.client.take().unwrap().shutdown();
    assert!(started.elapsed() < Duration::from_millis(500));
    // The socket is closed.
    let mut line = String::new();
    assert_eq!(peer.reader.read_line(&mut line).unwrap(), 0);
    assert!(server.listener.accept().is_err());
    server.assert_no_connection(Duration::from_millis(50));
}

#[test]
fn handshake_timeout_retries() {
    let dir = TempDir::new();
    let server = Server::bind(&dir.socket());
    let h = Harness::spawn(
        &dir.socket(),
        Tuning {
            handshake_timeout: Duration::from_millis(100),
            ..fast()
        },
    );
    let mut silent = server.accept();
    let _ = silent.recv(); // hello, never answered
    assert_eq!(h.next(), WmUpdate::Disconnected);
    let mut peer = server.accept();
    peer.handshake("inst", 1, &sample_state(1));
    h.expect_connected("inst", 1);
}
