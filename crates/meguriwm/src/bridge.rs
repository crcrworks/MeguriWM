//! The Dock bridge on a thread of its own. The core hands it moves and updates
//! (moves and transforms, for animations) and gets the results back through its
//! inbox, so neither the IPC (2 s I/O timeouts) nor reconnecting (finding Dock,
//! connecting, HELLO) ever blocks the core thread.
//!
//! Requests are handled in order. The thread keeps the set of processes it may move
//! windows of and tells every new connection, so the core sends it only when it
//! changes.

use crate::core::Inbox;
use meguri_dock::{
    BUILD_ID, DockClient, Error, MAX_MANAGED, MAX_MOVES, Move, MoveOptions, MoveStatus, Result,
    WindowUpdate,
};
use meguri_sys::thread::{Qos, set_current_qos};
use std::{
    sync::{
        Arc,
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

/// Delay between attempts to reach the bridge while it is down.
const RECONNECT: Duration = Duration::from_secs(1);
/// Tiling moves are read back (one query per request), so a window WindowServer
/// did not move is not resized at its old origin.
const OPTIONS: MoveOptions = MoveOptions {
    direct: false,
    reassociate: false,
    verify: true,
};

pub enum Request {
    /// The processes whose windows may be moved.
    Manage(Vec<i32>),
    /// Moves to make; `statuses` is an empty buffer for the reply.
    Move {
        batch: u64,
        moves: Vec<Move>,
        statuses: Vec<MoveStatus>,
    },
    /// Updates to make, read back if `verify` (as moves are); `statuses` is an
    /// empty buffer for the reply.
    Update {
        batch: u64,
        updates: Vec<WindowUpdate>,
        verify: bool,
        statuses: Vec<MoveStatus>,
    },
    /// The last request: makes these moves (if the bridge can be reached) and ends
    /// the process with `code`. Closing the connection then resets every window it
    /// showed elsewhere.
    Quit { moves: Vec<Move>, code: i32 },
}

/// When the bridge thread took a request from its queue, and when it had the
/// answer of the Dock (or gave up on it): with the time it was sent and the time
/// the core took the reply, it tells where a slow round trip went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub picked: Instant,
    pub answered: Instant,
}

impl Timing {
    /// Both at `at`, for replies made up without the thread.
    #[cfg(test)]
    pub fn at(at: Instant) -> Self {
        Self {
            picked: at,
            answered: at,
        }
    }
}

#[derive(Debug)]
pub enum Reply {
    /// What became of the moves of `batch`: `statuses` covers the first moves; the
    /// rest were not sent because the bridge is down.
    Moved {
        batch: u64,
        moves: Vec<Move>,
        statuses: Vec<MoveStatus>,
        timing: Timing,
    },
    /// What became of the updates of `batch`, as for [`Reply::Moved`].
    Updated {
        batch: u64,
        updates: Vec<WindowUpdate>,
        statuses: Vec<MoveStatus>,
        timing: Timing,
    },
    /// The bridge is reachable again after being down.
    Up,
}

/// Accepts a bridge connection only if it runs this build and can move windows.
pub fn check(client: DockClient) -> Result<DockClient> {
    let info = client.hello();
    if info.build_id != BUILD_ID {
        return Err(Error::BuildMismatch {
            running: info.build_id.clone(),
            expected: BUILD_ID,
        });
    }
    if !info.can_move() {
        return Err(Error::Precondition(
            "the Dock bridge could not resolve the SkyLight move functions".into(),
        ));
    }
    Ok(client)
}

/// Starts the bridge thread with a checked connection.
pub fn spawn(dock: DockClient, inbox: Arc<Inbox>) -> std::io::Result<mpsc::Sender<Request>> {
    let (tx, rx) = mpsc::channel();
    let worker = Worker {
        dock: Some(dock),
        reconnect_at: Instant::now(),
        warned_down: false,
        wanted: Vec::new(),
        managed: None,
        limit_warned: false,
        filtered: Vec::new(),
        chunk: Vec::new(),
        inbox,
    };
    thread::Builder::new()
        .name("meguri-bridge".into())
        .spawn(move || worker.run(rx))?;
    Ok(tx)
}

struct Worker {
    dock: Option<DockClient>,
    reconnect_at: Instant,
    warned_down: bool,
    /// What the core asked for, and what the current connection was told.
    wanted: Vec<i32>,
    managed: Option<Vec<i32>>,
    limit_warned: bool,
    // Reused per request.
    filtered: Vec<i32>,
    chunk: Vec<MoveStatus>,
    inbox: Arc<Inbox>,
}

impl Worker {
    fn run(mut self, rx: mpsc::Receiver<Request>) {
        // The core waits for every move it sends.
        set_current_qos(Qos::UserInteractive);
        loop {
            let request = match self.dock {
                Some(_) => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                None => {
                    rx.recv_timeout(self.reconnect_at.saturating_duration_since(Instant::now()))
                }
            };
            match request {
                Err(RecvTimeoutError::Timeout) => self.reconnect(),
                Err(RecvTimeoutError::Disconnected) => return,
                Ok(Request::Manage(pids)) => {
                    self.wanted = pids;
                    if self.dock.is_some() {
                        self.sync_managed();
                    }
                }
                Ok(Request::Move {
                    batch,
                    moves,
                    mut statuses,
                }) => {
                    let picked = Instant::now();
                    statuses.clear();
                    if self.dock.is_none() && picked >= self.reconnect_at {
                        self.reconnect();
                    }
                    if self.dock.is_some() && self.sync_managed() {
                        self.move_windows(&moves, &mut statuses);
                    }
                    self.inbox.bridge(Reply::Moved {
                        batch,
                        moves,
                        statuses,
                        timing: Timing {
                            picked,
                            answered: Instant::now(),
                        },
                    });
                }
                Ok(Request::Update {
                    batch,
                    updates,
                    verify,
                    mut statuses,
                }) => {
                    let picked = Instant::now();
                    statuses.clear();
                    if self.dock.is_none() && picked >= self.reconnect_at {
                        self.reconnect();
                    }
                    if self.dock.is_some() && self.sync_managed() {
                        self.update_windows(&updates, verify, &mut statuses);
                    }
                    self.inbox.bridge(Reply::Updated {
                        batch,
                        updates,
                        statuses,
                        timing: Timing {
                            picked,
                            answered: Instant::now(),
                        },
                    });
                }
                Ok(Request::Quit { moves, code }) => {
                    if !moves.is_empty() {
                        if self.dock.is_none() {
                            self.reconnect();
                        }
                        let mut statuses = Vec::new();
                        if self.dock.is_some() && self.sync_managed() {
                            self.move_windows(&moves, &mut statuses);
                        }
                        let moved = statuses
                            .iter()
                            .filter(|s| matches!(s, MoveStatus::Moved))
                            .count();
                        if moved < moves.len() {
                            crate::run::warn(format_args!(
                                "put back {moved} of {} parked windows; the others stay in \
                                 the corner of their display",
                                moves.len()
                            ));
                        }
                    }
                    crate::run::exit(code);
                }
            }
        }
    }

    fn reconnect(&mut self) {
        match DockClient::connect().and_then(check) {
            Ok(client) => {
                eprintln!("meguriwm: reconnected to the Dock bridge");
                self.dock = Some(client);
                self.managed = None;
                self.warned_down = false;
                self.inbox.bridge(Reply::Up);
            }
            Err(e) => {
                if !self.warned_down {
                    eprintln!(
                        "meguriwm: Dock bridge unavailable: {e}; retrying every {RECONNECT:?}"
                    );
                    self.warned_down = true;
                }
                self.reconnect_at = Instant::now() + RECONNECT;
            }
        }
    }

    fn drop_dock(&mut self, what: &str, e: Error) {
        if self.dock.take().is_some() {
            eprintln!("meguriwm: Dock bridge {what}: {e}; windows stay put until it is back");
        }
        self.reconnect_at = Instant::now() + RECONNECT;
    }

    /// Tells the connection the wanted processes, if it does not have them yet.
    /// Dock itself is left out (the bridge refuses it), and at most [`MAX_MANAGED`]
    /// are sent; windows of the others are then refused.
    fn sync_managed(&mut self) -> bool {
        let Some(dock) = &mut self.dock else {
            return false;
        };
        let dock_pid = dock.hello().process.pid;
        let pids = &mut self.filtered;
        pids.clear();
        pids.extend(
            self.wanted
                .iter()
                .copied()
                .filter(|&p| p > 0 && p != dock_pid),
        );
        if pids.len() > MAX_MANAGED {
            if !self.limit_warned {
                eprintln!(
                    "meguriwm: {} processes in scope; windows of only {MAX_MANAGED} are placed",
                    pids.len()
                );
                self.limit_warned = true;
            }
            pids.truncate(MAX_MANAGED);
        }
        if self.managed.as_ref() == Some(pids) {
            return true;
        }
        match dock.manage(pids) {
            Ok(()) => {
                self.managed = Some(pids.clone());
                true
            }
            Err(e) => {
                self.drop_dock("MANAGE", e);
                false
            }
        }
    }

    fn move_windows(&mut self, moves: &[Move], statuses: &mut Vec<MoveStatus>) {
        for chunk in moves.chunks(MAX_MOVES) {
            let Some(dock) = &mut self.dock else {
                return;
            };
            match dock.move_windows(chunk, OPTIONS, &mut self.chunk) {
                Ok(()) => statuses.extend_from_slice(&self.chunk),
                Err(e) => {
                    self.drop_dock("MOVE", e);
                    return;
                }
            }
        }
    }

    fn update_windows(
        &mut self,
        updates: &[WindowUpdate],
        verify: bool,
        statuses: &mut Vec<MoveStatus>,
    ) {
        for chunk in updates.chunks(MAX_MOVES) {
            let Some(dock) = &mut self.dock else {
                return;
            };
            match dock.update(chunk, verify, &mut self.chunk) {
                Ok(()) => statuses.extend_from_slice(&self.chunk),
                Err(e) => {
                    self.drop_dock("UPDATE", e);
                    return;
                }
            }
        }
    }
}
