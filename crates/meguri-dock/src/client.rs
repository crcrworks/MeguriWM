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
    /// Whether the payload can move windows ([`DockClient::move_windows`]).
    pub fn can_move(&self) -> bool {
        self.capabilities & protocol::CAPABILITY_MOVE != 0
    }

    /// Whether the payload can also set transforms ([`DockClient::update`]).
    pub fn can_update(&self) -> bool {
        self.capabilities & protocol::CAPABILITY_UPDATE != 0
    }

    /// Whether an update can also set a window's system alpha ([`Show::Faded`]).
    pub fn can_fade(&self) -> bool {
        self.can_update() && self.capabilities & protocol::CAPABILITY_ALPHA != 0
    }

    /// Whether an update can also set sublevels ([`WindowUpdate::sublevel`]).
    pub fn can_layer(&self) -> bool {
        self.can_update() && self.capabilities & protocol::CAPABILITY_SUBLEVEL != 0
    }

    /// Whether an update can also put a window into another's ordering group
    /// ([`Show::Group`]).
    pub fn can_group(&self) -> bool {
        self.can_update() && self.capabilities & protocol::CAPABILITY_GROUP != 0
    }

    /// Whether an update can also take a window's shadow away ([`Show::Shadow`]).
    pub fn can_shade(&self) -> bool {
        self.can_update() && self.capabilities & protocol::CAPABILITY_SHADOW != 0
    }
}

/// What a window should look like after an [`DockClient::update`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Show {
    /// Leave its transform as it is.
    Keep,
    /// Show it at this rectangle (global top-left-origin points) by scaling its
    /// current size to it with its transform. Its bounds, input and AX frame stay
    /// where they are. Width and height must be positive.
    At {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },
    /// Show it at its own bounds again (the transform of its current origin). May not
    /// be combined with a move.
    Reset,
    /// As [`Show::At`], and order it right above `window` (not 0) at its own level, in
    /// the same transaction: a stand-in of this client brought over the window it
    /// stands in for. Refused for a window of another process.
    Above {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        window: u32,
    },
    /// As [`Show::Reset`], and order it out: a stand-in taken away. May not be
    /// combined with a move. Refused for a window of another process.
    Away,
    /// Keep its transform and bring it to the front of its level: a window a drag
    /// picks up. Only while it is on screen: one that is not (minimized, hidden with
    /// its app, ordered out) stays out ([`MoveStatus::NotApplied`]). May not be
    /// combined with a move.
    Raise,
    /// Keep its transform and order it right above `window` (not 0) at its own
    /// level, after the windows before it in the update: a border brought along with
    /// the window it is around. Refused for a window of another process.
    Over { window: u32 },
    /// Put it into the ordering group of `window` (not 0), right above it, once the
    /// transaction is committed: WindowServer orders it along with `window` from then
    /// on, also when it brings `window` to the front itself on a click, which would
    /// otherwise take `window` past a border of a process that runs an app (as
    /// meguriwm does). It stays in the group while ordered out, and is ordered in
    /// again along with `window`. Refused for a window of another process, or for a
    /// `window` outside the managed set or of this process (the window itself among
    /// them); a status other than [`MoveStatus::Moved`] or [`MoveStatus::Refused`] is
    /// WindowServer's error. May not be combined with a move or a sublevel. Only with
    /// [`DockInfo::can_group`].
    Group { window: u32 },
    /// As [`Show::At`], and set its system alpha (WindowServer's, apart from the one
    /// its app sets) to `alpha`, from 0 to 1: a window fading as it moves. A reset
    /// gives it back the alpha it rests at ([`Show::Opacity`], else 1), and the
    /// bridge gives it 1 when the connection closes. Only with
    /// [`DockInfo::can_fade`].
    Faded {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        alpha: f32,
    },
    /// Keep its transform and have it rest at the system alpha `alpha`, from 0 to 1:
    /// set now, and given back by a reset after a fade ([`Show::Faded`]). 1 forgets
    /// it, and may be given to a window resting at another also after its owner left
    /// the managed set. The bridge gives every window resting at another alpha 1 when
    /// the connection closes. At most [`crate::MAX_RESTED`] windows still there rest
    /// at another alpha than 1 at a time; more are refused. May not be combined with a
    /// move. Only with [`DockInfo::can_fade`].
    Opacity { alpha: f32 },
    /// Keep its transform, and take its shadow away (`shown: false`) or give it back
    /// (`true`), once the transaction is committed. A window its app draws without a
    /// shadow is left as it is, and a shadow is given back only to a window this
    /// connection took it from, also after its owner left the managed set. The bridge
    /// gives every window whose shadow it took its shadow back when the connection
    /// closes. At most [`crate::MAX_SHADED`] windows still there go without their
    /// shadow at a time; more are refused. A status other than [`MoveStatus::Moved`]
    /// or [`MoveStatus::Refused`] is WindowServer's error. May not be combined with a
    /// move or a sublevel. Only with [`DockInfo::can_shade`].
    Shadow { shown: bool },
}

/// One window of an [`DockClient::update`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowUpdate {
    pub window: u32,
    /// The new top-left of its bounds, if it moves.
    pub move_to: Option<(f64, f64)>,
    pub show: Show,
    /// The sublevel to give it, before it is ordered: it then stays above every
    /// window of its level with a lower sublevel and below every one with a higher,
    /// whatever raises it. One taken to another sublevel goes to the front of it.
    /// Needs [`DockInfo::can_layer`]. The bridge gives the windows it gave one other
    /// than 0 back 0 when the connection closes; a connection may give a window 0
    /// also after its owner left the managed set.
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
    /// Move each window on its own (`SLSMoveWindowWithGroup`) and report its error,
    /// instead of one transaction for all of them. A transaction reports only
    /// refusals and a failed commit; [`verify`](Self::verify) finds the rest.
    pub direct: bool,
    /// Let moved windows join the Space of the display they land on.
    pub reassociate: bool,
    /// Read the moved windows back after the moves (one WindowServer query for all
    /// of them), and report [`MoveStatus::NotApplied`] for one that is not at its
    /// new origin.
    pub verify: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveStatus {
    Moved,
    /// The window is not owned by a process given to [`DockClient::manage`] (or it
    /// no longer exists).
    Refused,
    /// Read back after the move ([`MoveOptions::verify`]), the window was not at its
    /// new origin: WindowServer did not move it, something moved it again, or it is
    /// gone.
    NotApplied,
    /// WindowServer's error for a direct move.
    Failed(i32),
}

pub struct DockClient {
    stream: UnixStream,
    identity: DockIdentity,
    /// The HELLO reply received when connecting.
    hello: DockInfo,
    next_id: u64,
    /// Reused for every request so that frequent requests do not allocate.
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
    /// The server's HELLO reply from when the connection was made, without another
    /// round trip.
    pub fn hello(&self) -> &DockInfo {
        &self.hello
    }
    /// Sends `opcode` with `self.body` and reads a reply body of exactly `expected`
    /// bytes into `self.reply`. Any failure closes the connection: a half-read reply
    /// would desynchronise the stream.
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
    /// Moves windows of managed processes, at most [`protocol::MAX_MOVES`] per call.
    /// `statuses` receives one entry per move, in order.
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
    /// Moves windows, sets their transforms and sublevels and orders them in one
    /// transaction: every move first, then every transform, every sublevel, and every
    /// order, so they appear together; windows are put into groups
    /// ([`Show::Group`]) after it. The payload reads the windows'
    /// sizes itself, right before. `verify` reads the moved windows back as for
    /// [`MoveOptions::verify`]. A window to show or reset that is gone reports
    /// [`MoveStatus::NotApplied`].
    ///
    /// The bridge remembers the windows this connection shows elsewhere and resets
    /// them when the connection closes, for whatever reason.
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

    /// Parses the reply of a MOVE or UPDATE with `count` windows.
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
