//! Platform observers. Each one turns macOS callbacks into [`meguri_core::Event`]s and
//! sends them to the core thread's [`crate::core::Inbox`].

pub mod app;
pub mod runloop;
pub mod server;
pub mod workspace;
