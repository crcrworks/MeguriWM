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
    /// instead of one transaction for all of them. Transaction moves only report
    /// refusals.
    pub direct: bool,
    /// Let moved windows join the Space of the display they land on.
    pub reassociate: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveStatus {
    Moved,
    /// The window is not owned by a process given to [`DockClient::manage`] (or it
    /// no longer exists).
    Refused,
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
        let flags = if options.direct {
            protocol::MOVE_DIRECT
        } else {
            0
        } | if options.reassociate {
            protocol::MOVE_REASSOCIATE
        } else {
            0
        };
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
        let word = |i: usize| u32::from_be_bytes(self.reply[i..i + 4].try_into().unwrap());
        if word(0) as usize != moves.len() {
            let _ = self.stream.shutdown(Shutdown::Both);
            return Err(Error::Protocol("move reply count mismatch".into()));
        }
        statuses.clear();
        statuses.extend((0..moves.len()).map(|i| match word(4 + i * 4) {
            0 => MoveStatus::Moved,
            protocol::MOVE_REFUSED => MoveStatus::Refused,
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
