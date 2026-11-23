use super::pointer::FocusRequest;
use super::*;
use crate::{border, bridge, core::inbox::Move};
use meguri_core::{
    ActivationPolicy, AppInfo, Display, DisplayId, Event, Monitor, Scope, ServerNotice,
    ServerWindow, Settings, SpaceId, Toggle, WindowTags,
};
use meguri_core::{FollowSettings, Rect, TilingConfig, WindowRule, window_rule};
use meguri_dock::{Clip, Fit, Show, WindowUpdate};
use std::sync::{Arc, atomic::Ordering, mpsc};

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
            fullscreen_space: false,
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
        radius: 9.0,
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
                    fit: Fit::Scale,
                    clip: Clip::Keep,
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
    rig.tiler.on_event = Some(Box::new(move |event| send.send(event).unwrap()));
    let observe = |rig: &mut Rig, displays: Option<Vec<Display>>| {
        if let Some(displays) = displays {
            rig.apply(Event::DisplaysChanged(displays));
        }
        rig.tiler.observe_focus(&rig.world);
        rig.tiler.observe_focus(&rig.world);
        focused
            .try_iter()
            .filter_map(|event| match event {
                CoreEvent::MonitorFocused(monitor) => Some(monitor),
                _ => None,
            })
            .collect::<Vec<_>>()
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
    assert_eq!(
        layer(&mut rig),
        [(2, meguri_core::Layer::Pinned.sublevel())]
    );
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
    let raised = |rig: &Rig| -> Vec<u32> {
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
    assert!(raised(&rig).is_empty());
    // Not once another focus was asked for, nor once it is let go of.
    rig.tiler.reraise = Some(id);
    rig.tiler.focus(&rig.world, id, &mut Vec::new());
    rig.tiler.focused(id, &());
    assert!(raised(&rig).is_empty());
    rig.tiler.reraise = Some(id);
    rig.tiler.end_drag(&rig.world, &mut Vec::new());
    rig.tiler.focused(id, &());
    assert!(raised(&rig).is_empty());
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

/// A rig whose world is synced, with what it reports caught.
fn reporting() -> (Rig, mpsc::Receiver<CoreEvent>) {
    let mut rig = Rig::new();
    let (send, events) = mpsc::channel();
    rig.tiler.on_event = Some(Box::new(move |event| send.send(event).unwrap()));
    rig.tiler.observe_focus(&rig.world);
    assert!(!rig.world.is_synced());
    assert_eq!(
        events.try_iter().collect::<Vec<_>>(),
        [CoreEvent::MonitorFocused(Monitor::named("1"))],
        "no window is compared before the world is synced"
    );
    rig.world.take_listing();
    rig.world.take_reads();
    rig.world.apply(Event::ActiveSpaceChanged);
    assert!(rig.world.is_synced());
    (rig, events)
}

/// What the config is told of: the events for IPC alone are left out.
fn observed(rig: &mut Rig, events: &mpsc::Receiver<CoreEvent>) -> Vec<CoreEvent> {
    observed_all(rig, events)
        .into_iter()
        .filter(CoreEvent::reaches_config)
        .collect()
}

fn observed_all(rig: &mut Rig, events: &mpsc::Receiver<CoreEvent>) -> Vec<CoreEvent> {
    rig.tiler.tiling.update(&rig.world);
    rig.tiler.observe_focus(&rig.world);
    events.try_iter().collect()
}

/// Window `id` as the observer last saw it.
fn info(rig: &Rig, id: u32) -> crate::query::WindowInfo {
    rig.tiler.observer.window(WindowId(id)).unwrap().clone()
}

#[test]
fn the_windows_there_at_first_open_none() {
    let (mut rig, events) = reporting();
    rig.apply(Event::AppActivated(PID));
    rig.key(1);
    assert_eq!(observed(&mut rig, &events), []);
    assert_eq!(observed(&mut rig, &events), []);
}

#[test]
fn windows_opened_and_closed_are_reported_with_what_they_were() {
    let (mut rig, events) = reporting();
    assert_eq!(observed(&mut rig, &events), []);
    let mut titled = window(2, 0, None, Rect::new(0.0, 30.0, 500.0, 600.0));
    titled.title = Some("Notes".into());
    rig.add([titled]);
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WindowOpen(info(&rig, 2))]
    );
    rig.apply(Event::Server {
        notice: ServerNotice::Destroyed,
        id: WindowId(2),
    });
    let closed = observed(&mut rig, &events);
    let [CoreEvent::WindowClose(info)] = closed.as_slice() else {
        panic!("{closed:?}");
    };
    assert_eq!(info.id, WindowId(2));
    assert_eq!(info.class, "dev.meguri.fixture");
    assert_eq!(info.title, "Notes");
    assert_eq!(observed(&mut rig, &events), []);
}

#[test]
fn hiding_moving_and_pinning_windows_is_reported() {
    let (mut rig, events) = reporting();
    rig.add([window(2, 0, None, Rect::new(0.0, 30.0, 500.0, 600.0))]);
    observed(&mut rig, &events);
    rig.apply(Event::AppHidden(PID));
    let mut hidden = observed(&mut rig, &events);
    hidden.sort_by_key(|e| format!("{e:?}"));
    assert_eq!(
        hidden,
        [
            CoreEvent::WindowMinimize(WindowId(1), true),
            CoreEvent::WindowMinimize(WindowId(2), true),
        ]
    );
    rig.apply(Event::AppShown(PID));
    let mut shown = observed(&mut rig, &events);
    shown.sort_by_key(|e| format!("{e:?}"));
    assert_eq!(
        shown,
        [
            CoreEvent::WindowMinimize(WindowId(1), false),
            CoreEvent::WindowMinimize(WindowId(2), false),
        ]
    );
    let to = Command::MoveToWorkspace {
        to: meguri_core::WorkspaceRef::Number(3),
        follow: false,
    };
    rig.tiler.tiling.command(&rig.world, to, Some(WindowId(2)));
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WindowMoveToWorkspace(
            WindowId(2),
            meguri_core::Workspace::numbered(3),
            Some(Monitor::named("1"))
        )]
    );
    // Only a floating window is pinned, as in Hyprland.
    let float = Command::Float(Toggle::On);
    rig.tiler
        .tiling
        .command(&rig.world, float, Some(WindowId(1)));
    observed(&mut rig, &events);
    let pin = Command::Pin(Toggle::Toggle);
    rig.tiler.tiling.command(&rig.world, pin, Some(WindowId(1)));
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WindowPin(WindowId(1), true)]
    );
}

#[test]
fn the_focus_is_reported_with_whether_the_pointer_gave_it() {
    let (mut rig, events) = reporting();
    rig.add([window(2, 0, None, Rect::new(500.0, 30.0, 500.0, 600.0))]);
    observed(&mut rig, &events);
    rig.apply(Event::AppActivated(PID));
    rig.key(1);
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WindowActive(Some(info(&rig, 1)), 0)]
    );
    rig.follow(FollowSettings::default());
    rig.point(300.0, &[(700.0, Some(2)), (701.0, Some(2))]);
    assert_eq!(rig.focus_requests(), [(2, false)]);
    assert_eq!(observed(&mut rig, &events), [], "until the focus comes");
    rig.key(2);
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WindowActive(Some(info(&rig, 2)), 1)]
    );
    rig.key(1);
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WindowActive(Some(info(&rig, 1)), 0)]
    );
}

#[test]
fn workspaces_shown_and_special_ones_opened_are_reported() {
    let (mut rig, events) = reporting();
    observed(&mut rig, &events);
    let monitor = Monitor::named("1");
    let go = Command::Workspace(meguri_core::WorkspaceRef::Number(4));
    rig.tiler.tiling.command(&rig.world, go, None);
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WorkspaceActive(
            meguri_core::Workspace::numbered(4),
            monitor
        )]
    );
    let special = meguri_core::Special::named("events-scratch");
    let toggle = Command::ToggleSpecial(special);
    rig.tiler.tiling.command(&rig.world, toggle, None);
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WorkspaceSpecialActive(
            Some(meguri_core::Workspace::special(special)),
            monitor
        )]
    );
    rig.tiler.tiling.command(&rig.world, toggle, None);
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WorkspaceSpecialActive(None, monitor)]
    );
}

#[test]
fn minimized_and_fullscreen_windows_are_reported_as_minimized() {
    let (mut rig, events) = reporting();
    let frame = Rect::new(0.0, 30.0, 500.0, 600.0);
    rig.add([window(2, 0, None, frame)]);
    observed(&mut rig, &events);
    let tagged = |tags: u64, on_screen: bool| ServerWindow {
        tags: WindowTags(STANDARD | tags),
        on_screen,
        ..window(2, 0, None, frame)
    };
    rig.add([tagged(WindowTags::MINIATURIZED, false)]);
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WindowMinimize(WindowId(2), true)]
    );
    rig.add([tagged(0, true)]);
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WindowMinimize(WindowId(2), false)]
    );
    // Native fullscreen takes the window to a Space of its own.
    rig.add([tagged(WindowTags::FULL_SCREEN, true)]);
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WindowMinimize(WindowId(2), true)]
    );
    rig.add([tagged(0, true)]);
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WindowMinimize(WindowId(2), false)]
    );
}

const OTHER: Pid = Pid(20);

/// Another app of the fixture's bundle, with its windows.
fn launch_other(rig: &mut Rig, windows: impl IntoIterator<Item = (u32, Rect)>) {
    rig.world.apply(Event::AppLaunched {
        app: AppInfo {
            pid: OTHER,
            bundle_id: Some("dev.meguri.fixture".into()),
            name: "Other".into(),
            policy: ActivationPolicy::Regular,
            hidden: false,
        },
        initial: false,
    });
    rig.world.apply(Event::AppObserved {
        pid: OTHER,
        focused: None,
    });
    rig.add(windows.into_iter().map(|(id, frame)| ServerWindow {
        pid: OTHER,
        ..window(id, 0, None, frame)
    }));
}

/// The pointer focusing a window of another app: the app comes to the front first,
/// with the window it had when last there, and its focus is the pointer's only once
/// the app tells which window is key.
#[test]
fn the_pointer_focusing_another_apps_window_is_reported_once_its_focus_is_known() {
    let (mut rig, events) = reporting();
    assert_eq!(observed(&mut rig, &events), []);
    launch_other(
        &mut rig,
        [
            (2, Rect::new(500.0, 30.0, 500.0, 300.0)),
            (3, Rect::new(500.0, 330.0, 500.0, 300.0)),
        ],
    );
    assert_eq!(
        observed(&mut rig, &events),
        [
            CoreEvent::WindowOpen(info(&rig, 2)),
            CoreEvent::WindowOpen(info(&rig, 3))
        ]
    );
    // The other app's key window, from when it was last in front.
    rig.world.apply(Event::FocusedWindowChanged {
        pid: OTHER,
        id: Some(WindowId(3)),
    });
    rig.apply(Event::AppActivated(PID));
    rig.key(1);
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WindowActive(Some(info(&rig, 1)), 0)]
    );
    let tile = |rig: &Rig, id: u32| {
        let t = rig.tiler.tiling.targets().iter().find(|t| t.id.0 == id);
        t.unwrap().frame
    };
    let over = tile(&rig, 2);
    rig.follow(FollowSettings::default());
    let y = over.origin.y + over.size.height / 2.0;
    let x = over.origin.x + over.size.width / 2.0;
    rig.point(y, &[(x, Some(2)), (x + 1.0, Some(2))]);
    let asked: Vec<_> = rig.focuses.try_iter().collect();
    assert_eq!(asked, [(OTHER, WindowId(2), false)]);
    assert_eq!(rig.tiler.followed, Some(WindowId(2)));
    assert_eq!(observed(&mut rig, &events), [], "until the focus comes");
    rig.apply(Event::AppActivated(OTHER));
    assert!(!rig.world.focus_confirmed());
    assert_eq!(
        observed(&mut rig, &events),
        [],
        "not the window the app had when last in front"
    );
    rig.world.apply(Event::FocusedWindowChanged {
        pid: OTHER,
        id: Some(WindowId(2)),
    });
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WindowActive(Some(info(&rig, 2)), 1)]
    );
    assert_eq!(rig.tiler.followed, None);
}

/// A focus reported for another window leaves the one the pointer asked for.
#[test]
fn another_focus_reported_keeps_the_window_the_pointer_asked_for() {
    let (mut rig, events) = reporting();
    rig.add([window(2, 0, None, Rect::new(500.0, 30.0, 500.0, 600.0))]);
    observed(&mut rig, &events);
    rig.tiler.followed = Some(WindowId(2));
    rig.apply(Event::AppActivated(PID));
    rig.key(1);
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WindowActive(Some(info(&rig, 1)), 0)]
    );
    assert_eq!(rig.tiler.followed, Some(WindowId(2)));
    rig.key(2);
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WindowActive(Some(info(&rig, 2)), 1)]
    );
    assert_eq!(rig.tiler.followed, None);
}

/// Without a focus thread, a focus that fails at once is not the pointer's.
#[test]
fn a_focus_the_pointer_asked_for_that_fails_at_once_is_forgotten() {
    let mut rig = Rig::new();
    rig.add([window(2, 0, None, Rect::new(500.0, 30.0, 500.0, 600.0))]);
    rig.tiler.focuser = None;
    rig.world.apply(Event::AppActivated(PID));
    rig.key(1);
    rig.follow(FollowSettings::default());
    let actions = rig.point(300.0, &[(700.0, Some(2)), (701.0, Some(2))]);
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, Action::FocusFailed { id, .. } if *id == WindowId(2))),
        "{actions:?}"
    );
    assert_eq!(rig.tiler.followed, None);
}

/// Pointer moves alone compare only the focus: what was seen is kept.
#[test]
fn pointer_moves_alone_compare_only_the_focus() {
    let (mut rig, events) = reporting();
    rig.add([window(2, 0, None, Rect::new(500.0, 30.0, 500.0, 600.0))]);
    observed(&mut rig, &events);
    rig.apply(Event::AppActivated(PID));
    rig.key(1);
    rig.tiler.observe_pointer(&rig.world);
    assert_eq!(
        events.try_iter().collect::<Vec<_>>(),
        [
            CoreEvent::AppActive(Some(crate::query::FrontmostAppInfo {
                pid: PID,
                bundle_id: Some("dev.meguri.fixture".into()),
                name: "Fixture".into(),
                managed: true,
            })),
            CoreEvent::WindowActive(Some(info(&rig, 1)), 0)
        ],
        "the app in front too, which no change tells of"
    );
    rig.tiler.observe_pointer(&rig.world);
    assert_eq!(events.try_iter().collect::<Vec<_>>(), []);
    assert_eq!(observed(&mut rig, &events), [], "nothing was forgotten");
}

fn display(id: u32, name: &str, x: f64) -> Display {
    Display {
        id: DisplayId(id),
        monitor: Monitor::named(name),
        name: name.to_owned(),
        bounds: Rect::new(x, 0.0, 1000.0, 630.0),
        visible: Rect::new(x, 30.0, 1000.0, 600.0),
        current_space: Some(SpaceId(7 + u64::from(id))),
        scale: 1.0,
        fullscreen_space: false,
    }
}

#[test]
fn displays_plugged_in_and_out_are_reported() {
    let (mut rig, events) = reporting();
    let first = rig.world.displays()[0].clone();
    let second = display(2, "events-second", 1000.0);
    observed(&mut rig, &events);
    rig.apply(Event::DisplaysChanged(vec![first.clone(), second.clone()]));
    let shown = rig.tiler.tiling.shown(second.monitor).unwrap();
    assert_eq!(
        observed(&mut rig, &events),
        [
            CoreEvent::MonitorAdded(second.monitor),
            CoreEvent::WorkspaceActive(meguri_core::Workspace::numbered(shown), second.monitor),
        ]
    );
    // A special workspace on the second display, which then goes.
    let focus_second = Command::FocusMonitor(meguri_core::MonitorRef::Named(
        meguri_core::Label::new(&second.monitor.uuid()),
    ));
    rig.tiler.tiling.command(&rig.world, focus_second, None);
    let special = meguri_core::Special::named("events-unplugged");
    let toggle = Command::ToggleSpecial(special);
    rig.tiler.tiling.command(&rig.world, toggle, None);
    assert_eq!(
        observed(&mut rig, &events),
        [
            CoreEvent::MonitorFocused(second.monitor),
            CoreEvent::WorkspaceSpecialActive(
                Some(meguri_core::Workspace::special(special)),
                second.monitor
            ),
        ]
    );
    let numbers = rig.tiler.tiling.numbers_for(&rig.world, second.monitor);
    rig.apply(Event::DisplaysChanged(vec![first.clone()]));
    let after = observed(&mut rig, &events);
    let mut removed = crate::query::MonitorInfo::of_display(second.clone());
    removed.shown = Some(shown);
    removed.special = Some(special);
    removed.numbers = numbers;
    assert_eq!(
        after,
        [
            CoreEvent::WorkspaceSpecialActive(None, second.monitor),
            CoreEvent::MonitorRemoved(Box::new(removed)),
            CoreEvent::MonitorFocused(first.monitor),
        ]
    );
    assert_eq!(observed(&mut rig, &events), []);
    // Back in: its workspace comes back with it.
    rig.apply(Event::DisplaysChanged(vec![first.clone(), second.clone()]));
    assert_eq!(
        observed(&mut rig, &events),
        [
            CoreEvent::MonitorAdded(second.monitor),
            CoreEvent::WorkspaceActive(meguri_core::Workspace::numbered(shown), second.monitor),
        ]
    );
}

/// A window first seen parked has the frame the snapshot gives it: its tile in the
/// hidden workspace, not where it was parked.
#[test]
fn a_window_closed_while_parked_has_the_frame_it_would_show() {
    let (mut rig, events) = reporting();
    rig.add([window(2, 0, None, Rect::new(500.0, 30.0, 500.0, 600.0))]);
    let go = Command::Workspace(meguri_core::WorkspaceRef::Number(4));
    rig.tiler.tiling.command(&rig.world, go, None);
    rig.tiler.tiling.update(&rig.world);
    assert!(rig.tiler.tiling.is_parked(WindowId(2)));
    let parked = Rect::new(-5000.0, 30.0, 500.0, 600.0);
    rig.add([window(2, 0, None, parked)]);
    assert_eq!(observed(&mut rig, &events), []);
    let snapshot = crate::query::Snapshot::new(&rig.world, &rig.tiler.tiling, &rig.tiler.history);
    let shown = snapshot.window(WindowId(2)).unwrap().clone();
    assert_ne!(shown.frame, parked);
    rig.apply(Event::Server {
        notice: ServerNotice::Destroyed,
        id: WindowId(2),
    });
    assert_eq!(observed(&mut rig, &events), [CoreEvent::WindowClose(shown)]);
}

/// A dock swapped: the display that went is told of, then the one that came, and
/// only then where the focus went.
#[test]
fn a_display_swapped_for_another_is_told_of_before_the_focus_moves() {
    let (mut rig, events) = reporting();
    let first = rig.world.displays()[0].clone();
    let second = display(2, "events-swap-a", 1000.0);
    let third = display(3, "events-swap-b", 1000.0);
    rig.apply(Event::DisplaysChanged(vec![first.clone(), second.clone()]));
    observed(&mut rig, &events);
    let focus_second = Command::FocusMonitor(meguri_core::MonitorRef::Named(
        meguri_core::Label::new(&second.monitor.uuid()),
    ));
    rig.tiler.tiling.command(&rig.world, focus_second, None);
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::MonitorFocused(second.monitor)]
    );
    rig.apply(Event::DisplaysChanged(vec![first.clone(), third.clone()]));
    let after = observed(&mut rig, &events);
    let removed = after.iter().find_map(|e| match e {
        CoreEvent::MonitorRemoved(info) => Some(info.clone()),
        _ => None,
    });
    let removed = removed.expect("the display that went");
    assert_eq!(removed.display, second);
    let shown = rig.tiler.tiling.shown(third.monitor).unwrap();
    assert_eq!(
        after,
        [
            CoreEvent::MonitorRemoved(removed),
            CoreEvent::MonitorAdded(third.monitor),
            CoreEvent::MonitorFocused(first.monitor),
            CoreEvent::WorkspaceActive(meguri_core::Workspace::numbered(shown), third.monitor),
        ]
    );
}

/// A display resized or moved, then unplugged, goes with what it was last.
#[test]
fn a_display_removed_after_it_changed_goes_with_what_it_was_last() {
    let (mut rig, events) = reporting();
    let first = rig.world.displays()[0].clone();
    let second = display(2, "events-resized", 1000.0);
    rig.apply(Event::DisplaysChanged(vec![first.clone(), second.clone()]));
    observed(&mut rig, &events);
    let resized = Display {
        bounds: Rect::new(1200.0, 0.0, 1600.0, 930.0),
        visible: Rect::new(1200.0, 30.0, 1600.0, 900.0),
        name: "events-resized (moved)".to_owned(),
        ..second.clone()
    };
    rig.apply(Event::DisplaysChanged(vec![first.clone(), resized.clone()]));
    observed(&mut rig, &events);
    rig.apply(Event::DisplaysChanged(vec![first.clone()]));
    let after = observed(&mut rig, &events);
    let removed = after.iter().find_map(|e| match e {
        CoreEvent::MonitorRemoved(info) => Some(info.display.clone()),
        _ => None,
    });
    assert_eq!(removed, Some(resized), "{after:?}");
}

/// A window moved silently to a hidden workspace, then closed, has the frame the
/// snapshot gives it there.
#[test]
fn a_window_moved_away_then_closed_has_the_frame_it_would_show() {
    let (mut rig, events) = reporting();
    rig.add([window(2, 0, None, Rect::new(500.0, 30.0, 500.0, 600.0))]);
    observed(&mut rig, &events);
    let to = Command::MoveToWorkspace {
        to: meguri_core::WorkspaceRef::Number(3),
        follow: false,
    };
    rig.tiler.tiling.command(&rig.world, to, Some(WindowId(2)));
    observed(&mut rig, &events);
    assert!(rig.tiler.tiling.is_parked(WindowId(2)));
    let snapshot = crate::query::Snapshot::new(&rig.world, &rig.tiler.tiling, &rig.tiler.history);
    let shown = snapshot.window(WindowId(2)).unwrap().clone();
    rig.add([window(2, 0, None, Rect::new(-5000.0, 30.0, 500.0, 600.0))]);
    assert_eq!(observed(&mut rig, &events), []);
    rig.apply(Event::Server {
        notice: ServerNotice::Destroyed,
        id: WindowId(2),
    });
    assert_eq!(observed(&mut rig, &events), [CoreEvent::WindowClose(shown)]);
}

/// An app in front with no tracked window (a launcher, an app not tiled) leaves no
/// window focused, at once.
#[test]
fn an_untracked_app_in_front_is_reported_as_no_window_focused() {
    let (mut rig, events) = reporting();
    observed(&mut rig, &events);
    rig.apply(Event::AppActivated(PID));
    rig.key(1);
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WindowActive(Some(info(&rig, 1)), 0)]
    );
    rig.apply(Event::AppActivated(Pid(99)));
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WindowActive(None, 0)]
    );
    rig.apply(Event::AppActivated(PID));
    rig.key(1);
    assert_eq!(
        observed(&mut rig, &events),
        [CoreEvent::WindowActive(Some(info(&rig, 1)), 0)]
    );
}

#[test]
fn the_scene_dims_under_an_open_special_workspace_and_behind_windows_with_dim_around() {
    use crate::decor::dim::{Anchor, Backdrop, Place};
    let mut rig = Rig::new();
    rig.tiler.placer.set_layers(true);
    let layered = rig.tiler.placer.layers();
    // Neither asks WindowServer for the order: at most one candidate each.
    let scene = |rig: &Rig| rig.tiler.scene(&rig.world, 0);
    let s = scene(&rig);
    assert!(!s.dims());
    assert_eq!(
        s.hud,
        Some(Place {
            display: 1,
            area: Rect::new(0.0, 30.0, 1000.0, 600.0),
            scale: 1.0,
            space: Some(7),
        }),
        "the notifications go under the menu bar"
    );
    let special = meguri_core::Special::named("dims");
    let toggle = Command::ToggleSpecial(special);
    rig.tiler.tiling.command(&rig.world, toggle, None);
    let s = scene(&rig);
    let (sublevel, anchor) = if layered {
        (meguri_core::Layer::SPECIAL_DIM_SUBLEVEL, Anchor::Bottom)
    } else {
        (0, Anchor::Top)
    };
    assert_eq!(
        s.displays[0].special,
        Some(Backdrop {
            alpha: 0.2,
            blur: 0.0,
            level: 0,
            sublevel,
            anchor,
        }),
        "open, though empty"
    );
    assert_eq!(s.displays[0].around, None);
    rig.tiler.dim.special = 0.0;
    assert!(!scene(&rig).dims(), "dim_special = 0");
    rig.tiler.dim.special = 0.2;
    rig.tiler.tiling.command(&rig.world, toggle, None);
    assert!(!scene(&rig).dims(), "closed");

    let mut matcher = window_rule::Match::default();
    matcher.set(window_rule::Prop::Class(window_rule::Pattern::new(
        "dev.meguri.fixture",
    )));
    rig.reconfigure(|c| {
        c.window_rules = vec![WindowRule {
            matcher,
            statics: Vec::new(),
            dynamics: vec![window_rule::Dynamic::DimAround(true)],
        }]
    });
    let s = scene(&rig);
    assert_eq!(
        s.displays[0].around,
        Some(Backdrop {
            alpha: 0.4,
            blur: 0.0,
            level: 0,
            sublevel: rig.tiler.placer.sublevel(WindowId(1)),
            anchor: Anchor::Below(1),
        }),
        "right behind the window"
    );
    rig.tiler.dim.around = 0.0;
    assert!(!scene(&rig).dims(), "dim_around = 0");
}

#[test]
fn the_dim_of_a_special_workspace_blurs_without_a_tint_and_stays_on_its_space() {
    use meguri_core::{Special, WorkspaceRef};
    let mut rig = Rig::new();
    let special = Special::named("spaces");
    rig.tiler
        .tiling
        .command(&rig.world, Command::ToggleSpecial(special), None);
    let shows = |rig: &Rig, of: &dyn Fn(u32) -> Vec<u64>| {
        rig.tiler.scene_with(&rig.world, 0, of).displays[0].special
    };
    let none = |_| Vec::new();
    rig.tiler.dim.special = 0.0;
    assert_eq!(shows(&rig, &none), None, "neither a tint nor a blur");
    rig.tiler.dim.blur = 8.0;
    assert_eq!(
        shows(&rig, &none).map(|b| (b.alpha, b.blur)),
        Some((0.0, 8.0)),
        "dim_special = 0 still blurs"
    );
    rig.tiler.dim.special = 0.2;
    rig.tiler.dim.blur = 0.0;

    // Empty: shown, unless a fullscreen app fills the Space the display shows.
    let mut fullscreen = window(2, 0, None, Rect::new(0.0, 0.0, 1000.0, 630.0));
    fullscreen.tags = WindowTags(STANDARD | WindowTags::FULL_SCREEN);
    rig.add([fullscreen]);
    assert!(
        shows(&rig, &|_| vec![9]).is_some(),
        "it is on another Space"
    );
    assert!(shows(&rig, &none).is_some(), "of no Space known");
    assert_eq!(
        shows(&rig, &|wid| if wid == 2 { vec![7] } else { vec![] }),
        None,
        "the display shows the fullscreen app's Space"
    );

    // With a window: shown while one of them is on the Space shown.
    rig.tiler.tiling.command(
        &rig.world,
        Command::MoveToWorkspace {
            to: WorkspaceRef::Special(special),
            follow: false,
        },
        Some(WindowId(1)),
    );
    if rig.tiler.tiling.open_special(Monitor::named("1")).is_none() {
        rig.tiler
            .tiling
            .command(&rig.world, Command::ToggleSpecial(special), None);
    }
    assert_eq!(
        rig.tiler
            .tiling
            .special_windows(meguri_core::Workspace::special(special)),
        [WindowId(1)]
    );
    assert!(shows(&rig, &|_| vec![7]).is_some(), "its window is on it");
    assert!(shows(&rig, &none).is_some(), "of no Space known");
    assert_eq!(
        shows(&rig, &|_| vec![9]),
        None,
        "the display went to another Space, a fullscreen app's"
    );
}

/// A reporting rig whose events are also fed to an IPC server, with how many times
/// the server was woken.
fn feeding() -> (
    Rig,
    mpsc::Receiver<CoreEvent>,
    mpsc::Receiver<IpcFeed>,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    let (rig, events) = reporting();
    let mut rig = rig;
    let (tx, feed) = mpsc::channel();
    let woken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let wakes = woken.clone();
    rig.tiler.ipc = Some(IpcSink::new(
        tx,
        Arc::new(move || {
            wakes.fetch_add(1, Ordering::Relaxed);
        }),
    ));
    (rig, events, feed, woken)
}

fn batch_of(feed: &mpsc::Receiver<IpcFeed>) -> Vec<IpcFeed> {
    feed.try_iter().collect()
}

fn reserve_top(top: f64) -> meguri_core::ReservedMap {
    let mut map = meguri_core::ReservedMap::default();
    map.reserve_global(meguri_core::MonitorReserve {
        visible: meguri_core::Insets::new(top, 0.0, 0.0, 0.0),
        ..meguri_core::MonitorReserve::default()
    });
    map
}

#[test]
fn each_batch_is_fed_numbered_and_a_state_asked_for_follows_it() {
    let (mut rig, events, feed, woken) = feeding();
    observed_all(&mut rig, &events);
    assert!(
        batch_of(&feed).is_empty(),
        "the first batch is the baseline"
    );
    rig.add([window(2, 0, None, Rect::new(500.0, 30.0, 500.0, 600.0))]);
    observed_all(&mut rig, &events);
    rig.tiler.answer_ipc(&rig.world, vec![5], Vec::new());
    let fed = batch_of(&feed);
    let [
        IpcFeed::Batch {
            seq_from,
            seq_to,
            events: items,
        },
        IpcFeed::StateReply {
            token: 5,
            seq,
            ready: false,
            state,
        },
    ] = fed.as_slice()
    else {
        panic!("{fed:?}");
    };
    assert_eq!(woken.load(Ordering::Relaxed), 2, "woken for each message");
    assert_eq!(*seq_from, 1);
    assert_eq!(
        items.iter().map(|i| i.0).collect::<Vec<_>>(),
        (*seq_from..=*seq_to).collect::<Vec<_>>()
    );
    let names: Vec<&str> = items.iter().map(|i| i.1.name()).collect();
    assert_eq!(names, ["window.open", "workspace.changed"]);
    let meguri_ipc::Event::WindowOpen(open) = &items[0].1 else {
        panic!("{:?}", items[0]);
    };
    assert_eq!((open.window.id, open.window.workspace.as_str()), (2, "1"));
    assert_eq!(*seq, *seq_to, "the state is as of the last event");
    assert_eq!(state.seq, *seq);
    assert!(state.windows.iter().any(|w| w.id == 2));
    // The next batch goes on from there.
    rig.apply(Event::Server {
        notice: ServerNotice::Destroyed,
        id: WindowId(2),
    });
    observed_all(&mut rig, &events);
    let fed = batch_of(&feed);
    let [IpcFeed::Batch { seq_from: next, .. }] = fed.as_slice() else {
        panic!("{fed:?}");
    };
    assert_eq!(*next, seq_to + 1);
}

#[test]
fn the_first_layout_is_fed_as_ready_once() {
    let (mut rig, events, feed, _) = feeding();
    rig.tiler.laid_out(&rig.world, false);
    observed_all(&mut rig, &events);
    let fed = batch_of(&feed);
    let [IpcFeed::Ready { seq, state }] = fed.as_slice() else {
        panic!("{fed:?}");
    };
    assert!(state.ready);
    assert_eq!(state.seq, *seq);
    assert_eq!(state.windows.len(), 1, "with what the baseline saw");
    rig.tiler.laid_out(&rig.world, false);
    observed_all(&mut rig, &events);
    assert!(batch_of(&feed).is_empty());
    rig.tiler.answer_ipc(&rig.world, vec![1], Vec::new());
    assert!(matches!(
        batch_of(&feed).as_slice(),
        [IpcFeed::StateReply { ready: true, .. }]
    ));
}

#[test]
fn the_state_fed_is_what_the_observer_saw() {
    let (mut rig, events, feed, _) = feeding();
    let mut titled = window(2, 0, None, Rect::new(500.0, 30.0, 500.0, 600.0));
    titled.title = Some("Notes".into());
    rig.add([titled]);
    rig.apply(Event::AppActivated(PID));
    rig.key(2);
    observed_all(&mut rig, &events);
    let state = rig.tiler.ipc_state(&rig.world);
    assert!(batch_of(&feed).is_empty());
    assert_eq!(
        state.windows.iter().map(|w| w.id).collect::<Vec<_>>(),
        [1, 2]
    );
    let two = &state.windows[1];
    assert_eq!(two.title, "Notes");
    assert_eq!(two.class, "dev.meguri.fixture");
    assert!(two.focused && !state.windows[0].focused);
    assert_eq!(two.monitor, "1");
    assert_eq!(state.focused_window, Some(2));
    assert_eq!(state.focused_monitor.as_deref(), Some("1"));
    let [monitor] = state.monitors.as_slice() else {
        panic!("{:?}", state.monitors);
    };
    assert_eq!(monitor.uuid, "1");
    assert!(monitor.focused && monitor.primary && !monitor.clamped);
    assert_eq!(monitor.shown, "1");
    assert_eq!(monitor.current_space, 7);
    assert_eq!(monitor.visible, monitor.effective_visible);
    assert_eq!(monitor.os_reserved.top, 30.0);
    assert_eq!(monitor.numbers.len(), 10);
    let one = state.workspaces.iter().find(|w| w.id == "1").unwrap();
    assert_eq!(one.window_count, 2);
    assert!(one.shown && one.focused);
    assert_eq!(one.number, Some(1));
    let app = state.frontmost_app.unwrap();
    assert_eq!(
        (app.pid, app.name.as_str(), app.managed),
        (PID.0, "Fixture", true)
    );
    assert_eq!(state.submap, "");
}

#[test]
fn titles_floating_fullscreen_window_counts_and_the_app_in_front_are_reported() {
    let (mut rig, events) = reporting();
    let monitor = Some(Monitor::named("1"));
    let frame = Rect::new(500.0, 30.0, 500.0, 600.0);
    observed_all(&mut rig, &events);
    rig.add([window(2, 0, None, frame)]);
    assert_eq!(
        observed_all(&mut rig, &events),
        [
            CoreEvent::WindowOpen(info(&rig, 2)),
            CoreEvent::WorkspaceChanged
        ]
    );
    let mut titled = window(2, 0, None, frame);
    titled.title = Some("Renamed".into());
    rig.add([titled.clone()]);
    assert_eq!(
        observed_all(&mut rig, &events),
        [CoreEvent::WindowTitle(WindowId(2), "Renamed".into())]
    );
    let float = Command::Float(Toggle::On);
    rig.tiler
        .tiling
        .command(&rig.world, float, Some(WindowId(2)));
    assert_eq!(
        observed_all(&mut rig, &events),
        [CoreEvent::WindowFloat(WindowId(2), true)]
    );
    rig.add([ServerWindow {
        tags: WindowTags(STANDARD | WindowTags::FULL_SCREEN),
        ..titled.clone()
    }]);
    let told = observed_all(&mut rig, &events);
    assert!(
        told.contains(&CoreEvent::WindowFullscreen(WindowId(2), true, monitor)),
        "{told:?}"
    );
    assert!(
        !told.iter().any(|e| matches!(e, CoreEvent::WindowFloat(..))),
        "away, it is not told as tiled: {told:?}"
    );
    rig.add([titled]);
    let told = observed_all(&mut rig, &events);
    assert!(told.contains(&CoreEvent::WindowFullscreen(WindowId(2), false, monitor)));
    assert!(
        told.contains(&CoreEvent::WindowFloat(WindowId(2), true)),
        "back, it is told as floating again: {told:?}"
    );
    let to = Command::MoveToWorkspace {
        to: meguri_core::WorkspaceRef::Number(3),
        follow: false,
    };
    rig.tiler.tiling.command(&rig.world, to, Some(WindowId(2)));
    assert_eq!(
        observed_all(&mut rig, &events),
        [
            CoreEvent::WindowMoveToWorkspace(
                WindowId(2),
                meguri_core::Workspace::numbered(3),
                monitor
            ),
            CoreEvent::WorkspaceChanged
        ]
    );
    rig.apply(Event::AppActivated(PID));
    let told = observed_all(&mut rig, &events);
    assert!(
        matches!(told.as_slice(), [CoreEvent::AppActive(Some(app))] if app.pid == PID && app.managed),
        "{told:?}"
    );
    rig.apply(Event::AppActivated(Pid(99)));
    assert_eq!(
        observed_all(&mut rig, &events),
        [CoreEvent::AppActive(None)],
        "an app the world does not know"
    );
}

#[test]
fn a_floating_window_restored_is_told_floating_after_a_state_taken_while_away() {
    let (mut rig, events, feed, _) = feeding();
    let frame = Rect::new(500.0, 30.0, 500.0, 600.0);
    observed_all(&mut rig, &events);
    rig.add([window(2, 0, None, frame)]);
    observed_all(&mut rig, &events);
    rig.tiler
        .tiling
        .command(&rig.world, Command::Float(Toggle::On), Some(WindowId(2)));
    observed_all(&mut rig, &events);
    let floating = |rig: &Rig| {
        let state = rig.tiler.ipc_state(&rig.world);
        state.windows.iter().find(|w| w.id == 2).map(|w| w.floating)
    };
    assert_eq!(floating(&rig), Some(true));
    rig.add([ServerWindow {
        tags: WindowTags(STANDARD | WindowTags::MINIATURIZED),
        on_screen: false,
        ..window(2, 0, None, frame)
    }]);
    let told = observed_all(&mut rig, &events);
    assert!(told.contains(&CoreEvent::WindowMinimize(WindowId(2), true)));
    assert!(!told.iter().any(|e| matches!(e, CoreEvent::WindowFloat(..))));
    // A client starting from this state reads it as not floating.
    assert_eq!(floating(&rig), Some(false));
    batch_of(&feed);
    rig.add([window(2, 0, None, frame)]);
    let told = observed_all(&mut rig, &events);
    assert!(told.contains(&CoreEvent::WindowMinimize(WindowId(2), false)));
    assert!(
        told.contains(&CoreEvent::WindowFloat(WindowId(2), true)),
        "{told:?}"
    );
    let fed = batch_of(&feed);
    let floated = fed.iter().any(|f| match f {
        IpcFeed::Batch { events, .. } => events.iter().any(
            |(_, e)| matches!(e, meguri_ipc::Event::WindowFloat(f) if f.id == 2 && f.floating),
        ),
        _ => false,
    });
    assert!(floated, "{fed:?}");
    assert_eq!(floating(&rig), Some(true));
}

#[test]
fn without_subscribers_events_are_numbered_but_not_fed_and_ready_still_is() {
    let (mut rig, events, feed, _) = feeding();
    let subscribed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    rig.tiler.ipc = Some(IpcSink::with_subscribers(
        tx,
        Arc::new(|| {}),
        subscribed.clone(),
    ));
    drop(feed);
    let feed = rx;
    observed_all(&mut rig, &events);
    rig.add([window(2, 0, None, Rect::new(500.0, 30.0, 500.0, 600.0))]);
    rig.tiler.laid_out(&rig.world, false);
    observed_all(&mut rig, &events);
    let fed = batch_of(&feed);
    let [IpcFeed::Ready { seq, state }] = fed.as_slice() else {
        panic!("{fed:?}");
    };
    assert_eq!(
        *seq, 3,
        "window.open and workspace.changed were numbered, then state.reset"
    );
    assert!(state.ready);
    assert_eq!(state.seq, 3);
    // The displays are still fed: the server follows them.
    assert!(rig.tiler.tiling.set_reserved(&rig.world, reserve_top(40.0)));
    observed_all(&mut rig, &events);
    let fed = batch_of(&feed);
    let [
        IpcFeed::Batch {
            seq_to: reserved_to,
            events: items,
            ..
        },
    ] = fed.as_slice()
    else {
        panic!("{fed:?}");
    };
    let reserved_to = *reserved_to;
    assert!(
        items
            .iter()
            .all(|(_, e)| matches!(e, meguri_ipc::Event::MonitorChanged(_))),
        "{items:?}"
    );
    subscribed.store(true, Ordering::Release);
    rig.apply(Event::Server {
        notice: ServerNotice::Destroyed,
        id: WindowId(2),
    });
    observed_all(&mut rig, &events);
    let fed = batch_of(&feed);
    let [IpcFeed::Batch { seq_from, .. }] = fed.as_slice() else {
        panic!("{fed:?}");
    };
    assert!(
        *seq_from > reserved_to,
        "numbered on, the events not fed counted: {seq_from}"
    );
}

#[test]
fn a_display_changed_or_reserved_from_is_reported_with_its_work_area() {
    let (mut rig, events) = reporting();
    observed_all(&mut rig, &events);
    assert!(rig.tiler.tiling.set_reserved(&rig.world, reserve_top(40.0)));
    let told = observed_all(&mut rig, &events);
    let [CoreEvent::MonitorChanged(info)] = told.as_slice() else {
        panic!("{told:?}");
    };
    assert_eq!(info.effective_visible, Rect::new(0.0, 70.0, 1000.0, 560.0));
    assert_eq!(info.ipc_reserved.top, 70.0);
    assert_eq!(info.os_reserved.top, 30.0);
    assert!(!info.clamped);
    assert_eq!(observed_all(&mut rig, &events), [], "told once");
    let mut scaled = rig.world.displays()[0].clone();
    scaled.scale = 2.0;
    scaled.fullscreen_space = true;
    rig.apply(Event::DisplaysChanged(vec![scaled.clone()]));
    let told = observed_all(&mut rig, &events);
    let [CoreEvent::MonitorChanged(info)] = told.as_slice() else {
        panic!("{told:?}");
    };
    assert_eq!(info.display, scaled);
    assert_eq!(info.effective_visible.origin.y, 70.0, "still reserved");
}

#[test]
fn notifications_go_clear_of_what_is_reserved() {
    let mut rig = Rig::new();
    rig.tiler.tiling.set_reserved(&rig.world, reserve_top(40.0));
    let hud = rig.tiler.scene(&rig.world, 0).hud.unwrap();
    assert_eq!(hud.area, Rect::new(0.0, 70.0, 1000.0, 560.0));
}
