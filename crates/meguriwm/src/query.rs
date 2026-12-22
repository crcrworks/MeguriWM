//! The core makes a [`Snapshot`] only when the config thread asks for one.

use meguri_core::{
    ActivationPolicy, Display, Group, GroupId, Insets, LayoutKind, Monitor, Pid, Rect, Special,
    Tiling, WindowId, WorkArea, Workspace, World, class_of, workspace::display_at,
};
use meguri_ipc::{WindowLayoutColumnDto, WindowLayoutDto};
use std::{collections::HashMap, sync::Arc};

#[derive(Clone, Debug, PartialEq)]
pub struct WindowInfo {
    pub id: WindowId,
    pub pid: Pid,
    pub class: String,
    pub title: String,
    /// Where the layout has it: a tile where it is laid out (a column of a tape out
    /// of view where it shows when scrolled to), a window of a hidden workspace where
    /// it goes back to when it is shown, else where it is.
    pub frame: Rect,
    pub workspace: Option<Workspace>,
    pub monitor: Option<Monitor>,
    pub floating: bool,
    pub pinned: bool,
    /// Not away from its workspace (minimized, its app hidden, on another Space).
    pub mapped: bool,
    /// A tile of a tape shown whose column is out of view, parked off the displays.
    pub offscreen: bool,
    pub fullscreen: bool,
    /// For a tile: its layout and, on a tape, its column (`win.layout`).
    pub layout: Option<WindowLayoutDto>,
    pub group: Option<GroupId>,
    /// Kept out of groups (`denywindowfromgroup`, a `group = "deny"` rule).
    pub group_denied: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupInfo {
    pub id: GroupId,
    pub workspace: Option<Workspace>,
    pub locked: bool,
    pub denied: bool,
    pub current_index: usize,
    pub members: Vec<WindowId>,
}

impl GroupInfo {
    pub fn current(&self) -> WindowId {
        self.members[self.current_index]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceInfo {
    pub workspace: Workspace,
    pub monitor: Monitor,
    pub last_window: Option<WindowId>,
    pub tiled_layout: LayoutKind,
    /// Where the camera of a tape is, as `hl.get_scrolling_offset` has it: of a tape
    /// shown, 0 for one with no columns; `None` for a workspace that is no tape, or a
    /// tape with columns not shown.
    pub scrolling_offset: Option<f64>,
    pub group_count: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MonitorInfo {
    pub display: Display,
    pub shown: Option<u8>,
    pub special: Option<Special>,
    pub numbers: Vec<u8>,
    /// Where windows are laid out: the visible frame less what is reserved.
    pub effective_visible: Rect,
    /// The visible frame from the bounds (the menu bar, the Dock).
    pub os_reserved: Insets,
    /// The work area from the bounds.
    pub ipc_reserved: Insets,
    /// A reservation gave way to keep the smallest work area.
    pub clamped: bool,
    /// The display's UUID, kept so as not to look it up each time it is told.
    pub uuid: Arc<str>,
}

impl MonitorInfo {
    /// `display` as nothing is laid out on it: its work area is its visible frame.
    pub fn of_display(display: Display) -> Self {
        let os = Insets::between(display.bounds, display.visible);
        Self {
            uuid: display.monitor.uuid(),
            effective_visible: display.visible,
            os_reserved: os,
            ipc_reserved: os,
            clamped: false,
            display,
            shown: None,
            special: None,
            numbers: Vec::new(),
        }
    }

    /// `display` as `tiling` lays it out.
    pub fn laid_out(display: Display, world: &World, tiling: &Tiling) -> Self {
        let monitor = display.monitor;
        let mut info = Self::of_display(display);
        info.set_area(tiling.work_area_of_display(&info.display));
        info.shown = tiling.shown(monitor);
        info.special = tiling.open_special(monitor);
        info.numbers = tiling.numbers_for(world, monitor);
        info
    }

    /// Takes `area`, or the visible frame without one. Whether that changed it.
    pub fn set_area(&mut self, area: Option<WorkArea>) -> bool {
        let d = &self.display;
        let area = area.unwrap_or_else(|| {
            let os = Insets::between(d.bounds, d.visible);
            WorkArea {
                rect: d.visible,
                os_reserved: os,
                ipc_reserved: os,
                clamped: false,
            }
        });
        let changed = self.effective_visible != area.rect
            || self.os_reserved != area.os_reserved
            || self.ipc_reserved != area.ipc_reserved
            || self.clamped != area.clamped;
        self.effective_visible = area.rect;
        self.os_reserved = area.os_reserved;
        self.ipc_reserved = area.ipc_reserved;
        self.clamped = area.clamped;
        changed
    }
}

/// The app in front, among the regular ones, managed or not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrontmostAppInfo {
    pub pid: Pid,
    pub bundle_id: Option<String>,
    pub name: String,
    /// In the scope of the tiling.
    pub managed: bool,
}

impl FrontmostAppInfo {
    pub fn of(world: &World, tiling: &Tiling) -> Option<Self> {
        let pid = world.frontmost()?;
        let app = &world.app(pid)?.info;
        (app.policy == ActivationPolicy::Regular).then(|| Self {
            pid,
            bundle_id: app.bundle_id.clone(),
            name: app.name.clone(),
            managed: tiling.in_scope(world, pid),
        })
    }

    /// Whether `self` is what [`FrontmostAppInfo::of`] gives, without allocating.
    pub fn is(this: Option<&Self>, world: &World, tiling: &Tiling) -> bool {
        let now = world
            .frontmost()
            .and_then(|pid| world.app(pid))
            .filter(|a| a.info.policy == ActivationPolicy::Regular);
        match (this, now) {
            (None, None) => true,
            (Some(seen), Some(app)) => {
                seen.pid == app.info.pid
                    && seen.bundle_id == app.info.bundle_id
                    && seen.name == app.info.name
                    && seen.managed == tiling.in_scope(world, app.info.pid)
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// In the order of creation, as Hyprland's list is.
    pub windows: Vec<WindowInfo>,
    pub workspaces: Vec<WorkspaceInfo>,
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
    pub groups: Vec<GroupInfo>,
    /// `lockgroups`: every group refuses windows.
    pub global_group_lock: bool,
    /// `binds.ignore_group_lock`.
    pub ignore_group_lock: bool,
}

impl Snapshot {
    pub fn new(world: &World, tiling: &Tiling, history: &History) -> Self {
        let displays = world.displays();
        let laid_out: Vec<&Display> = tiling
            .monitors()
            .filter_map(|m| displays.iter().find(|d| d.monitor == m))
            .collect();
        let unparked: HashMap<WindowId, Rect> = tiling
            .unparked(world)
            .into_iter()
            .map(|t| (t.id, t.frame))
            .collect();
        let targets: HashMap<WindowId, Rect> =
            tiling.targets().iter().map(|t| (t.id, t.frame)).collect();
        // A tile of a tape is where its column shows: out of view, it is parked.
        let frame_of = |id: WindowId| {
            tiling
                .scroll_hints()
                .get(&id)
                .map(|h| h.logical)
                .or_else(|| unparked.get(&id).copied())
                .or_else(|| {
                    targets
                        .get(&id)
                        .filter(|_| !tiling.is_physically_parked(id))
                        .copied()
                })
                .or_else(|| world.window(id).map(|w| w.frame))
        };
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
            let shows = tiling.group_of(w.id).map_or(w.id, Group::current);
            let frame = frame_of(shows).unwrap_or(w.frame);
            let monitor = workspace
                .and_then(|ws| tiling.monitor_of(ws))
                .or_else(|| display_at(displays, frame).map(|d| d.monitor));
            let floating = away.is_none() && !tiling.is_tiled(w.id);
            let layout = (away.is_none() && !floating)
                .then(|| tiling.window_layout_info(w.id, world))
                .flatten()
                .map(|(kind, info)| layout_dto(kind, info));
            windows.push(WindowInfo {
                id: w.id,
                pid: w.pid,
                class: class_of(&app.info).to_owned(),
                title: w.title.clone().unwrap_or_default(),
                frame,
                workspace,
                monitor,
                floating,
                pinned: tiling.is_pinned(w.id),
                mapped: away.is_none(),
                offscreen: tiling.is_viewport_offscreen(w.id),
                fullscreen: w.fullscreen(),
                layout,
                group: tiling.group_of(w.id).map(Group::id),
                group_denied: tiling.is_denied_from_group(w.id),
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
                tiled_layout: tiling.workspace_layout_kind(workspace),
                scrolling_offset: scrolling_offset(tiling, workspace),
                group_count: tiling.workspace_groups(workspace).len() as u32,
            })
            .collect();
        let groups = tiling
            .groups()
            .groups()
            .map(|g| GroupInfo {
                id: g.id(),
                workspace: tiling.workspace_of(g.current()),
                locked: g.is_locked(),
                denied: g.is_denied(),
                current_index: g.current_index(),
                members: g.members().to_vec(),
            })
            .collect();
        let monitors = laid_out
            .iter()
            .map(|d| MonitorInfo::laid_out((*d).clone(), world, tiling))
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
            groups,
            global_group_lock: tiling.groups().global_lock(),
            ignore_group_lock: tiling.config().group.ignore_group_lock,
        }
    }

    pub fn displays(world: &World) -> Self {
        Self {
            monitors: world
                .displays()
                .iter()
                .map(|d| MonitorInfo::of_display(d.clone()))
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

    pub fn group(&self, id: GroupId) -> Option<&GroupInfo> {
        self.groups.iter().find(|g| g.id == id)
    }

    pub fn monitor(&self, m: Monitor) -> Option<&MonitorInfo> {
        self.monitors.iter().find(|i| i.display.monitor == m)
    }

    /// Hyprland's monitor id.
    pub fn monitor_index(&self, m: Monitor) -> Option<usize> {
        self.monitors.iter().position(|i| i.display.monitor == m)
    }

    pub fn displays_in_order(&self) -> Vec<&Display> {
        self.monitors.iter().map(|m| &m.display).collect()
    }

    pub fn is_shown(&self, ws: Workspace) -> bool {
        self.workspace(ws)
            .and_then(|w| self.monitor(w.monitor))
            .is_some_and(|m| match ws {
                Workspace::Number(n) => m.shown == Some(n),
                Workspace::Special(s) => m.special == Some(s),
            })
    }
}

/// [`WorkspaceInfo::scrolling_offset`], as [`Tiling::get_scrolling_offset`] gives it
/// for the tape in front.
fn scrolling_offset(tiling: &Tiling, ws: Workspace) -> Option<f64> {
    if tiling.workspace_layout_kind(ws) != LayoutKind::Scrolling {
        return None;
    }
    match tiling
        .scrolling_cameras()
        .iter()
        .find(|c| c.workspace == ws)
    {
        Some(c) if c.columns > 0 => Some(c.camera_x),
        Some(_) => Some(0.0),
        None => tiling.workspace_layout(ws).is_none().then_some(0.0),
    }
}

fn layout_dto(kind: LayoutKind, info: Option<meguri_core::WindowLayoutInfo>) -> WindowLayoutDto {
    let name = kind.as_str().to_owned();
    match info {
        Some(info) => WindowLayoutDto {
            name,
            column: Some(WindowLayoutColumnDto {
                index: info.column_index,
                width: info.width,
                windows: info.windows.iter().map(|id| id.0).collect(),
            }),
            index_in_column: Some(info.index_in_column),
        },
        None => WindowLayoutDto {
            name,
            column: None,
            index_in_column: None,
        },
    }
}

const HISTORY: usize = 64;

#[derive(Debug, Default)]
pub struct History {
    focus: Vec<WindowId>,
    workspaces: Vec<(Workspace, Monitor)>,
    seen_window: Option<WindowId>,
    seen_workspace: Option<(Workspace, Monitor)>,
}

impl History {
    /// Whether `a` was focused after `b`: one never focused comes last.
    pub fn focused_after(&self, a: WindowId, b: WindowId) -> bool {
        let at = |id| self.focus.iter().position(|&w| w == id);
        match (at(a), at(b)) {
            (Some(a), Some(b)) => a > b,
            (a, b) => a.is_some() && b.is_none(),
        }
    }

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
            fullscreen_space: false,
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
            Settings::default(),
        );
        tiling.configure(meguri_core::TilingConfig {
            gaps: Gaps::even(5.0, 0.0),
            ..meguri_core::TilingConfig::default()
        });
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
