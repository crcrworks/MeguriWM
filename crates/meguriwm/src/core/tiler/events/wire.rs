//! What the observer saw, as the IPC server tells it (`meguri_ipc`'s DTOs): built on
//! the core thread from the observer's own state, so that a state and the events
//! before it agree.

use super::{CoreEvent, Observer, WorkspaceSeen};
use crate::query::{FrontmostAppInfo, MonitorInfo, WindowInfo};
use meguri_core::{Insets, Monitor, Rect, Tiling, Workspace, World};
use meguri_ipc::{
    AppActiveEvent, Event, FrontmostAppDto, GroupDto, InsetsDto, MonitorDto, MonitorEvent,
    MonitorFocusedEvent, RectDto, SpecialActiveEvent, StateDto, WindowActiveEvent, WindowDto,
    WindowEvent, WindowFloatEvent, WindowFullscreenEvent, WindowMinimizeEvent, WindowMoveEvent,
    WindowPinEvent, WindowTitleEvent, WorkspaceActiveEvent, WorkspaceDto, WorkspaceKind,
    WorkspacesChangedEvent,
};

fn rect(r: Rect) -> RectDto {
    RectDto {
        x: r.origin.x,
        y: r.origin.y,
        w: r.size.width,
        h: r.size.height,
    }
}

fn insets(i: Insets) -> InsetsDto {
    InsetsDto {
        top: i.top,
        right: i.right,
        bottom: i.bottom,
        left: i.left,
    }
}

/// `"1"`..`"10"`, or `"special:<name>"`.
fn workspace_id(ws: Workspace) -> String {
    ws.to_string()
}

fn app_dto(app: &FrontmostAppInfo) -> FrontmostAppDto {
    FrontmostAppDto {
        pid: app.pid.0,
        bundle_id: app.bundle_id.clone(),
        name: app.name.clone(),
        managed: app.managed,
    }
}

impl Observer {
    /// The UUID of `monitor`, from the monitors laid out when it is one of them (no
    /// lock taken).
    fn uuid(&self, monitor: Monitor) -> String {
        match self.monitors.iter().find(|i| i.display.monitor == monitor) {
            Some(info) => info.uuid.to_string(),
            None => monitor.uuid().to_string(),
        }
    }

    fn uuid_or_empty(&self, monitor: Option<Monitor>) -> String {
        monitor.map(|m| self.uuid(m)).unwrap_or_default()
    }

    fn window_dto(&self, info: &WindowInfo) -> WindowDto {
        WindowDto {
            id: info.id.0,
            pid: info.pid.0,
            class: info.class.clone(),
            title: info.title.clone(),
            frame: rect(info.frame),
            workspace: info.workspace.map(workspace_id).unwrap_or_default(),
            monitor: self.uuid_or_empty(info.monitor),
            floating: info.floating,
            pinned: info.pinned,
            mapped: info.mapped,
            offscreen: info.offscreen,
            fullscreen: info.fullscreen,
            focused: self.focused == Some(info.id),
            layout: info.layout.clone(),
            group: info
                .group
                .and_then(|gid| self.groups.group(gid))
                .map(|g| GroupDto {
                    id: g.id().0,
                    locked: self.groups.is_locked(g.id(), false),
                    denied: self.groups.is_denied(info.id),
                    current: g.current().0,
                    members: g.members().iter().map(|w| w.0).collect(),
                }),
        }
    }

    /// `numbers`: the workspaces it has, as the tiling has them now (the last ones
    /// for a monitor removed).
    fn monitor_dto(&self, info: &MonitorInfo, numbers: &[u8]) -> MonitorDto {
        let d = &info.display;
        let index = self
            .monitors
            .iter()
            .position(|i| i.display.monitor == d.monitor)
            .unwrap_or(self.monitors.len());
        MonitorDto {
            uuid: info.uuid.to_string(),
            display_id: d.id.0,
            index: u32::try_from(index).unwrap_or(u32::MAX),
            name: d.name.clone(),
            primary: d.bounds.origin.x == 0.0 && d.bounds.origin.y == 0.0,
            bounds: rect(d.bounds),
            visible: rect(d.visible),
            effective_visible: rect(info.effective_visible),
            os_reserved: insets(info.os_reserved),
            ipc_reserved: insets(info.ipc_reserved),
            clamped: info.clamped,
            scale: d.scale,
            current_space: d.current_space.map_or(0, |s| s.0),
            fullscreen_space: d.fullscreen_space,
            focused: self.monitor == Some(d.monitor),
            shown: info.shown.map(|n| n.to_string()).unwrap_or_default(),
            special: info.special.map(|s| workspace_id(Workspace::special(s))),
            numbers: numbers.iter().map(u8::to_string).collect(),
        }
    }

    /// A monitor laid out, with the workspaces the tiling gives it now.
    fn laid_out_dto(&self, info: &MonitorInfo, world: &World, tiling: &Tiling) -> MonitorDto {
        self.monitor_dto(info, &tiling.numbers_for(world, info.display.monitor))
    }

    fn workspace_dto(&self, seen: &WorkspaceSeen) -> WorkspaceDto {
        let (kind, number, name) = match seen.workspace {
            Workspace::Number(n) => (WorkspaceKind::Number, Some(u32::from(n)), n.to_string()),
            Workspace::Special(s) => (WorkspaceKind::Special, None, s.name().to_string()),
        };
        let on = self.shown.iter().find(|s| s.monitor == seen.monitor);
        let shown = on.is_some_and(|s| match seen.workspace {
            Workspace::Number(n) => s.number == Some(n),
            Workspace::Special(sp) => s.special == Some(sp),
        });
        // A special workspace open over a numbered one has the focus there.
        let covered = seen.workspace.number().is_some() && on.is_some_and(|s| s.special.is_some());
        WorkspaceDto {
            id: workspace_id(seen.workspace),
            kind,
            number,
            name,
            monitor: Some(self.uuid(seen.monitor)),
            shown,
            focused: shown && !covered && self.monitor == Some(seen.monitor),
            window_count: seen.windows,
            last_window: seen.last_window.map(|id| id.0),
            tiled_layout: seen.tiled_layout.as_str().to_owned(),
            group_count: seen.groups,
        }
    }

    fn workspace_dtos(&self) -> Vec<WorkspaceDto> {
        self.workspaces
            .iter()
            .map(|w| self.workspace_dto(w))
            .collect()
    }

    /// Everything seen, as `query.state` gives it. `ready` and `seq` are the
    /// tiler's to fill in, and `submap` is the IPC server's (it keeps the config's).
    pub(in crate::core) fn ipc_state(
        &self,
        world: &World,
        tiling: &Tiling,
        submap: &str,
    ) -> StateDto {
        let mut windows: Vec<&WindowInfo> = self.windows.values().map(|s| &s.info).collect();
        windows.sort_unstable_by_key(|w| w.id);
        StateDto {
            ready: false,
            seq: 0,
            monitors: self
                .monitors
                .iter()
                .map(|i| self.laid_out_dto(i, world, tiling))
                .collect(),
            workspaces: self.workspace_dtos(),
            windows: windows.into_iter().map(|w| self.window_dto(w)).collect(),
            focused_window: self.focused.map(|id| id.0),
            focused_monitor: self.monitor.map(|m| self.uuid(m)),
            frontmost_app: self.frontmost_app.as_ref().map(app_dto),
            submap: submap.to_owned(),
        }
    }

    /// `event` as the IPC server tells it, numbered `seq`. Read after the batch, so
    /// that what an event refers to (a monitor added, the workspaces) is as the batch
    /// left it.
    pub(in crate::core) fn wire_event(
        &self,
        event: &CoreEvent,
        world: &World,
        tiling: &Tiling,
    ) -> Option<Event> {
        let event = match event {
            CoreEvent::MonitorFocused(m) => Event::MonitorFocused(MonitorFocusedEvent {
                monitor: self.uuid(*m),
            }),
            CoreEvent::MonitorAdded(m) => {
                let info = self.monitors.iter().find(|i| i.display.monitor == *m)?;
                Event::MonitorAdded(MonitorEvent {
                    monitor: self.laid_out_dto(info, world, tiling),
                })
            }
            CoreEvent::MonitorRemoved(info) => Event::MonitorRemoved(MonitorEvent {
                monitor: self.monitor_dto(info, &info.numbers),
            }),
            CoreEvent::MonitorChanged(info) => Event::MonitorChanged(MonitorEvent {
                monitor: self.laid_out_dto(info, world, tiling),
            }),
            CoreEvent::WindowOpen(info) => Event::WindowOpen(WindowEvent {
                window: self.window_dto(info),
            }),
            CoreEvent::WindowClose(info) => Event::WindowClose(WindowEvent {
                window: self.window_dto(info),
            }),
            CoreEvent::WindowMinimize(id, minimized) => {
                Event::WindowMinimize(WindowMinimizeEvent {
                    id: id.0,
                    minimized: *minimized,
                })
            }
            CoreEvent::WindowMoveToWorkspace(id, ws, m) => {
                Event::WindowMoveToWorkspace(WindowMoveEvent {
                    id: id.0,
                    workspace: workspace_id(*ws),
                    monitor: self.uuid_or_empty(*m),
                })
            }
            CoreEvent::WindowPin(id, pinned) => Event::WindowPin(WindowPinEvent {
                id: id.0,
                pinned: *pinned,
            }),
            CoreEvent::WindowFloat(id, floating) => Event::WindowFloat(WindowFloatEvent {
                id: id.0,
                floating: *floating,
            }),
            CoreEvent::WindowFullscreen(id, fullscreen, m) => {
                Event::WindowFullscreen(WindowFullscreenEvent {
                    id: id.0,
                    fullscreen: *fullscreen,
                    monitor: self.uuid_or_empty(*m),
                })
            }
            CoreEvent::WindowTitle(id, title) => Event::WindowTitle(WindowTitleEvent {
                id: id.0,
                title: title.clone(),
            }),
            CoreEvent::WindowActive(info, reason) => Event::WindowActive(WindowActiveEvent {
                window: info.as_ref().map(|i| self.window_dto(i)),
                reason: *reason,
            }),
            CoreEvent::WorkspaceActive(ws, m) => Event::WorkspaceActive(WorkspaceActiveEvent {
                workspace: workspace_id(*ws),
                monitor: self.uuid(*m),
            }),
            CoreEvent::WorkspaceSpecialActive(ws, m) => {
                Event::WorkspaceSpecialActive(SpecialActiveEvent {
                    workspace: ws.map(workspace_id),
                    monitor: self.uuid(*m),
                })
            }
            CoreEvent::WorkspaceChanged => Event::WorkspaceChanged(WorkspacesChangedEvent {
                workspaces: self.workspace_dtos(),
            }),
            CoreEvent::AppActive(app) => Event::AppActive(AppActiveEvent {
                app: app.as_ref().map(app_dto),
            }),
        };
        Some(event)
    }
}
