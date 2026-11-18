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

/// State of an app's AX observer, which reports focus and title changes. Windows are
/// tracked from WindowServer whatever this is.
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
    /// The last successful WindowServer read did not return this window. A second
    /// consecutive absence removes it, so one inconsistent reply cannot drop it.
    pub(crate) absent: bool,
}

impl Window {
    pub fn minimized(&self) -> bool {
        self.tags.has(WindowTags::MINIATURIZED)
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
    /// Neither a document nor a floating window.
    NotAWindow,
    Minimized,
    AppHidden,
    NativeFullscreen,
    /// Not shown: ordered out or closed but alive, a background tab, or a sheet once
    /// its opening animation has ended.
    OffScreen,
    Level(i32),
    ChildWindow,
}

/// A window not tracked because it has a parent (a popup or a popover, a sheet as
/// it opens): only what it is attached to is kept, for [`World::focused_toplevel`],
/// with its level and tags for the log ([`World::child`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Child {
    pub pid: Pid,
    pub parent: WindowId,
    pub level: i32,
    pub tags: WindowTags,
}

/// How a window should be handled by layouts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Manage {
    Tile,
    Float(FloatReason),
    Ignore(IgnoreReason),
}

/// A semantic change produced by applying an event, for logging and later for the
/// layout engine. Applying an event that changes nothing produces no changes.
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
    /// Level, parent, visibility or a tag that classification reads changed.
    WindowState(WindowId),
    Focus(Option<WindowId>),
    /// The frontmost app confirmed that its focused window is still the one it had
    /// when last in front ([`World::focus_confirmed`]): focus did not change, but
    /// what waited on the confirmation (closing a special workspace) can go on.
    FocusConfirmed(WindowId),
    Displays,
    ActiveSpace,
    /// The apps running at startup are known and their listed windows have been read.
    Synced,
}

impl Change {
    /// Whether the layout is worked out again for this change: all but a title, an
    /// app that could not be observed, and a window skipped, which leave it as it is.
    pub fn lays_out(&self) -> bool {
        !matches!(
            self,
            Change::WindowTitle(_) | Change::AppObservationFailed(_) | Change::WindowSkipped { .. }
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
    displays: Vec<Display>,
    initial_listed: bool,
    synced: bool,
    /// Tracked windows to re-read.
    dirty: BTreeSet<WindowId>,
    /// Untracked windows to read once, to decide whether to track them.
    candidates: BTreeSet<WindowId>,
    /// Some dirty window changed its title; the next read fetches titles.
    title_reads: bool,
    /// The windows on the current Spaces should be listed (see [`World::take_listing`]).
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

    pub fn is_synced(&self) -> bool {
        self.synced
    }

    /// The key window of the frontmost app.
    pub fn focused_window(&self) -> Option<WindowId> {
        let pid = self.frontmost?;
        let id = self.apps.get(&pid)?.focused_window?;
        self.windows.contains_key(&id).then_some(id)
    }

    /// The window the key window of the frontmost app belongs to: the outermost
    /// tracked window among it and the windows it is attached to. A popup that is
    /// not tracked (a Chromium bubble, an `NSPopover`) gives the window it opened
    /// from, where [`World::focused_window`] gives none: as Hyprland has a popup be
    /// part of its toplevel, which keeps the focus while it is open. The pointer
    /// decides from it, since focusing that window would close the popup. A few map
    /// lookups, without asking WindowServer.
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

    /// A child window that was read and is not tracked, as last read.
    pub fn child(&self, id: WindowId) -> Option<&Child> {
        self.children.get(&id)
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

    /// Whether [`World::focused_window`] was read or reported since its app was
    /// activated ([`App::focus_confirmed`]). False with no app in front.
    pub fn focus_confirmed(&self) -> bool {
        self.frontmost
            .and_then(|pid| self.apps.get(&pid))
            .is_some_and(|a| a.focus_confirmed)
    }

    /// Takes the windows to read: tracked ones that changed, and candidates.
    pub fn take_reads(&mut self) -> Reads {
        let titles = !self.candidates.is_empty() | std::mem::take(&mut self.title_reads);
        let mut ids: Vec<WindowId> = std::mem::take(&mut self.dirty).into_iter().collect();
        ids.extend(std::mem::take(&mut self.candidates));
        ids.sort_unstable();
        Reads { ids, titles }
    }

    /// Whether some reads are still owed (for example after a failed query); the
    /// platform layer should retry soon.
    pub fn has_pending_reads(&self) -> bool {
        !self.dirty.is_empty() || !self.candidates.is_empty()
    }

    /// Whether a listing is owed, without taking it (see [`World::take_listing`]).
    pub fn wants_listing(&self) -> bool {
        self.listing
    }

    /// Whether the platform layer should list the windows on the current Spaces of
    /// [`World::displays`] and report them with [`Event::WindowsListed`]. Set by the
    /// startup marker, by apps launched later (their windows may have joined a Space
    /// before the app was known) and by display or Space changes.
    pub fn take_listing(&mut self) -> bool {
        std::mem::take(&mut self.listing)
    }

    /// Asks for the listing again after it failed.
    pub fn request_listing(&mut self) {
        self.listing = true;
    }

    /// Puts back reads that failed or were not returned by an incomplete read:
    /// tracked windows as dirty, the rest as candidates.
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

    /// When the set of tracked windows changed, returns the new set so the platform
    /// layer can re-subscribe to per-window WindowServer notifications.
    pub fn take_subscription(&mut self) -> Option<Vec<WindowId>> {
        std::mem::take(&mut self.subscription_changed)
            .then(|| self.windows.keys().copied().collect())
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
                }
            }
            Event::AppActivated(pid) => {
                self.frontmost = Some(pid);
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
            Event::FocusedWindowChanged { pid, id } => {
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
                    if self.windows.contains_key(&id) {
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
        if focus_after != focus_before {
            changes.push(Change::Focus(focus_after));
        } else if !confirmed_before
            && self.focus_confirmed()
            && let Some(id) = focus_after
        {
            changes.push(Change::FocusConfirmed(id));
        }
        if !self.synced && self.initial_listed && !self.listing && self.candidates.is_empty() {
            self.synced = true;
            changes.push(Change::Synced);
        }
        changes
    }

    /// Top-level document or floating windows of known apps. Child windows, menus and
    /// WindowServer's own windows are never tracked.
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
            // Its child windows went with it.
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

/// Decides whether a window is tiled, floated or left alone, from WindowServer facts.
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
mod tests {
    use super::*;

    const STANDARD: u64 = WindowTags::DOCUMENT | WindowTags::TILE_CAPABLE;

    fn app(pid: i32) -> AppInfo {
        AppInfo {
            pid: Pid(pid),
            bundle_id: Some(format!("test.app{pid}")),
            name: format!("App{pid}"),
            policy: ActivationPolicy::Regular,
            hidden: false,
        }
    }

    fn launch(world: &mut World, pid: i32, initial: bool) {
        world.apply(Event::AppLaunched {
            app: app(pid),
            initial,
        });
    }

    /// A resizable standard window, as WindowServer reports it.
    fn server(id: u32, pid: i32) -> ServerWindow {
        ServerWindow {
            id: WindowId(id),
            pid: Pid(pid),
            bounds: Rect::new(0.0, 30.0, 400.0, 300.0),
            level: 0,
            alpha: 1.0,
            parent: None,
            tags: WindowTags(STANDARD),
            on_screen: true,
            title: Some(format!("w{id}")),
        }
    }

    /// Lists and reads `windows`, as the platform layer does on a listing.
    fn discover(world: &mut World, windows: Vec<ServerWindow>) -> Vec<Change> {
        world.take_listing();
        world.apply(Event::WindowsListed(windows.iter().map(|s| s.id).collect()));
        let reads = world.take_reads();
        assert!(reads.titles);
        world.apply(Event::ServerWindows {
            windows,
            titles: true,
        })
    }

    /// A re-read of tracked windows, without titles.
    fn reread(windows: Vec<ServerWindow>) -> Event {
        Event::ServerWindows {
            windows,
            titles: false,
        }
    }

    fn added(world: &mut World, ids: &[u32]) {
        discover(world, ids.iter().map(|&id| server(id, 1)).collect());
        world.take_reads();
        world.take_subscription();
    }

    #[test]
    fn synced_waits_for_the_listing_and_its_reads_but_not_for_ax() {
        let mut w = World::new();
        launch(&mut w, 1, true);
        assert!(!w.take_listing(), "startup apps wait for the marker");
        assert!(
            w.apply(Event::InitialAppsListed).is_empty(),
            "not listed yet"
        );
        assert!(w.take_listing());
        assert!(
            w.apply(Event::WindowsListed(vec![WindowId(10)])).is_empty(),
            "10 is unread"
        );
        assert_eq!(
            w.take_reads(),
            Reads {
                ids: vec![WindowId(10)],
                titles: true
            }
        );
        let c = w.apply(Event::ServerWindows {
            windows: vec![server(10, 1)],
            titles: true,
        });
        assert_eq!(c, vec![Change::WindowAdded(WindowId(10)), Change::Synced]);
        assert_eq!(w.app(Pid(1)).unwrap().observation, Observation::Pending);
        let c = w.apply(Event::AppObserved {
            pid: Pid(1),
            focused: None,
        });
        assert!(c.is_empty(), "Synced is emitted once");
    }

    #[test]
    fn an_empty_listing_syncs_at_once() {
        let mut w = World::new();
        launch(&mut w, 1, true);
        w.apply(Event::InitialAppsListed);
        assert!(w.take_listing());
        assert_eq!(w.apply(Event::WindowsListed(vec![])), vec![Change::Synced]);
    }

    fn display(space: u64) -> Display {
        Display {
            id: crate::event::DisplayId(1),
            monitor: crate::event::Monitor::named(&format!("{}", 1)),
            name: String::new(),
            bounds: Rect::new(0.0, 0.0, 100.0, 100.0),
            visible: Rect::new(0.0, 0.0, 100.0, 100.0),
            current_space: Some(crate::event::SpaceId(space)),
            scale: 1.0,
        }
    }

    #[test]
    fn displays_before_the_marker_wait_for_its_listing() {
        // Displays arrive before the apps; a listing then would find no known app.
        let mut w = World::new();
        w.apply(Event::DisplaysChanged(vec![display(1)]));
        assert!(!w.wants_listing());
        launch(&mut w, 1, true);
        let c = w.apply(Event::InitialAppsListed);
        assert!(!c.contains(&Change::Synced), "a listing is still owed");
        assert!(w.take_listing());
    }

    #[test]
    fn failed_listings_and_reads_hold_the_sync_until_the_retry() {
        let mut w = World::new();
        launch(&mut w, 1, true);
        w.apply(Event::InitialAppsListed);
        assert!(w.take_listing());
        w.request_listing();
        assert!(w.wants_listing());
        assert!(w.take_listing());
        w.apply(Event::WindowsListed(vec![WindowId(10)]));
        let reads = w.take_reads();
        w.retry_reads(reads);
        assert!(w.has_pending_reads());
        assert!(w.take_reads().titles, "still a candidate");
        let c = w.apply(Event::ServerWindows {
            windows: vec![server(10, 1)],
            titles: true,
        });
        assert!(c.contains(&Change::Synced));
    }

    #[test]
    fn only_top_level_document_or_floating_windows_of_known_apps_are_tracked() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        let child = ServerWindow {
            parent: Some(WindowId(10)),
            ..server(11, 1)
        };
        let plain = ServerWindow {
            tags: WindowTags(0),
            ..server(12, 1)
        };
        let floating = ServerWindow {
            tags: WindowTags(WindowTags::FLOATING),
            level: 3,
            ..server(13, 1)
        };
        let menu_bar = server(14, 0);
        let other_app = server(15, 2);
        let c = discover(
            &mut w,
            vec![server(10, 1), child, plain, floating, menu_bar, other_app],
        );
        assert_eq!(
            c,
            vec![
                Change::WindowAdded(WindowId(10)),
                Change::WindowSkipped {
                    id: WindowId(11),
                    pid: Pid(1),
                    reason: IgnoreReason::ChildWindow
                },
                Change::WindowSkipped {
                    id: WindowId(12),
                    pid: Pid(1),
                    reason: IgnoreReason::NotAWindow
                },
                Change::WindowAdded(WindowId(13)),
            ],
            "windows of unknown owners are dropped silently"
        );
        assert_eq!(
            w.window(WindowId(10)).unwrap().title.as_deref(),
            Some("w10")
        );
        assert_eq!(
            w.take_subscription(),
            Some(vec![WindowId(10), WindowId(13)])
        );
        assert_eq!(w.take_subscription(), None);
    }

    #[test]
    fn later_launches_and_display_changes_request_a_listing() {
        let mut w = World::new();
        w.apply(Event::InitialAppsListed);
        w.take_listing();
        launch(&mut w, 1, false);
        assert!(w.take_listing());
        launch(&mut w, 1, false);
        assert!(!w.take_listing(), "a repeated report");
        w.apply(Event::DisplaysChanged(vec![display(1)]));
        assert!(w.take_listing());
        w.apply(Event::DisplaysChanged(vec![display(1)]));
        assert!(!w.take_listing(), "unchanged");
        w.apply(Event::DisplaysChanged(vec![display(2)]));
        assert!(w.take_listing(), "another Space");
    }

    #[test]
    fn a_listing_does_not_reread_known_windows_or_remove_unlisted_ones() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        added(&mut w, &[10, 11]);
        w.apply(Event::WindowsListed(vec![WindowId(10)]));
        assert!(!w.has_pending_reads());
        assert_eq!(w.windows().count(), 2);
    }

    #[test]
    fn joining_a_space_discovers_unknown_windows_and_rereads_known_ones() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        added(&mut w, &[10]);
        for id in [10, 20] {
            w.apply(Event::Server {
                notice: ServerNotice::AddedToSpace,
                id: WindowId(id),
            });
        }
        assert_eq!(
            w.take_reads(),
            Reads {
                ids: vec![WindowId(10), WindowId(20)],
                titles: true
            }
        );
    }

    #[test]
    fn window_notices_reread_only_tracked_windows() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        added(&mut w, &[10]);
        for notice in [
            ServerNotice::Moved,
            ServerNotice::Resized,
            ServerNotice::Reordered,
            ServerNotice::OrderedIn,
            ServerNotice::OrderedOut,
            ServerNotice::RemovedFromSpace,
        ] {
            for id in [10, 99] {
                w.apply(Event::Server {
                    notice,
                    id: WindowId(id),
                });
            }
            assert_eq!(
                w.take_reads(),
                Reads {
                    ids: vec![WindowId(10)],
                    titles: false
                },
                "{notice:?}"
            );
        }
    }

    #[test]
    fn destroy_is_idempotent() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        added(&mut w, &[10]);
        let destroy = Event::Server {
            notice: ServerNotice::Destroyed,
            id: WindowId(10),
        };
        assert_eq!(
            w.apply(destroy.clone()),
            vec![Change::WindowRemoved {
                id: WindowId(10),
                pid: Pid(1)
            }]
        );
        assert!(w.apply(destroy).is_empty());
        assert_eq!(w.take_subscription(), Some(vec![]));
    }

    #[test]
    fn rereads_dedupe_noise() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        added(&mut w, &[10]);
        let read = |x: f64| ServerWindow {
            bounds: Rect::new(x, 30.0, 400.0, 300.0),
            title: None,
            ..server(10, 1)
        };
        assert!(w.apply(reread(vec![read(0.2)])).is_empty());
        assert_eq!(
            w.apply(reread(vec![read(50.0)])),
            vec![Change::WindowFrame(WindowId(10))]
        );
        assert_eq!(
            w.window(WindowId(10)).unwrap().title.as_deref(),
            Some("w10"),
            "a read without titles keeps the title"
        );
    }

    #[test]
    fn minimizing_and_ordering_out_come_from_tags_and_attributes() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        added(&mut w, &[10]);
        let minimized = ServerWindow {
            tags: WindowTags(STANDARD | WindowTags::MINIATURIZED),
            on_screen: false,
            ..server(10, 1)
        };
        assert_eq!(
            w.apply(reread(vec![minimized])),
            vec![
                Change::WindowMinimized(WindowId(10)),
                Change::WindowState(WindowId(10))
            ]
        );
        assert!(w.window(WindowId(10)).unwrap().minimized());
        assert_eq!(
            w.manage(WindowId(10)),
            Some(Manage::Ignore(IgnoreReason::Minimized))
        );
        let ordered_out = ServerWindow {
            on_screen: false,
            ..server(10, 1)
        };
        assert_eq!(
            w.apply(reread(vec![ordered_out])),
            vec![Change::WindowMinimized(WindowId(10))]
        );
        assert_eq!(
            w.manage(WindowId(10)),
            Some(Manage::Ignore(IgnoreReason::OffScreen))
        );
        assert_eq!(
            w.apply(reread(vec![server(10, 1)])),
            vec![Change::WindowState(WindowId(10))]
        );
        assert_eq!(w.manage(WindowId(10)), Some(Manage::Tile));
    }

    #[test]
    fn irrelevant_tag_bits_change_nothing() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        added(&mut w, &[10]);
        let noisy = ServerWindow {
            // KIT_VISIBLE flips with visibility; it is not part of the state.
            tags: WindowTags(STANDARD | 1 << 13),
            ..server(10, 1)
        };
        assert!(w.apply(reread(vec![noisy])).is_empty());
    }

    #[test]
    fn missing_server_windows_are_removed_on_the_second_absence() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        added(&mut w, &[10]);
        let c = w.apply(Event::ServerWindowsMissing(vec![WindowId(10)]));
        assert!(c.is_empty(), "one absence only schedules a re-read");
        assert!(w.window(WindowId(10)).is_some());
        assert_eq!(w.take_reads().ids, vec![WindowId(10)]);
        let c = w.apply(Event::ServerWindowsMissing(vec![WindowId(10)]));
        assert_eq!(
            c,
            vec![Change::WindowRemoved {
                id: WindowId(10),
                pid: Pid(1)
            }]
        );
        assert!(!w.has_pending_reads());
    }

    #[test]
    fn a_successful_read_clears_a_previous_absence() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        added(&mut w, &[10]);
        w.apply(Event::ServerWindowsMissing(vec![WindowId(10)]));
        w.apply(reread(vec![server(10, 1)]));
        w.apply(Event::ServerWindowsMissing(vec![WindowId(10)]));
        assert!(
            w.window(WindowId(10)).is_some(),
            "absences were not consecutive"
        );
    }

    #[test]
    fn missing_candidates_are_dropped() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        w.apply(Event::WindowsListed(vec![WindowId(20)]));
        let reads = w.take_reads();
        assert!(w.apply(Event::ServerWindowsMissing(reads.ids)).is_empty());
        assert!(!w.has_pending_reads());
    }

    #[test]
    fn failed_reads_put_windows_and_candidates_back() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        added(&mut w, &[10]);
        w.retry_reads(Reads {
            ids: vec![WindowId(10), WindowId(20)],
            titles: false,
        });
        assert_eq!(
            w.take_reads(),
            Reads {
                ids: vec![WindowId(10), WindowId(20)],
                titles: true
            }
        );
    }

    #[test]
    fn a_repeated_launch_keeps_observation_and_focus() {
        let mut w = World::new();
        launch(&mut w, 1, true);
        w.apply(Event::InitialAppsListed);
        added(&mut w, &[10]);
        w.apply(Event::AppObserved {
            pid: Pid(1),
            focused: Some(WindowId(10)),
        });
        w.apply(Event::AppActivated(Pid(1)));
        let mut info = app(1);
        info.hidden = true;
        let c = w.apply(Event::AppLaunched {
            app: info,
            initial: true,
        });
        assert_eq!(c, vec![Change::AppHiddenChanged(Pid(1))]);
        let a = w.app(Pid(1)).unwrap();
        assert_eq!(a.observation, Observation::Ready);
        assert!(a.info.hidden);
        assert_eq!(w.focused_window(), Some(WindowId(10)));
    }

    #[test]
    fn late_events_after_termination_change_nothing() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        added(&mut w, &[10]);
        w.apply(Event::AppTerminated(Pid(1)));
        let late = [
            Event::AppObserved {
                pid: Pid(1),
                focused: Some(WindowId(10)),
            },
            Event::WindowTitleChanged(WindowId(10)),
            Event::FocusedWindowChanged {
                pid: Pid(1),
                id: Some(WindowId(10)),
            },
            Event::ServerWindows {
                windows: vec![server(11, 1)],
                titles: true,
            },
        ];
        for event in late {
            assert!(w.apply(event).is_empty());
        }
        assert_eq!(w.windows().count(), 0);
    }

    #[test]
    fn termination_removes_windows_and_focus() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        w.apply(Event::AppActivated(Pid(1)));
        added(&mut w, &[10]);
        let c = w.apply(Event::AppObserved {
            pid: Pid(1),
            focused: Some(WindowId(10)),
        });
        assert_eq!(c, vec![Change::Focus(Some(WindowId(10)))]);
        let c = w.apply(Event::AppTerminated(Pid(1)));
        assert!(c.contains(&Change::AppRemoved(Pid(1))));
        assert!(c.contains(&Change::WindowRemoved {
            id: WindowId(10),
            pid: Pid(1)
        }));
        assert!(c.contains(&Change::Focus(None)));
        assert_eq!(w.windows().count(), 0);
    }

    #[test]
    fn the_same_focused_window_confirmed_after_activation_is_a_change() {
        let mut w = World::new();
        for pid in [1, 2] {
            launch(&mut w, pid, false);
            let id = pid as u32 * 10;
            discover(&mut w, vec![server(id, pid)]);
            w.apply(Event::AppObserved {
                pid: Pid(pid),
                focused: Some(WindowId(id)),
            });
        }
        w.apply(Event::AppActivated(Pid(2)));
        w.apply(Event::AppActivated(Pid(1)));
        assert!(!w.focus_confirmed());
        // The app reads back the window it had: focus stays, but is now confirmed.
        let c = w.apply(Event::FocusedWindowChanged {
            pid: Pid(1),
            id: Some(WindowId(10)),
        });
        assert_eq!(c, vec![Change::FocusConfirmed(WindowId(10))]);
        assert!(w.focus_confirmed());
        let c = w.apply(Event::FocusedWindowChanged {
            pid: Pid(1),
            id: Some(WindowId(10)),
        });
        assert!(c.is_empty(), "confirmed already");
    }

    #[test]
    fn focus_reported_before_the_window_is_read_applies_once_it_is_added() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        w.apply(Event::AppActivated(Pid(1)));
        let c = w.apply(Event::FocusedWindowChanged {
            pid: Pid(1),
            id: Some(WindowId(10)),
        });
        assert!(c.is_empty(), "10 is not tracked yet");
        let c = discover(&mut w, vec![server(10, 1)]);
        assert_eq!(
            c,
            vec![
                Change::WindowAdded(WindowId(10)),
                Change::Focus(Some(WindowId(10)))
            ]
        );
    }

    #[test]
    fn focus_follows_frontmost_app() {
        let mut w = World::new();
        for pid in [1, 2] {
            launch(&mut w, pid, false);
            let id = pid as u32 * 10;
            discover(&mut w, vec![server(id, pid)]);
            w.apply(Event::AppObserved {
                pid: Pid(pid),
                focused: Some(WindowId(id)),
            });
        }
        assert_eq!(
            w.apply(Event::AppActivated(Pid(2))),
            vec![Change::Focus(Some(WindowId(20)))]
        );
        assert_eq!(
            w.apply(Event::AppActivated(Pid(1))),
            vec![Change::Focus(Some(WindowId(10)))]
        );
        assert!(
            w.apply(Event::FocusedWindowChanged {
                pid: Pid(2),
                id: None
            })
            .is_empty(),
            "background app focus does not change global focus"
        );
    }

    /// A popup key is not tracked, so no window is focused; it belongs to the window
    /// it opened from, through any popups between them.
    #[test]
    fn a_key_child_window_belongs_to_the_tracked_window_it_is_attached_to() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        launch(&mut w, 2, false);
        w.apply(Event::AppActivated(Pid(1)));
        let child = |id, parent| ServerWindow {
            parent: Some(WindowId(parent)),
            ..server(id, 1)
        };
        let focus = |w: &mut World, id| {
            w.apply(Event::FocusedWindowChanged {
                pid: Pid(1),
                id: Some(WindowId(id)),
            })
        };
        discover(&mut w, vec![server(10, 1), server(13, 1), server(20, 2)]);
        w.apply(Event::AppObserved {
            pid: Pid(2),
            focused: Some(WindowId(20)),
        });
        focus(&mut w, 10);
        assert_eq!(w.focused_toplevel(), Some(WindowId(10)));
        // The popup's focus comes before WindowServer's notice that it joined its
        // Space: until it is read, it belongs to no window.
        assert_eq!(focus(&mut w, 11), vec![Change::Focus(None)]);
        assert_eq!(w.focused_toplevel(), None);
        w.apply(Event::Server {
            notice: ServerNotice::AddedToSpace,
            id: WindowId(11),
        });
        let c = w.apply(Event::ServerWindows {
            windows: vec![child(11, 10), child(12, 11)],
            titles: true,
        });
        assert!(
            !c.iter().any(|c| matches!(c, Change::Focus(_))),
            "the focused window is still none: {c:?}"
        );
        assert_eq!(w.focused_window(), None);
        assert_eq!(w.focused_toplevel(), Some(WindowId(10)));
        focus(&mut w, 12);
        assert_eq!(w.focused_toplevel(), Some(WindowId(10)), "a popup's popup");
        // Only the frontmost app's key window counts.
        w.apply(Event::AppActivated(Pid(2)));
        assert_eq!(w.focused_toplevel(), Some(WindowId(20)));
        w.apply(Event::AppActivated(Pid(1)));
        assert_eq!(w.focused_toplevel(), Some(WindowId(10)));
        // A tracked window that got a parent belongs to it too.
        w.apply(reread(vec![ServerWindow {
            parent: Some(WindowId(10)),
            ..server(13, 1)
        }]));
        focus(&mut w, 13);
        assert_eq!(w.focused_window(), Some(WindowId(13)));
        assert_eq!(w.focused_toplevel(), Some(WindowId(10)));
        // Parents that go round in a circle end the walk.
        w.apply(Event::ServerWindows {
            windows: vec![child(31, 32), child(32, 31)],
            titles: true,
        });
        focus(&mut w, 31);
        assert_eq!(w.focused_toplevel(), None);
    }

    #[test]
    fn what_a_child_window_is_attached_to_is_forgotten_as_it_goes() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        launch(&mut w, 2, false);
        let child = |id, pid| ServerWindow {
            parent: Some(WindowId(pid as u32 * 10)),
            ..server(id, pid)
        };
        discover(
            &mut w,
            vec![
                server(10, 1),
                child(11, 1),
                child(12, 1),
                child(13, 1),
                child(14, 1),
                child(15, 1),
                server(20, 2),
                child(21, 2),
            ],
        );
        let known = |w: &World| w.children.keys().map(|id| id.0).collect::<Vec<_>>();
        assert_eq!(known(&w), [11, 12, 13, 14, 15, 21]);
        // Closed, it leaves its Space; destroyed, though it is not subscribed to.
        w.apply(Event::Server {
            notice: ServerNotice::RemovedFromSpace,
            id: WindowId(11),
        });
        w.apply(Event::Server {
            notice: ServerNotice::Destroyed,
            id: WindowId(12),
        });
        assert_eq!(known(&w), [13, 14, 15, 21]);
        // Shown again, it is read again: a child again, gone, no longer a window,
        // or a top-level window, which is tracked instead.
        for id in [11, 13, 14, 15] {
            w.apply(Event::Server {
                notice: ServerNotice::AddedToSpace,
                id: WindowId(id),
            });
        }
        let reads = w.take_reads();
        assert_eq!(reads.ids.len(), 4);
        let c = w.apply(Event::ServerWindows {
            windows: vec![
                child(11, 1),
                ServerWindow {
                    tags: WindowTags(0),
                    ..server(14, 1)
                },
                server(15, 1),
            ],
            titles: true,
        });
        assert!(c.contains(&Change::WindowAdded(WindowId(15))));
        w.apply(Event::ServerWindowsMissing(vec![WindowId(13)]));
        assert_eq!(known(&w), [11, 21]);
        // With its app, or with its parent.
        w.apply(Event::AppTerminated(Pid(2)));
        assert_eq!(known(&w), [11]);
        w.apply(Event::Server {
            notice: ServerNotice::Destroyed,
            id: WindowId(10),
        });
        assert!(known(&w).is_empty());
    }

    #[test]
    fn title_changes_from_ax_reread_the_title_from_the_server() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        added(&mut w, &[10]);
        w.apply(Event::WindowTitleChanged(WindowId(99)));
        assert!(
            !w.has_pending_reads(),
            "untracked windows get a title when read"
        );
        assert!(w.apply(Event::WindowTitleChanged(WindowId(10))).is_empty());
        let reads = w.take_reads();
        assert_eq!(
            reads,
            Reads {
                ids: vec![WindowId(10)],
                titles: true
            }
        );
        let titled = |title: Option<&str>| Event::ServerWindows {
            windows: vec![ServerWindow {
                title: title.map(Into::into),
                ..server(10, 1)
            }],
            titles: true,
        };
        assert!(w.apply(titled(Some("w10"))).is_empty(), "unchanged");
        assert_eq!(
            w.apply(titled(Some("new"))),
            vec![Change::WindowTitle(WindowId(10))]
        );
        assert_eq!(
            w.apply(titled(None)),
            vec![Change::WindowTitle(WindowId(10))],
            "a title read can clear it"
        );
        // A failed title read keeps asking for titles.
        w.apply(Event::WindowTitleChanged(WindowId(10)));
        let reads = w.take_reads();
        w.retry_reads(reads);
        assert!(w.take_reads().titles);
    }

    /// Tags as the fixture's windows had them (macOS 26.2), and what each becomes.
    #[test]
    fn classification() {
        let mut w = World::new();
        launch(&mut w, 1, false);
        let kit_visible = 1 << 13;
        let ignores_cycle = 1 << 18;
        let cases = [
            ("resizable standard window", server(1, 1), Manage::Tile),
            (
                "fixed-size window",
                ServerWindow {
                    tags: WindowTags(WindowTags::DOCUMENT | kit_visible),
                    ..server(2, 1)
                },
                Manage::Float(FloatReason::NotTileCapable),
            ),
            (
                "floating utility panel",
                ServerWindow {
                    tags: WindowTags(WindowTags::FLOATING | kit_visible | ignores_cycle),
                    level: 3,
                    ..server(3, 1)
                },
                Manage::Float(FloatReason::Floating),
            ),
            (
                "standard window raised to the floating level",
                ServerWindow {
                    tags: WindowTags(WindowTags::FLOATING | kit_visible | ignores_cycle),
                    level: 3,
                    ..server(4, 1)
                },
                Manage::Float(FloatReason::Floating),
            ),
            (
                // Shown, but no longer attached once its opening animation ends.
                "sheet after its opening animation",
                ServerWindow {
                    tags: WindowTags(WindowTags::DOCUMENT | ignores_cycle),
                    on_screen: false,
                    title: None,
                    ..server(5, 1)
                },
                Manage::Ignore(IgnoreReason::OffScreen),
            ),
            (
                "status-level window",
                ServerWindow {
                    level: 25,
                    ..server(6, 1)
                },
                Manage::Ignore(IgnoreReason::Level(25)),
            ),
            (
                "fullscreen window",
                ServerWindow {
                    tags: WindowTags(STANDARD | WindowTags::FULL_SCREEN),
                    ..server(7, 1)
                },
                Manage::Ignore(IgnoreReason::NativeFullscreen),
            ),
            (
                "window of a hidden app",
                ServerWindow {
                    tags: WindowTags(STANDARD | WindowTags::HIDDEN),
                    on_screen: false,
                    ..server(8, 1)
                },
                Manage::Ignore(IgnoreReason::AppHidden),
            ),
        ];
        let reads: Vec<_> = cases.iter().map(|(_, s, _)| s.clone()).collect();
        discover(&mut w, reads);
        for (name, s, expected) in cases {
            assert_eq!(w.manage(s.id), Some(expected), "{name}");
        }
        // A tracked window that gains a parent or loses its kind bits.
        let attached = ServerWindow {
            parent: Some(WindowId(2)),
            ..server(1, 1)
        };
        w.apply(reread(vec![attached]));
        assert_eq!(
            w.manage(WindowId(1)),
            Some(Manage::Ignore(IgnoreReason::ChildWindow))
        );
        let plain = ServerWindow {
            tags: WindowTags(0),
            ..server(2, 1)
        };
        w.apply(reread(vec![plain]));
        assert_eq!(
            w.manage(WindowId(2)),
            Some(Manage::Ignore(IgnoreReason::NotAWindow))
        );
        w.apply(Event::AppHidden(Pid(1)));
        assert_eq!(
            w.manage(WindowId(3)),
            Some(Manage::Ignore(IgnoreReason::AppHidden))
        );
    }

    #[test]
    fn non_regular_apps_are_ignored() {
        let mut w = World::new();
        w.apply(Event::AppLaunched {
            app: AppInfo {
                policy: ActivationPolicy::Accessory,
                ..app(1)
            },
            initial: false,
        });
        discover(&mut w, vec![server(10, 1)]);
        assert_eq!(
            w.manage(WindowId(10)),
            Some(Manage::Ignore(IgnoreReason::NonRegularApp))
        );
    }
}
