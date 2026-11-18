//! What the config reads of the state with Hyprland's `hl.get_*`: a [`Snapshot`]
//! the core makes when the config thread asks for one
//! ([`crate::core::Inbox::query`]), and the [`History`] of the focus behind
//! `hl.get_last_window` and `hl.get_last_workspace`. The core makes nothing until
//! it is asked.

use meguri_core::{
    Display, Monitor, Pid, Rect, Special, Tiling, WindowId, Workspace, World, class_of,
    workspace::display_at,
};
use std::collections::HashMap;

/// A window in scope, as `HL.Window` shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowInfo {
    pub id: WindowId,
    pub pid: Pid,
    /// Its app's bundle id, else the app's name (what window rules match).
    pub class: String,
    pub title: String,
    /// Where the layout has it: a tile where it is laid out, a window of a hidden
    /// workspace where it goes back to when it is shown, else where it is.
    pub frame: Rect,
    /// Its workspace, also while it is away from it.
    pub workspace: Option<Workspace>,
    pub monitor: Option<Monitor>,
    pub floating: bool,
    pub pinned: bool,
    /// Not away from its workspace (minimized, its app hidden, on another Space).
    pub mapped: bool,
    /// In macOS's own full screen.
    pub fullscreen: bool,
}

/// A workspace that exists.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceInfo {
    pub workspace: Workspace,
    pub monitor: Monitor,
    /// Its window focused or moved there last.
    pub last_window: Option<WindowId>,
}

/// A display laid out on.
#[derive(Clone, Debug, PartialEq)]
pub struct MonitorInfo {
    pub display: Display,
    /// The numbered workspace it shows.
    pub shown: Option<u8>,
    /// The special workspace open on it.
    pub special: Option<Special>,
    /// The numbers it can show, for the `r` workspace selectors
    /// ([`Tiling::numbers_for`]).
    pub numbers: Vec<u8>,
}

/// The state as the config reads it, at one moment.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// In the order they were opened (window ids grow), as Hyprland's list is in the
    /// order of creation.
    pub windows: Vec<WindowInfo>,
    /// Numbered ones by number, then the special ones.
    pub workspaces: Vec<WorkspaceInfo>,
    /// In the order of the displays, the main one first.
    pub monitors: Vec<MonitorInfo>,
    pub focused_window: Option<WindowId>,
    pub focused_monitor: Option<Monitor>,
    /// Every window, the one focused last first: those never focused come last, in
    /// the order they were opened (as Hyprland's history has windows that open put
    /// at its far end).
    pub focus_order: Vec<WindowId>,
    /// The numbered workspaces in the order they were shown on the focused display,
    /// the latest last, with that display (Hyprland's history, which special
    /// workspaces stay out of).
    pub workspace_history: Vec<(Workspace, Monitor)>,
}

impl Snapshot {
    /// The state now.
    pub fn new(world: &World, tiling: &Tiling, history: &History) -> Self {
        let displays = world.displays();
        let laid_out: Vec<&Display> = tiling
            .monitors()
            .iter()
            .filter_map(|m| displays.iter().find(|d| d.monitor == *m))
            .collect();
        // Where the windows of hidden workspaces go back to; made only when asked.
        let unparked: HashMap<WindowId, Rect> = tiling
            .unparked(world)
            .into_iter()
            .map(|t| (t.id, t.frame))
            .collect();
        let targets: HashMap<WindowId, Rect> =
            tiling.targets().iter().map(|t| (t.id, t.frame)).collect();
        let mut windows = Vec::new();
        for w in world.windows() {
            let away = tiling.away_from(w.id);
            let workspace = tiling.workspace_of(w.id).or(away);
            if workspace.is_none() {
                continue;
            }
            let Some(app) = world.app(w.pid) else {
                continue;
            };
            let frame = unparked
                .get(&w.id)
                .or_else(|| targets.get(&w.id).filter(|_| !tiling.is_parked(w.id)))
                .copied()
                .unwrap_or(w.frame);
            let monitor = workspace
                .and_then(|ws| tiling.monitor_of(ws))
                .or_else(|| display_at(displays, frame).map(|d| d.monitor));
            windows.push(WindowInfo {
                id: w.id,
                pid: w.pid,
                class: class_of(&app.info).to_owned(),
                title: w.title.clone().unwrap_or_default(),
                frame,
                workspace,
                monitor,
                floating: away.is_none() && !tiling.is_tiled(w.id),
                pinned: tiling.is_pinned(w.id),
                mapped: away.is_none(),
                fullscreen: w.fullscreen(),
            });
        }
        let has = |id: WindowId| windows.iter().any(|w| w.id == id);
        let mut focus_order: Vec<WindowId> = history
            .focus
            .iter()
            .rev()
            .copied()
            .filter(|&id| has(id))
            .collect();
        for w in &windows {
            if !focus_order.contains(&w.id) {
                focus_order.push(w.id);
            }
        }
        let workspaces = tiling
            .workspaces()
            .map(|(workspace, monitor)| WorkspaceInfo {
                workspace,
                monitor,
                last_window: tiling.recent(workspace).filter(|&id| has(id)),
            })
            .collect();
        let monitors = laid_out
            .iter()
            .map(|d| MonitorInfo {
                display: (*d).clone(),
                shown: tiling.shown(d.monitor),
                special: tiling.open_special(d.monitor),
                numbers: tiling.numbers_for(world, d.monitor),
            })
            .collect();
        let focused_window = tiling.focused_window(world).filter(|&id| has(id));
        Self {
            windows,
            workspaces,
            monitors,
            focused_window,
            focused_monitor: tiling.focused_monitor(),
            focus_order,
            workspace_history: history.workspaces.clone(),
        }
    }

    /// Only the displays, when nothing is tiled.
    pub fn displays(world: &World) -> Self {
        Self {
            monitors: world
                .displays()
                .iter()
                .map(|d| MonitorInfo {
                    display: d.clone(),
                    shown: None,
                    special: None,
                    numbers: Vec::new(),
                })
                .collect(),
            ..Self::default()
        }
    }

    pub fn window(&self, id: WindowId) -> Option<&WindowInfo> {
        self.windows.iter().find(|w| w.id == id)
    }

    pub fn workspace(&self, ws: Workspace) -> Option<&WorkspaceInfo> {
        self.workspaces.iter().find(|w| w.workspace == ws)
    }

    pub fn monitor(&self, m: Monitor) -> Option<&MonitorInfo> {
        self.monitors.iter().find(|i| i.display.monitor == m)
    }

    /// The place of `m` in the order of the displays: Hyprland's monitor id.
    pub fn monitor_index(&self, m: Monitor) -> Option<usize> {
        self.monitors.iter().position(|i| i.display.monitor == m)
    }

    /// The displays, in their order.
    pub fn displays_in_order(&self) -> Vec<&Display> {
        self.monitors.iter().map(|m| &m.display).collect()
    }

    /// Whether `ws` is on screen.
    pub fn is_shown(&self, ws: Workspace) -> bool {
        self.workspace(ws)
            .and_then(|w| self.monitor(w.monitor))
            .is_some_and(|m| match ws {
                Workspace::Number(n) => m.shown == Some(n),
                Workspace::Special(s) => m.special == Some(s),
            })
    }
}

/// How long the histories get.
const HISTORY: usize = 64;

/// What had the focus, in order: windows and workspaces. Kept by the core after
/// each batch, a few lookups when nothing changed.
#[derive(Debug, Default)]
pub struct History {
    /// The latest last.
    focus: Vec<WindowId>,
    /// The latest last, each with the display it was shown on.
    workspaces: Vec<(Workspace, Monitor)>,
    seen_window: Option<WindowId>,
    seen_workspace: Option<(Workspace, Monitor)>,
}

impl History {
    /// Takes in what has the focus now.
    pub fn observe(&mut self, world: &World, tiling: &Tiling) {
        let window = tiling
            .focused_window(world)
            .filter(|&id| tiling.workspace_of(id).is_some());
        if window != self.seen_window {
            self.seen_window = window;
            if let Some(id) = window {
                self.focus.retain(|&w| w != id && world.window(w).is_some());
                self.focus.push(id);
                trim(&mut self.focus);
            }
        }
        let workspace = tiling
            .focused_monitor()
            .and_then(|m| tiling.shown(m).map(|n| (Workspace::numbered(n), m)));
        if workspace != self.seen_workspace {
            self.seen_workspace = workspace;
            if let Some(entry) = workspace {
                self.workspaces.retain(|&(ws, _)| ws != entry.0);
                self.workspaces.push(entry);
                trim(&mut self.workspaces);
            }
        }
    }
}

fn trim<T>(v: &mut Vec<T>) {
    if v.len() > HISTORY {
        v.drain(..v.len() - HISTORY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meguri_core::{
        ActivationPolicy, AppInfo, Command, DisplayId, Event, Gaps, Scope, ServerWindow, Settings,
        SpaceId, WindowTags, WorkspaceRef,
    };

    const STANDARD: u64 = WindowTags::DOCUMENT | WindowTags::TILE_CAPABLE;

    fn world() -> World {
        let mut world = World::new();
        world.apply(Event::DisplaysChanged(vec![Display {
            id: DisplayId(1),
            monitor: Monitor::named("QUERY-1"),
            name: "Built-in".into(),
            bounds: Rect::new(0.0, 0.0, 1000.0, 630.0),
            visible: Rect::new(0.0, 30.0, 1000.0, 600.0),
            current_space: Some(SpaceId(7)),
            scale: 2.0,
        }]));
        world.apply(Event::AppLaunched {
            app: AppInfo {
                pid: Pid(10),
                bundle_id: Some("dev.meguri.fixture".into()),
                name: "Fixture".into(),
                policy: ActivationPolicy::Regular,
                hidden: false,
            },
            initial: true,
        });
        world.apply(Event::InitialAppsListed);
        world
    }

    fn open(world: &mut World, id: u32, tags: u64) {
        world.apply(Event::ServerWindows {
            windows: vec![ServerWindow {
                id: WindowId(id),
                pid: Pid(10),
                bounds: Rect::new(100.0, 100.0, 300.0, 200.0),
                level: 0,
                alpha: 1.0,
                parent: None,
                tags: WindowTags(tags),
                on_screen: true,
                title: Some(format!("window {id}")),
            }],
            titles: true,
        });
    }

    fn focus(world: &mut World, id: u32) {
        world.apply(Event::AppActivated(Pid(10)));
        world.apply(Event::FocusedWindowChanged {
            pid: Pid(10),
            id: Some(WindowId(id)),
        });
    }

    #[test]
    fn a_snapshot_has_the_windows_where_the_layout_has_them_and_the_history() {
        let mut world = world();
        let mut tiling = Tiling::new(
            Scope::bundles(["dev.meguri.fixture".to_owned()]),
            Settings {
                gaps: Gaps::even(5.0, 0.0),
                rules: Vec::new(),
                area: None,
                border: 0.0,
            },
        );
        let mut history = History::default();
        open(&mut world, 1, STANDARD);
        open(&mut world, 2, WindowTags::DOCUMENT); // fixed size: floats
        focus(&mut world, 1);
        tiling.update(&world);
        history.observe(&world, &tiling);
        focus(&mut world, 2);
        tiling.update(&world);
        history.observe(&world, &tiling);
        let tile = tiling.targets()[0].frame;

        let s = Snapshot::new(&world, &tiling, &history);
        assert_eq!(s.windows.len(), 2);
        let one = s.window(WindowId(1)).unwrap();
        assert_eq!(one.class, "dev.meguri.fixture");
        assert_eq!(one.title, "window 1");
        assert_eq!(one.frame, tile);
        assert!(!one.floating && one.mapped);
        assert_eq!(one.workspace, Some(Workspace::numbered(1)));
        assert!(s.window(WindowId(2)).unwrap().floating);
        assert_eq!(s.focused_window, Some(WindowId(2)));
        assert_eq!(s.focus_order, [WindowId(2), WindowId(1)]);
        assert_eq!(s.monitors.len(), 1);
        assert_eq!(s.monitors[0].shown, Some(1));
        assert!(s.is_shown(Workspace::numbered(1)));
        assert_eq!(
            s.workspace_history,
            [(Workspace::numbered(1), Monitor::named("QUERY-1"))]
        );

        // Another workspace: the tile is parked, and still reads where it goes back.
        tiling.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        tiling.update(&world);
        history.observe(&world, &tiling);
        assert!(tiling.is_parked(WindowId(1)));
        let s = Snapshot::new(&world, &tiling, &history);
        assert_eq!(s.window(WindowId(1)).unwrap().frame, tile);
        assert!(!s.is_shown(Workspace::numbered(1)));
        assert_eq!(s.monitors[0].shown, Some(2));
        assert_eq!(
            s.workspace_history.iter().map(|e| e.0).collect::<Vec<_>>(),
            [Workspace::numbered(1), Workspace::numbered(2)]
        );
        assert!(s.workspace(Workspace::numbered(1)).is_some());
        assert!(s.workspace(Workspace::numbered(2)).is_some());
    }
}
