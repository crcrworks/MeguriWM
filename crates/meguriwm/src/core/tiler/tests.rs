use super::pointer::FocusRequest;
use super::*;
use crate::{border, bridge, core::inbox::Move};
use meguri_core::{
    ActivationPolicy, AppInfo, Display, DisplayId, Event, Scope, ServerNotice, ServerWindow,
    Settings, SpaceId, Toggle, WindowTags,
};
use meguri_core::{FollowSettings, Rect, TilingConfig, WindowRule, window_rule};
use meguri_dock::{Show, WindowUpdate};
use std::sync::mpsc;

const STANDARD: u64 = WindowTags::DOCUMENT | WindowTags::TILE_CAPABLE;
const PID: Pid = Pid(10);

/// A tiler with one tile, window 1 of app 10 on a display of 1000 × 630, with
/// focus requests and bridge requests caught.
struct Rig {
    tiler: Tiler,
    world: World,
    focuses: mpsc::Receiver<FocusRequest>,
    requests: mpsc::Receiver<bridge::Request>,
}

fn window(id: u32, level: i32, parent: Option<u32>, bounds: Rect) -> ServerWindow {
    ServerWindow {
        id: WindowId(id),
        pid: PID,
        bounds,
        level,
        alpha: 1.0,
        parent: parent.map(WindowId),
        tags: WindowTags(STANDARD),
        on_screen: true,
        title: None,
    }
}

impl Rig {
    fn new() -> Self {
        let mut world = World::new();
        world.apply(Event::DisplaysChanged(vec![Display {
            id: DisplayId(1),
            monitor: Monitor::named("1"),
            name: String::new(),
            bounds: Rect::new(0.0, 0.0, 1000.0, 630.0),
            visible: Rect::new(0.0, 30.0, 1000.0, 600.0),
            current_space: Some(SpaceId(7)),
            scale: 1.0,
        }]));
        world.apply(Event::AppLaunched {
            app: AppInfo {
                pid: PID,
                bundle_id: Some("dev.meguri.fixture".into()),
                name: "Fixture".into(),
                policy: ActivationPolicy::Regular,
                hidden: false,
            },
            initial: true,
        });
        world.apply(Event::InitialAppsListed);
        let tiling = Tiling::new(
            Scope::bundles(["dev.meguri.fixture".to_owned()]),
            Settings::default(),
        );
        let (bridge, requests) = mpsc::channel();
        let (mut tiler, _) = Tiler::new(tiling, Placer::linked(bridge));
        let (focus, focuses) = mpsc::channel();
        tiler.focuser = Some(Focuser(focus));
        let mut rig = Rig {
            tiler,
            world,
            focuses,
            requests,
        };
        rig.add([window(1, 0, None, Rect::new(0.0, 30.0, 1000.0, 600.0))]);
        rig
    }

    fn add(&mut self, windows: impl IntoIterator<Item = ServerWindow>) {
        self.world.apply(Event::ServerWindows {
            windows: windows.into_iter().collect(),
            titles: true,
        });
        self.tiler.tiling.update(&self.world);
    }

    fn apply(&mut self, event: Event) {
        self.world.apply(event);
        self.tiler.tiling.update(&self.world);
    }

    fn key(&mut self, id: u32) {
        self.world.apply(Event::FocusedWindowChanged {
            pid: PID,
            id: Some(WindowId(id)),
        });
    }

    /// The pointer moving at `y` through `moves`: an x, and the window under it.
    fn point(&mut self, y: f64, moves: &[(f64, Option<u32>)]) -> Vec<Action> {
        let t = Instant::now();
        let moves: Vec<Move> = moves
            .iter()
            .map(|&(x, under)| (t, Point { x, y }, under.map(WindowId)))
            .collect();
        let mut actions = Vec::new();
        self.tiler.follow_mouse(&self.world, &moves, &mut actions);
        actions
    }

    /// The windows asked to be focused since the last call, and whether the
    /// focus is to be reported.
    fn focus_requests(&self) -> Vec<(u32, bool)> {
        self.focuses
            .try_iter()
            .map(|(pid, id, report)| {
                assert_eq!(pid, PID);
                (id.0, report)
            })
            .collect()
    }

    fn updates(&self) -> Vec<WindowUpdate> {
        self.requests
            .try_iter()
            .filter_map(|r| match r {
                bridge::Request::Update { updates, .. } => Some(updates),
                _ => None,
            })
            .flatten()
            .collect()
    }

    fn follow(&mut self, settings: FollowSettings) {
        self.tiler.hover.set_settings(settings);
        self.tiler.report_moves();
    }

    fn reconfigure(&mut self, change: impl FnOnce(&mut TilingConfig)) {
        let mut config = self.tiler.tiling.config().clone();
        change(&mut config);
        self.tiler.tiling.configure(config);
        self.tiler.report_moves();
    }

    fn shadows(&mut self, enabled: bool, rules: Vec<meguri_core::ShadowRule>) {
        self.tiler.shadows = enabled;
        self.reconfigure(|c| c.shadow_rules = rules);
    }

    fn drag(&mut self, id: u32, from: Point, to: Point) {
        let id = WindowId(id);
        assert!(
            self.tiler
                .tiling
                .begin_drag(&self.world, Grab::Move, id, from)
        );
        self.tiler.drag_to = Some(to);
        self.tiler
            .follow_drag(&self.world, Instant::now(), true, &(), &mut Vec::new());
        assert_eq!(self.tiler.tiling.carrying(), Some(id));
    }
}

fn shows<T>(updates: &[WindowUpdate], pick: impl Fn(&WindowUpdate) -> Option<T>) -> Vec<T> {
    updates.iter().filter_map(pick).collect()
}

fn followed(ids: &[u32]) -> Vec<Action> {
    ids.iter()
        .map(|&id| Action::FollowedMouse(WindowId(id)))
        .collect()
}

#[test]
fn borders_are_grouped_once_made_and_again_once_the_bridge_is_back() {
    let mut rig = Rig::new();
    rig.world.take_listing();
    rig.world.take_reads();
    rig.world.apply(Event::ActiveSpaceChanged);
    assert!(rig.world.is_synced());
    let (mut borders, _painter) = Borders::detached();
    let pass = |rig: &mut Rig, borders: &mut Borders| {
        rig.tiler
            .update_borders(borders, &rig.world, &[], Instant::now());
        shows(&rig.updates(), |u| match u.show {
            Show::Group { window } => Some((u.window, window)),
            _ => None,
        })
    };
    assert_eq!(pass(&mut rig, &mut borders), [], "not made yet");
    borders.answer(border::Reply::Made {
        id: WindowId(1),
        make: 0,
        window: 100,
    });
    assert_eq!(pass(&mut rig, &mut borders), [(100, 1)]);
    assert_eq!(pass(&mut rig, &mut borders), []);
    rig.tiler.placer.reply(
        bridge::Reply::Up,
        &HashMap::new(),
        Instant::now(),
        &mut Vec::new(),
    );
    assert_eq!(pass(&mut rig, &mut borders), [(100, 1)], "back");
    assert_eq!(pass(&mut rig, &mut borders), []);

    // A group refused is warned of only for a window still there.
    let refuse = |rig: &mut Rig, borders: &mut Borders, window: u32| {
        rig.tiler.placer.reply(
            bridge::Reply::Updated {
                batch: 0,
                updates: vec![WindowUpdate {
                    window: 100,
                    move_to: None,
                    show: Show::Group { window },
                    sublevel: None,
                }],
                statuses: vec![meguri_dock::MoveStatus::Refused],
                timing: bridge::Timing::at(Instant::now()),
            },
            &HashMap::new(),
            Instant::now(),
            &mut Vec::new(),
        );
        pass(rig, borders);
        rig.tiler.placer.group_warned()
    };
    assert!(!refuse(&mut rig, &mut borders, 9), "window 9 is gone");
    assert!(refuse(&mut rig, &mut borders, 1), "window 1 is there");
}

#[test]
fn a_window_of_the_app_in_front_is_raised_through_the_app() {
    let mut rig = Rig::new();
    rig.add([window(2, 0, None, Rect::new(0.0, 30.0, 500.0, 600.0))]);
    let (one, two) = (WindowId(1), WindowId(2));
    // No app in front: WindowServer's focus is enough.
    rig.tiler.focus(&rig.world, two, &mut Vec::new());
    assert_eq!(rig.focus_requests(), [(2, false)]);
    assert!(rig.tiler.raise_in_app.is_empty());
    // 2 counts as key until its focus comes: its app's other window is raised.
    rig.tiler.focus(&rig.world, one, &mut Vec::new());
    assert_eq!(std::mem::take(&mut rig.tiler.raise_in_app), [(PID, one)]);
    rig.world.apply(Event::AppActivated(PID));
    rig.tiler.focus(&rig.world, two, &mut Vec::new());
    assert_eq!(rig.tiler.raise_in_app, [(PID, two)]);
}

#[test]
fn the_pointer_focuses_the_window_in_scope_under_it() {
    let mut rig = Rig::new();
    rig.follow(FollowSettings::default());
    assert!(rig.tiler.handles.follows.load(Ordering::Relaxed));
    let actions = rig.point(300.0, &[(100.0, Some(1)), (101.0, Some(1))]);
    assert_eq!(actions, followed(&[1]));
    assert_eq!(rig.focus_requests(), [(1, false)]);
    assert_eq!(rig.point(300.0, &[(102.0, Some(1))]), []);
    assert_eq!(rig.point(300.0, &[(103.0, Some(99)), (104.0, None)]), []);
    assert_eq!(rig.focus_requests(), []);
    // Moves are reported while the pointer focuses windows or displays.
    rig.follow(FollowSettings {
        mode: meguri_core::FollowMouse::Separate,
        ..FollowSettings::default()
    });
    assert!(!rig.tiler.handles.follows.load(Ordering::Relaxed));
    rig.tiler.displays_seen(2);
    assert!(rig.tiler.handles.follows.load(Ordering::Relaxed));
    rig.reconfigure(|c| c.monitors.mouse_focuses = false);
    assert!(!rig.tiler.handles.follows.load(Ordering::Relaxed));
}

#[test]
fn monitor_focus_is_reported_once_per_change() {
    let mut rig = Rig::new();
    let first = rig.world.displays()[0].clone();
    let second = Display {
        id: DisplayId(2),
        monitor: Monitor::named("monitor-focus-second"),
        bounds: Rect::new(1000.0, 0.0, 1000.0, 630.0),
        visible: Rect::new(1000.0, 30.0, 1000.0, 600.0),
        ..first.clone()
    };
    let (send, focused) = mpsc::channel();
    rig.tiler.on_monitor_focused = Some(Box::new(move |monitor| send.send(monitor).unwrap()));
    let observe = |rig: &mut Rig, displays: Option<Vec<Display>>| {
        if let Some(displays) = displays {
            rig.apply(Event::DisplaysChanged(displays));
        }
        rig.tiler.observe_focus(&rig.world);
        rig.tiler.observe_focus(&rig.world);
        focused.try_iter().collect::<Vec<_>>()
    };
    assert_eq!(
        observe(&mut rig, Some(vec![first.clone(), second.clone()])),
        [first.monitor]
    );
    let focus_second = Command::FocusMonitor(meguri_core::MonitorRef::Named(
        meguri_core::Label::new(&second.monitor.uuid()),
    ));
    rig.tiler.tiling.command(&rig.world, focus_second, None);
    assert_eq!(observe(&mut rig, None), [second.monitor]);
    rig.tiler.tiling.command(&rig.world, focus_second, None);
    assert_eq!(observe(&mut rig, None), []);
    assert_eq!(
        observe(&mut rig, Some(vec![first.clone()])),
        [first.monitor]
    );
    assert_eq!(observe(&mut rig, Some(Vec::new())), []);
    assert_eq!(
        observe(&mut rig, Some(vec![first.clone()])),
        [first.monitor]
    );
}

/// Over another window the pointer still focuses, once until that focus comes.
/// A popup's focus can come before WindowServer's notice of it: until it is
/// read, the pointer waits.
#[test]
fn a_popup_keeps_the_pointer_from_focusing_the_window_it_opened_from() {
    let mut rig = Rig::new();
    let (tile, other, popup) = (1, 2, 50);
    rig.add([window(other, 0, None, Rect::new(500.0, 30.0, 500.0, 600.0))]);
    rig.world.apply(Event::AppActivated(PID));
    rig.follow(FollowSettings::default());
    rig.key(tile);
    rig.key(popup);
    assert!(rig.world.focus_unread());
    assert_eq!(
        rig.point(300.0, &[(100.0, Some(tile)), (101.0, Some(tile))]),
        []
    );
    assert_eq!(rig.world.take_reads().ids, [WindowId(popup)]);
    rig.add([window(
        popup,
        0,
        Some(tile),
        Rect::new(100.0, 60.0, 300.0, 200.0),
    )]);
    assert!(!rig.world.focus_unread());
    assert_eq!(rig.world.focused_window(), None);

    assert_eq!(rig.point(300.0, &[(102.0, Some(tile))]), []);
    assert_eq!(rig.point(300.0, &[(103.0, Some(popup))]), []);
    assert_eq!(rig.focus_requests(), []);
    assert_eq!(
        rig.point(300.0, &[(600.0, Some(other))]),
        followed(&[other])
    );
    assert_eq!(rig.point(300.0, &[(601.0, Some(other))]), []);
    assert_eq!(rig.focus_requests(), [(other, false)]);
    // It came. The popup is key again, and closes while the app still reports
    // it: then it belongs to no window, and the pointer focuses its window.
    rig.key(other);
    rig.point(300.0, &[(602.0, Some(other))]);
    rig.key(popup);
    assert_eq!(rig.point(300.0, &[(104.0, Some(tile))]), []);
    rig.world.apply(Event::Server {
        notice: ServerNotice::RemovedFromSpace,
        id: WindowId(popup),
    });
    assert_eq!(rig.point(300.0, &[(105.0, Some(tile))]), followed(&[tile]));
    assert_eq!(rig.focus_requests(), [(tile, false)]);
}

#[test]
fn with_a_popup_key_going_to_a_floating_window_does_not_focus_it() {
    let mut rig = Rig::new();
    let (tile, float, popup) = (1, 3, 50);
    rig.add([
        window(float, 3, None, Rect::new(600.0, 100.0, 200.0, 200.0)),
        window(popup, 0, Some(tile), Rect::new(100.0, 60.0, 300.0, 200.0)),
    ]);
    assert!(!rig.tiler.tiling.is_tiled(WindowId(float)));
    rig.world.apply(Event::AppActivated(PID));
    rig.key(tile);
    rig.key(popup);
    rig.follow(FollowSettings {
        mode: meguri_core::FollowMouse::Disabled,
        ..FollowSettings::default()
    });
    let across = |x: f64| [(x, Some(tile)), (x + 550.0, Some(float))];
    assert_eq!(rig.point(150.0, &across(100.0)), []);
    rig.key(tile);
    rig.world.apply(Event::Server {
        notice: ServerNotice::RemovedFromSpace,
        id: WindowId(popup),
    });
    assert_eq!(rig.point(150.0, &across(101.0)), followed(&[float]));
    assert_eq!(rig.focus_requests(), [(float, false)]);
}

#[test]
fn a_tile_in_front_of_a_floating_window_is_not_focused_over_it() {
    let mut rig = Rig::new();
    let (tile, float) = (1, 2);
    rig.add([window(
        float,
        0,
        None,
        Rect::new(200.0, 100.0, 300.0, 300.0),
    )]);
    let effect = rig.tiler.tiling.command(
        &rig.world,
        Command::Float(Toggle::On),
        Some(WindowId(float)),
    );
    assert_eq!(effect, Effect::Relayout);
    rig.tiler.tiling.update(&rig.world);
    rig.follow(FollowSettings::default());
    rig.point(300.0, &[(100.0, Some(tile)), (101.0, Some(tile))]);
    assert_eq!(rig.focus_requests(), [(tile, false)]);
    // With sublevels, WindowServer's window is the one shown.
    assert_eq!(rig.point(300.0, &[(299.0, Some(tile))]), []);
    rig.tiler.placer.set_layers(false);
    assert_eq!(rig.point(300.0, &[(300.0, Some(tile))]), followed(&[float]));
    assert_eq!(rig.point(300.0, &[(301.0, Some(float))]), []);
    assert_eq!(rig.focus_requests(), [(float, false)]);
    // Without raises (the bridge gone), the tile may really be in front.
    drop(std::mem::replace(&mut rig.requests, mpsc::channel().1));
    rig.tiler.placer.raise(WindowId(float), None);
    assert!(!rig.tiler.placer.raises());
    rig.point(300.0, &[(302.0, Some(tile))]);
    assert_eq!(rig.focus_requests(), [(tile, false)]);
}

/// Opacity follows the focus and shadows the config; a window away keeps what it
/// has, and one gone gets the default back so that the bridge forgets it.
#[test]
fn windows_rest_and_shade_as_their_focus_and_the_config_say() {
    let mut rig = Rig::new();
    rig.add([window(2, 0, None, Rect::new(200.0, 100.0, 300.0, 300.0))]);
    let dress = |rig: &mut Rig| {
        rig.tiler.rest_windows(&rig.world);
        rig.tiler.shade_windows(&rig.world);
        let updates = rig.updates();
        let alphas = shows(&updates, |u| match u.show {
            Show::Opacity { alpha } => Some((u.window, alpha)),
            _ => None,
        });
        let shadows = shows(&updates, |u| match u.show {
            Show::Shadow { shown } => Some((u.window, shown)),
            _ => None,
        });
        (alphas, shadows)
    };
    assert_eq!(dress(&mut rig), (vec![], vec![]), "the defaults");
    rig.tiler.opacity = config::Opacity {
        active: 1.0,
        inactive: 0.8,
    };
    rig.shadows(false, Vec::new());
    rig.world.apply(Event::AppActivated(PID));
    rig.key(1);
    assert_eq!(
        dress(&mut rig),
        (vec![(2, 0.8)], vec![(1, false), (2, false)])
    );
    rig.key(2);
    assert_eq!(dress(&mut rig), (vec![(1, 0.8), (2, 1.0)], vec![]));

    // A window rule on the focus, and a workspace rule above it.
    let mut focused = window_rule::Match::default();
    focused.set(window_rule::Prop::Focus(true));
    rig.reconfigure(|c| {
        c.window_rules = vec![WindowRule {
            matcher: focused,
            statics: Vec::new(),
            dynamics: vec![window_rule::Dynamic::NoShadow(true)],
        }];
    });
    rig.shadows(true, Vec::new());
    assert_eq!(dress(&mut rig), (vec![], vec![(1, true)]));
    rig.key(1);
    assert_eq!(
        dress(&mut rig),
        (vec![(1, 1.0), (2, 0.8)], vec![(1, false), (2, true)])
    );
    let rule = meguri_core::ShadowRule {
        filter: meguri_core::Filter::parse("1").unwrap(),
        no_shadow: true,
    };
    rig.shadows(true, vec![rule]);
    assert_eq!(dress(&mut rig), (vec![], vec![(2, false)]));
    rig.shadows(true, Vec::new());
    rig.reconfigure(|c| c.window_rules.clear());
    assert_eq!(dress(&mut rig), (vec![], vec![(1, true), (2, true)]));

    // Away, a window keeps what it has, and comes back with it.
    let mut minimized = window(2, 0, None, Rect::new(200.0, 100.0, 300.0, 300.0));
    minimized.tags = WindowTags(STANDARD | WindowTags::MINIATURIZED);
    rig.add([minimized]);
    assert!(rig.tiler.tiling.is_away(WindowId(2)));
    rig.shadows(false, Vec::new());
    assert_eq!(dress(&mut rig), (vec![], vec![(1, false)]), "minimized");
    rig.shadows(true, Vec::new());
    assert_eq!(dress(&mut rig), (vec![], vec![(1, true)]));
    rig.add([window(2, 0, None, Rect::new(200.0, 100.0, 300.0, 300.0))]);
    assert_eq!(dress(&mut rig), (vec![], vec![]), "unminimized");
    rig.apply(Event::AppHidden(PID));
    assert!(rig.tiler.tiling.is_away(WindowId(1)));
    rig.shadows(false, Vec::new());
    assert_eq!(dress(&mut rig), (vec![], vec![]), "hidden");
    rig.shadows(true, Vec::new());
    rig.apply(Event::AppShown(PID));
    assert_eq!(dress(&mut rig), (vec![], vec![]), "shown again");
    rig.key(2);
    rig.shadows(false, Vec::new());
    assert_eq!(
        dress(&mut rig),
        (vec![(1, 0.8), (2, 1.0)], vec![(1, false), (2, false)])
    );
    rig.apply(Event::Server {
        notice: ServerNotice::Destroyed,
        id: WindowId(1),
    });
    assert_eq!(
        dress(&mut rig),
        (vec![(1, 1.0)], vec![(1, true)]),
        "gone: back to the defaults"
    );
}

#[test]
fn windows_get_the_sublevels_of_their_layers() {
    let mut rig = Rig::new();
    rig.add([window(2, 0, None, Rect::new(200.0, 100.0, 300.0, 300.0))]);
    let layer = |rig: &mut Rig| {
        rig.tiler.layer_windows(&rig.world, &());
        shows(&rig.updates(), |u| Some((u.window, u.sublevel?)))
    };
    assert_eq!(layer(&mut rig), [(1, -20), (2, -20)]);
    for command in [Command::Float(Toggle::On), Command::Pin(Toggle::On)] {
        rig.tiler
            .tiling
            .command(&rig.world, command, Some(WindowId(2)));
        rig.tiler.tiling.update(&rig.world);
    }
    assert_eq!(layer(&mut rig), [(2, 3)]);
    // A tile carried goes with the floating windows.
    rig.drag(1, Point { x: 50.0, y: 300.0 }, Point { x: 40.0, y: 300.0 });
    rig.updates();
    assert_eq!(layer(&mut rig), [(1, 0)]);
    rig.tiler.end_drag(&rig.world, &mut Vec::new());
    assert_eq!(layer(&mut rig), [(1, -20)]);
    let mut minimized = window(1, 0, None, Rect::new(0.0, 30.0, 1000.0, 600.0));
    minimized.tags = WindowTags(STANDARD | WindowTags::MINIATURIZED);
    minimized.on_screen = false;
    rig.add([minimized]);
    assert!(rig.tiler.tiling.is_away(WindowId(1)));
    assert_eq!(layer(&mut rig), [], "away");
    rig.apply(Event::Server {
        notice: ServerNotice::Destroyed,
        id: WindowId(1),
    });
    assert_eq!(layer(&mut rig), [(1, 0)], "gone");
}

#[test]
fn a_window_picked_up_is_raised_again_once_it_is_focused() {
    let mut rig = Rig::new();
    let id = WindowId(1);
    let raised = |rig: &Rig| {
        shows(&rig.updates(), |u| {
            (u.show == Show::Raise).then_some(u.window)
        })
    };
    rig.drag(
        1,
        Point { x: 500.0, y: 300.0 },
        Point { x: 400.0, y: 300.0 },
    );
    assert_eq!(rig.focus_requests(), [(1, true)]);
    assert_eq!(raised(&rig), [1]);
    rig.tiler.focused(id, &());
    assert_eq!(raised(&rig), [1]);
    rig.tiler.focused(id, &());
    assert_eq!(raised(&rig), []);
    // Not once another focus was asked for, nor once it is let go of.
    rig.tiler.reraise = Some(id);
    rig.tiler.focus(&rig.world, id, &mut Vec::new());
    rig.tiler.focused(id, &());
    assert_eq!(raised(&rig), []);
    rig.tiler.reraise = Some(id);
    rig.tiler.end_drag(&rig.world, &mut Vec::new());
    rig.tiler.focused(id, &());
    assert_eq!(raised(&rig), []);
}

#[test]
fn drags_are_followed_and_a_window_let_go_goes_on_whatever_began_since() {
    let (a, b) = (WindowId(1), WindowId(2));
    let moving = Some((a, Grab::Move));
    let resizing = Some((a, Grab::Resize));
    assert_eq!(follow(None, None, None), (Follow::No, None));
    assert_eq!(follow(moving, None, None), (Follow::No, None));
    assert_eq!(follow(moving, Some(a), None), (Follow::Move(a), None));
    assert_eq!(follow(resizing, None, None), (Follow::Drag, None));
    assert_eq!(
        follow(None, None, Some((a, Grab::Resize))),
        (Follow::Release, None)
    );
    assert_eq!(
        follow(None, None, Some((a, Grab::Move))),
        (Follow::No, Some(a))
    );
    // Let go of and pressed again in one batch (or a lost release before the
    // next press): the window let go of still goes from where it is shown.
    let dropped = Some((b, Grab::Move));
    assert_eq!(follow(moving, None, dropped), (Follow::No, Some(b)));
    assert_eq!(follow(moving, Some(a), dropped), (Follow::Move(a), Some(b)));
    assert_eq!(follow(resizing, None, dropped), (Follow::Drag, Some(b)));
}
