//! Local mirror of MeguriWM's state, kept up to date from protocol v1 events
//! (`docs/design/ipc.md` §6).
//!
//! The derived flags (`WorkspaceDto::shown` / `focused`, `MonitorDto::focused`,
//! `WindowDto::focused`) are recomputed with the same rules the server uses
//! (`meguriwm/src/core/tiler/events/wire.rs`), so the mirror matches what a
//! fresh `query.state` would return after the same batch.

use meguri_ipc::{
    Event, EventBatch, EventItem, MonitorDto, StateDto, WindowDto, WorkspaceKind, is_core_event,
};

/// What one batch did to the mirror.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchOutcome {
    /// Names of the applied events, in batch order, without the control
    /// events reported by the flags below (`state.reset`, `ipc.resync`,
    /// `config.reloaded`, `wm.shutdown`). Unknown event names are included.
    pub event_names: Vec<String>,
    /// The mirrored state changed.
    pub changed: bool,
    /// A `state.reset` replaced the whole state.
    pub state_reset: bool,
    /// The server dropped events (`ipc.resync`), or an event failed to decode:
    /// the mirror can no longer be trusted until a `query.state`.
    pub needs_resync: bool,
    /// `config.reloaded` as `(ok, errors)`; the last one wins.
    pub config_reloaded: Option<(bool, Vec<String>)>,
    /// `wm.shutdown` arrived.
    pub shutdown: bool,
    /// Highest `seq` among the core events applied.
    pub max_core_seq: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WmState {
    state: StateDto,
}

impl Default for WmState {
    fn default() -> Self {
        Self {
            state: empty_state(),
        }
    }
}

/// A state with nothing in it and `ready: false`.
pub fn empty_state() -> StateDto {
    StateDto {
        ready: false,
        seq: 0,
        monitors: Vec::new(),
        workspaces: Vec::new(),
        windows: Vec::new(),
        focused_window: None,
        focused_monitor: None,
        frontmost_app: None,
        submap: String::new(),
    }
}

fn set<T: PartialEq>(slot: &mut T, value: T) -> bool {
    if *slot == value {
        false
    } else {
        *slot = value;
        true
    }
}

impl WmState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self, state: StateDto) {
        self.state = state;
    }

    pub fn snapshot(&self) -> StateDto {
        self.state.clone()
    }

    pub fn state(&self) -> &StateDto {
        &self.state
    }

    /// Applies one event; `true` when the state changed.
    pub fn apply_event(&mut self, event: &Event) -> bool {
        let s = &mut self.state;
        match event {
            Event::MonitorAdded(e) | Event::MonitorChanged(e) => {
                let changed = upsert_monitor(&mut s.monitors, &e.monitor);
                self.recompute_workspace_flags() | changed
            }
            Event::MonitorRemoved(e) => {
                let before = s.monitors.len();
                s.monitors.retain(|m| m.uuid != e.monitor.uuid);
                let mut changed = s.monitors.len() != before;
                if s.focused_monitor.as_deref() == Some(e.monitor.uuid.as_str()) {
                    s.focused_monitor = None;
                    changed = true;
                }
                self.recompute_workspace_flags() | changed
            }
            Event::MonitorFocused(e) => {
                let mut changed = set(&mut s.focused_monitor, Some(e.monitor.clone()));
                for m in &mut s.monitors {
                    changed |= set(&mut m.focused, m.uuid == e.monitor);
                }
                self.recompute_workspace_flags() | changed
            }
            Event::WorkspaceActive(e) => {
                let Some(m) = s.monitors.iter_mut().find(|m| m.uuid == e.monitor) else {
                    return false;
                };
                let changed = if e.workspace.starts_with("special:") {
                    set(&mut m.special, Some(e.workspace.clone()))
                } else {
                    set(&mut m.shown, e.workspace.clone())
                };
                self.recompute_workspace_flags() | changed
            }
            Event::WorkspaceSpecialActive(e) => {
                let Some(m) = s.monitors.iter_mut().find(|m| m.uuid == e.monitor) else {
                    return false;
                };
                let changed = set(&mut m.special, e.workspace.clone());
                self.recompute_workspace_flags() | changed
            }
            Event::WorkspaceChanged(e) => set(&mut s.workspaces, e.workspaces.clone()),
            Event::WindowOpen(e) => upsert_window(&mut s.windows, &e.window),
            Event::WindowClose(e) => {
                let before = s.windows.len();
                s.windows.retain(|w| w.id != e.window.id);
                let mut changed = s.windows.len() != before;
                if s.focused_window == Some(e.window.id) {
                    s.focused_window = None;
                    changed = true;
                }
                changed
            }
            Event::WindowActive(e) => {
                let mut changed = false;
                let focused = e.window.as_ref().map(|w| w.id);
                if let Some(w) = &e.window {
                    let mut w = w.clone();
                    w.focused = true;
                    changed |= upsert_window(&mut s.windows, &w);
                }
                changed |= set(&mut s.focused_window, focused);
                for w in &mut s.windows {
                    changed |= set(&mut w.focused, Some(w.id) == focused);
                }
                changed
            }
            Event::WindowTitle(e) => {
                with_window(&mut s.windows, e.id, |w| set(&mut w.title, e.title.clone()))
            }
            Event::WindowMoveToWorkspace(e) => with_window(&mut s.windows, e.id, |w| {
                set(&mut w.workspace, e.workspace.clone()) | set(&mut w.monitor, e.monitor.clone())
            }),
            Event::WindowMinimize(e) => {
                with_window(&mut s.windows, e.id, |w| set(&mut w.mapped, !e.minimized))
            }
            Event::WindowFloat(e) => {
                with_window(&mut s.windows, e.id, |w| set(&mut w.floating, e.floating))
            }
            Event::WindowPin(e) => {
                with_window(&mut s.windows, e.id, |w| set(&mut w.pinned, e.pinned))
            }
            Event::WindowFullscreen(e) => with_window(&mut s.windows, e.id, |w| {
                set(&mut w.fullscreen, e.fullscreen) | set(&mut w.monitor, e.monitor.clone())
            }),
            Event::AppActive(e) => set(&mut s.frontmost_app, e.app.clone()),
            Event::KeybindsSubmap(e) => set(&mut s.submap, e.name.clone()),
            Event::StateReset(state) => set(&mut self.state, state.clone()),
            Event::ConfigReloaded(_) | Event::IpcResync(_) | Event::WmShutdown(_) => false,
        }
    }

    /// Applies a whole batch.
    pub fn apply_batch(&mut self, batch: &EventBatch) -> BatchOutcome {
        self.apply_items(&batch.events)
    }

    /// Applies events in order. The worker passes a batch already stripped of
    /// core events the current state already contains.
    pub fn apply_items<'a>(
        &mut self,
        items: impl IntoIterator<Item = &'a EventItem>,
    ) -> BatchOutcome {
        let mut out = BatchOutcome::default();
        for item in items {
            let event = match item.decode() {
                Ok(event) => event,
                Err(err) => {
                    eprintln!("meguribar: ipc: cannot decode {} event: {err}", item.event);
                    out.needs_resync = true;
                    continue;
                }
            };
            let core = is_core_event(&item.event);
            match &event {
                Some(Event::StateReset(_)) => out.state_reset = true,
                Some(Event::IpcResync(_)) => out.needs_resync = true,
                Some(Event::ConfigReloaded(e)) => {
                    out.config_reloaded = Some((e.ok, e.errors.clone()));
                }
                Some(Event::WmShutdown(_)) => out.shutdown = true,
                _ => out.event_names.push(item.event.clone()),
            }
            if let Some(event) = &event {
                out.changed |= self.apply_event(event);
            }
            if core {
                if !matches!(event, Some(Event::StateReset(_))) && item.seq > self.state.seq {
                    self.state.seq = item.seq;
                }
                out.max_core_seq = Some(out.max_core_seq.map_or(item.seq, |s| s.max(item.seq)));
            }
        }
        out
    }

    /// `shown` / `focused` of every workspace from its monitor, as the server
    /// derives them.
    fn recompute_workspace_flags(&mut self) -> bool {
        let s = &mut self.state;
        let mut changed = false;
        for ws in &mut s.workspaces {
            let Some(mon) = ws
                .monitor
                .as_deref()
                .and_then(|uuid| s.monitors.iter().find(|m| m.uuid == uuid))
            else {
                continue;
            };
            let shown = match ws.kind {
                WorkspaceKind::Number => mon.shown == ws.id,
                WorkspaceKind::Special => mon.special.as_deref() == Some(ws.id.as_str()),
            };
            let covered = ws.kind == WorkspaceKind::Number && mon.special.is_some();
            let focused =
                shown && !covered && s.focused_monitor.as_deref() == Some(mon.uuid.as_str());
            changed |= set(&mut ws.shown, shown);
            changed |= set(&mut ws.focused, focused);
        }
        changed
    }
}

fn upsert_monitor(monitors: &mut Vec<MonitorDto>, monitor: &MonitorDto) -> bool {
    if let Some(slot) = monitors.iter_mut().find(|m| m.uuid == monitor.uuid) {
        return set(slot, monitor.clone());
    }
    let at = monitors.partition_point(|m| m.index <= monitor.index);
    monitors.insert(at, monitor.clone());
    true
}

/// New windows go in id order, as `query.state` lists them.
fn upsert_window(windows: &mut Vec<WindowDto>, window: &WindowDto) -> bool {
    if let Some(slot) = windows.iter_mut().find(|w| w.id == window.id) {
        return set(slot, window.clone());
    }
    let at = windows.partition_point(|w| w.id < window.id);
    windows.insert(at, window.clone());
    true
}

fn with_window(windows: &mut [WindowDto], id: u32, f: impl FnOnce(&mut WindowDto) -> bool) -> bool {
    windows.iter_mut().find(|w| w.id == id).is_some_and(f)
}
