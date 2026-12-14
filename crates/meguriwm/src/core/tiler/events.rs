//! What changed since the last batch, told as Hyprland's events are (the config's
//! `hl.on`) and as the IPC server's are. Each batch compares what it left with what
//! the one before left.

mod wire;

use crate::query::{FrontmostAppInfo, MonitorInfo, WindowInfo};
use meguri_core::{
    Group, Groups, LayoutKind, Monitor, Rect, Special, Target, Tiling, WindowId, Workspace, World,
    class_of, workspace::display_at,
};
use meguri_ipc::protocol::{WindowLayoutColumnDto, WindowLayoutDto};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub enum CoreEvent {
    MonitorFocused(Monitor),
    MonitorAdded(Monitor),
    /// What the display was when last laid out: the core no longer has it, and the
    /// config's `monitor.removed` still reads its fields.
    MonitorRemoved(Box<MonitorInfo>),
    /// A monitor laid out whose bounds, visible frame, work area, scale or Space
    /// (or whether that is a fullscreen one) changed.
    MonitorChanged(Box<MonitorInfo>),
    WindowOpen(WindowInfo),
    /// What the window was when last seen: the config's `window.close` still reads
    /// its `class` and `title`.
    WindowClose(WindowInfo),
    /// Minimized, its app hidden or gone to another Space (`true`), or back (`false`).
    WindowMinimize(WindowId, bool),
    /// With the monitor of the workspace it went to.
    WindowMoveToWorkspace(WindowId, Workspace, Option<Monitor>),
    /// Pinned (`true`) or not.
    WindowPin(WindowId, bool),
    /// Floating (`true`) or tiled. Not told while the window is away.
    WindowFloat(WindowId, bool),
    /// Native fullscreen (`true`) or not, with its monitor.
    WindowFullscreen(WindowId, bool, Option<Monitor>),
    WindowTitle(WindowId, String),
    /// The focused window, with Hyprland's reason bits (0, or [`FOLLOWED_MOUSE`]).
    WindowActive(Option<WindowInfo>, u32),
    /// The numbered workspace shown on a monitor.
    WorkspaceActive(Workspace, Monitor),
    WorkspaceSpecialActive(Option<Workspace>, Monitor),
    /// The workspaces, their monitors or how many windows each has changed: what
    /// they are now is the observer's.
    WorkspaceChanged,
    /// The regular app in front, managed or not.
    AppActive(Option<FrontmostAppInfo>),
}

impl CoreEvent {
    /// Whether the IPC server needs it also with nobody subscribed: it follows
    /// the displays to resolve monitor selectors and reservations.
    pub fn tracked_by_ipc(&self) -> bool {
        matches!(
            self,
            Self::MonitorAdded(_) | Self::MonitorRemoved(_) | Self::MonitorChanged(_)
        )
    }

    /// Whether the config's `hl.on` is told of it: the others are the IPC server's
    /// only, and need not wake the config thread.
    pub fn reaches_config(&self) -> bool {
        !matches!(
            self,
            Self::MonitorChanged(_)
                | Self::WindowFloat(..)
                | Self::WindowFullscreen(..)
                | Self::WindowTitle(..)
                | Self::WorkspaceChanged
                | Self::AppActive(_)
        )
    }
}

/// Hyprland's reason bit for a focus the pointer gave.
pub(super) const FOLLOWED_MOUSE: u32 = 1;

struct Seen {
    info: WindowInfo,
    parked: bool,
    mark: bool,
}

/// A workspace as last seen, and how many windows and groups it has.
#[derive(Clone, Copy, Debug, PartialEq)]
struct WorkspaceSeen {
    workspace: Workspace,
    monitor: Monitor,
    windows: u32,
    groups: u32,
    last_window: Option<WindowId>,
    tiled_layout: LayoutKind,
}

impl WorkspaceSeen {
    /// What [`CoreEvent::WorkspaceChanged`] is told for: not the window focused last.
    fn same(&self, other: &Self) -> bool {
        self.workspace == other.workspace
            && self.monitor == other.monitor
            && self.windows == other.windows
            && self.groups == other.groups
            && self.tiled_layout == other.tiled_layout
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Shown {
    monitor: Monitor,
    number: Option<u8>,
    special: Option<Special>,
}

/// Kept from batch to batch, so that a batch where nothing changed allocates
/// nothing.
#[derive(Default)]
pub(super) struct Observer {
    monitor: Option<Monitor>,
    /// The windows and workspaces are compared from the first batch the world is
    /// synced on: those already there then open no window.
    baseline: bool,
    windows: HashMap<WindowId, Seen>,
    mark: bool,
    focused: Option<WindowId>,
    shown: Vec<Shown>,
    shown_before: Vec<Shown>,
    /// The monitors laid out, with their displays as last seen: a removed one is
    /// told of with what it was.
    monitors: Vec<MonitorInfo>,
    opened: Vec<WindowId>,
    /// The workspaces as the tiling has them, in its order.
    workspaces: Vec<WorkspaceSeen>,
    workspaces_before: Vec<WorkspaceSeen>,
    frontmost_app: Option<FrontmostAppInfo>,
    /// The groups as last seen: copied only when they change.
    groups: Groups,
    /// The members of groups not showing, with the member that shows for them.
    hidden_members: Vec<(WindowId, WindowId)>,
    pub(super) events: Vec<CoreEvent>,
}

impl Observer {
    /// Into [`Observer::events`]. Only the monitor's focus without `compare`: the
    /// windows and workspaces are then forgotten, and compared again from the next
    /// batch with them.
    pub(super) fn observe(
        &mut self,
        world: &World,
        tiling: &Tiling,
        followed_mouse: bool,
        compare: bool,
    ) {
        if !compare || !world.is_synced() {
            self.monitor_focus(tiling);
            self.forget();
            return;
        }
        let report = std::mem::replace(&mut self.baseline, true);
        self.workspaces(world, tiling, report);
        self.windows(world, tiling, report);
        self.window_counts(tiling, report);
        self.app(world, tiling, report);
        self.focus(world, tiling, followed_mouse, report);
    }

    /// After a batch of pointer moves alone, which change no window nor workspace:
    /// only the focus is compared, and what was seen is kept. The app in front is
    /// too: an app activated changes nothing else.
    pub(super) fn observe_pointer(&mut self, world: &World, tiling: &Tiling, followed_mouse: bool) {
        self.monitor_focus(tiling);
        if self.baseline {
            self.app(world, tiling, true);
            self.focus(world, tiling, followed_mouse, true);
        }
    }

    #[cfg(test)]
    pub(super) fn window(&self, id: WindowId) -> Option<&WindowInfo> {
        self.windows.get(&id).map(|s| &s.info)
    }

    fn app(&mut self, world: &World, tiling: &Tiling, report: bool) {
        if FrontmostAppInfo::is(self.frontmost_app.as_ref(), world, tiling) {
            return;
        }
        self.frontmost_app = FrontmostAppInfo::of(world, tiling);
        if report {
            self.events
                .push(CoreEvent::AppActive(self.frontmost_app.clone()));
        }
    }

    fn monitor_focus(&mut self, tiling: &Tiling) {
        let monitor = tiling
            .focused_monitor()
            .filter(|m| tiling.monitors().any(|laid_out| laid_out == *m));
        let previous = std::mem::replace(&mut self.monitor, monitor);
        if monitor != previous
            && let Some(monitor) = monitor
        {
            self.events.push(CoreEvent::MonitorFocused(monitor));
        }
    }

    /// Not while the app in front may still report the window it had when last in
    /// front ([`World::focus_confirmed`]), as the tiling's focus waits. An app in
    /// front with no tracked window focused gives `None` at once.
    fn focus(&mut self, world: &World, tiling: &Tiling, followed_mouse: bool, report: bool) {
        if world.focused_window().is_some() && !world.focus_confirmed() {
            return;
        }
        let focused = tiling
            .focused_window(world)
            .filter(|id| self.windows.contains_key(id));
        if std::mem::replace(&mut self.focused, focused) != focused && report {
            let reason = if followed_mouse { FOLLOWED_MOUSE } else { 0 };
            let info = focused
                .and_then(|id| self.windows.get(&id))
                .map(|s| s.info.clone());
            self.events.push(CoreEvent::WindowActive(info, reason));
        }
    }

    fn forget(&mut self) {
        if self.baseline {
            self.baseline = false;
            self.windows.clear();
            self.focused = None;
            self.shown.clear();
            self.workspaces.clear();
            self.frontmost_app = None;
            self.groups = Groups::default();
        }
    }

    /// The removed monitors, then the added ones, then the monitor's focus, then
    /// the workspaces shown: a focus never goes to a monitor not yet added.
    fn workspaces(&mut self, world: &World, tiling: &Tiling, report: bool) {
        self.refresh_displays(world, tiling, report);
        std::mem::swap(&mut self.shown, &mut self.shown_before);
        self.shown.clear();
        self.shown.extend(tiling.monitors().map(|monitor| Shown {
            monitor,
            number: tiling.shown(monitor),
            special: tiling.open_special(monitor),
        }));
        let same = self.shown.len() == self.shown_before.len()
            && self
                .shown
                .iter()
                .zip(&self.shown_before)
                .all(|(now, before)| now.monitor == before.monitor);
        if !same {
            self.monitors_changed(world, tiling, report);
        }
        self.monitor_focus(tiling);
        if !report {
            return;
        }
        for now in &self.shown {
            let before = self.shown_before.iter().find(|s| s.monitor == now.monitor);
            if let Some(n) = now.number
                && before.and_then(|b| b.number) != Some(n)
            {
                self.events.push(CoreEvent::WorkspaceActive(
                    Workspace::numbered(n),
                    now.monitor,
                ));
            }
            if before.and_then(|b| b.special) != now.special {
                self.events.push(CoreEvent::WorkspaceSpecialActive(
                    now.special.map(Workspace::special),
                    now.monitor,
                ));
            }
        }
    }

    /// A display resized, moved, renamed, gone to another Space, or given another
    /// work area: compared only, unless it changed. What each shows is kept up to
    /// date too, but is told of by the workspaces' events.
    fn refresh_displays(&mut self, world: &World, tiling: &Tiling, report: bool) {
        let displays = world.displays();
        for info in &mut self.monitors {
            let mut changed = false;
            if let Some(d) = displays.iter().find(|d| d.monitor == info.display.monitor)
                && *d != info.display
            {
                info.display.clone_from(d);
                changed = true;
            }
            changed |= info.set_area(tiling.work_area_of_display(&info.display));
            let monitor = info.display.monitor;
            info.shown = tiling.shown(monitor);
            info.special = tiling.open_special(monitor);
            if changed && report {
                self.events
                    .push(CoreEvent::MonitorChanged(Box::new(info.clone())));
            }
        }
    }

    /// The removed monitors close the special workspace they showed, and go with
    /// what they were; then the added ones come.
    fn monitors_changed(&mut self, world: &World, tiling: &Tiling, report: bool) {
        let has = |shown: &[Shown], m: Monitor| shown.iter().any(|s| s.monitor == m);
        if report {
            for before in &self.shown_before {
                if has(&self.shown, before.monitor) {
                    continue;
                }
                if before.special.is_some() {
                    self.events
                        .push(CoreEvent::WorkspaceSpecialActive(None, before.monitor));
                }
                let info = self
                    .monitors
                    .iter()
                    .position(|i| i.display.monitor == before.monitor)
                    .map(|i| self.monitors.swap_remove(i));
                if let Some(mut info) = info {
                    info.shown = before.number;
                    info.special = before.special;
                    self.events.push(CoreEvent::MonitorRemoved(Box::new(info)));
                }
            }
            for now in &self.shown {
                if !has(&self.shown_before, now.monitor) {
                    self.events.push(CoreEvent::MonitorAdded(now.monitor));
                }
            }
        }
        let displays = world.displays();
        self.monitors.clear();
        for now in &self.shown {
            if let Some(d) = displays.iter().find(|d| d.monitor == now.monitor) {
                self.monitors
                    .push(MonitorInfo::laid_out(d.clone(), world, tiling));
            }
        }
    }

    /// After the windows: the workspaces the tiling has, with how many of them each
    /// has.
    fn window_counts(&mut self, tiling: &Tiling, report: bool) {
        std::mem::swap(&mut self.workspaces, &mut self.workspaces_before);
        self.workspaces.clear();
        self.workspaces
            .extend(tiling.workspaces().map(|(workspace, monitor)| {
                WorkspaceSeen {
                    workspace,
                    monitor,
                    windows: 0,
                    groups: 0,
                    last_window: tiling
                        .recent(workspace)
                        .filter(|id| self.windows.contains_key(id)),
                    tiled_layout: tiling.workspace_layout_kind(workspace),
                }
            }));
        for seen in self.windows.values() {
            if let Some(ws) = seen.info.workspace
                && let Some(entry) = self.workspaces.iter_mut().find(|e| e.workspace == ws)
            {
                entry.windows += 1;
            }
        }
        for g in self.groups.groups() {
            if let Some(ws) = tiling.workspace_of(g.current())
                && let Some(entry) = self.workspaces.iter_mut().find(|e| e.workspace == ws)
            {
                entry.groups += 1;
            }
        }
        let same = self.workspaces.len() == self.workspaces_before.len()
            && self
                .workspaces
                .iter()
                .zip(&self.workspaces_before)
                .all(|(now, before)| now.same(before));
        if !same && report {
            self.events.push(CoreEvent::WorkspaceChanged);
        }
    }

    /// The windows of [`crate::query::Snapshot`]. A parked window has the frame it
    /// would show (its tile in the hidden workspace), as the snapshot gives it: laid
    /// out once as it is first seen parked, then kept while it stays parked. A column
    /// of a tape shown but out of view has where it is on the tape now, which moves
    /// with the camera, so it is never kept. A member of a group not showing has the
    /// frame of the member that shows.
    fn windows(&mut self, world: &World, tiling: &Tiling, report: bool) {
        if self.groups != *tiling.groups() {
            self.groups.clone_from(tiling.groups());
        }
        self.hidden_members.clear();
        self.mark = !self.mark;
        let mark = self.mark;
        let displays = world.displays();
        // Laid out only for a window that becomes parked or is first seen so.
        let mut unparked: Option<Vec<Target>> = None;
        let mut unparked_frame = |id: WindowId, frame: Rect| {
            unparked
                .get_or_insert_with(|| tiling.unparked(world))
                .iter()
                .find(|t| t.id == id)
                .map_or(frame, |t| t.frame)
        };
        for w in world.windows() {
            let away = tiling.away_from(w.id);
            let Some(workspace) = tiling.workspace_of(w.id).or(away) else {
                continue;
            };
            let Some(app) = world.app(w.pid) else {
                continue;
            };
            let parked = tiling.is_workspace_hidden(w.id);
            let offscreen = tiling.is_viewport_offscreen(w.id);
            // Where its tape has it, in view or not: a column the camera is bringing
            // in is not where its frame was.
            let on_tape = (!parked)
                .then(|| {
                    tiling
                        .scroll_hints()
                        .get(&w.id)
                        .filter(|h| h.on_active_tape)
                        .map(|h| h.logical)
                })
                .flatten();
            let floating = away.is_none() && !tiling.is_tiled(w.id);
            let pinned = tiling.is_pinned(w.id);
            let mapped = away.is_none();
            let title = w.title.as_deref().unwrap_or_default();
            let monitor_at = |frame: Rect| {
                tiling
                    .monitor_of(workspace)
                    .or_else(|| display_at(displays, frame).map(|d| d.monitor))
            };
            let group = tiling.group_of(w.id);
            if let Some(g) = group.filter(|g| g.current() != w.id) {
                self.hidden_members.push((w.id, g.current()));
            }
            let group = group.map(Group::id);
            let Some(seen) = self.windows.get_mut(&w.id) else {
                let layout = layout_of(tiling, world, w.id);
                let frame = if let Some(logical) = on_tape {
                    logical
                } else if parked || offscreen {
                    unparked_frame(w.id, w.frame)
                } else {
                    w.frame
                };
                self.windows.insert(
                    w.id,
                    Seen {
                        info: WindowInfo {
                            id: w.id,
                            pid: w.pid,
                            class: class_of(&app.info).to_owned(),
                            title: title.to_owned(),
                            frame,
                            workspace: Some(workspace),
                            monitor: monitor_at(frame),
                            floating,
                            pinned,
                            mapped,
                            fullscreen: w.fullscreen(),
                            offscreen,
                            layout,
                            group,
                        },
                        parked,
                        mark,
                    },
                );
                if report {
                    self.opened.push(w.id);
                }
                continue;
            };
            seen.mark = mark;
            let frame = if let Some(logical) = on_tape {
                logical
            } else if offscreen && !parked {
                unparked_frame(w.id, w.frame)
            } else if !parked {
                w.frame
            } else if !seen.parked {
                unparked_frame(w.id, w.frame)
            } else {
                seen.info.frame
            };
            let monitor = monitor_at(frame);
            let fullscreen = w.fullscreen();
            let info = &mut seen.info;
            if report {
                if info.mapped != mapped {
                    self.events.push(CoreEvent::WindowMinimize(w.id, !mapped));
                }
                if info.workspace != Some(workspace) {
                    self.events
                        .push(CoreEvent::WindowMoveToWorkspace(w.id, workspace, monitor));
                }
                if info.pinned != pinned {
                    self.events.push(CoreEvent::WindowPin(w.id, pinned));
                }
                // Compared with what was last seen, not with before it went
                // away: a state taken while it was away says it was not floating.
                if mapped && info.floating != floating {
                    self.events.push(CoreEvent::WindowFloat(w.id, floating));
                }
                if info.fullscreen != fullscreen {
                    self.events
                        .push(CoreEvent::WindowFullscreen(w.id, fullscreen, monitor));
                }
                if info.title != title {
                    self.events
                        .push(CoreEvent::WindowTitle(w.id, title.to_owned()));
                }
            }
            if info.title != title {
                title.clone_into(&mut info.title);
            }
            info.frame = frame;
            seen.parked = parked;
            info.workspace = Some(workspace);
            info.monitor = monitor;
            info.floating = floating;
            info.pinned = pinned;
            info.mapped = mapped;
            info.fullscreen = fullscreen;
            info.offscreen = offscreen;
            info.group = group;
            refresh_layout(&mut info.layout, tiling, world, w.id);
        }
        for &(id, current) in &self.hidden_members {
            if let Some(frame) = self.windows.get(&current).map(|s| s.info.frame)
                && let Some(seen) = self.windows.get_mut(&id)
            {
                seen.info.frame = frame;
            }
        }
        let first = self.events.len();
        for (_, seen) in self.windows.extract_if(|_, seen| seen.mark != mark) {
            if report {
                self.events.push(CoreEvent::WindowClose(seen.info));
            }
        }
        self.events[first..].sort_by_key(|e| match e {
            CoreEvent::WindowClose(info) => info.id,
            _ => WindowId(0),
        });
        self.opened.sort_unstable();
        let windows = &self.windows;
        self.events.extend(
            self.opened
                .drain(..)
                .filter_map(|id| windows.get(&id))
                .map(|seen| CoreEvent::WindowOpen(seen.info.clone())),
        );
    }
}

/// [`layout_of`] into `slot`, keeping what it holds: no allocation each batch for a
/// window whose place did not change.
fn refresh_layout(
    slot: &mut Option<WindowLayoutDto>,
    tiling: &Tiling,
    world: &World,
    id: WindowId,
) {
    let Some((kind, info)) = tiling.window_layout_info(id, world) else {
        *slot = None;
        return;
    };
    let name = kind.as_str();
    let dto = slot.get_or_insert_with(|| WindowLayoutDto {
        name: name.to_owned(),
        column: None,
        index_in_column: None,
    });
    if dto.name != name {
        name.clone_into(&mut dto.name);
    }
    match info {
        Some(info) => {
            let column = dto.column.get_or_insert_with(|| WindowLayoutColumnDto {
                index: 0,
                width: 0.0,
                windows: Vec::new(),
            });
            column.index = info.column_index;
            column.width = info.width;
            column.windows.clear();
            column.windows.extend(info.windows.iter().map(|w| w.0));
            dto.index_in_column = Some(info.index_in_column);
        }
        None => {
            dto.column = None;
            dto.index_in_column = None;
        }
    }
}

/// Where a tile is in its workspace's layout, as Hyprland's `win.layout` has it:
/// `None` for a window that is not tiled.
pub(super) fn layout_of(tiling: &Tiling, world: &World, id: WindowId) -> Option<WindowLayoutDto> {
    let (kind, info) = tiling.window_layout_info(id, world)?;
    let (column, index_in_column) = match info {
        Some(info) => (
            Some(WindowLayoutColumnDto {
                index: info.column_index,
                width: info.width,
                windows: info.windows.iter().map(|w| w.0).collect(),
            }),
            Some(info.index_in_column),
        ),
        None => (None, None),
    };
    Some(WindowLayoutDto {
        name: kind.as_str().to_owned(),
        column,
        index_in_column,
    })
}
