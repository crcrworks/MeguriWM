//! Only the SkyLight calls that work in-process (no Dock bridge). The wrappers stay
//! close to the system calls; policy lives in the daemon and the model in `meguri-core`.

pub mod ax;
pub mod display;
pub mod input;
pub mod overlay;
pub mod process;
pub mod signal;
pub mod skylight;
pub mod thread;
pub mod timer;
