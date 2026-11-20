//! macOS bindings used by MeguriWM: the Accessibility client API and the private
//! SkyLight functions that run in-process (no Dock bridge required).
//!
//! The wrappers stay close to the system calls; policy lives in the daemon and the
//! platform-independent model in `meguri-core`.

pub mod ax;
pub mod display;
pub mod input;
pub mod overlay;
pub mod process;
pub mod signal;
pub mod skylight;
pub mod thread;
pub mod timer;
