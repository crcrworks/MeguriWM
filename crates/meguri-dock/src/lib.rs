mod artifacts;
mod client;
mod error;
mod manager;
mod native;
#[cfg(test)]
mod native_tests;
mod protocol;

pub use client::{
    Anchor, Axes, Clip, Corners, DockClient, DockInfo, Fit, Move, MoveOptions, MoveStatus, Show,
    WindowUpdate,
};
pub use error::{Error, Result};
pub use manager::{DockBridge, Preflight, PreparedInjection, SudoMode};
pub use native::DockIdentity;
pub use protocol::{
    CAPABILITY_ALPHA, CAPABILITY_CLIP, CAPABILITY_MOVE, CAPABILITY_SHADOW, CAPABILITY_SKYLIGHT,
    CAPABILITY_SUBLEVEL, CAPABILITY_UPDATE, MAX_CLIPPED, MAX_LAYERED, MAX_MANAGED, MAX_MOVES,
    MAX_RESTED, MAX_SHADED, MAX_SHOWN,
};
pub const BUILD_ID: &str = env!("MEGURI_BUILD_ID");
pub const PROTOCOL_VERSION: u16 = protocol::VERSION;
