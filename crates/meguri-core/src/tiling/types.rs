//! The public vocabulary of [`super::Tiling`]: what it is configured with, the
//! commands it takes, and what it hands back.

use crate::event::{ActivationPolicy, AppInfo, DisplayId, Monitor, Pid, WindowId};
use crate::geometry::{Point, Rect};
use crate::group::{GroupCommand, GroupConfig};
use crate::layout::{Direction, DwindleConfig, FiniteF64, Gaps, LayoutCommand, LayoutKind};
pub use crate::monitor::MonitorRef;
use crate::rule::{GapRule, LayoutRule, ShadowRule};
use crate::scrolling::ScrollingConfig;
use crate::window_rule::WindowRule;
pub use crate::workspace::Workspace;
use crate::workspace::{COUNT, Special};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    Bundles(Vec<String>),
    /// `own` is MeguriWM itself, whose border windows are never tiled.
    All {
        exclude: Vec<String>,
        own: Pid,
    },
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

/// Fixed for the life of a [`super::Tiling`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    /// Kept around every tile for its border: its frame is its share less this on
    /// every side.
    pub border: f64,
    /// For development and tests: lay out only in this rectangle, on the display that
    /// contains its centre, so a run stays in a corner of one screen.
    pub area: Option<Rect>,
}

/// `meguriwm.mouse.*`: what a plain left press on the windows does, without Option.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MouseSettings {
    /// `drag_title_bar`: a drag begun on a tile's title bar moves it.
    pub drag_title_bar: bool,
    /// `title_bar_height`: the strip at the top of a tile that is its title bar.
    pub title_bar_height: f64,
    /// `resize_on_border`: a drag begun on the gap beside a tile resizes it.
    pub resize_on_border: bool,
    /// `border_grab_area`: how far outside a tile's frame still takes its edge.
    pub border_grab_area: f64,
}

impl Default for MouseSettings {
    fn default() -> Self {
        Self {
            drag_title_bar: true,
            title_bar_height: 28.0,
            resize_on_border: true,
            border_grab_area: 6.0,
        }
    }
}

/// What the configuration sets, all at once: [`super::Tiling::configure`] takes it
/// whole as the configuration loads and reloads.
#[derive(Clone, Debug, PartialEq)]
pub struct TilingConfig {
    pub gaps: Gaps,
    pub gap_rules: Vec<GapRule>,
    pub special: SpecialSettings,
    pub monitors: MonitorSettings,
    /// `meguriwm.mouse.*`: a plain left press on a window.
    pub mouse: MouseSettings,
    pub bindings: Vec<Binding>,
    /// Like Hyprland's static effects, they apply to the windows MeguriWM comes to
    /// manage from now on; the dynamic ones to every window, as they are asked.
    pub window_rules: Vec<WindowRule>,
    pub shadow_rules: Vec<ShadowRule>,
    pub dwindle: DwindleConfig,
    /// `general.layout`: of every workspace no layout rule names.
    pub layout: LayoutKind,
    pub scrolling: ScrollingConfig,
    /// `workspace_rule({ layout = ... })`, later ones winning. A workspace whose
    /// layout changes takes it at the next update, keeping its windows.
    pub layout_rules: Vec<LayoutRule>,
    /// Whether windows can be clipped to a display (the Dock does `MG_CAP_CLIP`):
    /// without, a column of a tape at rest never shows past an edge another
    /// display adjoins.
    pub can_clip: bool,
    /// Whether a window can be shown somewhere other than its frame (the Dock's
    /// transform): with `can_clip`, a column of a tape at rest peeking where its
    /// frame cannot be put is parked and shown at its place, cut to the display.
    pub can_transform: bool,
    pub group: GroupConfig,
}

impl Default for TilingConfig {
    fn default() -> Self {
        Self {
            gaps: Gaps::default(),
            gap_rules: Vec::new(),
            special: SpecialSettings::default(),
            monitors: MonitorSettings::default(),
            mouse: MouseSettings::default(),
            bindings: Vec::new(),
            window_rules: Vec::new(),
            shadow_rules: Vec::new(),
            dwindle: DwindleConfig::default(),
            layout: LayoutKind::default(),
            scrolling: ScrollingConfig::default(),
            layout_rules: Vec::new(),
            can_clip: true,
            can_transform: true,
            group: GroupConfig::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpecialSettings {
    pub close_on_empty: bool,
    pub hide_on_workspace_change: bool,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorSettings {
    pub mouse_focuses: bool,
    pub direction_fallback: bool,
    pub no_focus_fallback: bool,
    pub center_on_window: bool,
    pub no_warps: bool,
    /// 0 to 2, as Hyprland's `cursor.warp_on_change_workspace`.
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub workspace: Workspace,
    pub monitor: MonitorRef,
    pub default: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Focus(Direction),
    FocusMonitor(MonitorRef),
    Swap(Direction),
    Move(Direction),
    Float(Toggle),
    Pin(Toggle),
    Workspace(WorkspaceRef),
    WorkspaceHere(WorkspaceRef),
    ToggleSpecial(Special),
    MoveToWorkspace {
        to: WorkspaceRef,
        follow: bool,
    },
    MoveToMonitor {
        to: MonitorRef,
        follow: bool,
    },
    MoveWorkspace {
        workspace: Option<WorkspaceRef>,
        to: MonitorRef,
    },
    SwapMonitors(MonitorRef, MonitorRef),
    Resize {
        x: i32,
        y: i32,
    },
    /// Hyprland's `focuswindow`: shows the workspace of the window if it is hidden.
    /// Nothing for a window away (minimized, hidden, on another Space) or not managed.
    FocusWindow(WindowId),
    /// Hyprland's `layoutmsg`, of dwindle or of the scrolling layout. A scrolling
    /// one acts on the tape of the focused display (its special workspace open
    /// first), whether or not a tile of it is focused.
    Layout(LayoutCommand),
    /// `hl.set_scrolling_offset`: the camera of that tape, in points from the left of
    /// its first column.
    SetScrollingOffset(FiniteF64),
    /// Hyprland's group dispatchers. Those naming their group and window, and
    /// `lockgroups`, need no subject.
    Group(GroupCommand),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    Toggle,
    On,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceRef {
    Number(u8),
    /// Hyprland's `+N` / `-N`: clamped to the first and the last.
    Relative(i8),
    /// Hyprland's `r+N` / `r-N`: counts only the numbers the focused display can show
    /// ([`super::Tiling::numbers_for`]), from the one shown even if it is not one; clamped.
    OnMonitor(i8),
    /// Hyprland's `r~N`, from 1. None past the last, nor below 1.
    OnMonitorAt(i8),
    Special(Special),
}

/// What [`WorkspaceRef::parse`] makes of a selector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceParse {
    Ok(WorkspaceRef),
    /// A selector of Hyprland's MeguriWM does not have (a number past
    /// [`COUNT`], a name).
    Unsupported,
    Invalid(String),
}

impl WorkspaceRef {
    /// The longest name of a special workspace a selector may give, in bytes: names
    /// are interned for the life of the process.
    pub const MAX_SPECIAL_NAME: usize = 64;

    /// Hyprland's workspace selectors: `1` to [`COUNT`], `+N`, `-N`, `r+N`, `r-N`,
    /// `r~N`, `special` and `special:<name>`.
    pub fn parse(text: &str) -> WorkspaceParse {
        let s = text.trim();
        if s == Special::DEFAULT {
            return WorkspaceParse::Ok(Self::Special(Special::named(s)));
        }
        if let Some(name) = s.strip_prefix("special:") {
            if name.is_empty() {
                return WorkspaceParse::Invalid("Invalid workspace".into());
            }
            if name.len() > Self::MAX_SPECIAL_NAME {
                return WorkspaceParse::Invalid(format!(
                    "Special workspace name longer than {} bytes",
                    Self::MAX_SPECIAL_NAME
                ));
            }
            return WorkspaceParse::Ok(Self::Special(Special::named(name)));
        }
        if let Some(on) = Self::on_monitor(s) {
            return WorkspaceParse::Ok(on);
        }
        if let Some(rest) = s.strip_prefix('+').or_else(|| s.strip_prefix('-'))
            && let Ok(n) = rest.parse::<u32>()
        {
            let n = i8::try_from(n).unwrap_or(i8::MAX);
            return WorkspaceParse::Ok(Self::Relative(if s.starts_with('-') { -n } else { n }));
        }
        match s.parse::<i64>() {
            Ok(n) => Self::number(n),
            Err(_) => WorkspaceParse::Unsupported,
        }
    }

    /// Above [`COUNT`] is a workspace of Hyprland's that MeguriWM does not have.
    pub fn number(n: i64) -> WorkspaceParse {
        match u8::try_from(n) {
            Ok(n) if (1..=COUNT).contains(&n) => WorkspaceParse::Ok(Self::Number(n)),
            _ if n > i64::from(COUNT) => WorkspaceParse::Unsupported,
            _ => WorkspaceParse::Invalid(format!("Invalid workspace {n}")),
        }
    }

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    Focus(WindowId),
    /// Focus it, and lay out again: the camera of its tape moved to show it.
    FocusAndRelayout(WindowId),
    /// The trees changed; call [`super::Tiling::update`] and apply the new targets.
    Relayout,
    /// A window is given only when the focused window was in the workspace that is
    /// now hidden, or is the one that left.
    Switched(Option<WindowId>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    Shown(Monitor, Workspace),
    Closed(Monitor, Workspace),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub id: WindowId,
    pub pid: Pid,
    pub frame: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shift {
    pub monitor: Monitor,
    pub from: u8,
    pub to: Workspace,
}

/// Global top-left points.
pub type PointerSource = Box<dyn FnMut() -> Option<Point> + Send>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grab {
    Move,
    Resize,
}

/// What a plain left press under the pointer takes hold of
/// ([`super::Tiling::plain_grabs`]): the title bar of a tile, or a side of one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlainGrab {
    pub id: WindowId,
    pub kind: PlainKind,
    /// Where a press takes it, in global top-left points.
    pub area: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlainKind {
    /// Its title bar: a drag carries the tile.
    Move,
    /// These sides of it, left or right then up or down: a drag resizes along
    /// them. `None` is an axis the drag leaves alone.
    Resize([Option<Direction>; 2]),
}

/// Where a plain left press takes hold of the tiles laid out at the last update:
/// what the input thread decides with, without asking the core (the core does not
/// run while the tap holds the press). The core decides again
/// ([`super::Tiling::plain_grabs`]), which also knows which tiles are shown.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlainTargets {
    pub mouse: MouseSettings,
    /// The tiles shown, border not taken off, which of their edges a drag can move,
    /// and the app of each: the tap asks what is under the press by app.
    pub tiles: Vec<PlainTile>,
    /// The frames of the floating windows shown: a plain press inside one is the
    /// app's, whatever tile it covers.
    pub floating: Vec<Rect>,
}

/// A tile a plain left press may take hold of, and the app it belongs to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlainTile {
    pub id: WindowId,
    pub pid: Pid,
    /// Where it is shown, border not taken off.
    pub frame: Rect,
    /// The sides of it a plain edge drag moves a split of, in the order of
    /// [`PLAIN_SIDES`]. A side with nothing to move from it is not an edge for the
    /// tap, so the press stays the app's rather than being swallowed for nothing.
    pub moves: [bool; 4],
}

/// The sides of a tile in the order [`PlainTile::moves`] is indexed by.
pub const PLAIN_SIDES: [Direction; 4] = [
    Direction::Left,
    Direction::Right,
    Direction::Up,
    Direction::Down,
];

/// What a plain left press takes hold of: the sides of a tile, or its title bar. The
/// tap may still leave the press to the app (a window above the tile, a title bar the
/// app draws itself: see `meguriwm`'s input thread), which is not the core's to see.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlainHit {
    /// Within the edge band: a drag resizes along the sides
    /// [`plain_edge_of`] finds.
    Edge,
    /// In the title bar: a drag moves the tile.
    TitleBar,
}

impl PlainTargets {
    /// What a plain left press at `at` takes hold of, as
    /// [`super::Tiling::plain_grabs`] would find it: an edge (nearer tiles winning over
    /// farther ones) before a title bar. A press over a floating window takes nothing.
    pub fn hit(&self, at: Point) -> Option<(PlainHit, Pid)> {
        if self.floating.iter().any(|frame| frame.contains(at)) {
            return None;
        }
        // Edges win over a title bar in their band, as [`super::Tiling::plain_grabs`]
        // decides: the top of every window is both.
        if self.mouse.resize_on_border {
            let grab = self.mouse.border_grab_area.max(0.0);
            let nearest = self
                .tiles
                .iter()
                .filter_map(|tile| {
                    let frame = tile.frame;
                    let sides = movable_sides(plain_edge_of(frame, at, grab)?, tile.moves);
                    if sides == [None, None] {
                        return None;
                    }
                    let dx = (frame.origin.x - at.x).max(at.x - frame.max_x()).max(0.0);
                    let dy = (frame.origin.y - at.y).max(at.y - frame.max_y()).max(0.0);
                    Some((dx.hypot(dy), tile))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, tile)) = nearest {
                return Some((PlainHit::Edge, tile.pid));
            }
        }
        if self.mouse.drag_title_bar {
            let bar = self.mouse.title_bar_height.max(0.0);
            if let Some(tile) = self
                .tiles
                .iter()
                .find(|tile| tile.frame.contains(at) && at.y < tile.frame.origin.y + bar)
            {
                return Some((PlainHit::TitleBar, tile.pid));
            }
        }
        None
    }

    /// Whether a plain left press at `at` may take hold of a tile, as
    /// [`super::Tiling::plain_grabs`] would find: in a title bar, or within the grab
    /// area of an edge the drag can move. Conservative: a press it takes may still be
    /// left to the app (the tap checks what is under it).
    pub fn takes(&self, at: Point) -> bool {
        self.hit(at).is_some()
    }

    /// A point in each shown tile and its app: where the tap has the app's title bar
    /// classified, before a press needs the answer. Nothing when a title bar is not
    /// grabbed at all.
    pub fn apps(&self) -> Vec<(Pid, Point)> {
        if !self.mouse.drag_title_bar || self.mouse.title_bar_height <= 0.0 {
            return Vec::new();
        }
        self.tiles
            .iter()
            .map(|tile| (tile.pid, tile.frame.center()))
            .collect()
    }
}

/// `sides` without the ones `moves` (in the order of [`PLAIN_SIDES`]) says a drag
/// of that tile moves nothing from.
pub fn movable_sides(sides: [Option<Direction>; 2], moves: [bool; 4]) -> [Option<Direction>; 2] {
    sides.map(|side| side.filter(|side| moves[side_index(*side)]))
}

/// Where `side` is in [`PLAIN_SIDES`].
pub const fn side_index(side: Direction) -> usize {
    match side {
        Direction::Left => 0,
        Direction::Right => 1,
        Direction::Up => 2,
        Direction::Down => 3,
    }
}

/// How far inside a tile's frame a plain press still takes its edge. macOS resizes
/// a window from about 8 points inside its border, and the grab has to reach that
/// far in or the press goes to the app, which resizes natively and is then snapped
/// back to the tile's share. It is also the band a click may be a resize from, so a
/// click there is still handed back to the app.
pub const PLAIN_INSIDE: f64 = 8.0;

/// The sides of `frame` a press at `at` takes: the ones within `grab` outside it, or
/// [`PLAIN_INSIDE`] inside it, and inside the frame's extent along the other axis
/// (by [`PLAIN_INSIDE`] too, for a corner): left or right, then up or down. A corner
/// is both.
pub fn plain_edge_of(frame: Rect, at: Point, grab: f64) -> Option<[Option<Direction>; 2]> {
    let near = |v: f64, low: f64, high: f64| v >= low - grab && v <= high + PLAIN_INSIDE;
    if !near(at.x, frame.origin.x, frame.max_x()) || !near(at.y, frame.origin.y, frame.max_y()) {
        return None;
    }
    let x = if at.x - frame.origin.x <= PLAIN_INSIDE {
        Some(Direction::Left)
    } else if frame.max_x() - at.x <= PLAIN_INSIDE {
        Some(Direction::Right)
    } else {
        None
    };
    let y = if at.y - frame.origin.y <= PLAIN_INSIDE {
        Some(Direction::Up)
    } else if frame.max_y() - at.y <= PLAIN_INSIDE {
        Some(Direction::Down)
    } else {
        None
    };
    (x.is_some() || y.is_some()).then_some([x, y])
}

/// A tile of a tape shown on a display, as laid out at the last update: for the
/// placer, the border, the queries and directional focus, which want where it is on
/// the tape rather than the corner a column out of view is parked in. With the
/// camera at `x` instead of `camera_x`, it is at `logical` moved by `camera_x - x`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollHint {
    /// Where it is shown with the camera at rest, border taken off.
    pub logical: Rect,
    /// The display's bounds, when it is cut at an edge of it.
    pub viewport_clip: Option<Rect>,
    /// Parked, but to be shown at `logical` cut to `viewport_clip`.
    pub peek_transform: bool,
    /// Of the workspace in front on its display (the special one open, if any).
    pub on_active_tape: bool,
    pub workspace: Workspace,
    pub camera_x: f64,
    pub col_idx: usize,
    pub tile_idx: usize,
}

/// A tape shown on a display at the last update, for driving its camera between
/// updates: a tile of it at camera `x` is its [`ScrollHint::logical`] moved by
/// `camera_x - x`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollingCamera {
    pub workspace: Workspace,
    pub monitor: Monitor,
    pub display: DisplayId,
    pub bounds: Rect,
    pub area: Rect,
    /// `area` less the outer gaps and struts: where columns are aligned.
    pub work: Rect,
    pub camera_x: f64,
    /// The camera with the first column at the left of `work`, and with the last at
    /// its right.
    pub camera_range: (f64, f64),
    pub active_col: usize,
    pub active_window: Option<WindowId>,
    pub columns: usize,
    pub on_active_tape: bool,
    pub adjacent_left: bool,
    pub adjacent_right: bool,
}
