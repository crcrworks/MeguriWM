//! Which windows are tiled where, and the commands that change it. There are
//! [`workspace::COUNT`] numbered virtual workspaces in all, as in Hyprland: each is
//! on one display, which shows one of its own; each workspace has its own
//! [`Dwindle`] tree. Displays are known by their UUID ([`Monitor`]), so that a
//! display unplugged and plugged back gets its workspaces back, whatever ids and
//! Spaces it comes back with. [`Tiling::update`] brings the trees in line with the
//! [`World`] and computes the frame every window it places should have: the tiles of
//! the workspaces shown at their place in the layout of their display, and every
//! window of the other workspaces parked in a corner of theirs
//! ([`workspace::park`]).
//!
//! Only windows of apps in the [`Scope`] are ever placed: by default every regular
//! app but the excluded ones, or only the apps named explicitly.

use crate::border::outset;
use crate::event::{
    ActivationPolicy, AppInfo, Display, Monitor, Pid, SpaceId, WindowId, WindowTags,
};
use crate::geometry::{Point, Rect, Size};
use crate::layout::{self, Direction, Dwindle, Gaps, Shape, neighbor};
use crate::rule::{self, Facts, GapRule, Screen, Screens, ShadowRule};
use crate::session::{Choice, SavedWindow, Session};
use crate::window_rule::{self, Scene, Statics, Subject, WindowRule};
use crate::workspace::{self, Label, Special, display_at, hidden, park};
use crate::world::{Manage, Window, World};
use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Apps whose windows may be laid out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Only these apps, by bundle id.
    Bundles(Vec<String>),
    /// Every regular app (one with a Dock icon) except these bundle ids and the
    /// process `own` (MeguriWM itself, whose border windows are never tiled).
    All { exclude: Vec<String>, own: Pid },
}

impl Scope {
    pub fn bundles(bundles: impl IntoIterator<Item = String>) -> Self {
        Self::Bundles(bundles.into_iter().collect())
    }

    pub fn all(exclude: impl IntoIterator<Item = String>, own: Pid) -> Self {
        Self::All {
            exclude: exclude.into_iter().collect(),
            own,
        }
    }

    pub fn contains(&self, app: &AppInfo) -> bool {
        match self {
            Self::Bundles(bundles) => app
                .bundle_id
                .as_ref()
                .is_some_and(|b| bundles.iter().any(|s| s == b)),
            Self::All { exclude, own } => {
                app.pid != *own
                    && app.policy == ActivationPolicy::Regular
                    && !app
                        .bundle_id
                        .as_ref()
                        .is_some_and(|b| exclude.iter().any(|s| s == b))
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub gaps: Gaps,
    /// Workspace rules that change the gaps of the workspaces they match, in the
    /// order they were made ([`rule::gaps`]).
    pub rules: Vec<GapRule>,
    /// Points kept around every tiled window for its border: a window's frame is
    /// its share of the layout less this on every side ([`crate::border`]).
    pub border: f64,
    /// Lay out only in this rectangle, on the display that contains its centre;
    /// windows on other displays are left alone. For development and tests, so a run
    /// stays in a corner of one screen.
    pub area: Option<Rect>,
}

/// How special workspaces behave, as Hyprland's options for them have it. The
/// defaults are Hyprland's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpecialSettings {
    /// `misc.close_special_on_empty`: a special workspace closes when its last
    /// window leaves it.
    pub close_on_empty: bool,
    /// `binds.hide_special_on_workspace_change`: showing another numbered workspace
    /// closes the special workspace open on its Space.
    pub hide_on_workspace_change: bool,
    /// `input.special_fallthrough`: the windows under a special workspace open can
    /// be focused with the pointer where it has none, and focusing them leaves it
    /// open.
    pub fallthrough: bool,
}

impl Default for SpecialSettings {
    fn default() -> Self {
        Self {
            close_on_empty: true,
            hide_on_workspace_change: false,
            fallthrough: false,
        }
    }
}

/// How workspaces and the focus behave across displays, as Hyprland's options for
/// monitors have it. The defaults are Hyprland's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorSettings {
    /// `misc.mouse_move_focuses_monitor`: the pointer going onto another display
    /// focuses that display.
    pub mouse_focuses: bool,
    /// `binds.window_direction_monitor_fallback`: focus and moves in a direction go
    /// on to the next display at the edge of one.
    pub direction_fallback: bool,
    /// `general.no_focus_fallback`: with nothing in a direction (nor a display),
    /// focus does not go round to the other edge of the display.
    pub no_focus_fallback: bool,
    /// `binds.workspace_center_on`: switching to a workspace on another display puts
    /// the pointer on the window focused there (1), or in the middle of the display
    /// (0).
    pub center_on_window: bool,
    /// `cursor.no_warps`: the pointer is never moved.
    pub no_warps: bool,
    /// `cursor.warp_on_change_workspace` (0 to 2) and `cursor.warp_on_monitor_change`
    /// (-1 for the same, 0 to 2): switching workspace (on the same display, or onto
    /// another) puts the pointer on the window focused there.
    pub warp_on_change_workspace: u8,
    pub warp_on_monitor_change: i8,
}

impl Default for MonitorSettings {
    fn default() -> Self {
        Self {
            mouse_focuses: true,
            direction_fallback: true,
            no_focus_fallback: false,
            center_on_window: true,
            no_warps: false,
            warp_on_change_workspace: 0,
            warp_on_monitor_change: -1,
        }
    }
}

/// A workspace rule that binds a workspace to a display (Hyprland's `monitor` of
/// `hl.workspace_rule`), and may make it the one the display shows first
/// (`default`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub workspace: Workspace,
    pub monitor: MonitorRef,
    pub default: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Focuses the window in this direction, as Hyprland's `movefocus`: on another
    /// display at the edge of one ([`MonitorSettings::direction_fallback`]), else
    /// that display, else round to the other edge of this one
    /// ([`MonitorSettings::no_focus_fallback`]).
    Focus(Direction),
    /// Focuses this display, as Hyprland's `focusmonitor`: its window focused last,
    /// with the pointer moved onto it, else the pointer in its middle.
    FocusMonitor(MonitorRef),
    Swap(Direction),
    /// Moves the subject in this direction, as Hyprland's `movewindow`: a tile goes
    /// into the tree where the point just beyond its side is, on the workspace shown
    /// on another display if that point is on one
    /// ([`MonitorSettings::direction_fallback`]). A floating window goes to the
    /// edge of its display's visible frame.
    Move(Direction),
    /// Floats the subject, or tiles it, as Hyprland's `float({ action })`. Tiling a
    /// pinned window unpins it.
    Float(Toggle),
    /// Pins the floating subject, or unpins it, as Hyprland's `pin({ action })`: a
    /// pinned window goes along to every workspace shown on its display, is never
    /// parked (not even in a hidden workspace it was moved to), and stays in front
    /// of the other floating windows. Either way it joins the workspace shown on its
    /// display. Tiles cannot be pinned.
    Pin(Toggle),
    /// Shows this workspace, as Hyprland's `workspace`: on the display it is on, which
    /// the focus goes to, or on the focused display if it does not exist yet (or on
    /// the display a rule binds it to). A special workspace opens over the numbered
    /// one of the focused display.
    Workspace(WorkspaceRef),
    /// Shows this workspace on the focused display, as Hyprland's
    /// `focusworkspaceoncurrentmonitor`: one shown on another display trades places
    /// with the one shown here; one hidden on another display comes here first.
    WorkspaceHere(WorkspaceRef),
    /// Opens this special workspace on the focused display, or closes it if it is
    /// open there, as Hyprland's `togglespecialworkspace`.
    ToggleSpecial(Special),
    /// Moves the subject to this workspace. With `follow`, shows it there (and the
    /// focus goes along to its display), as Hyprland's `movetoworkspace` does;
    /// without, the workspace shown stays and the focus moves on within it
    /// (`movetoworkspacesilent`).
    MoveToWorkspace {
        to: WorkspaceRef,
        follow: bool,
    },
    /// Moves the subject to the workspace shown on this display, as Hyprland's
    /// `movewindow mon:`; with `follow`, the focus goes along.
    MoveToMonitor {
        to: MonitorRef,
        follow: bool,
    },
    /// Moves this workspace (the one shown on the focused display when `None`) to
    /// this display, as Hyprland's `moveworkspacetomonitor`.
    MoveWorkspace {
        workspace: Option<WorkspaceRef>,
        to: MonitorRef,
    },
    /// Trades the workspaces two displays show, as Hyprland's `swapactiveworkspaces`.
    SwapMonitors(MonitorRef, MonitorRef),
    /// Moves the dividers next to a tile by these many points, as Hyprland's
    /// `resizeactive`: `x` right (left when negative) and `y` down, so the subject
    /// grows on the left or top of a split and shrinks on the right or bottom
    /// ([`Dwindle::resize`]). A floating window grows by them about its centre
    /// (shrinks when negative).
    Resize {
        x: i32,
        y: i32,
    },
}

/// What to do with an on-off state, as Hyprland's dispatchers take it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    Toggle,
    On,
    Off,
}

/// A workspace a command names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceRef {
    /// The workspace with this number, from 1 to [`workspace::COUNT`].
    Number(u8),
    /// This many after the numbered one shown on the focused display (before, when
    /// negative), as Hyprland's `+N` and `-N`: no further than the first and the
    /// last.
    Relative(i8),
    /// This many after the numbered one shown on the focused display (before, when
    /// negative), counting only the numbers it can show, as Hyprland's `r+N` and
    /// `r-N`: not those of workspaces on other displays, nor those a rule binds to
    /// another display ([`Tiling::numbers_for`]). Counting from that shown even if
    /// it is not one of them. Before the first, the first; past the last, the last.
    OnMonitor(i8),
    /// The number at this place among those the focused display can show, from 1,
    /// as Hyprland's `r~N`. None past the last, nor below 1.
    OnMonitorAt(i8),
    /// A special workspace, as Hyprland's `special:<name>`.
    Special(Special),
}

impl WorkspaceRef {
    /// Hyprland's `r+N`, `r-N` and `r~N` ([`WorkspaceRef::OnMonitor`] and
    /// [`WorkspaceRef::OnMonitorAt`]), if `text` is one.
    pub fn on_monitor(text: &str) -> Option<Self> {
        let rest = text.strip_prefix('r')?;
        let saturate = |n: i64| n.clamp(i64::from(i8::MIN), i64::from(i8::MAX)) as i8;
        if let Some(at) = rest.strip_prefix('~') {
            return at
                .parse::<i64>()
                .ok()
                .map(|n| Self::OnMonitorAt(saturate(n)));
        }
        if !rest.starts_with(['+', '-']) {
            return None;
        }
        rest.parse::<i64>()
            .ok()
            .map(|n| Self::OnMonitor(saturate(n)))
    }
}

/// A display a command names, as Hyprland's monitor selectors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MonitorRef {
    /// The display next to the focused one this way ([`monitor_toward`]).
    Direction(Direction),
    /// This many after the focused one in the order of the displays (the main one
    /// first), going round, as Hyprland's `+1` and `-1`.
    Relative(i8),
    /// The display at this place in that order, from 0, as Hyprland's monitor id.
    Index(u8),
    /// The display with this UUID, or this name.
    Named(Label),
    /// The display whose name starts with this, as Hyprland's `desc:`.
    Desc(Label),
    /// The focused display.
    Current,
}

impl MonitorRef {
    /// Reads a monitor selector as Hyprland's `fromConfigString` does: `current`, a
    /// direction (`l`, `r`, `u`, `d`, `t`, `b`), `+N` / `-N`, an index, `desc:<text>`,
    /// else a name (or UUID). `None` for an empty one or a bad number.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        Some(match text {
            "" => return None,
            "current" => Self::Current,
            "l" => Self::Direction(Direction::Left),
            "r" => Self::Direction(Direction::Right),
            "u" | "t" => Self::Direction(Direction::Up),
            "d" | "b" => Self::Direction(Direction::Down),
            _ if text.starts_with(['+', '-']) => {
                let by: i64 = text.trim_start_matches('+').parse().ok()?;
                Self::Relative(by.clamp(i64::from(i8::MIN), i64::from(i8::MAX)) as i8)
            }
            _ if text.bytes().all(|b| b.is_ascii_digit()) => Self::Index(text.parse().ok()?),
            _ => match text.strip_prefix("desc:") {
                Some(desc) => Self::Desc(Label::new(desc)),
                None => Self::Named(Label::new(text)),
            },
        })
    }
}

/// What the platform layer has to do after [`Tiling::command`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Nothing changed: no subject, the subject is out of scope or parked, nothing
    /// lies in that direction, or the workspace is already shown.
    None,
    Focus(WindowId),
    /// The trees changed; call [`Tiling::update`] and apply the new targets.
    Relayout,
    /// Another workspace is shown, or the focused window left the one shown:
    /// relayout as for [`Effect::Relayout`], and focus this window, if any. One is
    /// given only when the focused window was in the workspace that is now hidden,
    /// or is the one that left.
    Switched(Option<WindowId>),
}

/// A change of what a display shows ([`Tiling::take_switches`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    /// It shows this workspace: a numbered one, or a special one opened over it.
    Shown(Monitor, Workspace),
    /// This special workspace, open on it, closed.
    Closed(Monitor, Workspace),
}

/// The frame a tiled window should have.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub id: WindowId,
    pub pid: Pid,
    pub frame: Rect,
}

/// A numbered workspace shown in place of another on its display
/// ([`Tiling::take_shifts`]): what the workspace switch animations move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shift {
    pub monitor: Monitor,
    /// The number of the workspace the display showed before.
    pub from: u8,
    pub to: Workspace,
}

/// A virtual workspace, as Hyprland's: one of the numbered ones, of which every
/// display shows one, or a special one, which a display may have open over it. A
/// workspace is on one display at a time ([`Tiling::monitor_of`]).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Workspace {
    /// A numbered one, from 1 to [`workspace::COUNT`].
    Number(u8),
    /// A special one.
    Special(Special),
}

impl Workspace {
    pub const fn numbered(number: u8) -> Self {
        Self::Number(number)
    }

    pub const fn special(special: Special) -> Self {
        Self::Special(special)
    }

    /// Its number, if it is a numbered one.
    pub fn number(self) -> Option<u8> {
        match self {
            Self::Number(n) => Some(n),
            Self::Special(_) => None,
        }
    }

    /// Its special workspace, if it is one.
    pub fn as_special(self) -> Option<Special> {
        match self {
            Self::Number(_) => None,
            Self::Special(s) => Some(s),
        }
    }
}

/// Its number, or `special:<name>`, as Hyprland names workspaces.
impl std::fmt::Display for Workspace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Number(n) => write!(f, "{n}"),
            Self::Special(s) => write!(f, "{s}"),
        }
    }
}

impl std::fmt::Debug for Workspace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

#[derive(Debug, Default)]
struct Tree {
    dwindle: Dwindle,
}

/// Reads where the pointer is now (global top-left points), if it can.
pub type PointerSource = Box<dyn FnMut() -> Option<Point> + Send>;

/// The pointer, read when a window is inserted: it splits the window under it when
/// no window of the tree is active, and the new window takes its side of the split.
struct Pointer(PointerSource);

impl std::fmt::Debug for Pointer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pointer")
    }
}

#[derive(Debug)]
pub struct Tiling {
    scope: Scope,
    settings: Settings,
    specials: SpecialSettings,
    trees: BTreeMap<Workspace, Tree>,
    /// Tiled windows and the workspace whose tree holds them.
    placed: BTreeMap<WindowId, Workspace>,
    /// Floating windows in scope and their workspace. They are parked with it, and
    /// placed only on their way back from their corner while it is shown.
    floating: BTreeMap<WindowId, Workspace>,
    /// Windows that left their workspace without closing (minimized, their app
    /// hidden, on another Space): they rejoin it when they come back.
    away: BTreeMap<WindowId, Workspace>,
    /// The display each workspace is on (Hyprland's `m_monitor`): every one shown,
    /// open, or with windows (or windows away from it).
    homes: BTreeMap<Workspace, Monitor>,
    /// The numbered workspace each display shows.
    shown: BTreeMap<Monitor, u8>,
    /// The special workspace open on a display, over the numbered one it shows.
    special: BTreeMap<Monitor, Special>,
    /// The displays laid out on at the last update, in the order of the displays,
    /// as they were then (also for the `m[…]` of rules, [`Screens`]).
    laid: Vec<Screen>,
    /// The bindings changed: the next update moves the workspaces they bind.
    rebind: bool,
    /// The focused display, as Hyprland's: workspace commands act on it, and new
    /// windows open on it.
    focused: Option<Monitor>,
    /// The numbered workspace each display showed as it went away: it shows it
    /// again when it comes back (Hyprland's `m_rememberedActiveWorkspaces`).
    remembered: BTreeMap<Monitor, u8>,
    /// Workspaces moved off a display that went away, and that display: they go
    /// back as it comes back (Hyprland's `m_returnMonitors`).
    returns: BTreeMap<Workspace, Monitor>,
    /// Floating windows of shown workspaces where they were at the last update, from
    /// the origin of their display: where they go back to when their workspace,
    /// moved off a display that went away, comes back to it. macOS has moved them
    /// by the time the change is seen. Made again at each layout, in place (a hash
    /// map keeps its room as it is cleared).
    anchors: HashMap<WindowId, Rect>,
    monitor_settings: MonitorSettings,
    /// Workspace rules that bind workspaces to displays.
    bindings: Vec<Binding>,
    /// Where to move the pointer, since [`Tiling::take_warp`].
    warp: Option<Warp>,
    /// The special workspaces open that had windows at the last update, and the
    /// Space their display had then: one closes when it has none left
    /// ([`SpecialSettings::close_on_empty`]), unless its display went to another
    /// Space (whose windows leave as it is left).
    filled: BTreeMap<Workspace, Option<SpaceId>>,
    /// Per workspace, its window focused or moved there last: the one focused when
    /// it is shown.
    recent: BTreeMap<Workspace, WindowId>,
    /// Where floating windows were when their workspace was hidden; they go back
    /// there when it is shown again.
    restore: BTreeMap<WindowId, Restore>,
    /// Floating windows resized by a command or a drag, and the frame they were
    /// given.
    resized: BTreeMap<WindowId, Resized>,
    /// A move or a resize with the mouse in progress.
    drag: Option<Drag>,
    /// The window a move picked up since [`Tiling::take_picked_up`].
    picked_up: Option<WindowId>,
    /// The focused window as the last update saw it. Focus moving to a window of a
    /// hidden workspace (the user switched to its app) shows that workspace.
    seen_focus: Option<WindowId>,
    /// The focused window as the last update saw it with the focus confirmed
    /// ([`World::focus_confirmed`]): the one a switch by focus goes from.
    confirmed_focus: Option<WindowId>,
    /// Windows MeguriWM asked to focus whose focus has not been seen yet, oldest
    /// first ([`Tiling::focus_asked`]).
    asked: Vec<WindowId>,
    /// Windows the last update parked.
    parked: BTreeSet<WindowId>,
    /// What the Spaces came to show since [`Tiling::take_switches`].
    switches: Vec<Switch>,
    /// The numbered workspaces shown in place of others since
    /// [`Tiling::take_shifts`].
    shifts: Vec<Shift>,
    /// Tileable windows the user floated, and floating ones the user tiled.
    floated: BTreeSet<WindowId>,
    tiled: BTreeSet<WindowId>,
    /// Pinned windows: floating ones (or ones away from their workspace) that go
    /// along to the workspace shown on their Space and are never parked
    /// ([`Command::Pin`]).
    pinned: BTreeSet<WindowId>,
    /// The size each window in scope floats at when a tile of it is floated, as
    /// Hyprland's `m_lastFloatingSize`: the size its app gave it when it was first
    /// seen, then the size it had when it was last tiled from floating. Only the
    /// size is kept; it floats around the centre of its tile.
    float_sizes: BTreeMap<WindowId, Size>,
    targets: Vec<Target>,
    pointer: Pointer,
    /// Windows of the session taken up ([`Tiling::resume`]) not seen yet: each
    /// rejoins its workspace when it is.
    saved: BTreeMap<WindowId, SavedWindow>,
    /// Trees of that session still being rebuilt: the windows of each go where its
    /// shape has them as they come, until all have come, a window it does not have
    /// joins the tree, or the user changes a tree.
    shapes: BTreeMap<Workspace, Shape>,
    /// The tile a move picked up, its workspace and the shape of its tree before:
    /// what is saved of them while it is carried, so it comes back where it was.
    lifted: Option<(WindowId, Workspace, Shape)>,
    /// The window rules (`hl.window_rule`), enabled ones in the order they were made.
    rules: Vec<WindowRule>,
    /// Windows whose static rules were read: those MeguriWM has managed since they
    /// were first seen, as Hyprland reads them when a window maps. Rules made later
    /// leave them be. With the title each had then, which the dynamic rules match as
    /// its initial title.
    mapped: BTreeMap<WindowId, String>,
    /// The workspace rules that say whether windows go without their shadow.
    shadow_rules: Vec<ShadowRule>,
    /// What the rules gave windows just mapped, for when they join a workspace; then,
    /// for a floating one, where it goes, until it has a size to place it by
    /// ([`floats_at`]).
    arrivals: BTreeMap<WindowId, Statics>,
    /// Windows a rule opened quietly in a workspace without the focus (` silent`),
    /// and the window to give the focus back to: macOS focusing one as it opens
    /// shows nothing, and the focus goes back.
    quiet: BTreeMap<WindowId, Option<WindowId>>,
    /// The last window managed here that the focus was seen on, other than the
    /// windows opened quietly: where the focus goes back to from them.
    last_focus: Option<WindowId>,
    /// The window the rules want focused since [`Tiling::take_focus`].
    to_focus: Option<WindowId>,
    /// An update has run: windows seen at the first were open before MeguriWM
    /// started, and their rules switch nothing.
    updated: bool,
    // Reused per update.
    frames: Vec<(WindowId, Rect)>,
    others: Vec<Rect>,
}

/// Where the pointer goes ([`Tiling::take_warp`]).
#[derive(Clone, Copy, Debug)]
enum Warp {
    At(Point),
    /// The centre of a window, where it is laid out once the commands are done.
    Window(WindowId),
}

/// Where a floating window goes back to when its workspace is shown.
#[derive(Clone, Copy, Debug)]
struct Restore {
    /// From the origin of the display of its workspace, so it goes back to the same
    /// place on that display wherever the display is, and to the same place on
    /// another one its workspace moved to (as Hyprland moves floating windows by
    /// the difference of the displays' origins).
    frame: Rect,
    /// Whether it has been seen in its corner since. Until then the move there may
    /// still land, so it is not taken for back where it was.
    seen_parked: bool,
    /// The frame was given (by a window rule, or as its workspace moved to another
    /// display), not taken from where the window was.
    given: bool,
}

/// The frame a floating window was resized to. It stays the window's target while
/// the window heads there and stays (so its motion runs to the end), and is dropped
/// once something else moves or resizes it: after the window has been seen at the
/// frame, any change; after it has been seen at its origin, a move. An app that
/// keeps the window at another size (its minimum) leaves the target in place.
#[derive(Clone, Copy, Debug)]
struct Resized {
    frame: Rect,
    seen_origin: bool,
    seen_frame: bool,
}

/// What a drag with the mouse does: Hyprland's `movewindow` and `resizewindow`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grab {
    Move,
    Resize,
}

/// A drag with the mouse in progress.
#[derive(Clone, Copy, Debug)]
enum Drag {
    Resize(Resizing),
    Move(Moving),
}

/// A resize with the mouse: the sides of the window `sides` (left or right, then up
/// or down) follow the pointer from `from`.
#[derive(Clone, Copy, Debug)]
struct Resizing {
    id: WindowId,
    from: Point,
    sides: [Direction; 2],
    kind: Dragged,
}

/// A move with the mouse, as Hyprland's `movewindow`. Nothing changes until the
/// pointer moves; then the window is picked up and follows the pointer at its own
/// size. A tile leaves its tree meanwhile (the others close up) and floats, and goes
/// back into a tree where it is let go.
#[derive(Clone, Copy, Debug)]
struct Moving {
    id: WindowId,
    /// Where the pointer was pressed, then where it last went.
    at: Point,
    /// Where the pointer holds the window once it is picked up, from the window's
    /// top-left corner: a tile at its centre (Hyprland's `drag_center_window`), a
    /// floating window where it was pressed.
    grab: Option<Point>,
    /// It was a tile when pressed.
    tile: bool,
}

impl Moving {
    /// Where the window is carried to: held at the pointer, at its size `size`.
    /// Whole points. `None` until it is picked up.
    fn frame(&self, size: Size) -> Option<Rect> {
        let grab = self.grab?;
        Some(Rect::new(
            (self.at.x - grab.x).round(),
            (self.at.y - grab.y).round(),
            size.width,
            size.height,
        ))
    }
}

#[derive(Clone, Copy, Debug)]
enum Dragged {
    /// A tile of `workspace`, and where the sides of its share were when the drag
    /// began, in the order of [`SIDES`] (none for a side on the border of the area).
    Tile {
        workspace: Workspace,
        edges: [Option<f64>; 4],
    },
    /// A floating window and the frame it had.
    Floating { frame: Rect },
}

const SIDES: [Direction; 4] = [
    Direction::Left,
    Direction::Right,
    Direction::Up,
    Direction::Down,
];

fn opposite(side: Direction) -> Direction {
    match side {
        Direction::Left => Direction::Right,
        Direction::Right => Direction::Left,
        Direction::Up => Direction::Down,
        Direction::Down => Direction::Up,
    }
}

/// `frame` with its sides `sides` moved by `travel` (across, then down), as Hyprland
/// drags floating windows: the other sides stay, and the window keeps at least
/// [`MIN_FLOATING`] on each axis. Whole points.
fn dragged(frame: Rect, sides: [Direction; 2], travel: [f64; 2]) -> Rect {
    let along = |start: f64, length: f64, from_start: bool, travel: f64| {
        let new = if from_start {
            length - travel
        } else {
            length + travel
        }
        .max(MIN_FLOATING.min(length));
        let start = if from_start {
            start + length - new
        } else {
            start
        };
        (start.round(), new.round())
    };
    let (x, width) = along(
        frame.origin.x,
        frame.size.width,
        sides[0] == Direction::Left,
        travel[0],
    );
    let (y, height) = along(
        frame.origin.y,
        frame.size.height,
        sides[1] == Direction::Up,
        travel[1],
    );
    Rect::new(x, y, width, height)
}

/// How close a frame must be to count as at its target, as for the placer.
const AT_TARGET: f64 = 1.0;

/// The smallest a floating window is shrunk to on each axis (Hyprland's
/// `MIN_WINDOW_SIZE`). Apps keep their own minimum.
const MIN_FLOATING: f64 = 20.0;

impl Tiling {
    pub fn new(scope: Scope, settings: Settings) -> Self {
        Self {
            scope,
            settings,
            specials: SpecialSettings::default(),
            trees: BTreeMap::new(),
            placed: BTreeMap::new(),
            floating: BTreeMap::new(),
            away: BTreeMap::new(),
            homes: BTreeMap::new(),
            shown: BTreeMap::new(),
            special: BTreeMap::new(),
            laid: Vec::new(),
            rebind: false,
            focused: None,
            remembered: BTreeMap::new(),
            returns: BTreeMap::new(),
            anchors: HashMap::new(),
            monitor_settings: MonitorSettings::default(),
            bindings: Vec::new(),
            warp: None,
            filled: BTreeMap::new(),
            recent: BTreeMap::new(),
            restore: BTreeMap::new(),
            resized: BTreeMap::new(),
            drag: None,
            picked_up: None,
            seen_focus: None,
            asked: Vec::new(),
            confirmed_focus: None,
            parked: BTreeSet::new(),
            switches: Vec::new(),
            shifts: Vec::new(),
            floated: BTreeSet::new(),
            tiled: BTreeSet::new(),
            pinned: BTreeSet::new(),
            float_sizes: BTreeMap::new(),
            targets: Vec::new(),
            pointer: Pointer(Box::new(|| None)),
            saved: BTreeMap::new(),
            shapes: BTreeMap::new(),
            lifted: None,
            rules: Vec::new(),
            mapped: BTreeMap::new(),
            shadow_rules: Vec::new(),
            arrivals: BTreeMap::new(),
            quiet: BTreeMap::new(),
            last_focus: None,
            to_focus: None,
            updated: false,
            frames: Vec::new(),
            others: Vec::new(),
        }
    }

    /// Where to read the pointer from when a window is inserted. Without one, a new
    /// window splits the last window in layout order when no window of the tree is
    /// active, and takes the second half.
    pub fn set_pointer(&mut self, source: PointerSource) {
        self.pointer = Pointer(source);
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    /// Whether the app's windows may be placed.
    pub fn in_scope(&self, world: &World, pid: Pid) -> bool {
        world.app(pid).is_some_and(|a| self.scope.contains(&a.info))
    }

    /// MeguriWM asked the platform to focus `id` (for a command, a drag or the
    /// pointer). Until its focus is seen, a switch may hide its workspace; its focus
    /// then shows nothing back. The focus of the pointer and the keys asked for just
    /// before a switch would otherwise bring the old workspace back for a moment.
    pub fn focus_asked(&mut self, id: WindowId) {
        self.asked.retain(|&a| a != id);
        self.asked.push(id);
        // At most a couple are under way; the oldest can only be stale.
        if self.asked.len() > 4 {
            self.asked.remove(0);
        }
    }

    /// Focusing `id` failed: its focus is not coming.
    pub fn focus_failed(&mut self, id: WindowId) {
        self.asked.retain(|&a| a != id);
    }

    pub fn is_tiled(&self, id: WindowId) -> bool {
        self.placed.contains_key(&id)
    }

    /// Whether `id` left its workspace without closing (minimized, its app hidden, on
    /// another Space): it joins it again when it comes back.
    pub fn is_away(&self, id: WindowId) -> bool {
        self.away.contains_key(&id)
    }

    /// The workspace `id` left without closing, if it is away ([`Tiling::is_away`]).
    pub fn away_from(&self, id: WindowId) -> Option<Workspace> {
        self.away.get(&id).copied()
    }

    /// The windows away from their workspace, and the workspace of each.
    pub fn away(&self) -> impl Iterator<Item = (WindowId, Workspace)> + '_ {
        self.away.iter().map(|(&id, &ws)| (id, ws))
    }

    /// Whether `id` is pinned ([`Command::Pin`]).
    pub fn is_pinned(&self, id: WindowId) -> bool {
        self.pinned.contains(&id)
    }

    /// The pinned windows.
    pub fn pinned(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.pinned.iter().copied()
    }

    /// The floating windows in scope, pinned ones included.
    pub fn floating(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.floating.keys().copied()
    }

    /// Whether the last update parked `id`: its workspace is hidden.
    pub fn is_parked(&self, id: WindowId) -> bool {
        self.parked.contains(&id)
    }

    /// The workspace a window in scope belongs to (tiled or floating).
    pub fn workspace_of(&self, id: WindowId) -> Option<Workspace> {
        self.placed
            .get(&id)
            .or_else(|| self.floating.get(&id))
            .copied()
    }

    /// The number of the workspace `monitor` shows.
    pub fn shown(&self, monitor: Monitor) -> Option<u8> {
        self.shown.get(&monitor).copied()
    }

    /// The special workspace open on `monitor`, if any.
    pub fn open_special(&self, monitor: Monitor) -> Option<Special> {
        self.special.get(&monitor).copied()
    }

    /// The display `ws` is on, if it exists.
    pub fn monitor_of(&self, ws: Workspace) -> Option<Monitor> {
        self.homes.get(&ws).copied()
    }

    /// The focused display.
    pub fn focused_monitor(&self) -> Option<Monitor> {
        self.focused
    }

    /// The displays laid out on at the last update, in the order of the displays.
    pub fn monitors(&self) -> impl ExactSizeIterator<Item = Monitor> + '_ {
        self.laid.iter().map(|s| s.display.monitor)
    }

    /// The workspaces that exist, as Hyprland's (every one shown, open, or with
    /// windows), and the display each is on: numbered ones first, by number.
    pub fn workspaces(&self) -> impl Iterator<Item = (Workspace, Monitor)> + '_ {
        self.homes.iter().map(|(&ws, &m)| (ws, m))
    }

    /// The window of `ws` focused or moved there last, which is focused when it is
    /// shown.
    pub fn recent(&self, ws: Workspace) -> Option<WindowId> {
        self.recent.get(&ws).copied()
    }

    /// The workspace of `monitor` that has the focus: its special workspace if one
    /// is open, else the numbered one it shows.
    pub fn active_on(&self, monitor: Monitor) -> Option<Workspace> {
        self.active(monitor)
    }

    /// Whether `id` is in a special workspace.
    pub fn in_special(&self, id: WindowId) -> bool {
        self.workspace_of(id)
            .is_some_and(|ws| ws.as_special().is_some())
    }

    /// Whether `id` is under the special workspace open on its display: a window of
    /// the numbered workspace shown there, not pinned. The pointer does not focus it,
    /// as Hyprland's hit test passes over it, unless [`SpecialSettings::fallthrough`].
    pub fn under_special(&self, id: WindowId) -> bool {
        !self.specials.fallthrough
            && !self.pinned.contains(&id)
            && self.workspace_of(id).is_some_and(|ws| {
                ws.as_special().is_none()
                    && self
                        .monitor_of(ws)
                        .is_some_and(|m| self.open_special(m).is_some())
            })
    }

    /// The windows of the special workspace `ws`, tiles in layout order, then its
    /// floating windows, then the pinned windows of its display: the order to raise
    /// them in as it opens, so it shows over the numbered workspace and the pinned
    /// windows over it.
    pub fn special_windows(&self, ws: Workspace) -> Vec<WindowId> {
        let mut out: Vec<WindowId> = self
            .trees
            .get(&ws)
            .map(|t| t.dwindle.windows())
            .unwrap_or_default();
        out.extend(
            self.floating
                .iter()
                .filter(|&(id, &w)| w == ws && !self.pinned.contains(id))
                .map(|(&id, _)| id),
        );
        let home = self.monitor_of(ws);
        out.extend(
            self.floating
                .iter()
                .filter(|&(id, &w)| {
                    self.pinned.contains(id) && home.is_some() && self.monitor_of(w) == home
                })
                .map(|(&id, _)| id),
        );
        out
    }

    /// The numbered workspace `monitor` shows.
    fn numbered(&self, monitor: Monitor) -> Option<Workspace> {
        self.shown(monitor).map(Workspace::numbered)
    }

    /// The workspace of `monitor` that has the focus, as Hyprland's focused
    /// workspace: its special workspace if one is open, else the numbered one it
    /// shows.
    fn active(&self, monitor: Monitor) -> Option<Workspace> {
        match self.open_special(monitor) {
            Some(s) => Some(Workspace::special(s)),
            None => self.numbered(monitor),
        }
    }

    /// Whether `ws` is on screen: the numbered workspace its display shows, or the
    /// special one open there.
    fn is_shown(&self, ws: Workspace) -> bool {
        let Some(m) = self.monitor_of(ws) else {
            return false;
        };
        match ws {
            Workspace::Number(n) => self.shown(m) == Some(n),
            Workspace::Special(s) => self.open_special(m) == Some(s),
        }
    }

    /// What the displays came to show since the last call, in order.
    pub fn take_switches(&mut self) -> Vec<Switch> {
        std::mem::take(&mut self.switches)
    }

    /// The numbered workspaces shown in place of others since the last call, in
    /// order.
    pub fn take_shifts(&mut self) -> Vec<Shift> {
        std::mem::take(&mut self.shifts)
    }

    /// The windows in scope of `ws`, tiled and floating.
    pub fn windows_of(&self, ws: Workspace) -> impl Iterator<Item = WindowId> + '_ {
        self.placed
            .iter()
            .chain(&self.floating)
            .filter(move |(_, w)| **w == ws)
            .map(|(id, _)| *id)
    }

    /// The numbers of the numbered workspaces on `monitor` that exist, as Hyprland's
    /// do: the one shown, and those with windows.
    pub fn existing(&self, monitor: Monitor) -> impl Iterator<Item = u8> + '_ {
        self.placed
            .values()
            .chain(self.floating.values())
            .filter(move |&&w| self.monitor_of(w) == Some(monitor))
            .filter_map(|w| w.number())
            .chain(self.shown(monitor))
    }

    /// What workspace rules are matched against for `ws`.
    pub fn facts(&self, ws: Workspace) -> Facts<'_> {
        Facts {
            monitor: self.monitor_of(ws),
            screens: Screens {
                displays: &self.laid,
                focused: self.focused,
            },
            id: ws,
            tiled: self.placed.values().filter(|&&w| w == ws).count(),
            floating: self.floating.values().filter(|&&w| w == ws).count(),
            pinned: self
                .floating
                .iter()
                .filter(|&(id, &w)| w == ws && self.pinned.contains(id))
                .count(),
        }
    }

    /// The targets computed by the last [`Tiling::update`].
    pub fn targets(&self) -> &[Target] {
        &self.targets
    }

    /// What to save of the workspaces ([`crate::session`]): the workspace each
    /// display shows, the display each workspace is on, and the workspace, the tree
    /// and the user's choice of tiling or floating of every window in scope, as
    /// [`Tiling::resume`] takes them up. Windows of the session taken up that were
    /// not seen yet stay in it while their app runs, and so do the shapes of the
    /// trees still being rebuilt.
    pub fn session(&self, world: &World) -> Session {
        let mut session = Session {
            shown: self.shown.iter().map(|(&m, &n)| (m, n)).collect(),
            special: self.special.iter().map(|(&m, &s)| (m, s)).collect(),
            remembered: self.remembered.iter().map(|(&m, &n)| (m, n)).collect(),
            homes: self.homes.iter().map(|(&ws, &m)| (ws, m)).collect(),
            returns: self.returns.iter().map(|(&ws, &m)| (ws, m)).collect(),
            ..Session::default()
        };
        // A tile carried by a move is saved in its tree as it was before.
        let lifted = self
            .lifted
            .as_ref()
            .filter(|(id, _, _)| self.carried_tile() == Some(*id));
        let joined = self.placed.iter().chain(&self.floating).chain(&self.away);
        for (&id, &workspace) in joined {
            let Some(w) = world.window(id) else {
                continue;
            };
            let workspace = match lifted {
                Some(&(lifted, home, _)) if lifted == id => home,
                _ => workspace,
            };
            let choice = if self.floated.contains(&id) {
                Some(Choice::Floated)
            } else if self.tiled.contains(&id) {
                Some(Choice::Tiled)
            } else {
                None
            };
            session.windows.push(SavedWindow {
                id,
                pid: w.pid,
                workspace,
                choice,
                restore: self.restore.get(&id).map(|r| r.frame),
                pinned: self.pinned.contains(&id),
                float: self.float_sizes.get(&id).copied(),
            });
        }
        session.windows.extend(
            self.saved
                .values()
                .filter(|w| world.app(w.pid).is_some() && world.window(w.id).is_none()),
        );
        // As the windows, the ones of the session taken up not seen yet stay.
        let pending = |id: &WindowId| {
            self.saved
                .get(id)
                .is_some_and(|w| world.app(w.pid).is_some())
        };
        session.recent = self
            .recent
            .iter()
            .filter(|(_, id)| world.window(**id).is_some() || pending(id))
            .map(|(&ws, &id)| (ws, id))
            .collect();
        let lifted = lifted.map(|(_, ws, shape)| (*ws, shape));
        for (ws, tree) in &self.trees {
            let shape = match lifted {
                Some((home, shape)) if home == *ws => Some(shape.clone()),
                _ => self
                    .shapes
                    .get(ws)
                    .cloned()
                    .or_else(|| tree.dwindle.shape()),
            };
            if let Some(shape) = shape {
                session.trees.push((*ws, shape));
            }
        }
        for (ws, shape) in self
            .shapes
            .iter()
            .chain(lifted.as_ref().map(|(w, s)| (w, *s)))
        {
            if !self.trees.contains_key(ws) {
                session.trees.push((*ws, shape.clone()));
            }
        }
        session
    }

    /// Takes up a session saved by [`Tiling::session`], before the first update:
    /// each display shows the workspace it showed, each workspace is on the display
    /// it was on (one whose display is not there goes to another, and back once it
    /// is), and each window rejoins its workspace as it is seen (if its window
    /// number still belongs to the same process), where the tree had it, floating or
    /// tiled as the user chose. A floating window still in its corner goes back where
    /// it was when its workspace is shown.
    pub fn resume(&mut self, session: Session) {
        self.shown.extend(session.shown);
        // As if they had windows at the last update: one whose windows are all gone
        // closes (`close_emptied`).
        self.filled.extend(
            session
                .special
                .iter()
                .map(|&(_, s)| (Workspace::special(s), None)),
        );
        self.special.extend(session.special);
        self.remembered.extend(session.remembered);
        self.homes.extend(session.homes);
        self.returns.extend(session.returns);
        self.recent.extend(session.recent);
        self.saved = session.windows.into_iter().map(|w| (w.id, w)).collect();
        self.shapes = session.trees.into_iter().collect();
    }

    /// Hands the windows of the session taken up that are now seen to their
    /// workspace, as windows that left it without closing ([`Tiling::arriving`]).
    fn take_up_saved(&mut self, world: &World) {
        let seen: Vec<WindowId> = self
            .saved
            .keys()
            .copied()
            .filter(|id| world.window(*id).is_some())
            .collect();
        for id in seen {
            let (Some(saved), Some(w)) = (self.saved.remove(&id), world.window(id)) else {
                continue;
            };
            if saved.pid != w.pid
                || self.placed.contains_key(&id)
                || self.floating.contains_key(&id)
            {
                continue;
            }
            self.away.insert(id, saved.workspace);
            match saved.choice {
                Some(Choice::Floated) => {
                    self.floated.insert(id);
                }
                Some(Choice::Tiled) => {
                    self.tiled.insert(id);
                }
                None => {}
            }
            if saved.pinned {
                self.pinned.insert(id);
            }
            if let Some(size) = saved.float {
                self.float_sizes.insert(id, size);
            }
            if let Some(frame) = saved.restore
                && hidden(w.frame, world.displays())
            {
                self.restore.insert(
                    id,
                    Restore {
                        frame,
                        seen_parked: false,
                        given: false,
                    },
                );
            }
        }
    }

    /// Rebuilds the trees of the session taken up: each holds its windows inserted
    /// so far where its shape has them. A tree that holds a window its shape does
    /// not have stops being rebuilt as it is.
    fn reshape(&mut self) {
        let (trees, placed) = (&mut self.trees, &self.placed);
        self.shapes.retain(|ws, shape| {
            let Some(tree) = trees.get_mut(ws) else {
                return true;
            };
            if tree.dwindle.windows().iter().any(|&w| !shape.contains(w)) {
                return false;
            }
            let here = |w: WindowId| placed.get(&w) == Some(ws);
            tree.dwindle = Dwindle::from_shape(shape, here);
            !shape.windows().into_iter().all(here)
        });
    }

    /// The user changed the tree of `ws`: it stops being rebuilt.
    fn settle(&mut self, ws: Option<Workspace>) {
        if let Some(ws) = ws {
            self.shapes.remove(&ws);
        }
    }

    fn wants_tile(&self, world: &World, id: WindowId) -> bool {
        // A tile carried by a move floats until it is let go.
        if self.carried_tile() == Some(id) {
            return false;
        }
        let Some(w) = world.window(id) else {
            return false;
        };
        if !self.in_scope(world, w.pid) {
            return false;
        }
        match world.manage(id) {
            Some(Manage::Tile) => !self.floated.contains(&id),
            Some(Manage::Float(_)) => self.tiled.contains(&id),
            _ => false,
        }
    }

    /// A window in scope that is managed but not tiled.
    fn wants_float(&self, world: &World, id: WindowId) -> bool {
        world
            .window(id)
            .is_some_and(|w| self.in_scope(world, w.pid))
            && matches!(world.manage(id), Some(Manage::Tile | Manage::Float(_)))
            && !self.wants_tile(world, id)
    }

    /// The display laid out that a window at `frame` is on ([`display_at`]).
    fn monitor_at(&self, world: &World, frame: Rect) -> Option<Monitor> {
        let d = display_at(world.displays(), frame)?;
        self.area_of(world, d.monitor).map(|_| d.monitor)
    }

    /// The display laid out that holds `at`, else the closest one, as Hyprland's
    /// `closestTo`.
    fn monitor_near(&self, world: &World, at: Point) -> Option<Monitor> {
        let surfaces: Vec<&Display> = self.surfaces(world.displays()).map(|(d, _)| d).collect();
        monitor_near(&surfaces, at)
    }

    /// The display of `monitor`, if it is connected.
    fn display(world: &World, monitor: Monitor) -> Option<&Display> {
        world.displays().iter().find(|d| d.monitor == monitor)
    }

    /// The top-left corner of `monitor`, which frames kept on it are counted from.
    fn origin(world: &World, monitor: Monitor) -> Option<Point> {
        Self::display(world, monitor).map(|d| d.bounds.origin)
    }

    /// The displays laid out on, in the order of the displays, with the rectangle
    /// tiles go in: every display, or with an area, only the one that holds its
    /// centre (windows on the others are left alone).
    fn surfaces<'a>(
        &self,
        displays: &'a [Display],
    ) -> impl Iterator<Item = (&'a Display, Rect)> + Clone + use<'a> {
        let area = self.settings.area;
        displays.iter().filter_map(move |d| {
            let area = match area {
                Some(a) if d.bounds.contains(a.center()) => a,
                Some(_) => return None,
                None => d.visible,
            };
            Some((d, area))
        })
    }

    /// The workspace a window that just appeared on `frame` joins: the one it left
    /// without closing, else the one with the focus on the focused display (the
    /// special workspace open, if any, as Hyprland opens a window there). A window
    /// seen at the first update was open before MeguriWM started: it joins the one
    /// with the focus on its own display.
    ///
    /// A window just mapped goes to the workspace its rules give it, which is shown
    /// unless the rule has it open quietly (` silent`), as in Hyprland.
    fn arriving(&mut self, world: &World, id: WindowId, frame: Rect) -> Option<Workspace> {
        let here = self.monitor_at(world, frame)?;
        if let Some(ws) = self.away.remove(&id) {
            if self.monitor_of(ws).is_none() {
                self.homes.insert(ws, here);
            }
            return Some(ws);
        }
        let monitor = match self.focused {
            Some(m) if self.updated && self.area_of(world, m).is_some() => m,
            _ => here,
        };
        let active = self.active(monitor)?;
        let ruled = self
            .arrivals
            .get(&id)
            .and_then(|a| a.workspace)
            .and_then(|(to, silent)| Some((self.resolve(world, monitor, to)?, silent)));
        let Some((ws, silent)) = ruled else {
            return Some(active);
        };
        if ws == active {
            return Some(ws);
        }
        let home = self.home_for(world, ws, monitor);
        // A numbered workspace opens quietly under a special one open, as in
        // Hyprland. Windows open before MeguriWM started switch nothing.
        let forced = ws.as_special().is_none() && self.open_special(home).is_some();
        let front = world
            .window(id)
            .is_some_and(|w| world.frontmost() == Some(w.pid));
        if !self.updated {
            return Some(ws);
        }
        if silent || forced {
            // macOS focuses a window of the app in front as it opens; not one of an
            // app behind, which the user may switch to later.
            if front {
                let back = self
                    .last_focus
                    .filter(|&b| self.workspace_of(b).is_some() && world.window(b).is_some())
                    .or_else(|| self.preferred(world, active));
                self.quiet.insert(id, back);
            }
        } else {
            self.switch_to(world, ws, monitor);
            if !front {
                self.to_focus = Some(id);
            }
        }
        Some(ws)
    }

    /// The display `ws` is on, making it on `fallback` if it does not exist yet
    /// (or on the display a rule binds it to, as Hyprland makes it).
    fn home_for(&mut self, world: &World, ws: Workspace, fallback: Monitor) -> Monitor {
        if let Some(m) = self.monitor_of(ws) {
            return m;
        }
        let m = self.bound_monitor(world, ws).unwrap_or(fallback);
        self.homes.insert(ws, m);
        m
    }

    /// The display laid out a rule binds `ws` to, if it is connected.
    fn bound_monitor(&self, world: &World, ws: Workspace) -> Option<Monitor> {
        self.bindings
            .iter()
            .filter(|b| b.workspace == ws)
            .find_map(|b| self.monitor_named(world, b.monitor))
    }

    /// The display laid out a selector names on its own (not from another one).
    fn monitor_named(&self, world: &World, selector: MonitorRef) -> Option<Monitor> {
        let surfaces: Vec<&Display> = self.surfaces(world.displays()).map(|(d, _)| d).collect();
        monitor_named(&surfaces, selector)
    }

    /// The display laid out `selector` names, counted from `from` where it says so.
    fn resolve_monitor(
        &self,
        world: &World,
        from: Monitor,
        selector: MonitorRef,
    ) -> Option<Monitor> {
        let surfaces: Vec<&Display> = self.surfaces(world.displays()).map(|(d, _)| d).collect();
        match selector {
            MonitorRef::Current => Some(from),
            // From the display even if it is not laid out.
            MonitorRef::Direction(dir) => {
                monitor_toward(Self::display(world, from)?, dir, &surfaces)
            }
            _ => resolve_monitor(&surfaces, Some(from), selector),
        }
    }

    /// Brings the workspaces in line with the displays laid out, as Hyprland does as
    /// monitors come and go. Displays are matched by their UUID.
    ///
    /// - The workspaces of a display gone (or, taking up a session, of one not
    ///   there) go to the first display, hidden, and remember it to go back to; the
    ///   one it showed is remembered too. Floating windows of those it showed go back
    ///   where they were on it once shown again ([`Tiling::anchors`]). The focus goes
    ///   to the first display if it was on that one.
    /// - A display that comes gets back its workspaces, and shows the one it showed
    ///   again if that is still there; the workspaces a rule binds to it come to it.
    /// - A display that shows nothing yet shows the workspace a rule makes its
    ///   default, else the lowest number free (that no rule binds to another
    ///   display).
    fn sync_monitors(&mut self, world: &World) {
        let laid = self.surfaces(world.displays()).map(|(d, _)| d);
        // The displays first seen show their first workspace as they start, which
        // is no switch.
        let starting = self.laid.is_empty();
        let same = laid.clone().map(|d| d.monitor).eq(self.monitors());
        // Copied only as they change (moved, renamed, another Space shown).
        if !laid.clone().eq(self.laid.iter().map(|s| &s.display)) {
            self.laid = laid.cloned().map(Screen::new).collect();
        }
        if same && !self.rebind {
            return;
        }
        let now: Vec<Monitor> = self.monitors().collect();
        self.rebind = false;
        let Some(&backup) = now.first() else {
            return;
        };
        let before = self.homes.clone();
        // Displays gone: what they showed is remembered, and their workspaces move
        // to the first display, hidden.
        let gone: Vec<Monitor> = self
            .shown
            .keys()
            .chain(self.special.keys())
            .chain(self.homes.values())
            .copied()
            .filter(|m| !now.contains(m))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        for m in gone {
            if let Some(n) = self.shown.remove(&m) {
                self.remembered.insert(m, n);
                self.keep_floats_anchored(Workspace::numbered(n));
            }
            if let Some(s) = self.special.remove(&m) {
                self.filled.remove(&Workspace::special(s));
                self.switches.push(Switch::Closed(m, Workspace::special(s)));
            }
            let evacuated: Vec<Workspace> = self
                .homes
                .iter()
                .filter(|&(_, &h)| h == m)
                .map(|(&ws, _)| ws)
                .collect();
            for ws in evacuated {
                self.returns.entry(ws).or_insert(m);
                self.homes.insert(ws, backup);
            }
        }
        if self.focused.is_none_or(|f| !now.contains(&f)) {
            self.focused = Some(backup);
        }
        // Displays here: back come their workspaces, and what they showed.
        for &m in &now {
            let back: Vec<Workspace> = self
                .returns
                .iter()
                .filter(|&(_, &r)| r == m)
                .map(|(&ws, _)| ws)
                .collect();
            for ws in back {
                self.returns.remove(&ws);
                if self.monitor_of(ws).is_some() {
                    self.move_workspace(world, ws, m, false);
                }
            }
            if let Some(n) = self.remembered.remove(&m) {
                let ws = Workspace::numbered(n);
                if self.monitor_of(ws).is_some() {
                    self.move_workspace(world, ws, m, false);
                    self.show_on(ws, m, false);
                }
            }
            let bound: Vec<Workspace> = self
                .bindings
                .iter()
                .filter(|b| self.monitor_named(world, b.monitor) == Some(m))
                .map(|b| b.workspace)
                // Not a special one, which opens on the focused display wherever it
                // is bound, as Hyprland's `ensureWorkspacesOnAssignedMonitors` skips
                // them.
                .filter(|ws| ws.number().is_some() && self.monitor_of(*ws).is_some_and(|h| h != m))
                .collect();
            for ws in bound {
                self.move_workspace(world, ws, m, false);
            }
        }
        for &m in &now {
            if self.shown(m).is_some_and(|n| {
                self.monitor_of(Workspace::numbered(n))
                    .is_none_or(|h| h == m)
            }) {
                self.homes.insert(Workspace::numbered(self.shown[&m]), m);
                continue;
            }
            let n = self.default_for(world, m);
            self.homes.insert(Workspace::numbered(n), m);
            self.shown.insert(m, n);
            if !starting {
                self.switches.push(Switch::Shown(m, Workspace::numbered(n)));
            }
        }
        for (&m, &s) in &self.special {
            self.homes.insert(Workspace::special(s), m);
        }
        if !starting {
            self.anchor_floats(world, &before);
        }
    }

    /// Puts the floating windows shown on the displays still here back where they
    /// were on them: as displays come and go, macOS moves windows, and AppKit puts
    /// a window back where it last was on a display, even in a corner it was
    /// parked in. Not those of workspaces that changed display, which went along.
    fn anchor_floats(&mut self, world: &World, before: &BTreeMap<Workspace, Monitor>) {
        let floats: Vec<(WindowId, Monitor)> = self
            .floating
            .iter()
            .filter_map(|(&id, &ws)| {
                let m = self.monitor_of(ws)?;
                (before.get(&ws) == Some(&m) && (self.is_shown(ws) || self.pinned.contains(&id)))
                    .then_some((id, m))
            })
            .collect();
        for (id, m) in floats {
            if let (Some(&anchor), Some(o)) = (self.anchors.get(&id), Self::origin(world, m)) {
                self.resized.insert(
                    id,
                    Resized {
                        frame: anchor.offset(o.x, o.y),
                        seen_origin: false,
                        seen_frame: false,
                    },
                );
            }
        }
    }

    /// The workspace `monitor` shows first: the one a rule makes its default if no
    /// other display shows it, else the lowest number free, as Hyprland's.
    fn default_for(&self, world: &World, monitor: Monitor) -> u8 {
        let ruled = self.bindings.iter().find_map(|b| {
            let n = b.workspace.number()?;
            let free = !self.shown.iter().any(|(&o, &s)| o != monitor && s == n);
            (b.default && free && self.monitor_named(world, b.monitor) == Some(monitor))
                .then_some(n)
        });
        ruled.unwrap_or_else(|| self.free_number(world, monitor, None))
    }

    /// The lowest number of a workspace that does not exist, skipping those a rule
    /// binds to another display (as Hyprland's). Hyprland makes one past the last
    /// if all exist; with no more than [`workspace::COUNT`], the lowest that no
    /// display shows (bound elsewhere only if no other is left), which `monitor`
    /// takes from the display it is on. Never `except`.
    fn free_number(&self, world: &World, monitor: Monitor, except: Option<Workspace>) -> u8 {
        let numbers = (1..=workspace::COUNT).filter(|&n| except != Some(Workspace::numbered(n)));
        let ours = |n: u8| {
            self.bound_monitor(world, Workspace::numbered(n))
                .is_none_or(|b| b == monitor)
        };
        let hidden = |n: u8| !self.shown.values().any(|&s| s == n);
        numbers
            .clone()
            .find(|&n| self.monitor_of(Workspace::numbered(n)).is_none() && ours(n))
            .or_else(|| numbers.clone().find(|&n| hidden(n) && ours(n)))
            .or_else(|| numbers.clone().find(|&n| hidden(n)))
            .unwrap_or(workspace::COUNT)
    }

    /// Floating windows of `ws`, shown on a display going away, go back where they
    /// were on it when `ws` is shown again: macOS moves them as the display goes.
    fn keep_floats_anchored(&mut self, ws: Workspace) {
        let floats: Vec<WindowId> = self
            .floating
            .iter()
            .filter(|&(id, &w)| w == ws && !self.pinned.contains(id))
            .map(|(&id, _)| id)
            .collect();
        for id in floats {
            if let Some(&frame) = self.anchors.get(&id) {
                self.restore.insert(
                    id,
                    Restore {
                        frame,
                        seen_parked: false,
                        given: true,
                    },
                );
            }
        }
    }

    /// Moves `ws` to `to`, as Hyprland's `moveWorkspaceToMonitor`. If its display
    /// showed it, another workspace of that display shows in its place, else a new
    /// one with the lowest number free, so a display never shows nothing; pinned
    /// windows stay there. With `show`, `to` shows it if it was shown. Floating
    /// windows shown with it keep their place on the display, as Hyprland moves
    /// them by the difference of the displays' origins; those of a hidden one go
    /// back there once shown ([`Restore`]). Returns whether it was shown and still
    /// is.
    fn move_workspace(&mut self, world: &World, ws: Workspace, to: Monitor, show: bool) -> bool {
        let Some(from) = self.monitor_of(ws) else {
            self.homes.insert(ws, to);
            return false;
        };
        if from == to {
            return self.is_shown(ws);
        }
        let shown = self.is_shown(ws);
        match ws {
            Workspace::Number(_) if shown => {
                let instead = self
                    .homes
                    .iter()
                    .filter(|&(&w, &h)| h == from && w != ws && w.number().is_some())
                    .map(|(&w, _)| w)
                    .next()
                    .unwrap_or_else(|| {
                        Workspace::numbered(self.free_number(world, from, Some(ws)))
                    });
                self.homes.insert(instead, from);
                self.show_on(instead, from, false);
            }
            Workspace::Special(_) if shown => {
                self.special.remove(&from);
                self.switches.push(Switch::Closed(from, ws));
            }
            _ => {}
        }
        self.homes.insert(ws, to);
        if shown && show {
            self.shift_floats(world, ws, from, to);
        } else if shown {
            self.keep_floats_in_place(world, ws, from);
        }
        if shown && show {
            match ws {
                Workspace::Number(_) => self.show_on(ws, to, false),
                Workspace::Special(s) => {
                    if let Some(old) = self.open_special(to) {
                        self.hide_special(to, old);
                    }
                    self.special.insert(to, s);
                    self.switches.push(Switch::Shown(to, ws));
                }
            }
            return true;
        }
        false
    }

    /// Floating windows of `ws`, shown on display `from` and now hidden on another,
    /// go back to the same place on that one when shown there, as Hyprland moves
    /// them by the difference of the displays' origins: measured here from `from`,
    /// where they still are.
    fn keep_floats_in_place(&mut self, world: &World, ws: Workspace, from: Monitor) {
        let Some(o) = Self::origin(world, from) else {
            return;
        };
        let floats: Vec<(WindowId, Rect)> = self
            .floating
            .iter()
            .filter(|&(id, &w)| {
                w == ws && !self.pinned.contains(id) && self.carrying() != Some(*id)
            })
            .filter_map(|(&id, _)| {
                let w = world.window(id)?;
                Some((id, self.resized.get(&id).map_or(w.frame, |r| r.frame)))
            })
            .collect();
        for (id, frame) in floats {
            self.resized.remove(&id);
            self.restore.insert(
                id,
                Restore {
                    frame: frame.offset(-o.x, -o.y),
                    seen_parked: false,
                    given: true,
                },
            );
        }
    }

    /// Floating windows of `ws` keep their place as it moves from display `from` to
    /// `to`, within the visible frame of `to`.
    fn shift_floats(&mut self, world: &World, ws: Workspace, from: Monitor, to: Monitor) {
        let (Some(a), Some(b)) = (Self::display(world, from), Self::display(world, to)) else {
            return;
        };
        let (a, b, visible) = (a.bounds.origin, b.bounds.origin, b.visible);
        let floats: Vec<WindowId> = self
            .floating
            .iter()
            .filter(|&(id, &w)| w == ws && !self.pinned.contains(id))
            .map(|(&id, _)| id)
            .collect();
        for id in floats {
            if self.carrying() == Some(id) {
                continue;
            }
            let Some(w) = world.window(id) else {
                continue;
            };
            let from = self.resized.get(&id).map_or(w.frame, |r| r.frame);
            let frame = Rect::new(
                from.origin.x - a.x + b.x,
                from.origin.y - a.y + b.y,
                from.size.width,
                from.size.height,
            );
            self.resize_floating(id, kept_in(frame, visible));
        }
    }

    /// Changes how special workspaces behave.
    pub fn set_special(&mut self, settings: SpecialSettings) {
        self.specials = settings;
    }

    /// Changes how workspaces and the focus behave across displays.
    pub fn set_monitors(&mut self, settings: MonitorSettings) {
        self.monitor_settings = settings;
    }

    pub fn monitor_settings(&self) -> MonitorSettings {
        self.monitor_settings
    }

    /// Changes the workspace rules that bind workspaces to displays. As Hyprland
    /// does when its config is read again, the workspaces bound go to their display
    /// at the next update.
    pub fn set_bindings(&mut self, bindings: Vec<Binding>) {
        self.bindings = bindings;
        self.rebind = true;
    }

    /// Where the pointer should go since the last call, as Hyprland moves it when
    /// the focus goes somewhere by a key: global top-left points. A window's is the
    /// centre of its target from the last update (else of its frame).
    pub fn take_warp(&mut self, world: &World) -> Option<Point> {
        match self.warp.take()? {
            Warp::At(at) => Some(at),
            Warp::Window(id) => {
                let frame = self.frame_of(world, id);
                (frame.size.width > 0.0).then(|| frame.center())
            }
        }
    }

    /// The pointer went to `at`: the display it is on becomes the focused one, as
    /// Hyprland's `misc.mouse_move_focuses_monitor` has it. Returns whether it
    /// changed.
    pub fn pointer_moved(&mut self, world: &World, at: Point) -> bool {
        if !self.monitor_settings.mouse_focuses {
            return false;
        }
        let Some(m) = self
            .surfaces(world.displays())
            .find(|(d, _)| d.bounds.contains(at))
            .map(|(d, _)| d.monitor)
        else {
            return false;
        };
        if self.focused == Some(m) {
            return false;
        }
        self.focused = Some(m);
        true
    }

    /// Moves the pointer onto `id` (where its target puts it), unless
    /// [`MonitorSettings::no_warps`] (which `force` overrides).
    fn warp_to_window(&mut self, id: WindowId, force: bool) {
        if self.monitor_settings.no_warps && !force {
            return;
        }
        self.warp = Some(Warp::Window(id));
    }

    /// Moves the pointer to the middle of `monitor`, unless
    /// [`MonitorSettings::no_warps`].
    fn warp_to_monitor(&mut self, world: &World, monitor: Monitor) {
        if self.monitor_settings.no_warps {
            return;
        }
        if let Some(d) = Self::display(world, monitor) {
            self.warp = Some(Warp::At(d.bounds.center()));
        }
    }

    /// Changes the gaps and the rules for them; the next update lays out with them.
    pub fn set_gaps(&mut self, gaps: Gaps, rules: Vec<GapRule>) {
        self.settings.gaps = gaps;
        self.settings.rules = rules;
    }

    /// Changes the window rules. Like Hyprland's static effects, they apply to the
    /// windows MeguriWM comes to manage from now on; the dynamic ones to every
    /// window, as they are asked ([`Tiling::no_shadow`]).
    pub fn set_window_rules(&mut self, rules: Vec<WindowRule>) {
        self.rules = rules;
    }

    /// Changes the workspace rules that say whether windows go without their shadow.
    pub fn set_shadow_rules(&mut self, rules: Vec<ShadowRule>) {
        self.shadow_rules = rules;
    }

    /// Whether the rules take the shadow of `id`, a window in scope, away now: the
    /// `no_shadow` of the window rules matching it, else of the workspace rules
    /// matching its workspace, as Hyprland ranks a window rule above a workspace
    /// rule. `focused` is the window that has the focus. False for a window in no
    /// workspace.
    pub fn no_shadow(&self, world: &World, id: WindowId, focused: Option<WindowId>) -> bool {
        let dynamic = self.rules.iter().any(|r| !r.dynamics.is_empty());
        let Some(ws) = self
            .workspace_of(id)
            .filter(|_| dynamic || !self.shadow_rules.is_empty())
        else {
            return false;
        };
        let facts = self.facts(ws);
        if let Some((w, app)) = world
            .window(id)
            .and_then(|w| Some((w, world.app(w.pid)?)))
            .filter(|_| dynamic)
        {
            let title = w.title.as_deref().unwrap_or_default();
            let subject = Subject {
                class: class_of(&app.info),
                title,
                initial_title: self.mapped.get(&id).map_or(title, String::as_str),
                floating: self.floating.contains_key(&id),
                pinned: self.pinned.contains(&id),
                focused: focused == Some(id),
                workspace: Some(facts),
            };
            if let Some(b) = window_rule::no_shadow(&self.rules, &subject) {
                return b;
            }
        }
        rule::no_shadow(&self.shadow_rules, &facts)
    }

    /// The window the rules want focused: the one the focus was taken from by a
    /// window a rule opened quietly, or a window a rule opened in a workspace it
    /// switched to while its app was not in front (macOS focuses it otherwise).
    pub fn take_focus(&mut self) -> Option<WindowId> {
        self.to_focus.take()
    }

    /// Reads the static rules of the windows managed for the first time
    /// ([`Tiling::mapped`]): whether they float now, and what they do as they join
    /// a workspace ([`Tiling::arrivals`]). Not those of the session taken up, which
    /// go back to where they were.
    fn map_new(&mut self, world: &World) {
        self.mapped.retain(|id, _| world.window(*id).is_some());
        let placed = &self.placed;
        self.arrivals
            .retain(|id, _| world.window(*id).is_some() && !placed.contains_key(id));
        self.quiet.retain(|id, _| world.window(*id).is_some());
        let new: Vec<WindowId> = world
            .windows()
            .filter(|w| {
                !self.mapped.contains_key(&w.id)
                    && self.in_scope(world, w.pid)
                    && matches!(world.manage(w.id), Some(Manage::Tile | Manage::Float(_)))
            })
            .map(|w| w.id)
            .collect();
        for id in new {
            let title = world.window(id).and_then(|w| w.title.clone());
            self.mapped.insert(id, title.unwrap_or_default());
            if self.rules.is_empty()
                || self.placed.contains_key(&id)
                || self.floating.contains_key(&id)
                || self.away.contains_key(&id)
            {
                continue;
            }
            let (Some(w), Some(manage)) = (world.window(id), world.manage(id)) else {
                continue;
            };
            let Some(app) = world.app(w.pid) else {
                continue;
            };
            let floating = matches!(manage, Manage::Float(_));
            let title = w.title.as_deref().unwrap_or_default();
            let statics = window_rule::statics(
                &self.rules,
                &Subject {
                    class: class_of(&app.info),
                    title,
                    initial_title: title,
                    floating,
                    // Not yet, as in Hyprland, where a window is matched before it is
                    // focused.
                    pinned: false,
                    focused: false,
                    workspace: self
                        .monitor_at(world, w.frame)
                        .and_then(|m| self.active(m))
                        .map(|ws| self.facts(ws)),
                },
            );
            // Kept whether or not the window floats now, as Hyprland keeps it: a
            // window that floats as it opens may become one that tiles (an app that
            // turns its small window into a resizable one), and it floats still.
            match statics.float {
                Some(true) => {
                    self.floated.insert(id);
                }
                Some(false) => {
                    self.tiled.insert(id);
                }
                None => {}
            }
            if !statics.is_empty() {
                self.arrivals.insert(id, statics);
            }
        }
    }

    /// A window just mapped joined a workspace: a floating one is pinned and placed
    /// as its rules have it; a tile has nothing more to do.
    fn arrived(&mut self, world: &World, id: WindowId) {
        if !self.floating.contains_key(&id) {
            self.arrivals.remove(&id);
            return;
        }
        let Some(statics) = self.arrivals.get_mut(&id) else {
            return;
        };
        statics.workspace = None;
        if statics.pin.take() == Some(true) {
            self.pinned.insert(id);
        }
        self.place_arrived(world, id);
    }

    /// Places a floating window just mapped where its rules have it, once it has a
    /// size to place it by: an app may show a window tiny before it draws it.
    fn place_arrived(&mut self, world: &World, id: WindowId) {
        let (Some(w), Some(&ws)) = (world.window(id), self.floating.get(&id)) else {
            return;
        };
        if !floats_at(w.frame.size) {
            return;
        }
        let Some(statics) = self.arrivals.remove(&id) else {
            return;
        };
        let (Some(monitor), Some(home)) = (self.area_of_ws(world, ws), self.monitor_of(ws)) else {
            return;
        };
        let scene = Scene {
            monitor,
            window: w.frame,
            cursor: (self.pointer.0)(),
        };
        let Some(frame) = window_rule::placed(&statics, scene) else {
            return;
        };
        if self.is_shown(ws) || self.pinned.contains(&id) {
            self.resized.insert(
                id,
                Resized {
                    frame,
                    seen_origin: false,
                    seen_frame: false,
                },
            );
        } else if let Some(o) = Self::origin(world, home) {
            self.restore.insert(
                id,
                Restore {
                    frame: frame.offset(-o.x, -o.y),
                    seen_parked: false,
                    given: true,
                },
            );
        }
    }

    /// The gaps of `ws`, as the rules give them for the windows it has. Rules are
    /// matched every time, as Hyprland does, so a rule on the number of windows
    /// follows them.
    fn gaps_of(&self, ws: Workspace) -> Gaps {
        if self.settings.rules.is_empty() {
            return self.settings.gaps;
        }
        rule::gaps(&self.settings.rules, self.settings.gaps, &self.facts(ws))
    }

    /// Brings the trees in line with the world and returns the targets: the frame of
    /// every tiled window of a shown workspace, of every floating one coming back
    /// with its workspace, and the parked frame of every window of the other
    /// workspaces, on current Spaces. Windows that stopped being tileable (closed,
    /// minimized, hidden, floated) leave their tree; new ones are inserted by
    /// splitting the active window, or the one closest to the pointer, of the shown
    /// tree of their Space, and ones that left
    /// without closing into their own workspace's tree.
    pub fn update(&mut self, world: &World) -> &[Target] {
        self.floated.retain(|id| world.window(*id).is_some());
        self.tiled.retain(|id| world.window(*id).is_some());
        self.away.retain(|id, _| world.window(*id).is_some());
        self.sync_monitors(world);
        if !self.saved.is_empty() {
            self.take_up_saved(world);
        }
        self.map_new(world);
        self.note_float_sizes(world);
        let gone: Vec<WindowId> = self
            .placed
            .keys()
            .copied()
            .filter(|&id| !self.wants_tile(world, id))
            .collect();
        for id in gone {
            let Some(ws) = self.placed.remove(&id) else {
                continue;
            };
            if let Some(tree) = self.trees.get_mut(&ws) {
                tree.dwindle.remove(id);
            }
            // A tile floated stays in its workspace, and so does one that is away.
            if self.wants_float(world, id) {
                self.floating.insert(id, ws);
            } else if world.window(id).is_some() {
                self.away.insert(id, ws);
            }
        }
        // Floating windows tiled again keep their workspace until they are inserted.
        let stale: Vec<WindowId> = self
            .floating
            .keys()
            .copied()
            .filter(|&id| !self.wants_float(world, id) && !self.wants_tile(world, id))
            .collect();
        for id in stale {
            if let Some(ws) = self.floating.remove(&id)
                && world.window(id).is_some()
            {
                self.away.insert(id, ws);
            }
        }
        let focused = world.focused_window();
        let new: Vec<WindowId> = world
            .windows()
            .map(|w| w.id)
            .filter(|id| !self.placed.contains_key(id) && self.wants_tile(world, *id))
            .collect();
        // New windows split the active window. macOS focuses a window as it opens,
        // so when the focused window is one of them, the active window is the one
        // focused before (Hyprland focuses a new window after it is inserted).
        let active = match focused {
            Some(f) if new.contains(&f) => self.seen_focus,
            f => f,
        };
        // A new window joining a tree being rebuilt waits until the windows of its
        // shape are where it has them, then goes in as it would anyway.
        let mut strangers = Vec::new();
        for id in new {
            self.pinned.remove(&id);
            let ws = match self.floating.remove(&id) {
                Some(ws) => ws,
                None => {
                    let Some(frame) = world.window(id).map(|w| w.frame) else {
                        continue;
                    };
                    let Some(ws) = self.arriving(world, id, frame) else {
                        continue;
                    };
                    ws
                }
            };
            if self.shapes.get(&ws).is_some_and(|s| !s.contains(id)) {
                strangers.push((ws, id));
                continue;
            }
            self.insert(world, ws, id, active, None);
            self.arrived(world, id);
        }
        if !self.shapes.is_empty() {
            self.reshape();
        }
        for (ws, id) in strangers {
            self.shapes.remove(&ws);
            self.insert(world, ws, id, active, None);
            self.arrived(world, id);
        }
        let new: Vec<(WindowId, Rect)> = world
            .windows()
            .filter(|w| {
                !self.placed.contains_key(&w.id)
                    && !self.floating.contains_key(&w.id)
                    && self.wants_float(world, w.id)
            })
            .map(|w| (w.id, w.frame))
            .collect();
        let mut fresh = Vec::new();
        for (id, frame) in new {
            let away = self.away.contains_key(&id);
            if let Some(ws) = self.arriving(world, id, frame) {
                self.floating.insert(id, ws);
                self.arrived(world, id);
                if !away {
                    fresh.push(id);
                }
            }
        }
        self.follow_displays(world, &fresh);
        let waiting: Vec<WindowId> = self
            .arrivals
            .keys()
            .copied()
            .filter(|id| self.floating.contains_key(id))
            .collect();
        for id in waiting {
            self.place_arrived(world, id);
        }
        let (floating, away) = (&self.floating, &self.away);
        self.restore
            .retain(|id, _| floating.contains_key(id) || away.contains_key(id));
        // Only floating windows stay pinned, as in Hyprland: one tiled is unpinned.
        self.pinned
            .retain(|id| floating.contains_key(id) || away.contains_key(id));
        self.resized.retain(|id, _| floating.contains_key(id));
        // A window carried by a move that left (closed, minimized, out of scope)
        // ends the move.
        if self
            .carrying()
            .is_some_and(|id| !self.floating.contains_key(&id))
        {
            self.drag = None;
        }
        // Right after an app is activated, its focused window is the one it had when
        // last in front, until the app reports or MeguriWM reads the new one: a
        // click on another window of it (or a focus asked for one) would otherwise
        // show the workspace of the old one for a moment.
        let confirmed = world.focus_confirmed();
        if let Some(f) = focused
            && confirmed
            && let Some(mut ws) = self.workspace_of(f)
        {
            // A pinned window focused in a hidden workspace (it shows anyway) joins
            // the numbered one shown, as Hyprland's does, rather than showing its own.
            let pinned = self.pinned.contains(&f);
            if pinned
                && !self.is_shown(ws)
                && let Some(shown) = self.monitor_of(ws).and_then(|m| self.numbered(m))
            {
                ws = shown;
                self.floating.insert(f, ws);
            }
            self.recent.insert(ws, f);
            // The focus of a window asked for came: so did (or never will) that of
            // the ones asked for before it, which the focus thread carries out in
            // order, skipping all but the last waiting.
            let asked = self.asked.iter().position(|&a| a == f);
            if let Some(i) = asked {
                self.asked.drain(..=i);
            }
            // Focus moved there: the user switched to it (Cmd-Tab, the Dock), or its
            // app activated it. A carried window goes where it is let go instead. Not
            // a window MeguriWM asked to focus, whose workspace was hidden since
            // (the focus comes tens of milliseconds after it is asked for): the
            // switch that hid it focused another window after it. Nor another window
            // of the app of a window asked for, whose focus is still to come.
            let pid = |id| world.window(id).map(|w| w.pid);
            let pending = asked.is_some() || self.asked.iter().any(|&a| pid(a) == pid(f));
            // A window opened quietly in a workspace without the focus, focused by
            // macOS as it opens: the focus goes back to the window it was taken from.
            let home = self.monitor_of(ws);
            let quiet = match self.quiet.remove(&f) {
                Some(back) if home.and_then(|m| self.active(m)) != Some(ws) && !pinned => {
                    self.to_focus = back.filter(|&b| b != f && world.window(b).is_some());
                    true
                }
                _ => false,
            };
            if !quiet {
                self.last_focus = Some(f);
            }
            if focused != self.confirmed_focus && self.carrying() != Some(f) && !pending && !quiet {
                // A window of a numbered workspace focused closes the special one
                // open over it, as in Hyprland; not a pinned one, which shows over
                // it, nor with `fallthrough`.
                if ws.as_special().is_none()
                    && !pinned
                    && !self.specials.fallthrough
                    && let Some(m) = home
                    && let Some(s) = self.open_special(m)
                {
                    self.hide_special(m, s);
                }
                // A special workspace opens, as Hyprland opens one with a window
                // focused in it; its window has the focus already.
                if !self.is_shown(ws)
                    && let Some(m) = home
                {
                    match ws {
                        Workspace::Number(_) => self.show_on(ws, m, true),
                        Workspace::Special(_) => {
                            self.open(world, ws, m);
                        }
                    }
                }
                // The focused display is that of the window focused, as Hyprland's.
                if home.is_some() {
                    self.focused = home;
                }
            }
        }
        if confirmed {
            // The focus went to another window managed here: windows opened quietly
            // that it never came to are left be when it comes later (the user chose
            // them). Not to none, or to a window not managed yet, as while an app
            // starts.
            if focused != self.confirmed_focus
                && let Some(f) = focused
                && self.workspace_of(f).is_some()
                && !self.quiet.contains_key(&f)
            {
                self.quiet.clear();
            }
            self.confirmed_focus = focused;
        }
        self.updated = true;
        self.seen_focus = focused;
        self.close_emptied(world);
        self.trees.retain(|_, t| !t.dwindle.is_empty());
        self.forget_empty(world);
        self.lay_out(world);
        &self.targets
    }

    /// Forgets the display of the workspaces that no longer exist, as Hyprland
    /// removes a workspace with no window that no display shows: shown or open
    /// ones, and those with windows (away too, or of the session taken up, not seen
    /// yet) stay. A workspace made again goes on the focused display, or the one a
    /// rule binds it to.
    fn forget_empty(&mut self, world: &World) {
        // Without collecting what to keep: this runs at every update, and there are
        // few workspaces and windows.
        let Self {
            homes,
            placed,
            floating,
            away,
            saved,
            shown,
            special,
            shapes,
            returns,
            remembered,
            ..
        } = self;
        homes.retain(|ws, _| {
            placed
                .values()
                .chain(floating.values())
                .chain(away.values())
                .any(|w| w == ws)
                || saved
                    .values()
                    .any(|w| w.workspace == *ws && world.app(w.pid).is_some())
                || shown.values().any(|&n| Workspace::numbered(n) == *ws)
                || special.values().any(|&s| Workspace::special(s) == *ws)
                || shapes.contains_key(ws)
        });
        returns.retain(|ws, _| homes.contains_key(ws));
        // What a display gone showed, as Hyprland forgets it once that workspace is
        // destroyed: one made again with that number is another.
        remembered.retain(|_, n| homes.contains_key(&Workspace::numbered(*n)));
    }

    /// Floating windows of shown workspaces that are on another display than
    /// their workspace's: one that just opened goes to its workspace's display
    /// (as Hyprland opens it on the focused one), keeping its place on the display
    /// it opened on; any other was moved there (by the user, or its app), and joins
    /// the workspace with the focus there, as Hyprland's join the workspace of the
    /// display a drag lets them go on. Not one MeguriWM is placing, nor one carried.
    fn follow_displays(&mut self, world: &World, fresh: &[WindowId]) {
        if self.laid.len() < 2 {
            return;
        }
        let strays: Vec<(WindowId, Workspace, Monitor, Monitor)> = self
            .floating
            .iter()
            .filter(|&(id, _)| {
                self.carrying() != Some(*id)
                    && !self.resized.contains_key(id)
                    && !self.restore.contains_key(id)
            })
            .filter_map(|(&id, &ws)| {
                let w = world.window(id)?;
                if hidden(w.frame, world.displays()) {
                    return None;
                }
                let home = self.monitor_of(ws)?;
                let here = self.monitor_at(world, w.frame)?;
                (here != home && (self.is_shown(ws) || self.pinned.contains(&id)))
                    .then_some((id, ws, home, here))
            })
            .collect();
        for (id, ws, home, here) in strays {
            if fresh.contains(&id) {
                let (Some(w), Some(a), Some(b)) = (
                    world.window(id),
                    Self::display(world, here),
                    Self::display(world, home),
                ) else {
                    continue;
                };
                let (a, b) = (a.bounds.origin, b.bounds.origin);
                let frame = w.frame.offset(b.x - a.x, b.y - a.y);
                let visible = Self::display(world, home).map_or(frame, |d| d.visible);
                self.resize_floating(id, kept_in(frame, visible));
                continue;
            }
            let to = if self.pinned.contains(&id) {
                self.numbered(here)
            } else {
                self.active(here)
            };
            if let Some(to) = to
                && to != ws
            {
                self.floating.insert(id, to);
            }
        }
    }

    /// Closes the special workspaces open that had windows at the last update and
    /// have none now (they closed, left for another workspace, or were minimized), as
    /// Hyprland's `misc.close_special_on_empty`. One opened empty stays open until a
    /// window comes and goes; one taken up with the session counts as having had
    /// windows, and closes if none of them is there once the windows are first
    /// listed (they closed while `run` was stopped). Not while its display shows
    /// another Space than when it last had windows, whose windows may leave as it is
    /// left. Focus is left to macOS, which focuses another window as one closes.
    fn close_emptied(&mut self, world: &World) {
        let mut emptied = Vec::new();
        for (&m, &s) in &self.special {
            let ws = Workspace::special(s);
            let Some(d) = Self::display(world, m) else {
                continue;
            };
            let space = d.current_space;
            if let Some(&Some(then)) = self.filled.get(&ws)
                && space != Some(then)
            {
                continue;
            }
            let held = self
                .placed
                .values()
                .chain(self.floating.values())
                .any(|&w| w == ws);
            // Its windows of the session taken up, not seen yet, whose apps run:
            // until the first listing, which lists the windows of the Spaces shown.
            let coming = || {
                !world.is_synced()
                    && self
                        .saved
                        .values()
                        .any(|w| w.workspace == ws && world.app(w.pid).is_some())
            };
            if held || coming() {
                self.filled.insert(ws, space);
            } else if self.filled.contains_key(&ws) {
                emptied.push((m, s));
            }
        }
        if self.specials.close_on_empty {
            for (m, s) in emptied {
                self.hide_special(m, s);
            }
        } else {
            for (_, s) in emptied {
                self.filled.remove(&Workspace::special(s));
            }
        }
    }

    /// Notes the size of windows seen for the first time, the one their app gave
    /// them, as the size they float at ([`Tiling::float_sizes`]); forgets closed
    /// ones. A size too small to float at ([`floats_at`]) is not noted: the window's
    /// next one is.
    fn note_float_sizes(&mut self, world: &World) {
        self.float_sizes.retain(|id, _| world.window(*id).is_some());
        for w in world.windows() {
            if !self.float_sizes.contains_key(&w.id)
                && floats_at(w.frame.size)
                && matches!(world.manage(w.id), Some(Manage::Tile | Manage::Float(_)))
                && self.in_scope(world, w.pid)
            {
                self.float_sizes.insert(w.id, w.frame.size);
            }
        }
    }

    /// Inserts the tile `id` into the tree of `ws`, splitting `active` if it is
    /// there, else the window closest to the pointer ([`Dwindle::insert`]): at `at`,
    /// or where the pointer source reads it.
    fn insert(
        &mut self,
        world: &World,
        ws: Workspace,
        id: WindowId,
        active: Option<WindowId>,
        at: Option<Point>,
    ) {
        let area = self.area_of_ws(world, ws);
        // As Hyprland's dwindle, the boxes of the layout so far decide where the
        // window goes: their gaps do not count it yet.
        let gaps = self.gaps_of(ws);
        let tree = self.trees.entry(ws).or_default();
        // The pointer decides nothing for the first window, or off the layout.
        let pointer = match area {
            Some(_) if !tree.dwindle.is_empty() => at.or_else(|| (self.pointer.0)()),
            _ => None,
        };
        let area = area.unwrap_or_default();
        tree.dwindle.insert(id, active, pointer, area, gaps);
        self.placed.insert(id, ws);
    }

    /// Computes the targets on every display. A window carried by a move is where
    /// the pointer holds it, and never parked: it goes where it is let go. A special
    /// workspace open on a display is laid out in the same rectangle as the numbered
    /// one under it, as Hyprland lays it out over the monitor. The windows of the
    /// workspaces a display does not show are parked in its corner.
    fn lay_out(&mut self, world: &World) {
        self.targets.clear();
        self.parked.clear();
        let displays = world.displays();
        let carried = self.carried(world);
        let mut back = Vec::new();
        let mut anchors = std::mem::take(&mut self.anchors);
        anchors.clear();
        for (d, area) in self.surfaces(displays) {
            let m = d.monitor;
            let origin = d.bounds.origin;
            let number = self.shown(m);
            let special = self.open_special(m);
            let shown = move |ws: &Workspace| match *ws {
                Workspace::Number(n) => Some(n) == number,
                Workspace::Special(s) => special == Some(s),
            };
            let open = special.map(Workspace::special);
            for ws in number.map(Workspace::numbered).into_iter().chain(open) {
                if let Some(tree) = self.trees.get(&ws) {
                    self.frames.clear();
                    tree.dwindle
                        .layout(area, self.gaps_of(ws), &mut self.frames);
                    push_tiles(world, &self.frames, self.settings.border, &mut self.targets);
                }
            }
            self.others.clear();
            self.others
                .extend(displays.iter().filter(|o| o.id != d.id).map(|o| o.bounds));
            for (ws, tree) in &self.trees {
                if self.homes.get(ws) != Some(&m) || shown(ws) {
                    continue;
                }
                for id in tree.dwindle.windows() {
                    if let Some(w) = world.window(id) {
                        self.targets.push(Target {
                            id,
                            pid: w.pid,
                            frame: parked(w.frame, d, displays, &self.others),
                        });
                        self.parked.insert(id);
                    }
                }
            }
            for (&id, &ws) in &self.floating {
                if self.homes.get(&ws) != Some(&m) || carried.is_some_and(|(c, _)| c == id) {
                    continue;
                }
                let Some(w) = world.window(id) else {
                    continue;
                };
                let in_corner = hidden(w.frame, displays);
                // A pinned window shows whatever workspace it is in, as in Hyprland.
                if shown(&ws) || self.pinned.contains(&id) {
                    if !in_corner && d.bounds.contains(w.frame.center()) {
                        anchors.insert(id, w.frame.offset(-origin.x, -origin.y));
                    }
                    // Back to where it was while it is still in its corner; then it is
                    // left alone.
                    let Some(r) = self.restore.get_mut(&id) else {
                        if let Some(r) = self.resized.get_mut(&id) {
                            if r.follow(w.frame) {
                                self.targets.push(Target {
                                    id,
                                    pid: w.pid,
                                    frame: r.frame,
                                });
                            } else {
                                self.resized.remove(&id);
                            }
                        }
                        continue;
                    };
                    if in_corner {
                        r.seen_parked = true;
                        self.targets.push(Target {
                            id,
                            pid: w.pid,
                            frame: r.frame.offset(origin.x, origin.y),
                        });
                    } else if r.seen_parked {
                        back.push(id);
                    }
                    continue;
                }
                self.resized.remove(&id);
                if in_corner {
                    if let Some(r) = self.restore.get_mut(&id) {
                        r.seen_parked = true;
                    }
                } else if !self.restore.get(&id).is_some_and(|r| r.given) {
                    self.restore.insert(
                        id,
                        Restore {
                            frame: w.frame.offset(-origin.x, -origin.y),
                            seen_parked: false,
                            given: false,
                        },
                    );
                }
                self.targets.push(Target {
                    id,
                    pid: w.pid,
                    frame: parked(w.frame, d, displays, &self.others),
                });
                self.parked.insert(id);
            }
        }
        self.anchors = anchors;
        for id in back {
            self.restore.remove(&id);
        }
        if let Some((id, frame)) = carried
            && let Some(w) = world.window(id)
        {
            self.targets.push(Target {
                id,
                pid: w.pid,
                frame,
            });
        }
    }

    /// Where the parked windows go when MeguriWM stops: every hidden workspace laid
    /// out as if shown on its display (so windows of different workspaces overlap),
    /// and floating windows where they were. Only parked windows get a target.
    pub fn unparked(&self, world: &World) -> Vec<Target> {
        let mut out = Vec::new();
        let mut frames = Vec::new();
        for (d, area) in self.surfaces(world.displays()) {
            for (ws, tree) in &self.trees {
                if self.homes.get(ws) != Some(&d.monitor) || self.is_shown(*ws) {
                    continue;
                }
                frames.clear();
                tree.dwindle.layout(area, self.gaps_of(*ws), &mut frames);
                push_tiles(world, &frames, self.settings.border, &mut out);
            }
        }
        for (&id, r) in &self.restore {
            if let Some(&ws) = self.floating.get(&id)
                && let Some(w) = world.window(id)
                && let Some(o) = self.monitor_of(ws).and_then(|m| Self::origin(world, m))
            {
                out.push(Target {
                    id,
                    pid: w.pid,
                    frame: r.frame.offset(o.x, o.y),
                });
            }
        }
        out.retain(|t| self.parked.contains(&t.id));
        out
    }

    /// Applies a command to `subject`, or to the focused window when `None`. A
    /// subject outside the scope is never acted on, nor is a parked one.
    pub fn command(
        &mut self,
        world: &World,
        command: Command,
        subject: Option<WindowId>,
    ) -> Effect {
        match command {
            Command::Workspace(to) => return self.switch(world, to, subject),
            Command::WorkspaceHere(to) => return self.switch_here(world, to, subject),
            Command::ToggleSpecial(s) => return self.toggle_special(world, s, subject),
            Command::FocusMonitor(to) => {
                let Some(from) = self.command_monitor(world, subject) else {
                    return Effect::None;
                };
                return match self.resolve_monitor(world, from, to) {
                    Some(to) => self.focus_monitor(world, to),
                    None => Effect::None,
                };
            }
            Command::MoveWorkspace { workspace, to } => {
                return self.move_workspace_to(world, workspace, to, subject);
            }
            Command::SwapMonitors(a, b) => return self.swap_monitors(world, a, b, subject),
            _ => {}
        }
        // The focused window left on another display than the focused one (the
        // pointer, or `focusmonitor`, went to a display with no window): Hyprland has
        // no focused window then, so it is no subject. Focus in a direction goes on
        // from the focused display.
        let subject = subject.or_else(|| self.focused_window(world));
        if subject.is_none()
            && let Command::Focus(dir) = command
        {
            return match self.focused {
                Some(home) if self.monitor_settings.direction_fallback => {
                    match self.resolve_monitor(world, home, MonitorRef::Direction(dir)) {
                        Some(next) => self.focus_monitor(world, next),
                        None => Effect::None,
                    }
                }
                _ => Effect::None,
            };
        }
        let Some(subject) = subject else {
            return Effect::None;
        };
        let subject = Some(subject);
        let before = subject.and_then(|id| self.placed.get(&id).copied());
        let effect = self.act(world, command, subject);
        // The user changed the trees the subject was or is in: those of the session
        // taken up stop being rebuilt.
        if !matches!(effect, Effect::None | Effect::Focus(_)) {
            let after = subject.and_then(|id| self.placed.get(&id).copied());
            self.settle(before);
            self.settle(after);
        }
        effect
    }

    /// The focused window as Hyprland has it: none while the focus is left on
    /// another display than the focused one (the pointer, or `focusmonitor`, went to
    /// a display with no window).
    pub fn focused_window(&self, world: &World) -> Option<WindowId> {
        world
            .focused_window()
            .filter(|&id| !self.focus_elsewhere(world, id))
    }

    /// Whether window `id` is in a workspace on another display than the focused
    /// one. Never with an area (one display laid out).
    fn focus_elsewhere(&self, world: &World, id: WindowId) -> bool {
        if self.settings.area.is_some() {
            return false;
        }
        let Some(focused) = self.focused.filter(|&m| self.area_of(world, m).is_some()) else {
            return false;
        };
        self.workspace_of(id)
            .and_then(|ws| self.monitor_of(ws))
            .is_some_and(|m| m != focused)
    }

    fn act(&mut self, world: &World, command: Command, subject: Option<WindowId>) -> Effect {
        let Some(subject) = subject else {
            return Effect::None;
        };
        let Some(window) = world.window(subject) else {
            return Effect::None;
        };
        if !self.in_scope(world, window.pid) || self.is_parked(subject) {
            return Effect::None;
        }
        match command {
            Command::Focus(dir) => self.focus_toward(world, subject, dir),
            Command::Move(dir) => self.move_toward(world, subject, dir),
            Command::MoveToMonitor { to, follow } => {
                let Some(from) = self
                    .workspace_of(subject)
                    .and_then(|ws| self.monitor_of(ws))
                else {
                    return Effect::None;
                };
                let Some(to) = self.resolve_monitor(world, from, to) else {
                    return Effect::None;
                };
                // The workspace shown there, as Hyprland's: not a special one open.
                match self.numbered(to) {
                    Some(ws) => self.move_to_workspace(world, subject, ws, follow),
                    None => Effect::None,
                }
            }
            Command::Swap(dir) => {
                let Some(&ws) = self.placed.get(&subject) else {
                    return Effect::None;
                };
                let from = self.frame_of(world, subject);
                let same_tree = self
                    .targets
                    .iter()
                    .filter(|t| t.id != subject && self.placed.get(&t.id) == Some(&ws))
                    .map(|t| (t.id, t.frame));
                let Some(other) = neighbor(from, dir, same_tree) else {
                    return Effect::None;
                };
                let tree = self.trees.get_mut(&ws).expect("placed windows have a tree");
                if tree.dwindle.swap(subject, other) {
                    // As Hyprland's `swapwindow`, the pointer goes along with it.
                    self.warp_to_window(subject, false);
                    Effect::Relayout
                } else {
                    Effect::None
                }
            }
            Command::Float(toggle) => {
                let tileable = matches!(world.manage(subject), Some(Manage::Tile));
                let floating = matches!(world.manage(subject), Some(Manage::Float(_)));
                let tiled = self.is_tiled(subject);
                if (toggle == Toggle::On && !tiled) || (toggle == Toggle::Off && tiled) {
                    return Effect::None;
                }
                if tiled {
                    self.tiled.remove(&subject);
                    if tileable {
                        self.floated.insert(subject);
                    }
                    if let Some(t) = self.targets.iter().find(|t| t.id == subject) {
                        let frame = self.floated_frame(world, window, t.frame);
                        if frame != window.frame {
                            self.resize_floating(subject, frame);
                        }
                    }
                } else if tileable || floating {
                    // A rule may have floated a window that floats anyway.
                    self.floated.remove(&subject);
                    if !tileable {
                        self.tiled.insert(subject);
                    }
                    // Its size is kept for the next time it floats; where it is, not.
                    let size = self
                        .resized
                        .get(&subject)
                        .map_or(window.frame, |r| r.frame)
                        .size;
                    if floats_at(size) {
                        self.float_sizes.insert(subject, size);
                    }
                } else {
                    return Effect::None;
                }
                if !tiled {
                    self.pinned.remove(&subject);
                }
                Effect::Relayout
            }
            Command::Pin(toggle) => {
                // Only a floating window qualifies, as in Hyprland; not a tile a move
                // carries, which floats only until it is let go.
                if !self.floating.contains_key(&subject) || self.carried_tile() == Some(subject) {
                    return Effect::None;
                }
                let pinned = self.pinned.contains(&subject);
                let pin = match toggle {
                    Toggle::Toggle => !pinned,
                    Toggle::On => true,
                    Toggle::Off => false,
                };
                if pin == pinned {
                    return Effect::None;
                }
                if pin {
                    self.pinned.insert(subject);
                } else {
                    self.pinned.remove(&subject);
                }
                // Either way it joins the workspace shown, as Hyprland's `pinWindow`
                // does: unpinned in a hidden one, it would be parked at once. Pinned,
                // the numbered one (pinned windows belong to those, and go along as
                // they switch); unpinned, the special one open, if any, as Hyprland
                // has it.
                if let Some(&ws) = self.floating.get(&subject)
                    && let Some(m) = self.monitor_of(ws)
                {
                    let to = if pin {
                        self.numbered(m)
                    } else {
                        self.active(m)
                    };
                    if let Some(to) = to {
                        self.floating.insert(subject, to);
                    }
                }
                Effect::Relayout
            }
            Command::MoveToWorkspace { to, follow } => self.move_to(world, subject, to, follow),
            Command::Resize { x, y } => self.resize(world, subject, f64::from(x), f64::from(y)),
            Command::Workspace(_)
            | Command::WorkspaceHere(_)
            | Command::ToggleSpecial(_)
            | Command::FocusMonitor(_)
            | Command::MoveWorkspace { .. }
            | Command::SwapMonitors(..) => unreachable!("handled above"),
        }
    }

    /// Where the tile `window`, laid out at `tile`, floats, as Hyprland floats a
    /// tile: at the size it floats at ([`Tiling::float_sizes`]) around the centre
    /// of its tile. Floating at about the size of its tile (less than 5 points off
    /// on both axes) would not show it floated, so it is 10 points larger. A window
    /// that cannot be resized floats at its own size. Unlike Hyprland, it is kept in
    /// the visible frame of its display ([`kept_in`]): apps push a window out of the
    /// menu bar back below it, which would leave it short of its target.
    ///
    /// The tile is its target, not its frame: a tile a move just let go of is only
    /// shown at its tile yet, and is still at the frame it was picked up at.
    fn floated_frame(&self, world: &World, window: &Window, tile: Rect) -> Rect {
        let size = if window.tags.has(WindowTags::TILE_CAPABLE) {
            let saved = self
                .float_sizes
                .get(&window.id)
                .copied()
                .unwrap_or(window.frame.size);
            let close = |a: f64, b: f64| (a - b).abs() < 5.0;
            if close(saved.width, tile.size.width) && close(saved.height, tile.size.height) {
                Size {
                    width: saved.width + 10.0,
                    height: saved.height + 10.0,
                }
            } else {
                saved
            }
        } else {
            window.frame.size
        };
        let c = tile.center();
        let frame = Rect::new(
            (c.x - size.width / 2.0).round(),
            (c.y - size.height / 2.0).round(),
            size.width,
            size.height,
        );
        match display_at(world.displays(), tile) {
            Some(d) => kept_in(frame, d.visible),
            None => frame,
        }
    }

    /// Resizes `subject` by `dx` and `dy` points. A tile moves the dividers next to
    /// it in its tree, laid out where it is shown, right and down. A floating window
    /// that can be resized (a tile floated by the user) gets a new target about its
    /// centre, wider by `dx` and taller by `dy`; others, and those still on their
    /// way back from their corner, stay.
    fn resize(&mut self, world: &World, subject: WindowId, dx: f64, dy: f64) -> Effect {
        if let Some(&ws) = self.placed.get(&subject) {
            let Some(area) = self.area_of_ws(world, ws) else {
                return Effect::None;
            };
            let gaps = self.gaps_of(ws);
            let tree = self.trees.get_mut(&ws).expect("placed windows have a tree");
            return if tree.dwindle.resize(subject, area, gaps, dx, dy) {
                Effect::Relayout
            } else {
                Effect::None
            };
        }
        let Some(w) = self.resizable_floating(world, subject) else {
            return Effect::None;
        };
        let Some(display) = display_at(world.displays(), w.frame) else {
            return Effect::None;
        };
        // Repeated presses add up, even before the window has caught up.
        let from = self.resized.get(&subject).map_or(w.frame, |r| r.frame);
        let frame = grown(from, dx, dy, display.visible);
        if frame == from {
            return Effect::None;
        }
        self.resize_floating(subject, frame);
        Effect::Relayout
    }

    /// The rectangle the trees on `monitor` are laid out in, if it is laid out.
    fn area_of(&self, world: &World, monitor: Monitor) -> Option<Rect> {
        self.surfaces(world.displays())
            .find(|(d, _)| d.monitor == monitor)
            .map(|(_, area)| area)
    }

    /// The rectangle the tree of `ws` is laid out in, on its display.
    fn area_of_ws(&self, world: &World, ws: Workspace) -> Option<Rect> {
        self.monitor_of(ws).and_then(|m| self.area_of(world, m))
    }

    /// A floating window that can be resized: a resizable one (a tile floated by the
    /// user) on a Space laid out, not on its way back from its corner.
    fn resizable_floating<'w>(&self, world: &'w World, id: WindowId) -> Option<&'w Window> {
        let w = world.window(id)?;
        let ws = self.floating.get(&id)?;
        // Only the displays laid out place floating windows.
        let laid_out = self.area_of_ws(world, *ws).is_some();
        (laid_out
            && w.tags.has(WindowTags::TILE_CAPABLE)
            && !self.restore.contains_key(&id)
            && !hidden(w.frame, world.displays()))
        .then_some(w)
    }

    /// Makes `frame` the target of the floating window `id` ([`Resized`]).
    fn resize_floating(&mut self, id: WindowId, frame: Rect) {
        self.resized.insert(
            id,
            Resized {
                frame,
                seen_origin: false,
                seen_frame: false,
            },
        );
    }

    /// Starts a drag of `id` with the mouse, pressed at `at`. A drag in progress ends
    /// first ([`Tiling::end_drag`]). Parked windows and windows out of scope cannot
    /// be dragged. Returns whether a drag started.
    ///
    /// - [`Grab::Move`], as Hyprland's `movewindow`: once the pointer moves, the
    ///   window follows it ([`Tiling::drag_to`]). Tiles and the floating windows in
    ///   scope (fixed-size ones too) can be moved, but not one on its way back from
    ///   its corner.
    /// - [`Grab::Resize`], as Hyprland's `resizewindow`: the sides of the window in
    ///   the quarter of it that holds `at` follow the pointer. Tiles, and the
    ///   floating windows a resize command would act on, can be resized.
    pub fn begin_drag(&mut self, world: &World, grab: Grab, id: WindowId, at: Point) -> bool {
        self.end_drag(world);
        let Some(w) = world.window(id) else {
            return false;
        };
        // Not a window under a special workspace open, which the pointer passes
        // over, as Hyprland's hit test does ([`Tiling::under_special`]).
        if !self.in_scope(world, w.pid) || self.is_parked(id) || self.under_special(id) {
            return false;
        }
        let began = match grab {
            Grab::Move => self.begin_move(world, id, at),
            Grab::Resize => self.begin_resize(world, id, at),
        };
        if began {
            self.settle(self.placed.get(&id).copied());
        }
        began
    }

    fn begin_move(&mut self, world: &World, id: WindowId, at: Point) -> bool {
        let laid_out = |ws: &Workspace| self.area_of_ws(world, *ws).is_some();
        let tile = if let Some(ws) = self.placed.get(&id) {
            if !laid_out(ws) {
                return false;
            }
            true
        } else if let Some(ws) = self.floating.get(&id) {
            let on_the_way = self.restore.contains_key(&id)
                || world
                    .window(id)
                    .is_none_or(|w| hidden(w.frame, world.displays()));
            if !laid_out(ws) || on_the_way {
                return false;
            }
            false
        } else {
            return false;
        };
        self.drag = Some(Drag::Move(Moving {
            id,
            at,
            grab: None,
            tile,
        }));
        true
    }

    fn begin_resize(&mut self, world: &World, id: WindowId, at: Point) -> bool {
        let c = self.frame_of(world, id).center();
        let sides = [
            if at.x < c.x {
                Direction::Left
            } else {
                Direction::Right
            },
            if at.y < c.y {
                Direction::Up
            } else {
                Direction::Down
            },
        ];
        let kind = if let Some(&workspace) = self.placed.get(&id) {
            let Some(area) = self.area_of_ws(world, workspace) else {
                return false;
            };
            let gaps = self.gaps_of(workspace);
            let tree = &self.trees[&workspace].dwindle;
            let edges = SIDES.map(|side| tree.edge(id, area, gaps, side));
            Dragged::Tile { workspace, edges }
        } else if let Some(w) = self.resizable_floating(world, id) {
            Dragged::Floating {
                frame: self.resized.get(&id).map_or(w.frame, |r| r.frame),
            }
        } else {
            return false;
        };
        self.drag = Some(Drag::Resize(Resizing {
            id,
            from: at,
            sides,
            kind,
        }));
        true
    }

    /// The window being dragged with the mouse, and how.
    pub fn dragging(&self) -> Option<(WindowId, Grab)> {
        self.drag.map(|d| match d {
            Drag::Resize(r) => (r.id, Grab::Resize),
            Drag::Move(m) => (m.id, Grab::Move),
        })
    }

    /// The window a move has picked up and carries: it is laid out where the pointer
    /// has it, and the press only holds it.
    pub fn carrying(&self) -> Option<WindowId> {
        match self.drag {
            Some(Drag::Move(m)) if m.grab.is_some() => Some(m.id),
            _ => None,
        }
    }

    /// The tile a move has picked up: it floats until it is let go.
    fn carried_tile(&self) -> Option<WindowId> {
        match self.drag {
            Some(Drag::Move(m)) if m.tile && m.grab.is_some() => Some(m.id),
            _ => None,
        }
    }

    /// The window a move carries and where it is ([`Moving::frame`]).
    fn carried(&self, world: &World) -> Option<(WindowId, Rect)> {
        let Some(Drag::Move(m)) = self.drag else {
            return None;
        };
        let w = world.window(m.id)?;
        Some((m.id, m.frame(w.frame.size)?))
    }

    /// The window a move picked up since the last call: Hyprland focuses (and
    /// raises) the window it drags.
    pub fn take_picked_up(&mut self) -> Option<WindowId> {
        self.picked_up.take()
    }

    /// Follows the pointer, now at `at`, with the drag in progress.
    ///
    /// A move picks its window up at the first call. A tile leaves its tree then.
    /// The window follows the pointer, held where it was picked up, and belongs to
    /// the workspace shown on the Space of its display meanwhile, as in Hyprland.
    /// The move ends if its window is gone, parked, or left its tree or workspace
    /// before it was picked up.
    ///
    /// A resize moves the sides being dragged by the pointer's travel since the
    /// press. A tile moves the splits that make those sides, and keeps its other
    /// sides where they were; a side on the border of the area has no split, so
    /// the opposite side moves instead (as in Hyprland). A floating window keeps its
    /// other sides, and no side comes closer than [`MIN_FLOATING`] to the opposite
    /// one. The drag ends if its window is gone, parked, or no longer tiled in the
    /// same workspace (or floating).
    pub fn drag_to(&mut self, world: &World, at: Point) -> Effect {
        match self.drag {
            Some(Drag::Resize(r)) => self.resize_to(world, r, at),
            Some(Drag::Move(m)) => self.move_to_pointer(world, m, at),
            None => Effect::None,
        }
    }

    fn move_to_pointer(&mut self, world: &World, mut m: Moving, at: Point) -> Effect {
        let id = m.id;
        let still = if m.grab.is_some() || !m.tile {
            self.floating.contains_key(&id)
        } else {
            self.placed.contains_key(&id)
        };
        let Some(w) = world
            .window(id)
            .filter(|_| still && !self.parked.contains(&id))
        else {
            self.drag = None;
            return Effect::None;
        };
        if m.grab.is_none() {
            let f = w.frame;
            m.grab = Some(if m.tile {
                Point {
                    x: f.size.width / 2.0,
                    y: f.size.height / 2.0,
                }
            } else {
                Point {
                    x: m.at.x - f.origin.x,
                    y: m.at.y - f.origin.y,
                }
            });
            if m.tile
                && let Some(ws) = self.placed.remove(&id)
            {
                if let Some(tree) = self.trees.get_mut(&ws) {
                    if let Some(shape) = tree.dwindle.shape() {
                        self.lifted = Some((id, ws, shape));
                    }
                    tree.dwindle.remove(id);
                }
                self.floating.insert(id, ws);
            }
            self.picked_up = Some(id);
        }
        m.at = at;
        self.drag = Some(Drag::Move(m));
        if let Some(frame) = m.frame(w.frame.size)
            && let Some(ws) = self.workspace_at(world, id, frame)
        {
            self.floating.insert(id, ws);
        }
        Effect::Relayout
    }

    /// The workspace window `id` joins where `frame` is: the one with the focus on
    /// its display ([`Tiling::active`], [`display_at`]), if that display is laid
    /// out. A pinned window joins the numbered one, which pinned windows belong to.
    fn workspace_at(&self, world: &World, id: WindowId, frame: Rect) -> Option<Workspace> {
        let m = self.monitor_at(world, frame)?;
        if self.pinned.contains(&id) {
            self.numbered(m)
        } else {
            self.active(m)
        }
    }

    fn resize_to(&mut self, world: &World, drag: Resizing, at: Point) -> Effect {
        let travel = [at.x - drag.from.x, at.y - drag.from.y];
        let id = drag.id;
        match drag.kind {
            Dragged::Tile { workspace, edges } => {
                let area = self.area_of_ws(world, workspace);
                let gaps = self.gaps_of(workspace);
                let (Some(area), Some(tree)) = (area, self.trees.get_mut(&workspace)) else {
                    self.drag = None;
                    return Effect::None;
                };
                if self.placed.get(&id) != Some(&workspace) || self.parked.contains(&id) {
                    self.drag = None;
                    return Effect::None;
                }
                let edge = |side| edges[SIDES.iter().position(|s| *s == side).unwrap_or(0)];
                let mut changed = false;
                for (side, travel) in drag.sides.into_iter().zip(travel) {
                    let other = opposite(side);
                    match (edge(side), edge(other)) {
                        (Some(from), keep) => {
                            changed |= tree.dwindle.set_edge(id, area, gaps, side, from + travel);
                            // Moving a split further up moves the splits below it.
                            if let Some(keep) = keep {
                                changed |= tree.dwindle.set_edge(id, area, gaps, other, keep);
                            }
                        }
                        (None, Some(from)) => {
                            changed |= tree.dwindle.set_edge(id, area, gaps, other, from + travel);
                        }
                        (None, None) => {}
                    }
                }
                if changed {
                    Effect::Relayout
                } else {
                    Effect::None
                }
            }
            Dragged::Floating { frame } => {
                if self.resizable_floating(world, id).is_none() || self.parked.contains(&id) {
                    self.drag = None;
                    return Effect::None;
                }
                let frame = dragged(frame, drag.sides, travel);
                if self.resized.get(&id).is_some_and(|r| r.frame == frame) {
                    return Effect::None;
                }
                self.resize_floating(id, frame);
                Effect::Relayout
            }
        }
    }

    /// Ends the drag in progress; returns its window and how it was dragged.
    ///
    /// A move that carries its window puts it down where the pointer last went
    /// ([`Tiling::drag_to`]), in the workspace shown on the Space of the display it
    /// is over (else the one it was in). A tile goes back into that tree: it splits
    /// the window closest to the pointer and takes the half on the pointer's side, as
    /// Hyprland's dwindle drops a window (the active window is the one dragged). A
    /// floating window is placed where it was let go ([`Resized`]).
    pub fn end_drag(&mut self, world: &World) -> Option<(WindowId, Grab)> {
        let m = match self.drag.take()? {
            Drag::Resize(r) => return Some((r.id, Grab::Resize)),
            Drag::Move(m) => m,
        };
        let done = Some((m.id, Grab::Move));
        let (Some(w), Some(&home)) = (world.window(m.id), self.floating.get(&m.id)) else {
            return done;
        };
        let Some(frame) = m.frame(w.frame.size) else {
            return done;
        };
        let ws = self.workspace_at(world, m.id, frame).unwrap_or(home);
        self.lifted = None;
        if m.tile && self.wants_tile(world, m.id) {
            self.floating.remove(&m.id);
            self.settle(Some(ws));
            self.insert(world, ws, m.id, None, Some(m.at));
        } else {
            self.floating.insert(m.id, ws);
            self.resize_floating(m.id, frame);
        }
        self.recent.insert(ws, m.id);
        done
    }

    /// Shows workspace `to`, as Hyprland's `workspace`: on its display, which the
    /// focus goes to; one that does not exist yet is made on the focused display
    /// (or the one a rule binds it to). A special one opens over the numbered one of
    /// the focused display (it stays if it is open already).
    fn switch(&mut self, world: &World, to: WorkspaceRef, subject: Option<WindowId>) -> Effect {
        let Some(monitor) = self.command_monitor(world, subject) else {
            return Effect::None;
        };
        let Some(to) = self.resolve(world, monitor, to) else {
            return Effect::None;
        };
        self.switch_to(world, to, monitor)
    }

    /// Shows workspace `to` on the focused display, as Hyprland's
    /// `focusworkspaceoncurrentmonitor`: one shown on another display trades places
    /// with the one shown here ([`Tiling::swap_shown`]); one hidden on another
    /// display moves here first.
    fn switch_here(
        &mut self,
        world: &World,
        to: WorkspaceRef,
        subject: Option<WindowId>,
    ) -> Effect {
        let Some(monitor) = self.command_monitor(world, subject) else {
            return Effect::None;
        };
        let Some(to) = self.resolve(world, monitor, to) else {
            return Effect::None;
        };
        if to.as_special().is_some() {
            return self.switch_to(world, to, monitor);
        }
        match self.monitor_of(to) {
            Some(other) if other != monitor && self.is_shown(to) => {
                self.swap_shown(world, monitor, other)
            }
            Some(other) if other != monitor => {
                self.move_workspace(world, to, monitor, false);
                self.switch_to(world, to, monitor)
            }
            Some(_) => self.switch_to(world, to, monitor),
            // Made here, even if a rule binds it to another display: Hyprland makes it
            // there and moves it here at once.
            None => {
                self.homes.insert(to, monitor);
                self.switch_to(world, to, monitor)
            }
        }
    }

    /// Opens special workspace `s` on the focused display, or closes it if it is
    /// open there, as Hyprland's `togglespecialworkspace`.
    fn toggle_special(&mut self, world: &World, s: Special, subject: Option<WindowId>) -> Effect {
        let Some(monitor) = self.command_monitor(world, subject) else {
            return Effect::None;
        };
        if self.open_special(monitor) == Some(s) {
            self.close_special(world, monitor)
        } else {
            self.open(world, Workspace::special(s), monitor)
        }
    }

    /// The workspace `to` names, counted from what `monitor` shows. A relative one
    /// counts from the numbered workspace shown, as in Hyprland, whether a special
    /// one is open or not.
    fn resolve(&self, world: &World, monitor: Monitor, to: WorkspaceRef) -> Option<Workspace> {
        resolve_workspace(to, self.shown(monitor), || self.numbers_for(world, monitor))
    }

    /// The numbers `monitor` can show, in order, as Hyprland's `r` selectors count
    /// them: all but those of workspaces on other displays, and those a rule binds
    /// to another display laid out.
    pub fn numbers_for(&self, world: &World, monitor: Monitor) -> Vec<u8> {
        (1..=workspace::COUNT)
            .filter(|&n| {
                let ws = Workspace::numbered(n);
                self.monitor_of(ws).is_none_or(|m| m == monitor)
                    && !self.bindings.iter().any(|b| {
                        b.workspace == ws
                            && self
                                .monitor_named(world, b.monitor)
                                .is_some_and(|m| m != monitor)
                    })
            })
            .collect()
    }

    /// The display a command acts on: with an area, the one laid out; with a subject
    /// given, the display of its workspace (or the one it is on); otherwise the
    /// focused display, else that of the focused window, else the first.
    fn command_monitor(&self, world: &World, subject: Option<WindowId>) -> Option<Monitor> {
        let mut surfaces = self.surfaces(world.displays());
        if self.settings.area.is_some() {
            return surfaces.next().map(|(d, _)| d.monitor);
        }
        let of = |id: WindowId| {
            self.workspace_of(id)
                .and_then(|ws| self.monitor_of(ws))
                .or_else(|| {
                    world
                        .window(id)
                        .and_then(|w| self.monitor_at(world, w.frame))
                })
        };
        if let Some(id) = subject {
            return of(id);
        }
        self.focused
            .filter(|m| surfaces.clone().any(|(d, _)| d.monitor == *m))
            .or_else(|| world.focused_window().and_then(of))
            .or_else(|| surfaces.next().map(|(d, _)| d.monitor))
    }

    /// Shows `to`: a numbered one on its display (made on `from` if it does not
    /// exist yet), a special one opened over the numbered one of `from`
    /// ([`Tiling::open`]). A numbered one on another display than `from` takes the
    /// focus there, as Hyprland's `changeWorkspace`: to the window it focused last,
    /// with the pointer on it (or in the middle of the display,
    /// [`MonitorSettings::center_on_window`]).
    fn switch_to(&mut self, world: &World, to: Workspace, from: Monitor) -> Effect {
        if to.as_special().is_some() {
            return self.open(world, to, from);
        }
        let home = self.home_for(world, to, from);
        // The focus asked for last, else the focused window, left on another display
        // than this one: as Hyprland's `changeWorkspace`, the workspace shown takes
        // it.
        let left_elsewhere = self
            .asked
            .last()
            .copied()
            .or_else(|| world.focused_window())
            .is_some_and(|id| self.focus_elsewhere(world, id));
        let effect = self.show_numbered(world, to, self.specials.hide_on_workspace_change);
        if home == from {
            self.warp_after_switch(world, to, false);
            return match effect {
                Effect::Switched(None) if left_elsewhere => {
                    Effect::Switched(self.preferred(world, to))
                }
                effect => effect,
            };
        }
        self.focused = Some(home);
        let next = self.preferred(world, to);
        let settings = self.monitor_settings;
        match next {
            Some(id) if settings.center_on_window => self.warp_to_window(id, false),
            _ => self.warp_to_monitor(world, home),
        }
        self.warp_after_switch(world, to, true);
        match (effect, next) {
            (_, Some(id)) => Effect::Switched(Some(id)),
            (Effect::None, None) => Effect::Relayout,
            (effect, None) => effect,
        }
    }

    /// Moves the pointer onto the window `to` focused last after a switch to it, as
    /// Hyprland's `cursor.warp_on_change_workspace` (and
    /// `cursor.warp_on_monitor_change`, for a switch onto another display) say: 2
    /// even with [`MonitorSettings::no_warps`].
    fn warp_after_switch(&mut self, world: &World, to: Workspace, across: bool) {
        let s = self.monitor_settings;
        let warp = if across && s.warp_on_monitor_change >= 0 {
            s.warp_on_monitor_change as u8
        } else {
            s.warp_on_change_workspace
        };
        if warp > 0
            && let Some(id) = self.preferred(world, to)
        {
            self.warp_to_window(id, warp == 2);
        }
    }

    /// Focuses `monitor`, as Hyprland's `focusmonitor`: the window its workspace
    /// with the focus focused last, with the pointer on it; with none there, the
    /// pointer goes to its middle (macOS keeps the window focus where it was).
    fn focus_monitor(&mut self, world: &World, monitor: Monitor) -> Effect {
        if self.focused == Some(monitor) {
            return Effect::None;
        }
        self.focused = Some(monitor);
        let next = self
            .active(monitor)
            .and_then(|ws| self.preferred(world, ws));
        match next {
            Some(id) => {
                self.warp_to_window(id, false);
                Effect::Focus(id)
            }
            None => {
                self.warp_to_monitor(world, monitor);
                Effect::Relayout
            }
        }
    }

    /// Moves `workspace` (the numbered one the focused display shows when `None`) to
    /// display `to`, as Hyprland's `moveworkspacetomonitor`: shown there if it was
    /// shown, and the focus goes along if it was on the display it left
    /// ([`Tiling::move_workspace`]).
    fn move_workspace_to(
        &mut self,
        world: &World,
        workspace: Option<WorkspaceRef>,
        to: MonitorRef,
        subject: Option<WindowId>,
    ) -> Effect {
        let Some(monitor) = self.command_monitor(world, subject) else {
            return Effect::None;
        };
        let ws = match workspace {
            Some(r) => self.resolve(world, monitor, r),
            None => self.numbered(monitor),
        };
        let Some(ws) = ws else {
            return Effect::None;
        };
        let Some(from) = self.monitor_of(ws) else {
            return Effect::None;
        };
        let Some(to) = self.resolve_monitor(world, monitor, to) else {
            return Effect::None;
        };
        if from == to {
            return Effect::None;
        }
        // As Hyprland's, shown there only if the focus was on the display it left.
        let carry = self.focused == Some(from);
        let shown = self.move_workspace(world, ws, to, carry);
        if shown && carry {
            self.focused = Some(to);
            let next = self.preferred(world, ws);
            self.warp_to_monitor(world, to);
            return Effect::Switched(next);
        }
        Effect::Relayout
    }

    /// Trades the workspaces displays `a` and `b` show, as Hyprland's
    /// `swapactiveworkspaces`.
    fn swap_monitors(
        &mut self,
        world: &World,
        a: MonitorRef,
        b: MonitorRef,
        subject: Option<WindowId>,
    ) -> Effect {
        let Some(monitor) = self.command_monitor(world, subject) else {
            return Effect::None;
        };
        let (Some(a), Some(b)) = (
            self.resolve_monitor(world, monitor, a),
            self.resolve_monitor(world, monitor, b),
        ) else {
            return Effect::None;
        };
        if a == b {
            return Effect::None;
        }
        self.swap_shown(world, a, b)
    }

    /// Trades the numbered workspaces displays `a` and `b` show, as Hyprland's
    /// `swapActiveWorkspaces`: their floating windows keep their place on the
    /// display, and pinned windows stay where they are. If the focus was on one of
    /// them, it goes to the window the workspace that came there focused last.
    fn swap_shown(&mut self, world: &World, a: Monitor, b: Monitor) -> Effect {
        let (Some(wa), Some(wb)) = (self.numbered(a), self.numbered(b)) else {
            return Effect::None;
        };
        let pinned_a = self.pinned_of(wa);
        let pinned_b = self.pinned_of(wb);
        self.shift_floats(world, wa, a, b);
        self.shift_floats(world, wb, b, a);
        self.homes.insert(wa, b);
        self.homes.insert(wb, a);
        self.shown.insert(a, wb.number().unwrap_or(1));
        self.shown.insert(b, wa.number().unwrap_or(1));
        // Pinned windows stay on their display, in the workspace now shown there.
        for id in pinned_a {
            self.floating.insert(id, wb);
        }
        for id in pinned_b {
            self.floating.insert(id, wa);
        }
        self.switches.push(Switch::Shown(a, wb));
        self.switches.push(Switch::Shown(b, wa));
        let next = match self.focused {
            Some(m) if m == a => self.preferred(world, wb),
            Some(m) if m == b => self.preferred(world, wa),
            _ => None,
        };
        Effect::Switched(next)
    }

    /// The pinned windows of `ws`.
    fn pinned_of(&self, ws: Workspace) -> Vec<WindowId> {
        self.floating
            .iter()
            .filter(|&(id, &w)| w == ws && self.pinned.contains(id))
            .map(|(&id, _)| id)
            .collect()
    }

    /// Shows the numbered workspace `to` on its display. If the focused window was
    /// in the workspace hidden for it, focus goes to the window `to` focused last,
    /// else its first tile, else one of its floating windows; with `to` empty, it
    /// stays. A window carried by a move goes along (as Hyprland's follows the
    /// pointer to the workspace shown).
    ///
    /// A special workspace open on the display stays open over `to`, and keeps the
    /// focus in it, as in Hyprland; with `hide` (a switch with
    /// [`SpecialSettings::hide_on_workspace_change`]; not a move, as Hyprland's
    /// `moveToWorkspace` changes the workspace without it), it closes first, and
    /// focus in it goes to `to` as well. Focus on a window hidden for `to` (one open
    /// empty over it, or with [`SpecialSettings::fallthrough`]) goes to `to`.
    fn show_numbered(&mut self, world: &World, to: Workspace, hide: bool) -> Effect {
        let Some(m) = self.monitor_of(to) else {
            return Effect::None;
        };
        let from = self.numbered(m);
        if from == Some(to) {
            return Effect::None;
        }
        if let Some(id) = self.carrying()
            && from.is_some_and(|f| self.floating.get(&id) == Some(&f))
        {
            self.floating.insert(id, to);
        }
        let mut left: Vec<Workspace> = from.into_iter().collect();
        if let Some(s) = self.open_special(m)
            && hide
        {
            left.push(self.hide_special(m, s));
        }
        self.show_on(to, m, true);
        Effect::Switched(self.refocus(world, &left, to))
    }

    /// Opens the special workspace `to` on display `monitor`, over the numbered
    /// one, in place of the special workspace open there (if any); open on another
    /// display, it closes there and comes here, as Hyprland's `setSpecialWorkspace`.
    /// Focus goes to the window `to` focused last, else its first tile, else one of
    /// its floating windows, as Hyprland focuses a special workspace as it opens;
    /// with `to` empty, it stays. Not if the focus asked for last, else the focused
    /// window, is a window out of the workspaces (as a switch of the numbered one,
    /// opening it does not take the focus from another app: a command read from
    /// stdin, a Lua function). A special workspace open there closes; with `to`
    /// empty, focus in it goes to the numbered workspace
    /// ([`Tiling::close_special`]), as Hyprland's refocuses. A window carried by a
    /// move goes along. Nothing if `to` is open there already.
    fn open(&mut self, world: &World, to: Workspace, monitor: Monitor) -> Effect {
        let Some(s) = to.as_special() else {
            return Effect::None;
        };
        let Some(from) = self.active(monitor) else {
            return Effect::None;
        };
        if from == to {
            return Effect::None;
        }
        if let Some(elsewhere) = self.monitor_of(to)
            && elsewhere != monitor
            && self.open_special(elsewhere) == Some(s)
        {
            self.hide_special(elsewhere, s);
            self.shift_floats(world, to, elsewhere, monitor);
        }
        self.homes.insert(to, monitor);
        if let Some(id) = self.carrying()
            && self.floating.get(&id) == Some(&from)
        {
            self.floating.insert(id, to);
        }
        let replaced = from.as_special().map(|old| self.hide_special(monitor, old));
        self.special.insert(monitor, s);
        self.switches.push(Switch::Shown(monitor, to));
        // The focus asked for last, which may not have come yet, else the focused
        // window.
        let latest = self
            .asked
            .last()
            .copied()
            .or_else(|| world.focused_window());
        let here = latest.is_none_or(|f| self.workspace_of(f).is_some());
        let next = here.then(|| self.preferred(world, to)).flatten();
        let numbered = self.numbered(monitor);
        Effect::Switched(next.or_else(|| {
            replaced
                .zip(numbered)
                .and_then(|(old, n)| self.refocus(world, &[old], n))
        }))
    }

    /// Closes the special workspace open on `monitor`. If the focused window was in
    /// it, focus goes to the window the numbered workspace focused last, else its
    /// first tile, else one of its floating windows, as Hyprland's; a pinned window
    /// keeps it. A window carried by a move goes along to the numbered workspace.
    fn close_special(&mut self, world: &World, monitor: Monitor) -> Effect {
        let Some(s) = self.open_special(monitor) else {
            return Effect::None;
        };
        let closed = self.hide_special(monitor, s);
        let Some(to) = self.numbered(monitor) else {
            return Effect::Relayout;
        };
        Effect::Switched(self.refocus(world, &[closed], to))
    }

    /// Closes special workspace `s`, open on `monitor`; returns it. A window carried
    /// by a move goes along to the numbered workspace.
    fn hide_special(&mut self, monitor: Monitor, s: Special) -> Workspace {
        let closed = Workspace::special(s);
        if let Some(id) = self.carrying()
            && self.floating.get(&id) == Some(&closed)
            && let Some(n) = self.numbered(monitor)
        {
            self.floating.insert(id, n);
        }
        self.special.remove(&monitor);
        self.filled.remove(&closed);
        self.switches.push(Switch::Closed(monitor, closed));
        closed
    }

    /// The window to focus once `to` is shown in place of `left`: its preferred one
    /// ([`Tiling::preferred`]) if the focused window, or the focus asked for last
    /// (which may not have come yet), was in one of them; none if it was not, or if
    /// it is a pinned window, which stays shown and keeps the focus (as in Hyprland,
    /// where it has it at once).
    fn refocus(&self, world: &World, left: &[Workspace], to: Workspace) -> Option<WindowId> {
        let latest = self
            .asked
            .last()
            .copied()
            .or_else(|| world.focused_window());
        let leaving = !latest.is_some_and(|f| self.pinned.contains(&f))
            && world
                .focused_window()
                .into_iter()
                .chain(self.asked.last().copied())
                .any(|f| self.workspace_of(f).is_some_and(|ws| left.contains(&ws)));
        if leaving {
            self.preferred(world, to)
        } else {
            None
        }
    }

    /// Shows the numbered workspace `ws` on `monitor`. The pinned windows of the one
    /// shown there before go along, as Hyprland's do; so do those that are away from
    /// it, which come back to the one shown then. With `slide`, the switch animates
    /// ([`Tiling::take_shifts`]): not as a workspace takes the place of one moved
    /// to another display, whose windows are on their way there.
    fn show_on(&mut self, ws: Workspace, monitor: Monitor, slide: bool) {
        let Some(number) = ws.number() else {
            return;
        };
        let before = self.shown(monitor);
        if let Some(before) = before.map(Workspace::numbered)
            && before != ws
        {
            for id in &self.pinned {
                if let Some(w) = self.floating.get_mut(id).or_else(|| self.away.get_mut(id))
                    && *w == before
                {
                    *w = ws;
                }
            }
        }
        if before == Some(number) {
            return;
        }
        self.homes.insert(ws, monitor);
        self.shown.insert(monitor, number);
        self.switches.push(Switch::Shown(monitor, ws));
        if slide && let Some(from) = before {
            self.shifts.push(Shift {
                monitor,
                from,
                to: ws,
            });
        }
    }

    fn preferred(&self, world: &World, ws: Workspace) -> Option<WindowId> {
        self.recent
            .get(&ws)
            .copied()
            .filter(|&id| self.workspace_of(id) == Some(ws) && world.window(id).is_some())
            .or_else(|| {
                self.trees
                    .get(&ws)
                    .and_then(|t| t.dwindle.windows().first().copied())
            })
            .or_else(|| {
                self.floating
                    .iter()
                    .find(|(_, w)| **w == ws)
                    .map(|(id, _)| *id)
            })
    }

    /// Moves `subject` to workspace `to` (counted from the display of its own), then
    /// shows it if `follow` ([`Tiling::move_to_workspace`]).
    fn move_to(
        &mut self,
        world: &World,
        subject: WindowId,
        to: WorkspaceRef,
        follow: bool,
    ) -> Effect {
        let Some(from) = self.workspace_of(subject) else {
            return Effect::None;
        };
        let Some(monitor) = self.monitor_of(from) else {
            return Effect::None;
        };
        let Some(to) = self.resolve(world, monitor, to) else {
            return Effect::None;
        };
        self.move_to_workspace(world, subject, to, follow)
    }

    /// Moves `subject` to workspace `to` (made on the display of its own if it does
    /// not exist yet), then shows it if `follow`. A tile splits the window of that
    /// tree closest to the pointer: the active window is the subject itself, as in
    /// Hyprland's `movetoworkspace`. Without `follow`, a focused subject leaves the
    /// focus to the window its workspace focused last, else to its first tile or one
    /// of its floating windows. A floating window going to a workspace shown on
    /// another display keeps its place on the display, as Hyprland moves it by the
    /// difference of the displays' origins.
    ///
    /// With `follow`, the focus goes along to the display of `to`, with the pointer
    /// on the subject; a special workspace opens there (and the subject is focused
    /// there, as the window it focused last), and a subject that leaves the special
    /// workspace open for a numbered one closes it, even with windows left in it, as
    /// in Hyprland. Without, nothing opens or closes. A pinned window does not go to
    /// a special workspace (Hyprland does not move it).
    fn move_to_workspace(
        &mut self,
        world: &World,
        subject: WindowId,
        to: Workspace,
        follow: bool,
    ) -> Effect {
        let Some(from) = self.workspace_of(subject) else {
            return Effect::None;
        };
        let Some(monitor) = self.monitor_of(from) else {
            return Effect::None;
        };
        if from == to || (to.as_special().is_some() && self.pinned.contains(&subject)) {
            return Effect::None;
        }
        // A special workspace goes where it opens, as Hyprland opens it on the
        // display the window was on.
        let home = match to {
            Workspace::Special(_) if follow => {
                // Open on another display, it closes there and its floating windows
                // come along, as in [`Tiling::open`].
                if let Some(elsewhere) = self.monitor_of(to)
                    && elsewhere != monitor
                    && self.is_shown(to)
                    && let Some(s) = to.as_special()
                {
                    self.hide_special(elsewhere, s);
                    self.shift_floats(world, to, elsewhere, monitor);
                }
                self.homes.insert(to, monitor);
                monitor
            }
            _ => self.home_for(world, to, monitor),
        };
        if self.placed.contains_key(&subject) {
            if let Some(tree) = self.trees.get_mut(&from) {
                tree.dwindle.remove(subject);
            }
            self.insert(world, to, subject, None, None);
        } else {
            self.floating.insert(subject, to);
            if home != monitor && self.is_shown(to) {
                self.shift_window(world, subject, monitor, home);
            }
        }
        self.recent.insert(to, subject);
        if !follow {
            // Out of the last window of the special workspace open, the focus goes
            // to the numbered one under it, which shows once it closes.
            let open = from.as_special().is_some() && self.is_shown(from);
            let next = (world.focused_window() == Some(subject))
                .then(|| {
                    self.preferred(world, from).or_else(|| {
                        open.then(|| {
                            self.numbered(monitor)
                                .and_then(|n| self.preferred(world, n))
                        })
                        .flatten()
                    })
                })
                .flatten();
            return match next {
                Some(next) => Effect::Switched(Some(next)),
                None => Effect::Relayout,
            };
        }
        let effect = match (from.as_special(), to) {
            (Some(s), Workspace::Number(_)) if self.open_special(monitor) == Some(s) => {
                let mut left = vec![self.hide_special(monitor, s)];
                let numbered = self.numbered(monitor);
                if numbered != Some(to) {
                    left.extend(numbered);
                    self.show_on(to, home, true);
                }
                Effect::Switched(self.refocus(world, &left, to))
            }
            (_, Workspace::Number(_)) => self.show_numbered(world, to, false),
            (_, Workspace::Special(_)) => self.open(world, to, home),
        };
        self.focused = Some(home);
        // As Hyprland's `movetoworkspace`, the pointer goes along with the window.
        self.warp_to_window(subject, false);
        let effect = if home != monitor {
            Effect::Switched(Some(subject))
        } else {
            effect
        };
        match effect {
            Effect::None => Effect::Relayout,
            effect => effect,
        }
    }

    /// A floating window keeps its place on the display as it goes from display
    /// `from` to `to`.
    fn shift_window(&mut self, world: &World, id: WindowId, from: Monitor, to: Monitor) {
        let (Some(w), Some(a), Some(b)) = (
            world.window(id),
            Self::display(world, from),
            Self::display(world, to),
        ) else {
            return;
        };
        let start = self.resized.get(&id).map_or(w.frame, |r| r.frame);
        let frame = start.offset(
            b.bounds.origin.x - a.bounds.origin.x,
            b.bounds.origin.y - a.bounds.origin.y,
        );
        self.resize_floating(id, kept_in(frame, b.visible));
    }

    /// Focuses the window in direction `dir` from `subject`, as Hyprland's
    /// `movefocus`: among the windows shown on its display first, then on the
    /// others ([`MonitorSettings::direction_fallback`]); else the display that way
    /// ([`Tiling::focus_monitor`]); else, unless
    /// [`MonitorSettings::no_focus_fallback`], round from the other edge of its
    /// display. The pointer goes to the window focused.
    fn focus_toward(&mut self, world: &World, subject: WindowId, dir: Direction) -> Effect {
        let from = self.frame_of(world, subject);
        let home = self
            .workspace_of(subject)
            .and_then(|ws| self.monitor_of(ws))
            .or_else(|| self.monitor_at(world, from));
        let monitor = |(id, frame): &(WindowId, Rect)| {
            self.workspace_of(*id)
                .and_then(|ws| self.monitor_of(ws))
                .or_else(|| self.monitor_at(world, *frame))
        };
        let (here, others): (Vec<_>, Vec<_>) = self
            .candidates(world, subject)
            .into_iter()
            .partition(|c| monitor(c) == home);
        let fallback = self.monitor_settings.direction_fallback;
        let found = neighbor(from, dir, here.iter().copied())
            .or_else(|| fallback.then(|| neighbor(from, dir, others)).flatten());
        if let Some(id) = found {
            let to = self
                .workspace_of(id)
                .and_then(|ws| self.monitor_of(ws))
                .or(home);
            self.focused = to;
            self.warp_to_window(id, false);
            return Effect::Focus(id);
        }
        let Some(home) = home else {
            return Effect::None;
        };
        if fallback
            && let Some(next) = self.resolve_monitor(world, home, MonitorRef::Direction(dir))
        {
            return self.focus_monitor(world, next);
        }
        if self.monitor_settings.no_focus_fallback {
            return Effect::None;
        }
        // Round from the other edge of the display, unless the window fills it that
        // way.
        let Some(d) = Self::display(world, home) else {
            return Effect::None;
        };
        let b = d.bounds;
        let fills = match dir {
            Direction::Left | Direction::Right => {
                (from.origin.x - b.origin.x).abs() < 2.0
                    && (from.size.width - b.size.width).abs() < 2.0
            }
            Direction::Up | Direction::Down => {
                (from.origin.y - b.origin.y).abs() < 2.0
                    && (from.size.height - b.size.height).abs() < 2.0
            }
        };
        if fills {
            return Effect::None;
        }
        let edge = match dir {
            Direction::Left => Rect::new(b.max_x(), from.origin.y, 1.0, from.size.height),
            Direction::Right => Rect::new(b.origin.x - 1.0, from.origin.y, 1.0, from.size.height),
            Direction::Up => Rect::new(from.origin.x, b.max_y(), from.size.width, 1.0),
            Direction::Down => Rect::new(from.origin.x, b.origin.y - 1.0, from.size.width, 1.0),
        };
        match neighbor(edge, dir, here.iter().copied()) {
            Some(id) if id != subject => {
                self.warp_to_window(id, false);
                Effect::Focus(id)
            }
            _ => Effect::None,
        }
    }

    /// Moves `subject` in direction `dir`, as Hyprland's `movewindow`. A tile goes
    /// where the point just beyond its side in that direction is: into the tree of
    /// the workspace with the focus on the display there, if that is another one
    /// ([`MonitorSettings::direction_fallback`]), splitting the window closest to
    /// that point; else into its own tree there. A floating window goes to the edge
    /// of the visible frame of its display (it does not leave it, as in Hyprland).
    /// The pointer goes along.
    fn move_toward(&mut self, world: &World, subject: WindowId, dir: Direction) -> Effect {
        let frame = self.frame_of(world, subject);
        let Some(ws) = self.workspace_of(subject) else {
            return Effect::None;
        };
        let Some(home) = self.monitor_of(ws) else {
            return Effect::None;
        };
        if !self.placed.contains_key(&subject) {
            let Some(d) = Self::display(world, home) else {
                return Effect::None;
            };
            let w = world.window(subject).map_or(frame, |w| w.frame);
            let from = self.resized.get(&subject).map_or(w, |r| r.frame);
            let v = outset(d.visible, -self.settings.border);
            let mut to = from;
            match dir {
                Direction::Left => to.origin.x = v.origin.x,
                Direction::Right => to.origin.x = v.max_x() - from.size.width,
                Direction::Up => to.origin.y = v.origin.y,
                Direction::Down => to.origin.y = v.max_y() - from.size.height,
            }
            // Not one on its way back from its corner.
            if to == from || self.restore.contains_key(&subject) {
                return Effect::None;
            }
            self.resize_floating(subject, to);
            self.warp_to_window(subject, false);
            return Effect::Relayout;
        }
        // A side on the edge of the layout area reaches the edge of the display, as
        // Hyprland's box "ignoring reserved" stretches over the gaps and bars.
        let mut reach = frame;
        if let (Some(d), Some(area)) = (Self::display(world, home), self.area_of(world, home)) {
            let work = layout::inset(area, self.gaps_of(ws));
            let near = |a: f64, b: f64| (a - b).abs() <= self.settings.border + 1.0;
            let b = d.bounds;
            if near(frame.origin.x, work.origin.x) {
                reach.size.width += reach.origin.x - b.origin.x;
                reach.origin.x = b.origin.x;
            }
            if near(frame.origin.y, work.origin.y) {
                reach.size.height += reach.origin.y - b.origin.y;
                reach.origin.y = b.origin.y;
            }
            if near(frame.max_x(), work.max_x()) {
                reach.size.width = b.max_x() - reach.origin.x;
            }
            if near(frame.max_y(), work.max_y()) {
                reach.size.height = b.max_y() - reach.origin.y;
            }
        }
        let c = reach.center();
        let focal = match dir {
            Direction::Left => Point {
                x: reach.origin.x - 1.0,
                y: c.y,
            },
            Direction::Right => Point {
                x: reach.max_x() + 1.0,
                y: c.y,
            },
            Direction::Up => Point {
                x: c.x,
                y: reach.origin.y - 1.0,
            },
            Direction::Down => Point {
                x: c.x,
                y: reach.max_y() + 1.0,
            },
        };
        let there = self.monitor_near(world, focal).unwrap_or(home);
        let to = if there == home {
            ws
        } else {
            if !self.monitor_settings.direction_fallback {
                return Effect::None;
            }
            // The numbered workspace shown there, as Hyprland's dwindle takes the
            // monitor's active workspace: not a special one open over it.
            let Some(to) = self.numbered(there) else {
                return Effect::None;
            };
            to
        };
        if to == ws
            && self
                .trees
                .get(&ws)
                .is_none_or(|t| t.dwindle.windows().len() < 2)
        {
            return Effect::None;
        }
        if let Some(tree) = self.trees.get_mut(&ws) {
            tree.dwindle.remove(subject);
        }
        self.placed.remove(&subject);
        self.insert(world, to, subject, None, Some(focal));
        self.recent.insert(to, subject);
        self.settle(Some(ws));
        self.settle(Some(to));
        if there != home {
            self.focused = Some(there);
        }
        self.warp_to_window(subject, false);
        Effect::Relayout
    }

    fn frame_of(&self, world: &World, id: WindowId) -> Rect {
        self.targets
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.frame)
            .or_else(|| world.window(id).map(|w| w.frame))
            .unwrap_or_default()
    }

    /// Windows focus can move to: tiled ones of shown workspaces at their targets,
    /// and shown floating windows in scope at their frames. On a Space with a special
    /// workspace open, only its windows, as Hyprland moves the focus within the
    /// focused window's workspace on its monitor: there, focus does not leave the
    /// special workspace, nor go into it from the windows under it (focused with
    /// [`SpecialSettings::fallthrough`]).
    fn candidates(&self, world: &World, subject: WindowId) -> Vec<(WindowId, Rect)> {
        let from = self.workspace_of(subject);
        let home = from.and_then(|ws| self.monitor_of(ws));
        let allowed = |id: WindowId| {
            let Some(ws) = self.workspace_of(id) else {
                return true;
            };
            let m = self.monitor_of(ws);
            match m.and_then(|m| self.open_special(m)) {
                None => true,
                Some(_) if home.is_some() && m == home => {
                    from.and_then(Workspace::as_special).is_some() == ws.as_special().is_some()
                }
                Some(_) => ws.as_special().is_some(),
            }
        };
        let mut out: Vec<(WindowId, Rect)> = self
            .targets
            .iter()
            .filter(|t| {
                t.id != subject && !self.is_parked(t.id) && self.is_tiled(t.id) && allowed(t.id)
            })
            .map(|t| (t.id, t.frame))
            .collect();
        out.extend(
            world
                .windows()
                .filter(|w| {
                    w.id != subject
                        && !self.is_tiled(w.id)
                        && !self.is_parked(w.id)
                        && self.in_scope(world, w.pid)
                        && matches!(world.manage(w.id), Some(Manage::Float(_)))
                        && !hidden(w.frame, world.displays())
                        && allowed(w.id)
                })
                .map(|w| (w.id, w.frame)),
        );
        out
    }
}

impl Resized {
    /// Notes where the window is now; returns whether the frame is still its
    /// target.
    fn follow(&mut self, frame: Rect) -> bool {
        let at_origin = (frame.origin.x - self.frame.origin.x).abs() <= AT_TARGET
            && (frame.origin.y - self.frame.origin.y).abs() <= AT_TARGET;
        if frame.approx_eq(&self.frame, AT_TARGET) {
            self.seen_origin = true;
            self.seen_frame = true;
            return true;
        }
        if self.seen_frame || (self.seen_origin && !at_origin) {
            return false;
        }
        self.seen_origin |= at_origin;
        true
    }
}

/// The display next to `from` in direction `dir` among `displays`, as Hyprland's
/// `directionLookup`: one whose facing side is less than 2 points from `from`'s,
/// sharing the most of it (touching at a corner will do). None that are apart, and
/// it does not go round.
pub fn monitor_toward<D: Borrow<Display>>(
    from: &Display,
    dir: Direction,
    displays: &[D],
) -> Option<Monitor> {
    const STICKS: f64 = 2.0;
    let a = from.bounds;
    let sticks = |x: f64, y: f64| (x - y).abs() < STICKS;
    let shared = |a0: f64, a1: f64, b0: f64, b1: f64| (a1.min(b1) - a0.max(b0)).max(0.0);
    let mut best: Option<(f64, Monitor)> = None;
    for d in displays {
        let d = d.borrow();
        if d.monitor == from.monitor {
            continue;
        }
        let b = d.bounds;
        let length = match dir {
            Direction::Left if sticks(a.origin.x, b.max_x()) => {
                shared(a.origin.y, a.max_y(), b.origin.y, b.max_y())
            }
            Direction::Right if sticks(a.max_x(), b.origin.x) => {
                shared(a.origin.y, a.max_y(), b.origin.y, b.max_y())
            }
            Direction::Up if sticks(a.origin.y, b.max_y()) => {
                shared(a.origin.x, a.max_x(), b.origin.x, b.max_x())
            }
            Direction::Down if sticks(a.max_y(), b.origin.y) => {
                shared(a.origin.x, a.max_x(), b.origin.x, b.max_x())
            }
            _ => continue,
        };
        if best.is_none_or(|(l, _)| length > l) {
            best = Some((length, d.monitor));
        }
    }
    best.map(|(_, m)| m)
}

/// `frame` grown by `dx` points across and `dy` down about its centre (shrunk when
/// negative), as Hyprland resizes floating windows. It grows no larger than
/// `visible` (the visible frame of its display) and shrinks no smaller than
/// [`MIN_FLOATING`], and a side that was inside `visible` stays inside. Whole points.
fn grown(frame: Rect, dx: f64, dy: f64, visible: Rect) -> Rect {
    let (x, width) = grown_along(
        frame.origin.x,
        frame.size.width,
        dx,
        visible.origin.x,
        visible.max_x(),
    );
    let (y, height) = grown_along(
        frame.origin.y,
        frame.size.height,
        dy,
        visible.origin.y,
        visible.max_y(),
    );
    Rect::new(x, y, width, height)
}

/// [`grown`] on one axis: the start and length of a span from `start`, `length`
/// long, in a visible span from `low` to `high`.
fn grown_along(start: f64, length: f64, delta: f64, low: f64, high: f64) -> (f64, f64) {
    let new = if delta >= 0.0 {
        (length + delta).min(length.max(high - low))
    } else {
        (length + delta).max(length.min(MIN_FLOATING))
    };
    if (new - length).abs() < 0.5 {
        return (start, length);
    }
    let new = new.round();
    let mut at = (start - (new - length) / 2.0).round();
    if new > length {
        if start >= low - AT_TARGET && at < low {
            at = low;
        }
        if start + length <= high + AT_TARGET && at + new > high {
            at = (high - new).max(low);
        }
    }
    (at, new)
}

/// The workspace `to` names, counted from `shown`, the number its display shows
/// ([`Tiling::shown`]); `numbers` gives the numbers that display can show
/// ([`Tiling::numbers_for`]), for the `r` selectors.
pub fn resolve_workspace(
    to: WorkspaceRef,
    shown: Option<u8>,
    numbers: impl FnOnce() -> Vec<u8>,
) -> Option<Workspace> {
    match to {
        WorkspaceRef::Number(n) => (1..=workspace::COUNT)
            .contains(&n)
            .then_some(Workspace::numbered(n)),
        WorkspaceRef::Relative(by) => {
            let from = i16::from(shown.unwrap_or(1));
            Some(Workspace::numbered(
                (from + i16::from(by)).clamp(1, i16::from(workspace::COUNT)) as u8,
            ))
        }
        WorkspaceRef::OnMonitor(by) => {
            let numbers = numbers();
            let from = shown.unwrap_or(1);
            let steps = usize::from(by.unsigned_abs());
            let n = if by >= 0 {
                let after: Vec<u8> = numbers.iter().copied().filter(|&n| n > from).collect();
                match steps {
                    0 => Some(from),
                    _ => after
                        .get(steps - 1)
                        .or(after.last())
                        .copied()
                        .or(Some(from)),
                }
            } else {
                numbers
                    .iter()
                    .copied()
                    .filter(|&n| n < from)
                    .rev()
                    .nth(steps - 1)
                    .or_else(|| numbers.first().copied())
            };
            n.map(Workspace::numbered)
        }
        WorkspaceRef::OnMonitorAt(at) => {
            let at = usize::try_from(at).ok()?.checked_sub(1)?;
            numbers().get(at).map(|&n| Workspace::numbered(n))
        }
        WorkspaceRef::Special(s) => Some(Workspace::special(s)),
    }
}

/// The display among `displays` (in their order) that a selector names on its own:
/// by index, by UUID (any case) or name, or by the start of its name. `None` for the
/// selectors counted from another display.
pub fn monitor_named<D: Borrow<Display>>(displays: &[D], selector: MonitorRef) -> Option<Monitor> {
    let mut displays = displays.iter().map(Borrow::borrow);
    match selector {
        MonitorRef::Index(i) => displays.nth(usize::from(i)).map(|d| d.monitor),
        MonitorRef::Named(name) => {
            let name = name.text();
            displays
                .clone()
                .find(|d| d.monitor.uuid().eq_ignore_ascii_case(&name))
                .or_else(|| displays.find(|d| d.name == *name))
                .map(|d| d.monitor)
        }
        MonitorRef::Desc(prefix) => {
            let prefix = prefix.text();
            displays
                .find(|d| d.name.starts_with(&*prefix))
                .map(|d| d.monitor)
        }
        MonitorRef::Direction(_) | MonitorRef::Relative(_) | MonitorRef::Current => None,
    }
}

/// The display among `displays` (in their order) that `selector` names, counted
/// from `from` where it says so.
pub fn resolve_monitor<D: Borrow<Display>>(
    displays: &[D],
    from: Option<Monitor>,
    selector: MonitorRef,
) -> Option<Monitor> {
    match selector {
        MonitorRef::Current => from,
        MonitorRef::Direction(dir) => {
            let from = displays
                .iter()
                .map(Borrow::borrow)
                .find(|d| Some(d.monitor) == from)?;
            monitor_toward(from, dir, displays)
        }
        MonitorRef::Relative(by) => {
            let i = displays
                .iter()
                .position(|d| Some(d.borrow().monitor) == from)?;
            let n = displays.len() as i64;
            let to = (i as i64 + i64::from(by)).rem_euclid(n);
            displays.get(to as usize).map(|d| d.borrow().monitor)
        }
        _ => monitor_named(displays, selector),
    }
}

/// The display among `displays` that holds `at`, else the closest one, as
/// Hyprland's `closestTo`.
pub fn monitor_near(displays: &[&Display], at: Point) -> Option<Monitor> {
    if let Some(d) = displays.iter().find(|d| d.bounds.contains(at)) {
        return Some(d.monitor);
    }
    let distance = |r: Rect| {
        let dx = (r.origin.x - at.x).max(at.x - r.max_x()).max(0.0);
        let dy = (r.origin.y - at.y).max(at.y - r.max_y()).max(0.0);
        dx * dx + dy * dy
    };
    displays
        .iter()
        .min_by(|a, b| distance(a.bounds).total_cmp(&distance(b.bounds)))
        .map(|d| d.monitor)
}

/// What a window rule's `class` matches for an app: its bundle id, or its name
/// when it has none.
pub fn class_of(app: &AppInfo) -> &str {
    app.bundle_id.as_deref().unwrap_or(&app.name)
}

/// Whether a window can float at `size`: at least 5 points on each axis, as Hyprland
/// takes a last floating size. A smaller one (a window not drawn yet) would float
/// out of sight.
fn floats_at(size: Size) -> bool {
    size.width >= 5.0 && size.height >= 5.0
}

/// `frame` moved into `visible`, and shrunk to it where it is larger.
fn kept_in(frame: Rect, visible: Rect) -> Rect {
    let along = |start: f64, length: f64, low: f64, high: f64| {
        let length = length.min(high - low);
        (start.min(high - length).max(low), length)
    };
    let (x, width) = along(
        frame.origin.x,
        frame.size.width,
        visible.origin.x,
        visible.max_x(),
    );
    let (y, height) = along(
        frame.origin.y,
        frame.size.height,
        visible.origin.y,
        visible.max_y(),
    );
    Rect::new(x, y, width, height)
}

/// The target of a window at `frame` that is parked on `display`:
/// its corner ([`park`]), or where it is if it shows no more than a sliver anyway.
/// Apps move a window parked by WindowServer up until its title bar is on the screen
/// (AppKit, 31 points for the fixture's), keeping it a point across; that stands.
fn parked(frame: Rect, display: &Display, displays: &[Display], others: &[Rect]) -> Rect {
    if hidden(frame, displays) {
        frame
    } else {
        park(display, frame.size, others)
    }
}

/// Targets for laid-out tiles, less the border.
fn push_tiles(world: &World, frames: &[(WindowId, Rect)], border: f64, out: &mut Vec<Target>) {
    for &(id, frame) in frames {
        if let Some(w) = world.window(id) {
            out.push(Target {
                id,
                pid: w.pid,
                frame: outset(frame, -border),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{ActivationPolicy, Display, DisplayId, Event, ServerWindow, WindowTags};

    const STANDARD: u64 = WindowTags::DOCUMENT | WindowTags::TILE_CAPABLE;
    const VISIBLE: Rect = Rect::new(0.0, 30.0, 1000.0, 600.0);
    const GAPS: Gaps = Gaps::even(5.0, 0.0);

    #[test]
    fn the_whole_scope_takes_regular_apps_but_the_excluded_ones_and_its_own() {
        let app = |pid, bundle: Option<&str>, policy| AppInfo {
            pid: Pid(pid),
            bundle_id: bundle.map(Into::into),
            name: String::new(),
            policy,
            hidden: false,
        };
        let scope = Scope::all(["com.example.excluded".to_owned()], Pid(99));
        let regular = ActivationPolicy::Regular;
        assert!(scope.contains(&app(1, Some("com.example.app"), regular)));
        assert!(scope.contains(&app(2, None, regular)));
        assert!(!scope.contains(&app(3, Some("com.example.excluded"), regular)));
        assert!(!scope.contains(&app(99, None, regular)));
        assert!(!scope.contains(&app(
            4,
            Some("com.example.agent"),
            ActivationPolicy::Accessory
        )));
    }

    fn world() -> World {
        let mut world = World::new();
        world.apply(Event::DisplaysChanged(vec![Display {
            id: DisplayId(1),
            monitor: Monitor::named(&format!("{}", 1)),
            name: String::new(),
            bounds: Rect::new(0.0, 0.0, 1000.0, 630.0),
            visible: VISIBLE,
            current_space: Some(SpaceId(7)),
            scale: 1.0,
        }]));
        for (pid, bundle) in [(10, "dev.meguri.fixture"), (20, "com.example.other")] {
            world.apply(Event::AppLaunched {
                app: AppInfo {
                    pid: Pid(pid),
                    bundle_id: Some(bundle.into()),
                    name: bundle.into(),
                    policy: ActivationPolicy::Regular,
                    hidden: false,
                },
                initial: true,
            });
        }
        world.apply(Event::InitialAppsListed);
        world
    }

    fn open(world: &mut World, id: u32, pid: i32, tags: u64) {
        world.apply(Event::ServerWindows {
            windows: vec![ServerWindow {
                id: WindowId(id),
                pid: Pid(pid),
                bounds: Rect::new(100.0, 100.0, 300.0, 200.0),
                level: 0,
                alpha: 1.0,
                parent: None,
                tags: WindowTags(tags),
                on_screen: true,
                title: None,
            }],
            titles: true,
        });
    }

    fn tiling() -> Tiling {
        Tiling::new(
            Scope::bundles(["dev.meguri.fixture".to_owned()]),
            Settings {
                gaps: GAPS,
                rules: Vec::new(),
                area: None,
                border: 0.0,
            },
        )
    }

    fn frames(t: &mut Tiling, world: &World) -> Vec<(u32, Rect)> {
        t.update(world).iter().map(|t| (t.id.0, t.frame)).collect()
    }

    #[test]
    fn tiled_windows_keep_their_border_inside_their_share() {
        let mut world = world();
        let mut t = Tiling::new(
            Scope::bundles(["dev.meguri.fixture".to_owned()]),
            Settings {
                gaps: GAPS,
                rules: Vec::new(),
                border: 2.0,
                area: None,
            },
        );
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        // Shares of 495 + 10 + 495; the borders' outer edges keep the gap.
        assert_eq!(
            frames(&mut t, &world),
            [
                (1, Rect::new(2.0, 32.0, 491.0, 596.0)),
                (2, Rect::new(507.0, 32.0, 491.0, 596.0)),
            ]
        );
    }

    #[test]
    fn only_tileable_windows_of_apps_in_scope_are_placed() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 20, STANDARD);
        open(&mut world, 3, 10, WindowTags::DOCUMENT); // fixed size: floats
        assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
    }

    #[test]
    fn windows_leave_and_rejoin_the_tree() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        let both = frames(&mut t, &world);
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].1, Rect::new(0.0, 30.0, 495.0, 600.0));
        open(&mut world, 2, 10, STANDARD | WindowTags::MINIATURIZED);
        assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
        open(&mut world, 2, 10, STANDARD);
        assert_eq!(frames(&mut t, &world), both);
        world.apply(Event::Server {
            notice: crate::ServerNotice::Destroyed,
            id: WindowId(1),
        });
        assert_eq!(frames(&mut t, &world), [(2, VISIBLE)]);
    }

    #[test]
    fn workspace_rules_set_the_gaps_by_the_tiles_a_workspace_has() {
        let mut world = world();
        let across = |x| crate::layout::Sides {
            top: 0.0,
            right: x,
            bottom: 0.0,
            left: x,
        };
        let rule = |filter, x| GapRule {
            filter: crate::Filter::parse(filter).unwrap(),
            inner: None,
            outer: Some(across(x)),
        };
        let mut t = Tiling::new(
            Scope::bundles(["dev.meguri.fixture".to_owned()]),
            Settings {
                gaps: GAPS,
                rules: vec![rule("w[tv1]", 300.0), rule("w[tv2]", 150.0)],
                area: None,
                border: 0.0,
            },
        );
        open(&mut world, 1, 10, STANDARD);
        let alone = [(1, Rect::new(300.0, 30.0, 400.0, 600.0))];
        assert_eq!(frames(&mut t, &world), alone);
        // A floating window is not a tile.
        open(&mut world, 3, 10, WindowTags::DOCUMENT);
        assert_eq!(frames(&mut t, &world), alone);
        open(&mut world, 2, 10, STANDARD);
        assert_eq!(
            frames(&mut t, &world),
            [
                (1, Rect::new(150.0, 30.0, 345.0, 600.0)),
                (2, Rect::new(505.0, 30.0, 345.0, 600.0)),
            ]
        );
        open(&mut world, 4, 10, STANDARD);
        let three = frames(&mut t, &world);
        assert_eq!(three.len(), 3);
        assert!(
            three.iter().any(|(_, r)| r.origin.x == 0.0),
            "no rule: gaps_out 0"
        );
        open(&mut world, 4, 10, STANDARD | WindowTags::MINIATURIZED);
        open(&mut world, 2, 10, STANDARD | WindowTags::MINIATURIZED);
        assert_eq!(frames(&mut t, &world), alone);
    }

    #[test]
    fn a_new_tile_goes_where_the_gaps_before_it_put_the_boxes() {
        // One tile has a tall box (400 x 600), two a wide one: as in Hyprland, the
        // box laid out so far decides the half, so the pointer at the top right puts
        // the new window in the first half, which two tiles lay out on the left.
        let mut world = world();
        let rule = |filter, x| GapRule {
            filter: crate::Filter::parse(filter).unwrap(),
            inner: None,
            outer: Some(crate::layout::Sides {
                top: 0.0,
                right: x,
                bottom: 0.0,
                left: x,
            }),
        };
        let mut t = Tiling::new(
            Scope::bundles(["dev.meguri.fixture".to_owned()]),
            Settings {
                gaps: GAPS,
                rules: vec![rule("w[t1]", 300.0)],
                area: None,
                border: 0.0,
            },
        );
        t.set_pointer(Box::new(|| Some(Point { x: 990.0, y: 40.0 })));
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        open(&mut world, 2, 10, STANDARD);
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [
                (1, Rect::new(505.0, 30.0, 495.0, 600.0)),
                (2, Rect::new(0.0, 30.0, 495.0, 600.0)),
            ]
        );
    }

    #[test]
    fn a_layout_area_overrides_the_visible_frame_of_its_display() {
        let mut world = world();
        let area = Rect::new(600.0, 300.0, 300.0, 200.0);
        let mut t = Tiling::new(
            Scope::bundles(["dev.meguri.fixture".to_owned()]),
            Settings {
                gaps: GAPS,
                rules: Vec::new(),
                area: Some(area),
                border: 0.0,
            },
        );
        open(&mut world, 1, 10, STANDARD);
        assert_eq!(frames(&mut t, &world), [(1, area)]);
        // Windows on another display are not laid out at all.
        let mut world2 = World::new();
        world2.apply(Event::DisplaysChanged(vec![Display {
            id: DisplayId(2),
            monitor: Monitor::named(&format!("{}", 2)),
            name: String::new(),
            bounds: Rect::new(2000.0, 0.0, 1000.0, 630.0),
            visible: Rect::new(2000.0, 30.0, 1000.0, 600.0),
            current_space: Some(SpaceId(8)),
            scale: 1.0,
        }]));
        let mut t = Tiling::new(
            Scope::bundles(["dev.meguri.fixture".to_owned()]),
            Settings {
                gaps: GAPS,
                rules: Vec::new(),
                area: Some(area),
                border: 0.0,
            },
        );
        launch_fixture(&mut world2);
        open_at(&mut world2, 1, Rect::new(2100.0, 100.0, 300.0, 200.0));
        assert_eq!(frames(&mut t, &world2), []);
    }

    fn launch_fixture(world: &mut World) {
        world.apply(Event::AppLaunched {
            app: AppInfo {
                pid: Pid(10),
                bundle_id: Some("dev.meguri.fixture".into()),
                name: "fixture".into(),
                policy: ActivationPolicy::Regular,
                hidden: false,
            },
            initial: true,
        });
        world.apply(Event::InitialAppsListed);
    }

    fn open_at(world: &mut World, id: u32, bounds: Rect) {
        world.apply(Event::ServerWindows {
            windows: vec![ServerWindow {
                id: WindowId(id),
                pid: Pid(10),
                bounds,
                level: 0,
                alpha: 1.0,
                parent: None,
                tags: WindowTags(STANDARD),
                on_screen: true,
                title: None,
            }],
            titles: true,
        });
    }

    fn open_with(world: &mut World, id: u32, tags: u64, bounds: Rect) {
        world.apply(Event::ServerWindows {
            windows: vec![ServerWindow {
                id: WindowId(id),
                pid: Pid(10),
                bounds,
                level: 0,
                alpha: 1.0,
                parent: None,
                tags: WindowTags(tags),
                on_screen: true,
                title: None,
            }],
            titles: true,
        });
    }

    #[test]
    fn each_display_lays_out_the_workspace_it_shows() {
        let mut world = World::new();
        let visible = |x| Rect::new(x, 30.0, 1000.0, 600.0);
        world.apply(Event::DisplaysChanged(vec![
            Display {
                id: DisplayId(1),
                monitor: Monitor::named(&format!("{}", 1)),
                name: String::new(),
                bounds: Rect::new(0.0, 0.0, 1000.0, 630.0),
                visible: visible(0.0),
                current_space: Some(SpaceId(7)),
                scale: 1.0,
            },
            Display {
                id: DisplayId(2),
                monitor: Monitor::named(&format!("{}", 2)),
                name: String::new(),
                bounds: Rect::new(1000.0, 0.0, 1000.0, 630.0),
                visible: visible(1000.0),
                current_space: Some(SpaceId(7)),
                scale: 1.0,
            },
        ]));
        launch_fixture(&mut world);
        open_at(&mut world, 1, Rect::new(100.0, 100.0, 300.0, 200.0));
        open_at(&mut world, 2, Rect::new(1100.0, 100.0, 300.0, 200.0));
        let mut t = tiling();
        let targets = frames(&mut t, &world);
        assert_eq!(sorted(targets), [(1, visible(0.0)), (2, visible(1000.0))]);
        assert_eq!(t.shown(Monitor::named("1")), Some(1));
        assert_eq!(t.shown(Monitor::named("2")), Some(2));
        assert_eq!(t.workspace_of(WindowId(2)), Some(Workspace::numbered(2)));
    }

    #[test]
    fn a_window_on_no_display_is_not_tiled() {
        let mut world = world();
        let mut t = tiling();
        open_with(
            &mut world,
            1,
            STANDARD,
            Rect::new(5000.0, 5000.0, 300.0, 200.0),
        );
        assert_eq!(frames(&mut t, &world), []);
        // Half on screen: tiled on that display.
        open_with(
            &mut world,
            1,
            STANDARD,
            Rect::new(900.0, 100.0, 300.0, 200.0),
        );
        assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
    }

    #[test]
    fn new_windows_split_the_focused_window() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        open(&mut world, 2, 10, STANDARD);
        t.update(&world);
        world.apply(Event::AppActivated(Pid(10)));
        world.apply(Event::FocusedWindowChanged {
            pid: Pid(10),
            id: Some(WindowId(1)),
        });
        t.update(&world);
        open(&mut world, 3, 10, STANDARD);
        let after = frames(&mut t, &world);
        let frame = |id| after.iter().find(|(w, _)| *w == id).unwrap().1;
        // 1 over 3 on the left, 2 on the right.
        assert_eq!(frame(1), Rect::new(0.0, 30.0, 495.0, 295.0));
        assert_eq!(frame(3), Rect::new(0.0, 335.0, 495.0, 295.0));
        assert_eq!(frame(2), Rect::new(505.0, 30.0, 495.0, 600.0));
    }

    #[test]
    fn a_window_focused_as_it_opens_splits_the_one_focused_before() {
        let mut world = world();
        let mut t = tiling();
        tiles(&mut t, &mut world, &[1, 2]);
        t.set_pointer(Box::new(|| Some(Point { x: 600.0, y: 100.0 })));
        focus(&mut world, 2);
        t.update(&world);
        // 3 opens focused: it splits 2, the active window before it, on the side of
        // the pointer (2 is taller than wide, the pointer above its middle).
        open(&mut world, 3, 10, STANDARD);
        focus(&mut world, 3);
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [
                (1, Rect::new(0.0, 30.0, 495.0, 600.0)),
                (2, Rect::new(505.0, 335.0, 495.0, 295.0)),
                (3, Rect::new(505.0, 30.0, 495.0, 295.0)),
            ]
        );
    }

    #[test]
    fn without_an_active_tile_a_new_window_splits_the_one_by_the_pointer() {
        let mut world = world();
        let mut t = tiling();
        t.set_pointer(Box::new(|| Some(Point { x: 900.0, y: 600.0 })));
        tiles(&mut t, &mut world, &[1, 2, 3]);
        // Nothing focused: 3 (bottom right) is under the pointer, and the new window
        // takes its right half.
        open(&mut world, 4, 10, STANDARD);
        let after = sorted(frames(&mut t, &world));
        assert_eq!(after[2], (3, Rect::new(505.0, 335.0, 240.0, 295.0)));
        assert_eq!(after[3], (4, Rect::new(755.0, 335.0, 245.0, 295.0)));
        // A window moved to another workspace is the active one itself: it splits
        // the window by the pointer there, on the pointer's side.
        focus(&mut world, 1);
        t.update(&world);
        t.command(
            &world,
            Command::MoveToWorkspace {
                to: WorkspaceRef::Number(2),
                follow: true,
            },
            Some(WindowId(1)),
        );
        focus(&mut world, 2);
        t.update(&world);
        t.command(
            &world,
            Command::MoveToWorkspace {
                to: WorkspaceRef::Number(2),
                follow: true,
            },
            Some(WindowId(2)),
        );
        assert_eq!(
            sorted(frames(&mut t, &world))[..2],
            [
                (1, Rect::new(0.0, 30.0, 495.0, 600.0)),
                (2, Rect::new(505.0, 30.0, 495.0, 600.0)),
            ]
        );
    }

    #[test]
    fn focus_reaches_floating_windows_in_scope() {
        let mut world = world();
        let mut t = Tiling::new(
            Scope::bundles(["dev.meguri.fixture".to_owned()]),
            Settings {
                gaps: GAPS,
                rules: Vec::new(),
                area: Some(Rect::new(0.0, 30.0, 500.0, 600.0)),
                border: 0.0,
            },
        );
        open(&mut world, 1, 10, STANDARD);
        open_with(
            &mut world,
            2,
            WindowTags::DOCUMENT,
            Rect::new(600.0, 100.0, 300.0, 200.0),
        );
        t.update(&world);
        assert_eq!(
            t.command(&world, Command::Focus(Direction::Right), Some(WindowId(1))),
            Effect::Focus(WindowId(2))
        );
        assert_eq!(
            t.command(&world, Command::Focus(Direction::Left), Some(WindowId(2))),
            Effect::Focus(WindowId(1))
        );
    }

    #[test]
    fn commands_never_act_on_windows_out_of_scope() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 20, STANDARD);
        t.update(&world);
        for command in [
            Command::Float(Toggle::Toggle),
            Command::Swap(Direction::Left),
            Command::Focus(Direction::Left),
        ] {
            assert_eq!(t.command(&world, command, Some(WindowId(2))), Effect::None);
        }
        // No focused window: nothing to act on.
        assert_eq!(
            t.command(&world, Command::Float(Toggle::Toggle), None),
            Effect::None
        );
    }

    #[test]
    fn toggling_float_removes_and_restores_a_tile() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        let both = frames(&mut t, &world);
        settle(&mut t, &mut world);
        assert_eq!(
            t.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(2))),
            Effect::Relayout
        );
        // It floats around its tile's centre, at the size its app opened it at.
        assert_eq!(
            frames(&mut t, &world),
            [(1, VISIBLE), (2, Rect::new(603.0, 230.0, 300.0, 200.0))]
        );
        assert_eq!(
            t.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(2))),
            Effect::Relayout
        );
        assert_eq!(frames(&mut t, &world), both);
        // A fixed-size window floats until the user tiles it.
        open(&mut world, 3, 10, WindowTags::DOCUMENT);
        assert_eq!(
            t.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(3))),
            Effect::Relayout
        );
        assert_eq!(frames(&mut t, &world).len(), 3);
        settle(&mut t, &mut world);
        assert_eq!(
            t.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(3))),
            Effect::Relayout
        );
        assert_eq!(frames(&mut t, &world), both);
    }

    #[test]
    fn swap_and_focus_follow_the_layout() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        open(&mut world, 2, 10, STANDARD);
        t.update(&world);
        open(&mut world, 3, 10, STANDARD);
        // 1 | 2 over 3, since 3 splits the last window inserted.
        let before = frames(&mut t, &world);
        assert_eq!(
            t.command(&world, Command::Focus(Direction::Right), Some(WindowId(1))),
            Effect::Focus(WindowId(2))
        );
        assert_eq!(
            t.command(&world, Command::Focus(Direction::Up), Some(WindowId(3))),
            Effect::Focus(WindowId(2))
        );
        assert_eq!(
            t.command(&world, Command::Swap(Direction::Left), Some(WindowId(3))),
            Effect::Relayout
        );
        let after = frames(&mut t, &world);
        let frame = |list: &[(u32, Rect)], id| list.iter().find(|(w, _)| *w == id).unwrap().1;
        assert_eq!(frame(&after, 3), frame(&before, 1));
        assert_eq!(frame(&after, 1), frame(&before, 3));
        assert_eq!(
            t.command(&world, Command::Swap(Direction::Up), Some(WindowId(2))),
            Effect::None
        );
    }

    #[test]
    fn resizing_a_tile_moves_the_dividers_next_to_it() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        assert_eq!(
            t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(1))),
            Effect::None,
            "alone, it fills the area"
        );
        open(&mut world, 2, 10, STANDARD);
        t.update(&world);
        assert_eq!(
            t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(1))),
            Effect::Relayout
        );
        assert_eq!(
            frames(&mut t, &world),
            [
                (1, Rect::new(0.0, 30.0, 545.0, 600.0)),
                (2, Rect::new(555.0, 30.0, 445.0, 600.0)),
            ]
        );
        // A positive resize of the window on the right moves the same divider right,
        // as in Hyprland: that one shrinks, and this one grows further.
        assert_eq!(
            t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(2))),
            Effect::Relayout
        );
        assert_eq!(
            frames(&mut t, &world),
            [
                (1, Rect::new(0.0, 30.0, 595.0, 600.0)),
                (2, Rect::new(605.0, 30.0, 395.0, 600.0)),
            ]
        );
        // Only the axis given moves.
        assert_eq!(
            t.command(&world, Command::Resize { x: 0, y: 50 }, Some(WindowId(2))),
            Effect::None,
            "no split on top of the other"
        );
        // Out of scope: nothing.
        open(&mut world, 3, 20, STANDARD);
        assert_eq!(
            t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(3))),
            Effect::None
        );
    }

    #[test]
    fn resizing_a_floating_window_grows_it_about_its_centre_until_it_is_moved() {
        let mut world = world();
        let mut t = tiling();
        let at = Rect::new(600.0, 100.0, 300.0, 200.0);
        open_with(&mut world, 1, STANDARD, at);
        float_at(&mut t, &mut world, 1, at);
        assert_eq!(frames(&mut t, &world), []);
        assert_eq!(
            t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(1))),
            Effect::Relayout
        );
        let grown = Rect::new(575.0, 75.0, 350.0, 250.0);
        assert_eq!(frames(&mut t, &world), [(1, grown)]);
        // A second press before the window got there adds to the first.
        t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(1)));
        let twice = Rect::new(550.0, 50.0, 400.0, 300.0);
        assert_eq!(frames(&mut t, &world), [(1, twice)]);
        // Moved there, then resized: the target stays while it is there.
        open_with(
            &mut world,
            1,
            STANDARD,
            Rect::new(550.0, 50.0, 300.0, 200.0),
        );
        assert_eq!(frames(&mut t, &world), [(1, twice)]);
        open_with(&mut world, 1, STANDARD, twice);
        assert_eq!(frames(&mut t, &world), [(1, twice)]);
        // Resized by the user afterwards: left alone, and the next press starts
        // from there.
        let dragged = Rect::new(550.0, 50.0, 420.0, 300.0);
        open_with(&mut world, 1, STANDARD, dragged);
        assert_eq!(frames(&mut t, &world), []);
        t.command(
            &world,
            Command::Resize { x: -50, y: -50 },
            Some(WindowId(1)),
        );
        assert_eq!(
            frames(&mut t, &world),
            [(1, Rect::new(575.0, 75.0, 370.0, 250.0))]
        );
        // Kept at another size by its app, then moved by the user: left alone.
        open_with(
            &mut world,
            1,
            STANDARD,
            Rect::new(575.0, 75.0, 400.0, 280.0),
        );
        assert_eq!(frames(&mut t, &world).len(), 1);
        open_with(&mut world, 1, STANDARD, Rect::new(10.0, 40.0, 400.0, 280.0));
        assert_eq!(frames(&mut t, &world), []);
    }

    #[test]
    fn fixed_size_and_parked_floating_windows_are_not_resized() {
        let mut world = world();
        let mut t = tiling();
        let at = Rect::new(600.0, 100.0, 300.0, 200.0);
        open_with(&mut world, 1, WindowTags::DOCUMENT, at);
        open_with(&mut world, 2, STANDARD, at);
        float_at(&mut t, &mut world, 2, at);
        assert_eq!(
            t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(1))),
            Effect::None
        );
        assert_eq!(
            t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(2))),
            Effect::Relayout
        );
        // Hiding its workspace drops the resize: it comes back where it was.
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        assert_eq!(sorted(frames(&mut t, &world)), [(1, PARKED), (2, PARKED)]);
        assert_eq!(
            t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(2))),
            Effect::None
        );
        open_with(&mut world, 2, STANDARD, PARKED);
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(1)), None);
        open_with(&mut world, 1, WindowTags::DOCUMENT, PARKED);
        assert_eq!(sorted(frames(&mut t, &world)), [(1, at), (2, at)]);
        // On its way back from its corner: not yet.
        assert_eq!(
            t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(2))),
            Effect::None
        );
        open_with(&mut world, 2, STANDARD, at);
        assert_eq!(frames(&mut t, &world), [(1, at)]);
    }

    #[test]
    fn floating_windows_grow_within_the_visible_frame_and_shrink_to_a_minimum() {
        // At the top-left corner: grows right and down.
        assert_eq!(
            grown(Rect::new(0.0, 30.0, 300.0, 200.0), 50.0, 50.0, VISIBLE),
            Rect::new(0.0, 30.0, 350.0, 250.0)
        );
        // No wider than the visible frame; a side already outside may stay so.
        assert_eq!(
            grown(Rect::new(100.0, 100.0, 990.0, 200.0), 50.0, 50.0, VISIBLE),
            Rect::new(95.0, 75.0, 1000.0, 250.0)
        );
        assert_eq!(
            grown(Rect::new(0.0, 30.0, 1000.0, 600.0), 50.0, 50.0, VISIBLE),
            Rect::new(0.0, 30.0, 1000.0, 600.0)
        );
        assert_eq!(
            grown(Rect::new(100.0, 100.0, 30.0, 300.0), -50.0, -50.0, VISIBLE),
            Rect::new(105.0, 125.0, 20.0, 250.0)
        );
        // Already smaller than the minimum: kept, fractions and all.
        let small = Rect::new(100.5, 100.0, 10.0, 300.0);
        assert_eq!(
            grown(small, -50.0, -50.0, VISIBLE),
            Rect::new(100.5, 125.0, 10.0, 250.0)
        );
    }

    fn tiles(t: &mut Tiling, world: &mut World, ids: &[u32]) {
        for &id in ids {
            open(world, id, 10, STANDARD);
            t.update(world);
        }
    }

    fn at(x: f64, y: f64) -> Point {
        Point { x, y }
    }

    #[test]
    fn dragging_a_tile_moves_the_sides_nearest_the_press() {
        let mut world = world();
        let mut t = tiling();
        tiles(&mut t, &mut world, &[1, 2]);
        // In the upper left quarter of 2: its left side follows; its top is the
        // border of the area.
        assert!(t.begin_drag(&world, Grab::Resize, WindowId(2), at(600.0, 100.0)));
        assert_eq!(t.dragging(), Some((WindowId(2), Grab::Resize)));
        assert_eq!(t.drag_to(&world, at(550.0, 90.0)), Effect::Relayout);
        assert_eq!(
            frames(&mut t, &world),
            [
                (1, Rect::new(0.0, 30.0, 445.0, 600.0)),
                (2, Rect::new(455.0, 30.0, 545.0, 600.0)),
            ]
        );
        // From where the press was, not from the last position.
        t.drag_to(&world, at(700.0, 300.0));
        assert_eq!(
            frames(&mut t, &world)[0].1,
            Rect::new(0.0, 30.0, 595.0, 600.0)
        );
        assert_eq!(t.drag_to(&world, at(700.0, 100.0)), Effect::None);
        assert_eq!(t.end_drag(&world), Some((WindowId(2), Grab::Resize)));
        assert_eq!(t.drag_to(&world, at(800.0, 100.0)), Effect::None);
        // 1's left side is the border: its right side follows instead.
        assert!(t.begin_drag(&world, Grab::Resize, WindowId(1), at(100.0, 100.0)));
        t.drag_to(&world, at(50.0, 100.0));
        assert_eq!(
            frames(&mut t, &world)[0].1,
            Rect::new(0.0, 30.0, 545.0, 600.0)
        );
    }

    #[test]
    fn dragging_one_side_of_a_tile_keeps_the_others_where_they_were() {
        let mut world = world();
        let mut t = tiling();
        // 1 | 2 over (3 | 4).
        tiles(&mut t, &mut world, &[1, 2, 3, 4]);
        assert_eq!(
            sorted(frames(&mut t, &world))[2..],
            [
                (3, Rect::new(505.0, 335.0, 240.0, 295.0)),
                (4, Rect::new(755.0, 335.0, 245.0, 295.0)),
            ]
        );
        assert!(t.begin_drag(&world, Grab::Resize, WindowId(3), at(550.0, 400.0)));
        // Not as far as 450: the box of 2 over (3 | 4) would turn square, and split
        // side by side.
        t.drag_to(&world, at(460.0, 400.0));
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [
                (1, Rect::new(0.0, 30.0, 405.0, 600.0)),
                (2, Rect::new(415.0, 30.0, 585.0, 295.0)),
                (3, Rect::new(415.0, 335.0, 330.0, 295.0)),
                (4, Rect::new(755.0, 335.0, 245.0, 295.0)),
            ]
        );
        t.drag_to(&world, at(460.0, 300.0));
        assert_eq!(
            sorted(frames(&mut t, &world))[1..],
            [
                (2, Rect::new(415.0, 30.0, 585.0, 195.0)),
                (3, Rect::new(415.0, 235.0, 330.0, 395.0)),
                (4, Rect::new(755.0, 235.0, 245.0, 395.0)),
            ]
        );
    }

    #[test]
    fn dragging_a_floating_window_moves_its_sides_down_to_a_minimum() {
        let mut world = world();
        let mut t = tiling();
        let floated = Rect::new(600.0, 100.0, 300.0, 200.0);
        open_with(&mut world, 1, STANDARD, floated);
        float_at(&mut t, &mut world, 1, floated);
        assert!(t.begin_drag(&world, Grab::Resize, WindowId(1), at(620.0, 120.0)));
        assert_eq!(t.drag_to(&world, at(570.0, 70.0)), Effect::Relayout);
        assert_eq!(
            frames(&mut t, &world),
            [(1, Rect::new(550.0, 50.0, 350.0, 250.0))]
        );
        assert_eq!(t.drag_to(&world, at(570.0, 70.0)), Effect::None);
        t.drag_to(&world, at(900.0, 400.0));
        assert_eq!(
            frames(&mut t, &world),
            [(1, Rect::new(880.0, 280.0, 20.0, 20.0))]
        );
        // Tiled again mid-drag: the drag ends.
        t.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(1)));
        t.update(&world);
        assert_eq!(t.drag_to(&world, at(600.0, 100.0)), Effect::None);
        assert_eq!(t.dragging(), None);
    }

    #[test]
    fn only_windows_a_resize_would_act_on_can_be_dragged() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 20, STANDARD);
        open_with(
            &mut world,
            2,
            WindowTags::DOCUMENT,
            Rect::new(600.0, 100.0, 300.0, 200.0),
        );
        open(&mut world, 3, 10, STANDARD);
        t.update(&world);
        assert!(
            !t.begin_drag(&world, Grab::Resize, WindowId(1), at(150.0, 150.0)),
            "out of scope"
        );
        assert!(
            !t.begin_drag(&world, Grab::Resize, WindowId(2), at(650.0, 150.0)),
            "fixed size"
        );
        assert!(
            !t.begin_drag(&world, Grab::Resize, WindowId(9), at(150.0, 150.0)),
            "unknown"
        );
        assert!(t.begin_drag(&world, Grab::Resize, WindowId(3), at(150.0, 150.0)));
        // A switch parks it: the drag ends.
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        t.update(&world);
        assert_eq!(t.drag_to(&world, at(300.0, 150.0)), Effect::None);
        assert_eq!(t.dragging(), None);
        assert!(
            !t.begin_drag(&world, Grab::Resize, WindowId(3), at(150.0, 150.0)),
            "parked"
        );
    }

    /// Puts every window at its target, as the placer would.
    /// Floats the tile `id` as the user does (it floats around its tile), then puts
    /// it at `at`, as the user moving it there.
    fn float_at(t: &mut Tiling, world: &mut World, id: u32, at: Rect) {
        settle(t, world);
        t.command(world, Command::Float(Toggle::Toggle), Some(WindowId(id)));
        settle(t, world);
        open_with(world, id, STANDARD, at);
        t.update(world);
    }

    fn settle(t: &mut Tiling, world: &mut World) {
        let targets = t.update(world).to_vec();
        for target in targets {
            let tags = world.window(target.id).unwrap().tags.0;
            open_with(world, target.id.0, tags, target.frame);
        }
        t.update(world);
    }

    const LEFT: Rect = Rect::new(0.0, 30.0, 495.0, 600.0);
    const RIGHT: Rect = Rect::new(505.0, 30.0, 495.0, 600.0);

    #[test]
    fn moving_a_tile_lifts_it_out_until_it_is_let_go_by_the_pointer() {
        let mut world = world();
        let mut t = tiling();
        tiles(&mut t, &mut world, &[1, 2]);
        settle(&mut t, &mut world);
        assert!(t.begin_drag(&world, Grab::Move, WindowId(2), at(700.0, 300.0)));
        assert_eq!(t.dragging(), Some((WindowId(2), Grab::Move)));
        // Nothing changes until the pointer moves.
        assert_eq!(sorted(frames(&mut t, &world)), [(1, LEFT), (2, RIGHT)]);
        assert_eq!(t.take_picked_up(), None);
        // Picked up: 2 is held at its centre, at its own size; 1 takes the area.
        assert_eq!(t.drag_to(&world, at(300.0, 330.0)), Effect::Relayout);
        assert_eq!(t.take_picked_up(), Some(WindowId(2)));
        assert!(!t.is_tiled(WindowId(2)));
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, VISIBLE), (2, Rect::new(53.0, 30.0, 495.0, 600.0))]
        );
        assert_eq!(t.drag_to(&world, at(310.0, 340.0)), Effect::Relayout);
        assert_eq!(t.take_picked_up(), None);
        assert_eq!(
            frames(&mut t, &world)[1],
            (2, Rect::new(63.0, 40.0, 495.0, 600.0))
        );
        // Let go over the left half of 1, which takes the area: 2 splits it there.
        assert_eq!(t.end_drag(&world), Some((WindowId(2), Grab::Move)));
        assert_eq!(t.dragging(), None);
        assert!(t.is_tiled(WindowId(2)));
        assert_eq!(sorted(frames(&mut t, &world)), [(1, RIGHT), (2, LEFT)]);
    }

    #[test]
    fn a_tile_let_go_splits_the_window_nearest_the_pointer_on_its_side() {
        let mut world = world();
        let mut t = tiling();
        // 1 | (2 over 3).
        tiles(&mut t, &mut world, &[1, 2, 3]);
        settle(&mut t, &mut world);
        assert!(t.begin_drag(&world, Grab::Move, WindowId(1), at(200.0, 300.0)));
        // Without 1, 2 | 3 side by side; let go over the lower half of 3 (taller
        // than wide), 1 goes below it.
        t.drag_to(&world, at(750.0, 500.0));
        t.end_drag(&world);
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [
                (1, Rect::new(505.0, 335.0, 495.0, 295.0)),
                (2, LEFT),
                (3, Rect::new(505.0, 30.0, 495.0, 295.0)),
            ]
        );
    }

    /// Floating a tile while it is carried lets it go first, as in Hyprland: it
    /// joins the tree where the pointer is, and floats there, around its tile. Its
    /// frame is still where it was picked up (only its look moved), so that is not
    /// where it floats.
    #[test]
    fn floating_a_carried_tile_floats_it_where_it_was_let_go() {
        let mut world = world();
        let mut t = tiling();
        tiles(&mut t, &mut world, &[1, 2]);
        settle(&mut t, &mut world);
        assert!(t.begin_drag(&world, Grab::Move, WindowId(2), at(700.0, 300.0)));
        t.drag_to(&world, at(300.0, 330.0));
        t.update(&world);
        // What the core does on the command: the drag ends, then the float.
        assert_eq!(t.end_drag(&world), Some((WindowId(2), Grab::Move)));
        t.update(&world);
        assert_eq!(
            t.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(2))),
            Effect::Relayout
        );
        assert_eq!(world.window(WindowId(2)).unwrap().frame, RIGHT);
        let floated = Rect::new(98.0, 230.0, 300.0, 200.0);
        assert_eq!(sorted(frames(&mut t, &world)), [(1, VISIBLE), (2, floated)]);
        assert!(!t.is_tiled(WindowId(2)));
        // Once there, it is left alone, as any floating window.
        open_with(&mut world, 2, STANDARD, floated);
        t.update(&world);
        open_with(&mut world, 2, STANDARD, Rect::new(40.0, 50.0, 300.0, 200.0));
        assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
    }

    /// A tile floats around its tile's centre, as in Hyprland: the first time at
    /// the size its app opened it at, then at the size it had when it was last
    /// tiled from floating. Only the size is kept, not where it floated.
    #[test]
    fn a_tile_floats_around_its_tile_at_the_size_it_last_floated_at() {
        let mut world = world();
        let mut t = tiling();
        tiles(&mut t, &mut world, &[1, 2]);
        settle(&mut t, &mut world);
        let toggle = |t: &mut Tiling, world: &World| {
            t.command(world, Command::Float(Toggle::Toggle), Some(WindowId(2)))
        };
        toggle(&mut t, &world);
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, VISIBLE), (2, Rect::new(603.0, 230.0, 300.0, 200.0))]
        );
        settle(&mut t, &mut world);
        // Moved and resized by the user, then tiled: the layout places it.
        open_with(&mut world, 2, STANDARD, Rect::new(40.0, 60.0, 400.0, 300.0));
        t.update(&world);
        toggle(&mut t, &world);
        assert_eq!(sorted(frames(&mut t, &world)), [(1, LEFT), (2, RIGHT)]);
        settle(&mut t, &mut world);
        // Floated again: at that size, around its tile's centre.
        toggle(&mut t, &world);
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, VISIBLE), (2, Rect::new(553.0, 180.0, 400.0, 300.0))]
        );
        settle(&mut t, &mut world);
        // Tiled at about the size of its tile: it floats 10 points larger, or the
        // float would not show; no taller than the visible frame, and in it.
        open_with(
            &mut world,
            2,
            STANDARD,
            Rect::new(503.0, 32.0, 492.0, 597.0),
        );
        t.update(&world);
        toggle(&mut t, &world);
        settle(&mut t, &mut world);
        toggle(&mut t, &world);
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, VISIBLE), (2, Rect::new(498.0, 30.0, 502.0, 600.0))]
        );
    }

    /// A tile floats in the visible frame: one taller than its tile, in the top
    /// half, does not go above it.
    #[test]
    fn a_floated_tile_stays_in_the_visible_frame() {
        let mut world = world();
        let mut t = tiling();
        open_at(&mut world, 1, Rect::new(100.0, 100.0, 300.0, 200.0));
        t.update(&world);
        open_at(&mut world, 2, Rect::new(100.0, 100.0, 500.0, 500.0));
        t.update(&world);
        open_at(&mut world, 3, Rect::new(100.0, 100.0, 300.0, 200.0));
        t.update(&world);
        settle(&mut t, &mut world);
        // 1 | (2 over 3): 2's tile is (505, 30, 495, 295), centred at (752.5, 177.5).
        t.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(2)));
        let floated = frames(&mut t, &world)
            .into_iter()
            .find(|(id, _)| *id == 2)
            .map(|(_, f)| f);
        assert_eq!(floated, Some(Rect::new(500.0, 30.0, 500.0, 500.0)));
    }

    /// Tiled again before it got to the size it was resized to: that size is the
    /// one kept.
    #[test]
    fn a_tile_floats_at_the_size_it_was_resized_to_before_it_got_there() {
        let mut world = world();
        let mut t = tiling();
        tiles(&mut t, &mut world, &[1, 2]);
        settle(&mut t, &mut world);
        let toggle = |t: &mut Tiling, world: &World| {
            t.command(world, Command::Float(Toggle::Toggle), Some(WindowId(2)))
        };
        toggle(&mut t, &world);
        settle(&mut t, &mut world);
        t.command(&world, Command::Resize { x: 50, y: 50 }, Some(WindowId(2)));
        toggle(&mut t, &world);
        settle(&mut t, &mut world);
        toggle(&mut t, &world);
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, VISIBLE), (2, Rect::new(578.0, 205.0, 350.0, 250.0))]
        );
    }

    /// A window first seen with no size (not drawn yet) floats at the first size it
    /// is seen at after, and no size is saved until then.
    #[test]
    fn a_size_too_small_to_float_at_is_not_kept() {
        let mut world = world();
        let mut t = tiling();
        tiles(&mut t, &mut world, &[1]);
        open_at(&mut world, 2, Rect::new(100.0, 100.0, 0.0, 0.0));
        t.update(&world);
        let kept = saved(&t, &world).windows;
        assert!(
            kept.iter()
                .any(|w| w.id == WindowId(2) && w.float.is_none())
        );
        open_at(&mut world, 2, Rect::new(100.0, 100.0, 300.0, 200.0));
        t.update(&world);
        settle(&mut t, &mut world);
        t.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(2)));
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, VISIBLE), (2, Rect::new(603.0, 230.0, 300.0, 200.0))]
        );
    }

    /// A window that cannot be resized, tiled by the user, floats around its
    /// tile's centre at its own size.
    #[test]
    fn a_fixed_size_tile_floats_at_its_own_size() {
        let mut world = world();
        let mut t = tiling();
        tiles(&mut t, &mut world, &[1]);
        open_with(
            &mut world,
            2,
            WindowTags::DOCUMENT,
            Rect::new(600.0, 100.0, 300.0, 200.0),
        );
        t.update(&world);
        t.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(2)));
        settle(&mut t, &mut world);
        // Its app keeps it at its size, at the tile's origin.
        open_with(
            &mut world,
            2,
            WindowTags::DOCUMENT,
            Rect::new(505.0, 30.0, 250.0, 150.0),
        );
        t.update(&world);
        t.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(2)));
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, VISIBLE), (2, Rect::new(628.0, 255.0, 250.0, 150.0))]
        );
    }

    /// The size a window floats at is saved with the session.
    #[test]
    fn the_size_a_window_floats_at_comes_back_with_the_session() {
        let mut world = world();
        let mut t = tiling();
        tiles(&mut t, &mut world, &[1, 2]);
        settle(&mut t, &mut world);
        let mut again = tiling();
        again.resume(saved(&t, &world));
        again.update(&world);
        // Its frame is its tile now; it floats at the size its app opened it at.
        again.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(2)));
        assert_eq!(
            sorted(frames(&mut again, &world)),
            [(1, VISIBLE), (2, Rect::new(603.0, 230.0, 300.0, 200.0))]
        );
    }

    #[test]
    fn pressing_to_move_without_moving_changes_nothing() {
        let mut world = world();
        let mut t = tiling();
        tiles(&mut t, &mut world, &[1, 2]);
        settle(&mut t, &mut world);
        assert!(t.begin_drag(&world, Grab::Move, WindowId(2), at(700.0, 300.0)));
        assert_eq!(t.end_drag(&world), Some((WindowId(2), Grab::Move)));
        assert_eq!(t.take_picked_up(), None);
        assert!(t.is_tiled(WindowId(2)));
        assert_eq!(sorted(frames(&mut t, &world)), [(1, LEFT), (2, RIGHT)]);
    }

    #[test]
    fn moving_a_floating_window_holds_it_where_pressed_and_leaves_it_where_let_go() {
        let mut world = world();
        let mut t = tiling();
        // Fixed size: it floats, and still moves.
        let float = Rect::new(600.0, 100.0, 300.0, 200.0);
        open_with(&mut world, 1, WindowTags::DOCUMENT, float);
        t.update(&world);
        assert!(t.begin_drag(&world, Grab::Move, WindowId(1), at(650.0, 150.0)));
        t.drag_to(&world, at(500.0, 250.0));
        let moved = Rect::new(450.0, 200.0, 300.0, 200.0);
        assert_eq!(frames(&mut t, &world), [(1, moved)]);
        assert_eq!(t.end_drag(&world), Some((WindowId(1), Grab::Move)));
        // Its target until it gets there, and while it stays.
        assert_eq!(frames(&mut t, &world), [(1, moved)]);
        open_with(&mut world, 1, WindowTags::DOCUMENT, moved);
        assert_eq!(frames(&mut t, &world), [(1, moved)]);
        // Moved by someone else later: left alone.
        open_with(&mut world, 1, WindowTags::DOCUMENT, float);
        assert_eq!(frames(&mut t, &world), []);
    }

    #[test]
    fn a_carried_window_goes_along_to_the_workspace_shown_and_keeps_the_focus() {
        let mut world = world();
        let mut t = tiling();
        tiles(&mut t, &mut world, &[1, 2]);
        settle(&mut t, &mut world);
        focus(&mut world, 2);
        t.update(&world);
        assert!(t.begin_drag(&world, Grab::Move, WindowId(2), at(700.0, 300.0)));
        t.drag_to(&world, at(500.0, 330.0));
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None),
            Effect::Switched(None)
        );
        let parked = Rect::new(999.0, 629.0, 495.0, 600.0);
        let carried = Rect::new(253.0, 30.0, 495.0, 600.0);
        assert_eq!(sorted(frames(&mut t, &world)), [(1, parked), (2, carried)]);
        assert!(!t.is_parked(WindowId(2)));
        // Let go in workspace 2, empty so far: it takes the area.
        t.end_drag(&world);
        assert_eq!(sorted(frames(&mut t, &world)), [(1, parked), (2, VISIBLE)]);
        assert_eq!(t.workspace_of(WindowId(2)), Some(Workspace::numbered(2)));
    }

    #[test]
    fn a_carried_window_that_leaves_ends_the_move() {
        let mut world = world();
        let mut t = tiling();
        tiles(&mut t, &mut world, &[1, 2]);
        settle(&mut t, &mut world);
        assert!(t.begin_drag(&world, Grab::Move, WindowId(2), at(700.0, 300.0)));
        t.drag_to(&world, at(500.0, 330.0));
        open_with(&mut world, 2, STANDARD | WindowTags::MINIATURIZED, RIGHT);
        assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
        assert_eq!(t.dragging(), None);
        // Back, it rejoins its tree.
        open_with(&mut world, 2, STANDARD, RIGHT);
        assert_eq!(frames(&mut t, &world).len(), 2);
        assert!(t.is_tiled(WindowId(2)));
    }

    #[test]
    fn a_tile_let_go_over_another_display_joins_the_workspace_shown_there() {
        let mut world = World::new();
        let display = |id, x, space| Display {
            id: DisplayId(id),
            monitor: Monitor::named(&format!("{}", id)),
            name: String::new(),
            bounds: Rect::new(x, 0.0, 1000.0, 630.0),
            visible: Rect::new(x, 30.0, 1000.0, 600.0),
            current_space: Some(SpaceId(space)),
            scale: 1.0,
        };
        world.apply(Event::DisplaysChanged(vec![
            display(1, 0.0, 7),
            display(2, 1000.0, 8),
        ]));
        launch_fixture(&mut world);
        let mut t = tiling();
        open_at(&mut world, 1, Rect::new(100.0, 100.0, 300.0, 200.0));
        t.update(&world);
        open_at(&mut world, 2, Rect::new(200.0, 100.0, 300.0, 200.0));
        settle(&mut t, &mut world);
        assert!(t.begin_drag(&world, Grab::Move, WindowId(2), at(700.0, 300.0)));
        t.drag_to(&world, at(1500.0, 300.0));
        t.end_drag(&world);
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, VISIBLE), (2, Rect::new(1000.0, 30.0, 1000.0, 600.0))]
        );
        // The second display shows the lowest number free.
        assert_eq!(t.workspace_of(WindowId(2)), Some(Workspace::numbered(2)));
    }

    #[test]
    fn only_shown_windows_in_scope_can_be_moved() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 20, STANDARD);
        open(&mut world, 3, 10, STANDARD);
        t.update(&world);
        for id in [1, 9] {
            assert!(!t.begin_drag(&world, Grab::Move, WindowId(id), at(150.0, 150.0)));
        }
        assert!(t.begin_drag(&world, Grab::Move, WindowId(3), at(150.0, 150.0)));
        // Parked before it was picked up: the move ends, and it cannot start again.
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        t.update(&world);
        assert_eq!(t.drag_to(&world, at(300.0, 150.0)), Effect::None);
        assert_eq!(t.dragging(), None);
        assert!(!t.begin_drag(&world, Grab::Move, WindowId(3), at(150.0, 150.0)));
    }

    /// Where `open` windows (300×200) park on the test display.
    const PARKED: Rect = Rect::new(999.0, 629.0, 300.0, 200.0);
    /// The display of [`world`].
    fn main() -> Monitor {
        Monitor::named("1")
    }

    /// The number of the workspace [`main`] shows.
    fn shown(t: &Tiling) -> u8 {
        t.shown(main()).unwrap_or(0)
    }

    fn focus(world: &mut World, id: u32) {
        world.apply(Event::AppActivated(Pid(10)));
        world.apply(Event::FocusedWindowChanged {
            pid: Pid(10),
            id: Some(WindowId(id)),
        });
    }

    fn sorted(mut v: Vec<(u32, Rect)>) -> Vec<(u32, Rect)> {
        v.sort_by_key(|(id, _)| *id);
        v
    }

    #[test]
    fn a_hidden_workspace_parks_its_windows_and_new_ones_join_the_shown_one() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        let first = sorted(frames(&mut t, &world));
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None),
            Effect::Switched(None)
        );
        assert_eq!(
            t.take_switches(),
            [Switch::Shown(main(), Workspace::numbered(2))]
        );
        assert_eq!(
            t.take_shifts(),
            [Shift {
                monitor: main(),
                from: 1,
                to: Workspace::numbered(2)
            }]
        );
        assert_eq!(sorted(frames(&mut t, &world)), [(1, PARKED), (2, PARKED)]);
        assert!(t.is_parked(WindowId(1)));
        open(&mut world, 3, 10, STANDARD);
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, PARKED), (2, PARKED), (3, VISIBLE)]
        );
        // The app lifts its parked window until its title bar is on the screen: it
        // still shows only a point across, and stays there.
        let lifted = Rect::new(999.0, 598.0, 300.0, 200.0);
        open_with(&mut world, 1, STANDARD, lifted);
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, lifted), (2, PARKED), (3, VISIBLE)]
        );
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Number(1)), None),
            Effect::Switched(None)
        );
        let mut back = first.clone();
        back.push((3, PARKED));
        assert_eq!(sorted(frames(&mut t, &world)), back);
        // Already shown, or out of range: nothing.
        for n in [1, 0, workspace::COUNT + 1] {
            assert_eq!(
                t.command(&world, Command::Workspace(WorkspaceRef::Number(n)), None),
                Effect::None
            );
        }
    }

    #[test]
    fn focus_moves_with_the_switch_only_if_its_window_is_hidden() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        t.update(&world);
        open(&mut world, 2, 10, STANDARD);
        open(&mut world, 3, 10, STANDARD);
        focus(&mut world, 3);
        t.update(&world);
        focus(&mut world, 2);
        t.update(&world);
        // Focus on 2 in workspace 2; 1 is alone in workspace 1.
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Number(1)), None),
            Effect::Switched(Some(WindowId(1)))
        );
        t.update(&world);
        // Focus is still on 2 (not on screen): back on 2, it stays there; workspace 2
        // focuses the window focused there last.
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None),
            Effect::Switched(None)
        );
        // Focus moving to 1 shows workspace 1 again; the switch to 2 then hides 1,
        // and 2 was focused there last.
        focus(&mut world, 1);
        t.update(&world);
        assert_eq!(shown(&t), 1);
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None),
            Effect::Switched(Some(WindowId(2)))
        );
        focus(&mut world, 2);
        t.update(&world);
        // An empty workspace leaves focus where it is.
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Number(5)), None),
            Effect::Switched(None)
        );
    }

    #[test]
    fn focus_moving_to_a_window_of_a_hidden_workspace_shows_it() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        focus(&mut world, 1);
        t.update(&world);
        // Switched away with 1 focused: focus stays on 1, which shows nothing back.
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        assert_eq!(frames(&mut t, &world), [(1, PARKED)]);
        assert_eq!(shown(&t), 2);
        // Focus leaves and comes back to 1, as when the user switches to its app.
        world.apply(Event::FocusedWindowChanged {
            pid: Pid(10),
            id: None,
        });
        t.update(&world);
        assert_eq!(shown(&t), 2);
        focus(&mut world, 1);
        assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
        assert_eq!(shown(&t), 1);
        assert_eq!(t.take_switches().len(), 2);
    }

    /// The focus of a window asked for before a switch hid its workspace comes
    /// after the switch: it shows nothing back. The user's own switch to it still
    /// does.
    #[test]
    fn a_focus_asked_for_before_a_switch_does_not_bring_its_workspace_back() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        focus(&mut world, 1);
        t.update(&world);
        // The pointer asks for 2, and workspace 3 is shown before 2's focus comes.
        t.focus_asked(WindowId(2));
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Number(3)), None),
            Effect::Switched(None)
        );
        t.update(&world);
        focus(&mut world, 2);
        t.update(&world);
        assert_eq!(shown(&t), 3);
        // Seen, it is no longer asked for: the user's switch back to it shows it.
        focus(&mut world, 1);
        t.update(&world);
        assert_eq!(shown(&t), 1);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(3)), None);
        t.update(&world);
        focus(&mut world, 2);
        t.update(&world);
        assert_eq!(shown(&t), 1);
        // A focus that failed is not waited for either.
        t.command(&world, Command::Workspace(WorkspaceRef::Number(4)), None);
        t.update(&world);
        t.focus_asked(WindowId(1));
        t.focus_failed(WindowId(1));
        focus(&mut world, 1);
        t.update(&world);
        assert_eq!(shown(&t), 1);
    }

    /// A (one app) and B (another) are on workspace 1, C (B's app) on 2. Back on 1
    /// with A focused, B's app is activated for B: until it says B has focus, its
    /// focused window is still C, which must not show workspace 2. The user's own
    /// switch to C's app (its focus confirmed as C) does.
    #[test]
    fn an_app_activated_for_another_window_does_not_show_its_old_one_s_workspace() {
        let mut world = world();
        let mut t = Tiling::new(
            Scope::bundles([
                "dev.meguri.fixture".to_owned(),
                "com.example.other".to_owned(),
            ]),
            Settings {
                gaps: GAPS,
                rules: Vec::new(),
                area: None,
                border: 0.0,
            },
        );
        let activate = |world: &mut World, pid: i32, id: Option<u32>| {
            world.apply(Event::AppActivated(Pid(pid)));
            if let Some(id) = id {
                world.apply(Event::FocusedWindowChanged {
                    pid: Pid(pid),
                    id: Some(WindowId(id)),
                });
            }
        };
        open(&mut world, 1, 20, STANDARD); // A
        open(&mut world, 2, 10, STANDARD); // B
        activate(&mut world, 20, Some(1));
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        t.update(&world);
        open(&mut world, 3, 10, STANDARD); // C joins the workspace shown
        t.update(&world);
        assert_eq!(
            t.workspace_of(WindowId(2)).and_then(|w| w.number()),
            Some(1)
        );
        assert_eq!(
            t.workspace_of(WindowId(3)).and_then(|w| w.number()),
            Some(2)
        );
        // On 2, C is focused; back on 1, A is.
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        activate(&mut world, 10, Some(3));
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(1)), None);
        activate(&mut world, 20, Some(1));
        t.update(&world);
        assert_eq!(shown(&t), 1);
        // B is clicked: its app comes in front, still with C as its focused window.
        activate(&mut world, 10, None);
        assert_eq!(world.focused_window(), Some(WindowId(3)));
        t.update(&world);
        assert_eq!(shown(&t), 1);
        world.apply(Event::FocusedWindowChanged {
            pid: Pid(10),
            id: Some(WindowId(2)),
        });
        t.update(&world);
        assert_eq!(shown(&t), 1);
        assert_eq!(
            t.take_switches()
                .iter()
                .filter(|w| **w == Switch::Shown(main(), Workspace::numbered(2)))
                .count(),
            1
        );
        // The user switches to the app with C as its key window: read, it shows 2.
        activate(&mut world, 20, Some(1));
        t.update(&world);
        world.apply(Event::FocusedWindowChanged {
            pid: Pid(10),
            id: Some(WindowId(3)),
        });
        activate(&mut world, 10, None);
        t.update(&world);
        assert_eq!(shown(&t), 1);
        world.apply(Event::FocusedWindowChanged {
            pid: Pid(10),
            id: Some(WindowId(3)),
        });
        t.update(&world);
        assert_eq!(shown(&t), 2);
    }

    /// With focus asked for a window but not come yet, a switch away from its
    /// workspace moves the focus as if it had come.
    #[test]
    fn a_switch_counts_the_focus_asked_for_last() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        t.update(&world);
        open(&mut world, 2, 10, STANDARD);
        focus(&mut world, 2);
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(1)), None);
        t.update(&world);
        // The world still has 2 focused (hidden); 1 was asked for.
        t.focus_asked(WindowId(1));
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None),
            Effect::Switched(Some(WindowId(2)))
        );
    }

    #[test]
    fn a_window_moved_to_a_workspace_goes_there_and_is_shown_with_it() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        focus(&mut world, 1);
        t.update(&world);
        // 1 is focused and stays behind: focus goes along with 2.
        assert_eq!(
            t.command(
                &world,
                Command::MoveToWorkspace {
                    to: WorkspaceRef::Number(3),
                    follow: true,
                },
                Some(WindowId(2))
            ),
            Effect::Switched(Some(WindowId(2)))
        );
        assert_eq!(shown(&t), 3);
        assert_eq!(sorted(frames(&mut t, &world)), [(1, PARKED), (2, VISIBLE)]);
        // Moving the focused window keeps the focus on it.
        focus(&mut world, 2);
        t.update(&world);
        assert_eq!(
            t.command(
                &world,
                Command::MoveToWorkspace {
                    to: WorkspaceRef::Number(1),
                    follow: true,
                },
                None
            ),
            Effect::Switched(None)
        );
        let both = sorted(frames(&mut t, &world));
        assert_eq!(both.len(), 2);
        assert!(both.iter().all(|(_, f)| *f != PARKED));
        // Into its own workspace, or out of range: nothing.
        for n in [1, workspace::COUNT + 1] {
            assert_eq!(
                t.command(
                    &world,
                    Command::MoveToWorkspace {
                        to: WorkspaceRef::Number(n),
                        follow: true,
                    },
                    None,
                ),
                Effect::None
            );
        }
    }

    #[test]
    fn relative_workspaces_count_from_the_one_shown_and_stop_at_the_ends() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        let go = |t: &mut Tiling, by| {
            t.command(&world, Command::Workspace(WorkspaceRef::Relative(by)), None)
        };
        assert_eq!(go(&mut t, -1), Effect::None, "already the first");
        assert_eq!(go(&mut t, 3), Effect::Switched(None));
        assert_eq!(shown(&t), 4);
        go(&mut t, -2);
        assert_eq!(shown(&t), 2);
        go(&mut t, 100);
        assert_eq!(shown(&t), workspace::COUNT);
        assert_eq!(go(&mut t, 1), Effect::None, "already the last");
    }

    #[test]
    fn a_window_moved_without_following_leaves_the_focus_behind() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        focus(&mut world, 1);
        t.update(&world);
        focus(&mut world, 2);
        t.update(&world);
        let silently = |to| Command::MoveToWorkspace { to, follow: false };
        // The focused window goes; the workspace shown stays, and focuses 1.
        assert_eq!(
            t.command(&world, silently(WorkspaceRef::Relative(1)), None),
            Effect::Switched(Some(WindowId(1)))
        );
        assert_eq!(shown(&t), 1);
        assert_eq!(t.take_switches(), []);
        assert_eq!(sorted(frames(&mut t, &world)), [(1, VISIBLE), (2, PARKED)]);
        assert_eq!(
            t.workspace_of(WindowId(2)).and_then(|ws| ws.number()),
            Some(2)
        );
        // Another window than the focused one leaves the focus alone.
        open(&mut world, 3, 10, STANDARD);
        t.update(&world);
        assert_eq!(
            t.command(&world, silently(WorkspaceRef::Number(5)), Some(WindowId(3))),
            Effect::Relayout
        );
        assert_eq!(shown(&t), 1);
    }

    #[test]
    fn floating_can_be_set_as_well_as_toggled() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        settle(&mut t, &mut world);
        let float =
            |t: &mut Tiling, toggle| t.command(&world, Command::Float(toggle), Some(WindowId(2)));
        assert_eq!(float(&mut t, Toggle::Off), Effect::None, "already tiled");
        assert_eq!(float(&mut t, Toggle::On), Effect::Relayout);
        t.update(&world);
        assert!(!t.is_tiled(WindowId(2)));
        assert_eq!(float(&mut t, Toggle::On), Effect::None, "already floating");
        assert_eq!(float(&mut t, Toggle::Off), Effect::Relayout);
        t.update(&world);
        assert!(t.is_tiled(WindowId(2)));
    }

    #[test]
    fn parked_windows_take_no_commands_and_draw_no_focus() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        t.update(&world);
        open(&mut world, 2, 10, STANDARD);
        t.update(&world);
        for command in [
            Command::Float(Toggle::Toggle),
            Command::Swap(Direction::Right),
            Command::Focus(Direction::Right),
            Command::MoveToWorkspace {
                to: WorkspaceRef::Number(2),
                follow: true,
            },
        ] {
            assert_eq!(t.command(&world, command, Some(WindowId(1))), Effect::None);
        }
        for dir in [
            Direction::Left,
            Direction::Right,
            Direction::Up,
            Direction::Down,
        ] {
            assert_eq!(
                t.command(&world, Command::Focus(dir), Some(WindowId(2))),
                Effect::None
            );
        }
    }

    #[test]
    fn floating_windows_are_parked_with_their_workspace_and_come_back_where_they_were() {
        let mut world = world();
        let mut t = tiling();
        let float = Rect::new(600.0, 100.0, 300.0, 200.0);
        open_with(&mut world, 1, WindowTags::DOCUMENT, float);
        assert_eq!(frames(&mut t, &world), []);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        assert_eq!(frames(&mut t, &world), [(1, PARKED)]);
        open_with(&mut world, 1, WindowTags::DOCUMENT, PARKED);
        assert_eq!(frames(&mut t, &world), [(1, PARKED)]);
        assert_eq!(
            t.unparked(&world),
            [Target {
                id: WindowId(1),
                pid: Pid(10),
                frame: float
            }]
        );
        t.command(&world, Command::Workspace(WorkspaceRef::Number(1)), None);
        // Back where it was while it is still parked; then it is left alone.
        assert_eq!(frames(&mut t, &world), [(1, float)]);
        open_with(&mut world, 1, WindowTags::DOCUMENT, float);
        assert_eq!(frames(&mut t, &world), []);
        assert!(!t.is_parked(WindowId(1)));
    }

    fn ws(number: u8) -> Option<Workspace> {
        Some(Workspace::numbered(number))
    }

    #[test]
    fn a_pinned_window_goes_along_to_every_workspace_shown_and_keeps_the_focus() {
        let mut world = world();
        let mut t = tiling();
        let float = Rect::new(600.0, 100.0, 300.0, 200.0);
        open_with(&mut world, 1, WindowTags::DOCUMENT, float);
        tiles(&mut t, &mut world, &[2]);
        settle(&mut t, &mut world);
        focus(&mut world, 1);
        t.update(&world);
        // Tiles do not pin.
        assert_eq!(
            t.command(&world, Command::Pin(Toggle::Toggle), Some(WindowId(2))),
            Effect::None
        );
        assert_eq!(
            t.command(&world, Command::Pin(Toggle::Off), None),
            Effect::None
        );
        assert_eq!(
            t.command(&world, Command::Pin(Toggle::Toggle), None),
            Effect::Relayout
        );
        assert!(t.is_pinned(WindowId(1)));
        assert_eq!(
            t.command(&world, Command::Pin(Toggle::On), None),
            Effect::None
        );
        // Switching leaves it where it is, focused; the tile is parked.
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None),
            Effect::Switched(None)
        );
        assert_eq!(t.workspace_of(WindowId(1)), ws(2));
        let targets = frames(&mut t, &world);
        assert!(targets.iter().all(|(id, _)| *id == 2), "{targets:?}");
        assert!(!t.is_parked(WindowId(1)));
        assert!(t.is_parked(WindowId(2)));
        t.command(&world, Command::Workspace(WorkspaceRef::Relative(3)), None);
        assert_eq!(t.workspace_of(WindowId(1)), ws(5));
        // Unpinned, it stays in the workspace it is in.
        t.command(&world, Command::Pin(Toggle::Toggle), None);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(1)), None);
        assert_eq!(t.workspace_of(WindowId(1)), ws(5));
        assert!(frames(&mut t, &world).contains(&(1, PARKED)));
    }

    #[test]
    fn tiling_a_pinned_window_unpins_it() {
        let mut world = world();
        let mut t = tiling();
        tiles(&mut t, &mut world, &[1]);
        float_at(&mut t, &mut world, 1, Rect::new(600.0, 100.0, 300.0, 200.0));
        t.command(&world, Command::Pin(Toggle::On), Some(WindowId(1)));
        assert!(t.is_pinned(WindowId(1)));
        t.command(&world, Command::Float(Toggle::Toggle), Some(WindowId(1)));
        t.update(&world);
        assert!(t.is_tiled(WindowId(1)));
        assert!(!t.is_pinned(WindowId(1)));
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        assert_eq!(t.workspace_of(WindowId(1)), ws(1));
    }

    const FLOAT: Rect = Rect::new(600.0, 100.0, 300.0, 200.0);

    /// Opens the floating window 1 at [`FLOAT`] and pins it.
    fn pinned_window(t: &mut Tiling, world: &mut World) {
        open_with(world, 1, WindowTags::DOCUMENT, FLOAT);
        t.update(world);
        assert_eq!(
            t.command(world, Command::Pin(Toggle::On), Some(WindowId(1))),
            Effect::Relayout
        );
    }

    fn silently(n: u8) -> Command {
        Command::MoveToWorkspace {
            to: WorkspaceRef::Number(n),
            follow: false,
        }
    }

    #[test]
    fn a_pinned_window_moved_to_a_hidden_workspace_stays_shown_there() {
        // As in Hyprland: it shows whatever workspace it is in, and stops going along.
        let mut world = world();
        let mut t = tiling();
        pinned_window(&mut t, &mut world);
        t.command(&world, silently(3), Some(WindowId(1)));
        assert_eq!(frames(&mut t, &world), []);
        assert!(!t.is_parked(WindowId(1)));
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        assert_eq!(frames(&mut t, &world), []);
        assert_eq!(t.workspace_of(WindowId(1)), ws(3));
        // Unpinned, it joins the workspace shown rather than being parked.
        t.command(&world, Command::Pin(Toggle::Off), Some(WindowId(1)));
        assert_eq!(t.workspace_of(WindowId(1)), ws(2));
        assert_eq!(frames(&mut t, &world), []);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(1)), None);
        assert_eq!(frames(&mut t, &world), [(1, PARKED)]);
    }

    #[test]
    fn a_pinned_window_away_from_a_hidden_workspace_comes_back_to_it() {
        let mut world = world();
        let mut t = tiling();
        pinned_window(&mut t, &mut world);
        t.command(&world, silently(3), Some(WindowId(1)));
        t.update(&world);
        let minimized = WindowTags::DOCUMENT | WindowTags::MINIATURIZED;
        open_with(&mut world, 1, minimized, FLOAT);
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        open_with(&mut world, 1, WindowTags::DOCUMENT, FLOAT);
        t.update(&world);
        assert_eq!(t.workspace_of(WindowId(1)), ws(3));
        assert!(t.is_pinned(WindowId(1)) && !t.is_parked(WindowId(1)));
        // One away from the workspace shown went along with it.
        t.command(&world, Command::Pin(Toggle::Off), Some(WindowId(1)));
        t.command(&world, Command::Pin(Toggle::On), Some(WindowId(1)));
        open_with(&mut world, 1, minimized, FLOAT);
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(5)), None);
        open_with(&mut world, 1, WindowTags::DOCUMENT, FLOAT);
        t.update(&world);
        assert_eq!(t.workspace_of(WindowId(1)), ws(5));
    }

    #[test]
    fn a_pinned_window_focused_in_a_hidden_workspace_joins_the_one_shown() {
        let mut world = world();
        let mut t = tiling();
        pinned_window(&mut t, &mut world);
        t.command(&world, silently(3), Some(WindowId(1)));
        t.update(&world);
        focus(&mut world, 1);
        t.update(&world);
        assert_eq!(shown(&t), 1);
        assert_eq!(t.workspace_of(WindowId(1)), ws(1));
    }

    #[test]
    fn a_pinned_window_goes_along_when_focus_shows_another_workspace() {
        let mut world = world();
        let mut t = tiling();
        pinned_window(&mut t, &mut world);
        open(&mut world, 2, 10, STANDARD);
        t.update(&world);
        t.command(&world, silently(2), Some(WindowId(2)));
        t.update(&world);
        focus(&mut world, 2);
        t.update(&world);
        assert_eq!(shown(&t), 2);
        assert_eq!(t.workspace_of(WindowId(1)), ws(2));
    }

    #[test]
    fn a_pinned_window_asked_to_be_focused_keeps_the_focus_through_a_switch() {
        let mut world = world();
        let mut t = tiling();
        pinned_window(&mut t, &mut world);
        open(&mut world, 2, 10, STANDARD);
        open(&mut world, 3, 10, STANDARD);
        t.update(&world);
        t.command(&world, silently(2), Some(WindowId(3)));
        focus(&mut world, 2);
        t.update(&world);
        // The pointer asks for the pinned window; the switch comes before its focus.
        t.focus_asked(WindowId(1));
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None),
            Effect::Switched(None)
        );
    }

    #[test]
    fn a_pinned_window_moved_with_its_workspace_shown_keeps_the_focus() {
        let mut world = world();
        let mut t = tiling();
        pinned_window(&mut t, &mut world);
        focus(&mut world, 1);
        t.update(&world);
        let follow = Command::MoveToWorkspace {
            to: WorkspaceRef::Number(4),
            follow: true,
        };
        assert_eq!(t.command(&world, follow, None), Effect::Switched(None));
        assert_eq!(t.workspace_of(WindowId(1)), ws(4));
        assert!(t.is_pinned(WindowId(1)));
    }

    #[test]
    fn a_pinned_window_goes_along_only_on_its_own_space() {
        let mut world = World::new();
        let display = |id, x, space| Display {
            id: DisplayId(id),
            monitor: Monitor::named(&format!("{}", id)),
            name: String::new(),
            bounds: Rect::new(x, 0.0, 1000.0, 630.0),
            visible: Rect::new(x, 30.0, 1000.0, 600.0),
            current_space: Some(SpaceId(space)),
            scale: 1.0,
        };
        world.apply(Event::DisplaysChanged(vec![
            display(1, 0.0, 7),
            display(2, 1000.0, 8),
        ]));
        launch_fixture(&mut world);
        let mut t = tiling();
        open_with(
            &mut world,
            1,
            WindowTags::DOCUMENT,
            Rect::new(1200.0, 100.0, 300.0, 200.0),
        );
        open_at(&mut world, 2, Rect::new(100.0, 100.0, 300.0, 200.0));
        t.update(&world);
        t.command(&world, Command::Pin(Toggle::On), Some(WindowId(1)));
        // A switch on the other display leaves it.
        t.command(
            &world,
            Command::Workspace(WorkspaceRef::Number(3)),
            Some(WindowId(2)),
        );
        assert_eq!(t.workspace_of(WindowId(1)), ws(2));
        t.command(
            &world,
            Command::Workspace(WorkspaceRef::Number(4)),
            Some(WindowId(1)),
        );
        assert_eq!(t.workspace_of(WindowId(1)), ws(4));
    }

    #[test]
    fn workspace_rules_count_the_pinned_windows() {
        let mut world = world();
        let rule = GapRule {
            filter: crate::Filter::parse("w[p1]").unwrap(),
            inner: None,
            outer: Some(crate::layout::Sides {
                top: 0.0,
                right: 300.0,
                bottom: 0.0,
                left: 300.0,
            }),
        };
        let mut t = Tiling::new(
            Scope::bundles(["dev.meguri.fixture".to_owned()]),
            Settings {
                gaps: GAPS,
                rules: vec![rule],
                area: None,
                border: 0.0,
            },
        );
        pinned_window(&mut t, &mut world);
        open(&mut world, 2, 10, STANDARD);
        let narrow = [(2, Rect::new(300.0, 30.0, 400.0, 600.0))];
        assert_eq!(frames(&mut t, &world), narrow);
        // The tile goes to workspace 2, then the pinned window follows it there.
        t.command(&world, silently(2), Some(WindowId(2)));
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        assert_eq!(frames(&mut t, &world), narrow);
        t.command(&world, Command::Pin(Toggle::Off), Some(WindowId(1)));
        assert_eq!(frames(&mut t, &world), [(2, VISIBLE)]);
    }

    #[test]
    fn a_pinned_window_coming_back_joins_the_workspace_shown() {
        let mut world = world();
        let mut t = tiling();
        let float = Rect::new(600.0, 100.0, 300.0, 200.0);
        open_with(&mut world, 1, WindowTags::DOCUMENT, float);
        t.update(&world);
        t.command(&world, Command::Pin(Toggle::On), Some(WindowId(1)));
        open_with(
            &mut world,
            1,
            WindowTags::DOCUMENT | WindowTags::MINIATURIZED,
            float,
        );
        t.update(&world);
        assert!(t.is_pinned(WindowId(1)));
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        open_with(&mut world, 1, WindowTags::DOCUMENT, float);
        t.update(&world);
        assert_eq!(t.workspace_of(WindowId(1)), ws(2));
        assert!(t.is_pinned(WindowId(1)));
        // Saved and taken up, it is still pinned.
        let session = t.session(&world);
        assert!(
            session
                .windows
                .iter()
                .any(|w| w.id == WindowId(1) && w.pinned)
        );
        let mut again = tiling();
        again.resume(session);
        again.update(&world);
        assert!(again.is_pinned(WindowId(1)));
    }

    #[test]
    fn stopping_lays_out_every_hidden_workspace_where_it_would_be_shown() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        let first = sorted(frames(&mut t, &world));
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        t.update(&world);
        open(&mut world, 3, 10, STANDARD);
        t.update(&world);
        let restored: Vec<(u32, Rect)> = t
            .unparked(&world)
            .iter()
            .map(|t| (t.id.0, t.frame))
            .collect();
        assert_eq!(sorted(restored), first);
        // The targets are as before.
        assert_eq!(
            sorted(t.targets().iter().map(|t| (t.id.0, t.frame)).collect()),
            [(1, PARKED), (2, PARKED), (3, VISIBLE)]
        );
    }

    #[test]
    fn windows_coming_back_rejoin_the_workspace_they_left() {
        let mut world = world();
        let mut t = tiling();
        let float = Rect::new(600.0, 100.0, 300.0, 200.0);
        open(&mut world, 1, 10, STANDARD);
        open_with(&mut world, 2, WindowTags::DOCUMENT, float);
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        assert_eq!(sorted(frames(&mut t, &world)), [(1, PARKED), (2, PARKED)]);
        // In their corner, then minimized (as when their app is hidden, or they are
        // on another Space): they leave workspace 1.
        open_at(&mut world, 1, PARKED);
        open_with(&mut world, 2, WindowTags::DOCUMENT, PARKED);
        t.update(&world);
        world.apply(Event::ServerWindows {
            windows: [(1, STANDARD), (2, WindowTags::DOCUMENT)]
                .map(|(id, tags)| ServerWindow {
                    id: WindowId(id),
                    pid: Pid(10),
                    bounds: PARKED,
                    level: 0,
                    alpha: 1.0,
                    parent: None,
                    tags: WindowTags(tags | WindowTags::MINIATURIZED),
                    on_screen: true,
                    title: None,
                })
                .to_vec(),
            titles: true,
        });
        assert_eq!(frames(&mut t, &world), []);
        open(&mut world, 4, 10, STANDARD);
        assert_eq!(frames(&mut t, &world), [(4, VISIBLE)]);
        // Back: still parked, in workspace 1, and the floating one still knows where
        // it was.
        open_at(&mut world, 1, PARKED);
        open_with(&mut world, 2, WindowTags::DOCUMENT, PARKED);
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, PARKED), (2, PARKED), (4, VISIBLE)]
        );
        assert_eq!(
            sorted(
                t.unparked(&world)
                    .iter()
                    .map(|t| (t.id.0, t.frame))
                    .collect()
            ),
            [(1, VISIBLE), (2, float)]
        );
        t.command(&world, Command::Workspace(WorkspaceRef::Number(1)), None);
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, VISIBLE), (2, float), (4, PARKED)]
        );
    }

    #[test]
    fn a_floating_window_shown_again_before_it_reaches_its_corner_still_comes_back() {
        let mut world = world();
        let mut t = tiling();
        let float = Rect::new(600.0, 100.0, 300.0, 200.0);
        open_with(&mut world, 1, WindowTags::DOCUMENT, float);
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        assert_eq!(frames(&mut t, &world), [(1, PARKED)]);
        // Shown again before the move to its corner is seen: nothing to do yet.
        t.command(&world, Command::Workspace(WorkspaceRef::Number(1)), None);
        assert_eq!(frames(&mut t, &world), []);
        // The move lands after all: it goes back.
        open_with(&mut world, 1, WindowTags::DOCUMENT, PARKED);
        assert_eq!(frames(&mut t, &world), [(1, float)]);
        open_with(&mut world, 1, WindowTags::DOCUMENT, float);
        assert_eq!(frames(&mut t, &world), []);
        // Moved by the user later, it is left alone.
        open_with(
            &mut world,
            1,
            WindowTags::DOCUMENT,
            Rect::new(50.0, 60.0, 300.0, 200.0),
        );
        assert_eq!(frames(&mut t, &world), []);
    }

    /// A session written out and read back, as when `run` stops and starts again.
    fn saved(t: &Tiling, world: &World) -> Session {
        Session::parse(&t.session(world).write()).expect("a session reads back")
    }

    #[test]
    fn a_session_taken_up_puts_every_window_back_in_its_workspace_and_place() {
        let mut world = world();
        let mut t = tiling();
        let float = Rect::new(600.0, 100.0, 300.0, 200.0);
        for id in 1..=4 {
            open(&mut world, id, 10, STANDARD);
        }
        open_with(&mut world, 5, WindowTags::DOCUMENT, float);
        t.update(&world);
        t.command(&world, Command::Resize { x: 120, y: 0 }, Some(WindowId(1)));
        t.command(&world, Command::Float(Toggle::On), Some(WindowId(2)));
        t.update(&world);
        t.command(
            &world,
            Command::MoveToWorkspace {
                to: WorkspaceRef::Number(3),
                follow: false,
            },
            Some(WindowId(4)),
        );
        t.update(&world);
        // 2 floats about its tile's centre: a target until it gets there, not saved.
        let mut before = sorted(frames(&mut t, &world));
        before.retain(|(id, _)| *id != 2);
        assert_eq!(shown(&t), 1);
        let session = saved(&t, &world);

        // The windows come back one by one, the other way round, as an app at a time
        // is observed: each goes where it was.
        let mut later = self::world();
        let mut again = tiling();
        again.resume(session.clone());
        for id in [5, 4, 3, 2, 1] {
            let w = world.window(WindowId(id)).unwrap();
            open_with(&mut later, id, w.tags.0, w.frame);
            again.update(&later);
        }
        assert_eq!(
            sorted(again.targets().iter().map(|t| (t.id.0, t.frame)).collect()),
            before
        );
        assert_eq!(
            again.workspace_of(WindowId(4)).and_then(|w| w.number()),
            Some(3)
        );
        assert!(!again.is_tiled(WindowId(2)));
        // And so on through another restart.
        let mut third = tiling();
        third.resume(saved(&again, &later));
        assert_eq!(sorted(frames(&mut third, &later)), before);

        // The workspace shown comes back too, and the windows of the others park.
        t.command(&world, Command::Workspace(WorkspaceRef::Number(3)), None);
        let laid = sorted(frames(&mut t, &world));
        let mut fourth = tiling();
        fourth.resume(saved(&t, &world));
        assert_eq!(sorted(frames(&mut fourth, &world)), laid);
        assert_eq!(shown(&fourth), 3);
    }

    #[test]
    fn a_window_number_of_another_process_is_a_new_window() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        t.update(&world);
        t.command(
            &world,
            Command::MoveToWorkspace {
                to: WorkspaceRef::Number(2),
                follow: false,
            },
            Some(WindowId(2)),
        );
        t.update(&world);
        let mut session = saved(&t, &world);
        for w in &mut session.windows {
            if w.id == WindowId(2) {
                w.pid = Pid(11);
            }
        }
        let mut again = tiling();
        again.resume(session);
        assert_eq!(again.update(&world).len(), 2);
        assert_eq!(
            again.workspace_of(WindowId(2)).and_then(|w| w.number()),
            Some(1)
        );
    }

    #[test]
    fn a_floating_window_left_in_its_corner_goes_back_where_it_was() {
        let mut world = world();
        let mut t = tiling();
        let float = Rect::new(600.0, 100.0, 300.0, 200.0);
        open_with(&mut world, 1, WindowTags::DOCUMENT, float);
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        t.update(&world);
        // MeguriWM ended without putting it back (it was killed).
        open_with(&mut world, 1, WindowTags::DOCUMENT, PARKED);
        let session = saved(&t, &world);
        let mut again = tiling();
        again.resume(session.clone());
        assert_eq!(frames(&mut again, &world), [(1, PARKED)]);
        assert_eq!(again.unparked(&world).first().map(|t| t.frame), Some(float));
        again.command(&world, Command::Workspace(WorkspaceRef::Number(1)), None);
        assert_eq!(frames(&mut again, &world), [(1, float)]);
        // Put back already, it is left where it is.
        open_with(&mut world, 1, WindowTags::DOCUMENT, float);
        let mut again = tiling();
        again.resume(session);
        assert_eq!(frames(&mut again, &world), [(1, PARKED)]);
        again.command(&world, Command::Workspace(WorkspaceRef::Number(1)), None);
        open_with(&mut world, 1, WindowTags::DOCUMENT, PARKED);
        assert_eq!(frames(&mut again, &world), [(1, float)]);
    }

    #[test]
    fn a_tree_stops_being_rebuilt_once_the_user_changes_it_or_a_new_window_joins() {
        let mut world = world();
        let mut t = tiling();
        for id in 1..=3 {
            open(&mut world, id, 10, STANDARD);
        }
        t.update(&world);
        t.command(&world, Command::Resize { x: 120, y: 0 }, Some(WindowId(1)));
        let session = saved(&t, &world);
        let shape = |t: &Tiling| t.session(&world).trees[0].1.clone();

        let mut later = self::world();
        let mut again = tiling();
        again.resume(session.clone());
        open(&mut later, 2, 10, STANDARD);
        open(&mut later, 3, 10, STANDARD);
        again.update(&later);
        // Still rebuilding: it saves the whole shape, 1 included.
        assert_eq!(shape(&again), shape(&t));
        again.command(&later, Command::Swap(Direction::Right), Some(WindowId(2)));
        again.update(&later);
        open(&mut later, 1, 10, STANDARD);
        again.update(&later);
        // 1 split a window as a new one, rather than going back to its place.
        let ids = |t: &Tiling, w: &World| t.session(w).trees[0].1.windows();
        assert_eq!(ids(&again, &later), [WindowId(3), WindowId(2), WindowId(1)]);

        let mut later = self::world();
        let mut again = tiling();
        again.resume(session);
        open(&mut later, 2, 10, STANDARD);
        open(&mut later, 9, 10, STANDARD);
        again.update(&later);
        open(&mut later, 1, 10, STANDARD);
        again.update(&later);
        assert_eq!(ids(&again, &later), [WindowId(2), WindowId(9), WindowId(1)]);
    }

    #[test]
    fn a_change_to_one_tree_leaves_the_others_being_rebuilt() {
        let mut world = world();
        let mut t = tiling();
        for id in 1..=3 {
            open(&mut world, id, 10, STANDARD);
        }
        t.update(&world);
        let mut session = saved(&t, &world);
        // Another workspace's tree, whose windows are not seen yet.
        let other = Workspace::numbered(2);
        let shape = Shape::Split {
            ratio: 0.7,
            parts: Box::new([Shape::Window(WindowId(5)), Shape::Window(WindowId(6))]),
        };
        session.trees.push((other, shape.clone()));
        let mut again = tiling();
        again.resume(session);
        again.update(&world);
        assert_eq!(
            again.command(&world, Command::Swap(Direction::Right), Some(WindowId(1))),
            Effect::Relayout
        );
        again.update(&world);
        assert!(again.begin_drag(&world, Grab::Resize, WindowId(1), at(10.0, 100.0)));
        again.end_drag(&world);
        let kept = again.session(&world).trees;
        assert!(kept.contains(&(other, shape)), "{kept:?}");
    }

    #[test]
    fn a_new_window_seen_with_the_saved_ones_goes_in_after_they_are_back() {
        let mut world = world();
        let mut t = tiling();
        for id in 1..=3 {
            open(&mut world, id, 10, STANDARD);
        }
        t.update(&world);
        t.command(&world, Command::Resize { x: 120, y: 0 }, Some(WindowId(1)));
        let session = saved(&t, &world);
        // Opened while MeguriWM was away: seen in the same update as the others.
        open(&mut world, 9, 10, STANDARD);
        let expected = sorted(frames(&mut t, &world));
        let mut again = tiling();
        again.resume(session);
        assert_eq!(sorted(frames(&mut again, &world)), expected);
    }

    #[test]
    fn a_tile_carried_when_saved_comes_back_where_it_was_picked_up() {
        let mut world = world();
        let mut t = tiling();
        for id in 1..=3 {
            open(&mut world, id, 10, STANDARD);
        }
        t.update(&world);
        t.command(&world, Command::Resize { x: 120, y: 0 }, Some(WindowId(1)));
        let before = sorted(frames(&mut t, &world));
        assert!(t.begin_drag(&world, Grab::Move, WindowId(2), at(800.0, 200.0)));
        t.drag_to(&world, at(300.0, 300.0));
        t.update(&world);
        assert_eq!(t.carrying(), Some(WindowId(2)));
        let mut again = tiling();
        again.resume(saved(&t, &world));
        assert_eq!(sorted(frames(&mut again, &world)), before);
    }

    fn magic() -> Special {
        Special::named("magic")
    }

    fn toggle() -> Command {
        Command::ToggleSpecial(magic())
    }

    fn scratch() -> Workspace {
        Workspace::special(magic())
    }

    fn close(world: &mut World, id: u32) {
        world.apply(Event::Server {
            notice: crate::ServerNotice::Destroyed,
            id: WindowId(id),
        });
    }

    #[test]
    fn a_special_workspace_opens_over_the_numbered_one_and_takes_new_windows() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        let both = sorted(frames(&mut t, &world));
        // Opened empty, it moves no focus.
        assert_eq!(t.command(&world, toggle(), None), Effect::Switched(None));
        assert_eq!(t.take_switches(), [Switch::Shown(main(), scratch())]);
        assert_eq!(t.open_special(main()), Some(magic()));
        assert_eq!(shown(&t), 1);
        assert_eq!(sorted(frames(&mut t, &world)), both);
        // A new window joins it, laid out over the numbered one, which stays.
        open(&mut world, 3, 10, STANDARD);
        let mut over = both.clone();
        over.push((3, VISIBLE));
        assert_eq!(sorted(frames(&mut t, &world)), over);
        assert_eq!(t.workspace_of(WindowId(3)), Some(scratch()));
        assert!(t.in_special(WindowId(3)) && !t.in_special(WindowId(1)));
        assert!(t.under_special(WindowId(1)) && !t.under_special(WindowId(3)));
        assert_eq!(t.special_windows(scratch()), [WindowId(3)]);
        // Closed, its window is parked.
        assert_eq!(t.command(&world, toggle(), None), Effect::Switched(None));
        assert_eq!(t.take_switches(), [Switch::Closed(main(), scratch())]);
        let mut parked = both.clone();
        parked.push((3, PARKED));
        assert_eq!(sorted(frames(&mut t, &world)), parked);
        assert!(t.is_parked(WindowId(3)) && !t.under_special(WindowId(1)));
        // `workspace special:magic` opens it, and never closes it.
        let show = Command::Workspace(WorkspaceRef::Special(magic()));
        assert_eq!(
            t.command(&world, show, None),
            Effect::Switched(Some(WindowId(3)))
        );
        assert_eq!(t.command(&world, show, None), Effect::None);
        assert_eq!(sorted(frames(&mut t, &world)), over);
        // Another special workspace takes its place.
        let other = Command::ToggleSpecial(Special::named("other"));
        assert_eq!(t.command(&world, other, None), Effect::Switched(None));
        assert_eq!(t.open_special(main()), Some(Special::named("other")));
        assert_eq!(sorted(frames(&mut t, &world)), parked);
    }

    #[test]
    fn focus_goes_into_a_special_workspace_as_it_opens_and_back_as_it_closes() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        focus(&mut world, 2);
        t.update(&world);
        t.command(&world, toggle(), None);
        open(&mut world, 3, 10, STANDARD);
        open(&mut world, 4, 10, STANDARD);
        for id in [4, 3] {
            focus(&mut world, id);
            t.update(&world);
        }
        // Closing it with 3 focused: focus goes to 2, focused last under it.
        assert_eq!(
            t.command(&world, toggle(), None),
            Effect::Switched(Some(WindowId(2)))
        );
        focus(&mut world, 1);
        t.update(&world);
        // Opening it again focuses 3, focused there last, with the focus under it.
        assert_eq!(
            t.command(&world, toggle(), None),
            Effect::Switched(Some(WindowId(3)))
        );
        // Closing it with the focus elsewhere moves none.
        assert_eq!(t.command(&world, toggle(), None), Effect::Switched(None));
    }

    #[test]
    fn a_special_workspace_opens_without_taking_the_focus_from_another_app() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 9, 20, STANDARD);
        t.update(&world);
        t.command(&world, toggle(), None);
        open(&mut world, 2, 10, STANDARD);
        focus(&mut world, 2);
        t.update(&world);
        t.command(&world, toggle(), None);
        // An app out of scope has the focus, as a command read from stdin finds it.
        world.apply(Event::AppActivated(Pid(20)));
        world.apply(Event::FocusedWindowChanged {
            pid: Pid(20),
            id: Some(WindowId(9)),
        });
        t.update(&world);
        assert_eq!(t.command(&world, toggle(), None), Effect::Switched(None));
        assert_eq!(t.open_special(main()), Some(magic()));
        // Nor does moving a window there with follow.
        t.command(&world, toggle(), None);
        assert_eq!(
            t.command(
                &world,
                Command::MoveToWorkspace {
                    to: WorkspaceRef::Special(magic()),
                    follow: true,
                },
                Some(WindowId(1)),
            ),
            Effect::Switched(None)
        );
        assert_eq!(t.workspace_of(WindowId(1)), Some(scratch()));
    }

    #[test]
    fn a_special_workspace_stays_open_over_another_numbered_one_unless_set_to_hide() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        open(&mut world, 5, 10, STANDARD);
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(1)), None);
        t.command(&world, toggle(), None);
        open(&mut world, 2, 10, STANDARD);
        focus(&mut world, 2);
        t.update(&world);
        t.take_switches();
        // Workspace 2 under it; the focus stays in it.
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None),
            Effect::Switched(None)
        );
        assert_eq!(
            t.take_switches(),
            [Switch::Shown(main(), Workspace::numbered(2))]
        );
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, PARKED), (2, VISIBLE), (5, VISIBLE)]
        );
        // Relative workspaces count from the numbered one.
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Relative(-1)), None),
            Effect::Switched(None)
        );
        assert_eq!((shown(&t), t.open_special(main())), (1, Some(magic())));
        t.take_switches();
        // Set to hide, it closes first, and its focus goes to the one shown.
        t.set_special(SpecialSettings {
            hide_on_workspace_change: true,
            ..SpecialSettings::default()
        });
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None),
            Effect::Switched(Some(WindowId(5)))
        );
        assert_eq!(
            t.take_switches(),
            [
                Switch::Closed(main(), scratch()),
                Switch::Shown(main(), Workspace::numbered(2))
            ]
        );
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, PARKED), (2, PARKED), (5, VISIBLE)]
        );
    }

    #[test]
    fn a_window_moved_to_a_special_workspace_opens_it_and_one_moved_out_closes_it() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        focus(&mut world, 2);
        let both = sorted(frames(&mut t, &world));
        let to = |to, follow| Command::MoveToWorkspace { to, follow };
        let special = WorkspaceRef::Special(magic());
        // Without following, nothing opens.
        assert_eq!(
            t.command(&world, to(special, false), Some(WindowId(1))),
            Effect::Relayout
        );
        assert_eq!(t.open_special(main()), None);
        assert_eq!(sorted(frames(&mut t, &world)), [(1, PARKED), (2, VISIBLE)]);
        // Following, it opens, with the window moved focused there last.
        assert_eq!(
            t.command(&world, to(special, true), None),
            Effect::Switched(Some(WindowId(2)))
        );
        assert_eq!(t.take_switches(), [Switch::Shown(main(), scratch())]);
        assert_eq!(sorted(frames(&mut t, &world)), both);
        // Moved out following, it closes it, though 1 is left in it.
        assert_eq!(
            t.command(&world, to(WorkspaceRef::Number(1), true), None),
            Effect::Switched(None)
        );
        assert_eq!(t.take_switches(), [Switch::Closed(main(), scratch())]);
        assert_eq!(sorted(frames(&mut t, &world)), [(1, PARKED), (2, VISIBLE)]);
        assert_eq!(t.workspace_of(WindowId(1)), Some(scratch()));
    }

    #[test]
    fn pinned_windows_stay_out_of_special_workspaces_and_show_over_them() {
        let mut world = world();
        let mut t = tiling();
        pinned_window(&mut t, &mut world);
        let to_special = Command::MoveToWorkspace {
            to: WorkspaceRef::Special(magic()),
            follow: true,
        };
        assert_eq!(
            t.command(&world, to_special, Some(WindowId(1))),
            Effect::None
        );
        t.command(&world, toggle(), None);
        open_with(&mut world, 2, WindowTags::DOCUMENT, FLOAT);
        t.update(&world);
        assert_eq!(t.workspace_of(WindowId(2)), Some(scratch()));
        // Pinned in it, a window leaves for the numbered one; unpinned with it open,
        // one joins it, as in Hyprland.
        assert_eq!(
            t.command(&world, Command::Pin(Toggle::On), Some(WindowId(2))),
            Effect::Relayout
        );
        assert_eq!(t.workspace_of(WindowId(2)), ws(1));
        assert_eq!(
            t.command(&world, Command::Pin(Toggle::Off), Some(WindowId(1))),
            Effect::Relayout
        );
        assert_eq!(t.workspace_of(WindowId(1)), Some(scratch()));
        t.update(&world);
        // Raised in that order as it opens: the pinned window last.
        assert_eq!(t.special_windows(scratch()), [WindowId(1), WindowId(2)]);
        assert!(!t.under_special(WindowId(2)));
        // Focus on the pinned window leaves it open.
        focus(&mut world, 1);
        t.update(&world);
        focus(&mut world, 2);
        t.update(&world);
        assert_eq!(t.open_special(main()), Some(magic()));
    }

    #[test]
    fn focus_under_a_special_workspace_closes_it_and_focus_in_one_closed_opens_it() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        t.command(&world, toggle(), None);
        open(&mut world, 2, 10, STANDARD);
        focus(&mut world, 2);
        t.update(&world);
        t.take_switches();
        // The user clicks 1, under it.
        focus(&mut world, 1);
        assert_eq!(sorted(frames(&mut t, &world)), [(1, VISIBLE), (2, PARKED)]);
        assert_eq!(t.take_switches(), [Switch::Closed(main(), scratch())]);
        // Focus comes to 2 in it, closed (Cmd-Tab): it opens again.
        focus(&mut world, 2);
        assert_eq!(sorted(frames(&mut t, &world)), [(1, VISIBLE), (2, VISIBLE)]);
        assert_eq!(t.take_switches(), [Switch::Shown(main(), scratch())]);
        // With fallthrough, focus under it leaves it open.
        t.set_special(SpecialSettings {
            fallthrough: true,
            ..SpecialSettings::default()
        });
        assert!(!t.under_special(WindowId(1)));
        focus(&mut world, 1);
        t.update(&world);
        assert_eq!(t.open_special(main()), Some(magic()));
        // A focus asked for closes nothing when it comes.
        t.set_special(SpecialSettings::default());
        focus(&mut world, 2);
        t.update(&world);
        t.focus_asked(WindowId(1));
        focus(&mut world, 1);
        t.update(&world);
        assert_eq!(t.open_special(main()), Some(magic()));
    }

    #[test]
    fn a_click_under_a_special_workspace_on_an_app_s_last_window_closes_it() {
        let mut world = world();
        let mut t = Tiling::new(
            Scope::bundles([
                "dev.meguri.fixture".to_owned(),
                "com.example.other".to_owned(),
            ]),
            Settings {
                gaps: GAPS,
                rules: Vec::new(),
                area: None,
                border: 0.0,
            },
        );
        // As the core does: the layout is worked out only for a change that asks it.
        let apply = |world: &mut World, t: &mut Tiling, event: Event| {
            if world
                .apply(event)
                .iter()
                .any(crate::world::Change::lays_out)
            {
                t.update(world);
            }
        };
        open(&mut world, 1, 20, STANDARD); // under it, in the other app
        apply(&mut world, &mut t, Event::AppActivated(Pid(20)));
        let focused = |id| Event::FocusedWindowChanged {
            pid: Pid(if id == 1 { 20 } else { 10 }),
            id: Some(WindowId(id)),
        };
        apply(&mut world, &mut t, focused(1));
        t.command(&world, toggle(), None);
        open(&mut world, 2, 10, STANDARD);
        apply(&mut world, &mut t, Event::AppActivated(Pid(10)));
        apply(&mut world, &mut t, focused(2));
        assert_eq!(t.workspace_of(WindowId(2)), Some(scratch()));
        // A click on 1 activates its app, which first gives the window it had in
        // front, not confirmed yet; then reads back that same window.
        apply(&mut world, &mut t, Event::AppActivated(Pid(20)));
        assert_eq!(t.open_special(main()), Some(magic()), "not confirmed yet");
        apply(&mut world, &mut t, focused(1));
        assert_eq!(t.open_special(main()), None);
        assert!(t.is_parked(WindowId(2)));
    }

    #[test]
    fn a_special_workspace_closes_once_its_last_window_is_gone() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        t.command(&world, toggle(), None);
        open(&mut world, 2, 10, STANDARD);
        open_with(&mut world, 3, WindowTags::DOCUMENT, FLOAT);
        t.update(&world);
        t.take_switches();
        close(&mut world, 2);
        t.update(&world);
        assert_eq!(t.open_special(main()), Some(magic()));
        // Floating windows count too.
        close(&mut world, 3);
        assert_eq!(frames(&mut t, &world), [(1, VISIBLE)]);
        assert_eq!(t.take_switches(), [Switch::Closed(main(), scratch())]);
        // Opened empty, it stays open.
        t.command(&world, toggle(), None);
        t.update(&world);
        t.update(&world);
        assert_eq!(t.open_special(main()), Some(magic()));
        // Unless set not to, as Hyprland's `close_special_on_empty`.
        t.set_special(SpecialSettings {
            close_on_empty: false,
            ..SpecialSettings::default()
        });
        open(&mut world, 4, 10, STANDARD);
        t.update(&world);
        close(&mut world, 4);
        t.update(&world);
        assert_eq!(t.open_special(main()), Some(magic()));
    }

    #[test]
    fn focus_moves_only_within_a_special_workspace_open() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        t.update(&world);
        t.command(&world, toggle(), None);
        open(&mut world, 3, 10, STANDARD);
        focus(&mut world, 3);
        t.update(&world);
        // 1 and 2 lie under it, left and right.
        for dir in [Direction::Left, Direction::Right] {
            assert_eq!(t.command(&world, Command::Focus(dir), None), Effect::None);
        }
        open(&mut world, 4, 10, STANDARD);
        focus(&mut world, 4);
        t.update(&world);
        assert_eq!(
            t.command(&world, Command::Focus(Direction::Left), None),
            Effect::Focus(WindowId(3))
        );
    }

    #[test]
    fn workspace_rules_name_special_workspaces() {
        let mut world = world();
        let rule = GapRule {
            filter: crate::Filter::parse("s[true]").unwrap(),
            inner: None,
            outer: Some(crate::layout::Sides {
                top: 0.0,
                right: 300.0,
                bottom: 0.0,
                left: 300.0,
            }),
        };
        let mut t = Tiling::new(
            Scope::bundles(["dev.meguri.fixture".to_owned()]),
            Settings {
                gaps: GAPS,
                rules: vec![rule],
                area: None,
                border: 0.0,
            },
        );
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        t.command(&world, toggle(), None);
        open(&mut world, 2, 10, STANDARD);
        assert_eq!(
            sorted(frames(&mut t, &world)),
            [(1, VISIBLE), (2, Rect::new(300.0, 30.0, 400.0, 600.0))]
        );
    }

    #[test]
    fn a_special_workspace_open_comes_back_with_the_session() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        t.command(&world, toggle(), None);
        open(&mut world, 2, 10, STANDARD);
        open(&mut world, 3, 10, STANDARD);
        let before = sorted(frames(&mut t, &world));
        let session = saved(&t, &world);
        assert_eq!(session.special, [(main(), magic())]);
        let mut again = tiling();
        again.resume(session);
        assert_eq!(sorted(frames(&mut again, &world)), before);
        assert_eq!(again.workspace_of(WindowId(3)), Some(scratch()));
        // Its last window gone, it closes.
        close(&mut world, 2);
        close(&mut world, 3);
        again.update(&world);
        assert_eq!(again.open_special(main()), None);
    }

    #[test]
    fn an_empty_special_workspace_in_place_of_one_takes_the_focus_out_of_it() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        t.command(&world, toggle(), None);
        open(&mut world, 2, 10, STANDARD);
        focus(&mut world, 2);
        t.update(&world);
        t.take_switches();
        // 2 is parked as `other` opens empty: focus goes under it, to 1.
        let other = Special::named("other");
        assert_eq!(
            t.command(&world, Command::ToggleSpecial(other), None),
            Effect::Switched(Some(WindowId(1)))
        );
        assert_eq!(
            t.take_switches(),
            [
                Switch::Closed(main(), scratch()),
                Switch::Shown(main(), Workspace::special(other))
            ]
        );
    }

    #[test]
    fn a_switch_under_an_empty_special_workspace_moves_the_focus_it_hides() {
        let mut world = world();
        let mut t = tiling();
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        open(&mut world, 5, 10, STANDARD);
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(1)), None);
        open(&mut world, 1, 10, STANDARD);
        focus(&mut world, 1);
        t.update(&world);
        // Opened empty over 1, it leaves the focus there.
        assert_eq!(t.command(&world, toggle(), None), Effect::Switched(None));
        // Workspace 2 under it hides 1: focus goes to 5, and it stays open.
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None),
            Effect::Switched(Some(WindowId(5)))
        );
        assert_eq!(t.open_special(main()), Some(magic()));
    }

    #[test]
    fn the_last_window_moved_silently_out_of_a_special_workspace_leaves_the_focus_under_it() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        t.command(&world, toggle(), None);
        open(&mut world, 2, 10, STANDARD);
        focus(&mut world, 2);
        t.update(&world);
        assert_eq!(
            t.command(&world, silently(3), Some(WindowId(2))),
            Effect::Switched(Some(WindowId(1)))
        );
        t.update(&world);
        assert_eq!(t.open_special(main()), None);
        assert_eq!(t.workspace_of(WindowId(2)), ws(3));
    }

    #[test]
    fn a_window_moved_between_numbered_ones_leaves_a_special_workspace_open() {
        // As Hyprland's `moveToWorkspace`, which changes the workspace without
        // `hide_special_on_workspace_change`.
        let mut world = world();
        let mut t = tiling();
        t.set_special(SpecialSettings {
            hide_on_workspace_change: true,
            fallthrough: true,
            ..SpecialSettings::default()
        });
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        t.command(&world, toggle(), None);
        open(&mut world, 2, 10, STANDARD);
        focus(&mut world, 1);
        t.update(&world);
        let to_two = Command::MoveToWorkspace {
            to: WorkspaceRef::Number(2),
            follow: true,
        };
        t.command(&world, to_two, Some(WindowId(1)));
        assert_eq!(shown(&t), 2);
        assert_eq!(t.open_special(main()), Some(magic()));
        // A switch closes it.
        t.command(&world, Command::Workspace(WorkspaceRef::Number(1)), None);
        assert_eq!(t.open_special(main()), None);
    }

    #[test]
    fn a_pinned_window_dragged_stays_out_of_a_special_workspace_and_ones_under_it_stay_put() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 3, 10, STANDARD);
        pinned_window(&mut t, &mut world);
        t.command(&world, toggle(), None);
        open(&mut world, 2, 10, STANDARD);
        t.update(&world);
        assert!(t.begin_drag(&world, Grab::Move, WindowId(1), at(700.0, 150.0)));
        t.drag_to(&world, at(650.0, 200.0));
        t.update(&world);
        assert_eq!(t.workspace_of(WindowId(1)), ws(1));
        assert_eq!(t.end_drag(&world), Some((WindowId(1), Grab::Move)));
        assert_eq!(t.workspace_of(WindowId(1)), ws(1));
        // Its last other window gone, it closes: the pinned one is not in it.
        close(&mut world, 2);
        t.update(&world);
        assert_eq!(t.open_special(main()), None);
        // Under one open, a window is not picked up, as the pointer passes over it.
        t.command(&world, toggle(), None);
        assert!(t.under_special(WindowId(3)));
        assert!(!t.begin_drag(&world, Grab::Move, WindowId(3), at(150.0, 150.0)));
        assert!(!t.begin_drag(&world, Grab::Resize, WindowId(3), at(150.0, 150.0)));
    }

    #[test]
    fn a_special_workspace_left_with_its_space_stays_open() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        t.command(&world, toggle(), None);
        open(&mut world, 2, 10, STANDARD);
        t.update(&world);
        let on = |world: &mut World, space: u64| {
            world.apply(Event::DisplaysChanged(vec![Display {
                id: DisplayId(1),
                monitor: Monitor::named(&format!("{}", 1)),
                name: String::new(),
                bounds: Rect::new(0.0, 0.0, 1000.0, 630.0),
                visible: VISIBLE,
                current_space: Some(SpaceId(space)),
                scale: 1.0,
            }]));
        };
        // Another Space shown, its window leaves (as one off screen with it would).
        on(&mut world, 8);
        open(&mut world, 2, 10, STANDARD | WindowTags::MINIATURIZED);
        t.update(&world);
        assert_eq!(t.open_special(main()), Some(magic()));
        // Back, so is its window.
        on(&mut world, 7);
        open(&mut world, 2, 10, STANDARD);
        t.update(&world);
        assert_eq!(t.workspace_of(WindowId(2)), Some(scratch()));
        assert!(!t.is_parked(WindowId(2)));
    }

    #[test]
    fn a_special_workspace_taken_up_without_its_windows_closes_once_they_are_listed() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        t.update(&world);
        t.command(&world, toggle(), None);
        open(&mut world, 2, 10, STANDARD);
        t.update(&world);
        let session = saved(&t, &world);
        // 2 closed while `run` was stopped; its app still runs.
        close(&mut world, 2);
        let mut again = tiling();
        again.resume(session);
        again.update(&world);
        assert_eq!(
            again.open_special(main()),
            Some(magic()),
            "it may still come"
        );
        world.take_listing();
        world.apply(Event::WindowsListed(vec![WindowId(1)]));
        assert!(world.is_synced());
        again.update(&world);
        assert_eq!(again.open_special(main()), None);
        // New windows go to the numbered one.
        open(&mut world, 3, 10, STANDARD);
        again.update(&world);
        assert_eq!(again.workspace_of(WindowId(3)), ws(1));
    }

    fn window_rule(statics: Vec<window_rule::Static>) -> WindowRule {
        let mut matcher = window_rule::Match::default();
        matcher.set(window_rule::Prop::Class(window_rule::Pattern::new(
            r"dev\.meguri\..*",
        )));
        WindowRule {
            matcher,
            statics,
            dynamics: Vec::new(),
        }
    }

    fn to_workspace(n: u8, silent: bool) -> WindowRule {
        window_rule(vec![window_rule::Static::Workspace(Some((
            WorkspaceRef::Number(n),
            silent,
        )))])
    }

    fn open_framed(world: &mut World, id: u32, pid: i32, tags: u64, bounds: Rect) {
        world.apply(Event::ServerWindows {
            windows: vec![ServerWindow {
                id: WindowId(id),
                pid: Pid(pid),
                bounds,
                level: 0,
                alpha: 1.0,
                parent: None,
                tags: WindowTags(tags),
                on_screen: true,
                title: None,
            }],
            titles: true,
        });
    }

    fn numbered(n: u8) -> Option<Workspace> {
        Some(Workspace::numbered(n))
    }

    /// A tiling with window 1 tiled and focused, updated once.
    fn started(world: &mut World) -> Tiling {
        let mut t = tiling();
        open(world, 1, 10, STANDARD);
        focus(world, 1);
        t.update(world);
        t
    }

    #[test]
    fn window_rules_float_or_tile_a_window_as_it_is_first_managed() {
        use window_rule::Static;
        let mut world = world();
        let mut t = tiling();
        t.set_window_rules(vec![window_rule(vec![Static::Float(true)])]);
        open(&mut world, 1, 10, STANDARD);
        assert_eq!(frames(&mut t, &world), [], "floats where it is");
        assert!(!t.is_tiled(WindowId(1)));
        t.set_window_rules(vec![window_rule(vec![
            Static::Float(false),
            Static::Pin(true),
        ])]);
        open(&mut world, 2, 10, WindowTags::DOCUMENT); // fixed size: would float
        assert_eq!(frames(&mut t, &world), [(2, VISIBLE)]);
        assert!(!t.is_pinned(WindowId(2)), "a tile is not pinned");
        t.set_window_rules(vec![window_rule(vec![Static::Float(true)])]);
        assert_eq!(
            frames(&mut t, &world),
            [(2, VISIBLE)],
            "rules made later leave the windows managed be"
        );
    }

    #[test]
    fn a_window_floated_by_a_rule_floats_still_when_it_becomes_tileable() {
        use window_rule::Static;
        let mut world = world();
        let mut t = tiling();
        t.set_window_rules(vec![window_rule(vec![
            Static::Float(true),
            Static::Pin(true),
        ])]);
        open(&mut world, 1, 10, WindowTags::DOCUMENT); // fixed size: floats anyway
        assert_eq!(frames(&mut t, &world), []);
        assert!(t.is_pinned(WindowId(1)));
        open(&mut world, 1, 10, STANDARD); // the app made it resizable
        assert_eq!(frames(&mut t, &world), [], "floats still");
        assert!(!t.is_tiled(WindowId(1)));
        assert!(t.is_pinned(WindowId(1)), "and stays pinned");
    }

    #[test]
    fn a_window_rule_opens_a_window_in_its_workspace_shown_or_quietly() {
        let mut world = world();
        let mut t = started(&mut world);
        t.set_window_rules(vec![to_workspace(3, false)]);
        open(&mut world, 2, 10, STANDARD);
        t.update(&world);
        assert_eq!(t.workspace_of(WindowId(2)), numbered(3));
        assert_eq!(shown(&t), 3, "the workspace is shown");
        assert_eq!(
            t.take_focus(),
            None,
            "macOS focuses it: its app is in front"
        );
        focus(&mut world, 2);
        t.update(&world);
        t.set_window_rules(vec![to_workspace(5, true)]);
        open(&mut world, 4, 10, STANDARD);
        focus(&mut world, 4);
        let targets = frames(&mut t, &world);
        assert_eq!(t.workspace_of(WindowId(4)), numbered(5));
        assert_eq!(shown(&t), 3, "silent: macOS focusing it shows nothing");
        assert!(targets.contains(&(4, PARKED)), "{targets:?}");
        assert_eq!(t.take_focus(), Some(WindowId(2)));
        assert_eq!(t.take_focus(), None);
        focus(&mut world, 2);
        t.update(&world);
        focus(&mut world, 4);
        t.update(&world);
        assert_eq!(shown(&t), 5, "focused later, it shows its workspace");
    }

    #[test]
    fn a_quiet_window_gives_the_focus_back_whenever_macos_reports_it() {
        let launch = |focus_first: bool| {
            let mut world = world();
            let mut t = started(&mut world);
            t.set_window_rules(vec![to_workspace(5, true)]);
            // The app starting: no window focused for a moment.
            world.apply(Event::FocusedWindowChanged {
                pid: Pid(10),
                id: None,
            });
            t.update(&world);
            if focus_first {
                // Its focus reported before the window is seen.
                focus(&mut world, 4);
                t.update(&world);
            }
            open(&mut world, 4, 10, STANDARD);
            t.update(&world);
            focus(&mut world, 4);
            t.update(&world);
            assert_eq!(shown(&t), 1, "focus first: {focus_first}");
            assert_eq!(
                t.take_focus(),
                Some(WindowId(1)),
                "focus first: {focus_first}"
            );
        };
        launch(false);
        launch(true);
    }

    #[test]
    fn a_window_of_an_app_behind_is_not_kept_quiet_and_is_focused_when_switched_to() {
        let mut world = world();
        let mut t = Tiling::new(
            Scope::bundles([
                "dev.meguri.fixture".to_owned(),
                "com.example.other".to_owned(),
            ]),
            Settings {
                gaps: GAPS,
                ..Settings::default()
            },
        );
        open(&mut world, 1, 20, STANDARD);
        world.apply(Event::AppActivated(Pid(20)));
        world.apply(Event::FocusedWindowChanged {
            pid: Pid(20),
            id: Some(WindowId(1)),
        });
        t.update(&world);
        t.set_window_rules(vec![to_workspace(5, true)]);
        open(&mut world, 4, 10, STANDARD);
        t.update(&world);
        assert_eq!(t.take_focus(), None);
        // The user switches to it later.
        focus(&mut world, 4);
        t.update(&world);
        assert_eq!(shown(&t), 5);
        assert_eq!(t.take_focus(), None);
        // Not silent, behind: it is shown, and focused as Hyprland focuses it.
        world.apply(Event::AppActivated(Pid(20)));
        world.apply(Event::FocusedWindowChanged {
            pid: Pid(20),
            id: Some(WindowId(1)),
        });
        t.update(&world);
        t.set_window_rules(vec![to_workspace(7, false)]);
        open(&mut world, 6, 10, STANDARD);
        t.update(&world);
        assert_eq!(shown(&t), 7);
        assert_eq!(t.take_focus(), Some(WindowId(6)));
    }

    #[test]
    fn a_rule_under_a_special_workspace_open_is_quiet() {
        let mut world = world();
        let mut t = started(&mut world);
        t.command(&world, toggle(), None);
        open(&mut world, 2, 10, STANDARD);
        t.update(&world);
        focus(&mut world, 2);
        t.update(&world);
        assert_eq!(t.workspace_of(WindowId(2)), Some(scratch()));
        t.set_window_rules(vec![to_workspace(1, false)]);
        open(&mut world, 3, 10, STANDARD);
        focus(&mut world, 3);
        t.update(&world);
        assert_eq!(t.workspace_of(WindowId(3)), numbered(1));
        assert_eq!(t.open_special(main()), Some(magic()), "it stays open");
        assert_eq!(t.take_focus(), Some(WindowId(2)));
    }

    #[test]
    fn windows_open_before_meguriwm_started_switch_nothing() {
        let mut world = world();
        let mut t = tiling();
        t.set_window_rules(vec![to_workspace(3, false)]);
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        t.update(&world);
        assert_eq!(t.workspace_of(WindowId(1)), numbered(3));
        assert_eq!(shown(&t), 1);
        assert_eq!(t.take_switches(), []);
        assert_eq!(t.take_focus(), None);
    }

    #[test]
    fn windows_of_the_session_taken_up_keep_their_workspace() {
        let mut world = world();
        let mut t = started(&mut world);
        let mut again = tiling();
        again.set_window_rules(vec![to_workspace(3, false)]);
        again.resume(t.session(&world));
        again.update(&world);
        assert_eq!(again.workspace_of(WindowId(1)), numbered(1));
        t.update(&world);
    }

    #[test]
    fn window_rules_size_place_and_pin_a_floating_window() {
        use window_rule::{Static, Vec2};
        let mut world = world();
        let mut t = tiling();
        t.set_window_rules(vec![window_rule(vec![
            Static::Float(true),
            Static::Size(Some(Vec2::parse("500 400").unwrap())),
            Static::Center(true),
            Static::Pin(true),
        ])]);
        open(&mut world, 1, 10, STANDARD);
        assert_eq!(
            frames(&mut t, &world),
            [(1, Rect::new(250.0, 130.0, 500.0, 400.0))],
            "centred in the visible frame"
        );
        assert!(t.is_pinned(WindowId(1)));
        t.set_window_rules(vec![window_rule(vec![Static::Move(Some(
            Vec2::parse("monitor_w-window_w 0").unwrap(),
        ))])]);
        open(&mut world, 2, 10, WindowTags::DOCUMENT);
        assert!(
            frames(&mut t, &world).contains(&(2, Rect::new(700.0, 30.0, 300.0, 200.0))),
            "from the top-left of the visible frame"
        );
    }

    #[test]
    fn a_window_shown_tiny_is_placed_once_it_has_a_size() {
        use window_rule::Static;
        let mut world = world();
        let mut t = started(&mut world);
        t.set_window_rules(vec![window_rule(vec![
            Static::Float(true),
            Static::Center(true),
        ])]);
        open_framed(&mut world, 2, 10, STANDARD, Rect::new(10.0, 40.0, 1.0, 1.0));
        let targets = frames(&mut t, &world);
        assert!(!targets.iter().any(|(id, _)| *id == 2), "{targets:?}");
        open_framed(
            &mut world,
            2,
            10,
            STANDARD,
            Rect::new(10.0, 40.0, 300.0, 200.0),
        );
        assert!(frames(&mut t, &world).contains(&(2, Rect::new(350.0, 230.0, 300.0, 200.0))));
    }

    #[test]
    fn a_window_placed_quietly_in_a_hidden_workspace_comes_back_where_its_rules_have_it() {
        use window_rule::{Static, Vec2};
        let mut world = world();
        let mut t = started(&mut world);
        t.set_window_rules(vec![window_rule(vec![
            Static::Float(true),
            Static::Workspace(Some((WorkspaceRef::Number(5), true))),
            Static::Move(Some(Vec2::parse("0 0").unwrap())),
        ])]);
        open(&mut world, 2, 10, STANDARD);
        assert!(frames(&mut t, &world).contains(&(2, PARKED)));
        open_framed(&mut world, 2, 10, STANDARD, PARKED);
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(5)), None);
        assert!(frames(&mut t, &world).contains(&(2, Rect::new(0.0, 30.0, 300.0, 200.0))));
    }

    // Two displays: the main one, and another under it.
    const LOWER: Rect = Rect::new(0.0, 660.0, 1000.0, 600.0);

    fn upper() -> Monitor {
        Monitor::named("UPPER")
    }

    fn lower() -> Monitor {
        Monitor::named("LOWER")
    }

    fn upper_display() -> Display {
        Display {
            id: DisplayId(1),
            monitor: upper(),
            name: "Upper".into(),
            bounds: Rect::new(0.0, 0.0, 1000.0, 630.0),
            visible: VISIBLE,
            current_space: Some(SpaceId(7)),
            scale: 1.0,
        }
    }

    fn lower_display() -> Display {
        Display {
            id: DisplayId(2),
            monitor: lower(),
            name: "Lower".into(),
            bounds: Rect::new(0.0, 630.0, 1000.0, 630.0),
            visible: LOWER,
            current_space: Some(SpaceId(8)),
            scale: 2.0,
        }
    }

    /// Window 1 on the upper display and window 2 on the lower one, tiled.
    fn two_displays() -> (Tiling, World) {
        let mut world = world();
        world.apply(Event::DisplaysChanged(vec![
            upper_display(),
            lower_display(),
        ]));
        let mut t = tiling();
        open_at(&mut world, 1, Rect::new(100.0, 100.0, 300.0, 200.0));
        open_at(&mut world, 2, Rect::new(100.0, 800.0, 300.0, 200.0));
        settle(&mut t, &mut world);
        focus(&mut world, 1);
        t.update(&world);
        t.take_switches();
        (t, world)
    }

    fn on(t: &Tiling, id: u32) -> Option<u8> {
        t.workspace_of(WindowId(id)).and_then(Workspace::number)
    }

    #[test]
    fn monitor_selectors_read_as_hyprland_s() {
        assert_eq!(MonitorRef::parse("current"), Some(MonitorRef::Current));
        assert_eq!(
            MonitorRef::parse("l"),
            Some(MonitorRef::Direction(Direction::Left))
        );
        assert_eq!(
            MonitorRef::parse("b"),
            Some(MonitorRef::Direction(Direction::Down))
        );
        assert_eq!(MonitorRef::parse("+1"), Some(MonitorRef::Relative(1)));
        assert_eq!(MonitorRef::parse("-2"), Some(MonitorRef::Relative(-2)));
        assert_eq!(MonitorRef::parse("+x"), None);
        assert_eq!(MonitorRef::parse("1"), Some(MonitorRef::Index(1)));
        assert_eq!(
            MonitorRef::parse("desc:DELL"),
            Some(MonitorRef::Desc(Label::new("DELL")))
        );
        assert_eq!(
            MonitorRef::parse("Built-in Retina Display"),
            Some(MonitorRef::Named(Label::new("Built-in Retina Display")))
        );
        assert_eq!(MonitorRef::parse(" "), None);
    }

    #[test]
    fn each_display_shows_a_workspace_of_its_own() {
        let (mut t, world) = two_displays();
        assert_eq!((t.shown(upper()), t.shown(lower())), (Some(1), Some(2)));
        assert_eq!((on(&t, 1), on(&t, 2)), (Some(1), Some(2)));
        assert_eq!(t.focused_monitor(), Some(upper()));
        assert_eq!(sorted(frames(&mut t, &world)), [(1, VISIBLE), (2, LOWER)]);
        // Starting shows them without a switch.
        assert_eq!(t.take_switches(), []);
    }

    #[test]
    fn switching_to_a_workspace_on_another_display_focuses_that_display() {
        let (mut t, mut world) = two_displays();
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None),
            Effect::Switched(Some(WindowId(2)))
        );
        assert_eq!(t.focused_monitor(), Some(lower()));
        assert_eq!(t.take_warp(&world), Some(LOWER.center()));
        assert_eq!((t.shown(upper()), t.shown(lower())), (Some(1), Some(2)));
        // A new window opens on the display focused.
        focus(&mut world, 2);
        open_at(&mut world, 3, Rect::new(100.0, 100.0, 300.0, 200.0));
        t.update(&world);
        assert_eq!(on(&t, 3), Some(2));
        // A workspace no display has yet comes on the focused one.
        t.command(&world, Command::Workspace(WorkspaceRef::Number(4)), None);
        assert_eq!((t.shown(upper()), t.shown(lower())), (Some(1), Some(4)));
        assert_eq!(t.monitor_of(Workspace::numbered(4)), Some(lower()));
    }

    #[test]
    fn the_pointer_on_another_display_focuses_it() {
        let (mut t, mut world) = two_displays();
        assert!(t.pointer_moved(&world, at(500.0, 900.0)));
        assert!(!t.pointer_moved(&world, at(600.0, 900.0)));
        assert_eq!(t.focused_monitor(), Some(lower()));
        open_at(&mut world, 3, Rect::new(100.0, 100.0, 300.0, 200.0));
        t.update(&world);
        assert_eq!(on(&t, 3), Some(2));
        t.set_monitors(MonitorSettings {
            mouse_focuses: false,
            ..MonitorSettings::default()
        });
        assert!(!t.pointer_moved(&world, at(500.0, 100.0)));
        assert_eq!(t.focused_monitor(), Some(lower()));
    }

    #[test]
    fn a_display_is_focused_by_name_direction_or_place() {
        let (mut t, world) = two_displays();
        let focus_on = |t: &mut Tiling, to| t.command(&world, Command::FocusMonitor(to), None);
        assert_eq!(
            focus_on(&mut t, MonitorRef::Direction(Direction::Down)),
            Effect::Focus(WindowId(2))
        );
        assert_eq!(t.take_warp(&world), Some(LOWER.center()));
        assert_eq!(
            focus_on(&mut t, MonitorRef::Index(0)),
            Effect::Focus(WindowId(1))
        );
        assert_eq!(
            focus_on(&mut t, MonitorRef::Relative(1)),
            Effect::Focus(WindowId(2))
        );
        assert_eq!(
            focus_on(&mut t, MonitorRef::Relative(1)),
            Effect::Focus(WindowId(1))
        );
        assert_eq!(
            focus_on(&mut t, MonitorRef::Named(Label::new("LOWER"))),
            Effect::Focus(WindowId(2))
        );
        assert_eq!(
            focus_on(&mut t, MonitorRef::Desc(Label::new("Upp"))),
            Effect::Focus(WindowId(1))
        );
        assert_eq!(
            focus_on(&mut t, MonitorRef::Direction(Direction::Up)),
            Effect::None
        );
    }

    #[test]
    fn focus_in_a_direction_goes_on_to_the_next_display() {
        let (mut t, world) = two_displays();
        assert_eq!(
            t.command(&world, Command::Focus(Direction::Down), Some(WindowId(1))),
            Effect::Focus(WindowId(2))
        );
        assert_eq!(t.focused_monitor(), Some(lower()));
        // Nothing beyond the lower one: round to the other edge of it, which is
        // window 2 itself.
        assert_eq!(
            t.command(&world, Command::Focus(Direction::Down), Some(WindowId(2))),
            Effect::None
        );
        t.set_monitors(MonitorSettings {
            direction_fallback: false,
            ..MonitorSettings::default()
        });
        assert_eq!(
            t.command(&world, Command::Focus(Direction::Up), Some(WindowId(2))),
            Effect::None
        );
    }

    #[test]
    fn a_window_moves_to_another_display() {
        let (mut t, mut world) = two_displays();
        open_at(&mut world, 3, Rect::new(600.0, 100.0, 300.0, 200.0));
        settle(&mut t, &mut world);
        let to_lower = Command::MoveToMonitor {
            to: MonitorRef::Direction(Direction::Down),
            follow: false,
        };
        t.command(&world, to_lower, Some(WindowId(3)));
        assert_eq!(on(&t, 3), Some(2));
        assert_eq!(t.focused_monitor(), Some(upper()));
        let laid = sorted(frames(&mut t, &world));
        assert!(
            laid.iter()
                .all(|(id, f)| (*id == 1) == (f.max_y() <= 630.0)),
            "{laid:?}"
        );
        // With follow, the focus goes along.
        let to_upper = Command::MoveToMonitor {
            to: MonitorRef::Direction(Direction::Up),
            follow: true,
        };
        t.command(&world, to_upper, Some(WindowId(2)));
        assert_eq!(on(&t, 2), Some(1));
        assert_eq!(t.focused_monitor(), Some(upper()));
    }

    #[test]
    fn a_tile_moved_past_the_edge_of_its_display_goes_onto_the_next() {
        let (mut t, world) = two_displays();
        assert_eq!(
            t.command(&world, Command::Move(Direction::Down), Some(WindowId(1))),
            Effect::Relayout
        );
        assert_eq!(on(&t, 1), Some(2));
        assert_eq!(t.focused_monitor(), Some(lower()));
        // The upper display, left empty, still shows workspace 1.
        assert_eq!(t.shown(upper()), Some(1));
    }

    #[test]
    fn a_tile_on_the_edge_of_its_area_reaches_over_the_outer_gap_and_the_menu_bar() {
        let (mut t, mut world) = two_displays();
        t.set_gaps(Gaps::even(5.0, 20.0), Vec::new());
        open_at(&mut world, 3, Rect::new(100.0, 900.0, 300.0, 200.0));
        settle(&mut t, &mut world);
        assert_eq!(on(&t, 3), Some(1), "opened on the display focused");
        t.command(
            &world,
            Command::MoveToMonitor {
                to: MonitorRef::Direction(Direction::Down),
                follow: false,
            },
            Some(WindowId(3)),
        );
        settle(&mut t, &mut world);
        // Windows 2 and 3 side by side on the lower display, 20 below its top.
        let laid = sorted(frames(&mut t, &world));
        assert!(
            laid.iter().all(|(id, f)| *id == 1 || f.origin.y == 680.0),
            "{laid:?}"
        );
        assert_eq!(
            t.command(&world, Command::Move(Direction::Up), Some(WindowId(3))),
            Effect::Relayout
        );
        assert_eq!(on(&t, 3), Some(1));
        // And down again, from the bottom of the upper one.
        assert_eq!(
            t.command(&world, Command::Move(Direction::Down), Some(WindowId(3))),
            Effect::Relayout
        );
        assert_eq!(on(&t, 3), Some(2));
    }

    #[test]
    fn workspaces_move_between_displays_and_trade_places() {
        let (mut t, world) = two_displays();
        let down = MonitorRef::Direction(Direction::Down);
        // The workspace shown here goes to the lower display, and this one shows
        // another.
        t.command(
            &world,
            Command::MoveWorkspace {
                workspace: None,
                to: down,
            },
            None,
        );
        assert_eq!(t.monitor_of(Workspace::numbered(1)), Some(lower()));
        assert_eq!(t.shown(lower()), Some(1));
        assert_eq!(t.focused_monitor(), Some(lower()));
        let upper_shows = t.shown(upper()).unwrap();
        assert!(![1, 2].contains(&upper_shows), "{upper_shows}");
        // Workspace 2, hidden on the lower display, comes here.
        t.command(
            &world,
            Command::WorkspaceHere(WorkspaceRef::Number(2)),
            None,
        );
        assert_eq!(t.shown(lower()), Some(2));
        assert_eq!(t.monitor_of(Workspace::numbered(1)), Some(lower()));
        t.command(&world, Command::FocusMonitor(MonitorRef::Index(0)), None);
        // Workspace 2, shown on the lower display, trades places with this one.
        t.command(
            &world,
            Command::WorkspaceHere(WorkspaceRef::Number(2)),
            None,
        );
        assert_eq!(
            (t.shown(upper()), t.shown(lower())),
            (Some(2), Some(upper_shows))
        );
        t.command(
            &world,
            Command::SwapMonitors(MonitorRef::Current, down),
            None,
        );
        assert_eq!(
            (t.shown(upper()), t.shown(lower())),
            (Some(upper_shows), Some(2))
        );
    }

    #[test]
    fn a_display_unplugged_hands_its_workspaces_over_and_takes_them_back() {
        let (mut t, mut world) = two_displays();
        world.apply(Event::DisplaysChanged(vec![upper_display()]));
        t.update(&world);
        assert_eq!(t.monitor_of(Workspace::numbered(2)), Some(upper()));
        assert_eq!(t.shown(upper()), Some(1));
        assert_eq!(t.shown(lower()), None);
        // Shown on the one left meanwhile, and back.
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        assert_eq!(t.shown(upper()), Some(2));
        world.apply(Event::DisplaysChanged(vec![
            upper_display(),
            lower_display(),
        ]));
        settle(&mut t, &mut world);
        assert_eq!((t.shown(upper()), t.shown(lower())), (Some(1), Some(2)));
        assert_eq!(t.monitor_of(Workspace::numbered(2)), Some(lower()));
        assert_eq!(world.window(WindowId(2)).map(|w| w.frame), Some(LOWER));
    }

    /// A rule that puts 300 points on the left and right of the workspaces `filter`
    /// matches.
    fn wide_rule(filter: &str) -> GapRule {
        GapRule {
            filter: crate::Filter::parse(filter).unwrap(),
            inner: None,
            outer: Some(crate::layout::Sides {
                top: 0.0,
                right: 300.0,
                bottom: 0.0,
                left: 300.0,
            }),
        }
    }

    fn frame_of(t: &mut Tiling, world: &World, id: u32) -> Option<Rect> {
        t.update(world)
            .iter()
            .find(|x| x.id == WindowId(id))
            .map(|x| x.frame)
    }

    /// The frame of a tile alone on the upper display, and on the lower one, with
    /// [`wide_rule`].
    const NARROW_UPPER: Rect = Rect::new(300.0, 30.0, 400.0, 600.0);
    const NARROW_LOWER: Rect = Rect::new(300.0, 660.0, 400.0, 600.0);

    #[test]
    fn a_rule_on_a_monitor_follows_workspaces_across_displays() {
        let (mut t, mut world) = two_displays();
        t.settings.rules = vec![wide_rule("m[desc:Low] w[tv1]")];
        assert_eq!(frame_of(&mut t, &world, 1), Some(VISIBLE));
        assert_eq!(frame_of(&mut t, &world, 2), Some(NARROW_LOWER));
        // Workspace 2 on the upper display, as the lower one is unplugged, and back.
        world.apply(Event::DisplaysChanged(vec![upper_display()]));
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        assert_eq!(frame_of(&mut t, &world, 2), Some(VISIBLE));
        world.apply(Event::DisplaysChanged(vec![
            upper_display(),
            lower_display(),
        ]));
        settle(&mut t, &mut world);
        assert_eq!(frame_of(&mut t, &world, 2), Some(NARROW_LOWER));
        // Workspace 1 moved to the lower display.
        t.command(&world, Command::FocusMonitor(MonitorRef::Index(0)), None);
        t.command(
            &world,
            Command::MoveWorkspace {
                workspace: Some(WorkspaceRef::Number(1)),
                to: MonitorRef::Index(1),
            },
            None,
        );
        assert_eq!(t.shown(lower()), Some(1));
        assert_eq!(frame_of(&mut t, &world, 1), Some(NARROW_LOWER));
    }

    #[test]
    fn a_rule_on_the_current_monitor_follows_the_focus() {
        let (mut t, mut world) = two_displays();
        t.settings.rules = vec![wide_rule("m[current] w[tv1]")];
        assert_eq!(frame_of(&mut t, &world, 1), Some(NARROW_UPPER));
        assert_eq!(frame_of(&mut t, &world, 2), Some(LOWER));
        focus(&mut world, 2);
        assert_eq!(frame_of(&mut t, &world, 1), Some(VISIBLE));
        assert_eq!(frame_of(&mut t, &world, 2), Some(NARROW_LOWER));
        // From the focused display too.
        t.settings.rules = vec![wide_rule("m[+1] w[tv1]")];
        assert_eq!(frame_of(&mut t, &world, 1), Some(NARROW_UPPER));
        assert_eq!(frame_of(&mut t, &world, 2), Some(LOWER));
    }

    #[test]
    fn a_rule_on_a_monitor_matches_the_special_workspace_open_there() {
        let (mut t, mut world) = two_displays();
        focus(&mut world, 2);
        t.update(&world);
        t.command(&world, toggle(), None);
        open_at(&mut world, 3, Rect::new(100.0, 800.0, 300.0, 200.0));
        t.update(&world);
        assert_eq!(t.workspace_of(WindowId(3)), Some(scratch()));
        t.settings.rules = vec![wide_rule("m[desc:Low] s[true]")];
        assert_eq!(frame_of(&mut t, &world, 3), Some(NARROW_LOWER));
        t.settings.rules = vec![wide_rule("m[desc:Upp] s[true]")];
        assert_eq!(frame_of(&mut t, &world, 3), Some(LOWER));
    }

    #[test]
    fn a_window_rule_on_a_monitor_matches_the_workspace_a_window_joins() {
        let (mut t, mut world) = two_displays();
        let mut rule = window_rule(vec![window_rule::Static::Float(true)]);
        rule.matcher
            .set(window_rule::Prop::Workspace(crate::Filter::parse(
                "m[desc:Low]",
            )));
        t.set_window_rules(vec![rule]);
        open_at(&mut world, 3, Rect::new(100.0, 800.0, 300.0, 200.0));
        open_at(&mut world, 4, Rect::new(100.0, 100.0, 300.0, 200.0));
        t.update(&world);
        assert!(!t.is_tiled(WindowId(3)), "opened on the lower display");
        assert!(t.is_tiled(WindowId(4)), "opened on the upper display");
    }

    #[test]
    fn a_floating_window_keeps_its_place_on_its_display_across_unplugging() {
        let (mut t, mut world) = two_displays();
        let place = Rect::new(200.0, 700.0, 300.0, 200.0);
        float_at(&mut t, &mut world, 2, place);
        world.apply(Event::DisplaysChanged(vec![upper_display()]));
        settle(&mut t, &mut world);
        // The lower display comes back to the right of the upper one.
        let mut moved = lower_display();
        moved.bounds = Rect::new(1000.0, 0.0, 1000.0, 630.0);
        moved.visible = Rect::new(1000.0, 30.0, 1000.0, 600.0);
        world.apply(Event::DisplaysChanged(vec![upper_display(), moved]));
        settle(&mut t, &mut world);
        assert_eq!(t.shown(lower()), Some(2));
        assert_eq!(
            world.window(WindowId(2)).map(|w| w.frame),
            Some(place.offset(1000.0, -630.0))
        );
    }

    #[test]
    fn a_floating_window_shown_on_a_display_left_goes_back_where_it_was_on_it() {
        let (mut t, mut world) = two_displays();
        let place = Rect::new(200.0, 700.0, 300.0, 200.0);
        float_at(&mut t, &mut world, 2, place);
        settle(&mut t, &mut world);
        // The upper display goes: the lower one is at the origin now, and AppKit
        // put the window where it once was on it.
        let mut alone = lower_display();
        alone.bounds = Rect::new(0.0, 0.0, 1000.0, 630.0);
        alone.visible = Rect::new(0.0, 30.0, 1000.0, 600.0);
        world.apply(Event::DisplaysChanged(vec![alone]));
        open_with(
            &mut world,
            2,
            STANDARD,
            Rect::new(990.0, 620.0, 300.0, 200.0),
        );
        settle(&mut t, &mut world);
        assert_eq!(t.shown(lower()), Some(2));
        assert_eq!(
            world.window(WindowId(2)).map(|w| w.frame),
            Some(place.offset(0.0, -630.0))
        );
    }

    #[test]
    fn a_rule_binds_a_workspace_to_a_display_and_makes_it_shown_first() {
        let mut world = world();
        world.apply(Event::DisplaysChanged(vec![
            upper_display(),
            lower_display(),
        ]));
        let mut t = tiling();
        t.set_bindings(vec![
            Binding {
                workspace: Workspace::numbered(5),
                monitor: MonitorRef::Named(Label::new("Lower")),
                default: true,
            },
            Binding {
                workspace: Workspace::numbered(6),
                monitor: MonitorRef::Named(Label::new("LOWER")),
                default: false,
            },
        ]);
        t.update(&world);
        assert_eq!((t.shown(upper()), t.shown(lower())), (Some(1), Some(5)));
        // A bound workspace opens on its display, even from the other one.
        t.command(&world, Command::Workspace(WorkspaceRef::Number(6)), None);
        assert_eq!((t.shown(upper()), t.shown(lower())), (Some(1), Some(6)));
        assert_eq!(t.focused_monitor(), Some(lower()));
    }

    #[test]
    fn r_selectors_count_the_numbers_the_display_can_show() {
        assert_eq!(
            WorkspaceRef::on_monitor("r~3"),
            Some(WorkspaceRef::OnMonitorAt(3))
        );
        assert_eq!(
            WorkspaceRef::on_monitor("r+1"),
            Some(WorkspaceRef::OnMonitor(1))
        );
        assert_eq!(
            WorkspaceRef::on_monitor("r-2"),
            Some(WorkspaceRef::OnMonitor(-2))
        );
        for text in ["r5", "r~", "r+", "r~x", "+1", "e+1"] {
            assert_eq!(WorkspaceRef::on_monitor(text), None, "{text}");
        }
        // The lower display shows 2, and a rule binds 4 to it: the upper one can
        // show 1, 3, 5, 6, 7, 8, 9 and 10.
        let (mut t, world) = two_displays();
        t.set_bindings(vec![Binding {
            workspace: Workspace::numbered(4),
            monitor: MonitorRef::Named(Label::new("Lower")),
            default: false,
        }]);
        t.update(&world);
        let go = |t: &mut Tiling, to| {
            t.command(&world, Command::Workspace(to), None);
            (t.shown(upper()), t.shown(lower()))
        };
        assert_eq!(go(&mut t, WorkspaceRef::OnMonitorAt(3)), (Some(5), Some(2)));
        assert_eq!(go(&mut t, WorkspaceRef::OnMonitor(-1)), (Some(3), Some(2)));
        assert_eq!(go(&mut t, WorkspaceRef::OnMonitor(-1)), (Some(1), Some(2)));
        // Before the first, the first; past the last, the last.
        assert_eq!(go(&mut t, WorkspaceRef::OnMonitor(-1)), (Some(1), Some(2)));
        assert_eq!(go(&mut t, WorkspaceRef::OnMonitor(1)), (Some(3), Some(2)));
        assert_eq!(go(&mut t, WorkspaceRef::OnMonitor(9)), (Some(10), Some(2)));
        // No place 0, nor one past the eight.
        for at in [0, 9, -1] {
            assert_eq!(
                t.command(
                    &world,
                    Command::Workspace(WorkspaceRef::OnMonitorAt(at)),
                    None
                ),
                Effect::None
            );
        }
        assert_eq!(t.focused_monitor(), Some(upper()));
    }

    #[test]
    fn a_display_plugged_in_with_every_workspace_there_takes_a_hidden_one() {
        let mut world = world();
        world.apply(Event::DisplaysChanged(vec![upper_display()]));
        let mut t = tiling();
        for i in 1..=10 {
            open_at(
                &mut world,
                i,
                Rect::new(100.0 + f64::from(i), 100.0, 300.0, 200.0),
            );
        }
        settle(&mut t, &mut world);
        for i in 2..=10u8 {
            t.command(
                &world,
                Command::MoveToWorkspace {
                    to: WorkspaceRef::Number(i),
                    follow: false,
                },
                Some(WindowId(u32::from(i))),
            );
            t.update(&world);
        }
        t.command(&world, Command::Workspace(WorkspaceRef::Number(10)), None);
        t.update(&world);
        world.apply(Event::DisplaysChanged(vec![
            upper_display(),
            lower_display(),
        ]));
        let tens = t
            .update(&world)
            .iter()
            .filter(|x| x.id == WindowId(10))
            .count();
        // Not 10 on both: the lowest no display shows comes over.
        assert_eq!((t.shown(upper()), t.shown(lower())), (Some(10), Some(1)));
        assert_eq!(t.monitor_of(Workspace::numbered(1)), Some(lower()));
        assert_eq!(tens, 1);
    }

    #[test]
    fn a_workspace_moved_off_a_display_without_the_focus_stays_hidden() {
        let (mut t, world) = two_displays();
        assert_eq!(t.focused_monitor(), Some(upper()));
        let to_upper = Command::MoveWorkspace {
            workspace: Some(WorkspaceRef::Number(2)),
            to: MonitorRef::Index(0),
        };
        assert_eq!(t.command(&world, to_upper, None), Effect::Relayout);
        t.update(&world);
        // Upper keeps showing 1; lower shows another in place of 2.
        assert_eq!((t.shown(upper()), t.shown(lower())), (Some(1), Some(3)));
        assert_eq!(t.monitor_of(Workspace::numbered(2)), Some(upper()));
        assert_eq!(t.focused_monitor(), Some(upper()));
        assert!(t.is_parked(WindowId(2)));
    }

    #[test]
    fn a_special_workspace_moved_to_from_another_display_brings_its_floats() {
        let (mut t, mut world) = two_displays();
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        focus(&mut world, 2);
        t.update(&world);
        open_at(&mut world, 3, Rect::new(500.0, 800.0, 300.0, 200.0));
        t.update(&world);
        float_at(&mut t, &mut world, 3, Rect::new(500.0, 800.0, 300.0, 200.0));
        settle(&mut t, &mut world);
        let to_magic = Command::MoveToWorkspace {
            to: WorkspaceRef::Special(magic()),
            follow: true,
        };
        t.command(&world, to_magic, Some(WindowId(3)));
        settle(&mut t, &mut world);
        assert_eq!(t.open_special(lower()), Some(magic()));
        t.command(&world, Command::FocusMonitor(MonitorRef::Index(0)), None);
        t.command(&world, to_magic, Some(WindowId(1)));
        settle(&mut t, &mut world);
        settle(&mut t, &mut world);
        assert_eq!(
            (t.open_special(upper()), t.open_special(lower())),
            (Some(magic()), None)
        );
        assert_eq!(t.workspace_of(WindowId(3)), Some(scratch()));
        let frame = world.window(WindowId(3)).unwrap().frame;
        assert!(VISIBLE.contains(frame.center()), "{frame}");
    }

    #[test]
    fn a_swap_moves_the_pointer_along_with_the_window() {
        let mut world = world();
        let mut t = tiling();
        open(&mut world, 1, 10, STANDARD);
        open(&mut world, 2, 10, STANDARD);
        settle(&mut t, &mut world);
        focus(&mut world, 1);
        t.update(&world);
        t.command(&world, Command::Swap(Direction::Right), Some(WindowId(1)));
        t.update(&world);
        let one = t
            .targets()
            .iter()
            .find(|x| x.id == WindowId(1))
            .unwrap()
            .frame;
        assert_eq!(one, RIGHT);
        assert_eq!(t.take_warp(&world), Some(one.center()));
    }

    #[test]
    fn a_workspace_bound_elsewhere_and_not_made_yet_comes_here_on_the_current_display() {
        let (mut t, world) = two_displays();
        t.set_bindings(vec![Binding {
            workspace: Workspace::numbered(5),
            monitor: MonitorRef::Named(Label::new("Lower")),
            default: false,
        }]);
        t.update(&world);
        t.command(
            &world,
            Command::WorkspaceHere(WorkspaceRef::Number(5)),
            None,
        );
        assert_eq!((t.shown(upper()), t.shown(lower())), (Some(5), Some(2)));
        assert_eq!(t.focused_monitor(), Some(upper()));
    }

    #[test]
    fn reading_the_config_again_leaves_a_bound_special_workspace_open() {
        let (mut t, world) = two_displays();
        let bound = vec![Binding {
            workspace: scratch(),
            monitor: MonitorRef::Named(Label::new("Lower")),
            default: false,
        }];
        t.set_bindings(bound.clone());
        t.update(&world);
        t.command(&world, toggle(), None);
        t.update(&world);
        assert_eq!(t.open_special(upper()), Some(magic()));
        t.set_bindings(bound);
        t.update(&world);
        assert_eq!(
            (t.open_special(upper()), t.open_special(lower())),
            (Some(magic()), None)
        );
    }

    #[test]
    fn the_focus_left_on_another_display_is_no_subject() {
        let (mut t, mut world) = two_displays();
        // Window 2 to workspace 4, hidden on the lower display, which shows 2 empty.
        let to_four = Command::MoveToWorkspace {
            to: WorkspaceRef::Number(4),
            follow: false,
        };
        t.command(&world, to_four, Some(WindowId(2)));
        settle(&mut t, &mut world);
        focus(&mut world, 1);
        t.update(&world);
        // The pointer goes to the lower display; the focus stays on window 1.
        assert!(t.pointer_moved(&world, Point { x: 500.0, y: 900.0 }));
        assert_eq!(t.focused_monitor(), Some(lower()));
        // A command for the focused window does nothing to window 1.
        let silently = Command::MoveToWorkspace {
            to: WorkspaceRef::Number(3),
            follow: false,
        };
        assert_eq!(t.command(&world, silently, None), Effect::None);
        assert_eq!(on(&t, 1), Some(1));
        // Focus in a direction goes on from the focused display.
        assert_eq!(
            t.command(&world, Command::Focus(Direction::Up), None),
            Effect::Focus(WindowId(1))
        );
        assert_eq!(t.focused_monitor(), Some(upper()));
        assert!(t.pointer_moved(&world, Point { x: 500.0, y: 900.0 }));
        // A switch there takes the focus, as Hyprland's.
        assert_eq!(
            t.command(&world, Command::Workspace(WorkspaceRef::Number(4)), None),
            Effect::Switched(Some(WindowId(2)))
        );
    }

    #[test]
    fn a_tile_moved_onto_another_display_skips_the_special_workspace_open_there() {
        let (mut t, world) = two_displays();
        assert!(t.pointer_moved(&world, Point { x: 500.0, y: 900.0 }));
        t.command(&world, toggle(), None);
        t.update(&world);
        assert_eq!(t.open_special(lower()), Some(magic()));
        t.command(&world, Command::Move(Direction::Down), Some(WindowId(1)));
        t.update(&world);
        assert_eq!(on(&t, 1), Some(2));
    }

    #[test]
    fn what_a_display_gone_showed_is_forgotten_once_it_is_no_more() {
        let (mut t, mut world) = two_displays();
        let to_four = Command::MoveToWorkspace {
            to: WorkspaceRef::Number(4),
            follow: false,
        };
        t.command(&world, to_four, Some(WindowId(2)));
        settle(&mut t, &mut world);
        // Lower shows 2, empty, as it goes: 2 is no more.
        world.apply(Event::DisplaysChanged(vec![upper_display()]));
        t.update(&world);
        assert_eq!(t.monitor_of(Workspace::numbered(2)), None);
        // Another 2, with a window, on the upper display.
        focus(&mut world, 1);
        t.update(&world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        open_at(&mut world, 5, Rect::new(100.0, 100.0, 300.0, 200.0));
        settle(&mut t, &mut world);
        assert_eq!(on(&t, 5), Some(2));
        world.apply(Event::DisplaysChanged(vec![
            upper_display(),
            lower_display(),
        ]));
        t.update(&world);
        assert_eq!(t.monitor_of(Workspace::numbered(2)), Some(upper()));
        assert_eq!(t.shown(upper()), Some(2));
        assert_eq!(t.monitor_of(Workspace::numbered(4)), Some(lower()));
    }

    #[test]
    fn a_display_plugged_in_takes_its_default_workspace_from_another() {
        let mut world = world();
        world.apply(Event::DisplaysChanged(vec![upper_display()]));
        let mut t = tiling();
        t.set_bindings(vec![Binding {
            workspace: Workspace::numbered(2),
            monitor: MonitorRef::Named(Label::new("Lower")),
            default: true,
        }]);
        open_at(&mut world, 1, Rect::new(100.0, 100.0, 300.0, 200.0));
        settle(&mut t, &mut world);
        t.command(&world, Command::Workspace(WorkspaceRef::Number(2)), None);
        open_at(&mut world, 2, Rect::new(100.0, 100.0, 300.0, 200.0));
        settle(&mut t, &mut world);
        assert_eq!(t.shown(upper()), Some(2));
        world.apply(Event::DisplaysChanged(vec![
            upper_display(),
            lower_display(),
        ]));
        t.update(&world);
        assert_eq!((t.shown(upper()), t.shown(lower())), (Some(1), Some(2)));
    }

    #[test]
    fn the_workspaces_of_each_display_come_back_with_the_session() {
        let (mut t, mut world) = two_displays();
        t.command(&world, Command::Workspace(WorkspaceRef::Number(3)), None);
        // Not left on a window hidden, which would show its workspace again.
        world.apply(Event::FocusedWindowChanged {
            pid: Pid(10),
            id: None,
        });
        let session = saved(&t, &world);
        let mut again = tiling();
        again.resume(session);
        again.update(&world);
        assert_eq!(
            (again.shown(upper()), again.shown(lower())),
            (Some(3), Some(2))
        );
        assert_eq!(again.monitor_of(Workspace::numbered(1)), Some(upper()));
        assert_eq!((on(&again, 1), on(&again, 2)), (Some(1), Some(2)));
    }
}
