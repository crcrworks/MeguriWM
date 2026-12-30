use super::*;

const STANDARD: u64 = WindowTags::DOCUMENT | WindowTags::TILE_CAPABLE;

fn app(pid: i32) -> AppInfo {
    AppInfo {
        pid: Pid(pid),
        bundle_id: Some(format!("test.app{pid}")),
        name: format!("App{pid}"),
        policy: ActivationPolicy::Regular,
        hidden: false,
    }
}

fn launch(world: &mut World, pid: i32, initial: bool) {
    world.apply(Event::AppLaunched {
        app: app(pid),
        initial,
    });
}

fn server(id: u32, pid: i32) -> ServerWindow {
    ServerWindow {
        id: WindowId(id),
        pid: Pid(pid),
        bounds: Rect::new(0.0, 30.0, 400.0, 300.0),
        level: 0,
        alpha: 1.0,
        parent: None,
        tags: WindowTags(STANDARD),
        on_screen: true,
        title: Some(format!("w{id}")),
    }
}

fn child(id: u32, pid: i32, parent: u32) -> ServerWindow {
    ServerWindow {
        parent: Some(WindowId(parent)),
        ..server(id, pid)
    }
}

fn tagged(id: u32, tags: u64) -> ServerWindow {
    ServerWindow {
        tags: WindowTags(tags),
        ..server(id, 1)
    }
}

fn read(windows: Vec<ServerWindow>) -> Event {
    Event::ServerWindows {
        windows,
        titles: true,
    }
}

fn reread(windows: Vec<ServerWindow>) -> Event {
    Event::ServerWindows {
        windows,
        titles: false,
    }
}

fn notice(notice: ServerNotice, id: u32) -> Event {
    Event::Server {
        notice,
        id: WindowId(id),
    }
}

fn reads(ids: &[u32], titles: bool) -> Reads {
    Reads {
        ids: ids.iter().map(|&id| WindowId(id)).collect(),
        titles,
    }
}

fn removed(id: u32, pid: i32) -> Change {
    Change::WindowRemoved {
        id: WindowId(id),
        pid: Pid(pid),
    }
}

fn discover(world: &mut World, windows: Vec<ServerWindow>) -> Vec<Change> {
    world.take_listing();
    world.apply(Event::WindowsListed(windows.iter().map(|s| s.id).collect()));
    assert!(world.take_reads().titles);
    world.apply(read(windows))
}

/// App 1 known, its windows `ids` tracked, nothing left to read.
fn tracking(ids: &[u32]) -> World {
    let mut w = World::new();
    launch(&mut w, 1, false);
    discover(&mut w, ids.iter().map(|&id| server(id, 1)).collect());
    w.take_reads();
    w.take_subscription();
    w
}

/// Apps 1 and 2, each with one window (10 and 20) it reports focused.
fn two_apps() -> World {
    let mut w = World::new();
    for pid in [1, 2] {
        launch(&mut w, pid, false);
        let id = pid as u32 * 10;
        discover(&mut w, vec![server(id, pid)]);
        w.apply(Event::AppObserved {
            pid: Pid(pid),
            focused: Some(WindowId(id)),
        });
    }
    w
}

fn focus(w: &mut World, pid: i32, id: u32) -> Vec<Change> {
    w.apply(Event::FocusedWindowChanged {
        pid: Pid(pid),
        id: Some(WindowId(id)),
    })
}

fn display(space: u64) -> Display {
    Display {
        id: crate::event::DisplayId(1),
        monitor: crate::event::Monitor::named("1"),
        name: String::new(),
        bounds: Rect::new(0.0, 0.0, 100.0, 100.0),
        visible: Rect::new(0.0, 0.0, 100.0, 100.0),
        current_space: Some(crate::event::SpaceId(space)),
        scale: 1.0,
        fullscreen_space: false,
    }
}

#[test]
fn synced_waits_for_the_listing_and_its_reads_but_not_for_ax() {
    let mut w = World::new();
    // Displays arrive before the apps; a listing then would find no known app.
    w.apply(Event::DisplaysChanged(vec![display(1)]));
    assert!(!w.wants_listing());
    launch(&mut w, 1, true);
    assert!(!w.take_listing(), "startup apps wait for the marker");
    assert!(
        w.apply(Event::InitialAppsListed).is_empty(),
        "not listed yet"
    );
    assert!(w.take_listing());
    // A failed listing is asked for again.
    w.request_listing();
    assert!(w.take_listing());
    assert!(w.apply(Event::WindowsListed(vec![WindowId(10)])).is_empty());
    let failed = w.take_reads();
    assert_eq!(failed, reads(&[10], true));
    w.retry_reads(failed);
    assert!(w.has_pending_reads());
    assert_eq!(w.take_reads(), reads(&[10], true), "still a candidate");
    assert_eq!(
        w.apply(read(vec![server(10, 1)])),
        vec![Change::WindowAdded(WindowId(10)), Change::Synced]
    );
    assert_eq!(w.app(Pid(1)).unwrap().observation, Observation::Pending);
    let c = w.apply(Event::AppObserved {
        pid: Pid(1),
        focused: None,
    });
    assert!(c.is_empty(), "Synced is emitted once");

    let mut w = World::new();
    launch(&mut w, 1, true);
    w.apply(Event::InitialAppsListed);
    assert!(w.take_listing());
    assert_eq!(
        w.apply(Event::WindowsListed(vec![])),
        vec![Change::Synced],
        "an empty listing syncs at once"
    );
}

#[test]
fn later_launches_and_display_changes_request_a_listing() {
    let mut w = World::new();
    w.apply(Event::InitialAppsListed);
    w.take_listing();
    launch(&mut w, 1, false);
    assert!(w.take_listing());
    launch(&mut w, 1, false);
    assert!(!w.take_listing(), "a repeated report");
    w.apply(Event::DisplaysChanged(vec![display(1)]));
    assert!(w.take_listing());
    w.apply(Event::DisplaysChanged(vec![display(1)]));
    assert!(!w.take_listing(), "unchanged");
    w.apply(Event::DisplaysChanged(vec![display(2)]));
    assert!(w.take_listing(), "another Space");
}

#[test]
fn only_top_level_document_or_floating_windows_of_known_apps_are_tracked() {
    let mut w = World::new();
    launch(&mut w, 1, false);
    let floating = ServerWindow {
        level: 3,
        ..tagged(13, WindowTags::FLOATING)
    };
    let c = discover(
        &mut w,
        vec![
            server(10, 1),
            child(11, 1, 10),
            tagged(12, 0),
            floating,
            server(14, 0),
            server(15, 2),
        ],
    );
    let skipped = |id, reason| Change::WindowSkipped {
        id: WindowId(id),
        pid: Pid(1),
        reason,
    };
    assert_eq!(
        c,
        vec![
            Change::WindowAdded(WindowId(10)),
            skipped(11, IgnoreReason::ChildWindow),
            skipped(12, IgnoreReason::NotAWindow),
            Change::WindowAdded(WindowId(13)),
        ],
        "windows of unknown owners are dropped silently"
    );
    assert_eq!(
        w.window(WindowId(10)).unwrap().title.as_deref(),
        Some("w10")
    );
    assert_eq!(
        w.take_subscription(),
        Some(vec![WindowId(10), WindowId(13)])
    );
    assert_eq!(w.take_subscription(), None);
}

#[test]
fn notices_reread_tracked_windows_and_discover_unknown_ones_joining_a_space() {
    let mut w = tracking(&[10, 11]);
    w.apply(Event::WindowsListed(vec![WindowId(10)]));
    assert!(!w.has_pending_reads(), "a listing rereads no known window");
    assert_eq!(w.windows().count(), 2, "nor removes an unlisted one");
    for id in [10, 20] {
        w.apply(notice(ServerNotice::AddedToSpace, id));
    }
    assert_eq!(w.take_reads(), reads(&[10, 20], true));
    for n in [
        ServerNotice::Moved,
        ServerNotice::Resized,
        ServerNotice::Reordered,
        ServerNotice::OrderedIn,
        ServerNotice::OrderedOut,
        ServerNotice::RemovedFromSpace,
    ] {
        for id in [10, 99] {
            w.apply(notice(n, id));
        }
        assert_eq!(w.take_reads(), reads(&[10], false), "{n:?}");
    }
}

#[test]
fn windows_go_when_destroyed_or_missing_twice_in_a_row() {
    let mut w = tracking(&[10, 11]);
    let destroy = notice(ServerNotice::Destroyed, 10);
    assert_eq!(w.apply(destroy.clone()), vec![removed(10, 1)]);
    assert!(w.apply(destroy).is_empty(), "idempotent");
    assert_eq!(w.take_subscription(), Some(vec![WindowId(11)]));

    let missing = || Event::ServerWindowsMissing(vec![WindowId(11)]);
    assert!(w.apply(missing()).is_empty(), "one absence only rereads");
    assert_eq!(w.take_reads().ids, vec![WindowId(11)]);
    w.apply(reread(vec![server(11, 1)]));
    w.apply(missing());
    assert!(w.window(WindowId(11)).is_some(), "absences not in a row");
    assert_eq!(w.apply(missing()), vec![removed(11, 1)]);
    assert!(!w.has_pending_reads());

    w.apply(Event::WindowsListed(vec![WindowId(20)]));
    let candidates = w.take_reads();
    assert!(
        w.apply(Event::ServerWindowsMissing(candidates.ids))
            .is_empty()
    );
    assert!(!w.has_pending_reads(), "missing candidates are dropped");
}

#[test]
fn failed_reads_put_windows_and_candidates_back() {
    let mut w = tracking(&[10]);
    w.retry_reads(reads(&[10, 20], false));
    assert_eq!(w.take_reads(), reads(&[10, 20], true));
}

#[test]
fn rereads_report_only_what_changed() {
    let mut w = tracking(&[10]);
    let at = |x: f64| ServerWindow {
        bounds: Rect::new(x, 30.0, 400.0, 300.0),
        title: None,
        ..server(10, 1)
    };
    assert!(w.apply(reread(vec![at(0.2)])).is_empty(), "noise");
    assert_eq!(
        w.apply(reread(vec![at(50.0)])),
        vec![Change::WindowFrame(WindowId(10))]
    );
    assert_eq!(
        w.window(WindowId(10)).unwrap().title.as_deref(),
        Some("w10"),
        "a read without titles keeps the title"
    );
    let kit_visible = ServerWindow {
        bounds: at(50.0).bounds,
        // KIT_VISIBLE flips with visibility; it is not part of the state.
        ..tagged(10, STANDARD | 1 << 13)
    };
    assert!(w.apply(reread(vec![kit_visible])).is_empty());
}

#[test]
fn minimizing_and_ordering_out_come_from_tags_and_attributes() {
    let mut w = tracking(&[10]);
    let minimized = ServerWindow {
        on_screen: false,
        ..tagged(10, STANDARD | WindowTags::MINIATURIZED)
    };
    assert_eq!(
        w.apply(reread(vec![minimized])),
        vec![
            Change::WindowMinimized(WindowId(10)),
            Change::WindowState(WindowId(10))
        ]
    );
    assert!(w.window(WindowId(10)).unwrap().minimized());
    assert_eq!(
        w.manage(WindowId(10)),
        Some(Manage::Ignore(IgnoreReason::Minimized))
    );
    let ordered_out = ServerWindow {
        on_screen: false,
        ..server(10, 1)
    };
    assert_eq!(
        w.apply(reread(vec![ordered_out])),
        vec![Change::WindowMinimized(WindowId(10))]
    );
    assert_eq!(
        w.manage(WindowId(10)),
        Some(Manage::Ignore(IgnoreReason::OffScreen))
    );
    assert_eq!(
        w.apply(reread(vec![server(10, 1)])),
        vec![Change::WindowState(WindowId(10))]
    );
    assert_eq!(w.manage(WindowId(10)), Some(Manage::Tile));
}

fn closing(w: &World, id: u32) -> bool {
    w.window(WindowId(id)).unwrap().closing
}

#[test]
fn a_destroyed_element_marks_the_window_closing_without_a_layout() {
    let mut w = tracking(&[10]);
    assert!(
        w.apply(Event::WindowElementDestroyed(WindowId(99)))
            .is_empty()
    );
    let changes = w.apply(Event::WindowElementDestroyed(WindowId(10)));
    assert_eq!(changes, vec![Change::WindowClosing(WindowId(10))]);
    assert!(!changes[0].lays_out());
    assert!(closing(&w, 10));
    assert!(
        w.apply(Event::WindowElementDestroyed(WindowId(10)))
            .is_empty(),
        "once"
    );
    assert!(!w.has_pending_reads(), "WindowServer says when it goes");
}

#[test]
fn a_closing_window_shown_or_focused_again_is_no_longer_closing() {
    let mut w = tracking(&[10]);
    w.apply(Event::WindowElementDestroyed(WindowId(10)));
    w.apply(notice(ServerNotice::AddedToSpace, 10));
    assert!(!closing(&w, 10), "added to space");

    let mut w = tracking(&[10]);
    w.apply(Event::WindowElementDestroyed(WindowId(10)));
    w.apply(Event::WindowElementCreated(WindowId(10)));
    assert!(!closing(&w, 10), "element created");

    // Restacking sibling windows delivers OrderedIn to the fading window too;
    // it must stay closing until it actually leaves and returns or is recreated.
    for notice_ in [ServerNotice::OrderedIn, ServerNotice::OrderedOut] {
        let mut w = tracking(&[10]);
        w.apply(Event::WindowElementDestroyed(WindowId(10)));
        w.apply(notice(notice_, 10));
        assert!(closing(&w, 10), "{notice_:?}");
    }

    let mut w = two_apps();
    w.apply(Event::WindowElementDestroyed(WindowId(10)));
    focus(&mut w, 1, 10);
    assert!(!closing(&w, 10), "focused");

    let mut w = tracking(&[10]);
    w.apply(Event::WindowElementDestroyed(WindowId(10)));
    let off = ServerWindow {
        on_screen: false,
        ..server(10, 1)
    };
    w.apply(reread(vec![off]));
    assert!(closing(&w, 10), "still off screen");
    w.apply(reread(vec![server(10, 1)]));
    assert!(!closing(&w, 10), "back on screen");
}

#[test]
fn refresh_visible_rereads_only_windows_on_screen_and_not_minimized() {
    let mut w = tracking(&[10, 11, 12]);
    w.apply(reread(vec![
        ServerWindow {
            on_screen: false,
            ..server(11, 1)
        },
        ServerWindow {
            on_screen: true,
            ..tagged(12, STANDARD | WindowTags::MINIATURIZED)
        },
    ]));
    w.take_reads();
    w.refresh_visible();
    assert_eq!(w.take_reads(), reads(&[10], false));
}

#[test]
fn a_window_becoming_one_on_all_spaces_is_no_longer_managed() {
    let mut w = tracking(&[10]);
    let sticky = tagged(10, STANDARD | WindowTags::ON_ALL_SPACES);
    assert_eq!(
        w.apply(reread(vec![sticky])),
        vec![Change::WindowState(WindowId(10))]
    );
    assert_eq!(
        w.manage(WindowId(10)),
        Some(Manage::Ignore(IgnoreReason::OnAllSpaces))
    );
}

#[test]
fn title_changes_from_ax_reread_the_title_from_the_server() {
    let mut w = tracking(&[10]);
    w.apply(Event::WindowTitleChanged(WindowId(99)));
    assert!(
        !w.has_pending_reads(),
        "untracked windows get a title when read"
    );
    assert!(w.apply(Event::WindowTitleChanged(WindowId(10))).is_empty());
    assert_eq!(w.take_reads(), reads(&[10], true));
    let titled = |title: Option<&str>| {
        read(vec![ServerWindow {
            title: title.map(Into::into),
            ..server(10, 1)
        }])
    };
    assert!(w.apply(titled(Some("w10"))).is_empty(), "unchanged");
    assert_eq!(
        w.apply(titled(Some("new"))),
        vec![Change::WindowTitle(WindowId(10))]
    );
    assert_eq!(
        w.apply(titled(None)),
        vec![Change::WindowTitle(WindowId(10))],
        "a title read can clear it"
    );
    w.apply(Event::WindowTitleChanged(WindowId(10)));
    let failed = w.take_reads();
    w.retry_reads(failed);
    assert!(w.take_reads().titles);
}

#[test]
fn termination_removes_windows_and_focus_and_later_events_change_nothing() {
    let mut w = World::new();
    launch(&mut w, 1, true);
    w.apply(Event::InitialAppsListed);
    w.apply(Event::AppActivated(Pid(1)));
    discover(&mut w, vec![server(10, 1)]);
    let c = w.apply(Event::AppObserved {
        pid: Pid(1),
        focused: Some(WindowId(10)),
    });
    assert_eq!(c, vec![Change::Focus(Some(WindowId(10)))]);
    // A repeated launch report refreshes the facts but keeps what was observed.
    let c = w.apply(Event::AppLaunched {
        app: AppInfo {
            hidden: true,
            ..app(1)
        },
        initial: true,
    });
    assert_eq!(c, vec![Change::AppHiddenChanged(Pid(1))]);
    let a = w.app(Pid(1)).unwrap();
    assert_eq!(a.observation, Observation::Ready);
    assert!(a.info.hidden);
    assert_eq!(w.focused_window(), Some(WindowId(10)));

    let c = w.apply(Event::AppTerminated(Pid(1)));
    assert!(c.contains(&Change::AppRemoved(Pid(1))));
    assert!(c.contains(&removed(10, 1)));
    assert!(c.contains(&Change::Focus(None)));
    assert_eq!(w.windows().count(), 0);
    let late = [
        Event::AppObserved {
            pid: Pid(1),
            focused: Some(WindowId(10)),
        },
        Event::WindowTitleChanged(WindowId(10)),
        Event::FocusedWindowChanged {
            pid: Pid(1),
            id: Some(WindowId(10)),
        },
        read(vec![server(11, 1)]),
    ];
    for event in late {
        assert!(w.apply(event).is_empty());
    }
    assert_eq!(w.windows().count(), 0);
}

#[test]
fn focus_follows_the_frontmost_app_and_its_confirmation() {
    let mut w = two_apps();
    assert_eq!(
        w.apply(Event::AppActivated(Pid(2))),
        vec![Change::Focus(Some(WindowId(20)))]
    );
    assert_eq!(
        w.apply(Event::AppActivated(Pid(1))),
        vec![Change::Focus(Some(WindowId(10)))]
    );
    assert!(!w.focus_confirmed());
    assert!(
        w.apply(Event::FocusedWindowChanged {
            pid: Pid(2),
            id: None
        })
        .is_empty(),
        "background app focus does not change global focus"
    );
    assert_eq!(
        focus(&mut w, 1, 10),
        vec![Change::FocusConfirmed(Some(WindowId(10)))],
        "the same window, confirmed after activation"
    );
    assert!(w.focus_confirmed());
    assert!(focus(&mut w, 1, 10).is_empty(), "confirmed already");

    let mut w = World::new();
    launch(&mut w, 1, false);
    w.apply(Event::AppActivated(Pid(1)));
    assert!(focus(&mut w, 1, 10).is_empty(), "10 is not tracked yet");
    assert_eq!(
        discover(&mut w, vec![server(10, 1)]),
        vec![
            Change::WindowAdded(WindowId(10)),
            Change::Focus(Some(WindowId(10)))
        ]
    );
}

#[test]
fn a_key_child_window_belongs_to_the_tracked_window_it_is_attached_to() {
    let mut w = World::new();
    launch(&mut w, 1, false);
    launch(&mut w, 2, false);
    w.apply(Event::AppActivated(Pid(1)));
    discover(&mut w, vec![server(10, 1), server(13, 1), server(20, 2)]);
    w.apply(Event::AppObserved {
        pid: Pid(2),
        focused: Some(WindowId(20)),
    });
    focus(&mut w, 1, 10);
    assert_eq!(w.focused_toplevel(), Some(WindowId(10)));
    assert_eq!(focus(&mut w, 1, 11), vec![Change::Focus(None)]);
    assert_eq!(w.focused_toplevel(), None);
    w.apply(notice(ServerNotice::AddedToSpace, 11));
    let c = w.apply(read(vec![child(11, 1, 10), child(12, 1, 11)]));
    assert!(
        !c.iter().any(|c| matches!(c, Change::Focus(_))),
        "the focused window is still none: {c:?}"
    );
    assert_eq!(w.focused_window(), None);
    assert_eq!(w.focused_toplevel(), Some(WindowId(10)));
    focus(&mut w, 1, 12);
    assert_eq!(w.focused_toplevel(), Some(WindowId(10)), "a popup's popup");
    w.apply(Event::AppActivated(Pid(2)));
    assert_eq!(w.focused_toplevel(), Some(WindowId(20)));
    w.apply(Event::AppActivated(Pid(1)));
    assert_eq!(w.focused_toplevel(), Some(WindowId(10)));
    w.apply(reread(vec![child(13, 1, 10)]));
    focus(&mut w, 1, 13);
    assert_eq!(w.focused_window(), Some(WindowId(13)));
    assert_eq!(w.focused_toplevel(), Some(WindowId(10)));
    w.apply(read(vec![child(31, 1, 32), child(32, 1, 31)]));
    focus(&mut w, 1, 31);
    assert_eq!(w.focused_toplevel(), None, "a cycle ends");
}

#[test]
fn what_a_child_window_is_attached_to_is_forgotten_as_it_goes() {
    let mut w = World::new();
    launch(&mut w, 1, false);
    launch(&mut w, 2, false);
    let mut windows = vec![server(10, 1), server(20, 2), child(21, 2, 20)];
    windows.extend((11..=15).map(|id| child(id, 1, 10)));
    discover(&mut w, windows);
    let known = |w: &World| w.children.keys().map(|id| id.0).collect::<Vec<_>>();
    assert_eq!(known(&w), [11, 12, 13, 14, 15, 21]);
    w.apply(notice(ServerNotice::RemovedFromSpace, 11));
    w.apply(notice(ServerNotice::Destroyed, 12));
    assert_eq!(known(&w), [13, 14, 15, 21]);
    for id in [11, 13, 14, 15] {
        w.apply(notice(ServerNotice::AddedToSpace, id));
    }
    assert_eq!(w.take_reads().ids.len(), 4);
    let c = w.apply(read(vec![child(11, 1, 10), tagged(14, 0), server(15, 1)]));
    assert!(c.contains(&Change::WindowAdded(WindowId(15))));
    w.apply(Event::ServerWindowsMissing(vec![WindowId(13)]));
    assert_eq!(known(&w), [11, 21]);
    w.apply(Event::AppTerminated(Pid(2)));
    assert_eq!(known(&w), [11]);
    w.apply(notice(ServerNotice::Destroyed, 10));
    assert!(known(&w).is_empty());
}

/// Tags as the fixture's windows had them (macOS 26.2), and what each becomes.
#[test]
fn classification() {
    let mut w = World::new();
    launch(&mut w, 1, false);
    let kit_visible = 1 << 13;
    let ignores_cycle = 1 << 18;
    let cases = [
        ("resizable standard window", server(1, 1), Manage::Tile),
        (
            "fixed-size window",
            tagged(2, WindowTags::DOCUMENT | kit_visible),
            Manage::Float(FloatReason::NotTileCapable),
        ),
        (
            "floating utility panel, or a window raised to its level",
            ServerWindow {
                level: 3,
                ..tagged(3, WindowTags::FLOATING | kit_visible | ignores_cycle)
            },
            Manage::Float(FloatReason::Floating),
        ),
        (
            // Shown, but no longer attached once its opening animation ends.
            "sheet after its opening animation",
            ServerWindow {
                on_screen: false,
                title: None,
                ..tagged(5, WindowTags::DOCUMENT | ignores_cycle)
            },
            Manage::Ignore(IgnoreReason::OffScreen),
        ),
        (
            "status-level window",
            ServerWindow {
                level: 25,
                ..server(6, 1)
            },
            Manage::Ignore(IgnoreReason::Level(25)),
        ),
        (
            "fullscreen window",
            tagged(7, STANDARD | WindowTags::FULL_SCREEN),
            Manage::Ignore(IgnoreReason::NativeFullscreen),
        ),
        (
            "Quick Look preview on all Spaces",
            tagged(9, STANDARD | WindowTags::ON_ALL_SPACES),
            Manage::Ignore(IgnoreReason::OnAllSpaces),
        ),
        (
            "window of a hidden app",
            ServerWindow {
                on_screen: false,
                ..tagged(8, STANDARD | WindowTags::HIDDEN)
            },
            Manage::Ignore(IgnoreReason::AppHidden),
        ),
    ];
    discover(&mut w, cases.iter().map(|(_, s, _)| s.clone()).collect());
    for (name, s, expected) in cases {
        assert_eq!(w.manage(s.id), Some(expected), "{name}");
    }
    w.apply(reread(vec![child(1, 1, 2)]));
    assert_eq!(
        w.manage(WindowId(1)),
        Some(Manage::Ignore(IgnoreReason::ChildWindow))
    );
    w.apply(reread(vec![tagged(2, 0)]));
    assert_eq!(
        w.manage(WindowId(2)),
        Some(Manage::Ignore(IgnoreReason::NotAWindow))
    );
    w.apply(Event::AppHidden(Pid(1)));
    assert_eq!(
        w.manage(WindowId(3)),
        Some(Manage::Ignore(IgnoreReason::AppHidden))
    );

    let mut w = World::new();
    w.apply(Event::AppLaunched {
        app: AppInfo {
            policy: ActivationPolicy::Accessory,
            ..app(1)
        },
        initial: false,
    });
    discover(&mut w, vec![server(10, 1)]);
    assert_eq!(
        w.manage(WindowId(10)),
        Some(Manage::Ignore(IgnoreReason::NonRegularApp))
    );
}

#[test]
fn focus_confirmation_for_untracked_or_none_windows_emits_layout_change() {
    // Unchanged `None` -> `None` confirmation emits FocusConfirmed(None).
    let mut w = World::new();
    launch(&mut w, 1, false);
    w.apply(Event::AppActivated(Pid(1)));
    assert_eq!(
        w.apply(Event::FocusedWindowChanged {
            pid: Pid(1),
            id: None,
        }),
        vec![Change::FocusConfirmed(None)]
    );

    // Unread focus read resolving as WindowSkipped across separate batches emits FocusConfirmed(None).
    let mut w = World::new();
    launch(&mut w, 1, false);
    w.apply(Event::AppActivated(Pid(1)));
    assert!(focus(&mut w, 1, 370).is_empty(), "370 is unread");
    let reads = w.take_reads();
    assert_eq!(reads.ids, vec![WindowId(370)]);
    let changes = w.apply(read(vec![tagged(370, 0)]));
    assert!(
        changes.contains(&Change::FocusConfirmed(None)),
        "skipped focus read should confirm None: {changes:?}"
    );
    assert!(changes.iter().any(Change::lays_out));

    // Unread focus read resolving as ServerWindowsMissing across separate batches emits FocusConfirmed(None).
    let mut w = World::new();
    launch(&mut w, 1, false);
    w.apply(Event::AppActivated(Pid(1)));
    assert!(focus(&mut w, 1, 371).is_empty(), "371 is unread");
    let reads = w.take_reads();
    assert_eq!(reads.ids, vec![WindowId(371)]);
    let changes = w.apply(Event::ServerWindowsMissing(vec![WindowId(371)]));
    assert_eq!(changes, vec![Change::FocusConfirmed(None)]);
    assert!(changes.iter().any(Change::lays_out));
}
