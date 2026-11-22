//! What changed since the last batch, told as Hyprland's events are (the config's
//! `hl.on`). Each batch compares what it left with what the one before left.

use crate::query::{MonitorInfo, WindowInfo};
use meguri_core::{
    Monitor, Rect, Special, Target, Tiling, WindowId, Workspace, World, class_of,
    workspace::display_at,
};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub enum CoreEvent {
    MonitorFocused(Monitor),
    MonitorAdded(Monitor),
    /// What the display was when last laid out: the core no longer has it, and the
    /// config's `monitor.removed` still reads its fields.
    MonitorRemoved(MonitorInfo),
    WindowOpen(WindowId),
    /// What the window was when last seen: the config's `window.close` still reads
    /// its `class` and `title`.
    WindowClose(WindowInfo),
    /// Minimized, its app hidden or gone to another Space (`true`), or back (`false`).
    WindowMinimize(WindowId, bool),
    WindowMoveToWorkspace(WindowId, Workspace),
    WindowPin(WindowId),
    /// The focused window, with Hyprland's reason bits (0, or [`FOLLOWED_MOUSE`]).
    WindowActive(Option<WindowId>, u32),
    WorkspaceActive(Workspace),
    WorkspaceSpecialActive(Option<Workspace>, Monitor),
}

/// Hyprland's reason bit for a focus the pointer gave.
pub(super) const FOLLOWED_MOUSE: u32 = 1;

struct Seen {
    info: WindowInfo,
    parked: bool,
    mark: bool,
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
        self.focus(world, tiling, followed_mouse, report);
    }

    /// After a batch of pointer moves alone, which change no window nor workspace:
    /// only the focus is compared, and what was seen is kept.
    pub(super) fn observe_pointer(&mut self, world: &World, tiling: &Tiling, followed_mouse: bool) {
        self.monitor_focus(tiling);
        if self.baseline {
            self.focus(world, tiling, followed_mouse, true);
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
            self.events.push(CoreEvent::WindowActive(focused, reason));
        }
    }

    fn forget(&mut self) {
        if self.baseline {
            self.baseline = false;
            self.windows.clear();
            self.focused = None;
            self.shown.clear();
        }
    }

    /// The removed monitors, then the added ones, then the monitor's focus, then
    /// the workspaces shown: a focus never goes to a monitor not yet added.
    fn workspaces(&mut self, world: &World, tiling: &Tiling, report: bool) {
        self.refresh_displays(world);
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
                self.events
                    .push(CoreEvent::WorkspaceActive(Workspace::numbered(n)));
            }
            if before.and_then(|b| b.special) != now.special {
                self.events.push(CoreEvent::WorkspaceSpecialActive(
                    now.special.map(Workspace::special),
                    now.monitor,
                ));
            }
        }
    }

    /// A display resized, moved or renamed: compared only, unless it changed.
    fn refresh_displays(&mut self, world: &World) {
        let displays = world.displays();
        for info in &mut self.monitors {
            if let Some(d) = displays.iter().find(|d| d.monitor == info.display.monitor)
                && *d != info.display
            {
                info.display.clone_from(d);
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
                    self.events.push(CoreEvent::MonitorRemoved(info));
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
                self.monitors.push(MonitorInfo {
                    display: d.clone(),
                    shown: now.number,
                    special: now.special,
                    numbers: tiling.numbers_for(world, now.monitor),
                });
            }
        }
    }

    /// The windows of [`crate::query::Snapshot`]. A parked window has the frame it
    /// would show (its tile in the hidden workspace), as the snapshot gives it: laid
    /// out once as it is first seen parked, then kept while it stays parked.
    fn windows(&mut self, world: &World, tiling: &Tiling, report: bool) {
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
            let parked = tiling.is_parked(w.id);
            let floating = away.is_none() && !tiling.is_tiled(w.id);
            let pinned = tiling.is_pinned(w.id);
            let mapped = away.is_none();
            let title = w.title.as_deref().unwrap_or_default();
            let monitor_at = |frame: Rect| {
                tiling
                    .monitor_of(workspace)
                    .or_else(|| display_at(displays, frame).map(|d| d.monitor))
            };
            let Some(seen) = self.windows.get_mut(&w.id) else {
                let frame = if parked {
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
            let info = &mut seen.info;
            if report {
                if info.mapped != mapped {
                    self.events.push(CoreEvent::WindowMinimize(w.id, !mapped));
                }
                if info.workspace != Some(workspace) {
                    self.events
                        .push(CoreEvent::WindowMoveToWorkspace(w.id, workspace));
                }
                if info.pinned != pinned {
                    self.events.push(CoreEvent::WindowPin(w.id));
                }
            }
            if info.title != title {
                title.clone_into(&mut info.title);
            }
            if !parked {
                info.frame = w.frame;
            } else if !seen.parked {
                info.frame = unparked_frame(w.id, w.frame);
            }
            seen.parked = parked;
            info.workspace = Some(workspace);
            info.monitor = monitor_at(info.frame);
            info.floating = floating;
            info.pinned = pinned;
            info.mapped = mapped;
            info.fullscreen = w.fullscreen();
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
        self.events
            .extend(self.opened.drain(..).map(CoreEvent::WindowOpen));
    }
}
