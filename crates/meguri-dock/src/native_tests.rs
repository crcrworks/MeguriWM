use crate::{
    BUILD_ID, Error, Move, MoveOptions, MoveStatus, artifacts, artifacts::Artifacts,
    client::DockClient, native, protocol,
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
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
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
    fn CGSNewRegionWithRect(rect: *const CgRect, region: *mut *const u8) -> i32;
    fn CFRelease(object: *const u8);
}

/// An invisible window of this test process, never ordered in.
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
            reassociate: false,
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
        (
            protocol::MOVE,
            [0, 0, 0, 4, 0, 0, 0, 1]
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
        protocol::MAX_BODY + 1,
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
