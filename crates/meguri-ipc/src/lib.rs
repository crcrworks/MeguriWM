//! Shared pieces of MeguriWM's external IPC (`docs/design/ipc.md`): the wire
//! types, socket path resolution, NDJSON framing, and a blocking client.
//!
//! Both the server inside `meguriwm` and clients such as `meguribar` or a CLI
//! build on this crate, so it depends only on `serde`, `serde_json`, and
//! `libc` — never on `meguri-core`, `objc2`, or an async runtime.

pub mod client;
pub mod framing;
pub mod path;
pub mod protocol;

pub use client::{Client, ClientError};
pub use framing::{EncodeError, FrameError, LineBuffer, encode_line, encode_line_into};
pub use path::{
    PathError, SOCKET_ENV, SUN_PATH_MAX, SocketLock, resolve_socket_path,
    set_socket_permissions_0600, validate_sun_path,
};
pub use protocol::*;
