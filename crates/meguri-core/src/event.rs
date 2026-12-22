use crate::geometry::Rect;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WindowId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pid(pub i32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DisplayId(pub u32);

/// Displays are told apart by UUID: a [`DisplayId`] can pass to another display while one is
/// reconnected. UUIDs are interned for the process's life so that a monitor stays `Copy`;
/// their first-seen order only keeps maps stable.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Monitor(u32);

static MONITORS: Mutex<Vec<Arc<str>>> = Mutex::new(Vec::new());

impl Monitor {
    pub fn named(uuid: &str) -> Self {
        let mut names = MONITORS.lock().unwrap_or_else(PoisonError::into_inner);
        let i = match names.iter().position(|n| &**n == uuid) {
            Some(i) => i,
            None => {
                names.push(uuid.into());
                names.len() - 1
            }
        };
        Self(u32::try_from(i).expect("fewer than 2^32 displays"))
    }

    pub fn uuid(self) -> Arc<str> {
        let names = MONITORS.lock().unwrap_or_else(PoisonError::into_inner);
        names[self.0 as usize].clone()
    }
}

impl fmt::Display for Monitor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.uuid())
    }
}

impl fmt::Debug for Monitor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Monitor({})", self.uuid())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpaceId(pub u64);

impl fmt::Display for WindowId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl fmt::Display for Pid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivationPolicy {
    Regular,
    Accessory,
    Prohibited,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppInfo {
    pub pid: Pid,
    pub bundle_id: Option<String>,
    pub name: String,
    pub policy: ActivationPolicy,
    pub hidden: bool,
}

/// WindowServer tag bits of a window (`SLSWindowIteratorGetTags`). Names follow rift;
/// what each bit means for MeguriWM was checked with the fixture on macOS 26.2.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowTags(pub u64);

impl WindowTags {
    /// Document-style window: standard windows, panels, child windows. A sheet has it
    /// only once its opening animation ends (it is FLOATING until then).
    pub const DOCUMENT: u64 = 1 << 0;
    /// Floats above normal windows: floating panels, windows raised to a floating level.
    pub const FLOATING: u64 = 1 << 1;
    /// On every Space (a Quick Look panel, a desktop element): it belongs to no one
    /// workspace, so it is not tiled, floated or parked with one.
    pub const ON_ALL_SPACES: u64 = 1 << 11;
    /// The owning app is hidden.
    pub const HIDDEN: u64 = 1 << 39;
    /// Native fullscreen. Not verified yet: entering it switches the visible Space.
    pub const FULL_SCREEN: u64 = 1 << 42;
    /// Can join a tiled (Split View) space. Set on resizable standard windows only;
    /// fixed-size windows, panels and floating windows lack it.
    pub const TILE_CAPABLE: u64 = 1 << 57;
    /// Minimized. Set as soon as the minimize animation starts.
    pub const MINIATURIZED: u64 = 1 << 60;

    /// Bits whose change can change how the window is managed (minimizing is
    /// reported on its own).
    pub const STATE: u64 = Self::DOCUMENT
        | Self::FLOATING
        | Self::ON_ALL_SPACES
        | Self::HIDDEN
        | Self::FULL_SCREEN
        | Self::TILE_CAPABLE;

    pub fn has(self, bits: u64) -> bool {
        self.0 & bits == bits
    }

    pub fn has_any(self, bits: u64) -> bool {
        self.0 & bits != 0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ServerWindow {
    pub id: WindowId,
    /// 0 for WindowServer's own windows (the menu bar).
    pub pid: Pid,
    pub bounds: Rect,
    pub level: i32,
    pub alpha: f32,
    pub parent: Option<WindowId>,
    pub tags: WindowTags,
    /// Ordered in and visible: cleared while minimized, hidden, ordered out (closed
    /// but alive), or a background tab (`SLSWindowIteratorGetAttributes` bit 1).
    pub on_screen: bool,
    /// Only in reads that ask for titles, and only while the process has
    /// screen-recording access (WindowServer withholds titles otherwise).
    pub title: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub id: DisplayId,
    pub monitor: Monitor,
    pub name: String,
    pub bounds: Rect,
    pub visible: Rect,
    pub current_space: Option<SpaceId>,
    pub scale: f64,
    /// The current Space is a native fullscreen one.
    pub fullscreen_space: bool,
}

/// Kind of a WindowServer connection notification (`SLSRegisterConnectionNotifyProc`).
/// Every kind except the Space ones is delivered only for subscribed windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerNotice {
    /// 804.
    Destroyed,
    /// 806.
    Moved,
    /// 807.
    Resized,
    /// 808: restacked. The only notice when a window returns from a floating level
    /// to the normal one.
    Reordered,
    /// 815: shown (restored, unhidden, ordered in). Also arrives without a change for
    /// other windows of the app when its windows are restacked.
    OrderedIn,
    /// 816: no longer shown (minimized, hidden, ordered out, closed).
    OrderedOut,
    /// 1325, delivered for every window without a subscription: a window joined a
    /// Space (a new window, a tab brought to the front).
    AddedToSpace,
    /// 1326: a window left a Space (destroyed, a tab sent to the back).
    RemovedFromSpace,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    AppLaunched {
        app: AppInfo,
        /// From the startup listing rather than a launch notification; for diagnostics only.
        initial: bool,
    },
    InitialAppsListed,
    AppTerminated(Pid),
    AppActivated(Pid),
    AppHidden(Pid),
    AppShown(Pid),
    AppObserved {
        pid: Pid,
        focused: Option<WindowId>,
    },
    /// Its windows are still tracked from WindowServer; only focus and title changes
    /// are missing.
    AppObservationFailed {
        pid: Pid,
        reason: String,
    },
    /// Absence from a listing removes nothing: windows on other Spaces are not listed.
    WindowsListed(Vec<WindowId>),
    /// From AX: the window's title changed. WindowServer sends no notice for titles
    /// (1322 never arrived), so AX is the trigger; the title itself is re-read from
    /// WindowServer.
    WindowTitleChanged(WindowId),
    /// From AX: a new element for the window was created (including a window ordered
    /// back in before WindowServer reported it off screen).
    WindowElementCreated(WindowId),
    /// From AX: the window's element was destroyed. An app closing or ordering out a
    /// window says so here first; WindowServer's notices follow when the close
    /// animation ends.
    WindowElementDestroyed(WindowId),
    FocusedWindowChanged {
        pid: Pid,
        id: Option<WindowId>,
    },
    Server {
        notice: ServerNotice,
        id: WindowId,
    },
    ServerWindows {
        windows: Vec<ServerWindow>,
        /// The read asked for titles ([`crate::Reads::titles`]), so a `None` title
        /// means the window has none (or titles are withheld).
        titles: bool,
    },
    /// A complete batched read did not return these ids. Ids of a failed or incomplete read
    /// go back through [`crate::World::retry_reads`] instead.
    ServerWindowsMissing(Vec<WindowId>),
    DisplaysChanged(Vec<Display>),
    ActiveSpaceChanged,
}
