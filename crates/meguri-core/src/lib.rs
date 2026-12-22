//! Platform-independent window-management model. Nothing here calls into macOS,
//! so the model stays deterministic and testable with plain unit tests.

pub mod animation;
pub mod border;
pub mod event;
pub mod geometry;
pub mod group;
pub mod hover;
pub mod layout;
pub mod monitor;
pub mod rule;
pub mod scrolling;
pub mod session;
pub mod stacking;
pub mod switch;
pub mod tiling;
pub mod window_rule;
pub mod workspace;
pub mod world;

pub use animation::{Animation, Bezier, Motion, Spring};
pub use border::{BorderAngle, BorderKind, Color, Fade, Glow, Gradient, Look, Style};
pub use event::{
    ActivationPolicy, AppInfo, Display, DisplayId, Event, Monitor, Pid, ServerNotice, ServerWindow,
    SpaceId, WindowId, WindowTags,
};
pub use geometry::{Point, Rect, Size};
pub use group::{
    DragIntoGroup, Group, GroupBarConfig, GroupBarRect, GroupCommand, GroupConfig, GroupId, Groups,
    RemoveOutcome,
};
pub use hover::{FollowMouse, FollowSettings, Hover, Hovered};
pub use layout::{
    ColResizeArg, Direction, Dwindle, DwindleCommand, DwindleConfig, FiniteF64, ForceSplit, Gaps,
    InsertOptions, LayoutCommand, LayoutKind, LayoutMsgError, ScrollMoveArg, ScrollingCommand,
    Shape, Sides, SplitBias, SplitRatioArg, UnsupportedLayoutMsg,
};
pub use monitor::{MonitorRef, monitor_near, resolve_monitor};
pub use rule::{Facts, Filter, GapRule, LayoutRule, ShadowRule, StyleRule};
pub use scrolling::{ColumnWidth, FocusTrigger, Scrolling, ScrollingConfig, WindowLayoutInfo};
pub use session::{SavedGroup, SavedLayout};
pub use stacking::{Layer, Stacked, floats_to_raise, in_front_at};
pub use switch::Slide;
pub use tiling::{
    Binding, Command, Effect, Grab, Insets, MonitorReserve, MonitorSettings, MouseSettings,
    PLAIN_INSIDE, PLAIN_SIDES, PlainGrab, PlainHit, PlainKind, PlainTargets, PlainTile,
    PointerSource, ReservedMap, Scope, ScrollHint, ScrollingCamera, Settings, Shift,
    SpecialSettings, Switch, Target, Tiling, TilingConfig, Toggle, WorkArea, WorkspaceLayout,
    WorkspaceParse, WorkspaceRef, class_of, movable_sides, plain_edge_of, resolve_workspace,
    side_index, work_area,
};
pub use window_rule::WindowRule;
pub use workspace::{Label, Special, Workspace};
pub use world::{
    App, Change, Child, FloatReason, IgnoreReason, Manage, Observation, Reads, Window, World,
};
