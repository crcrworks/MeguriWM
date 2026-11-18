//! Facts reported by the platform layer. The core never talks to macOS; every
//! observation arrives as one of these values, which keeps the model testable.

use crate::geometry::Rect;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

/// CoreGraphics / SkyLight window number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WindowId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pid(pub i32);

/// CoreGraphics display id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DisplayId(pub u32);

/// A display as MeguriWM knows it across reconnections: its UUID
/// (`CGDisplayCreateUUIDFromDisplayID`), which SkyLight's Space calls and
/// WindowServer's saved arrangement key displays by. A [`DisplayId`] can be given to
/// another display while one is reconnected (a stand-in display took the id of the
/// one unplugged), so it is only for calls made now. UUIDs are interned for the life
/// of the process, so that a monitor stays `Copy`; the order is the order they were
/// first seen in, which only keeps maps in a stable order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Monitor(u32);

static MONITORS: Mutex<Vec<Arc<str>>> = Mutex::new(Vec::new());

impl Monitor {
    /// The monitor whose UUID is `uuid`.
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

    /// Its UUID.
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

/// SkyLight managed space id.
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
/// what each bit means for MeguriWM was checked with the fixture on macOS 26.2
/// (docs/research/skylight-observation.md).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowTags(pub u64);

impl WindowTags {
    /// Document-style window: standard windows, panels, child windows. A sheet has it
    /// only once its opening animation ends (it is FLOATING until then).
    pub const DOCUMENT: u64 = 1 << 0;
    /// Floats above normal windows: floating panels, windows raised to a floating level.
    pub const FLOATING: u64 = 1 << 1;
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
    pub const STATE: u64 =
        Self::DOCUMENT | Self::FLOATING | Self::HIDDEN | Self::FULL_SCREEN | Self::TILE_CAPABLE;

    pub fn has(self, bits: u64) -> bool {
        self.0 & bits == bits
    }

    pub fn has_any(self, bits: u64) -> bool {
        self.0 & bits != 0
    }
}

/// Facts about a window read from WindowServer in one batched query.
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
    /// The display by its UUID: what MeguriWM keeps its workspaces on.
    pub monitor: Monitor,
    /// Its name as the system shows it (`NSScreen.localizedName`), for selectors.
    pub name: String,
    /// Full display bounds.
    pub bounds: Rect,
    /// Bounds minus menu bar and Dock.
    pub visible: Rect,
    pub current_space: Option<SpaceId>,
    /// Pixels per point (2 on Retina displays).
    pub scale: f64,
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
        /// Reported by the startup listing rather than a launch notification. For
        /// diagnostics only: the listing that [`Event::InitialAppsListed`] requests
        /// covers the windows of these apps.
        initial: bool,
    },
    /// Every app running at startup has been reported. The initial sync completes
    /// once the windows on the current Spaces have been listed and read.
    InitialAppsListed,
    AppTerminated(Pid),
    AppActivated(Pid),
    AppHidden(Pid),
    AppShown(Pid),
    /// The app's AX observer is set up; it reports focus and title changes from now on.
    AppObserved {
        pid: Pid,
        focused: Option<WindowId>,
    },
    /// The app's AX observer could not be set up. Its windows are still tracked from
    /// WindowServer; only focus and title changes are missing.
    AppObservationFailed {
        pid: Pid,
        reason: String,
    },
    /// Windows WindowServer lists on the current Spaces. Unknown ones are read and
    /// added if they belong to a known app. Absence from a listing removes nothing:
    /// windows on other Spaces are not listed.
    WindowsListed(Vec<WindowId>),
    /// From AX: the window's title changed. WindowServer sends no notice for titles
    /// (1322 never arrived), so AX is the trigger; the title itself is re-read from
    /// WindowServer.
    WindowTitleChanged(WindowId),
    FocusedWindowChanged {
        pid: Pid,
        id: Option<WindowId>,
    },
    /// A WindowServer notification arrived; the window is re-read in a batch.
    Server {
        notice: ServerNotice,
        id: WindowId,
    },
    /// Result of a batched WindowServer read. Unknown windows become tracked if they
    /// belong to a known app and are top-level document or floating windows.
    ServerWindows {
        windows: Vec<ServerWindow>,
        /// The read asked for titles ([`crate::Reads::titles`]), so a `None` title
        /// means the window has none (or titles are withheld).
        titles: bool,
    },
    /// A complete batched read did not return these ids. A window is removed on its
    /// second consecutive absence; the first one only schedules a re-read. Ids of a
    /// failed or incomplete read are not reported this way: they go back through
    /// [`crate::World::retry_reads`].
    ServerWindowsMissing(Vec<WindowId>),
    DisplaysChanged(Vec<Display>),
    ActiveSpaceChanged,
}
