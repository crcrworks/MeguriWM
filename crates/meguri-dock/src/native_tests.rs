use crate::{
    BUILD_ID, Error, Move, MoveOptions, MoveStatus, Show, WindowUpdate, artifacts,
    artifacts::Artifacts, client::DockClient, native, protocol,
};
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::{fd::AsRawFd, unix::net::UnixStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Host {
    child: Child,
    path: PathBuf,
    identity: native::DockIdentity,
}
impl Host {
    fn start() -> Self {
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
        if !matches!(&line,Ok(Ok(s))if s.trim().parse::<u32>().ok()==Some(child.id())) {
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
    fn client(&self) -> DockClient {
        DockClient::connect_to(&self.path, self.identity).unwrap()
    }
    fn raw(&self) -> UnixStream {
        let s = UnixStream::connect(&self.path).unwrap();
        match s.set_read_timeout(Some(Duration::from_secs(2))) {
            // EINVAL: the payload already closed it (a client it turns away); reads
            // then end at once.
            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {}
            r => r.unwrap(),
        }
        s
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.path);
    }
}

#[test]
fn remote_program_counter_is_inspected_without_local_authentication() {
    assert!(
        Command::new(concat!(env!("OUT_DIR"), "/meguri-test-host"))
            .arg("--check-remote-pc")
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn native_payload_handles_authentication_framing_bad_clients_and_restart() {
    let mut host = Host::start();
    let mut client = host.client();
    let info = client.info().unwrap();
    assert_eq!(info.build_id, BUILD_ID);
    assert_eq!(info.capabilities & 1, 1);
    assert_eq!(info.process, host.identity);
    // A client that stops mid-header must not prevent the real client from replying.
    let mut stalled = host.raw();
    stalled.write_all(&[0x4d]).unwrap();
    let start = Instant::now();
    assert!(client.info().is_ok());
    assert!(start.elapsed() < Duration::from_secs(1));
    let fake = native::DockIdentity {
        pid: host.identity.pid + 1,
        ..host.identity
    };
    assert!(matches!(
        DockClient::connect_to(&host.path, fake),
        Err(Error::PeerMismatch)
    ));
    drop(stalled);
    for (offset, value, status) in [(0, 0, 1), (4, 0xff, 2), (16, 0xff, 1), (6, 0x40, 3)] {
        let mut bad = host.raw();
        let mut request = protocol::request(protocol::HELLO, 9);
        request[offset] = value;
        bad.write_all(&request).unwrap();
        let mut response = [0; protocol::HEADER_SIZE];
        bad.read_exact(&mut response).unwrap();
        assert_eq!(
            u32::from_be_bytes(response[20..24].try_into().unwrap()),
            status
        );
        assert_eq!(bad.read(&mut [0; 1]).unwrap(), 0);
        assert!(client.info().is_ok());
    }
    let mut split = host.raw();
    let request = protocol::request(protocol::HELLO, 77);
    split.write_all(&request[..7]).unwrap();
    split.write_all(&request[7..]).unwrap();
    let mut header = [0; protocol::HEADER_SIZE];
    split.read_exact(&mut header).unwrap();
    protocol::response_header(&header, protocol::HELLO, 77, protocol::HELLO_SIZE).unwrap();
    let mut body = [0; protocol::HELLO_SIZE];
    split.read_exact(&mut body).unwrap();
    assert_eq!(protocol::hello(&body).unwrap().build_id, BUILD_ID);
    drop(split);
    // STOP closes other clients and removes only this server's endpoint.
    host.client().stop().unwrap();
    let until = Instant::now() + Duration::from_secs(2);
    while host.path.exists() {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(5));
    }
    assert!(client.info().is_err());
    assert!(host.child.try_wait().unwrap().is_none());
    // dlopen returns an existing image on restart; explicit start must work again.
    assert!(
        Command::new("/bin/kill")
            .args(["-USR1", &host.child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let until = Instant::now() + Duration::from_secs(2);
    while !host.path.exists() {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(host.client().info().unwrap().process, host.identity);
    host.client().stop().unwrap();
}

#[repr(C)]
struct CgRect([f64; 4]);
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
#[repr(C)]
struct Bounds {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// An invisible window of this test process, off screen and not ordered in unless
/// [`OwnWindow::order_in`] says so.
struct OwnWindow(u32);
impl OwnWindow {
    fn new() -> Self {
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
}
impl OwnWindow {
    /// Orders the window in (it stays off every display, 1 point wide and empty).
    fn order_in(&self) {
        // SAFETY: our own window.
        assert_eq!(
            unsafe { SLSOrderWindow(SLSMainConnectionID(), self.0, 1, 0) },
            0
        );
    }

    /// The window's origin as WindowServer has it. A query, not SLSGetWindowBounds,
    /// which returns what a connection asked for rather than where the window is.
    fn origin(&self) -> (f64, f64) {
        query_origin(self.0).expect("the window is there")
    }

    /// Releases the window and waits until WindowServer no longer has it: the
    /// release is a message, which other connections may see later.
    fn release(self) -> u32 {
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

/// A window's origin from one query on this process's connection; `None` if the
/// query does not return it.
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
impl Drop for OwnWindow {
    fn drop(&mut self) {
        // SAFETY: our own window.
        unsafe { SLSReleaseWindow(SLSMainConnectionID(), self.0) };
    }
}

#[test]
fn native_payload_moves_only_windows_of_managed_processes() {
    let host = Host::start();
    let mut client = host.client();
    assert!(client.info().unwrap().can_move());
    let own = OwnWindow::new();
    let mut statuses = Vec::new();
    let moves = [
        Move {
            window: own.0,
            x: -120.0,
            y: -120.0,
        },
        // Window ids are allocated upward from small numbers; this one is unused.
        Move {
            window: u32::MAX - 1,
            x: 0.0,
            y: 0.0,
        },
        Move {
            window: own.0,
            x: f64::NAN,
            y: 0.0,
        },
    ];
    // A new connection manages nothing.
    for direct in [false, true] {
        let options = MoveOptions {
            direct,
            ..MoveOptions::default()
        };
        client.move_windows(&moves, options, &mut statuses).unwrap();
        assert_eq!(statuses, [MoveStatus::Refused; 3]);
    }
    client.manage(&[1]).unwrap();
    client
        .move_windows(&moves, MoveOptions::default(), &mut statuses)
        .unwrap();
    assert_eq!(
        statuses,
        [MoveStatus::Refused; 3],
        "owned by another process"
    );
    // Once its owner is managed, the window gets past the check. The host is not
    // Dock, so WindowServer may refuse the direct move itself.
    client.manage(&[std::process::id() as i32]).unwrap();
    for direct in [false, true] {
        let options = MoveOptions {
            direct,
            reassociate: true,
            ..MoveOptions::default()
        };
        client.move_windows(&moves, options, &mut statuses).unwrap();
        assert_ne!(statuses[0], MoveStatus::Refused, "direct {direct}");
        assert_eq!(statuses[1..], [MoveStatus::Refused; 2], "direct {direct}");
    }
    // Dock (here the host) can never manage itself; the error closes the connection.
    assert!(client.manage(&[host.identity.pid]).is_err());
    assert!(client.info().is_err());
    let mut client = host.client();
    assert!(
        client
            .move_windows(&[], MoveOptions::default(), &mut statuses)
            .is_err()
    );
    // A malformed body is refused and the connection closed; others keep working.
    for (opcode, body) in [
        (protocol::MOVE, vec![0u8; 8]),
        // An unknown flag.
        (
            protocol::MOVE,
            [0, 0, 0, 8, 0, 0, 0, 1]
                .into_iter()
                .chain([0; 20])
                .collect(),
        ),
        (protocol::MANAGE, vec![0, 0, 0, 2, 0, 0, 0, 1]),
        (protocol::MANAGE, vec![0, 0, 0, 1, 0, 0, 0, 0]),
        (protocol::HELLO, vec![0; 4]),
    ] {
        let mut bad = host.raw();
        bad.write_all(&protocol::request_with_body(opcode, 5, body.len()))
            .unwrap();
        bad.write_all(&body).unwrap();
        let mut response = [0; protocol::HEADER_SIZE];
        bad.read_exact(&mut response).unwrap();
        assert_eq!(
            u32::from_be_bytes(response[20..24].try_into().unwrap()),
            1,
            "{body:?}"
        );
        assert_eq!(bad.read(&mut [0; 1]).unwrap(), 0);
    }
    // An announced body beyond the limit is refused before it is read.
    let mut bad = host.raw();
    bad.write_all(&protocol::request_with_body(
        protocol::MOVE,
        6,
        protocol::MAX_MOVE_BODY + 1,
    ))
    .unwrap();
    let mut response = [0; protocol::HEADER_SIZE];
    bad.read_exact(&mut response).unwrap();
    assert_eq!(u32::from_be_bytes(response[20..24].try_into().unwrap()), 1);
    // A body split across writes is reassembled.
    let mut split = host.raw();
    let mut request = protocol::request_with_body(protocol::MANAGE, 7, 8).to_vec();
    request.extend_from_slice(&[0, 0, 0, 1]);
    request.extend_from_slice(&(std::process::id()).to_be_bytes());
    split.write_all(&request[..26]).unwrap();
    thread::sleep(Duration::from_millis(20));
    split.write_all(&request[26..]).unwrap();
    let mut header = [0; protocol::HEADER_SIZE];
    split.read_exact(&mut header).unwrap();
    protocol::response_header(&header, protocol::MANAGE, 7, 0).unwrap();
    client.info().unwrap();
}

/// A verified move counts as moved only if the window is at the new origin. The
/// host is not Dock, so WindowServer may not let it move the window; the status
/// has to say so either way.
#[test]
fn verified_moves_agree_with_where_the_window_is() {
    let host = Host::start();
    let mut client = host.client();
    let own = OwnWindow::new();
    client.manage(&[std::process::id() as i32]).unwrap();
    let mut statuses = Vec::new();
    for (direct, to) in [
        (false, -120.0),
        (false, -140.0),
        (true, -160.0),
        (true, -180.0),
    ] {
        let options = MoveOptions {
            direct,
            verify: true,
            ..MoveOptions::default()
        };
        let moves = [Move {
            window: own.0,
            x: to,
            y: to,
        }];
        client.move_windows(&moves, options, &mut statuses).unwrap();
        let (x, y) = own.origin();
        let there = (x - to).abs() <= 1.0 && (y - to).abs() <= 1.0;
        eprintln!(
            "direct {direct}: {:?}, at the new origin: {there}",
            statuses[0]
        );
        match statuses[0] {
            MoveStatus::Moved => assert!(there, "direct {direct}: moved but at {x},{y}"),
            MoveStatus::NotApplied | MoveStatus::Failed(_) => {
                assert!(!there, "direct {direct}: {:?} but moved", statuses[0])
            }
            MoveStatus::Refused => panic!("direct {direct}: refused a managed window"),
        }
    }
}

fn show(window: u32, x: f64, width: f64) -> WindowUpdate {
    WindowUpdate {
        window,
        move_to: None,
        show: Show::At {
            x,
            y: x,
            width,
            height: width,
        },
        sublevel: None,
    }
}

fn reset(window: u32) -> WindowUpdate {
    WindowUpdate {
        window,
        move_to: None,
        show: Show::Reset,
        sublevel: None,
    }
}

/// UPDATE checks every window as MOVE does. A client may always reset what it
/// showed, also once the owner is no longer managed. The host is not Dock, so
/// WindowServer applies neither its moves nor its transforms; the statuses are what
/// is checked here, the effect on screen by `examples/transform.rs` with Dock.
#[test]
fn updates_check_windows_and_a_client_may_reset_what_it_showed() {
    let host = Host::start();
    let mut client = host.client();
    assert!(client.info().unwrap().can_update());
    let own = OwnWindow::new();
    let mut statuses = Vec::new();
    // A new connection manages nothing.
    client
        .update(
            &[show(own.0, -150.0, 2.0), reset(own.0)],
            false,
            &mut statuses,
        )
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Refused; 2]);
    client.manage(&[std::process::id() as i32]).unwrap();
    let moved = WindowUpdate {
        move_to: Some((-130.0, -130.0)),
        ..show(own.0, -150.0, 2.0)
    };
    let nan = WindowUpdate {
        move_to: Some((f64::NAN, 0.0)),
        show: Show::Keep,
        window: own.0,
        sublevel: None,
    };
    client
        .update(
            &[show(own.0, -150.0, 2.0), show(own.0, -150.0, 0.0), nan],
            false,
            &mut statuses,
        )
        .unwrap();
    assert_eq!(
        statuses,
        [MoveStatus::Moved, MoveStatus::Refused, MoveStatus::Refused],
        "an empty size and a NaN are refused"
    );
    // Verified: WindowServer did not move the window for the host.
    client.update(&[moved], true, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::NotApplied]);
    // The window was shown; its owner leaves the managed set, the reset still goes.
    client.manage(&[1]).unwrap();
    client
        .update(&[show(own.0, -150.0, 2.0)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Refused]);
    client
        .update(&[reset(own.0)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
    client
        .update(&[reset(own.0)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Refused], "no longer shown");
    // A window that is gone.
    client.manage(&[std::process::id() as i32]).unwrap();
    let wid = own.0;
    // A stand-in brought over a window, and taken away.
    let above = WindowUpdate {
        show: Show::Above {
            x: -150.0,
            y: -150.0,
            width: 2.0,
            height: 2.0,
            window: 1,
        },
        ..reset(wid)
    };
    client.update(&[above], false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
    let away = WindowUpdate {
        show: Show::Away,
        ..reset(wid)
    };
    client.update(&[away], false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
    // A raise needs the window on screen: one never ordered in stays out. A window
    // ordered above another needs no show.
    let raise = WindowUpdate {
        show: Show::Raise,
        ..reset(wid)
    };
    let over = WindowUpdate {
        show: Show::Over { window: 1 },
        ..reset(wid)
    };
    client.update(&[raise, over], false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::NotApplied, MoveStatus::Moved]);
    own.order_in();
    client.update(&[raise], false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
    client
        .update(&[show(wid, -150.0, 2.0)], false, &mut statuses)
        .unwrap();
    own.release();
    client
        .update(&[show(wid, -150.0, 2.0)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::NotApplied]);
    // Malformed entries close the connection: a reset with a move, no operation, an
    // unknown one.
    assert!(matches!(
        client.update(
            &[WindowUpdate {
                move_to: Some((0.0, 0.0)),
                ..reset(wid)
            }],
            false,
            &mut statuses
        ),
        Err(Error::Protocol(_))
    ));
    // Above window 0, above with a reset or an out, out without a reset or with a
    // show, a raise with anything else, an alpha with anything but a show and a
    // move (or alone).
    for (ops, above) in [
        (0u32, 0u32),
        (256, 0),
        (64 | 1, 0),
        (64 | 4, 0),
        (64 | 2 | 8, 1),
        (64 | 32, 0),
        (64 | 8, 1),
        (64 | 4 | 16, 0),
        (4 | 1, 0),
        (4 | 2, 0),
        (2 | 8, 0),
        (8, 0),
        (4 | 8, 1),
        (8 | 16, 1),
        (16, 0),
        (2 | 16, 0),
        (1 | 4 | 16, 0),
        (32 | 1, 0),
        (32 | 2, 0),
        (32 | 8, 1),
        (32 | 4, 0),
    ] {
        let mut body = vec![0, 0, 0, 0, 0, 0, 0, 1];
        body.extend_from_slice(&wid.to_be_bytes());
        body.extend_from_slice(&ops.to_be_bytes());
        body.extend_from_slice(&above.to_be_bytes());
        body.resize(8 + protocol::UPDATE_ENTRY, 0);
        assert_eq!(raw_status(&host, protocol::UPDATE, &body), 1, "ops {ops}");
    }
    // The same entry with a valid operation is taken: what is refused above is the
    // operation, not the length.
    let mut body = vec![0, 0, 0, 0, 0, 0, 0, 1];
    body.extend_from_slice(&wid.to_be_bytes());
    body.extend_from_slice(&protocol::UPDATE_SUBLEVEL.to_be_bytes());
    body.resize(8 + protocol::UPDATE_ENTRY, 0);
    assert_eq!(raw_status(&host, protocol::UPDATE, &body), 0);
    // DIRECT is not an UPDATE flag; an empty update is malformed.
    let mut direct = vec![0, 0, 0, 1, 0, 0, 0, 1];
    direct.extend_from_slice(&wid.to_be_bytes());
    direct.extend_from_slice(&protocol::UPDATE_SHOW.to_be_bytes());
    direct.extend_from_slice(&0u32.to_be_bytes());
    for v in [0.0f64, 0.0, 0.0, 0.0, 2.0, 2.0] {
        direct.extend_from_slice(&v.to_bits().to_be_bytes());
    }
    direct.extend_from_slice(&[0; 4]);
    direct.extend_from_slice(&0i32.to_be_bytes());
    assert_eq!(raw_status(&host, protocol::UPDATE, &direct), 1);
    assert_eq!(
        raw_status(&host, protocol::UPDATE, &[0, 0, 0, 0, 0, 0, 0, 0]),
        1
    );
    client.info().unwrap();
}

/// A window is shown faded with an alpha from 0 to 1, moved or not; another alpha is
/// refused, and the reset that ends it is taken as for any window shown.
#[test]
fn updates_fade_windows_shown_with_an_alpha_from_0_to_1() {
    let host = Host::start();
    let mut client = host.client();
    assert!(client.info().unwrap().can_fade());
    let own = OwnWindow::new();
    client.manage(&[std::process::id() as i32]).unwrap();
    let faded = |alpha: f32| WindowUpdate {
        window: own.0,
        move_to: None,
        show: Show::Faded {
            x: -150.0,
            y: -150.0,
            width: 2.0,
            height: 2.0,
            alpha,
        },
        sublevel: None,
    };
    let moved = WindowUpdate {
        move_to: Some((-130.0, -130.0)),
        ..faded(0.0)
    };
    let mut statuses = Vec::new();
    client
        .update(
            &[faded(0.5), moved, faded(-0.1), faded(1.5), faded(f32::NAN)],
            false,
            &mut statuses,
        )
        .unwrap();
    assert_eq!(
        statuses,
        [
            MoveStatus::Moved,
            MoveStatus::Moved,
            MoveStatus::Refused,
            MoveStatus::Refused,
            MoveStatus::Refused
        ]
    );
    // Reset once its owner is no longer managed: it was shown, so the reset goes.
    client.manage(&[1]).unwrap();
    client
        .update(&[reset(own.0)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
    client
        .update(&[reset(own.0)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Refused], "no longer shown");

    // A window whose alpha was set stays recorded when an update finds it gone (a
    // window both reads miss may still be there): a reset of it is let through.
    let gone = OwnWindow::new();
    client.manage(&[std::process::id() as i32]).unwrap();
    client
        .update(&[fade(gone.0, 0.5)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
    let gone = gone.release();
    client
        .update(&[show(gone, -160.0, 2.0)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::NotApplied]);
    client.manage(&[1]).unwrap();
    client.update(&[reset(gone)], false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::NotApplied], "found gone again");
}

fn fade(window: u32, alpha: f32) -> WindowUpdate {
    WindowUpdate {
        window,
        move_to: None,
        show: Show::Faded {
            x: -150.0,
            y: -150.0,
            width: 2.0,
            height: 2.0,
            alpha,
        },
        sublevel: None,
    }
}

fn opacity(window: u32, alpha: f32) -> WindowUpdate {
    WindowUpdate {
        window,
        move_to: None,
        show: Show::Opacity { alpha },
        sublevel: None,
    }
}

/// An alpha alone (the one a window rests at) goes for a managed window, from 0 to
/// 1, with a sublevel or not, and never with a move. Once its owner is no longer
/// managed, only 1 goes, and only for a window resting at another alpha.
#[test]
fn an_alpha_to_rest_at_goes_only_for_managed_windows_or_gives_1_back() {
    let host = Host::start();
    let mut client = host.client();
    let own = OwnWindow::new();
    let other = OwnWindow::new();
    let mut statuses = Vec::new();
    client
        .update(&[opacity(own.0, 0.5)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Refused], "not managed");
    client.manage(&[std::process::id() as i32]).unwrap();
    let layered = WindowUpdate {
        sublevel: Some(0),
        ..opacity(other.0, 1.0)
    };
    client
        .update(
            &[
                opacity(own.0, 0.5),
                layered,
                opacity(own.0, -0.1),
                opacity(own.0, 1.5),
                opacity(own.0, f32::NAN),
            ],
            false,
            &mut statuses,
        )
        .unwrap();
    assert_eq!(
        statuses,
        [
            MoveStatus::Moved,
            MoveStatus::Moved,
            MoveStatus::Refused,
            MoveStatus::Refused,
            MoveStatus::Refused
        ]
    );
    assert!(matches!(
        client.update(
            &[WindowUpdate {
                move_to: Some((0.0, 0.0)),
                ..opacity(own.0, 0.5)
            }],
            false,
            &mut statuses
        ),
        Err(Error::Protocol(_))
    ));
    client.manage(&[1]).unwrap();
    client
        .update(
            &[
                opacity(own.0, 0.7),
                opacity(other.0, 1.0),
                opacity(own.0, 1.0),
            ],
            false,
            &mut statuses,
        )
        .unwrap();
    assert_eq!(
        statuses,
        [MoveStatus::Refused, MoveStatus::Refused, MoveStatus::Moved],
        "only 1, and only for a window resting at another alpha"
    );
    client
        .update(&[opacity(own.0, 1.0)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Refused], "forgotten");
    // A window faded and reset after its owner left the managed set: the reset goes.
    client.manage(&[std::process::id() as i32]).unwrap();
    client
        .update(
            &[opacity(own.0, 0.5), fade(own.0, 0.2)],
            false,
            &mut statuses,
        )
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Moved, MoveStatus::Moved]);
    // Fading, it takes another alpha to rest at (set with its reset).
    client
        .update(&[opacity(own.0, 0.3)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
    client.manage(&[1]).unwrap();
    client
        .update(&[reset(own.0)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
}

fn shadow(window: u32, shown: bool) -> WindowUpdate {
    WindowUpdate {
        window,
        move_to: None,
        show: Show::Shadow { shown },
        sublevel: None,
    }
}

/// Whether a window of this process has its shadow taken away (tag bit 3).
fn shadowless(window: &OwnWindow) -> bool {
    let mut tags = 0;
    // SAFETY: our own window, and a valid out-pointer.
    assert_eq!(
        unsafe { SLSGetWindowTags(SLSMainConnectionID(), window.0, &mut tags, 64) },
        0
    );
    tags & 1 << 3 != 0
}

/// A shadow is taken away only from a managed window, alone, and given back also
/// after its owner left the managed set, but only to a window whose shadow the
/// client took. Whatever goes with it makes the request malformed. (The test host
/// is not Dock: WindowServer changes the tags of no window for it, not even its
/// own, so only the statuses are seen here; the real Dock takes the shadow,
/// `tools/fixture/shadow_e2e.py`.)
#[test]
fn a_shadow_goes_only_for_managed_windows_and_comes_back_to_those_it_left() {
    let host = Host::start();
    let mut client = host.client();
    assert!(client.info().unwrap().can_shade());
    let (own, other) = (OwnWindow::new(), OwnWindow::new());
    let mut statuses = Vec::new();
    client
        .update(&[shadow(own.0, false)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Refused], "not managed");
    client.manage(&[std::process::id() as i32]).unwrap();
    client
        .update(
            &[shadow(own.0, false), shadow(other.0, true)],
            false,
            &mut statuses,
        )
        .unwrap();
    assert_eq!(
        statuses,
        [MoveStatus::Moved, MoveStatus::Moved],
        "back to one it did not take the shadow of: nothing to do"
    );
    for wrong in [
        WindowUpdate {
            move_to: Some((0.0, 0.0)),
            ..shadow(own.0, false)
        },
        WindowUpdate {
            sublevel: Some(0),
            ..shadow(own.0, true)
        },
    ] {
        assert!(
            matches!(
                client.update(&[wrong], false, &mut statuses),
                Err(Error::Protocol(_))
            ),
            "{wrong:?}"
        );
    }
    client.manage(&[1]).unwrap();
    client
        .update(
            &[
                shadow(own.0, true),
                shadow(other.0, true),
                shadow(own.0, false),
            ],
            false,
            &mut statuses,
        )
        .unwrap();
    assert_eq!(
        statuses,
        [MoveStatus::Moved, MoveStatus::Refused, MoveStatus::Refused],
        "back only to the window it took the shadow of, and none taken"
    );
    client
        .update(&[shadow(own.0, true)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Refused], "forgotten");
    assert!(!shadowless(&own));
    // Nor does the bridge take a shadow with another operation, or another value.
    let shade = protocol::UPDATE_SHADOW;
    for (ops, value) in [
        (shade, 2),
        (shade | protocol::UPDATE_SUBLEVEL, 1),
        (shade | protocol::UPDATE_MOVE, 1),
        (shade | protocol::UPDATE_ALPHA, 1),
    ] {
        let mut body = vec![0, 0, 0, 0, 0, 0, 0, 1];
        body.extend_from_slice(&own.0.to_be_bytes());
        body.extend_from_slice(&ops.to_be_bytes());
        body.extend_from_slice(&(value as u32).to_be_bytes());
        body.resize(8 + protocol::UPDATE_ENTRY, 0);
        assert_eq!(raw_status(&host, protocol::UPDATE, &body), 1, "ops {ops}");
    }
    client.info().unwrap();
}

/// At most 512 windows that are still there go without their shadow at once; one
/// that is gone frees its place when room is needed.
#[test]
fn a_client_takes_the_shadow_of_at_most_512_windows_that_are_there() {
    let host = Host::start();
    let mut client = host.client();
    client.manage(&[std::process::id() as i32]).unwrap();
    let mut windows: Vec<OwnWindow> = (0..crate::MAX_SHADED + 1)
        .map(|_| OwnWindow::new())
        .collect();
    let mut statuses = Vec::new();
    for chunk in windows[..crate::MAX_SHADED].chunks(protocol::MAX_MOVES) {
        let updates: Vec<_> = chunk.iter().map(|w| shadow(w.0, false)).collect();
        client.update(&updates, false, &mut statuses).unwrap();
        assert!(statuses.iter().all(|s| *s == MoveStatus::Moved));
    }
    let last = [shadow(windows[crate::MAX_SHADED].0, false)];
    client.update(&last, false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Refused]);
    // Again for one without it: no new place.
    client
        .update(&[shadow(windows[0].0, false)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
    windows.swap_remove(1).release();
    client.update(&last, false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
}

/// At most 512 windows that are still there rest at an alpha other than 1 at once;
/// one that is gone frees its place when room is needed, and 1 always goes.
#[test]
fn a_client_rests_at_most_512_windows_that_are_there_at_another_alpha() {
    let host = Host::start();
    let mut client = host.client();
    client.manage(&[std::process::id() as i32]).unwrap();
    let mut windows: Vec<OwnWindow> = (0..crate::MAX_RESTED + 1)
        .map(|_| OwnWindow::new())
        .collect();
    let mut statuses = Vec::new();
    for chunk in windows[..crate::MAX_RESTED].chunks(protocol::MAX_MOVES) {
        let updates: Vec<_> = chunk.iter().map(|w| opacity(w.0, 0.5)).collect();
        client.update(&updates, false, &mut statuses).unwrap();
        assert!(statuses.iter().all(|s| *s == MoveStatus::Moved));
    }
    let last = [opacity(windows[crate::MAX_RESTED].0, 0.5)];
    client.update(&last, false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Refused]);
    // Another alpha for one resting already, and 1 for one that is not: no new place.
    client
        .update(
            &[
                opacity(windows[0].0, 0.8),
                opacity(windows[crate::MAX_RESTED].0, 1.0),
            ],
            false,
            &mut statuses,
        )
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Moved, MoveStatus::Moved]);
    windows.swap_remove(1).release();
    client.update(&last, false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
}

/// A client sets the alpha of at most 256 windows; when that is full, the windows
/// gone make room.
#[test]
fn a_client_fades_at_most_256_windows_and_forgets_the_gone_ones_when_full() {
    let host = Host::start();
    let mut client = host.client();
    let mut windows: Vec<OwnWindow> = (0..257).map(|_| OwnWindow::new()).collect();
    client.manage(&[std::process::id() as i32]).unwrap();
    let mut statuses = Vec::new();
    let first: Vec<_> = windows[..256].iter().map(|w| fade(w.0, 0.5)).collect();
    client.update(&first, false, &mut statuses).unwrap();
    assert!(statuses.iter().all(|s| *s == MoveStatus::Moved));
    // One goes: no longer shown, but its alpha stays recorded.
    let gone = windows.swap_remove(1).release();
    client
        .update(&[fade(gone, 0.5)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::NotApplied]);
    // A place among those shown is free; among those faded, once the gone one goes.
    let last = [fade(windows[1].0, 0.5)];
    client.update(&last, false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
}

/// SUBLEVEL is checked as the other operations are, alone or with them; a client may
/// give a window it layered 0 back once its owner is no longer managed, and nothing
/// else. The host is not Dock, so WindowServer does not apply it: the statuses are
/// what is checked.
#[test]
fn sublevels_are_set_only_for_managed_windows_or_given_back() {
    let host = Host::start();
    let mut client = host.client();
    assert!(client.info().unwrap().can_layer());
    let own = OwnWindow::new();
    own.order_in();
    let layer = |sublevel| WindowUpdate {
        window: own.0,
        move_to: None,
        show: Show::Keep,
        sublevel: Some(sublevel),
    };
    let mut statuses = Vec::new();
    // Not managed: refused.
    client.update(&[layer(-20)], false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Refused]);
    client.manage(&[std::process::id() as i32]).unwrap();
    client.update(&[layer(-20)], false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
    // With a raise, and a border brought over another window.
    let raise = WindowUpdate {
        show: Show::Raise,
        ..layer(-20)
    };
    let over = WindowUpdate {
        show: Show::Over { window: 1 },
        ..layer(-20)
    };
    client.update(&[raise, over], false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Moved, MoveStatus::Moved]);
    // No longer managed: only 0 back, which forgets it.
    client.manage(&[]).unwrap();
    client.update(&[layer(3)], false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Refused]);
    client.update(&[layer(0)], false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
    client.update(&[layer(0)], false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Refused], "no longer layered");
    // A sublevel does not make an invalid combination valid: a raise with a move, an
    // out without a reset.
    for ops in [
        protocol::UPDATE_SUBLEVEL | protocol::UPDATE_RAISE | protocol::UPDATE_MOVE,
        protocol::UPDATE_SUBLEVEL | protocol::UPDATE_OUT,
    ] {
        let mut body = vec![0, 0, 0, 0, 0, 0, 0, 1];
        body.extend_from_slice(&own.0.to_be_bytes());
        body.extend_from_slice(&ops.to_be_bytes());
        body.resize(8 + protocol::UPDATE_ENTRY, 0);
        assert_eq!(raw_status(&host, protocol::UPDATE, &body), 1, "ops {ops}");
    }
    // The same entry with a sublevel alone is taken: what is refused above is the
    // combination, not the length.
    let mut body = vec![0, 0, 0, 0, 0, 0, 0, 1];
    body.extend_from_slice(&own.0.to_be_bytes());
    body.extend_from_slice(&protocol::UPDATE_SUBLEVEL.to_be_bytes());
    body.resize(8 + protocol::UPDATE_ENTRY, 0);
    assert_eq!(raw_status(&host, protocol::UPDATE, &body), 0);
    client.info().unwrap();
}

/// A sublevel goes only with a managed window, whatever goes with it: the reset a
/// client may make of a window it showed, once its owner left the managed set, takes
/// none along. Entries for one window in one request are taken in order: the last
/// one decides whether the window is remembered, to be given 0 back.
#[test]
fn a_sublevel_goes_only_with_a_managed_window_and_the_last_entry_decides() {
    let host = Host::start();
    let mut client = host.client();
    let own = OwnWindow::new();
    own.order_in();
    let me = std::process::id() as i32;
    let mut statuses = Vec::new();
    client.manage(&[me]).unwrap();
    client
        .update(&[show(own.0, 10.0, 50.0)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
    client.manage(&[]).unwrap();
    let reset_to = |sublevel| WindowUpdate {
        sublevel: Some(sublevel),
        ..reset(own.0)
    };
    client
        .update(&[reset_to(-20)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Refused]);
    // Nor 0: this client never gave it another.
    client.update(&[reset_to(0)], false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Refused]);
    client
        .update(&[reset(own.0)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
    let layer = |sublevel| WindowUpdate {
        window: own.0,
        move_to: None,
        show: Show::Keep,
        sublevel: Some(sublevel),
    };
    // 0, then -20: remembered, so it can be given 0 back once its owner left.
    client.manage(&[me]).unwrap();
    client
        .update(&[layer(0), layer(-20)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Moved, MoveStatus::Moved]);
    client.manage(&[]).unwrap();
    client.update(&[layer(0)], false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Moved], "remembered");
    // -20, then 0: forgotten.
    client.manage(&[me]).unwrap();
    client
        .update(&[layer(-20), layer(0)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Moved, MoveStatus::Moved]);
    client.manage(&[]).unwrap();
    client.update(&[layer(0)], false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Refused], "forgotten");
}

/// A client layers at most 512 windows that are still there at once; one that is
/// gone frees its place when room is needed.
#[test]
fn a_client_layers_at_most_512_windows_that_are_there() {
    let host = Host::start();
    let mut client = host.client();
    client.manage(&[std::process::id() as i32]).unwrap();
    let mut windows: Vec<OwnWindow> = (0..protocol::MAX_LAYERED + 1)
        .map(|_| OwnWindow::new())
        .collect();
    let layer = |w: &OwnWindow| WindowUpdate {
        window: w.0,
        move_to: None,
        show: Show::Keep,
        sublevel: Some(-20),
    };
    let mut statuses = Vec::new();
    for chunk in windows[..protocol::MAX_LAYERED].chunks(protocol::MAX_MOVES) {
        let updates: Vec<_> = chunk.iter().map(layer).collect();
        client.update(&updates, false, &mut statuses).unwrap();
        assert!(statuses.iter().all(|s| *s == MoveStatus::Moved));
    }
    let last = [layer(&windows[protocol::MAX_LAYERED])];
    client.update(&last, false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Refused]);
    // Again: no new place.
    client
        .update(&[layer(&windows[0])], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
    windows.swap_remove(1).release();
    client.update(&last, false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
}

/// A client orders only its own windows above others: another process that manages
/// this one may show, raise and reset its window, but not bring it over a window,
/// order it out or put it into a window's ordering group. It may put a window of its
/// own into the group of a window of this process, only while it manages this
/// process, and never into the group of another window of its own, or of the window
/// itself.
#[test]
fn a_client_orders_only_windows_of_its_own_process() {
    let host = Host::start();
    let (own, parent) = (OwnWindow::new(), OwnWindow::new());
    // On screen, so that the raise applies.
    own.order_in();
    let out = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "native_tests::other_client",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(OTHER_SOCKET, &host.path)
        .env(OTHER_WINDOW, own.0.to_string())
        .env(OTHER_PARENT, parent.0.to_string())
        .env(OTHER_OWNER, std::process::id().to_string())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = |tag: &str| {
        stdout
            .lines()
            .find_map(|l| l.split_once(tag).map(|(_, s)| s.to_owned()))
            .unwrap_or_else(|| panic!("no {tag:?} from the other client: {stdout}"))
    };
    assert_eq!(
        line("other client: "),
        "[Moved, Refused, Refused, Moved, Refused, Refused, Moved]"
    );
    // Its own window with this process's: asked of WindowServer (the host is not
    // Dock, so what it makes of it is not checked). With one of its own, with
    // itself, or once this process is no longer managed: refused.
    assert_eq!(
        line("other client groups: "),
        "[Asked, Refused, Refused, Refused]"
    );
}

const OTHER_SOCKET: &str = "MEGURI_TEST_OTHER_SOCKET";
const OTHER_WINDOW: &str = "MEGURI_TEST_OTHER_WINDOW";
const OTHER_PARENT: &str = "MEGURI_TEST_OTHER_PARENT";
const OTHER_OWNER: &str = "MEGURI_TEST_OTHER_OWNER";

/// The other client of `a_client_orders_only_windows_of_its_own_process`, in a
/// process of its own; does nothing when run otherwise.
#[test]
#[ignore]
fn other_client() {
    let (Ok(path), Ok(window), Ok(parent), Ok(owner)) = (
        std::env::var(OTHER_SOCKET),
        std::env::var(OTHER_WINDOW),
        std::env::var(OTHER_PARENT),
        std::env::var(OTHER_OWNER),
    ) else {
        return;
    };
    let path = PathBuf::from(path);
    let window: u32 = window.parse().unwrap();
    let parent: u32 = parent.parse().unwrap();
    let owner: i32 = owner.parse().unwrap();
    let probe = UnixStream::connect(&path).unwrap();
    let identity = native::peer(probe.as_raw_fd()).unwrap();
    drop(probe);
    let mut client = DockClient::connect_to(&path, identity).unwrap();
    // This process too, so that a window of its own passes as managed: only being
    // its own or the other's tells the groups apart.
    let me = std::process::id() as i32;
    client.manage(&[owner, me]).unwrap();
    let shown = show(window, -150.0, 2.0);
    let above = WindowUpdate {
        show: Show::Above {
            x: -150.0,
            y: -150.0,
            width: 2.0,
            height: 2.0,
            window: 1,
        },
        ..shown
    };
    let away = WindowUpdate {
        show: Show::Away,
        ..shown
    };
    let raise = WindowUpdate {
        show: Show::Raise,
        ..shown
    };
    let over = WindowUpdate {
        show: Show::Over { window: 1 },
        ..shown
    };
    // The other's window with another of the other's, both managed: refused, as the
    // window is not its own.
    let group = WindowUpdate {
        window,
        move_to: None,
        show: Show::Group { window: parent },
        sublevel: None,
    };
    let mut all = Vec::new();
    let mut statuses = Vec::new();
    for update in [shown, above, away, raise, over, group, reset(window)] {
        client.update(&[update], false, &mut statuses).unwrap();
        all.extend_from_slice(&statuses);
    }
    println!("other client: {all:?}");
    let (mine, also_mine) = (OwnWindow::new(), OwnWindow::new());
    let grouped = |client: &mut DockClient, with: u32| {
        let mut statuses = Vec::new();
        let update = WindowUpdate {
            window: mine.0,
            move_to: None,
            show: Show::Group { window: with },
            sublevel: None,
        };
        client.update(&[update], false, &mut statuses).unwrap();
        match statuses[..] {
            [MoveStatus::Moved | MoveStatus::Failed(_)] => "Asked",
            [MoveStatus::Refused] => "Refused",
            _ => "Other",
        }
    };
    let mut groups = vec![
        grouped(&mut client, parent),
        grouped(&mut client, also_mine.0),
        grouped(&mut client, mine.0),
    ];
    client.manage(&[me]).unwrap();
    groups.push(grouped(&mut client, parent));
    println!("other client groups: [{}]", groups.join(", "));
}

/// GROUP puts a window of the client's own process into the ordering group of a
/// window of another managed process (`a_client_orders_only_windows_of_its_own_process`
/// has one), alone and never with window 0; whatever else goes with it makes the
/// request malformed. A window of the client's own process, the window itself among
/// them, is refused as the window it goes with, also while that process is managed.
#[test]
fn a_window_is_grouped_alone_and_never_with_one_of_its_own_process() {
    let host = Host::start();
    let mut client = host.client();
    assert!(client.info().unwrap().can_group());
    let (own, parent) = (OwnWindow::new(), OwnWindow::new());
    own.order_in();
    parent.order_in();
    let group = WindowUpdate {
        window: own.0,
        move_to: None,
        show: Show::Group { window: parent.0 },
        sublevel: None,
    };
    let itself = WindowUpdate {
        show: Show::Group { window: own.0 },
        ..group
    };
    let mut statuses = Vec::new();
    // Its window not managed: refused.
    client.update(&[group], false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Refused]);
    client.manage(&[std::process::id() as i32]).unwrap();
    for update in [group, itself] {
        client.update(&[update], false, &mut statuses).unwrap();
        assert_eq!(statuses, [MoveStatus::Refused], "{update:?}");
    }
    // The client sends none of these.
    for wrong in [
        WindowUpdate {
            show: Show::Group { window: 0 },
            ..group
        },
        WindowUpdate {
            move_to: Some((0.0, 0.0)),
            ..group
        },
        WindowUpdate {
            sublevel: Some(0),
            ..group
        },
    ] {
        assert!(
            matches!(
                client.update(&[wrong], false, &mut statuses),
                Err(Error::Protocol(_))
            ),
            "{wrong:?}"
        );
    }
    // Nor does the bridge take them: with window 0, or with any other operation.
    let g = protocol::UPDATE_GROUP;
    for (ops, above) in [
        (g, 0),
        (g | protocol::UPDATE_SUBLEVEL, parent.0),
        (g | protocol::UPDATE_ABOVE, parent.0),
        (g | protocol::UPDATE_MOVE, parent.0),
        (g | protocol::UPDATE_RAISE, parent.0),
    ] {
        let mut body = vec![0, 0, 0, 0, 0, 0, 0, 1];
        body.extend_from_slice(&own.0.to_be_bytes());
        body.extend_from_slice(&ops.to_be_bytes());
        body.extend_from_slice(&above.to_be_bytes());
        body.resize(8 + protocol::UPDATE_ENTRY, 0);
        assert_eq!(raw_status(&host, protocol::UPDATE, &body), 1, "ops {ops}");
    }
    client.info().unwrap();
}

/// A client shows at most 256 windows elsewhere at once; a reset frees a place, and
/// so does a window that is gone, once an update finds it gone.
#[test]
fn a_client_shows_at_most_256_windows_elsewhere() {
    let host = Host::start();
    let mut client = host.client();
    let mut windows: Vec<OwnWindow> = (0..257).map(|_| OwnWindow::new()).collect();
    client.manage(&[std::process::id() as i32]).unwrap();
    let mut statuses = Vec::new();
    let first: Vec<_> = windows[..256]
        .iter()
        .map(|w| show(w.0, -150.0, 2.0))
        .collect();
    client.update(&first, false, &mut statuses).unwrap();
    assert!(statuses.iter().all(|s| *s == MoveStatus::Moved));
    // Showing one of them again takes no new place.
    let again = [show(windows[0].0, -160.0, 2.0)];
    client.update(&again, false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
    let last = [show(windows[256].0, -150.0, 2.0)];
    client.update(&last, false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Refused]);
    client
        .update(&[reset(windows[0].0)], false, &mut statuses)
        .unwrap();
    client.update(&last, false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
    let extra = OwnWindow::new();
    let more = [show(extra.0, -150.0, 2.0)];
    client.update(&more, false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Refused], "full again");
    // Its id stays among those shown until an update finds it gone.
    let gone = windows.swap_remove(1).release();
    client
        .update(&[show(gone, -160.0, 2.0)], false, &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::NotApplied]);
    client.update(&more, false, &mut statuses).unwrap();
    assert_eq!(statuses, [MoveStatus::Moved]);
}

#[test]
fn managing_again_forgets_the_windows_verified_before() {
    let host = Host::start();
    let mut client = host.client();
    let own = OwnWindow::new();
    let mut statuses = Vec::new();
    let moves = [Move {
        window: own.0,
        x: -120.0,
        y: -120.0,
    }];
    client.manage(&[std::process::id() as i32]).unwrap();
    client
        .move_windows(&moves, MoveOptions::default(), &mut statuses)
        .unwrap();
    assert_ne!(statuses, [MoveStatus::Refused]);
    // The window is now verified for this connection; a new set must drop that.
    client.manage(&[1]).unwrap();
    client
        .move_windows(&moves, MoveOptions::default(), &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Refused]);
    client.manage(&[]).unwrap();
    client
        .move_windows(&moves, MoveOptions::default(), &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Refused]);
}

/// Sends a raw request and returns the response status; the connection must be
/// closed afterwards when the status is an error.
fn raw_status(host: &Host, opcode: u16, body: &[u8]) -> u32 {
    let mut s = host.raw();
    s.write_all(&protocol::request_with_body(opcode, 9, body.len()))
        .unwrap();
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

#[test]
fn request_limits_hold_at_their_boundaries() {
    let host = Host::start();
    let mut client = host.client();
    let mut statuses = Vec::new();
    // 256 moves fit in one request; 257 do not.
    let unused = |i: u32| Move {
        window: u32::MAX - 1 - i,
        x: 0.0,
        y: 0.0,
    };
    let moves: Vec<Move> = (0..protocol::MAX_MOVES as u32).map(unused).collect();
    client
        .move_windows(&moves, MoveOptions::default(), &mut statuses)
        .unwrap();
    assert_eq!(statuses.len(), protocol::MAX_MOVES);
    assert!(statuses.iter().all(|s| *s == MoveStatus::Refused));
    let mut body = vec![0, 0, 0, 0];
    body.extend_from_slice(&(protocol::MAX_MOVES as u32 + 1).to_be_bytes());
    body.resize(8 + (protocol::MAX_MOVES + 1) * protocol::MOVE_ENTRY, 0);
    assert_eq!(raw_status(&host, protocol::MOVE, &body), 1);
    // 64 managed processes are accepted; 65 are not.
    let me = std::process::id() as i32;
    let pids: Vec<i32> = (2..)
        .filter(|&p| p != host.identity.pid && p != me)
        .take(protocol::MAX_MANAGED)
        .collect();
    client.manage(&pids).unwrap();
    let mut body = (protocol::MAX_MANAGED as u32 + 1).to_be_bytes().to_vec();
    for pid in pids.iter().chain([&me]) {
        body.extend_from_slice(&(*pid as u32).to_be_bytes());
    }
    assert_eq!(raw_status(&host, protocol::MANAGE, &body), 1);
    client.info().unwrap();
}

#[test]
fn a_ninth_client_is_turned_away_until_a_slot_frees() {
    let host = Host::start();
    let mut clients: Vec<DockClient> = (0..8).map(|_| host.client()).collect();
    let mut ninth = host.raw();
    let _ = ninth.write_all(&protocol::request(protocol::HELLO, 1));
    assert_eq!(ninth.read(&mut [0; 1]).unwrap_or(0), 0, "closed at once");
    for c in &mut clients {
        c.info().unwrap();
    }
    clients.pop();
    // The payload frees the slot when it sees the close; give it a moment.
    let replacement = (0..50).find_map(|_| {
        let c = DockClient::connect_to(&host.path, host.identity).ok();
        if c.is_none() {
            thread::sleep(Duration::from_millis(20));
        }
        c
    });
    assert!(replacement.is_some());
}

#[test]
fn idle_clients_keep_their_connection_but_stalled_requests_time_out() {
    let host = Host::start();
    let mut idle = host.client();
    idle.manage(&[1]).unwrap();
    let mut stalled = host.raw();
    stalled
        .write_all(&protocol::request(protocol::HELLO, 3)[..10])
        .unwrap();
    // The payload drops a client stuck inside a request after 3 s.
    thread::sleep(Duration::from_millis(3400));
    assert_eq!(stalled.read(&mut [0; 1]).unwrap_or(0), 0);
    let mut statuses = Vec::new();
    let moves = [Move {
        window: u32::MAX - 1,
        x: 0.0,
        y: 0.0,
    }];
    idle.move_windows(&moves, MoveOptions::default(), &mut statuses)
        .unwrap();
    assert_eq!(statuses, [MoveStatus::Refused]);
}

#[test]
fn injector_refuses_a_non_dock_process_before_requesting_privileges() {
    let host = Host::start();
    let a = Artifacts::prepare().unwrap();
    let result = Command::new(a.injector)
        .arg("--pid")
        .arg(host.identity.pid.to_string())
        .arg("--uid")
        .arg(host.identity.uid.to_string())
        .arg("--start-us")
        .arg(host.identity.start_us.to_string())
        .arg("--payload")
        .arg(a.payload)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("not the expected Dock"));
}
