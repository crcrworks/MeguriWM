//! The public vocabulary of [`super::Tiling`]: what it is configured with, the
//! commands it takes, and what it hands back.

use crate::event::{ActivationPolicy, AppInfo, Monitor, Pid, WindowId};
use crate::geometry::{Point, Rect};
use crate::layout::{Direction, Gaps};
pub use crate::monitor::MonitorRef;
use crate::rule::{GapRule, ShadowRule};
use crate::window_rule::WindowRule;
use crate::workspace::Special;
pub use crate::workspace::Workspace;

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
#[derive(Clone, Debug, Default, PartialEq)]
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

impl WorkspaceRef {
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
