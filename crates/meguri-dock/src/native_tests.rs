mod harness;

use crate::{
    Anchor, Axes, BUILD_ID, Clip, Corners, Error, Fit, Move, MoveOptions, MoveStatus, Show,
    WindowUpdate, artifacts::Artifacts, client::DockClient, native, protocol,
};
use MoveStatus::{Moved, NotApplied, Refused};
use harness::*;
use std::{
    io::{Read, Write},
    process::Command,
    thread,
    time::{Duration, Instant},
};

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

#[test]
fn the_payload_authenticates_frames_requests_and_starts_again_after_a_stop() {
    let mut host = Host::start();
    let mut client = host.client();
    let info = client.info().unwrap();
    assert_eq!(info.build_id, BUILD_ID);
    assert_eq!(info.process, host.identity);
    assert!(
        info.can_move()
            && info.can_update()
            && info.can_fade()
            && info.can_layer()
            && info.can_group()
            && info.can_shade()
            && info.can_clip(),
        "capabilities {:#x}",
        info.capabilities
    );
    let fake = native::DockIdentity {
        pid: host.identity.pid + 1,
        ..host.identity
    };
    assert!(matches!(
        DockClient::connect_to(&host.path, fake),
        Err(Error::PeerMismatch)
    ));
    // A client stalled inside a request holds up no other.
    let mut stalled = host.raw();
    stalled.write_all(&[0x4d]).unwrap();
    let start = Instant::now();
    client.info().unwrap();
    assert!(start.elapsed() < Duration::from_secs(1));
    drop(stalled);
    // Bad magic, a foreign version, an oversized body, a response opcode.
    for (offset, value, status) in [(0, 0, 1), (4, 0xff, 2), (16, 0xff, 1), (6, 0x40, 3)] {
        let mut request = protocol::request(protocol::HELLO, 9);
        request[offset] = value;
        assert_eq!(host.exchange(&request, &[]), status, "byte {offset}");
        client.info().unwrap();
    }
    // Split inside the header, and inside a body.
    let mut split = host.split(&protocol::request(protocol::HELLO, 77), 7);
    let mut header = [0; protocol::HEADER_SIZE];
    split.read_exact(&mut header).unwrap();
    protocol::response_header(&header, protocol::HELLO, 77, protocol::HELLO_SIZE).unwrap();
    let mut body = [0; protocol::HELLO_SIZE];
    split.read_exact(&mut body).unwrap();
    assert_eq!(protocol::hello(&body).unwrap().build_id, BUILD_ID);
    let mut manage = protocol::request_with_body(protocol::MANAGE, 78, 8).to_vec();
    manage.extend_from_slice(&[0, 0, 0, 1]);
    manage.extend_from_slice(&me().to_be_bytes());
    let mut split = host.split(&manage, protocol::HEADER_SIZE + 2);
    split.read_exact(&mut header).unwrap();
    protocol::response_header(&header, protocol::MANAGE, 78, 0).unwrap();
    drop(split);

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

#[test]
fn malformed_requests_are_refused_and_close_the_connection() {
    let host = Host::start();
    let own = OwnWindow::new();
    let wid = own.0;
    let pids = host.other_pids();
    for (what, opcode, body) in host.malformed_requests(wid, &pids) {
        assert_eq!(host.raw_status(opcode, &body), 1, "{what}");
    }
    // Too long for its opcode: refused from the header alone.
    let oversized = protocol::request_with_body(protocol::MOVE, 6, protocol::MAX_MOVE_BODY + 1);
    assert_eq!(host.exchange(&oversized, &[]), 1);
    // What is refused is the content, not the length: the same shapes, valid, go.
    assert_eq!(
        host.raw_status(
            protocol::UPDATE,
            &update_body(wid, protocol::UPDATE_SUBLEVEL, 0)
        ),
        0
    );
    for &(ops, above) in PAIRED_CLIP_OPS {
        assert_eq!(
            host.raw_status(protocol::UPDATE, &update_body(wid, ops, above)),
            0,
            "UPDATE ops {ops:#x} above {above}"
        );
    }
    let mut client = host.managing(&pids);
    let mut statuses = Vec::new();
    let unused = |i: u32| Move {
        window: u32::MAX - 1 - i,
        x: 0.0,
        y: 0.0,
    };
    let moves: Vec<Move> = (0..protocol::MAX_MOVES as u32).map(unused).collect();
    client
        .move_windows(&moves, MoveOptions::default(), &mut statuses)
        .unwrap();
    assert_eq!(statuses, [Refused; protocol::MAX_MOVES]);

    // Nor does the client send these.
    let moved = |u: WindowUpdate| WindowUpdate {
        move_to: Some((0.0, 0.0)),
        ..u
    };
    let layered = |u: WindowUpdate| WindowUpdate {
        sublevel: Some(0),
        ..u
    };
    for wrong in [
        moved(reset(wid)),
        moved(opacity(wid, 0.5)),
        moved(shadow(wid, false)),
        layered(shadow(wid, true)),
        group(wid, 0),
        moved(group(wid, 1)),
        layered(group(wid, 1)),
    ] {
        assert!(
            matches!(
                client.update(&[wrong], false, &mut statuses),
                Err(Error::Protocol(_))
            ),
            "{wrong:?}"
        );
    }
    client.info().unwrap();
    assert!(
        client
            .move_windows(&[], MoveOptions::default(), &mut statuses)
            .is_err()
    );
}

#[test]
fn moves_go_only_to_windows_of_managed_processes_verified_anew_per_set() {
    let host = Host::start();
    let mut client = host.client();
    let own = OwnWindow::new();
    let mut statuses = Vec::new();
    let to = |x: f64| Move {
        window: own.0,
        x,
        y: 0.0,
    };
    let moves = [
        to(-120.0),
        // Window ids are allocated upward from small numbers; this one is unused.
        Move {
            window: u32::MAX - 1,
            ..to(0.0)
        },
        to(f64::NAN),
    ];
    let mut move_all = |client: &mut DockClient, direct| {
        let options = MoveOptions {
            direct,
            reassociate: true,
            ..MoveOptions::default()
        };
        client.move_windows(&moves, options, &mut statuses).unwrap();
        statuses.clone()
    };
    for (managed, direct) in [(None, false), (None, true), (Some(1), false)] {
        if let Some(pid) = managed {
            client.manage(&[pid]).unwrap();
        }
        assert_eq!(move_all(&mut client, direct), [Refused; 3], "{managed:?}");
    }
    client.manage(&[me()]).unwrap();
    for direct in [false, true] {
        let got = move_all(&mut client, direct);
        assert_ne!(got[0], Refused, "direct {direct}");
        assert_eq!(got[1..], [Refused; 2], "direct {direct}");
    }
    // The window is now verified for this connection; a new set must drop that.
    for pids in [&[1][..], &[]] {
        client.manage(pids).unwrap();
        assert_eq!(move_all(&mut client, false), [Refused; 3], "{pids:?}");
    }
}

#[test]
fn verified_moves_agree_with_where_the_window_is() {
    let host = Host::start();
    let mut client = host.managing(&[me()]);
    let own = OwnWindow::new();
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
        match statuses[0] {
            Moved => assert!(there, "direct {direct}: moved but at {x},{y}"),
            NotApplied | MoveStatus::Failed(_) => {
                assert!(!there, "direct {direct}: {:?} but moved", statuses[0])
            }
            Refused => panic!("direct {direct}: refused a managed window"),
        }
    }
}

#[test]
fn updates_check_windows_and_a_client_may_reset_what_it_showed() {
    let host = Host::start();
    let mut client = host.client();
    let own = OwnWindow::new();
    let wid = own.0;
    let shown = show(wid, -150.0, 2.0);
    assert_eq!(update(&mut client, &[shown, reset(wid)]), [Refused; 2]);
    client.manage(&[me()]).unwrap();
    let nan = WindowUpdate {
        move_to: Some((f64::NAN, 0.0)),
        ..entry(wid, Show::Keep)
    };
    assert_eq!(
        update(&mut client, &[shown, show(wid, -150.0, 0.0), nan]),
        [Moved, Refused, Refused],
        "an empty size and a NaN are refused"
    );
    let moved = WindowUpdate {
        move_to: Some((-130.0, -130.0)),
        ..shown
    };
    let mut statuses = Vec::new();
    client.update(&[moved], true, &mut statuses).unwrap();
    assert_eq!(
        statuses,
        [NotApplied],
        "verified: WindowServer did not move it"
    );
    // No longer managed: only a reset of what it showed.
    client.manage(&[1]).unwrap();
    assert_eq!(update(&mut client, &[shown]), [Refused]);
    assert_eq!(update(&mut client, &[reset(wid)]), [Moved]);
    assert_eq!(
        update(&mut client, &[reset(wid)]),
        [Refused],
        "no longer shown"
    );

    client.manage(&[me()]).unwrap();
    let away = entry(wid, Show::Away);
    let raise = entry(wid, Show::Raise);
    let over = entry(wid, Show::Over { window: 1 });
    assert_eq!(update(&mut client, &[above(wid, 1), away]), [Moved, Moved]);
    assert_eq!(
        update(&mut client, &[raise, over]),
        [NotApplied, Moved],
        "a window not on screen is not raised"
    );
    own.order_in();
    assert_eq!(update(&mut client, &[raise]), [Moved]);
    update(&mut client, &[shown]);
    own.release();
    assert_eq!(update(&mut client, &[shown]), [NotApplied], "gone");
}

#[test]
fn alphas_go_only_for_managed_windows_or_give_back_what_was_set() {
    let host = Host::start();
    let mut client = host.client();
    let (own, other) = (OwnWindow::new(), OwnWindow::new());
    assert_eq!(
        update(&mut client, &[opacity(own.0, 0.5)]),
        [Refused],
        "not managed"
    );
    client.manage(&[me()]).unwrap();
    let moved = WindowUpdate {
        move_to: Some((-130.0, -130.0)),
        ..fade(own.0, 0.0)
    };
    let layered = WindowUpdate {
        sublevel: Some(0),
        ..opacity(other.0, 1.0)
    };
    for (alpha, set) in [
        (fade as fn(u32, f32) -> WindowUpdate, moved),
        (opacity, layered),
    ] {
        assert_eq!(
            update(
                &mut client,
                &[
                    alpha(own.0, 0.5),
                    set,
                    alpha(own.0, -0.1),
                    alpha(own.0, 1.5),
                    alpha(own.0, f32::NAN),
                ]
            ),
            [Moved, Moved, Refused, Refused, Refused],
        );
    }
    // No longer managed: a reset gives the fade back, and 1 the resting alpha.
    client.manage(&[1]).unwrap();
    assert_eq!(update(&mut client, &[reset(own.0)]), [Moved]);
    assert_eq!(
        update(&mut client, &[reset(own.0)]),
        [Refused],
        "no longer shown"
    );
    assert_eq!(
        update(
            &mut client,
            &[
                opacity(own.0, 0.7),
                opacity(other.0, 1.0),
                opacity(own.0, 1.0)
            ]
        ),
        [Refused, Refused, Moved],
        "only 1, and only for a window resting at another alpha"
    );
    assert_eq!(
        update(&mut client, &[opacity(own.0, 1.0)]),
        [Refused],
        "forgotten"
    );

    // Fading, it takes another alpha to rest at (set with its reset).
    client.manage(&[me()]).unwrap();
    assert_eq!(
        update(&mut client, &[opacity(own.0, 0.5), fade(own.0, 0.2)]),
        [Moved, Moved]
    );
    assert_eq!(update(&mut client, &[opacity(own.0, 0.3)]), [Moved]);
    client.manage(&[1]).unwrap();
    assert_eq!(update(&mut client, &[reset(own.0)]), [Moved]);

    // A window whose alpha was set stays recorded when an update finds it gone (a
    // window both reads miss may still be there): a reset of it is let through.
    client.manage(&[me()]).unwrap();
    let gone = OwnWindow::new();
    assert_eq!(update(&mut client, &[fade(gone.0, 0.5)]), [Moved]);
    let gone = gone.release();
    assert_eq!(
        update(&mut client, &[show(gone, -160.0, 2.0)]),
        [NotApplied]
    );
    client.manage(&[1]).unwrap();
    assert_eq!(
        update(&mut client, &[reset(gone)]),
        [NotApplied],
        "found gone again"
    );
}

#[test]
fn a_shadow_goes_only_for_managed_windows_and_comes_back_to_those_it_left() {
    let host = Host::start();
    let mut client = host.client();
    let (own, other) = (OwnWindow::new(), OwnWindow::new());
    assert_eq!(
        update(&mut client, &[shadow(own.0, false)]),
        [Refused],
        "not managed"
    );
    client.manage(&[me()]).unwrap();
    assert_eq!(
        update(&mut client, &[shadow(own.0, false), shadow(other.0, true)]),
        [Moved, Moved],
        "back to one it did not take the shadow of: nothing to do"
    );
    client.manage(&[1]).unwrap();
    assert_eq!(
        update(
            &mut client,
            &[
                shadow(own.0, true),
                shadow(other.0, true),
                shadow(own.0, false)
            ]
        ),
        [Moved, Refused, Refused],
        "back only to the window it took the shadow of, and none taken"
    );
    assert_eq!(
        update(&mut client, &[shadow(own.0, true)]),
        [Refused],
        "forgotten"
    );
    assert!(!own.shadowless());
}

#[test]
fn sublevels_go_only_for_managed_windows_and_the_last_entry_decides() {
    let host = Host::start();
    let mut client = host.client();
    let own = OwnWindow::new();
    own.order_in();
    let wid = own.0;
    assert_eq!(update(&mut client, &[layer(wid, -20)]), [Refused]);
    client.manage(&[me()]).unwrap();
    assert_eq!(update(&mut client, &[layer(wid, -20)]), [Moved]);
    let with = |show| WindowUpdate {
        show,
        ..layer(wid, -20)
    };
    assert_eq!(
        update(
            &mut client,
            &[with(Show::Raise), with(Show::Over { window: 1 })]
        ),
        [Moved, Moved]
    );
    // No longer managed: only 0 back, which forgets it.
    client.manage(&[]).unwrap();
    assert_eq!(update(&mut client, &[layer(wid, 3)]), [Refused]);
    assert_eq!(update(&mut client, &[layer(wid, 0)]), [Moved]);
    assert_eq!(
        update(&mut client, &[layer(wid, 0)]),
        [Refused],
        "no longer layered"
    );
    // A reset of what it showed goes, but not with a sublevel, nor 0: this client gave
    // it none.
    client.manage(&[me()]).unwrap();
    assert_eq!(update(&mut client, &[show(wid, 10.0, 50.0)]), [Moved]);
    client.manage(&[]).unwrap();
    for sublevel in [-20, 0] {
        let reset_to = WindowUpdate {
            sublevel: Some(sublevel),
            ..reset(wid)
        };
        assert_eq!(update(&mut client, &[reset_to]), [Refused], "{sublevel}");
    }
    assert_eq!(update(&mut client, &[reset(wid)]), [Moved]);
    // 0 then -20 is remembered, so it can be given 0 back once its owner left;
    // -20 then 0 is forgotten.
    for (order, back) in [([0, -20], Moved), ([-20, 0], Refused)] {
        client.manage(&[me()]).unwrap();
        let entries = order.map(|s| layer(wid, s));
        assert_eq!(update(&mut client, &entries), [Moved, Moved]);
        client.manage(&[]).unwrap();
        assert_eq!(update(&mut client, &[layer(wid, 0)]), [back], "{order:?}");
    }
}

#[test]
fn every_set_a_client_gives_back_is_bounded_and_makes_room_by_forgetting_gone_windows() {
    let host = Host::start();
    // Whether the gone window must first be found gone by an update of its own: a
    // window shown is forgotten only then.
    type Kind = (&'static str, usize, fn(u32) -> WindowUpdate, bool);
    let kinds: [Kind; 6] = [
        ("shown", crate::MAX_SHOWN, |w| show(w, -150.0, 2.0), true),
        ("faded", crate::MAX_SHOWN, |w| fade(w, 0.5), true),
        ("rested", crate::MAX_RESTED, |w| opacity(w, 0.5), false),
        ("layered", crate::MAX_LAYERED, |w| layer(w, -20), false),
        ("shaded", crate::MAX_SHADED, |w| shadow(w, false), false),
        ("clipped", crate::MAX_CLIPPED, clip, false),
    ];
    let most = kinds.iter().map(|k| k.1).max().unwrap();
    let mut windows: Vec<OwnWindow> = (0..most + kinds.len()).map(|_| OwnWindow::new()).collect();
    for (name, capacity, make, found_gone_first) in kinds {
        let mut client = host.managing(&[me()]);
        for chunk in windows[..capacity].chunks(protocol::MAX_MOVES) {
            let updates: Vec<_> = chunk.iter().map(|w| make(w.0)).collect();
            let statuses = update(&mut client, &updates);
            assert!(statuses.iter().all(|s| *s == Moved), "{name}: {statuses:?}");
        }
        let last = [make(windows[capacity].0)];
        assert_eq!(update(&mut client, &last), [Refused], "{name}: full");
        if name == "rested" {
            // 1 for a window not resting takes no place.
            let untracked = opacity(windows[capacity].0, 1.0);
            assert_eq!(update(&mut client, &[untracked]), [Moved], "{name}: 1");
            assert_eq!(update(&mut client, &last), [Refused], "{name}: still full");
        }
        assert_eq!(
            update(&mut client, &[make(windows[0].0)]),
            [Moved],
            "{name}: again"
        );
        let gone = windows.swap_remove(1).release();
        if found_gone_first {
            assert_eq!(
                update(&mut client, &[make(gone)]),
                [NotApplied],
                "{name}: gone"
            );
        }
        assert_eq!(
            update(&mut client, &last),
            [Moved],
            "{name}: room once one is gone"
        );
    }
}

#[test]
fn a_client_orders_and_groups_only_windows_of_its_own_process() {
    let host = Host::start();
    let (own, parent) = (OwnWindow::new(), OwnWindow::new());
    // On screen, so that the raise applies.
    own.order_in();
    let stdout = Other::run(&host, own.0, parent.0);
    let line = |tag| tagged(&stdout, tag);
    assert_eq!(
        line("other client: "),
        "[Moved, Refused, Refused, Moved, Refused, Refused, Moved]"
    );
    // Its own window with this process's: asked of WindowServer. With one of its own,
    // with itself, or once this process is no longer managed: refused.
    assert_eq!(
        line("other client groups: "),
        "[Asked, Refused, Refused, Refused]"
    );
}

/// The other client of `a_client_orders_and_groups_only_windows_of_its_own_process`, in
/// a process of its own; does nothing when run otherwise.
#[test]
#[ignore]
fn other_client() {
    let Some(other) = Other::from_env() else {
        return;
    };
    let (window, parent) = (other.window, other.parent);
    let mut client = other.connect();
    // This process too, so that a window of its own passes as managed: only being
    // its own or the other's tells the groups apart.
    client.manage(&[other.owner, me()]).unwrap();
    let shown = show(window, -150.0, 2.0);
    let with = |show| WindowUpdate { show, ..shown };
    // The other's window with another of the other's, both managed: refused, as the
    // window is not its own.
    let mut all = Vec::new();
    for u in [
        shown,
        above(window, 1),
        with(Show::Away),
        with(Show::Raise),
        with(Show::Over { window: 1 }),
        group(window, parent),
        reset(window),
    ] {
        all.extend(update(&mut client, &[u]));
    }
    println!("other client: {all:?}");
    let (mine, also_mine) = (OwnWindow::new(), OwnWindow::new());
    let grouped =
        |client: &mut DockClient, with: u32| match update(client, &[group(mine.0, with)])[..] {
            [Moved | MoveStatus::Failed(_)] => "Asked",
            [Refused] => "Refused",
            _ => "Other",
        };
    let mut groups = vec![
        grouped(&mut client, parent),
        grouped(&mut client, also_mine.0),
        grouped(&mut client, mine.0),
    ];
    client.manage(&[me()]).unwrap();
    groups.push(grouped(&mut client, parent));
    println!("other client groups: [{}]", groups.join(", "));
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
    let mut idle = host.managing(&[1]);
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
    assert_eq!(statuses, [Refused]);
}

fn clip(window: u32) -> WindowUpdate {
    WindowUpdate {
        clip: Clip::To {
            x: -150.0,
            y: -150.0,
            width: 2.0,
            height: 2.0,
            radius: 1.0,
            scale: 2.0,
        },
        ..entry(window, Show::Keep)
    }
}

fn unclip(window: u32) -> WindowUpdate {
    WindowUpdate {
        clip: Clip::Release,
        ..entry(window, Show::Keep)
    }
}

#[test]
fn a_client_clips_managed_and_own_windows_and_releases_what_it_clipped() {
    let host = Host::start();
    let mut client = host.client();
    let own = OwnWindow::new();
    let wid = own.0;
    // Of no process: neither managed nor its own.
    let nobody = u32::MAX - 1;
    assert_eq!(
        update(&mut client, &[clip(nobody), unclip(nobody)]),
        [Refused, Refused]
    );
    // Its own process's window, managed or not (a stand-in or a backdrop).
    assert_eq!(update(&mut client, &[clip(wid)]), [Moved]);
    assert_eq!(update(&mut client, &[unclip(wid)]), [Moved]);
    assert_eq!(
        update(&mut client, &[unclip(wid)]),
        [Refused],
        "no longer clipped"
    );

    client.manage(&[me()]).unwrap();
    let shifted = |anchor, fill| WindowUpdate {
        fit: Fit::Shift { anchor, fill },
        ..clip(wid)
    };
    let corner = Anchor {
        right: true,
        bottom: true,
    };
    let shown = |u: WindowUpdate| WindowUpdate {
        show: show(wid, -150.0, 2.0).show,
        ..u
    };
    let below = WindowUpdate {
        show: Show::Below {
            x: -150.0,
            y: -150.0,
            width: 2.0,
            height: 2.0,
            window: 1,
        },
        ..clip(wid)
    };
    assert_eq!(
        update(
            &mut client,
            &[
                shown(shifted(Anchor::default(), Axes::NONE)),
                shown(shifted(corner, Axes { x: true, y: true })),
                below,
                WindowUpdate {
                    fit: Fit::Shift {
                        anchor: corner,
                        fill: Axes::NONE
                    },
                    ..fade(wid, 0.5)
                },
            ]
        ),
        [Moved; 4]
    );
    // No longer managed: a reset gives back the transform and the clip at once.
    client.manage(&[1]).unwrap();
    assert_eq!(update(&mut client, &[reset(wid)]), [Moved]);
    assert_eq!(
        update(&mut client, &[unclip(wid)]),
        [Refused],
        "unclipped by the reset"
    );
    // A clip, then a reset in the same request: the reset decides.
    client.manage(&[me()]).unwrap();
    assert_eq!(
        update(&mut client, &[shown(clip(wid)), reset(wid)]),
        [Moved, Moved]
    );
    client.manage(&[1]).unwrap();
    assert_eq!(update(&mut client, &[unclip(wid)]), [Refused]);
}

#[test]
fn the_payload_refuses_a_clip_without_a_rectangle_radius_scale_or_known_anchor() {
    let host = Host::start();
    let own = OwnWindow::new();
    let c = protocol::UPDATE_CLIP;
    let rect = [-150.0, -150.0, 2.0, 2.0];
    // Its own window, so that no managed set is needed.
    let status = |clip, radius, scale, anchor| {
        host.raw_update(&[clip_entry(own.0, c, clip, radius, scale, anchor)])[0]
    };
    for (clip, radius, scale, anchor, expected) in [
        (rect, 0.0, 1.0, 0, 0),
        (rect, 1e9, 4.0, 3, 0),
        ([0.0, 0.0, 0.0, 2.0], 0.0, 1.0, 0, 1),
        ([0.0, 0.0, 2.0, -1.0], 0.0, 1.0, 0, 1),
        ([f64::NAN, 0.0, 2.0, 2.0], 0.0, 1.0, 0, 1),
        ([0.0, f64::INFINITY, 2.0, 2.0], 0.0, 1.0, 0, 1),
        ([1e308, 0.0, 1e308, 2.0], 0.0, 1.0, 0, 1),
        (rect, -1.0, 1.0, 0, 1),
        (rect, f32::NAN, 1.0, 0, 1),
        (rect, 0.0, 0.0, 0, 1),
        (rect, 0.0, 4.5, 0, 1),
        (rect, 0.0, f32::INFINITY, 0, 1),
        (rect, 0.0, 1.0, 4, 1),
        (rect, 0.0, 1.0, 256, 1),
        // Square corners, any of them, with a clip.
        (rect, 1.0, 2.0, protocol::CLIP_SQUARE_TL, 0),
        (
            rect,
            1.0,
            2.0,
            protocol::CLIP_SQUARE_TR | protocol::CLIP_SQUARE_BR,
            0,
        ),
        (rect, 1.0, 2.0, 0xf0 | protocol::ANCHOR_RIGHT, 0),
    ] {
        assert_eq!(
            status(clip, radius, scale, anchor),
            expected,
            "clip {clip:?} radius {radius} scale {scale} anchor {anchor}"
        );
    }
    // Square corners only for a clip.
    assert_eq!(
        host.raw_update(&[clip_entry(
            own.0,
            protocol::UPDATE_UNCLIP,
            rect,
            0.0,
            1.0,
            protocol::CLIP_SQUARE_TL
        )]),
        [1]
    );
    // The rest is read only for a clip.
    let release = clip_entry(own.0, protocol::UPDATE_UNCLIP, [f64::NAN; 4], -1.0, 0.0, 0);
    assert_eq!(
        host.raw_update(&[clip_entry(own.0, c, rect, 1.0, 2.0, 0), release]),
        [0, 0]
    );
}

#[test]
fn the_payload_takes_fill_only_with_the_axes_it_stretches() {
    let host = Host::start();
    let own = OwnWindow::new();
    let mut raw = host.raw_managing(&[me()]);
    let rect = [-150.0, -150.0, 2.0, 2.0];
    let (shift, fill) = (
        protocol::UPDATE_SHOW | protocol::UPDATE_TRANSLATE,
        protocol::UPDATE_SHOW | protocol::UPDATE_TRANSLATE | protocol::UPDATE_FILL,
    );
    let (x, y) = (protocol::FILL_X, protocol::FILL_Y);
    let status = |raw: &mut _, ops, anchor| {
        let mut e = clip_entry(own.0, ops, rect, 0.0, 1.0, anchor);
        for (i, v) in rect.iter().enumerate() {
            e[28 + i * 8..36 + i * 8].copy_from_slice(&v.to_bits().to_be_bytes());
        }
        raw_update_on(raw, &[e])[0]
    };
    for (ops, anchor, expected) in [
        (fill, x, 0),
        (fill, y | protocol::ANCHOR_RIGHT, 0),
        (fill, x | y | protocol::ANCHOR_BOTTOM, 0),
        (shift, protocol::ANCHOR_RIGHT, 0),
        // FILL without an axis, an axis without FILL, or a bit of nothing.
        (fill, 0, 1),
        (fill, protocol::ANCHOR_RIGHT, 1),
        (shift, x, 1),
        (shift, y, 1),
        (fill, x | 16, 1),
    ] {
        assert_eq!(
            status(&mut raw, ops, anchor),
            expected,
            "ops {ops:#x} anchor {anchor:#x}"
        );
    }
    // Through the client, as the placer sends it.
    let mut client = host.managing(&[me()]);
    let mut shifted = |fill| {
        update(
            &mut client,
            &[WindowUpdate {
                fit: Fit::Shift {
                    anchor: Anchor::default(),
                    fill,
                },
                ..show_entry(own.0)
            }],
        )
    };
    assert_eq!(shifted(Axes { x: true, y: false }), [Moved]);
    assert_eq!(shifted(Axes { x: false, y: true }), [Moved]);
    assert_eq!(shifted(Axes::NONE), [Moved]);
}

fn show_entry(window: u32) -> WindowUpdate {
    show(window, -150.0, 2.0)
}

/// The payload's transform for a window of `b` shown shifted onto `v`.
fn translated(b: [f64; 2], v: [f64; 4], anchor: u32, fill: bool) -> [f64; 6] {
    let out = Command::new(concat!(env!("OUT_DIR"), "/meguri-test-host"))
        .arg("--translate")
        .args(b.iter().chain(&v).map(|v| format!("{v:?}")))
        .arg(anchor.to_string())
        .arg(if fill { "1" } else { "0" })
        .output()
        .unwrap();
    assert!(out.status.success());
    let v: Vec<f64> = String::from_utf8(out.stdout)
        .unwrap()
        .split_whitespace()
        .map(|v| v.parse().unwrap())
        .collect();
    v.try_into().unwrap()
}

#[test]
fn fill_stretches_only_the_axes_it_names_and_never_shrinks() {
    let (x, y) = (protocol::FILL_X, protocol::FILL_Y);
    let v = [100.0, 50.0, 400.0, 300.0];
    // Narrower and shorter: only the named axis is stretched, the other is 1:1
    // against its anchor.
    assert_eq!(
        translated([200.0, 150.0], v, x, true),
        [0.5, 0.0, 0.0, 1.0, -50.0, -50.0]
    );
    assert_eq!(
        translated([200.0, 150.0], v, y | protocol::ANCHOR_RIGHT, true),
        [1.0, 0.0, 0.0, 0.5, -300.0, -25.0]
    );
    assert_eq!(
        translated([200.0, 150.0], v, x | y, true),
        [0.5, 0.0, 0.0, 0.5, -50.0, -25.0]
    );
    // Wider on a named axis: never shrunk, at its anchor.
    assert_eq!(
        translated([600.0, 150.0], v, x | protocol::ANCHOR_RIGHT, true),
        [1.0, 0.0, 0.0, 1.0, 100.0, -50.0]
    );
    // The axes are read only with FILL.
    assert_eq!(
        translated([200.0, 150.0], v, x | y, false),
        [1.0, 0.0, 0.0, 1.0, -100.0, -50.0]
    );
}

/// Every edge on the pixel grid of `scale`.
fn on_grid(v: f64, scale: f64) -> bool {
    (v * scale - (v * scale).round()).abs() < 1e-9
}

/// Rows in order, touching, filling `clip` (on whole pixels of `scale`), cut alike on both
/// sides; the insets of the rows from the top.
fn rows(rects: &[[f64; 4]], clip: [f64; 4], scale: f64) -> Vec<f64> {
    let [x, y, w, h] = clip;
    let mut at = y;
    let insets = rects
        .iter()
        .map(|&[rx, ry, rw, rh]| {
            assert!((ry - at).abs() < 1e-9, "{rects:?}");
            assert!(rw > 0.0 && rh > 0.0, "{rects:?}");
            for edge in [rx, ry, rx + rw, ry + rh] {
                assert!(on_grid(edge, scale), "{edge} in {rects:?}");
            }
            at = ry + rh;
            let inset = rx - x;
            assert!(inset >= 0.0);
            assert!((x + w - (rx + rw) - inset).abs() < 1e-9, "{rects:?}");
            inset
        })
        .collect();
    assert!((at - (y + h)).abs() < 1e-9, "{rects:?}");
    insets
}

#[test]
fn a_rounded_clip_is_rows_cut_by_the_corner_on_whole_pixels() {
    // No radius: the clip itself, widened to whole pixels as a rounded one is.
    let clip = [10.25, 20.5, 30.75, 40.0];
    for radius in [0.0, -3.0, f64::NAN] {
        assert_eq!(
            clip_rects(clip, radius, 2.0),
            [[10.0, 20.5, 31.0, 40.0]],
            "{radius}"
        );
        assert_eq!(
            clip_rects(clip, radius, 1.0),
            [[10.0, 20.0, 31.0, 41.0]],
            "{radius}"
        );
    }

    // 24 points at 1x: 24 rows a corner, each cut where the arc crosses its middle.
    let clip = [0.0, 0.0, 200.0, 100.0];
    let rects = clip_rects(clip, 24.0, 1.0);
    assert_eq!(rects.len(), 24 + 1 + 24);
    let insets = rows(&rects, clip, 1.0);
    for i in 0..24 {
        let d = 24.0 - (i as f64 + 0.5);
        let inset = (24.0 - (24.0f64 * 24.0 - d * d).sqrt()).round();
        assert_eq!(insets[i], inset, "row {i}");
        assert_eq!(insets[48 - i], inset, "mirrored row {i}");
        assert_eq!(rects[i][3], 1.0);
    }
    assert_eq!(insets[0], 19.0);
    assert!(insets[..25].windows(2).all(|w| w[0] >= w[1]), "{insets:?}");
    assert_eq!(rects[24], [0.0, 24.0, 200.0, 52.0], "the middle");

    // At 2x, steps of half a point; a fractional clip is first widened to whole pixels.
    let rects = clip_rects([0.3, 0.6, 50.0, 50.0], 10.0, 2.0);
    assert_eq!(rects.len(), 20 + 1 + 20);
    let insets = rows(&rects, [0.0, 0.5, 50.5, 50.5], 2.0);
    assert_eq!(insets[20], 0.0, "the middle");
    assert!(insets[0] > 0.0);

    // At most MG_CLIP_MAX_ROWS rows a corner.
    let clip = [0.0, 0.0, 400.0, 400.0];
    let rects = clip_rects(clip, 100.0, 4.0);
    assert_eq!(rects.len(), 2 * 64 + 1);
    rows(&rects, clip, 4.0);

    // Within half the shorter side: no middle, and the widest rows reach the sides.
    let clip = [0.0, 0.0, 100.0, 40.0];
    let rects = clip_rects(clip, 1000.0, 1.0);
    assert_eq!(rects.len(), 40);
    let insets = rows(&rects, clip, 1.0);
    assert_eq!((insets[19], insets[20]), (0.0, 0.0));
    assert_eq!(insets[0], (20.0 - (400.0f64 - 19.5 * 19.5).sqrt()).round());

    // Smaller than a pixel: the pixel.
    assert_eq!(
        clip_rects([0.2, 0.2, 0.1, 0.1], 0.05, 1.0),
        [[0.0, 0.0, 1.0, 1.0]]
    );

    // Fractional radius and negative origins stay vertically and horizontally symmetric.
    for clip in [
        [0.0, 0.0, 100.0, 100.0],
        [-1920.0, -100.0, 100.0, 101.0],
        [-1520.0, 220.0, 640.0, 420.0],
    ] {
        for (r, scale) in [(4.5, 1.0), (10.25, 2.0), (1000.0, 1.0)] {
            let rects = clip_rects(clip, r, scale);
            let insets = rows(&rects, clip, scale);
            let m = rects.len();
            for i in 0..m / 2 {
                assert!(
                    (insets[i] - insets[m - 1 - i]).abs() < 1e-9,
                    "asymmetric inset for {clip:?} r={r} s={scale}: {rects:?}"
                );
                assert!(
                    (rects[i][3] - rects[m - 1 - i][3]).abs() < 1e-9,
                    "asymmetric row height for {clip:?} r={r} s={scale}: {rects:?}"
                );
            }
        }
    }
}

/// Rows in order, touching, filling `clip` (on whole pixels of `scale`); each row's insets
/// from the left and from the right.
fn sided_rows(rects: &[[f64; 4]], clip: [f64; 4], scale: f64) -> Vec<(f64, f64)> {
    let [x, y, w, h] = clip;
    let mut at = y;
    let insets = rects
        .iter()
        .map(|&[rx, ry, rw, rh]| {
            assert!((ry - at).abs() < 1e-9, "{rects:?}");
            assert!(rw > 0.0 && rh > 0.0, "{rects:?}");
            for edge in [rx, ry, rx + rw, ry + rh] {
                assert!(on_grid(edge, scale), "{edge} in {rects:?}");
            }
            at = ry + rh;
            let (left, right) = (rx - x, x + w - (rx + rw));
            assert!(left >= 0.0 && right >= 0.0, "{rects:?}");
            (left, right)
        })
        .collect();
    assert!((at - (y + h)).abs() < 1e-9, "{rects:?}");
    insets
}

#[test]
fn a_clip_rounds_only_the_corners_it_is_not_told_to_leave_square() {
    let (tl, tr, bl, br) = (
        protocol::CLIP_SQUARE_TL,
        protocol::CLIP_SQUARE_TR,
        protocol::CLIP_SQUARE_BL,
        protocol::CLIP_SQUARE_BR,
    );
    for (clip, on_grid_clip, r, scale) in [
        (
            [0.0, 0.0, 200.0, 100.0],
            [0.0, 0.0, 200.0, 100.0],
            24.0,
            1.0,
        ),
        // Fractional: widened to whole pixels first.
        ([0.3, 0.6, 50.0, 50.0], [0.0, 0.5, 50.5, 50.5], 10.0, 2.0),
        (
            [-1520.0, 220.0, 640.0, 420.0],
            [-1520.0, 220.0, 640.0, 420.0],
            10.25,
            2.0,
        ),
    ] {
        let all = clip_rects(clip, r, scale);
        let insets = rows(&all, on_grid_clip, scale);
        let n = (all.len() - 1) / 2;
        // No square corner: as before the corners could be square.
        assert_eq!(cornered_clip_rects(clip, r, scale, 0), all);

        // The left two only (a display edge on the right): the same rows, cut on the left.
        let left = cornered_clip_rects(clip, r, scale, tr | br);
        assert_eq!(left.len(), all.len());
        let sides = sided_rows(&left, on_grid_clip, scale);
        assert!(sides.iter().all(|&(_, right)| right == 0.0), "{sides:?}");
        assert_eq!(sides.iter().map(|s| s.0).collect::<Vec<_>>(), insets);

        // The right two only (a display edge on the left).
        let right = cornered_clip_rects(clip, r, scale, tl | bl);
        let sides = sided_rows(&right, on_grid_clip, scale);
        assert!(sides.iter().all(|&(left, _)| left == 0.0), "{sides:?}");
        assert_eq!(sides.iter().map(|s| s.1).collect::<Vec<_>>(), insets);
        // Mirrors of each other.
        for (l, r) in left.iter().zip(&right) {
            assert_eq!((l[1], l[2], l[3]), (r[1], r[2], r[3]));
        }

        // The top two only: the top rows, then the rest in one.
        let top = cornered_clip_rects(clip, r, scale, bl | br);
        assert_eq!(top.len(), n + 1);
        let sides = sided_rows(&top, on_grid_clip, scale);
        assert_eq!(top[..n], all[..n]);
        assert_eq!(sides[n], (0.0, 0.0));

        // One corner, top left: the top rows cut on the left alone.
        let one = cornered_clip_rects(clip, r, scale, tr | bl | br);
        assert_eq!(one.len(), n + 1);
        let sides = sided_rows(&one, on_grid_clip, scale);
        for (i, &(left, right)) in sides[..n].iter().enumerate() {
            assert_eq!((left, right), (insets[i], 0.0), "row {i}");
        }
        assert!(sides[0].0 > 0.0);
        assert_eq!(sides[n], (0.0, 0.0));

        // One corner, bottom right: the rest in one, then the bottom rows cut on the right.
        let one = cornered_clip_rects(clip, r, scale, tl | tr | bl);
        assert_eq!(one.len(), n + 1);
        let sides = sided_rows(&one, on_grid_clip, scale);
        assert_eq!(sides[0], (0.0, 0.0));
        for (i, &(left, right)) in sides[1..].iter().enumerate() {
            assert_eq!((left, right), (0.0, insets[n + 1 + i]), "row {i}");
        }

        // None: the clip on whole pixels, as a radius of 0.
        assert_eq!(
            cornered_clip_rects(clip, r, scale, tl | tr | bl | br),
            [on_grid_clip]
        );
        assert_eq!(clip_rects(clip, 0.0, scale), [on_grid_clip]);
    }
    // Bits besides the corners are not the clip's.
    let clip = [0.0, 0.0, 200.0, 100.0];
    assert_eq!(
        cornered_clip_rects(clip, 24.0, 1.0, tr | br | protocol::ANCHOR_RIGHT | 256),
        cornered_clip_rects(clip, 24.0, 1.0, tr | br)
    );
}

#[test]
fn a_cornered_clip_goes_to_the_bridge_as_any_clip() {
    let host = Host::start();
    let mut client = host.client();
    let own = OwnWindow::new();
    let cornered = |rounded| WindowUpdate {
        clip: clip(own.0).clip.with_corners(rounded),
        ..entry(own.0, Show::Keep)
    };
    for rounded in [
        Corners::ALL,
        Corners::LEFT,
        Corners::RIGHT,
        Corners::NONE,
        Corners::LEFT.and(Corners::TOP),
    ] {
        assert_eq!(
            update(&mut client, &[cornered(rounded)]),
            [Moved],
            "{rounded:?}"
        );
    }
    assert_eq!(update(&mut client, &[unclip(own.0)]), [Moved]);
}
