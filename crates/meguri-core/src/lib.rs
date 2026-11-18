//! Platform-independent window-management model for MeguriWM.
//!
//! The platform layer reports facts as [`Event`]s and the [`World`] turns them into
//! state plus semantic [`Change`]s. Nothing here calls into macOS, so the model is
//! deterministic and covered by plain unit tests.

pub mod animation;
pub mod border;
pub mod event;
pub mod geometry;
pub mod hover;
pub mod layout;
pub mod rule;
pub mod session;
pub mod stacking;
pub mod switch;
pub mod tiling;
pub mod window_rule;
pub mod workspace;
pub mod world;

pub use animation::{Animation, Bezier, Motion, Spring};
pub use border::{Color, Fade, Style};
pub use event::{
    ActivationPolicy, AppInfo, Display, DisplayId, Event, Monitor, Pid, ServerNotice, ServerWindow,
    SpaceId, WindowId, WindowTags,
};
pub use geometry::{Point, Rect, Size};
pub use hover::{FollowMouse, FollowSettings, Hover, Hovered};
pub use layout::{Direction, Dwindle, Gaps, Shape, Sides};
pub use rule::{Facts, Filter, GapRule, ShadowRule, StyleRule};
pub use stacking::{Layer, Stacked, floats_to_raise, in_front_at};
pub use switch::Slide;
pub use tiling::{
    Binding, Command, Effect, Grab, MonitorRef, MonitorSettings, PointerSource, Scope, Settings,
    Shift, SpecialSettings, Switch, Target, Tiling, Toggle, Workspace, WorkspaceRef, class_of,
    monitor_named, monitor_near, monitor_toward, resolve_monitor, resolve_workspace,
};
pub use window_rule::WindowRule;
pub use workspace::{Label, Special};
pub use world::{
    App, Change, Child, FloatReason, IgnoreReason, Manage, Observation, Reads, Window, World,
};
