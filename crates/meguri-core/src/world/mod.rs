//! The observed state of apps, windows and displays, updated only through [`World::apply`].

use crate::event::{
    ActivationPolicy, AppInfo, Display, Event, Pid, ServerNotice, ServerWindow, WindowId,
    WindowTags,
};
use crate::geometry::Rect;
use std::collections::{BTreeMap, BTreeSet};

/// WindowServer reports fractional bounds; ignore changes below this.
const FRAME_EPSILON: f64 = 0.5;
/// `NSModalPanelWindowLevel`. Windows above it are menus, status items and overlays;
/// windows between normal (0) and it float.
const MAX_FLOATING_LEVEL: i32 = 8;
/// How many windows [`World::focused_toplevel`] looks at at most, the key window
/// among them: a popup of a popup is a few. It also ends a cycle that stale parents
/// could make.
const MAX_PARENTS: usize = 8;

/// Windows are tracked from WindowServer whatever this is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Observation {
    Pending,
    Ready,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct App {
    pub info: AppInfo,
    pub observation: Observation,
    pub focused_window: Option<WindowId>,
    /// `focused_window` was read or reported since the app was last activated. On
    /// activation it is the window focused when the app was last in front, which the
    /// activation may be changing (a click on another window of the app).
    pub focus_confirmed: bool,
}

#[derive(Clone, Debug)]
pub struct Window {
    pub id: WindowId,
    pub pid: Pid,
    pub title: Option<String>,
    pub frame: Rect,
    pub level: i32,
    pub alpha: f32,
    pub parent: Option<WindowId>,
    pub tags: WindowTags,
    pub on_screen: bool,
    /// AX destroyed the window's element: it is going away (or ordered out) and
    /// WindowServer has not caught up yet. Cleared when it is shown or focused again.
    pub closing: bool,
    /// The last successful WindowServer read did not return this window. A second
    /// consecutive absence removes it, so one inconsistent reply cannot drop it.
    pub(crate) absent: bool,
}

impl Window {
    pub fn minimized(&self) -> bool {
        self.tags.has(WindowTags::MINIATURIZED)
    }

    /// Whether WindowServer's hit test finds this window at a point at all: one it
    /// has no alpha for is passed over, so a press there belongs to what is behind
    /// it.
    ///
    /// `alpha` is the app's own, as WindowServer reports it
    /// (`SLSWindowIteratorGetAlpha`). It is not the system alpha the Dock bridge
    /// sets to fade a window (`SLSTransactionSetWindowSystemAlpha`; the system
    /// multiplies the two), so a window MeguriWM has faded still reports the app's
    /// value here and still holds a press as far as this says. Nor is it how an app
    /// paints its content: an app that draws transparent pixels still has alpha 1.
    /// Both decisions that must agree on this — the tap's `PlainTargets` and the
    /// core's `press_is_a_tile` — ask this, so a press cannot be taken at one stage
    /// and dropped at the other.
    pub fn takes_a_press(&self) -> bool {
        self.alpha > 0.0
    }

    pub fn fullscreen(&self) -> bool {
        self.tags.has(WindowTags::FULL_SCREEN)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FloatReason {
    /// A floating panel, or a window raised above the normal level.
    Floating,
    /// Not tile-capable: a fixed-size window, a panel or a dialog.
    NotTileCapable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IgnoreReason {
    UnknownApp,
    NonRegularApp,
    NotAWindow,
    Minimized,
    AppHidden,
    NativeFullscreen,
    /// Not shown: ordered out or closed but alive, a background tab, or a sheet once
    /// its opening animation has ended.
    OffScreen,
    Level(i32),
    ChildWindow,
    /// On every Space (Quick Look's preview, a desktop element): not part of a
    /// workspace, so the tiling never moves it.
    OnAllSpaces,
}

/// What it is attached to, for [`World::focused_toplevel`], and where it shows as
/// it was read, for what it covers; its tags for the log.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Child {
    pub pid: Pid,
    pub parent: WindowId,
    pub level: i32,
    pub tags: WindowTags,
    pub frame: Rect,
    pub on_screen: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Manage {
    Tile,
    Float(FloatReason),
    Ignore(IgnoreReason),
}

/// Applying an event that changes nothing produces no changes.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    AppAdded(Pid),
    AppRemoved(Pid),
    AppObservationFailed(Pid),
    AppHiddenChanged(Pid),
    WindowAdded(WindowId),
    /// A window of a known app was read and is not tracked (only `ChildWindow` or
    /// `NotAWindow`). Untracked windows are not read again unless they rejoin a Space.
    WindowSkipped {
        id: WindowId,
        pid: Pid,
        reason: IgnoreReason,
    },
    WindowRemoved {
        id: WindowId,
        pid: Pid,
    },
    WindowFrame(WindowId),
    WindowTitle(WindowId),
    WindowMinimized(WindowId),
    /// The window began closing ([`Window::closing`]). Layout waits for WindowServer.
    WindowClosing(WindowId),
    /// Level, parent, visibility or a tag that classification reads changed.
    WindowState(WindowId),
    Focus(Option<WindowId>),
    /// The frontmost app confirmed its focused window (still the one it had when last
    /// in front, or `None` when none is tracked) ([`World::focus_confirmed`]): focus
    /// did not change, but what waited on the confirmation (closing a special
    /// workspace, or falling back from an unmanaged window) can go on.
    FocusConfirmed(Option<WindowId>),
    Displays,
    ActiveSpace,
    Synced,
}

impl Change {
    pub fn lays_out(&self) -> bool {
        !matches!(
            self,
            Change::WindowTitle(_)
                | Change::WindowClosing(_)
                | Change::AppObservationFailed(_)
                | Change::WindowSkipped { .. }
        )
    }
}

/// Windows the platform layer should read from WindowServer, answering with
/// [`Event::ServerWindows`] / [`Event::ServerWindowsMissing`], or with
/// [`World::retry_reads`] when the read failed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reads {
    pub ids: Vec<WindowId>,
    /// Read titles too: some ids are not tracked yet, or AX reported a title change.
    pub titles: bool,
}

#[derive(Debug, Default)]
pub struct World {
    apps: BTreeMap<Pid, App>,
    windows: BTreeMap<WindowId, Window>,
    /// Child windows of known apps that were read and not tracked. Forgotten when
    /// they leave their Space (1326 comes for a child window closed), are read
    /// again as something else or not found, or their parent or app goes.
    children: BTreeMap<WindowId, Child>,
    frontmost: Option<Pid>,
    /// Incremented on every [`Event::AppActivated`].
    activation: u64,
    /// Focus confirmation arrived while the focused window was still unread; emit
    /// [`Change::FocusConfirmed`] once that read resolves if focus is still unchanged.
    focus_confirm_pending: bool,
    displays: Vec<Display>,
    initial_listed: bool,
    synced: bool,
    dirty: BTreeSet<WindowId>,
    candidates: BTreeSet<WindowId>,
    title_reads: bool,
    listing: bool,
    subscription_changed: bool,
}

impl World {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apps(&self) -> impl Iterator<Item = &App> {
        self.apps.values()
    }

    pub fn app(&self, pid: Pid) -> Option<&App> {
        self.apps.get(&pid)
    }

    pub fn windows(&self) -> impl Iterator<Item = &Window> {
        self.windows.values()
    }

    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.windows.get(&id)
    }

    pub fn displays(&self) -> &[Display] {
        &self.displays
    }

    pub fn frontmost(&self) -> Option<Pid> {
        self.frontmost
    }

    pub fn activation(&self) -> u64 {
        self.activation
    }

    pub fn is_synced(&self) -> bool {
        self.synced
    }

    pub fn focused_window(&self) -> Option<WindowId> {
        let pid = self.frontmost?;
        let id = self.apps.get(&pid)?.focused_window?;
        self.windows.contains_key(&id).then_some(id)
    }

    /// The outermost tracked window among the frontmost app's key window and what it is attached
    /// to: an untracked popup (a Chromium bubble, an `NSPopover`) gives the window it opened
    /// from, since focusing that one would close the popup.
    pub fn focused_toplevel(&self) -> Option<WindowId> {
        let pid = self.frontmost?;
        let mut id = self.apps.get(&pid)?.focused_window?;
        let mut toplevel = None;
        for _ in 0..MAX_PARENTS {
            let parent = match self.windows.get(&id) {
                Some(w) => {
                    toplevel = Some(id);
                    w.parent
                }
                None => self.children.get(&id).map(|c| c.parent),
            };
            match parent {
                Some(p) => id = p,
                None => break,
            }
        }
        toplevel
    }

    pub fn child(&self, id: WindowId) -> Option<&Child> {
        self.children.get(&id)
    }

    pub fn children(&self) -> impl Iterator<Item = &Child> + '_ {
        self.children.values()
    }

    /// Whether the key window of the frontmost app is one not read yet: a window
    /// whose focus came before WindowServer's notice of it, as a popup's does. Until
    /// it is read, what it belongs to ([`World::focused_toplevel`]) is not known.
    pub fn focus_unread(&self) -> bool {
        self.frontmost
            .and_then(|pid| self.apps.get(&pid))
            .and_then(|a| a.focused_window)
            .is_some_and(|id| self.candidates.contains(&id))
    }

    pub fn focus_confirmed(&self) -> bool {
        self.frontmost
            .and_then(|pid| self.apps.get(&pid))
            .is_some_and(|a| a.focus_confirmed)
    }

    pub fn take_reads(&mut self) -> Reads {
        let titles = !self.candidates.is_empty() | std::mem::take(&mut self.title_reads);
        let mut ids: Vec<WindowId> = std::mem::take(&mut self.dirty).into_iter().collect();
        ids.extend(std::mem::take(&mut self.candidates));
        ids.sort_unstable();
        Reads { ids, titles }
    }

    pub fn has_pending_reads(&self) -> bool {
        !self.dirty.is_empty() || !self.candidates.is_empty()
    }

    pub fn wants_listing(&self) -> bool {
        self.listing
    }

    /// Set by the startup marker, by apps launched later (their windows may have joined
    /// a Space before the app was known) and by display or Space changes.
    pub fn take_listing(&mut self) -> bool {
        std::mem::take(&mut self.listing)
    }

    pub fn request_listing(&mut self) {
        self.listing = true;
    }

    pub fn retry_reads(&mut self, reads: Reads) {
        self.title_reads |= reads.titles;
        for id in reads.ids {
            if self.windows.contains_key(&id) {
                self.dirty.insert(id);
            } else {
                self.candidates.insert(id);
            }
        }
    }

    pub fn take_subscription(&mut self) -> Option<Vec<WindowId>> {
        std::mem::take(&mut self.subscription_changed)
            .then(|| self.windows.keys().copied().collect())
    }

    /// Reads every visible window again, to catch a minimize that WindowServer
    /// sends no notice for until its animation ends.
    pub fn refresh_visible(&mut self) {
        self.dirty.extend(
            self.windows
                .values()
                .filter(|w| w.on_screen && !w.minimized())
                .map(|w| w.id),
        );
    }

    pub fn manage(&self, id: WindowId) -> Option<Manage> {
        let w = self.windows.get(&id)?;
        Some(classify(w, self.apps.get(&w.pid)))
    }

    pub fn apply(&mut self, event: Event) -> Vec<Change> {
        let focus_before = self.focused_window();
        let confirmed_before = self.focus_confirmed();
        let mut changes = Vec::new();
        match event {
            Event::AppLaunched { app, .. } => {
                let pid = app.pid;
                if let Some(known) = self.apps.get_mut(&pid) {
                    // A repeated report (the startup listing racing the launch
                    // notification) refreshes the facts but keeps what was observed.
                    let hidden_changed = known.info.hidden != app.hidden;
                    known.info = app;
                    if hidden_changed {
                        changes.push(Change::AppHiddenChanged(pid));
                    }
                } else {
                    self.apps.insert(
                        pid,
                        App {
                            info: app,
                            observation: Observation::Pending,
                            focused_window: None,
                            focus_confirmed: false,
                        },
                    );
                    // Apps running at startup are covered by the listing that the
                    // startup marker requests.
                    self.listing |= self.initial_listed;
                    changes.push(Change::AppAdded(pid));
                }
            }
            Event::AppTerminated(pid) => {
                if self.apps.remove(&pid).is_some() {
                    changes.push(Change::AppRemoved(pid));
                }
                let gone: Vec<_> = self
                    .windows
                    .values()
                    .filter(|w| w.pid == pid)
                    .map(|w| w.id)
                    .collect();
                for id in gone {
                    self.remove_window(id, &mut changes);
                }
                self.children.retain(|_, c| c.pid != pid);
                if self.frontmost == Some(pid) {
                    self.frontmost = None;
                    self.focus_confirm_pending = false;
                }
            }
            Event::AppActivated(pid) => {
                self.frontmost = Some(pid);
                self.activation = self.activation.wrapping_add(1);
                self.focus_confirm_pending = false;
                if let Some(app) = self.apps.get_mut(&pid) {
                    app.focus_confirmed = false;
                }
            }
            Event::AppHidden(pid) | Event::AppShown(pid) => {
                let hidden = matches!(event, Event::AppHidden(_));
                if let Some(app) = self.apps.get_mut(&pid)
                    && app.info.hidden != hidden
                {
                    app.info.hidden = hidden;
                    changes.push(Change::AppHiddenChanged(pid));
                }
            }
            Event::AppObserved { pid, focused } => {
                if let Some(app) = self.apps.get_mut(&pid) {
                    app.observation = Observation::Ready;
                    app.focused_window = focused;
                    app.focus_confirmed = true;
                }
            }
            Event::AppObservationFailed { pid, reason } => {
                if let Some(app) = self.apps.get_mut(&pid) {
                    app.observation = Observation::Failed(reason);
                    changes.push(Change::AppObservationFailed(pid));
                }
            }
            Event::WindowsListed(ids) => {
                for id in ids {
                    if !self.windows.contains_key(&id) {
                        self.candidates.insert(id);
                    }
                }
            }
            // An untracked window gets its title when it is read to be tracked.
            Event::WindowTitleChanged(id) => {
                if self.windows.contains_key(&id) {
                    self.dirty.insert(id);
                    self.title_reads = true;
                }
            }
            Event::WindowElementCreated(id) => {
                if let Some(w) = self.windows.get_mut(&id) {
                    w.closing = false;
                }
            }
            Event::WindowElementDestroyed(id) => {
                if let Some(w) = self.windows.get_mut(&id)
                    && !w.closing
                {
                    w.closing = true;
                    changes.push(Change::WindowClosing(id));
                }
            }
            Event::FocusedWindowChanged { pid, id } => {
                if let Some(w) = id.and_then(|id| self.windows.get_mut(&id)) {
                    w.closing = false;
                }
                if let Some(app) = self.apps.get_mut(&pid) {
                    app.focused_window = id;
                    app.focus_confirmed = true;
                    // A popup's focus comes before WindowServer's notice that it
                    // joined its Space (by some ms in Helium): read it now, so that
                    // what it belongs to is known before the pointer next moves.
                    if let Some(id) = id
                        && !self.windows.contains_key(&id)
                        && !self.children.contains_key(&id)
                    {
                        self.candidates.insert(id);
                    }
                }
            }
            Event::Server { notice, id } => match notice {
                ServerNotice::Destroyed => {
                    self.children.remove(&id);
                    self.remove_window(id, &mut changes);
                }
                ServerNotice::AddedToSpace if !self.windows.contains_key(&id) => {
                    self.candidates.insert(id);
                }
                // A child window closed leaves its Space; shown again, it joins it
                // and is read again (above).
                ServerNotice::RemovedFromSpace if !self.windows.contains_key(&id) => {
                    self.children.remove(&id);
                }
                ServerNotice::AddedToSpace
                | ServerNotice::RemovedFromSpace
                | ServerNotice::Moved
                | ServerNotice::Resized
                | ServerNotice::Reordered
                | ServerNotice::OrderedIn
                | ServerNotice::OrderedOut => {
                    if let Some(w) = self.windows.get_mut(&id) {
                        if notice == ServerNotice::AddedToSpace {
                            w.closing = false;
                        }
                        self.dirty.insert(id);
                    }
                }
            },
            Event::ServerWindows { windows, titles } => {
                for s in windows {
                    self.apply_server(s, titles, &mut changes);
                }
            }
            Event::ServerWindowsMissing(ids) => {
                // Candidates that were not returned are simply not tracked.
                for id in ids {
                    match self.windows.get_mut(&id) {
                        Some(w) if w.absent => self.remove_window(id, &mut changes),
                        Some(w) => {
                            w.absent = true;
                            self.dirty.insert(id);
                        }
                        None => {
                            self.children.remove(&id);
                        }
                    }
                }
            }
            Event::DisplaysChanged(displays) => {
                if self.displays != displays {
                    self.displays = displays;
                    // Before the startup marker no app is known; its listing follows.
                    self.listing |= self.initial_listed;
                    changes.push(Change::Displays);
                }
            }
            Event::ActiveSpaceChanged => changes.push(Change::ActiveSpace),
            Event::InitialAppsListed => {
                self.initial_listed = true;
                self.listing = true;
            }
        }
        let focus_after = self.focused_window();
        let unread = focus_after.is_none() && self.focus_unread();
        let newly_confirmed = !confirmed_before && self.focus_confirmed();
        if focus_after != focus_before {
            self.focus_confirm_pending = false;
            changes.push(Change::Focus(focus_after));
        } else if newly_confirmed || (self.focus_confirm_pending && self.focus_confirmed()) {
            if unread {
                self.focus_confirm_pending = true;
            } else {
                self.focus_confirm_pending = false;
                changes.push(Change::FocusConfirmed(focus_after));
            }
        }
        if !self.synced && self.initial_listed && !self.listing && self.candidates.is_empty() {
            self.synced = true;
            changes.push(Change::Synced);
        }
        changes
    }

    fn trackable(&self, s: &ServerWindow) -> bool {
        self.apps.contains_key(&s.pid)
            && s.parent.is_none()
            && s.tags.has_any(WindowTags::DOCUMENT | WindowTags::FLOATING)
    }

    fn apply_server(&mut self, s: ServerWindow, titles: bool, changes: &mut Vec<Change>) {
        let Some(w) = self.windows.get_mut(&s.id) else {
            if !self.apps.contains_key(&s.pid) {
                return;
            }
            if self.trackable(&s) {
                self.children.remove(&s.id);
                self.windows.insert(
                    s.id,
                    Window {
                        id: s.id,
                        pid: s.pid,
                        title: s.title,
                        frame: s.bounds,
                        level: s.level,
                        alpha: s.alpha,
                        parent: s.parent,
                        tags: s.tags,
                        on_screen: s.on_screen,
                        closing: false,
                        absent: false,
                    },
                );
                self.subscription_changed = true;
                changes.push(Change::WindowAdded(s.id));
            } else {
                // Read again (it joined a Space again), it may be attached elsewhere
                // now, or no longer.
                let reason = match s.parent {
                    Some(parent) => {
                        let child = Child {
                            pid: s.pid,
                            parent,
                            level: s.level,
                            tags: s.tags,
                            frame: s.bounds,
                            on_screen: s.on_screen,
                        };
                        self.children.insert(s.id, child);
                        IgnoreReason::ChildWindow
                    }
                    None => {
                        self.children.remove(&s.id);
                        IgnoreReason::NotAWindow
                    }
                };
                changes.push(Change::WindowSkipped {
                    id: s.id,
                    pid: s.pid,
                    reason,
                });
            }
            return;
        };
        let moved = !w.frame.approx_eq(&s.bounds, FRAME_EPSILON);
        let minimized =
            w.tags.has(WindowTags::MINIATURIZED) != s.tags.has(WindowTags::MINIATURIZED);
        let state_changed = w.level != s.level
            || w.parent != s.parent
            || w.on_screen != s.on_screen
            || (w.tags.0 ^ s.tags.0) & WindowTags::STATE != 0;
        if !w.on_screen && s.on_screen {
            w.closing = false;
        }
        w.frame = s.bounds;
        w.level = s.level;
        w.alpha = s.alpha;
        w.parent = s.parent;
        w.tags = s.tags;
        w.on_screen = s.on_screen;
        w.absent = false;
        let retitled = titles && w.title != s.title;
        if retitled {
            w.title = s.title;
        }
        if moved {
            changes.push(Change::WindowFrame(s.id));
        }
        if minimized {
            changes.push(Change::WindowMinimized(s.id));
        }
        if state_changed {
            changes.push(Change::WindowState(s.id));
        }
        if retitled {
            changes.push(Change::WindowTitle(s.id));
        }
    }

    fn remove_window(&mut self, id: WindowId, changes: &mut Vec<Change>) {
        if let Some(w) = self.windows.remove(&id) {
            self.dirty.remove(&id);
            self.subscription_changed = true;
            self.children.retain(|_, c| c.parent != id);
            if let Some(app) = self.apps.get_mut(&w.pid)
                && app.focused_window == Some(id)
            {
                app.focused_window = None;
            }
            changes.push(Change::WindowRemoved { id, pid: w.pid });
        }
    }
}

pub fn classify(w: &Window, app: Option<&App>) -> Manage {
    let Some(app) = app else {
        return Manage::Ignore(IgnoreReason::UnknownApp);
    };
    if app.info.policy != ActivationPolicy::Regular {
        return Manage::Ignore(IgnoreReason::NonRegularApp);
    }
    if w.minimized() {
        return Manage::Ignore(IgnoreReason::Minimized);
    }
    if app.info.hidden || w.tags.has(WindowTags::HIDDEN) {
        return Manage::Ignore(IgnoreReason::AppHidden);
    }
    if w.fullscreen() {
        return Manage::Ignore(IgnoreReason::NativeFullscreen);
    }
    if w.tags.has(WindowTags::ON_ALL_SPACES) {
        return Manage::Ignore(IgnoreReason::OnAllSpaces);
    }
    if w.parent.is_some() {
        return Manage::Ignore(IgnoreReason::ChildWindow);
    }
    if !w.on_screen {
        return Manage::Ignore(IgnoreReason::OffScreen);
    }
    if !(0..=MAX_FLOATING_LEVEL).contains(&w.level) {
        return Manage::Ignore(IgnoreReason::Level(w.level));
    }
    if w.tags.has(WindowTags::FLOATING) || w.level > 0 {
        return Manage::Float(FloatReason::Floating);
    }
    if !w.tags.has(WindowTags::DOCUMENT) {
        return Manage::Ignore(IgnoreReason::NotAWindow);
    }
    if w.tags.has(WindowTags::TILE_CAPABLE) {
        Manage::Tile
    } else {
        Manage::Float(FloatReason::NotTileCapable)
    }
}

#[cfg(test)]
mod tests;
