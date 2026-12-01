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

    /// [`Fit::Shift`], [`Clip::To`], [`Clip::Release`] and [`Show::Below`].
    pub fn can_clip(&self) -> bool {
        self.can_update() && self.capabilities & protocol::CAPABILITY_CLIP != 0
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
    /// [`Show::At`] ordered right below `window` (a backdrop). Refused for another
    /// process's window. Needs [`DockInfo::can_clip`].
    Below {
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
    Over {
        window: u32,
    },
    /// Joins `window`'s ordering group after commit, so a click that brings `window`
    /// to the front does not take it past a border of a process that runs an app (as
    /// meguriwm does). `window` must be of another managed process; a status other
    /// than Moved or Refused is WindowServer's error.
    Group {
        window: u32,
    },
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
    Opacity {
        alpha: f32,
    },
    /// Applied after commit. A window its app draws shadowless is left alone, and a
    /// shadow goes back only where this connection took it, also after its owner left
    /// the managed set. At most [`crate::MAX_SHADED`] windows go shadowless; more are
    /// refused. A status other than Moved or Refused is WindowServer's error.
    Shadow {
        shown: bool,
    },
}

impl Show {
    /// Whether it shows the window onto a rectangle, so that [`Fit::Shift`] applies.
    fn onto_rect(&self) -> bool {
        matches!(
            self,
            Self::At { .. } | Self::Faded { .. } | Self::Above { .. } | Self::Below { .. }
        )
    }
}

/// How a [`Show`] onto a rectangle fits the window to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fit {
    /// Scaled onto the rectangle.
    #[default]
    Scale,
    /// At its own size (a translation alone) against the anchored sides of the
    /// rectangle; Dock reads the size as it commits. On an axis of `fill` where the
    /// window is smaller than the rectangle, it is stretched to it instead (never
    /// shrunk). Needs [`DockInfo::can_clip`].
    Shift { anchor: Anchor, fill: Axes },
}

/// The axes a [`Fit::Shift`] may stretch the window on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Axes {
    pub x: bool,
    pub y: bool,
}

impl Axes {
    pub const NONE: Self = Self { x: false, y: false };

    pub fn any(self) -> bool {
        self.x || self.y
    }
}

/// The sides a [`Fit::Shift`] keeps the window against: left and top when false.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Anchor {
    pub right: bool,
    pub bottom: bool,
}

/// What of the window is seen, cut by WindowServer after its transform. Needs
/// [`DockInfo::can_clip`] unless kept; not with [`Show::Reset`], [`Show::Away`],
/// [`Show::Raise`], [`Show::Group`], [`Show::Shadow`] or [`Show::Opacity`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Clip {
    #[default]
    Keep,
    /// Only what falls in this rectangle, in global top-left-origin points, with
    /// corners of `radius` (kept within half the shorter side) in steps of 1 /
    /// `scale` points (the display's backing scale, 1 to 4). Refused for a window
    /// neither managed nor of this process; at most [`crate::MAX_CLIPPED`] windows are
    /// clipped, more are refused. Released when the connection closes.
    To {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        radius: f64,
        scale: f64,
    },
    /// As [`Clip::To`], with only the `rounded` corners rounded and the others square:
    /// a window cut by a display edge keeps the corners away from it. With
    /// [`Corners::ALL`] it is [`Clip::To`]; with [`Corners::NONE`] it is a radius of 0.
    Cornered {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        radius: f64,
        scale: f64,
        rounded: Corners,
    },
    /// The whole window again. [`Show::Reset`] and [`Show::Away`] also release a window
    /// this connection clipped.
    Release,
}

impl Clip {
    /// This clip with only the `rounded` corners rounded; [`Clip::Keep`] and
    /// [`Clip::Release`] stay as they are.
    pub fn with_corners(self, rounded: Corners) -> Self {
        match self {
            Clip::To {
                x,
                y,
                width,
                height,
                radius,
                scale,
            }
            | Clip::Cornered {
                x,
                y,
                width,
                height,
                radius,
                scale,
                ..
            } => {
                if rounded == Corners::ALL {
                    Clip::To {
                        x,
                        y,
                        width,
                        height,
                        radius,
                        scale,
                    }
                } else {
                    Clip::Cornered {
                        x,
                        y,
                        width,
                        height,
                        radius,
                        scale,
                        rounded,
                    }
                }
            }
            other => other,
        }
    }

    /// The rectangle (x, y, width, height), radius, scale and rounded corners it clips
    /// to, if it clips.
    fn region(&self) -> Option<([f64; 4], f64, f64, Corners)> {
        match *self {
            Clip::To {
                x,
                y,
                width,
                height,
                radius,
                scale,
            } => Some(([x, y, width, height], radius, scale, Corners::ALL)),
            Clip::Cornered {
                x,
                y,
                width,
                height,
                radius,
                scale,
                rounded,
            } => Some(([x, y, width, height], radius, scale, rounded)),
            Clip::Keep | Clip::Release => None,
        }
    }
}

/// The corners of a [`Clip::Cornered`] that are rounded, in global top-left-origin
/// points (top is the smaller y).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Corners {
    pub top_left: bool,
    pub top_right: bool,
    pub bottom_left: bool,
    pub bottom_right: bool,
}

impl Corners {
    pub const ALL: Self = Self::of(true, true, true, true);
    pub const NONE: Self = Self::of(false, false, false, false);
    /// The left two: for a window cut by a display edge on its right.
    pub const LEFT: Self = Self::of(true, false, true, false);
    /// The right two: for a window cut by a display edge on its left.
    pub const RIGHT: Self = Self::of(false, true, false, true);
    pub const TOP: Self = Self::of(true, true, false, false);
    pub const BOTTOM: Self = Self::of(false, false, true, true);

    const fn of(top_left: bool, top_right: bool, bottom_left: bool, bottom_right: bool) -> Self {
        Self {
            top_left,
            top_right,
            bottom_left,
            bottom_right,
        }
    }

    /// Only the corners rounded in both.
    pub const fn and(self, other: Self) -> Self {
        Self::of(
            self.top_left && other.top_left,
            self.top_right && other.top_right,
            self.bottom_left && other.bottom_left,
            self.bottom_right && other.bottom_right,
        )
    }

    /// The square ones as the anchor word's bits (0 when all are rounded).
    pub(crate) fn square_bits(self) -> u32 {
        let bit = |rounded: bool, bit: u32| if rounded { 0 } else { bit };
        bit(self.top_left, protocol::CLIP_SQUARE_TL)
            | bit(self.top_right, protocol::CLIP_SQUARE_TR)
            | bit(self.bottom_left, protocol::CLIP_SQUARE_BL)
            | bit(self.bottom_right, protocol::CLIP_SQUARE_BR)
    }
}

impl Default for Corners {
    fn default() -> Self {
        Self::ALL
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowUpdate {
    pub window: u32,
    pub move_to: Option<(f64, f64)>,
    pub show: Show,
    pub fit: Fit,
    pub clip: Clip,
    /// Set before ordering; entering a sublevel puts the window at its front. 0 may be
    /// given also after its owner left the managed set.
    pub sublevel: Option<i32>,
}

impl WindowUpdate {
    /// `show` alone: not moved, scaled to fit, its clip and sublevel kept.
    pub fn shown(window: u32, show: Show) -> Self {
        Self {
            window,
            move_to: None,
            show,
            fit: Fit::Scale,
            clip: Clip::Keep,
            sublevel: None,
        }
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
    /// [`MoveStatus::NotApplied`]. Shown, faded, layered, shaded and clipped windows are
    /// restored when the connection closes, for whatever reason.
    pub fn update(
        &mut self,
        updates: &[WindowUpdate],
        verify: bool,
        statuses: &mut Vec<MoveStatus>,
    ) -> Result<()> {
        check_updates(&self.hello, updates)?;
        let flags = if verify { protocol::MOVE_VERIFY } else { 0 };
        self.body.clear();
        self.body.extend_from_slice(&flags.to_be_bytes());
        self.body
            .extend_from_slice(&(updates.len() as u32).to_be_bytes());
        for u in updates {
            encode_update(u, &mut self.body)?;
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

fn protocol_error(message: &str) -> Error {
    Error::Protocol(message.into())
}

/// What the bridge would refuse as malformed, or cannot do (`hello`).
fn check_updates(hello: &DockInfo, updates: &[WindowUpdate]) -> Result<()> {
    if updates.is_empty() || updates.len() > protocol::MAX_MOVES {
        return Err(Error::Protocol(format!(
            "an update request carries 1 to {} windows",
            protocol::MAX_MOVES
        )));
    }
    for u in updates {
        check_update(hello, u)?;
    }
    Ok(())
}

fn check_update(hello: &DockInfo, u: &WindowUpdate) -> Result<()> {
    if u.move_to.is_some()
        && matches!(
            u.show,
            Show::Reset | Show::Away | Show::Raise | Show::Opacity { .. } | Show::Shadow { .. }
        )
    {
        return Err(protocol_error(
            "a reset, a raise, an opacity or a shadow cannot move the window",
        ));
    }
    if matches!(
        u.show,
        Show::Above { window: 0, .. }
            | Show::Below { window: 0, .. }
            | Show::Over { window: 0 }
            | Show::Group { window: 0 }
    ) {
        return Err(protocol_error("a window is ordered against window 0"));
    }
    if matches!(u.show, Show::Group { .. } | Show::Shadow { .. })
        && (u.move_to.is_some() || u.sublevel.is_some())
    {
        return Err(protocol_error(
            "a window put into a group or given a shadow is neither moved nor layered",
        ));
    }
    if matches!(u.fit, Fit::Shift { .. }) && !u.show.onto_rect() {
        return Err(protocol_error(
            "only a show onto a rectangle shifts the window instead of scaling it",
        ));
    }
    if u.clip != Clip::Keep
        && matches!(
            u.show,
            Show::Reset
                | Show::Away
                | Show::Raise
                | Show::Group { .. }
                | Show::Shadow { .. }
                | Show::Opacity { .. }
        )
    {
        return Err(protocol_error(
            "a reset, a raise, a group, a shadow or an opacity does not clip the window",
        ));
    }
    if let Some(([x, y, width, height], radius, scale, _)) = u.clip.region() {
        // As the bridge reads them: the radius and scale go as f32.
        let (radius, scale) = (radius as f32, scale as f32);
        if !([x, y, width, height, x + width, y + height]
            .iter()
            .all(|v| v.is_finite())
            && x.abs() <= 1e7
            && y.abs() <= 1e7
            && width > 0.0
            && width <= 1e7
            && height > 0.0
            && height <= 1e7
            && radius.is_finite()
            && radius >= 0.0
            && scale.is_finite()
            && (1.0..=4.0).contains(&scale))
        {
            return Err(protocol_error(
                "a clip needs a finite rectangle of positive size, a finite radius of 0 or \
                 more and a scale of 1 to 4",
            ));
        }
    }
    let capability = |can: bool, message: &str| {
        if can {
            Ok(())
        } else {
            Err(protocol_error(message))
        }
    };
    capability(
        hello.can_shade() || !matches!(u.show, Show::Shadow { .. }),
        "the bridge cannot take shadows away (capability bit 6)",
    )?;
    capability(
        hello.can_layer() || u.sublevel.is_none(),
        "the bridge cannot set sublevels (capability bit 4)",
    )?;
    capability(
        hello.can_group() || !matches!(u.show, Show::Group { .. }),
        "the bridge cannot group windows (capability bit 5)",
    )?;
    capability(
        hello.can_fade() || !matches!(u.show, Show::Opacity { .. }),
        "the bridge cannot set alphas (capability bit 3)",
    )?;
    capability(
        hello.can_clip()
            || !(matches!(u.fit, Fit::Shift { .. })
                || u.clip != Clip::Keep
                || matches!(u.show, Show::Below { .. })),
        "the bridge cannot clip, shift or order windows below (capability bit 7)",
    )
}

/// One UPDATE entry of [`protocol::UPDATE_ENTRY`] bytes onto `body`.
fn encode_update(u: &WindowUpdate, body: &mut Vec<u8>) -> Result<()> {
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
        Show::Below {
            x,
            y,
            width,
            height,
            window,
        } => (
            protocol::UPDATE_SHOW | protocol::UPDATE_BELOW,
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
    let (fit, anchor) = match u.fit {
        Fit::Scale => (0, 0),
        Fit::Shift { anchor, fill } => {
            let bit = |on: bool, bit: u32| if on { bit } else { 0 };
            (
                protocol::UPDATE_TRANSLATE | bit(fill.any(), protocol::UPDATE_FILL),
                bit(anchor.right, protocol::ANCHOR_RIGHT)
                    | bit(anchor.bottom, protocol::ANCHOR_BOTTOM)
                    | bit(fill.x, protocol::FILL_X)
                    | bit(fill.y, protocol::FILL_Y),
            )
        }
    };
    let (clip, [cx, cy, cw, ch], radius, scale, square) = match (u.clip, u.clip.region()) {
        (_, Some((rect, radius, scale, rounded))) => (
            protocol::UPDATE_CLIP,
            rect,
            radius as f32,
            scale as f32,
            rounded.square_bits(),
        ),
        (Clip::Release, None) => (protocol::UPDATE_UNCLIP, [0.0; 4], 0.0, 0.0, 0),
        _ => (0, [0.0; 4], 0.0, 0.0, 0),
    };
    let anchor = anchor | square;
    let flag = |on: bool, op: u32| if on { op } else { 0 };
    let ops = show
        | fit
        | clip
        | flag(u.move_to.is_some(), protocol::UPDATE_MOVE)
        | flag(u.sublevel.is_some(), protocol::UPDATE_SUBLEVEL);
    if ops == 0 {
        return Err(protocol_error(
            "an update must move, show, reset, order, layer or clip the window",
        ));
    }
    body.extend_from_slice(&u.window.to_be_bytes());
    body.extend_from_slice(&ops.to_be_bytes());
    body.extend_from_slice(&above.to_be_bytes());
    for v in [mx, my, vx, vy, vw, vh] {
        body.extend_from_slice(&v.to_bits().to_be_bytes());
    }
    body.extend_from_slice(&alpha.to_bits().to_be_bytes());
    body.extend_from_slice(&u.sublevel.unwrap_or(0).to_be_bytes());
    for v in [cx, cy, cw, ch] {
        body.extend_from_slice(&v.to_bits().to_be_bytes());
    }
    for v in [radius, scale] {
        body.extend_from_slice(&v.to_bits().to_be_bytes());
    }
    body.extend_from_slice(&anchor.to_be_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bridge(capabilities: u32) -> DockInfo {
        DockInfo {
            process: DockIdentity {
                pid: 1,
                uid: 0,
                start_us: 0,
            },
            skylight_connection: 0,
            capabilities,
            build_id: String::new(),
        }
    }

    fn every() -> DockInfo {
        bridge(255)
    }

    const AT: Show = Show::At {
        x: 1.0,
        y: 2.0,
        width: 3.0,
        height: 4.0,
    };

    const CLIP: Clip = Clip::To {
        x: 10.0,
        y: 20.0,
        width: 30.0,
        height: 40.0,
        radius: 12.0,
        scale: 2.0,
    };

    const SHIFT: Fit = Fit::Shift {
        anchor: Anchor {
            right: true,
            bottom: false,
        },
        fill: Axes { x: true, y: false },
    };

    fn with(show: Show, fit: Fit, clip: Clip) -> WindowUpdate {
        WindowUpdate {
            fit,
            clip,
            ..WindowUpdate::shown(7, show)
        }
    }

    fn below(window: u32) -> Show {
        Show::Below {
            x: 1.0,
            y: 2.0,
            width: 3.0,
            height: 4.0,
            window,
        }
    }

    fn encoded(u: WindowUpdate) -> Vec<u8> {
        let mut body = Vec::new();
        encode_update(&u, &mut body).unwrap();
        body
    }

    fn word(b: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
    }

    fn f64_at(b: &[u8], at: usize) -> f64 {
        f64::from_bits(u64::from_be_bytes(b[at..at + 8].try_into().unwrap()))
    }

    fn f32_at(b: &[u8], at: usize) -> f32 {
        f32::from_bits(word(b, at))
    }

    #[test]
    fn an_entry_carries_its_clip_scale_and_anchor_after_the_sublevel() {
        let b = encoded(WindowUpdate {
            sublevel: Some(-3),
            ..with(AT, SHIFT, CLIP)
        });
        assert_eq!(b.len(), protocol::UPDATE_ENTRY);
        assert_eq!(b.len(), 112);
        assert_eq!(word(&b, 0), 7);
        assert_eq!(
            word(&b, 4),
            protocol::UPDATE_SHOW
                | protocol::UPDATE_TRANSLATE
                | protocol::UPDATE_FILL
                | protocol::UPDATE_CLIP
                | protocol::UPDATE_SUBLEVEL
        );
        assert_eq!(word(&b, 64) as i32, -3);
        let clip: Vec<f64> = [68, 76, 84, 92].map(|at| f64_at(&b, at)).into();
        assert_eq!(clip, [10.0, 20.0, 30.0, 40.0]);
        assert_eq!(f32_at(&b, 100), 12.0);
        assert_eq!(f32_at(&b, 104), 2.0);
        assert_eq!(word(&b, 108), protocol::ANCHOR_RIGHT | protocol::FILL_X);

        let shift = |right, bottom| Fit::Shift {
            anchor: Anchor { right, bottom },
            fill: Axes::NONE,
        };
        let b = encoded(with(AT, shift(false, true), Clip::Release));
        assert_eq!(
            word(&b, 4),
            protocol::UPDATE_SHOW | protocol::UPDATE_TRANSLATE | protocol::UPDATE_UNCLIP
        );
        assert_eq!(word(&b, 108), protocol::ANCHOR_BOTTOM);
        assert!(b[68..108].iter().all(|&v| v == 0));
        let b = encoded(with(AT, shift(true, true), Clip::Keep));
        assert_eq!(
            word(&b, 108),
            protocol::ANCHOR_RIGHT | protocol::ANCHOR_BOTTOM
        );
        // FILL names the axes it stretches; none is no FILL at all.
        for (fill, bits) in [
            (Axes { x: false, y: true }, protocol::FILL_Y),
            (
                Axes { x: true, y: true },
                protocol::FILL_X | protocol::FILL_Y,
            ),
        ] {
            let b = encoded(with(
                AT,
                Fit::Shift {
                    anchor: Anchor::default(),
                    fill,
                },
                Clip::Keep,
            ));
            assert_eq!(
                word(&b, 4),
                protocol::UPDATE_SHOW | protocol::UPDATE_TRANSLATE | protocol::UPDATE_FILL
            );
            assert_eq!(word(&b, 108), bits);
        }

        let b = encoded(WindowUpdate::shown(7, below(9)));
        assert_eq!(word(&b, 4), protocol::UPDATE_SHOW | protocol::UPDATE_BELOW);
        assert_eq!(word(&b, 8), 9);
        // What there was before is unchanged, and a plain show has nothing after it.
        let b = encoded(WindowUpdate::shown(7, AT));
        assert_eq!(word(&b, 4), protocol::UPDATE_SHOW);
        assert_eq!(f64_at(&b, 44), 3.0);
        assert!(b[68..].iter().all(|&v| v == 0));
        // A release alone is an update of its own.
        assert_eq!(
            word(&encoded(with(Show::Keep, Fit::Scale, Clip::Release)), 4),
            protocol::UPDATE_UNCLIP
        );
    }

    #[test]
    fn clips_shifts_and_backdrops_need_capability_bit_7() {
        let uses = [
            with(AT, SHIFT, Clip::Keep),
            with(AT, Fit::Scale, CLIP),
            with(Show::Keep, Fit::Scale, Clip::Release),
            WindowUpdate::shown(7, below(3)),
        ];
        for u in uses {
            assert!(check_updates(&bridge(127), &[u]).is_err(), "{u:?}");
            assert!(check_updates(&every(), &[u]).is_ok(), "{u:?}");
            // Not without UPDATE either.
            assert!(
                check_updates(&bridge(protocol::CAPABILITY_CLIP), &[u]).is_err(),
                "{u:?}"
            );
        }
        assert!(check_updates(&bridge(127), &[WindowUpdate::shown(7, AT)]).is_ok());
    }

    #[test]
    fn clips_and_shifts_go_only_with_what_the_bridge_takes_them_with() {
        let faded = Show::Faded {
            x: 1.0,
            y: 2.0,
            width: 3.0,
            height: 4.0,
            alpha: 0.5,
        };
        let above = Show::Above {
            x: 1.0,
            y: 2.0,
            width: 3.0,
            height: 4.0,
            window: 3,
        };
        let not_onto_rect = [
            Show::Keep,
            Show::Reset,
            Show::Away,
            Show::Raise,
            Show::Over { window: 3 },
            Show::Group { window: 3 },
            Show::Shadow { shown: false },
            Show::Opacity { alpha: 0.5 },
        ];
        for show in [AT, faded, above, below(3)] {
            for clip in [Clip::Keep, CLIP, Clip::Release] {
                let u = with(show, SHIFT, clip);
                assert!(check_updates(&every(), &[u]).is_ok(), "{u:?}");
            }
        }
        for show in not_onto_rect {
            let u = with(show, SHIFT, Clip::Keep);
            assert!(check_updates(&every(), &[u]).is_err(), "{u:?}");
        }
        for (show, clips) in [
            (Show::Keep, true),
            (Show::Over { window: 3 }, true),
            (Show::Reset, false),
            (Show::Away, false),
            (Show::Raise, false),
            (Show::Group { window: 3 }, false),
            (Show::Shadow { shown: true }, false),
            (Show::Opacity { alpha: 0.5 }, false),
        ] {
            for clip in [CLIP, Clip::Release] {
                let u = with(show, Fit::Scale, clip);
                assert_eq!(check_updates(&every(), &[u]).is_ok(), clips, "{u:?}");
            }
        }
        assert!(check_updates(&every(), &[WindowUpdate::shown(7, below(0))]).is_err());
    }

    #[test]
    fn square_corners_go_in_the_anchor_word_and_all_rounded_is_the_plain_clip() {
        let anchor = protocol::ANCHOR_RIGHT | protocol::FILL_X;
        // All rounded: byte for byte the clip without corners.
        assert_eq!(
            encoded(with(AT, SHIFT, CLIP.with_corners(Corners::ALL))),
            encoded(with(AT, SHIFT, CLIP))
        );
        assert_eq!(Corners::default(), Corners::ALL);
        let square = protocol::CLIP_SQUARE_TL
            | protocol::CLIP_SQUARE_TR
            | protocol::CLIP_SQUARE_BL
            | protocol::CLIP_SQUARE_BR;
        let one = |top_left, top_right, bottom_left, bottom_right| Corners {
            top_left,
            top_right,
            bottom_left,
            bottom_right,
        };
        for (rounded, bits) in [
            (Corners::ALL, 0),
            (Corners::NONE, square),
            (
                Corners::LEFT,
                protocol::CLIP_SQUARE_TR | protocol::CLIP_SQUARE_BR,
            ),
            (
                Corners::RIGHT,
                protocol::CLIP_SQUARE_TL | protocol::CLIP_SQUARE_BL,
            ),
            (
                Corners::TOP,
                protocol::CLIP_SQUARE_BL | protocol::CLIP_SQUARE_BR,
            ),
            (
                Corners::BOTTOM,
                protocol::CLIP_SQUARE_TL | protocol::CLIP_SQUARE_TR,
            ),
            (
                one(true, false, false, false),
                square & !protocol::CLIP_SQUARE_TL,
            ),
            (
                one(false, false, false, true),
                square & !protocol::CLIP_SQUARE_BR,
            ),
        ] {
            let b = encoded(with(AT, SHIFT, CLIP.with_corners(rounded)));
            assert_eq!(word(&b, 108), anchor | bits, "{rounded:?}");
            assert_eq!(word(&b, 4) & protocol::UPDATE_CLIP, protocol::UPDATE_CLIP);
            let rect: Vec<f64> = [68, 76, 84, 92].map(|at| f64_at(&b, at)).into();
            assert_eq!(rect, [10.0, 20.0, 30.0, 40.0]);
            assert_eq!((f32_at(&b, 100), f32_at(&b, 104)), (12.0, 2.0));
            // Kept apart from the anchor and fill bits.
            assert_eq!(bits & (protocol::ANCHOR_RIGHT | protocol::ANCHOR_BOTTOM), 0);
            assert_eq!(bits & (protocol::FILL_X | protocol::FILL_Y), 0);
            assert!(
                check_updates(&every(), &[with(AT, SHIFT, CLIP.with_corners(rounded))]).is_ok()
            );
        }
        assert_eq!(
            Corners::LEFT.and(Corners::TOP),
            one(true, false, false, false)
        );
        // Corners again replace the earlier ones; no clip stays no clip.
        assert_eq!(
            CLIP.with_corners(Corners::LEFT)
                .with_corners(Corners::RIGHT),
            CLIP.with_corners(Corners::RIGHT)
        );
        assert_eq!(CLIP.with_corners(Corners::ALL), CLIP);
        assert_eq!(
            CLIP.with_corners(Corners::LEFT).with_corners(Corners::ALL),
            CLIP
        );
        assert_eq!(Clip::Keep.with_corners(Corners::LEFT), Clip::Keep);
        assert_eq!(Clip::Release.with_corners(Corners::LEFT), Clip::Release);
        let b = encoded(with(AT, SHIFT, Clip::Release));
        assert_eq!(word(&b, 108), anchor);
        // A cornered clip is checked as any clip.
        let bad = Clip::To {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 1.0,
            radius: 0.0,
            scale: 1.0,
        };
        assert!(
            check_updates(
                &every(),
                &[with(AT, Fit::Scale, bad.with_corners(Corners::LEFT))]
            )
            .is_err()
        );
        assert!(
            check_updates(
                &bridge(0),
                &[with(AT, Fit::Scale, CLIP.with_corners(Corners::LEFT))]
            )
            .is_err()
        );
    }

    #[test]
    fn a_clip_needs_a_finite_rectangle_radius_and_scale() {
        let at = |x: f64, y: f64, width: f64, height: f64, radius: f64, scale: f64| Clip::To {
            x,
            y,
            width,
            height,
            radius,
            scale,
        };
        let clip = |width, height, radius, scale| at(0.0, 0.0, width, height, radius, scale);
        let valid = [
            clip(1.0, 1.0, 0.0, 1.0),
            clip(1.0, 1.0, 1000.0, 4.0),
            clip(0.5, 0.5, 0.25, 1.5),
        ];
        for c in valid {
            assert!(
                check_updates(&every(), &[with(AT, Fit::Scale, c)]).is_ok(),
                "{c:?}"
            );
        }
        let invalid = [
            clip(0.0, 1.0, 0.0, 1.0),
            clip(1.0, -1.0, 0.0, 1.0),
            clip(f64::NAN, 1.0, 0.0, 1.0),
            clip(1.0, f64::INFINITY, 0.0, 1.0),
            clip(1.0, 1.0, -1.0, 1.0),
            clip(1.0, 1.0, f64::NAN, 1.0),
            // Beyond f32.
            clip(1.0, 1.0, 1e300, 1.0),
            clip(1.0, 1.0, 0.0, 0.5),
            clip(1.0, 1.0, 0.0, 4.5),
            clip(1.0, 1.0, 0.0, f64::NAN),
            at(f64::NAN, 0.0, 1.0, 1.0, 0.0, 1.0),
            at(0.0, f64::NEG_INFINITY, 1.0, 1.0, 0.0, 1.0),
            at(1e308, 0.0, 1e308, 1.0, 0.0, 1.0),
            at(0.0, -2e7, 1.0, 1.0, 0.0, 1.0),
        ];
        for c in invalid {
            assert!(
                check_updates(&every(), &[with(AT, Fit::Scale, c)]).is_err(),
                "{c:?}"
            );
        }
    }
}
