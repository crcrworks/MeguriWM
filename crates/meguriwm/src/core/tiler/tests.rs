use super::pointer::FocusRequest;
use super::swipe::Clicked;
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

/// The rig with its workspaces laid out as tapes, and windows 2 and 3 opened after
/// window 1: three columns of half the width, the last one out of view.
fn tape_rig() -> Rig {
    let mut rig = Rig::new();
    rig.reconfigure(|c| c.layout = meguri_core::LayoutKind::Scrolling);
    rig.apply(Event::AppActivated(PID));
    rig.add([
        window(2, 0, None, Rect::new(0.0, 30.0, 500.0, 600.0)),
        window(3, 0, None, Rect::new(0.0, 30.0, 500.0, 600.0)),
    ]);
    rig.tiler.tiling.update(&rig.world);
    rig
}

fn scroll(phase: input::ScrollPhase, delta_x: f64, at: Instant) -> input::ScrollEvent {
    input::ScrollEvent {
        continuous: true,
        phase,
        momentum: input::MomentumPhase::None,
        delta_x,
        delta_y: 0.0,
        modifiers: Modifiers::OPTION,
        location: CGPoint::new(500.0, 300.0),
        at,
    }
}

#[test]
fn the_scroll_tap_takes_the_displays_showing_a_tape() {
    let mut rig = Rig::new();
    rig.tiler.laid_out(&rig.world, false);
    assert!(rig.tiler.handles.scroll.get().bounds.is_empty());
    let mut rig = tape_rig();
    rig.tiler.laid_out(&rig.world, false);
    let target = rig.tiler.handles.scroll.get();
    assert_eq!(target.bounds.len(), 1);
    assert_eq!(target.bounds[0].size.width, 1000.0);
    assert!(target.trackpad_enabled && target.wheel_enabled);
}

#[test]
fn a_swipe_follows_the_fingers_and_lays_out_once_let_go() {
    use input::ScrollPhase::{Began, Changed, Ended};
    let mut rig = tape_rig();
    let t0 = Instant::now();
    let mut actions = Vec::new();
    rig.tiler
        .on_scroll(&rig.world, scroll(Began, 0.0, t0), &mut actions);
    assert_eq!(
        rig.tiler.swiping(),
        Some(meguri_core::Workspace::numbered(1))
    );
    let start = rig.tiler.gesture.as_ref().unwrap().camera_x;
    rig.tiler.reconfigured = false;
    for i in 1..=6 {
        let at = t0 + Duration::from_millis(i * 8);
        rig.tiler
            .on_scroll(&rig.world, scroll(Changed, -10.0, at), &mut actions);
    }
    let gesture = rig.tiler.gesture.clone().unwrap();
    assert!(gesture.camera_x > start, "{gesture:?}");
    assert!(gesture.velocity_at(t0 + Duration::from_millis(48)) > 0.0);
    assert!(!rig.tiler.reconfigured, "no layout while the fingers move");
    rig.tiler.on_scroll(
        &rig.world,
        scroll(Ended, 0.0, t0 + Duration::from_millis(56)),
        &mut actions,
    );
    assert_eq!(rig.tiler.swiping(), None);
    assert!(rig.tiler.reconfigured, "laid out again as it lands");
    // The momentum that follows does nothing.
    rig.tiler.reconfigured = false;
    let mut momentum = scroll(
        input::ScrollPhase::None,
        -30.0,
        t0 + Duration::from_millis(70),
    );
    momentum.momentum = input::MomentumPhase::Continue;
    rig.tiler.on_scroll(&rig.world, momentum, &mut actions);
    assert_eq!(rig.tiler.swiping(), None);
    assert!(!rig.tiler.reconfigured);
}

#[test]
fn a_swipe_off_a_tape_does_nothing() {
    let mut rig = Rig::new();
    let mut actions = Vec::new();
    rig.tiler.on_scroll(
        &rig.world,
        scroll(input::ScrollPhase::Began, -10.0, Instant::now()),
        &mut actions,
    );
    assert_eq!(rig.tiler.swiping(), None);
}

#[test]
fn a_wheel_notch_focuses_the_next_column() {
    let mut rig = tape_rig();
    let active = rig.tiler.tiling.scrolling_cameras()[0].active_window;
    assert!(active.is_some());
    let mut notch = scroll(input::ScrollPhase::None, 0.0, Instant::now());
    notch.continuous = false;
    notch.delta_y = -1.0;
    let mut actions = Vec::new();
    rig.tiler.on_scroll(&rig.world, notch, &mut actions);
    assert_eq!(
        rig.tiler.early,
        [(
            Command::Layout(meguri_core::LayoutCommand::Scrolling(
                meguri_core::ScrollingCommand::Focus(meguri_core::scrolling::ScrollFocusArg::Dir(
                    meguri_core::Direction::Right
                ))
            )),
            active
        )]
    );
    rig.tiler.early.clear();
    rig.tiler.wheels.wheel = false;
    rig.tiler.on_scroll(&rig.world, notch, &mut actions);
    assert!(rig.tiler.early.is_empty());
}

/// [`tape_rig`] with a second display on the right, whose tape holds window 4.
fn two_tape_rig() -> Rig {
    let mut rig = tape_rig();
    let first = rig.world.displays()[0].clone();
    let second = Display {
        id: DisplayId(2),
        monitor: Monitor::named("tape-second"),
        bounds: Rect::new(1000.0, 0.0, 1000.0, 630.0),
        visible: Rect::new(1000.0, 30.0, 1000.0, 600.0),
        current_space: Some(SpaceId(8)),
        ..first.clone()
    };
    let focus_second = Command::FocusMonitor(meguri_core::MonitorRef::Named(
        meguri_core::Label::new(&second.monitor.uuid()),
    ));
    rig.apply(Event::DisplaysChanged(vec![first, second]));
    // Opened while the second display is focused: on its workspace.
    rig.tiler.tiling.command(&rig.world, focus_second, None);
    rig.add([window(4, 0, None, Rect::new(1000.0, 30.0, 1000.0, 600.0))]);
    rig.tiler.tiling.update(&rig.world);
    rig
}

#[test]
fn a_wheel_notch_scrolls_the_tape_under_the_pointer_not_the_focused_one() {
    let mut rig = two_tape_rig();
    rig.key(1);
    rig.tiler.tiling.update(&rig.world);
    assert_eq!(
        rig.tiler.tiling.focused_window(&rig.world),
        Some(WindowId(1))
    );
    assert_eq!(
        rig.tiler.tiling.focused_monitor(),
        Some(rig.world.displays()[0].monitor)
    );
    let cameras = rig.tiler.tiling.scrolling_cameras();
    let second = cameras
        .iter()
        .find(|c| c.bounds.origin.x == 1000.0)
        .expect("a tape on the second display");
    assert_eq!(second.active_window, Some(WindowId(4)));
    let first = cameras
        .iter()
        .find(|c| c.bounds.origin.x == 0.0)
        .and_then(|c| c.active_window);
    assert_ne!(first, Some(WindowId(4)));
    let mut notch = scroll(input::ScrollPhase::None, 0.0, Instant::now());
    notch.continuous = false;
    notch.delta_y = 1.0;
    notch.location = CGPoint::new(1500.0, 300.0);
    let mut actions = Vec::new();
    rig.tiler.on_scroll(&rig.world, notch, &mut actions);
    let subjects: Vec<_> = rig.tiler.early.iter().map(|(_, s)| *s).collect();
    assert_eq!(subjects, [Some(WindowId(4))], "the second display's tape");
    // Over the first one, its own.
    rig.tiler.early.clear();
    notch.location = CGPoint::new(500.0, 300.0);
    rig.tiler.on_scroll(&rig.world, notch, &mut actions);
    let subjects: Vec<_> = rig.tiler.early.iter().map(|(_, s)| *s).collect();
    assert_eq!(subjects, [first]);
    // Off every display, nothing.
    rig.tiler.early.clear();
    notch.location = CGPoint::new(5000.0, 300.0);
    rig.tiler.on_scroll(&rig.world, notch, &mut actions);
    assert!(rig.tiler.early.is_empty());
}

#[test]
fn a_click_brings_in_only_the_tile_it_is_on() {
    let mut rig = tape_rig();
    rig.key(1);
    rig.tiler.tiling.update(&rig.world);
    let hints = rig.tiler.tiling.scroll_hints().clone();
    let on = |id: u32| {
        let r = hints[&WindowId(id)].logical;
        Point {
            x: r.origin.x + r.size.width / 2.0,
            y: r.origin.y + r.size.height / 2.0,
        }
    };
    let in_view: Vec<u32> = [1, 2, 3]
        .into_iter()
        .filter(|&id| !rig.tiler.tiling.is_physically_parked(WindowId(id)))
        .collect();
    let &[a, b, ..] = in_view.as_slice() else {
        panic!("two columns in view: {in_view:?}");
    };
    let world = &rig.world;
    let tiler = &rig.tiler;
    // On the tile WindowServer found.
    assert_eq!(
        tiler.clicked_tile(world, Some(WindowId(b)), false, on(b)),
        Some(Clicked::Visible(WindowId(b)))
    );
    // Not where that tile is not.
    assert_eq!(
        tiler.clicked_tile(world, Some(WindowId(b)), false, on(a)),
        None
    );
    // A window that is no tile (a bar, the Dock, a menu, a floating window) is
    // what is clicked: not the tile focused.
    assert_eq!(
        tiler.clicked_tile(world, Some(WindowId(99)), false, on(1)),
        None
    );
    // Nothing found: the tile focused, if the click is on it.
    assert_eq!(
        tiler.clicked_tile(world, None, false, on(1)),
        Some(Clicked::Visible(WindowId(1)))
    );
    let away = Point {
        x: 5000.0,
        y: 300.0,
    };
    assert_eq!(tiler.clicked_tile(world, None, false, away), None);
}

#[test]
fn a_click_on_a_floating_window_scrolls_no_tile() {
    let mut rig = tape_rig();
    rig.key(1);
    rig.add([window(5, 3, None, Rect::new(100.0, 100.0, 200.0, 200.0))]);
    let id = WindowId(5);
    assert!(!rig.tiler.tiling.is_tiled(id), "floating");
    let at = Point { x: 150.0, y: 150.0 };
    assert_eq!(
        rig.tiler.clicked_tile(&rig.world, Some(id), false, at),
        None
    );
}

#[test]
fn the_pointer_focuses_nothing_while_a_swipe_holds_the_camera() {
    use input::ScrollPhase::{Began, Changed};
    let mut rig = tape_rig();
    rig.follow(FollowSettings {
        mode: meguri_core::FollowMouse::Follow,
        ..FollowSettings::default()
    });
    let t0 = Instant::now();
    assert!(rig.tiler.camera_still(t0));
    let mut actions = Vec::new();
    rig.tiler
        .on_scroll(&rig.world, scroll(Began, 0.0, t0), &mut actions);
    rig.tiler.on_scroll(
        &rig.world,
        scroll(Changed, -10.0, t0 + Duration::from_millis(8)),
        &mut actions,
    );
    assert!(!rig.tiler.camera_still(Instant::now()));
    rig.point(300.0, &[(100.0, Some(1)), (600.0, Some(2))]);
    assert_eq!(rig.focus_requests(), [], "a swipe under way");
    rig.tiler.abandon_swipe();
    // No camera moves (nor stopped moving) in the placer: no cooldown of the
    // tiler's own on top of its.
    assert!(!rig.tiler.placer.camera_animating(Instant::now()));
    assert!(rig.tiler.camera_still(Instant::now()));
}

#[test]
fn a_layout_during_a_swipe_is_saved_once_it_ends() {
    use input::ScrollPhase::{Began, Changed, Ended};
    let mut rig = tape_rig();
    let t0 = Instant::now();
    let mut actions = Vec::new();
    assert!(rig.tiler.saves_layout(false));
    assert!(!rig.tiler.saves_layout(true), "quitting saves it itself");
    for (phase, end) in [(Ended, true), (Changed, false)] {
        rig.tiler
            .on_scroll(&rig.world, scroll(Began, 0.0, t0), &mut actions);
        rig.tiler.on_scroll(
            &rig.world,
            scroll(Changed, -10.0, t0 + Duration::from_millis(8)),
            &mut actions,
        );
        assert!(!rig.tiler.saves_layout(false), "not during the swipe");
        rig.tiler.reconfigured = false;
        if end {
            rig.tiler.on_scroll(
                &rig.world,
                scroll(phase, 0.0, t0 + Duration::from_millis(16)),
                &mut actions,
            );
        } else {
            rig.tiler.abandon_swipe();
        }
        assert!(rig.tiler.reconfigured, "laid out again, ended: {end}");
        assert!(rig.tiler.saves_layout(false), "and saved, ended: {end}");
    }
}

#[test]
fn a_swipe_whose_end_never_comes_is_given_up() {
    use input::ScrollPhase::{Began, Changed};
    let mut rig = tape_rig();
    let t0 = Instant::now();
    let mut actions = Vec::new();
    rig.tiler
        .on_scroll(&rig.world, scroll(Began, 0.0, t0), &mut actions);
    rig.tiler.on_scroll(
        &rig.world,
        scroll(Changed, -10.0, t0 + Duration::from_millis(8)),
        &mut actions,
    );
    let deadline = t0 + Duration::from_millis(8) + swipe::GESTURE_TIMEOUT;
    assert_eq!(rig.tiler.expiry(), Some(deadline));
    assert!(rig.tiler.due(deadline));
    rig.tiler.expire(
        &rig.world,
        deadline - Duration::from_millis(1),
        &mut actions,
    );
    assert!(rig.tiler.swiping().is_some());
    rig.tiler.reconfigured = false;
    rig.tiler.expire(&rig.world, deadline, &mut actions);
    assert_eq!(rig.tiler.swiping(), None);
    assert!(rig.tiler.reconfigured);
    assert_eq!(rig.tiler.expiry(), None);
}

#[test]
fn a_swipe_landing_on_a_tape_no_longer_shown_focuses_nothing_there() {
    use input::ScrollPhase::{Began, Changed, Ended};
    let mut rig = tape_rig();
    rig.key(1);
    let t0 = Instant::now();
    let mut actions = Vec::new();
    rig.tiler
        .on_scroll(&rig.world, scroll(Began, 0.0, t0), &mut actions);
    for i in 1..=6 {
        rig.tiler.on_scroll(
            &rig.world,
            scroll(Changed, -60.0, t0 + Duration::from_millis(i * 8)),
            &mut actions,
        );
    }
    // Its tape is no longer shown (switched away from meanwhile).
    rig.tiler.gesture.as_mut().unwrap().ws = meguri_core::Workspace::numbered(9);
    assert!(
        !rig.tiler
            .tiling
            .scrolling_cameras()
            .iter()
            .any(|c| c.workspace == meguri_core::Workspace::numbered(9))
    );
    let _ = rig.focus_requests();
    rig.tiler.reconfigured = false;
    rig.tiler.on_scroll(
        &rig.world,
        scroll(Ended, 0.0, t0 + Duration::from_millis(56)),
        &mut actions,
    );
    assert_eq!(rig.tiler.swiping(), None);
    assert_eq!(rig.focus_requests(), [], "nothing of a hidden tape focused");
    assert!(rig.tiler.swipe_warp.is_none());
    assert!(rig.tiler.reconfigured, "given up");
}

#[test]
fn the_focus_a_drag_gave_scrolls_no_tape_right_after_it_is_let_go_of() {
    let mut rig = tape_rig();
    let at = CGPoint::new(100.0, 300.0);
    rig.tiler.on_click(&rig.world, 0, input::Click::Down(at));
    rig.tiler
        .on_click(&rig.world, 0, input::Click::Up { at, dragged: true });
    let released = rig.tiler.drag_released_at.expect("held a little longer");
    assert_eq!(rig.tiler.expiry(), Some(released + swipe::DRAG_FOCUS_GRACE));
    let mut actions = Vec::new();
    rig.tiler.expire(
        &rig.world,
        released + swipe::DRAG_FOCUS_GRACE - Duration::from_millis(1),
        &mut actions,
    );
    assert!(rig.tiler.drag_released_at.is_some());
    rig.tiler
        .expire(&rig.world, released + swipe::DRAG_FOCUS_GRACE, &mut actions);
    assert!(rig.tiler.drag_released_at.is_none());
    assert_eq!(rig.tiler.expiry(), None);
    // Pressed again meanwhile: held as any press is.
    rig.tiler
        .on_click(&rig.world, 0, input::Click::Up { at, dragged: true });
    rig.tiler.on_click(&rig.world, 0, input::Click::Down(at));
    assert!(rig.tiler.drag_released_at.is_none());
}

#[test]
fn the_narrowest_an_app_goes_waits_for_its_window_to_be_on_a_tape() {
    let mut rig = Rig::new();
    rig.tiler.on_min_width(&rig.world, WindowId(1), 400.0);
    assert_eq!(
        rig.tiler.min_widths.get(&WindowId(1)),
        Some(&400.0),
        "a tree"
    );
    rig.tiler.on_min_width(&rig.world, WindowId(99), 400.0);
    assert!(
        !rig.tiler.min_widths.contains_key(&WindowId(99)),
        "no window"
    );
    rig.tiler.on_min_width(&rig.world, WindowId(1), f64::NAN);
    rig.reconfigure(|c| c.layout = meguri_core::LayoutKind::Scrolling);
    rig.tiler.tiling.update(&rig.world);
    rig.tiler.report_min_widths(&rig.world);
    assert!(rig.tiler.min_widths.is_empty(), "told once on a tape");
}

#[test]
fn a_tile_of_a_tape_tells_its_column() {
    let (mut rig, events) = reporting();
    rig.reconfigure(|c| c.layout = meguri_core::LayoutKind::Scrolling);
    rig.add([window(2, 0, None, Rect::new(0.0, 30.0, 500.0, 600.0))]);
    observed_all(&mut rig, &events);
    let layout = info(&rig, 2).layout.expect("tiled");
    assert_eq!(layout.name, "scrolling");
    assert_eq!(layout.index_in_column, Some(0));
    assert!(layout.column.is_some_and(|c| c.windows == [2]));
}

/// A tape whose third column peeks in at rest from where it is parked, shown on
/// 990..1000 of the display.
fn peeking_rig() -> Rig {
    let mut rig = tape_rig();
    rig.reconfigure(|c| {
        c.can_clip = true;
        c.can_transform = true;
    });
    rig.key(1);
    rig.tiler.tiling.update(&rig.world);
    let h = rig.tiler.tiling.scroll_hints()[&WindowId(3)];
    assert!(h.peek_transform && rig.tiler.tiling.is_physically_parked(WindowId(3)));
    rig
}

#[test]
fn a_click_over_the_desktop_on_a_column_peeking_in_brings_it_in() {
    let mut rig = peeking_rig();
    let strip = Point { x: 995.0, y: 300.0 };
    let tiler = &rig.tiler;
    let world = &rig.world;
    assert_eq!(
        tiler.clicked_tile(world, None, false, strip),
        Some(Clicked::Peek(WindowId(3)))
    );
    assert_eq!(
        tiler.clicked_tile(world, Some(WindowId(77)), true, strip),
        Some(Clicked::Peek(WindowId(3))),
        "the desktop under it"
    );
    // A bar, a floating window or another app's window there takes the click.
    assert_eq!(
        tiler.clicked_tile(world, Some(WindowId(77)), false, strip),
        None
    );
    // Off the strip it shows in: beside the display, or where the column is not.
    let beside = Point {
        x: 1010.0,
        y: 300.0,
    };
    assert_eq!(tiler.clicked_tile(world, None, false, beside), None);
    let above = Point { x: 995.0, y: 20.0 };
    assert_ne!(
        tiler.clicked_tile(world, None, true, above),
        Some(Clicked::Peek(WindowId(3)))
    );
    // A tile at its frame over the desktop is not what WindowServer found.
    let on_first = Point { x: 200.0, y: 300.0 };
    assert_eq!(
        tiler.clicked_tile(world, Some(WindowId(77)), true, on_first),
        None
    );
    // Let go of there, the column is focused as by a command, which scrolls it in.
    rig.tiler.early.clear();
    rig.tiler.reconfigured = false;
    let clicked = rig.tiler.clicked_tile(&rig.world, None, false, strip);
    rig.tiler.click_on(&rig.world, clicked);
    let queued: Vec<_> = rig.tiler.early.iter().map(|(c, _)| *c).collect();
    assert_eq!(queued, [Command::FocusWindow(WindowId(3))]);
    assert!(rig.tiler.reconfigured);
    // That command brings it in whole.
    rig.tiler
        .tiling
        .command(&rig.world, Command::FocusWindow(WindowId(3)), None);
    rig.tiler.tiling.update(&rig.world);
    let h = rig.tiler.tiling.scroll_hints()[&WindowId(3)];
    assert!(!h.peek_transform && h.viewport_clip.is_none(), "{h:?}");
    assert!(!rig.tiler.tiling.is_physically_parked(WindowId(3)));
}

#[test]
fn a_click_on_a_column_peeking_in_found_where_it_shows_brings_it_in_too() {
    let rig = peeking_rig();
    let strip = Point { x: 995.0, y: 300.0 };
    // WindowServer hit-testing it as transformed: found where it shows.
    assert_eq!(
        rig.tiler
            .clicked_tile(&rig.world, Some(WindowId(3)), false, strip),
        Some(Clicked::Peek(WindowId(3)))
    );
    // Found off the strip it shows in, it is not clicked there.
    let beside = Point {
        x: 1010.0,
        y: 300.0,
    };
    assert_eq!(
        rig.tiler
            .clicked_tile(&rig.world, Some(WindowId(3)), false, beside),
        None
    );
}

#[test]
fn a_click_on_a_column_peeking_in_on_a_tape_that_scrolls_no_more_focuses_nothing() {
    use meguri_core::{LayoutCommand, ScrollingCommand};
    let mut rig = peeking_rig();
    let inhibit = Command::Layout(LayoutCommand::Scrolling(ScrollingCommand::InhibitScroll(
        Toggle::On,
    )));
    rig.tiler.tiling.command(&rig.world, inhibit, None);
    rig.tiler.tiling.update(&rig.world);
    let h = rig.tiler.tiling.scroll_hints()[&WindowId(3)];
    assert!(h.peek_transform && rig.tiler.tiling.scroll_inhibited(h.workspace));
    rig.tiler.early.clear();
    rig.tiler.reconfigured = false;
    let strip = Point { x: 995.0, y: 300.0 };
    for under in [None, Some(WindowId(3))] {
        let clicked = rig.tiler.clicked_tile(&rig.world, under, false, strip);
        assert_eq!(clicked, Some(Clicked::Peek(WindowId(3))));
        rig.tiler.click_on(&rig.world, clicked);
    }
    assert!(
        rig.tiler.early.is_empty(),
        "left in its corner, not focused"
    );
    assert!(!rig.tiler.reconfigured);
}

/// A plain left press is the tap's own only once the pointer moves: a click (press
/// and release within the drag slop) is handed back to the app, and the tile is
/// never picked up.
#[test]
fn a_plain_press_that_never_moves_leaves_the_tile_alone() {
    let mut rig = Rig::new();
    let mut actions = Vec::new();
    let mut pass = Pass::default();
    let drags = [
        Drag::PlainPress(Point { x: 500.0, y: 40.0 }),
        Drag::Release(Point { x: 500.0, y: 40.0 }),
    ];
    let scene = Scene {
        cid: 0,
        world: &rig.world,
        apps: &HashMap::new(),
        borders: &None,
        own_windows: false,
    };
    rig.tiler.run_drags(&scene, &drags, &mut pass, &mut actions);
    assert_eq!(actions, [], "no drag began");
    assert_eq!(rig.tiler.tiling.dragging(), None);
    assert!(rig.tiler.tiling.is_tiled(WindowId(1)));
}

/// A plain press in the gap between two tiles is the tile's, though WindowServer
/// finds the desktop there, not a window of ours. Taken for another window's, the
/// grab would never begin, and the app's own resize would be snapped back.
#[test]
fn a_press_in_a_gap_between_tiles_belongs_to_the_tile() {
    let mut rig = Rig::new();
    rig.add([window(2, 0, None, Rect::new(500.0, 30.0, 500.0, 600.0))]);
    rig.tiler.tiling.update(&rig.world);
    let (a, b) = (WindowId(1), WindowId(2));
    let desktop = WindowId(99999);
    // A press in the gap (x = 500) that WindowServer finds the desktop at, or
    // nothing: it is the tile's.
    assert!(rig.tiler.press_is_a_tile(&rig.world, b, Some(desktop)));
    assert!(rig.tiler.press_is_a_tile(&rig.world, b, None));
    // WindowServer finds the tile itself (an edge inside its frame): its own.
    assert!(rig.tiler.press_is_a_tile(&rig.world, b, Some(b)));
    // A floating window over the tile: the press is the app's, not the tile's.
    rig.tiler
        .tiling
        .command(&rig.world, Command::Float(Toggle::On), Some(a));
    rig.tiler.tiling.update(&rig.world);
    assert!(!rig.tiler.press_is_a_tile(&rig.world, b, Some(a)));
}

/// What the tap decides a plain press with: the tiles the core last laid out, and
/// the mouse settings then.
#[test]
fn plain_targets_are_published_for_the_tap_and_carry_the_mouse_settings() {
    let mut rig = Rig::new();
    let mut actions = Vec::new();
    {
        let scene = Scene {
            cid: 0,
            world: &rig.world,
            apps: &HashMap::new(),
            borders: &None,
            own_windows: false,
        };
        rig.tiler.place(&scene, &[], None, &mut actions);
    }
    let published = rig.tiler.handles.plain.clone();
    // The window is laid out with the default 20-point outer gap, so its frame
    // starts at (20, 50): 20 points down is its title bar (and clear of the edge),
    // 300 its middle.
    assert!(
        published.hit(Point { x: 500.0, y: 70.0 }).is_some(),
        "the title bar"
    );
    assert!(
        published.hit(Point { x: 500.0, y: 300.0 }).is_none(),
        "the middle of a tile"
    );
    let settings = TilingConfig {
        mouse: meguri_core::MouseSettings {
            drag_title_bar: false,
            ..meguri_core::MouseSettings::default()
        },
        ..TilingConfig::default()
    };
    rig.tiler.tiling.configure(settings);
    {
        let scene = Scene {
            cid: 0,
            world: &rig.world,
            apps: &HashMap::new(),
            borders: &None,
            own_windows: false,
        };
        rig.tiler.place(&scene, &[], None, &mut actions);
    }
    assert!(published.hit(Point { x: 500.0, y: 70.0 }).is_none());
}

/// The only tile of a workspace has no split to move in either direction: the tap
/// must leave its edges to the app, not swallow a press that would resize nothing.
#[test]
fn the_tap_leaves_a_sole_tiles_edges_to_the_app() {
    let mut rig = Rig::new();
    let mut actions = Vec::new();
    {
        let scene = Scene {
            cid: 0,
            world: &rig.world,
            apps: &HashMap::new(),
            borders: &None,
            own_windows: false,
        };
        rig.tiler.place(&scene, &[], None, &mut actions);
    }
    let published = rig.tiler.handles.plain.clone();
    let frame = rig.tiler.tiling.targets()[0].frame;
    for at in [
        Point {
            x: frame.origin.x - 2.0,
            y: 300.0,
        },
        Point {
            x: frame.max_x() + 2.0,
            y: 300.0,
        },
        Point {
            x: 500.0,
            y: frame.origin.y - 2.0,
        },
        Point {
            x: 500.0,
            y: frame.max_y() + 2.0,
        },
    ] {
        assert!(!published.takes(at), "{at:?}: nothing to resize");
    }
    assert!(
        published.takes(Point { x: 500.0, y: 70.0 }),
        "its title bar still moves it"
    );
}

/// A plain left press on the split between two tiles is taken by the tap and
/// begins a resize, as a plain press in a title bar begins a move.
#[test]
fn a_plain_press_on_the_split_between_two_tiles_begins_a_resize() {
    let mut rig = Rig::new();
    rig.add([window(2, 0, None, Rect::new(0.0, 30.0, 1000.0, 600.0))]);
    let scene = Scene {
        cid: 0,
        world: &rig.world,
        apps: &HashMap::new(),
        borders: &None,
        own_windows: false,
    };
    let mut actions = Vec::new();
    rig.tiler.place(&scene, &[], None, &mut actions);
    let targets = rig.tiler.tiling.plain_targets(&rig.world);
    assert_eq!(targets.tiles.len(), 2, "{:#?}", targets.tiles);
    let mut xs: Vec<(f64, f64)> = targets
        .tiles
        .iter()
        .map(|t| (t.frame.origin.x, t.frame.max_x()))
        .collect();
    xs.sort_by(|a, b| a.0.total_cmp(&b.0));
    // The middle of the gap between them, at the middle of their height.
    let split = Point {
        x: (xs[0].1 + xs[1].0) / 2.0,
        y: 330.0,
    };
    assert!(targets.takes(split), "the tap takes the gap press");
    let mut pass = Pass::default();
    let drags = [
        Drag::PlainPress(split),
        Drag::Move(Point {
            x: split.x - 40.0,
            y: split.y,
        }),
    ];
    rig.tiler.run_drags(&scene, &drags, &mut pass, &mut actions);
    assert!(
        matches!(
            actions.last(),
            Some(Action::DragBegan(Grab::Resize, Some(_)))
        ),
        "{actions:?}"
    );
    assert!(matches!(
        rig.tiler.tiling.dragging(),
        Some((_, Grab::Resize))
    ));
}

/// A floating window WindowServer passes over (the app's alpha for it is 0) belongs to no
/// press: the tap takes the press for the tile under it, and the core must begin the
/// same grab, or the press the tap already swallowed would reach neither the tile nor
/// the app. One with alpha is the app's at both stages.
#[test]
fn a_press_window_server_passes_over_is_taken_for_the_tile_below_it() {
    let mut rig = Rig::new();
    rig.add([window(2, 0, None, Rect::new(0.0, 30.0, 1000.0, 600.0))]);
    let b = WindowId(2);
    let over_both = Rect::new(400.0, 30.0, 300.0, 600.0);
    let float = |alpha| ServerWindow {
        alpha,
        tags: WindowTags(WindowTags::DOCUMENT | WindowTags::FLOATING),
        ..window(3, 0, None, over_both)
    };
    // The middle of the gap between the two tiles, at the middle of their height.
    let split_between = |tiler: &Tiler, world: &World| {
        let targets = tiler.tiling.plain_targets(world);
        let mut xs: Vec<(f64, f64)> = targets
            .tiles
            .iter()
            .map(|t| (t.frame.origin.x, t.frame.max_x()))
            .collect();
        xs.sort_by(|a, b| a.0.total_cmp(&b.0));
        Point {
            x: (xs[0].1 + xs[1].0) / 2.0,
            y: 330.0,
        }
    };
    let plain_began = |rig: &mut Rig, under: Option<WindowId>, actions: &mut Vec<Action>| {
        let from = split_between(&rig.tiler, &rig.world);
        let scene = Scene {
            cid: 0,
            world: &rig.world,
            apps: &HashMap::new(),
            borders: &None,
            own_windows: false,
        };
        rig.tiler.plain_began_under(
            &scene,
            from,
            Point {
                x: from.x - 40.0,
                y: from.y,
            },
            under,
            actions,
        );
    };
    // Shown, the floating window is the app's at both stages.
    rig.add([float(1.0)]);
    assert!(
        !rig.tiler
            .tiling
            .plain_targets(&rig.world)
            .takes(split_between(&rig.tiler, &rig.world)),
        "the tap leaves it to the app"
    );
    assert!(!rig.tiler.press_is_a_tile(&rig.world, b, Some(WindowId(3))));
    let mut actions = Vec::new();
    plain_began(&mut rig, Some(WindowId(3)), &mut actions);
    assert_eq!(actions, [], "the core begins nothing");
    assert_eq!(rig.tiler.tiling.dragging(), None);
    // Transparent, WindowServer passes over it: the tile's edge is the one taken, and
    // the resize the tap already swallowed begins.
    rig.add([float(0.0)]);
    assert!(
        rig.tiler
            .tiling
            .plain_targets(&rig.world)
            .takes(split_between(&rig.tiler, &rig.world)),
        "the tap takes it for the tile"
    );
    assert!(rig.tiler.press_is_a_tile(&rig.world, b, Some(WindowId(3))));
    plain_began(&mut rig, Some(WindowId(3)), &mut actions);
    assert!(
        matches!(
            actions.last(),
            Some(Action::DragBegan(Grab::Resize, Some(_)))
        ),
        "{actions:?}"
    );
    assert!(matches!(
        rig.tiler.tiling.dragging(),
        Some((_, Grab::Resize))
    ));
}

fn group_command(rig: &mut Rig, cmd: meguri_core::GroupCommand, subject: u32) {
    rig.tiler
        .tiling
        .command(&rig.world, Command::Group(cmd), Some(WindowId(subject)));
    rig.tiler.tiling.update(&rig.world);
}

#[test]
fn borders_take_the_colours_of_groups_and_locked_groups_not_of_groups_denied() {
    use meguri_core::GroupCommand as G;
    let mut rig = Rig::new();
    rig.world.take_listing();
    rig.world.take_reads();
    rig.world.apply(Event::ActiveSpaceChanged);
    let (mut borders, painter) = Borders::detached();
    let style = Style::default();
    let colour = |rig: &mut Rig, borders: &mut Borders| {
        rig.tiler
            .update_borders(borders, &rig.world, &[], Instant::now());
        painter
            .try_iter()
            .flatten()
            .filter_map(|op| match op {
                border::Op::Make { id, color, .. } | border::Op::Recolor { id, color }
                    if id == WindowId(1) =>
                {
                    Some(color.border)
                }
                _ => None,
            })
            .last()
    };
    assert_eq!(colour(&mut rig, &mut borders), Some(style.inactive));
    borders.answer(border::Reply::Made {
        id: WindowId(1),
        make: 0,
        window: 100,
        radius: 9.0,
    });
    group_command(&mut rig, G::DenyFromGroup(Toggle::On), 1);
    assert_eq!(
        colour(&mut rig, &mut borders),
        None,
        "denying denies a group, and there is none"
    );
    group_command(&mut rig, G::Toggle, 1);
    assert_eq!(colour(&mut rig, &mut borders), Some(style.group_inactive));
    group_command(&mut rig, G::DenyFromGroup(Toggle::On), 1);
    assert_eq!(colour(&mut rig, &mut borders), None, "a group denied still");
    group_command(&mut rig, G::DenyFromGroup(Toggle::Off), 1);
    group_command(
        &mut rig,
        G::Lock {
            all: false,
            toggle: Toggle::On,
        },
        1,
    );
    assert_eq!(
        colour(&mut rig, &mut borders),
        Some(style.group_locked_inactive)
    );
    group_command(
        &mut rig,
        G::Lock {
            all: false,
            toggle: Toggle::Off,
        },
        1,
    );
    assert_eq!(colour(&mut rig, &mut borders), Some(style.group_inactive));
    group_command(
        &mut rig,
        G::Lock {
            all: true,
            toggle: Toggle::On,
        },
        1,
    );
    assert_eq!(
        colour(&mut rig, &mut borders),
        Some(style.group_locked_inactive),
        "every group locked"
    );
    group_command(&mut rig, G::Toggle, 1);
    assert_eq!(colour(&mut rig, &mut borders), Some(style.inactive));
}

#[test]
fn groups_are_observed_snapshotted_and_fed_as_the_core_has_them() {
    use meguri_core::{GroupCommand as G, Workspace};
    use meguri_ipc::GroupDto;
    let (mut rig, events, feed, _) = feeding();
    rig.apply(Event::AppActivated(PID));
    rig.key(1);
    observed_all(&mut rig, &events);
    batch_of(&feed);
    group_command(&mut rig, G::Toggle, 1);
    rig.add([window(2, 0, None, Rect::new(500.0, 30.0, 500.0, 600.0))]);
    rig.key(2);
    let seen = observed_all(&mut rig, &events);
    assert!(seen.contains(&CoreEvent::WorkspaceChanged), "{seen:?}");
    let g = rig
        .tiler
        .tiling
        .group_of(WindowId(1))
        .expect("grouped")
        .clone();
    let fed = batch_of(&feed);
    let wired: Vec<&meguri_ipc::Event> = fed
        .iter()
        .flat_map(|f| match f {
            IpcFeed::Batch { events, .. } => events.iter().map(|i| &i.1).collect(),
            _ => Vec::new(),
        })
        .collect();
    let opened = wired.iter().find_map(|e| match e {
        meguri_ipc::Event::WindowOpen(open) => Some(&open.window),
        _ => None,
    });
    assert_eq!(
        opened
            .and_then(|w| w.group.as_ref())
            .map(|g| g.members.clone()),
        Some(vec![1, 2]),
        "{wired:?}"
    );
    let counted = wired.iter().find_map(|e| match e {
        meguri_ipc::Event::WorkspaceChanged(c) => c.workspaces.iter().find(|w| w.id == "1"),
        _ => None,
    });
    assert_eq!(counted.map(|w| w.group_count), Some(1), "{wired:?}");
    assert_eq!(g.members(), [WindowId(1), WindowId(2)]);
    assert_eq!(g.current(), WindowId(2));
    assert!(rig.tiler.tiling.is_group_hidden(WindowId(1)));

    let (one, two) = (info(&rig, 1), info(&rig, 2));
    assert_eq!((one.group, two.group), (Some(g.id()), Some(g.id())));
    assert_eq!(
        one.frame, two.frame,
        "where its group shows, not its corner"
    );

    let dto = |locked| GroupDto {
        id: g.id().0,
        locked,
        denied: false,
        current: 2,
        members: vec![1, 2],
    };
    let state = rig.tiler.ipc_state(&rig.world);
    assert_eq!(state.windows[0].group, Some(dto(false)));
    assert_eq!(state.windows[1].group, Some(dto(false)));
    assert_eq!(state.windows[0].frame, state.windows[1].frame);
    let ws = |state: &meguri_ipc::StateDto| {
        state
            .workspaces
            .iter()
            .find(|w| w.id == "1")
            .unwrap()
            .group_count
    };
    assert_eq!(ws(&state), 1);

    let snapshot = crate::query::Snapshot::new(&rig.world, &rig.tiler.tiling, &rig.tiler.history);
    let shown = |id| snapshot.window(WindowId(id)).unwrap();
    assert_eq!(shown(1).group, Some(g.id()));
    assert_eq!(shown(1).frame, shown(2).frame);
    assert_eq!(
        snapshot.groups,
        [crate::query::GroupInfo {
            id: g.id(),
            workspace: Some(Workspace::numbered(1)),
            locked: false,
            denied: false,
            current_index: 1,
            members: vec![WindowId(1), WindowId(2)],
        }]
    );
    assert_eq!(
        snapshot
            .workspace(Workspace::numbered(1))
            .unwrap()
            .group_count,
        1
    );

    group_command(
        &mut rig,
        G::Lock {
            all: true,
            toggle: Toggle::On,
        },
        2,
    );
    observed_all(&mut rig, &events);
    let state = rig.tiler.ipc_state(&rig.world);
    assert_eq!(state.windows[1].group, Some(dto(true)));
    let snapshot = crate::query::Snapshot::new(&rig.world, &rig.tiler.tiling, &rig.tiler.history);
    assert!(!snapshot.groups[0].locked, "not locked itself");

    group_command(&mut rig, G::Toggle, 2);
    let seen = observed_all(&mut rig, &events);
    assert!(seen.contains(&CoreEvent::WorkspaceChanged), "{seen:?}");
    assert_eq!((info(&rig, 1).group, info(&rig, 2).group), (None, None));
    let state = rig.tiler.ipc_state(&rig.world);
    assert!(state.windows.iter().all(|w| w.group.is_none()));
    assert_eq!(ws(&state), 0);
}

#[test]
fn the_scene_shows_the_bars_of_the_groups_shown_with_their_tabs() {
    use crate::decor::groupbar::GroupBarTab;
    use meguri_core::GroupCommand as G;
    let mut rig = Rig::new();
    rig.apply(Event::AppActivated(PID));
    rig.key(1);
    group_command(&mut rig, G::Toggle, 1);
    let mut two = window(2, 0, None, Rect::new(500.0, 30.0, 500.0, 600.0));
    two.title = Some("Two".into());
    rig.add([two]);
    rig.key(2);
    let g = rig.tiler.tiling.group_of(WindowId(1)).unwrap().clone();
    assert_eq!(g.members(), [WindowId(1), WindowId(2)]);
    let scene = rig.tiler.scene(&rig.world, 0);
    let rect = rig.tiler.tiling.group_bars()[0].rect;
    assert_eq!(scene.groupbars.len(), 1);
    let bar = &scene.groupbars[0];
    assert_eq!(
        (bar.group_id, bar.anchor, bar.frame, bar.scale, bar.space),
        (g.id(), WindowId(2), rect, 1.0, Some(7))
    );
    assert_eq!(
        (bar.level, bar.sublevel),
        (0, rig.tiler.placer.sublevel(WindowId(2)))
    );
    assert!(bar.focused && !bar.locked);
    assert_eq!(
        bar.tabs,
        [
            GroupBarTab {
                window: WindowId(1),
                title: "Fixture".into(),
                active: false,
            },
            GroupBarTab {
                window: WindowId(2),
                title: "Two".into(),
                active: true,
            },
        ],
        "a window without a title shows its app's name"
    );
    assert_eq!(
        scene.groupbar_config,
        rig.tiler.tiling.config().group.groupbar
    );
    assert!(scene.has_overlays() && !scene.dims());

    let hits = rig.tiler.groupbar_hits(&rig.world, &scene, 0);
    let first = Point {
        x: rect.origin.x + 1.0,
        y: rect.origin.y + rect.size.height / 2.0,
    };
    assert_eq!(
        hits.hit_tab(first),
        Some(crate::decor::groupbar::TabHit {
            group: g.id(),
            index: 0,
            window: WindowId(1),
        })
    );
    rig.tiler.publish_groupbar_hits(hits.clone());
    assert_eq!(*rig.tiler.handles.groupbars.lock().unwrap(), hits);
    rig.add([window(3, 3, None, Rect::new(0.0, 0.0, 300.0, 300.0))]);
    let scene = rig.tiler.scene(&rig.world, 0);
    let covered = rig.tiler.groupbar_hits(&rig.world, &scene, 0);
    assert_eq!(covered.hit_tab(first), None);
    assert!(
        covered
            .hit_tab(Point {
                x: rect.max_x() - 1.0,
                ..first
            })
            .is_some()
    );

    group_command(
        &mut rig,
        G::Lock {
            all: true,
            toggle: Toggle::On,
        },
        2,
    );
    assert!(
        rig.tiler.scene(&rig.world, 0).groupbars[0].locked,
        "every group locked"
    );
    rig.key(3);
    let scene = rig.tiler.scene(&rig.world, 0);
    assert!(!scene.groupbars[0].focused, "the focus elsewhere");

    rig.reconfigure(|c| c.group.groupbar.enabled = false);
    rig.tiler.tiling.update(&rig.world);
    let scene = rig.tiler.scene(&rig.world, 0);
    assert!(scene.groupbars.is_empty());
    assert_eq!(
        scene.groupbar_config,
        meguri_core::GroupBarConfig::default()
    );
    rig.reconfigure(|c| c.group.groupbar.enabled = true);
    rig.tiler.tiling.update(&rig.world);
    assert_eq!(rig.tiler.scene(&rig.world, 0).groupbars.len(), 1);
    group_command(&mut rig, G::Toggle, 2);
    assert!(
        rig.tiler.scene(&rig.world, 0).groupbars.is_empty(),
        "dissolved"
    );
}

#[test]
fn a_group_of_one_shows_its_bar_unless_disable_when_only() {
    use meguri_core::GroupCommand as G;
    let mut rig = Rig::new();
    group_command(&mut rig, G::Toggle, 1);
    let scene = rig.tiler.scene(&rig.world, 0);
    assert_eq!(scene.groupbars.len(), 1);
    assert_eq!(scene.groupbars[0].tabs.len(), 1);
    assert!(scene.groupbars[0].tabs[0].active);
    rig.reconfigure(|c| c.group.groupbar.disable_when_only = true);
    rig.tiler.tiling.update(&rig.world);
    assert!(rig.tiler.scene(&rig.world, 0).groupbars.is_empty());
}

fn group_of_three() -> (Rig, meguri_core::GroupId) {
    use meguri_core::GroupCommand as G;
    let mut rig = Rig::new();
    rig.apply(Event::AppActivated(PID));
    rig.key(1);
    group_command(&mut rig, G::Toggle, 1);
    rig.add([window(2, 0, None, Rect::new(500.0, 30.0, 500.0, 600.0))]);
    rig.key(2);
    rig.tiler.tiling.update(&rig.world);
    rig.add([window(3, 0, None, Rect::new(500.0, 30.0, 500.0, 600.0))]);
    rig.key(3);
    rig.tiler.tiling.update(&rig.world);
    let g = rig.tiler.tiling.group_of(WindowId(1)).unwrap().clone();
    assert_eq!(g.members(), [WindowId(1), WindowId(2), WindowId(3)]);
    assert_eq!(g.current(), WindowId(3));
    (rig, g.id())
}

#[test]
fn group_next_twice_in_one_batch_steps_twice() {
    use meguri_core::GroupCommand as G;
    let (mut rig, _) = group_of_three();
    let mut pass = Pass::default();
    let mut actions = Vec::new();
    rig.tiler.run_commands(
        &rig.world,
        vec![
            (Command::Group(G::Next), None),
            (Command::Group(G::Next), None),
        ],
        &mut pass,
        &mut actions,
    );
    rig.tiler.tiling.update(&rig.world);
    let g = rig.tiler.tiling.group_of(WindowId(1)).unwrap();
    assert_eq!(g.current(), WindowId(2), "3 → 1 → 2, {actions:?}");
    let focused: Vec<u32> = rig.focus_requests().into_iter().map(|(id, _)| id).collect();
    assert_eq!(focused, [1, 2]);
}

#[test]
fn a_child_popup_over_a_bar_covers_its_tabs() {
    use meguri_core::GroupCommand as G;
    let (mut rig, _) = group_of_three();
    let scene = rig.tiler.scene(&rig.world, 0);
    let rect = scene.groupbars[0].frame;
    let first = Point {
        x: rect.origin.x + 1.0,
        y: rect.origin.y + rect.size.height / 2.0,
    };
    assert!(
        rig.tiler
            .groupbar_hits(&rig.world, &scene, 0)
            .hit_tab(first)
            .is_some()
    );
    rig.add([window(9, 101, Some(3), Rect::new(0.0, 0.0, 200.0, 200.0))]);
    assert!(
        rig.world.window(WindowId(9)).is_none(),
        "a child, not tracked"
    );
    let hits = rig.tiler.groupbar_hits(&rig.world, &scene, 0);
    assert_eq!(hits.hit_tab(first), None);
    assert!(!hits.on_bar(first));
    assert!(
        hits.hit_tab(Point {
            x: rect.max_x() - 1.0,
            ..first
        })
        .is_some(),
        "clear of the popup"
    );
    rig.apply(Event::Server {
        notice: meguri_core::ServerNotice::RemovedFromSpace,
        id: WindowId(9),
    });
    assert!(
        rig.tiler
            .groupbar_hits(&rig.world, &scene, 0)
            .hit_tab(first)
            .is_some(),
        "closed"
    );
    group_command(&mut rig, G::Toggle, 3);
}

fn floater(id: u32, frame: Rect) -> ServerWindow {
    ServerWindow {
        tags: WindowTags(WindowTags::DOCUMENT),
        ..window(id, 0, None, frame)
    }
}

fn floating_group(frame: Rect) -> (Rig, Rect) {
    use meguri_core::GroupCommand as G;
    let mut rig = Rig::new();
    rig.apply(Event::AppActivated(PID));
    rig.add([
        floater(2, frame),
        floater(3, Rect::new(600.0, 400.0, 300.0, 200.0)),
    ]);
    group_command(&mut rig, G::Toggle, 2);
    let scene = rig.tiler.scene(&rig.world, 0);
    assert_eq!(
        scene.groupbars.len(),
        1,
        "{:?}",
        rig.tiler.tiling.group_bars()
    );
    let bar = scene.groupbars[0].frame;
    (rig, bar)
}

#[test]
fn a_floating_window_in_front_of_a_floating_groupbar_covers_it() {
    let (mut rig, bar) = floating_group(Rect::new(100.0, 200.0, 400.0, 300.0));
    let mid = bar.center();
    rig.key(2);
    assert!(
        rig.tiler
            .groupbar_hits(&rig.world, &rig.tiler.scene(&rig.world, 0), 0)
            .on_bar(mid)
    );
    rig.add([floater(3, Rect::new(50.0, 100.0, 300.0, 200.0))]);
    let scene = rig.tiler.scene(&rig.world, 0);
    assert_eq!(
        (scene.groupbars[0].level, scene.groupbars[0].sublevel),
        (0, rig.tiler.placer.sublevel(WindowId(3)))
    );
    let hits = rig.tiler.groupbar_hits(&rig.world, &scene, 0);
    assert!(
        hits.on_bar(mid),
        "behind the group's window, which is focused"
    );
    rig.key(3);
    let hits = rig.tiler.groupbar_hits(&rig.world, &scene, 0);
    assert_eq!(hits.hit_tab(mid), None, "the window focused is in front");
    assert!(!hits.on_bar(mid));
    assert!(
        hits.on_bar(Point {
            x: bar.max_x() - 1.0,
            ..mid
        }),
        "clear of it"
    );
}

#[test]
fn a_floating_window_focused_last_covers_a_floating_groupbar() {
    let (mut rig, bar) = floating_group(Rect::new(100.0, 200.0, 400.0, 300.0));
    let mid = bar.center();
    rig.add([
        floater(3, Rect::new(50.0, 100.0, 300.0, 200.0)),
        floater(4, Rect::new(600.0, 400.0, 300.0, 200.0)),
    ]);
    for id in [2, 3, 4] {
        rig.key(id);
        rig.tiler.history.observe(&rig.world, &rig.tiler.tiling);
    }
    let scene = rig.tiler.scene(&rig.world, 0);
    assert!(
        !rig.tiler.groupbar_hits(&rig.world, &scene, 0).on_bar(mid),
        "3 focused after the group's window"
    );
    for id in [3, 2, 4] {
        rig.key(id);
        rig.tiler.history.observe(&rig.world, &rig.tiler.tiling);
    }
    assert!(rig.tiler.groupbar_hits(&rig.world, &scene, 0).on_bar(mid));
}

#[test]
fn a_floating_groupbar_at_the_top_of_a_display_is_clear_of_its_window() {
    let (mut rig, bar) = floating_group(Rect::new(100.0, 35.0, 400.0, 300.0));
    rig.key(2);
    assert_eq!(bar.origin.y, 30.0, "clipped to what the display shows");
    assert!(bar.max_y() <= 35.0, "above its window: {bar:?}");
    let hits = rig
        .tiler
        .groupbar_hits(&rig.world, &rig.tiler.scene(&rig.world, 0), 0);
    assert!(hits.hit_tab(bar.center()).is_some());
    assert!(!hits.on_bar(Point { x: 300.0, y: 40.0 }), "on the window");
}

#[test]
fn a_scroll_on_the_bar_of_a_group_unfocused_takes_no_focus() {
    use meguri_core::GroupCommand as G;
    let (mut rig, gid) = group_of_three();
    rig.add([floater(5, Rect::new(600.0, 400.0, 300.0, 200.0))]);
    rig.key(5);
    rig.tiler.tiling.update(&rig.world);
    rig.focus_requests();
    let mut actions = Vec::new();
    rig.tiler.run_commands(
        &rig.world,
        vec![(
            Command::Group(G::SwitchMember {
                group: gid,
                index: 0,
            }),
            None,
        )],
        &mut Pass::default(),
        &mut actions,
    );
    assert!(
        matches!(
            actions[..],
            [Action::Command {
                effect: Effect::Relayout,
                ..
            }]
        ),
        "{actions:?}"
    );
    rig.tiler.tiling.update(&rig.world);
    assert_eq!(rig.tiler.tiling.group(gid).unwrap().current(), WindowId(1));
    assert_eq!(rig.focus_requests(), [], "the focus stays on 5");
}
