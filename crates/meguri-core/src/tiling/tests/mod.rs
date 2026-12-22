//! One 1000 x 630 display (a 30-point menu bar) unless a test plugs in two, the
//! fixture app (pid 10, in scope) and another (pid 20, out of scope).

mod commands;
mod drag;
mod groups;
mod layout;
mod layoutmsg;
mod monitors;
mod pinned;
mod reserve;
mod rules;
mod scrolling;
mod session;
mod special;
mod workspaces;

pub(super) use super::*;
pub(super) use crate::event::{ActivationPolicy, Pid, SpaceId};
pub(super) use crate::event::{AppInfo, Display, DisplayId, Event, ServerWindow, WindowTags};
pub(super) use crate::geometry::{Point, Rect};
pub(super) use crate::layout::{Direction, Gaps, Sides};
pub(super) use crate::rule::GapRule;
pub(super) use crate::session::Session;
pub(super) use crate::window_rule::{self, WindowRule};
pub(super) use crate::workspace::{self, Label, Special};
pub(super) use crate::world::World;

pub(super) const STANDARD: u64 = WindowTags::DOCUMENT | WindowTags::TILE_CAPABLE;
/// Not tile-capable: it floats.
pub(super) const FIXED: u64 = WindowTags::DOCUMENT;
pub(super) const VISIBLE: Rect = Rect::new(0.0, 30.0, 1000.0, 600.0);
pub(super) const GAPS: Gaps = Gaps::even(5.0, 0.0);
pub(super) const LEFT: Rect = Rect::new(0.0, 30.0, 495.0, 600.0);
pub(super) const RIGHT: Rect = Rect::new(505.0, 30.0, 495.0, 600.0);
/// Where a 300 x 200 window of a hidden workspace is parked.
pub(super) const PARKED: Rect = Rect::new(999.0, 629.0, 300.0, 200.0);
pub(super) const FLOAT: Rect = Rect::new(600.0, 100.0, 300.0, 200.0);
pub(super) const FIXTURE: &str = "dev.meguri.fixture";
pub(super) const OTHER: &str = "com.example.other";

pub(super) fn display(id: u32, monitor: &str, name: &str, bounds: Rect, space: u64) -> Display {
    Display {
        id: DisplayId(id),
        monitor: Monitor::named(monitor),
        name: name.into(),
        bounds,
        visible: Rect::new(
            bounds.origin.x,
            bounds.origin.y + 30.0,
            bounds.size.width,
            bounds.size.height - 30.0,
        ),
        current_space: Some(SpaceId(space)),
        scale: 1.0,
        fullscreen_space: false,
    }
}

pub(super) fn main_display(space: u64) -> Display {
    display(1, "1", "", Rect::new(0.0, 0.0, 1000.0, 630.0), space)
}

/// Displays side by side, 1000 points apart, each on its own Space.
pub(super) fn side_by_side(world: &mut World) {
    world.apply(Event::DisplaysChanged(vec![
        main_display(7),
        display(2, "2", "", Rect::new(1000.0, 0.0, 1000.0, 630.0), 8),
    ]));
}

fn app(pid: i32, bundle: &str) -> Event {
    Event::AppLaunched {
        app: AppInfo {
            pid: Pid(pid),
            bundle_id: Some(bundle.into()),
            name: bundle.into(),
            policy: ActivationPolicy::Regular,
            hidden: false,
        },
        initial: true,
    }
}

pub(super) fn world_on(displays: Vec<Display>) -> World {
    let mut world = World::new();
    world.apply(Event::DisplaysChanged(displays));
    world.apply(app(10, FIXTURE));
    world.apply(app(20, OTHER));
    world.apply(Event::InitialAppsListed);
    world
}

pub(super) fn world() -> World {
    world_on(vec![main_display(7)])
}

pub(super) fn open_with(world: &mut World, id: u32, pid: i32, tags: u64, bounds: Rect) {
    open_with_alpha(world, id, pid, tags, bounds, 1.0);
}

/// A window as it is seen by WindowServer, at `alpha` too: 0 is a fully transparent
/// one, which the hit test passes over.
pub(super) fn open_with_alpha(
    world: &mut World,
    id: u32,
    pid: i32,
    tags: u64,
    bounds: Rect,
    alpha: f32,
) {
    world.apply(Event::ServerWindows {
        windows: vec![ServerWindow {
            id: WindowId(id),
            pid: Pid(pid),
            bounds,
            level: 0,
            alpha,
            parent: None,
            tags: WindowTags(tags),
            on_screen: true,
            title: None,
        }],
        titles: true,
    });
}

/// A window of `pid` at (100, 100), 300 x 200, on the main display.
pub(super) fn open(world: &mut World, id: u32, pid: i32, tags: u64) {
    open_with(world, id, pid, tags, Rect::new(100.0, 100.0, 300.0, 200.0));
}

/// A standard window of the fixture app at `bounds`.
pub(super) fn open_at(world: &mut World, id: u32, bounds: Rect) {
    open_with(world, id, 10, STANDARD, bounds);
}

/// A window of the fixture app with `tags` moved or resized to `bounds`.
pub(super) fn put(world: &mut World, id: u32, tags: u64, bounds: Rect) {
    open_with(world, id, 10, tags, bounds);
}

pub(super) fn close(world: &mut World, id: u32) {
    world.apply(Event::Server {
        notice: crate::ServerNotice::Destroyed,
        id: WindowId(id),
    });
}

pub(super) fn focus(world: &mut World, id: u32) {
    activate(world, 10, Some(id));
}

pub(super) fn activate(world: &mut World, pid: i32, id: Option<u32>) {
    world.apply(Event::AppActivated(Pid(pid)));
    if let Some(id) = id {
        world.apply(Event::FocusedWindowChanged {
            pid: Pid(pid),
            id: Some(WindowId(id)),
        });
    }
}

/// With [`GAPS`], as every test has them.
fn tiling_in(scope: Scope, settings: Settings) -> Tiling {
    let mut t = Tiling::new(scope, settings);
    t.configure(TilingConfig {
        gaps: GAPS,
        ..TilingConfig::default()
    });
    t
}

/// Changes only what `change` changes of the configuration.
pub(super) fn reconfigure(t: &mut Tiling, change: impl FnOnce(&mut TilingConfig)) {
    let mut config = t.config().clone();
    change(&mut config);
    t.configure(config);
}

pub(super) fn tiling_with(settings: Settings) -> Tiling {
    tiling_in(Scope::bundles([FIXTURE.to_owned()]), settings)
}

pub(super) fn tiling_ruled(rules: Vec<GapRule>) -> Tiling {
    let mut t = tiling();
    reconfigure(&mut t, |c| c.gap_rules = rules);
    t
}

pub(super) fn tiling() -> Tiling {
    tiling_with(Settings::default())
}

/// Both apps in scope.
pub(super) fn tiling_both() -> Tiling {
    tiling_in(
        Scope::bundles([FIXTURE.to_owned(), OTHER.to_owned()]),
        Settings::default(),
    )
}

/// `w[tv1]`-style rule that keeps `x` points of outer gap on the left and right.
pub(super) fn gap_rule(filter: &str, x: f64) -> GapRule {
    GapRule {
        filter: crate::Filter::parse(filter).unwrap(),
        inner: None,
        outer: Some(Sides {
            top: 0.0,
            right: x,
            bottom: 0.0,
            left: x,
        }),
    }
}

pub(super) fn wide_rule(filter: &str) -> GapRule {
    gap_rule(filter, 300.0)
}

pub(super) fn frames(t: &mut Tiling, world: &World) -> Vec<(u32, Rect)> {
    t.update(world).iter().map(|t| (t.id.0, t.frame)).collect()
}

pub(super) fn sorted(mut v: Vec<(u32, Rect)>) -> Vec<(u32, Rect)> {
    v.sort_by_key(|(id, _)| *id);
    v
}

pub(super) fn frame_of(t: &mut Tiling, world: &World, id: u32) -> Option<Rect> {
    t.update(world)
        .iter()
        .find(|x| x.id == WindowId(id))
        .map(|x| x.frame)
}

pub(super) fn targets(t: &Tiling) -> Vec<(u32, Rect)> {
    sorted(t.targets().iter().map(|t| (t.id.0, t.frame)).collect())
}

pub(super) fn tiles(t: &mut Tiling, world: &mut World, ids: &[u32]) {
    for &id in ids {
        open(world, id, 10, STANDARD);
        t.update(world);
    }
}

/// Moves every window to its target, as the platform would.
pub(super) fn settle(t: &mut Tiling, world: &mut World) {
    let targets = t.update(world).to_vec();
    for target in targets {
        let tags = world.window(target.id).unwrap().tags.0;
        put(world, target.id.0, tags, target.frame);
    }
    t.update(world);
}

pub(super) fn float_at(t: &mut Tiling, world: &mut World, id: u32, at: Rect) {
    settle(t, world);
    t.command(world, Command::Float(Toggle::Toggle), Some(WindowId(id)));
    settle(t, world);
    put(world, id, STANDARD, at);
    t.update(world);
}

pub(super) fn pinned_window(t: &mut Tiling, world: &mut World) {
    put(world, 1, FIXED, FLOAT);
    t.update(world);
    assert_eq!(
        t.command(world, Command::Pin(Toggle::On), Some(WindowId(1))),
        Effect::Relayout
    );
}

/// The fixture app in front with window 1 tiled and focused.
pub(super) fn started(world: &mut World) -> Tiling {
    let mut t = tiling();
    open(world, 1, 10, STANDARD);
    focus(world, 1);
    t.update(world);
    t
}

pub(super) fn saved(t: &Tiling, world: &World) -> Session {
    Session::parse(&t.session(world).write()).expect("a session reads back")
}

pub(super) fn at(x: f64, y: f64) -> Point {
    Point { x, y }
}

pub(super) fn main() -> Monitor {
    Monitor::named("1")
}

pub(super) fn shown(t: &Tiling) -> u8 {
    t.shown(main()).unwrap_or(0)
}

pub(super) fn ws(number: u8) -> Option<Workspace> {
    Some(Workspace::numbered(number))
}

pub(super) fn on(t: &Tiling, id: u32) -> Option<u8> {
    t.workspace_of(WindowId(id)).and_then(Workspace::number)
}

pub(super) fn go(n: u8) -> Command {
    Command::Workspace(WorkspaceRef::Number(n))
}

pub(super) fn move_to(to: WorkspaceRef, follow: bool) -> Command {
    Command::MoveToWorkspace { to, follow }
}

pub(super) fn silently(n: u8) -> Command {
    move_to(WorkspaceRef::Number(n), false)
}

pub(super) fn magic() -> Special {
    Special::named("magic")
}

pub(super) fn toggle() -> Command {
    Command::ToggleSpecial(magic())
}

pub(super) fn scratch() -> Workspace {
    Workspace::special(magic())
}

pub(super) fn window_rule(statics: Vec<window_rule::Static>) -> WindowRule {
    let mut matcher = window_rule::Match::default();
    matcher.set(window_rule::Prop::Class(window_rule::Pattern::new(
        r"dev\.meguri\..*",
    )));
    WindowRule {
        matcher,
        statics,
        dynamics: Vec::new(),
    }
}

pub(super) fn to_workspace(n: u8, silent: bool) -> WindowRule {
    window_rule(vec![window_rule::Static::Workspace(Some((
        WorkspaceRef::Number(n),
        silent,
    )))])
}

pub(super) const LOWER: Rect = Rect::new(0.0, 660.0, 1000.0, 600.0);
pub(super) const NARROW_UPPER: Rect = Rect::new(300.0, 30.0, 400.0, 600.0);
pub(super) const NARROW_LOWER: Rect = Rect::new(300.0, 660.0, 400.0, 600.0);

pub(super) fn upper() -> Monitor {
    Monitor::named("UPPER")
}

pub(super) fn lower() -> Monitor {
    Monitor::named("LOWER")
}

pub(super) fn upper_display() -> Display {
    display(1, "UPPER", "Upper", Rect::new(0.0, 0.0, 1000.0, 630.0), 7)
}

pub(super) fn lower_display() -> Display {
    Display {
        scale: 2.0,
        ..display(2, "LOWER", "Lower", Rect::new(0.0, 630.0, 1000.0, 630.0), 8)
    }
}

/// Window 1 tiled on the upper display (workspace 1, focused), 2 on the lower one
/// (workspace 2).
pub(super) fn two_displays() -> (Tiling, World) {
    let mut world = world_on(vec![upper_display(), lower_display()]);
    let mut t = tiling();
    open_at(&mut world, 1, Rect::new(100.0, 100.0, 300.0, 200.0));
    open_at(&mut world, 2, Rect::new(100.0, 800.0, 300.0, 200.0));
    settle(&mut t, &mut world);
    focus(&mut world, 1);
    t.update(&world);
    t.take_switches();
    (t, world)
}
