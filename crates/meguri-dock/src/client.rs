use crate::{DockIdentity, Error, Result, artifacts, native, protocol};
use std::{
    io::{Read, Write},
    net::Shutdown,
    os::{fd::AsRawFd, unix::net::UnixStream},
    path::Path,
    time::Duration,
};

#[derive(Clone, Debug)]
pub struct DockInfo {
    pub process: DockIdentity,
    pub skylight_connection: i32,
    pub capabilities: u32,
    pub build_id: String,
}

impl DockInfo {
    pub fn can_move(&self) -> bool {
        self.capabilities & protocol::CAPABILITY_MOVE != 0
    }

    pub fn can_update(&self) -> bool {
        self.capabilities & protocol::CAPABILITY_UPDATE != 0
    }

    pub fn can_fade(&self) -> bool {
        self.can_update() && self.capabilities & protocol::CAPABILITY_ALPHA != 0
    }

    pub fn can_layer(&self) -> bool {
        self.can_update() && self.capabilities & protocol::CAPABILITY_SUBLEVEL != 0
    }

    pub fn can_group(&self) -> bool {
        self.can_update() && self.capabilities & protocol::CAPABILITY_GROUP != 0
    }

    pub fn can_shade(&self) -> bool {
        self.can_update() && self.capabilities & protocol::CAPABILITY_SHADOW != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Show {
    Keep,
    /// Global top-left-origin points, reached by its transform alone: bounds, input
    /// and AX frame stay. Width and height must be positive.
    At {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },
    /// May not be combined with a move.
    Reset,
    /// [`Show::At`] ordered right above `window`. Refused for another process's window.
    Above {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        window: u32,
    },
    /// [`Show::Reset`] and ordered out. Refused for another process's window.
    Away,
    /// A window not on screen (minimized, hidden, ordered out) stays out
    /// ([`MoveStatus::NotApplied`]).
    Raise,
    /// Orders follow the update's order. Refused for another process's window.
    Over { window: u32 },
    /// Joins `window`'s ordering group after commit, so a click that brings `window`
    /// to the front does not take it past a border of a process that runs an app (as
    /// meguriwm does). `window` must be of another managed process; a status other
    /// than Moved or Refused is WindowServer's error.
    Group { window: u32 },
    /// [`Show::At`] with the system alpha (apart from the app's) at `alpha`. A reset
    /// gives back the resting alpha ([`Show::Opacity`], else 1).
    Faded {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        alpha: f32,
    },
    /// The resting alpha, also given back by a reset after [`Show::Faded`]. 1 forgets
    /// it, also after its owner left the managed set. At most [`crate::MAX_RESTED`]
    /// windows rest at other than 1; more are refused.
    Opacity { alpha: f32 },
    /// Applied after commit. A window its app draws shadowless is left alone, and a
    /// shadow goes back only where this connection took it, also after its owner left
    /// the managed set. At most [`crate::MAX_SHADED`] windows go shadowless; more are
    /// refused. A status other than Moved or Refused is WindowServer's error.
    Shadow { shown: bool },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowUpdate {
    pub window: u32,
    pub move_to: Option<(f64, f64)>,
    pub show: Show,
    /// Set before ordering; entering a sublevel puts the window at its front. 0 may be
    /// given also after its owner left the managed set.
    pub sublevel: Option<i32>,
}

/// A window to place at `x, y` (top-left of its frame, in global top-left-origin
/// points).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Move {
    pub window: u32,
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MoveOptions {
    /// `SLSMoveWindowWithGroup` per window, reporting its error. A transaction reports
    /// only refusals and a failed commit; [`verify`](Self::verify) finds the rest.
    pub direct: bool,
    /// Let moved windows join the Space of the display they land on.
    pub reassociate: bool,
    /// One read-back query for all windows; one off its origin is
    /// [`MoveStatus::NotApplied`].
    pub verify: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveStatus {
    Moved,
    /// Not owned by a process given to [`DockClient::manage`], or gone.
    Refused,
    /// [`MoveOptions::verify`] found it off its origin: not moved, moved again, or gone.
    NotApplied,
    Failed(i32),
}

pub struct DockClient {
    stream: UnixStream,
    identity: DockIdentity,
    hello: DockInfo,
    next_id: u64,
    /// Reused so that frequent requests do not allocate.
    body: Vec<u8>,
    reply: Vec<u8>,
}
impl DockClient {
    /// Connect to the current Dock without elevating privileges or injecting code.
    pub fn connect() -> Result<Self> {
        let dock = native::current_dock()?;
        Self::connect_to(&artifacts::socket(dock.uid, dock.pid), dock)
    }
    pub(crate) fn connect_to(path: &Path, identity: DockIdentity) -> Result<Self> {
        artifacts::validate_directory(path.parent().unwrap())?;
        let stream =
            UnixStream::connect(path).map_err(|e| Error::io("connect to Dock bridge", e))?;
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .map_err(|e| Error::io("set IPC timeout", e))?;
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .map_err(|e| Error::io("set IPC timeout", e))?;
        if native::peer(stream.as_raw_fd())? != identity {
            return Err(Error::PeerMismatch);
        }
        let mut client = Self {
            stream,
            identity,
            hello: DockInfo {
                process: identity,
                skylight_connection: 0,
                capabilities: 0,
                build_id: String::new(),
            },
            next_id: 1,
            body: Vec::with_capacity(protocol::MAX_BODY),
            reply: Vec::with_capacity(protocol::MAX_REPLY),
        };
        client.hello = client.info()?;
        Ok(client)
    }
    pub fn hello(&self) -> &DockInfo {
        &self.hello
    }
    /// Any failure closes the connection: a half-read reply would desynchronise the
    /// stream.
    fn request(&mut self, opcode: u16, expected: usize) -> Result<()> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let Self {
            stream,
            body,
            reply,
            ..
        } = self;
        let mut exchange = || -> Result<()> {
            let header = protocol::request_with_body(opcode, id, body.len());
            stream
                .write_all(&header)
                .and_then(|()| stream.write_all(body))
                .map_err(|e| Error::io("send Dock request", e))?;
            let mut header = [0; protocol::HEADER_SIZE];
            stream
                .read_exact(&mut header)
                .map_err(|e| Error::io("receive Dock response", e))?;
            protocol::response_header(&header, opcode, id, expected)?;
            reply.resize(expected, 0);
            stream
                .read_exact(reply)
                .map_err(|e| Error::io("receive Dock response body", e))
        };
        let result = exchange();
        if result.is_err() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        result
    }
    pub fn info(&mut self) -> Result<DockInfo> {
        self.body.clear();
        self.request(protocol::HELLO, protocol::HELLO_SIZE)?;
        let info = protocol::hello(&self.reply)?;
        if info.process != self.identity {
            return Err(Error::PeerMismatch);
        }
        Ok(info)
    }
    /// Sets the processes whose windows this connection may move, replacing the
    /// previous set. A new connection may move nothing. Dock's own pid is refused.
    pub fn manage(&mut self, pids: &[i32]) -> Result<()> {
        if pids.len() > protocol::MAX_MANAGED {
            return Err(Error::Protocol(format!(
                "at most {} managed processes",
                protocol::MAX_MANAGED
            )));
        }
        self.body.clear();
        self.body
            .extend_from_slice(&(pids.len() as u32).to_be_bytes());
        for pid in pids {
            self.body.extend_from_slice(&(*pid as u32).to_be_bytes());
        }
        self.request(protocol::MANAGE, 0)
    }
    pub fn move_windows(
        &mut self,
        moves: &[Move],
        options: MoveOptions,
        statuses: &mut Vec<MoveStatus>,
    ) -> Result<()> {
        if moves.is_empty() || moves.len() > protocol::MAX_MOVES {
            return Err(Error::Protocol(format!(
                "a move request carries 1 to {} windows",
                protocol::MAX_MOVES
            )));
        }
        let flags = [
            (options.direct, protocol::MOVE_DIRECT),
            (options.reassociate, protocol::MOVE_REASSOCIATE),
            (options.verify, protocol::MOVE_VERIFY),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .fold(0, |flags, (_, flag)| flags | flag);
        self.body.clear();
        self.body.extend_from_slice(&flags.to_be_bytes());
        self.body
            .extend_from_slice(&(moves.len() as u32).to_be_bytes());
        for m in moves {
            self.body.extend_from_slice(&m.window.to_be_bytes());
            self.body.extend_from_slice(&m.x.to_bits().to_be_bytes());
            self.body.extend_from_slice(&m.y.to_bits().to_be_bytes());
        }
        self.request(protocol::MOVE, 4 + moves.len() * 4)?;
        self.read_statuses(moves.len(), statuses)
    }
    /// One transaction (groups and shadows follow its commit), so the changes appear
    /// together. A window to show or reset that is gone reports
    /// [`MoveStatus::NotApplied`]. Shown, faded, layered and shaded windows are
    /// restored when the connection closes, for whatever reason.
    pub fn update(
        &mut self,
        updates: &[WindowUpdate],
        verify: bool,
        statuses: &mut Vec<MoveStatus>,
    ) -> Result<()> {
        if updates.is_empty() || updates.len() > protocol::MAX_MOVES {
            return Err(Error::Protocol(format!(
                "an update request carries 1 to {} windows",
                protocol::MAX_MOVES
            )));
        }
        if updates.iter().any(|u| {
            u.move_to.is_some()
                && matches!(
                    u.show,
                    Show::Reset
                        | Show::Away
                        | Show::Raise
                        | Show::Opacity { .. }
                        | Show::Shadow { .. }
                )
        }) {
            return Err(Error::Protocol(
                "a reset, a raise, an opacity or a shadow cannot move the window".into(),
            ));
        }
        if updates.iter().any(|u| {
            matches!(
                u.show,
                Show::Above { window: 0, .. }
                    | Show::Over { window: 0 }
                    | Show::Group { window: 0 }
            )
        }) {
            return Err(Error::Protocol("a window is ordered above window 0".into()));
        }
        if updates.iter().any(|u| {
            matches!(u.show, Show::Group { .. } | Show::Shadow { .. })
                && (u.move_to.is_some() || u.sublevel.is_some())
        }) {
            return Err(Error::Protocol(
                "a window put into a group or given a shadow is neither moved nor layered".into(),
            ));
        }
        if !self.hello.can_shade()
            && updates
                .iter()
                .any(|u| matches!(u.show, Show::Shadow { .. }))
        {
            return Err(Error::Protocol(
                "the bridge cannot take shadows away (capability bit 6)".into(),
            ));
        }
        if !self.hello.can_layer() && updates.iter().any(|u| u.sublevel.is_some()) {
            return Err(Error::Protocol(
                "the bridge cannot set sublevels (capability bit 4)".into(),
            ));
        }
        if !self.hello.can_group() && updates.iter().any(|u| matches!(u.show, Show::Group { .. })) {
            return Err(Error::Protocol(
                "the bridge cannot group windows (capability bit 5)".into(),
            ));
        }
        if !self.hello.can_fade()
            && updates
                .iter()
                .any(|u| matches!(u.show, Show::Opacity { .. }))
        {
            return Err(Error::Protocol(
                "the bridge cannot set alphas (capability bit 3)".into(),
            ));
        }
        let flags = if verify { protocol::MOVE_VERIFY } else { 0 };
        self.body.clear();
        self.body.extend_from_slice(&flags.to_be_bytes());
        self.body
            .extend_from_slice(&(updates.len() as u32).to_be_bytes());
        for u in updates {
            let (mx, my) = u.move_to.unwrap_or((0.0, 0.0));
            let mut alpha = 0.0f32;
            let (show, above, [vx, vy, vw, vh]) = match u.show {
                Show::Keep => (0, 0, [0.0; 4]),
                Show::Faded {
                    x,
                    y,
                    width,
                    height,
                    alpha: a,
                } => {
                    alpha = a;
                    (
                        protocol::UPDATE_SHOW | protocol::UPDATE_ALPHA,
                        0,
                        [x, y, width, height],
                    )
                }
                Show::At {
                    x,
                    y,
                    width,
                    height,
                } => (protocol::UPDATE_SHOW, 0, [x, y, width, height]),
                Show::Reset => (protocol::UPDATE_RESET, 0, [0.0; 4]),
                Show::Above {
                    x,
                    y,
                    width,
                    height,
                    window,
                } => (
                    protocol::UPDATE_SHOW | protocol::UPDATE_ABOVE,
                    window,
                    [x, y, width, height],
                ),
                Show::Away => (protocol::UPDATE_RESET | protocol::UPDATE_OUT, 0, [0.0; 4]),
                Show::Raise => (protocol::UPDATE_RAISE, 0, [0.0; 4]),
                Show::Over { window } => (protocol::UPDATE_ABOVE, window, [0.0; 4]),
                Show::Group { window } => (protocol::UPDATE_GROUP, window, [0.0; 4]),
                Show::Shadow { shown } => (protocol::UPDATE_SHADOW, u32::from(!shown), [0.0; 4]),
                Show::Opacity { alpha: a } => {
                    alpha = a;
                    (protocol::UPDATE_ALPHA, 0, [0.0; 4])
                }
            };
            let ops =
                show | if u.move_to.is_some() {
                    protocol::UPDATE_MOVE
                } else {
                    0
                } | if u.sublevel.is_some() {
                    protocol::UPDATE_SUBLEVEL
                } else {
                    0
                };
            if ops == 0 {
                return Err(Error::Protocol(
                    "an update must move, show, reset, order or layer the window".into(),
                ));
            }
            self.body.extend_from_slice(&u.window.to_be_bytes());
            self.body.extend_from_slice(&ops.to_be_bytes());
            self.body.extend_from_slice(&above.to_be_bytes());
            for v in [mx, my, vx, vy, vw, vh] {
                self.body.extend_from_slice(&v.to_bits().to_be_bytes());
            }
            self.body.extend_from_slice(&alpha.to_bits().to_be_bytes());
            self.body
                .extend_from_slice(&u.sublevel.unwrap_or(0).to_be_bytes());
        }
        self.request(protocol::UPDATE, 4 + updates.len() * 4)?;
        self.read_statuses(updates.len(), statuses)
    }

    fn read_statuses(&mut self, count: usize, statuses: &mut Vec<MoveStatus>) -> Result<()> {
        let word = |i: usize| u32::from_be_bytes(self.reply[i..i + 4].try_into().unwrap());
        if word(0) as usize != count {
            let _ = self.stream.shutdown(Shutdown::Both);
            return Err(Error::Protocol("move reply count mismatch".into()));
        }
        statuses.clear();
        statuses.extend((0..count).map(|i| match word(4 + i * 4) {
            0 => MoveStatus::Moved,
            protocol::MOVE_REFUSED => MoveStatus::Refused,
            protocol::MOVE_NOT_APPLIED => MoveStatus::NotApplied,
            e => MoveStatus::Failed(e as i32),
        }));
        Ok(())
    }

    /// Stop the listener; the dylib remains mapped until Dock exits.
    pub fn stop(mut self) -> Result<()> {
        self.body.clear();
        self.request(protocol::STOP, 0)
    }
}
