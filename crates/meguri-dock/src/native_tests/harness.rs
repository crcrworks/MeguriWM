use crate::{
    MoveStatus, Show, WindowUpdate, artifacts, artifacts::Artifacts, client::DockClient, native,
    protocol,
};
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::{fd::AsRawFd, unix::net::UnixStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(super) fn me() -> i32 {
    std::process::id() as i32
}

/// Not Dock: WindowServer applies none of its moves, transforms, sublevels or tags, so
/// these tests check statuses; the effects are checked with Dock by `examples/` and
/// `tools/fixture/shadow_e2e.py`.
pub(super) struct Host {
    pub(super) child: Child,
    pub(super) path: PathBuf,
    pub(super) identity: native::DockIdentity,
}
impl Host {
    pub(super) fn start() -> Self {
        let artifacts = Artifacts::prepare().unwrap();
        let mut child = Command::new(concat!(env!("OUT_DIR"), "/meguri-test-host"))
            .arg(&artifacts.payload)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let stdout = child.stdout.take().unwrap();
        thread::spawn(move || {
            let mut s = String::new();
            let result = BufReader::new(stdout).read_line(&mut s).map(|_| s);
            let _ = tx.send(result);
        });
        let line = rx.recv_timeout(Duration::from_secs(5));
        if !matches!(&line, Ok(Ok(s)) if s.trim().parse::<u32>().ok() == Some(child.id())) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("test host startup: {line:?}")
        }
        let path = artifacts::socket(native::uid(), child.id() as i32);
        let peer = UnixStream::connect(&path).unwrap();
        let identity = native::peer(peer.as_raw_fd()).unwrap();
        Self {
            child,
            path,
            identity,
        }
    }

    pub(super) fn client(&self) -> DockClient {
        DockClient::connect_to(&self.path, self.identity).unwrap()
    }

    /// A client of this process's own that manages `pids`.
    pub(super) fn managing(&self, pids: &[i32]) -> DockClient {
        let mut client = self.client();
        client.manage(pids).unwrap();
        client
    }

    pub(super) fn raw(&self) -> UnixStream {
        let s = UnixStream::connect(&self.path).unwrap();
        match s.set_read_timeout(Some(Duration::from_secs(2))) {
            // EINVAL: the payload already closed it (a client it turns away); reads
            // then end at once.
            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {}
            r => r.unwrap(),
        }
        s
    }

    /// The status of `header` and `body` sent on a connection of their own, which
    /// must be closed afterwards when the status is an error.
    pub(super) fn exchange(&self, header: &[u8], body: &[u8]) -> u32 {
        let mut s = self.raw();
        s.write_all(header).unwrap();
        // Refused bodies are rejected from the header; the rest may not be read.
        let _ = s.write_all(body);
        let mut response = [0; protocol::HEADER_SIZE];
        s.read_exact(&mut response).unwrap();
        let status = u32::from_be_bytes(response[20..24].try_into().unwrap());
        if status != 0 {
            assert_eq!(s.read(&mut [0; 1]).unwrap_or(0), 0, "closed after an error");
        }
        status
    }

    pub(super) fn raw_status(&self, opcode: u16, body: &[u8]) -> u32 {
        self.exchange(&protocol::request_with_body(opcode, 9, body.len()), body)
    }

    /// A connection that sent `request` in two writes split at `at`, with a pause
    /// between, so that the payload receives each part on its own.
    pub(super) fn split(&self, request: &[u8], at: usize) -> UnixStream {
        let mut s = self.raw();
        s.write_all(&request[..at]).unwrap();
        thread::sleep(Duration::from_millis(20));
        s.write_all(&request[at..]).unwrap();
        s
    }

    /// `MAX_MANAGED` processes that are neither the host nor this one.
    pub(super) fn other_pids(&self) -> Vec<i32> {
        (2..)
            .filter(|&p| p != self.identity.pid && p != me())
            .take(protocol::MAX_MANAGED)
            .collect()
    }

    /// Requests the payload refuses as malformed, each named, for the window `wid`;
    /// `pids` are `other_pids`.
    pub(super) fn malformed_requests(&self, wid: u32, pids: &[i32]) -> Vec<(String, u16, Vec<u8>)> {
        let count = |n: usize| (n as u32).to_be_bytes();
        let mut too_many_pids = count(protocol::MAX_MANAGED + 1).to_vec();
        for pid in pids.iter().chain([&me()]) {
            too_many_pids.extend_from_slice(&pid.to_be_bytes());
        }
        let mut too_many_moves = [0, 0, 0, 0].to_vec();
        too_many_moves.extend_from_slice(&count(protocol::MAX_MOVES + 1));
        too_many_moves.resize(8 + (protocol::MAX_MOVES + 1) * protocol::MOVE_ENTRY, 0);
        let mut direct = update_body(wid, protocol::UPDATE_SUBLEVEL, 0);
        direct[3] = protocol::MOVE_DIRECT as u8;
        let own_pid = [count(1), (self.identity.pid as u32).to_be_bytes()].concat();
        let unknown_flag = [[0, 0, 0, 8], count(1)].concat().into_iter().chain([0; 20]);
        let mut cases: Vec<(String, u16, Vec<u8>)> = vec![
            ("HELLO with a body".into(), protocol::HELLO, vec![0; 4]),
            (
                "MANAGE longer than its count".into(),
                protocol::MANAGE,
                vec![0, 0, 0, 2, 0, 0, 0, 1],
            ),
            (
                "MANAGE pid 0".into(),
                protocol::MANAGE,
                vec![0, 0, 0, 1, 0, 0, 0, 0],
            ),
            (
                "MANAGE the payload's own process".into(),
                protocol::MANAGE,
                own_pid,
            ),
            (
                "MANAGE over MAX_MANAGED".into(),
                protocol::MANAGE,
                too_many_pids,
            ),
            ("MOVE of nothing".into(), protocol::MOVE, vec![0; 8]),
            (
                "MOVE with an unknown flag".into(),
                protocol::MOVE,
                unknown_flag.collect(),
            ),
            ("MOVE over MAX_MOVES".into(), protocol::MOVE, too_many_moves),
            ("UPDATE of nothing".into(), protocol::UPDATE, vec![0; 8]),
            ("UPDATE with DIRECT".into(), protocol::UPDATE, direct),
        ];
        cases.extend(UNPAIRED_OPS.iter().map(|&(ops, above)| {
            (
                format!("UPDATE ops {ops:#x} above {above}"),
                protocol::UPDATE,
                update_body(wid, ops, above),
            )
        }));
        cases
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.path);
    }
}

/// UPDATE ops that do not go together (protocol.h), each with its `above`.
const UNPAIRED_OPS: &[(u32, u32)] = {
    use protocol::{
        UPDATE_ABOVE as A, UPDATE_ALPHA as ALPHA, UPDATE_BELOW as B, UPDATE_CLIP as C,
        UPDATE_FILL as F, UPDATE_GROUP as G, UPDATE_MOVE as M, UPDATE_OUT as O,
        UPDATE_RAISE as RAISE, UPDATE_RESET as R, UPDATE_SHADOW as SHADE, UPDATE_SHOW as S,
        UPDATE_SUBLEVEL as SUB, UPDATE_TRANSLATE as T, UPDATE_UNCLIP as U,
    };
    &[
        (0, 0),
        (R | M, 0),
        (R | S, 0),
        (A, 0),
        (S | A, 0),
        (R | A, 1),
        (A | O, 1),
        (O, 0),
        (S | O, 0),
        (M | R | O, 0),
        (SUB | O, 0),
        (RAISE | M, 0),
        (RAISE | S, 0),
        (RAISE | A, 1),
        (RAISE | R, 0),
        (SUB | RAISE | M, 0),
        (ALPHA | M, 0),
        (ALPHA | R, 0),
        (ALPHA | S | A, 1),
        (ALPHA | RAISE, 0),
        (ALPHA | A, 1),
        (ALPHA | R | O, 0),
        (G, 0),
        (G | SUB, 1),
        (G | A, 1),
        (G | M, 1),
        (G | RAISE, 1),
        (SHADE, 2),
        (SHADE | SUB, 1),
        (SHADE | M, 1),
        (SHADE | ALPHA, 1),
        (C | U, 0),
        (S | C | U, 0),
        (C | R, 0),
        (U | R, 0),
        (C | R | O, 0),
        (U | R | O, 0),
        (C | RAISE, 0),
        (U | RAISE, 0),
        (C | G, 1),
        (U | G, 1),
        (C | SHADE, 1),
        (U | SHADE, 0),
        // An opacity, not a fade.
        (C | ALPHA, 0),
        (U | ALPHA, 0),
        (T, 0),
        (T | M, 0),
        (T | ALPHA, 0),
        (T | F, 0),
        (S | F, 0),
        (F, 0),
        (S | B, 0),
        (B, 0),
        (S | A | B, 1),
        (A | B, 1),
        (R | B, 1),
        (R | O | B, 1),
        (RAISE | B, 1),
        (G | B, 1),
        (SHADE | B, 1),
        (S | ALPHA | B, 1),
    ]
};

/// UPDATE ops that go together with clips, shifts and backdrops, each with its `above`.
pub(super) const PAIRED_CLIP_OPS: &[(u32, u32)] = {
    use protocol::{
        UPDATE_ABOVE as A, UPDATE_ALPHA as ALPHA, UPDATE_BELOW as B, UPDATE_CLIP as C,
        UPDATE_FILL as F, UPDATE_MOVE as M, UPDATE_SHOW as S, UPDATE_SUBLEVEL as SUB,
        UPDATE_TRANSLATE as T, UPDATE_UNCLIP as U,
    };
    &[
        (C, 0),
        (U, 0),
        (C | M, 0),
        (U | SUB, 0),
        (S | C, 0),
        (S | ALPHA | C, 0),
        (S | ALPHA | U, 0),
        (S | ALPHA | T | F | C | M, 0),
        (S | A | C, 1),
        (A | C, 1),
        (S | B, 1),
        (S | B | C | T | SUB, 1),
        (B, 1),
        (S | T, 0),
        (S | T | F | U, 0),
    ]
};

const OTHER_SOCKET: &str = "MEGURI_TEST_OTHER_SOCKET";
const OTHER_WINDOW: &str = "MEGURI_TEST_OTHER_WINDOW";
const OTHER_PARENT: &str = "MEGURI_TEST_OTHER_PARENT";
const OTHER_OWNER: &str = "MEGURI_TEST_OTHER_OWNER";

/// What `native_tests::other_client`, run in a process of its own, is given: the
/// host's socket, a window of `owner`'s and another of its to group with.
pub(super) struct Other {
    pub(super) path: PathBuf,
    pub(super) window: u32,
    pub(super) parent: u32,
    pub(super) owner: i32,
}
impl Other {
    /// Runs the other client for `window` and `parent` of this process and returns
    /// its output.
    pub(super) fn run(host: &Host, window: u32, parent: u32) -> String {
        let out = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native_tests::other_client",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(OTHER_SOCKET, &host.path)
            .env(OTHER_WINDOW, window.to_string())
            .env(OTHER_PARENT, parent.to_string())
            .env(OTHER_OWNER, std::process::id().to_string())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// What `run` gave this process, if it is the other client.
    pub(super) fn from_env() -> Option<Self> {
        let var = |name| std::env::var(name).ok();
        Some(Self {
            path: PathBuf::from(var(OTHER_SOCKET)?),
            window: var(OTHER_WINDOW)?.parse().unwrap(),
            parent: var(OTHER_PARENT)?.parse().unwrap(),
            owner: var(OTHER_OWNER)?.parse().unwrap(),
        })
    }

    pub(super) fn connect(&self) -> DockClient {
        let probe = UnixStream::connect(&self.path).unwrap();
        let identity = native::peer(probe.as_raw_fd()).unwrap();
        drop(probe);
        DockClient::connect_to(&self.path, identity).unwrap()
    }
}

/// What follows `tag` on the line of `output` that has it.
pub(super) fn tagged(output: &str, tag: &str) -> String {
    output
        .lines()
        .find_map(|l| l.split_once(tag).map(|(_, s)| s.to_owned()))
        .unwrap_or_else(|| panic!("no {tag:?} from the other client: {output}"))
}

/// An UPDATE body of one entry for `wid` with `ops` and `above`, zero otherwise.
pub(super) fn update_body(wid: u32, ops: u32, above: u32) -> Vec<u8> {
    let mut body = vec![0, 0, 0, 0, 0, 0, 0, 1];
    for word in [wid, ops, above] {
        body.extend_from_slice(&word.to_be_bytes());
    }
    body.resize(8 + protocol::UPDATE_ENTRY, 0);
    body
}

/// An UPDATE entry of `ops` for `wid` with a clip rect, radius, scale and anchor.
pub(super) fn clip_entry(
    wid: u32,
    ops: u32,
    clip: [f64; 4],
    radius: f32,
    scale: f32,
    anchor: u32,
) -> Vec<u8> {
    let mut e = update_body(wid, ops, 0).split_off(8);
    for (i, v) in clip.iter().enumerate() {
        e[68 + i * 8..76 + i * 8].copy_from_slice(&v.to_bits().to_be_bytes());
    }
    e[100..104].copy_from_slice(&radius.to_bits().to_be_bytes());
    e[104..108].copy_from_slice(&scale.to_bits().to_be_bytes());
    e[108..112].copy_from_slice(&anchor.to_be_bytes());
    e
}

impl Host {
    /// The statuses of an UPDATE of `entries`, sent on a connection of its own (which
    /// manages nothing).
    pub(super) fn raw_update(&self, entries: &[Vec<u8>]) -> Vec<u32> {
        raw_update_on(&mut self.raw(), entries)
    }

    /// A connection of its own that manages `pids`, for [`raw_update_on`].
    pub(super) fn raw_managing(&self, pids: &[i32]) -> UnixStream {
        let mut s = self.raw();
        let mut body = (pids.len() as u32).to_be_bytes().to_vec();
        for pid in pids {
            body.extend_from_slice(&(*pid as u32).to_be_bytes());
        }
        s.write_all(&protocol::request_with_body(
            protocol::MANAGE,
            4,
            body.len(),
        ))
        .unwrap();
        s.write_all(&body).unwrap();
        let mut header = [0; protocol::HEADER_SIZE];
        s.read_exact(&mut header).unwrap();
        protocol::response_header(&header, protocol::MANAGE, 4, 0).unwrap();
        s
    }
}

/// The statuses of an UPDATE of `entries` on `s`.
pub(super) fn raw_update_on(s: &mut UnixStream, entries: &[Vec<u8>]) -> Vec<u32> {
    let mut body = [0, 0, 0, 0].to_vec();
    body.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    body.extend(entries.iter().flatten());
    s.write_all(&protocol::request_with_body(
        protocol::UPDATE,
        5,
        body.len(),
    ))
    .unwrap();
    s.write_all(&body).unwrap();
    let mut header = [0; protocol::HEADER_SIZE];
    s.read_exact(&mut header).unwrap();
    let length = 4 + entries.len() * 4;
    protocol::response_header(&header, protocol::UPDATE, 5, length).unwrap();
    let mut reply = vec![0; length];
    s.read_exact(&mut reply).unwrap();
    let word = |i: usize| u32::from_be_bytes(reply[i..i + 4].try_into().unwrap());
    assert_eq!(word(0) as usize, entries.len());
    (0..entries.len()).map(|i| word(4 + i * 4)).collect()
}

/// The payload's clip rects for `clip` with `radius` and `scale`, as `[x, y, w, h]`.
pub(super) fn clip_rects(clip: [f64; 4], radius: f64, scale: f64) -> Vec<[f64; 4]> {
    clip_rects_with(clip, radius, scale, None)
}

/// As [`clip_rects`], with the corners `square` (MG_CLIP_SQUARE_*) left square.
pub(super) fn cornered_clip_rects(
    clip: [f64; 4],
    radius: f64,
    scale: f64,
    square: u32,
) -> Vec<[f64; 4]> {
    clip_rects_with(clip, radius, scale, Some(square))
}

fn clip_rects_with(clip: [f64; 4], radius: f64, scale: f64, square: Option<u32>) -> Vec<[f64; 4]> {
    let out = Command::new(concat!(env!("OUT_DIR"), "/meguri-test-host"))
        .arg("--clip-rects")
        .args(
            clip.iter()
                .chain([&radius, &scale])
                .map(|v| format!("{v:?}")),
        )
        .args(square.map(|s| s.to_string()))
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| {
            let v: Vec<f64> = l.split(' ').map(|v| v.parse().unwrap()).collect();
            v.try_into().unwrap()
        })
        .collect()
}

pub(super) fn update(client: &mut DockClient, updates: &[WindowUpdate]) -> Vec<MoveStatus> {
    let mut statuses = Vec::new();
    client.update(updates, false, &mut statuses).unwrap();
    statuses
}

pub(super) fn entry(window: u32, show: Show) -> WindowUpdate {
    WindowUpdate::shown(window, show)
}

pub(super) fn show(window: u32, x: f64, width: f64) -> WindowUpdate {
    entry(
        window,
        Show::At {
            x,
            y: x,
            width,
            height: width,
        },
    )
}

pub(super) fn above(window: u32, over: u32) -> WindowUpdate {
    entry(
        window,
        Show::Above {
            x: -150.0,
            y: -150.0,
            width: 2.0,
            height: 2.0,
            window: over,
        },
    )
}

pub(super) fn reset(window: u32) -> WindowUpdate {
    entry(window, Show::Reset)
}

pub(super) fn fade(window: u32, alpha: f32) -> WindowUpdate {
    entry(
        window,
        Show::Faded {
            x: -150.0,
            y: -150.0,
            width: 2.0,
            height: 2.0,
            alpha,
        },
    )
}

pub(super) fn opacity(window: u32, alpha: f32) -> WindowUpdate {
    entry(window, Show::Opacity { alpha })
}

pub(super) fn shadow(window: u32, shown: bool) -> WindowUpdate {
    entry(window, Show::Shadow { shown })
}

pub(super) fn layer(window: u32, sublevel: i32) -> WindowUpdate {
    WindowUpdate {
        sublevel: Some(sublevel),
        ..entry(window, Show::Keep)
    }
}

pub(super) fn group(window: u32, with: u32) -> WindowUpdate {
    entry(window, Show::Group { window: with })
}

#[repr(C)]
struct CgRect([f64; 4]);
#[repr(C)]
struct Bounds {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}
#[link(name = "SkyLight", kind = "framework")]
unsafe extern "C" {
    fn SLSMainConnectionID() -> i32;
    fn SLSNewWindow(cid: i32, kind: i32, x: f32, y: f32, region: *const u8, wid: *mut u32) -> i32;
    fn SLSReleaseWindow(cid: i32, wid: u32) -> i32;
    fn SLSOrderWindow(cid: i32, wid: u32, order: i32, relative: u32) -> i32;
    fn SLSGetWindowTags(cid: i32, wid: u32, tags: *mut u64, size: i32) -> i32;
    fn CGSNewRegionWithRect(rect: *const CgRect, region: *mut *const u8) -> i32;
    fn SLSWindowQueryWindows(cid: i32, windows: *const u8, flags: u32) -> *const u8;
    fn SLSWindowQueryResultCopyWindows(query: *const u8) -> *const u8;
    fn SLSWindowIteratorGetCount(iterator: *const u8) -> i32;
    fn SLSWindowIteratorAdvance(iterator: *const u8) -> bool;
    fn SLSWindowIteratorGetBounds(iterator: *const u8) -> Bounds;
    fn CFRelease(object: *const u8);
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: u8;
    fn CFNumberCreate(allocator: *const u8, kind: isize, value: *const i32) -> *const u8;
    fn CFArrayCreate(
        allocator: *const u8,
        values: *const *const u8,
        count: isize,
        callbacks: *const u8,
    ) -> *const u8;
}

/// A SkyLight window of this process, released on drop.
pub(super) struct OwnWindow(pub(super) u32);
impl OwnWindow {
    pub(super) fn new() -> Self {
        let mut region = std::ptr::null();
        let mut wid = 0;
        // SAFETY: valid out-pointers; the window belongs to this process only.
        unsafe {
            let cid = SLSMainConnectionID();
            assert_eq!(
                CGSNewRegionWithRect(&CgRect([0.0, 0.0, 1.0, 1.0]), &mut region),
                0
            );
            assert_eq!(SLSNewWindow(cid, 2, -100.0, -100.0, region, &mut wid), 0);
            CFRelease(region);
        }
        Self(wid)
    }

    pub(super) fn order_in(&self) {
        // SAFETY: our own window.
        assert_eq!(
            unsafe { SLSOrderWindow(SLSMainConnectionID(), self.0, 1, 0) },
            0
        );
    }

    /// The window's origin as WindowServer has it. A query, not SLSGetWindowBounds,
    /// which returns what a connection asked for rather than where the window is.
    pub(super) fn origin(&self) -> (f64, f64) {
        query_origin(self.0).expect("the window is there")
    }

    pub(super) fn shadowless(&self) -> bool {
        let mut tags = 0;
        // SAFETY: our own window, and a valid out-pointer.
        assert_eq!(
            unsafe { SLSGetWindowTags(SLSMainConnectionID(), self.0, &mut tags, 64) },
            0
        );
        tags & 1 << 3 != 0
    }

    /// Releases the window and waits until WindowServer no longer has it: the
    /// release is a message, which other connections may see later.
    pub(super) fn release(self) -> u32 {
        let wid = self.0;
        drop(self);
        let until = Instant::now() + Duration::from_secs(2);
        while query_origin(wid).is_some() {
            assert!(Instant::now() < until, "window {wid} still there");
            thread::sleep(Duration::from_millis(5));
        }
        wid
    }
}
impl Drop for OwnWindow {
    fn drop(&mut self) {
        // SAFETY: our own window.
        unsafe { SLSReleaseWindow(SLSMainConnectionID(), self.0) };
    }
}

fn query_origin(wid: u32) -> Option<(f64, f64)> {
    const SINT32: isize = 3;
    // SAFETY: every object is created here and released once; the iterator is read
    // only while it holds a record.
    unsafe {
        let wid = wid as i32;
        let number = CFNumberCreate(std::ptr::null(), SINT32, &wid);
        let array = CFArrayCreate(std::ptr::null(), &number, 1, &kCFTypeArrayCallBacks);
        let query = SLSWindowQueryWindows(SLSMainConnectionID(), array, 0);
        assert!(!query.is_null());
        let iterator = SLSWindowQueryResultCopyWindows(query);
        assert!(!iterator.is_null());
        let b = (SLSWindowIteratorGetCount(iterator) == 1 && SLSWindowIteratorAdvance(iterator))
            .then(|| SLSWindowIteratorGetBounds(iterator));
        for object in [iterator, query, array, number] {
            CFRelease(object);
        }
        b.map(|b| (b.x, b.y))
    }
}
