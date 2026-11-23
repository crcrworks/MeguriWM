//! The external IPC server (`docs/design/ipc.md`): a Unix socket speaking
//! NDJSON, served by one `kqueue` loop on its own `meguri-ipc` thread.
//!
//! The server knows nothing of the core, the configuration or the HUD: it
//! reaches them through a [`Backend`], and they reach it through one FIFO of
//! [`IpcFeed`]s followed by a wakeup ([`IpcSink::send`]). Everything the
//! core says (event batches, state replies, dispatch replies) goes through that
//! one FIFO so that `seq` order is the order the server sees.

mod conn;
mod dispatch;
mod kq;
mod reserve;
mod server;
#[cfg(test)]
mod tests;

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use meguri_core::{Command, ReservedMap, WindowId};
use meguri_ipc::{ErrorCode, SocketLock};

pub use crate::core::{IpcFeed, IpcSink};

/// How long a request waits on the core or the configuration (§7.3), the same
/// as the configuration's own `QUERY_WAIT`.
pub const QUERY_WAIT: Duration = Duration::from_millis(250);

/// What the server asks of the rest of MeguriWM. Called on the IPC thread only;
/// every method must return at once (queue the work, never wait on it).
pub trait Backend: Send + 'static {
    /// Ask the core for a [`IpcFeed::StateReply`] carrying `token`.
    /// [`ErrorCode::Starting`] while the core is not attached yet.
    fn request_state(&self, token: u64) -> Result<(), (ErrorCode, String)>;

    /// Queue a command for the core. With `wait`, the core answers with a
    /// [`IpcFeed::DispatchReply`] carrying `token` once its batch is done.
    fn dispatch_core(
        &self,
        token: u64,
        command: Command,
        subject: Option<WindowId>,
        wait: bool,
    ) -> Result<(), (ErrorCode, String)>;

    /// Every client reservation merged; sent only when it changes.
    fn set_reserved(&self, reserved: ReservedMap);

    /// Enter submap `name` (`""` leaves it). The configuration answers with an
    /// [`IpcFeed::SubmapReply`] carrying `token`, an error for a submap it does
    /// not have.
    fn set_submap(&self, token: u64, name: String) -> Result<(), (ErrorCode, String)>;

    fn reload_config(&self) -> Result<(), (ErrorCode, String)>;

    fn notify(
        &self,
        text: String,
        color: Option<u32>,
        duration_ms: Option<u64>,
        icon: Option<i32>,
    ) -> Result<(), (ErrorCode, String)>;
}

pub struct ServerHandle {
    sink: IpcSink,
    thread: Option<JoinHandle<()>>,
    /// Released once the server is stopped, unless kept until exit.
    guard: Option<SocketGuard>,
}

impl ServerHandle {
    /// What feeds the server; give a clone to every thread that does.
    pub fn sink(&self) -> IpcSink {
        self.sink.clone()
    }

    /// Holds the lock until the process exits, and has [`cleanup_socket`]
    /// remove the socket if the process ends before the server stops.
    pub fn keep_until_exit(&mut self) {
        if let Some(guard) = self.guard.take() {
            *CLEANUP.lock().unwrap_or_else(PoisonError::into_inner) = Some(guard);
        }
    }

    /// Stops the server and waits for it: subscribers get `wm.shutdown` (best
    /// effort), the socket is removed and the lock released.
    pub fn shutdown(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.sink.send(IpcFeed::Shutdown);
            let _ = thread.join();
            // The socket is gone: another server may bind it now.
            self.guard = None;
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Binds `socket_path` (taking `ipc.lock` next to it first, so a second
/// MeguriWM fails here instead of stealing the socket) and starts serving on a
/// `meguri-ipc` thread.
pub fn spawn(
    socket_path: PathBuf,
    backend: Box<dyn Backend>,
    initial_submap: String,
) -> Result<ServerHandle, String> {
    let (tx, rx) = mpsc::channel();
    let subscribed = Arc::new(AtomicBool::new(false));
    let (server, guard) = server::Server::bind(
        &socket_path,
        rx,
        backend,
        initial_submap,
        subscribed.clone(),
    )?;
    let waker = server.waker();
    let wakeup: Arc<dyn Fn() + Send + Sync> = Arc::new(move || waker.wake());
    let thread = std::thread::Builder::new()
        .name("meguri-ipc".into())
        .spawn(move || {
            meguri_sys::thread::set_current_qos(meguri_sys::thread::Qos::UserInitiated);
            server.run();
        })
        .map_err(|e| format!("IPC thread: {e}"))?;
    Ok(ServerHandle {
        sink: IpcSink::with_subscribers(tx, wakeup, subscribed),
        thread: Some(thread),
        guard: Some(guard),
    })
}

/// The socket a server bound, and the lock that keeps a second MeguriWM from
/// binding over it.
pub(crate) struct SocketGuard {
    /// `None` once the server removed it.
    path: Option<PathBuf>,
    /// The socket's device and inode: the file at `path` is only removed if
    /// it is still the one bound.
    id: (u64, u64),
    _lock: SocketLock,
}

impl SocketGuard {
    pub(crate) fn new(path: &Path, lock: SocketLock) -> Result<Self, String> {
        let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        Ok(Self {
            path: Some(path.to_owned()),
            id: socket_id(&meta),
            _lock: lock,
        })
    }
}

fn socket_id(meta: &std::fs::Metadata) -> (u64, u64) {
    (meta.dev(), meta.ino())
}

static CLEANUP: Mutex<Option<SocketGuard>> = Mutex::new(None);

/// Removes the socket kept until exit, once; for `run::exit`, which can end
/// the process from any thread. The lock stays held until the process ends.
pub fn cleanup_socket() {
    let mut cleanup = CLEANUP.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(guard) = cleanup.as_mut()
        && let Some(path) = guard.path.take()
    {
        remove_socket(&path, guard.id);
    }
}

/// The server removed `path` itself: nothing is left to clean up at exit.
fn forget_socket(path: &Path) {
    let mut cleanup = CLEANUP.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(guard) = cleanup.as_mut()
        && guard.path.as_deref() == Some(path)
    {
        guard.path = None;
    }
}

/// Removes the socket at `path` if it is still the one bound as `id`: another
/// server may have bound the path since.
fn remove_socket(path: &Path, id: (u64, u64)) {
    use std::os::unix::fs::FileTypeExt;
    if std::fs::symlink_metadata(path)
        .is_ok_and(|m| m.file_type().is_socket() && socket_id(&m) == id)
    {
        let _ = std::fs::remove_file(path);
    }
}
