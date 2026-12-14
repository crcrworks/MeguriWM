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

/// What the configuration sets, all at once: [`super::Tiling::configure`] takes it
/// whole as the configuration loads and reloads.
#[derive(Clone, Debug, PartialEq)]
pub struct TilingConfig {
    pub gaps: Gaps,
    pub gap_rules: Vec<GapRule>,
    pub special: SpecialSettings,
    pub monitors: MonitorSettings,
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
