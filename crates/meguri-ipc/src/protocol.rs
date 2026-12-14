//! Wire types for protocol v1 (`docs/design/ipc.md` §4–§7).
//!
//! Every message is one JSON object per line. Clients send a
//! [`RequestEnvelope`]; the server answers each one with a
//! [`ResponseEnvelope`] in request order and, between responses, pushes
//! [`EventBatch`] frames to subscribed connections. [`ServerMessage`] tells
//! the two server frames apart on the client side.
//!
//! Workspaces are always strings (`"1"`..`"10"`, `"special:<name>"`),
//! monitors are display UUID strings, and geometry is in points with a
//! global top-left origin.

use std::fmt;

use serde::de::{self, DeserializeOwned};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Major protocol version this crate speaks. A `hello` with a different
/// value is answered with [`ErrorCode::UnsupportedProtocol`].
pub const PROTOCOL_VERSION: u32 = 1;

/// Longest accepted line in bytes, excluding the trailing `\n`.
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

/// Upper bound for [`ReserveSetRequest::linger_ms`] (§5.4).
pub const MAX_LINGER_MS: u32 = 3000;

/// Capabilities a v1 server advertises in [`HelloResponse::capabilities`].
pub const CAPABILITIES: &[&str] = &["query", "dispatch", "subscribe", "reserve"];

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

/// Client-chosen request identifier, echoed back in the response. The wire
/// accepts either a JSON integer or a JSON string.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    Int(i64),
    Str(String),
}

impl From<i64> for RequestId {
    fn from(id: i64) -> Self {
        Self::Int(id)
    }
}

impl From<&str> for RequestId {
    fn from(id: &str) -> Self {
        Self::Str(id.to_owned())
    }
}

impl From<String> for RequestId {
    fn from(id: String) -> Self {
        Self::Str(id)
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(id) => write!(f, "{id}"),
            Self::Str(id) => write!(f, "{id:?}"),
        }
    }
}

/// One request line: `{"id": .., "op": .., ...operation fields}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestEnvelope {
    pub id: RequestId,
    #[serde(flatten)]
    pub request: Request,
}

impl RequestEnvelope {
    pub fn new(id: impl Into<RequestId>, request: Request) -> Self {
        Self {
            id: id.into(),
            request,
        }
    }
}

/// The operation of a request, tagged by its `op` field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum Request {
    #[serde(rename = "hello")]
    Hello(HelloRequest),
    #[serde(rename = "query.state")]
    QueryState,
    #[serde(rename = "query.monitors")]
    QueryMonitors,
    #[serde(rename = "query.workspaces")]
    QueryWorkspaces,
    #[serde(rename = "query.windows")]
    QueryWindows,
    #[serde(rename = "query.focused")]
    QueryFocused,
    #[serde(rename = "query.reserves")]
    QueryReserves,
    #[serde(rename = "dispatch")]
    Dispatch(DispatchRequest),
    #[serde(rename = "subscribe")]
    Subscribe(SubscribeRequest),
    #[serde(rename = "unsubscribe")]
    Unsubscribe(UnsubscribeRequest),
    #[serde(rename = "reserve.set")]
    ReserveSet(ReserveSetRequest),
    #[serde(rename = "reserve.clear")]
    ReserveClear(ReserveClearRequest),
}

impl Request {
    /// Every `op` value protocol v1 defines.
    pub const OPS: &[&str] = &[
        "hello",
        "query.state",
        "query.monitors",
        "query.workspaces",
        "query.windows",
        "query.focused",
        "query.reserves",
        "dispatch",
        "subscribe",
        "unsubscribe",
        "reserve.set",
        "reserve.clear",
    ];

    /// The wire `op` of this request.
    pub fn op(&self) -> &'static str {
        match self {
            Self::Hello(_) => "hello",
            Self::QueryState => "query.state",
            Self::QueryMonitors => "query.monitors",
            Self::QueryWorkspaces => "query.workspaces",
            Self::QueryWindows => "query.windows",
            Self::QueryFocused => "query.focused",
            Self::QueryReserves => "query.reserves",
            Self::Dispatch(_) => "dispatch",
            Self::Subscribe(_) => "subscribe",
            Self::Unsubscribe(_) => "unsubscribe",
            Self::ReserveSet(_) => "reserve.set",
            Self::ReserveClear(_) => "reserve.clear",
        }
    }
}

/// `hello` (§4.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelloRequest {
    pub protocol: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// `dispatch` (§5.2). `args` stays raw JSON: each dispatcher validates its
/// own arguments on the server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DispatchRequest {
    pub name: String,
    #[serde(default = "empty_object")]
    pub args: Value,
    /// Wait for the core to finish the batch instead of answering once queued.
    #[serde(default, skip_serializing_if = "is_false")]
    pub wait: bool,
}

/// `subscribe` (§5.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubscribeRequest {
    /// Event patterns; see [`SubscriptionFilter`].
    pub events: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub initial_state: bool,
}

/// `unsubscribe` (§5.3). `None` drops every pattern.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UnsubscribeRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<Vec<String>>,
}

/// `reserve.set` (§5.4): replaces every entry this connection holds under `key`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReserveSetRequest {
    pub key: String,
    /// Grace period after disconnect before the reservation is released.
    /// Defaults to 0; the server rejects values above [`MAX_LINGER_MS`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub linger_ms: u32,
    pub entries: Vec<ReserveEntryDto>,
}

impl ReserveSetRequest {
    /// Rejects what §5.4 says must fail at request time: a linger above
    /// [`MAX_LINGER_MS`] and negative, NaN, or infinite insets. Oversized
    /// insets are fine here; the core clamps them when it lays out.
    pub fn validate(&self) -> Result<(), String> {
        if self.linger_ms > MAX_LINGER_MS {
            return Err(format!(
                "linger_ms {} exceeds {MAX_LINGER_MS}",
                self.linger_ms
            ));
        }
        for (i, entry) in self.entries.iter().enumerate() {
            if !entry.insets.is_valid() {
                return Err(format!(
                    "entries[{i}].insets must be finite and non-negative"
                ));
            }
        }
        Ok(())
    }
}

/// `reserve.clear` (§5.4). `None` clears every key of the connection.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReserveClearRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

/// Why a request line could not be decoded, already mapped to the error
/// code the server should answer with (§7.3).
#[derive(Debug, Clone, PartialEq)]
pub struct RequestParseError {
    /// The request's `id` when it could still be read, so the error response
    /// can be correlated.
    pub id: Option<RequestId>,
    pub code: ErrorCode,
    pub message: String,
}

impl RequestParseError {
    /// The error response to send back for this line.
    pub fn to_response(&self) -> ResponseEnvelope {
        ResponseEnvelope::failure(self.id.clone(), self.code, self.message.clone())
    }
}

impl fmt::Display for RequestParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for RequestParseError {}

/// Decodes one request line, classifying failures as `invalid_json`
/// (not a JSON object, or no usable `id`/`op`), `unknown_op`, or
/// `invalid_args` (known `op`, wrong fields).
///
/// Well-formed lines take a single typed parse; only failing lines are
/// re-parsed loosely to pick the error code.
pub fn parse_request(line: &str) -> Result<RequestEnvelope, RequestParseError> {
    let typed_err = match serde_json::from_str::<RequestEnvelope>(line) {
        Ok(envelope) => return Ok(envelope),
        Err(err) => err,
    };
    let fail = |id, code, message: String| RequestParseError { id, code, message };

    let value: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(err) => return Err(fail(None, ErrorCode::InvalidJson, err.to_string())),
    };
    let Some(object) = value.as_object() else {
        return Err(fail(
            None,
            ErrorCode::InvalidJson,
            "request must be a JSON object".into(),
        ));
    };
    let id = object
        .get("id")
        .and_then(|id| RequestId::deserialize(id).ok());
    let Some(id) = id else {
        return Err(fail(
            None,
            ErrorCode::InvalidJson,
            "request needs an integer or string `id`".into(),
        ));
    };
    let Some(op) = object.get("op").and_then(Value::as_str) else {
        return Err(fail(
            Some(id),
            ErrorCode::InvalidJson,
            "request needs a string `op`".into(),
        ));
    };
    if !Request::OPS.contains(&op) {
        return Err(fail(
            Some(id),
            ErrorCode::UnknownOp,
            format!("unknown op {op:?}"),
        ));
    }
    Err(fail(
        Some(id),
        ErrorCode::InvalidArgs,
        typed_err.to_string(),
    ))
}

// ---------------------------------------------------------------------------
// Responses and errors
// ---------------------------------------------------------------------------

/// One response line: `{"id": .., "ok": true, "data": ..}` or
/// `{"id": .., "ok": false, "error": {"code": .., "message": ..}}`.
///
/// `id` is `null` only when the request was too malformed to carry one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResponseEnvelope {
    pub id: Option<RequestId>,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorBody>,
}

impl ResponseEnvelope {
    pub fn success(id: impl Into<RequestId>, data: Value) -> Self {
        Self {
            id: Some(id.into()),
            ok: true,
            data: Some(data),
            error: None,
        }
    }

    /// [`success`](Self::success) with a typed payload.
    pub fn success_with<T: Serialize>(
        id: impl Into<RequestId>,
        data: &T,
    ) -> Result<Self, serde_json::Error> {
        Ok(Self::success(id, serde_json::to_value(data)?))
    }

    pub fn failure(id: Option<RequestId>, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            id,
            ok: false,
            data: None,
            error: Some(ErrorBody {
                code,
                message: message.into(),
            }),
        }
    }

    /// The payload on success (`null` when the server sent none), or the
    /// server's error.
    pub fn into_result(self) -> Result<Value, ErrorBody> {
        if self.ok {
            Ok(self.data.unwrap_or(Value::Null))
        } else {
            Err(self.error.unwrap_or_else(|| ErrorBody {
                code: ErrorCode::InvalidJson,
                message: "error response without an error body".into(),
            }))
        }
    }
}

/// The `error` object of a failed response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
}

impl fmt::Display for ErrorBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ErrorBody {}

/// Error codes of §7.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// JSON parse failure, a line over [`MAX_LINE_BYTES`], or an unknown shape.
    InvalidJson,
    /// An `op` protocol v1 does not define.
    UnknownOp,
    /// Missing or mistyped arguments, negative/NaN reservations, length limits.
    InvalidArgs,
    /// The named window, monitor, or submap does not exist.
    NotFound,
    /// The operation or selector cannot apply in the current state.
    Unavailable,
    /// `hello` asked for a different major protocol.
    UnsupportedProtocol,
    /// The server has not attached to the core yet.
    Starting,
    /// The connection exceeded its request rate.
    RateLimited,
    /// The core or config thread did not answer in time.
    Timeout,
    /// MeguriWM is shutting down.
    ShuttingDown,
}

impl ErrorCode {
    pub const ALL: [Self; 10] = [
        Self::InvalidJson,
        Self::UnknownOp,
        Self::InvalidArgs,
        Self::NotFound,
        Self::Unavailable,
        Self::UnsupportedProtocol,
        Self::Starting,
        Self::RateLimited,
        Self::Timeout,
        Self::ShuttingDown,
    ];

    /// The wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidJson => "invalid_json",
            Self::UnknownOp => "unknown_op",
            Self::InvalidArgs => "invalid_args",
            Self::NotFound => "not_found",
            Self::Unavailable => "unavailable",
            Self::UnsupportedProtocol => "unsupported_protocol",
            Self::Starting => "starting",
            Self::RateLimited => "rate_limited",
            Self::Timeout => "timeout",
            Self::ShuttingDown => "shutting_down",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

// ---------------------------------------------------------------------------
// Server frames
// ---------------------------------------------------------------------------

/// Anything the server writes: a response or an event batch.
///
/// Responses always carry `ok`; batches never do, but always carry
/// `seq_from`. Deserialization picks the variant from those keys so a
/// malformed frame reports the real field error instead of a generic
/// "no variant matched".
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ServerMessage {
    Response(ResponseEnvelope),
    Events(EventBatch),
}

impl<'de> Deserialize<'de> for ServerMessage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let Some(object) = value.as_object() else {
            return Err(de::Error::custom("server message must be a JSON object"));
        };
        if object.contains_key("ok") {
            ResponseEnvelope::deserialize(value)
                .map(Self::Response)
                .map_err(de::Error::custom)
        } else if object.contains_key("seq_from") || object.contains_key("events") {
            EventBatch::deserialize(value)
                .map(Self::Events)
                .map_err(de::Error::custom)
        } else {
            Err(de::Error::custom(
                "server message is neither a response (`ok`) nor an event batch (`seq_from`)",
            ))
        }
    }
}

/// Events the core produced in one batch, delivered as one line so a client
/// can apply them without drawing intermediate states (§4.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventBatch {
    pub seq_from: u64,
    pub seq_to: u64,
    pub events: Vec<EventItem>,
}

impl EventBatch {
    /// Wraps already-filtered events; `None` when nothing is left to send.
    pub fn new(events: Vec<EventItem>) -> Option<Self> {
        let seq_from = events.first()?.seq;
        let seq_to = events.last()?.seq;
        Some(Self {
            seq_from,
            seq_to,
            events,
        })
    }
}

/// One event inside a batch. The payload stays raw so a client tolerates
/// events newer than itself; [`decode`](Self::decode) gives the typed form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventItem {
    pub seq: u64,
    pub event: String,
    #[serde(default)]
    pub data: Value,
}

impl EventItem {
    pub fn new(seq: u64, event: &Event) -> Result<Self, serde_json::Error> {
        Ok(Self {
            seq,
            event: event.name().to_owned(),
            data: event.to_data()?,
        })
    }

    /// The typed event, or `None` for an event name this crate does not know.
    pub fn decode(&self) -> Result<Option<Event>, serde_json::Error> {
        Event::from_parts(&self.event, &self.data)
    }

    pub fn is_system(&self) -> bool {
        is_system_event(&self.event)
    }
}

/// Events delivered to every subscribed connection regardless of its filter.
pub const SYSTEM_EVENTS: &[&str] = &["state.reset", "ipc.resync", "wm.shutdown"];

pub fn is_system_event(name: &str) -> bool {
    SYSTEM_EVENTS.contains(&name)
}

/// Events that do not come from the core. They carry the latest core `seq`
/// rather than one of their own, so they may repeat a `seq`, and they are
/// never dropped as "already in the state" of a `subscribe` answered at it.
pub const NON_CORE_EVENTS: &[&str] = &[
    "keybinds.submap",
    "config.reloaded",
    "ipc.resync",
    "wm.shutdown",
];

pub fn is_core_event(name: &str) -> bool {
    !NON_CORE_EVENTS.contains(&name)
}

macro_rules! events {
    ($( $(#[$doc:meta])* $variant:ident($payload:ty) = $name:literal, )*) => {
        /// The event catalog of §6. Every payload carries absolute values,
        /// never toggles.
        #[derive(Debug, Clone, PartialEq)]
        pub enum Event {
            $( $(#[$doc])* $variant($payload), )*
        }

        impl Event {
            /// Every event name protocol v1 defines.
            pub const NAMES: &[&str] = &[$($name),*];

            /// The wire name, e.g. `"workspace.active"`.
            pub fn name(&self) -> &'static str {
                match self {
                    $( Self::$variant(_) => $name, )*
                }
            }

            /// The wire `data` object.
            pub fn to_data(&self) -> Result<Value, serde_json::Error> {
                match self {
                    $( Self::$variant(payload) => serde_json::to_value(payload), )*
                }
            }

            /// Rebuilds an event from its wire name and `data`; `None` for an
            /// unknown name.
            pub fn from_parts(name: &str, data: &Value) -> Result<Option<Self>, serde_json::Error> {
                Ok(Some(match name {
                    $( $name => Self::$variant(<$payload>::deserialize(data)?), )*
                    _ => return Ok(None),
                }))
            }
        }
    };
}

events! {
    MonitorAdded(MonitorEvent) = "monitor.added",
    MonitorRemoved(MonitorEvent) = "monitor.removed",
    MonitorFocused(MonitorFocusedEvent) = "monitor.focused",
    /// Bounds, visible or effective area, scale, current Space, or
    /// fullscreen-Space state changed.
    MonitorChanged(MonitorEvent) = "monitor.changed",
    WorkspaceActive(WorkspaceActiveEvent) = "workspace.active",
    WorkspaceSpecialActive(SpecialActiveEvent) = "workspace.special_active",
    /// The set of workspaces or their window counts changed.
    WorkspaceChanged(WorkspacesChangedEvent) = "workspace.changed",
    WindowOpen(WindowEvent) = "window.open",
    WindowClose(WindowEvent) = "window.close",
    WindowActive(WindowActiveEvent) = "window.active",
    WindowTitle(WindowTitleEvent) = "window.title",
    WindowMoveToWorkspace(WindowMoveEvent) = "window.move_to_workspace",
    WindowMinimize(WindowMinimizeEvent) = "window.minimize",
    WindowFloat(WindowFloatEvent) = "window.float",
    WindowPin(WindowPinEvent) = "window.pin",
    WindowFullscreen(WindowFullscreenEvent) = "window.fullscreen",
    /// The frontmost regular app changed, managed or not.
    AppActive(AppActiveEvent) = "app.active",
    KeybindsSubmap(SubmapEvent) = "keybinds.submap",
    ConfigReloaded(ConfigReloadedEvent) = "config.reloaded",
    /// Initial sync finished; carries the full state, same shape as `query.state`.
    StateReset(StateDto) = "state.reset",
    /// The server dropped queued events; re-run `query.state`.
    IpcResync(ResyncEvent) = "ipc.resync",
    /// Best effort only: socket EOF is the authoritative disconnect signal.
    WmShutdown(ShutdownEvent) = "wm.shutdown",
}

/// `monitor.added` / `monitor.removed` / `monitor.changed`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorEvent {
    pub monitor: MonitorDto,
}

/// `monitor.focused`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorFocusedEvent {
    /// Display UUID.
    pub monitor: String,
}

/// `workspace.active`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceActiveEvent {
    pub workspace: String,
    pub monitor: String,
}

/// `workspace.special_active`. `workspace` is `None` once the special
/// workspace closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecialActiveEvent {
    pub workspace: Option<String>,
    pub monitor: String,
}

/// `workspace.changed`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspacesChangedEvent {
    pub workspaces: Vec<WorkspaceDto>,
}

/// `window.open` / `window.close`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowEvent {
    pub window: WindowDto,
}

/// `window.active`. `reason` carries Hyprland's reason bits (0, or 1 when
/// the pointer gave focus).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowActiveEvent {
    pub window: Option<WindowDto>,
    pub reason: u32,
}

/// `window.title`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowTitleEvent {
    pub id: u32,
    pub title: String,
}

/// `window.move_to_workspace`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowMoveEvent {
    pub id: u32,
    pub workspace: String,
    pub monitor: String,
}

/// `window.minimize`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowMinimizeEvent {
    pub id: u32,
    pub minimized: bool,
}

/// `window.float`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowFloatEvent {
    pub id: u32,
    pub floating: bool,
}

/// `window.pin`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowPinEvent {
    pub id: u32,
    pub pinned: bool,
}

/// `window.fullscreen`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowFullscreenEvent {
    pub id: u32,
    pub fullscreen: bool,
    pub monitor: String,
}

/// `app.active`. `app` is `None` when no regular app is frontmost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppActiveEvent {
    pub app: Option<FrontmostAppDto>,
}

/// `keybinds.submap`. `name` is `""` outside any submap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmapEvent {
    pub name: String,
}

/// `config.reloaded`. Fires on failed reloads too, hence `ok`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigReloadedEvent {
    pub ok: bool,
    #[serde(default)]
    pub errors: Vec<String>,
}

/// `ipc.resync`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResyncEvent {
    pub reason: String,
    /// The latest `seq` the server had assigned when it dropped events.
    pub seq: u64,
}

/// `wm.shutdown`: an empty object.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShutdownEvent {}

// ---------------------------------------------------------------------------
// Subscription filter
// ---------------------------------------------------------------------------

/// The event patterns of one connection (§5.3).
///
/// A pattern is `"*"` (everything), a prefix glob such as `"workspace.*"`
/// (every name starting with `"workspace."`), or an exact event name.
/// [`SYSTEM_EVENTS`] always match; whether a connection is subscribed at all
/// is [`is_active`](Self::is_active).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubscriptionFilter {
    patterns: Vec<String>,
    all: bool,
}

impl SubscriptionFilter {
    pub fn new() -> Self {
        Self::default()
    }

    /// A filter holding `patterns`; fails on the first invalid one.
    pub fn from_patterns<S: AsRef<str>>(patterns: &[S]) -> Result<Self, String> {
        let mut filter = Self::new();
        filter.add_patterns(patterns)?;
        Ok(filter)
    }

    /// Adds `patterns`, ignoring duplicates. All are validated before any is
    /// added, so a failure leaves the filter unchanged.
    pub fn add_patterns<S: AsRef<str>>(&mut self, patterns: &[S]) -> Result<(), String> {
        for pattern in patterns {
            validate_pattern(pattern.as_ref())?;
        }
        for pattern in patterns {
            let pattern = pattern.as_ref();
            if pattern == "*" {
                self.all = true;
            }
            if !self.patterns.iter().any(|p| p == pattern) {
                self.patterns.push(pattern.to_owned());
            }
        }
        Ok(())
    }

    /// Drops the given patterns verbatim (`unsubscribe` with `events`).
    /// Removing `"window.title"` does not carve it out of `"window.*"`; it
    /// only undoes an earlier subscription to exactly `"window.title"`.
    pub fn remove_patterns<S: AsRef<str>>(&mut self, patterns: &[S]) {
        self.patterns
            .retain(|p| !patterns.iter().any(|r| r.as_ref() == p));
        self.all = self.patterns.iter().any(|p| p == "*");
    }

    /// Drops every pattern (`unsubscribe` without `events`).
    pub fn clear(&mut self) {
        self.patterns.clear();
        self.all = false;
    }

    /// Whether the connection subscribed to anything.
    pub fn is_active(&self) -> bool {
        !self.patterns.is_empty()
    }

    pub fn patterns(&self) -> &[String] {
        &self.patterns
    }

    /// Whether an event named `event` passes. System events always do.
    pub fn matches(&self, event: &str) -> bool {
        if self.all || is_system_event(event) {
            return true;
        }
        self.patterns
            .iter()
            .any(|pattern| match pattern.strip_suffix('*') {
                // `validate_pattern` guarantees a glob prefix ends in `.`.
                Some(prefix) => event.starts_with(prefix),
                None => pattern == event,
            })
    }
}

fn validate_pattern(pattern: &str) -> Result<(), String> {
    let valid_name = |s: &str| {
        !s.is_empty()
            && s.split('.').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            })
    };
    let ok = pattern == "*"
        || match pattern.strip_suffix(".*") {
            Some(prefix) => valid_name(prefix),
            None => valid_name(pattern),
        };
    if ok {
        Ok(())
    } else {
        Err(format!(
            "invalid event pattern {pattern:?}: use \"*\", \"<prefix>.*\", or an exact event name"
        ))
    }
}

// ---------------------------------------------------------------------------
// DTOs
// ---------------------------------------------------------------------------

/// `hello` response data (§4.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloResponse {
    pub protocol: u32,
    /// Random per-launch identifier; a change means the server restarted.
    pub instance: String,
    pub meguriwm_version: String,
    pub pid: i32,
    /// Initial sync and first layout finished.
    pub ready: bool,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// A rectangle in points, global top-left origin.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct RectDto {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Distances from each edge, in points. Missing sides read as 0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InsetsDto {
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
}

impl InsetsDto {
    /// Every side is finite and non-negative.
    pub fn is_valid(&self) -> bool {
        [self.top, self.right, self.bottom, self.left]
            .iter()
            .all(|v| v.is_finite() && *v >= 0.0)
    }
}

/// One display (§5.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorDto {
    pub uuid: String,
    pub display_id: u32,
    pub index: u32,
    pub name: String,
    pub primary: bool,
    pub bounds: RectDto,
    /// The OS visible frame (menu bar and Dock removed).
    pub visible: RectDto,
    /// `visible` after IPC reservations; what tiling actually uses.
    pub effective_visible: RectDto,
    /// `bounds` minus `visible`.
    pub os_reserved: InsetsDto,
    /// `bounds` minus `effective_visible`.
    pub ipc_reserved: InsetsDto,
    /// Reservations were cut back to keep a minimum work area.
    pub clamped: bool,
    pub scale: f64,
    pub current_space: u64,
    pub fullscreen_space: bool,
    pub focused: bool,
    /// The workspace shown on this monitor.
    pub shown: String,
    /// The open special workspace, if any.
    pub special: Option<String>,
    /// Numbered workspaces assigned to this monitor.
    pub numbers: Vec<String>,
}

/// Whether a workspace is numbered or special.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceKind {
    Number,
    Special,
}

/// One workspace (§5.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceDto {
    /// `"1"`..`"10"`, or `"special:<name>"`.
    pub id: String,
    pub kind: WorkspaceKind,
    /// Set only for [`WorkspaceKind::Number`].
    pub number: Option<u32>,
    /// The number as text, or the special workspace's bare name.
    pub name: String,
    pub monitor: Option<String>,
    pub shown: bool,
    pub focused: bool,
    pub window_count: u32,
    pub last_window: Option<u32>,
    /// `"dwindle"` or `"scrolling"`. Older servers omit it.
    #[serde(default = "default_tiled_layout")]
    pub tiled_layout: String,
    /// Groups whose member showing is here. Older servers omit it.
    #[serde(default)]
    pub group_count: u32,
}

fn default_tiled_layout() -> String {
    "dwindle".to_string()
}

/// One column of a scrolling workspace, as `win.layout.column` reports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowLayoutColumnDto {
    /// 0-based column index.
    pub index: usize,
    /// Width as a fraction of the viewport.
    pub width: f64,
    /// Window ids in the column, top to bottom.
    pub windows: Vec<u32>,
}

/// Where a window sits in its workspace's layout, after Hyprland's `win.layout`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowLayoutDto {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<WindowLayoutColumnDto>,
    /// 0-based position inside `column`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_in_column: Option<usize>,
}

/// One managed window (§5.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowDto {
    pub id: u32,
    pub pid: i32,
    /// The owning app's bundle identifier.
    pub class: String,
    pub title: String,
    pub frame: RectDto,
    pub workspace: String,
    pub monitor: String,
    pub floating: bool,
    pub pinned: bool,
    pub mapped: bool,
    /// Scrolled out of view on a shown scrolling workspace. Such a window
    /// stays `mapped`.
    #[serde(default)]
    pub offscreen: bool,
    pub fullscreen: bool,
    pub focused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<WindowLayoutDto>,
    /// The group it is in; none for a window in no group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<GroupDto>,
}

/// A window's group, as each of its members reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupDto {
    pub id: u64,
    /// Locked itself, or every group locked.
    pub locked: bool,
    /// The window reporting it is denied from groups (always false while in one).
    pub denied: bool,
    /// The member showing.
    pub current: u32,
    /// In the order of the tabs.
    pub members: Vec<u32>,
}

/// The frontmost regular app, managed or not (§5.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrontmostAppDto {
    pub pid: i32,
    pub bundle_id: Option<String>,
    pub name: String,
    pub managed: bool,
}

/// `query.state` data, also the payload of `state.reset`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateDto {
    pub ready: bool,
    pub seq: u64,
    pub monitors: Vec<MonitorDto>,
    pub workspaces: Vec<WorkspaceDto>,
    pub windows: Vec<WindowDto>,
    pub focused_window: Option<u32>,
    pub focused_monitor: Option<String>,
    pub frontmost_app: Option<FrontmostAppDto>,
    /// `""` outside any submap.
    #[serde(default)]
    pub submap: String,
}

/// `query.monitors` data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueryMonitorsDto {
    pub ready: bool,
    pub seq: u64,
    pub monitors: Vec<MonitorDto>,
}

/// `query.workspaces` data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryWorkspacesDto {
    pub ready: bool,
    pub seq: u64,
    pub workspaces: Vec<WorkspaceDto>,
}

/// `query.windows` data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueryWindowsDto {
    pub ready: bool,
    pub seq: u64,
    pub windows: Vec<WindowDto>,
}

/// `query.focused` data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueryFocusedDto {
    pub ready: bool,
    pub seq: u64,
    pub window: Option<WindowDto>,
    pub monitor: Option<String>,
    pub workspace: Option<String>,
    pub frontmost_app: Option<FrontmostAppDto>,
    #[serde(default)]
    pub submap: String,
}

/// Which frame a reservation's insets are measured from (§5.4).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReserveAnchor {
    /// Inside the OS visible frame, on top of the menu bar and Dock.
    #[default]
    Visible,
    /// From the display edge, ignoring the menu bar and Dock.
    Bounds,
}

/// One entry of `reserve.set`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReserveEntryDto {
    /// Display UUID, or `"*"` for every monitor.
    pub monitor: String,
    #[serde(default)]
    pub anchor: ReserveAnchor,
    pub insets: InsetsDto,
}

/// One holder of a reservation, as `query.reserves` reports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReserveOwnerDto {
    pub client_id: u64,
    /// Peer PID from `LOCAL_PEERPID`, when known.
    pub pid: Option<i32>,
    /// The `client` name from `hello`, when sent.
    pub client: Option<String>,
    pub key: String,
    pub entries: Vec<ReserveEntryDto>,
}

/// `query.reserves` data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueryReservesDto {
    pub reserves: Vec<ReserveOwnerDto>,
}

/// What a waited `dispatch` did to the layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchEffect {
    None,
    Focus,
    Relayout,
    Switched,
    /// Focus moved and the camera of a scrolling workspace moved with it.
    FocusAndRelayout,
}

/// `dispatch` data: `{"queued": true}` without `wait`, or
/// `{"effect": .., "seq": ..}` once the core finished the batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DispatchResult {
    Completed { effect: DispatchEffect, seq: u64 },
    Queued { queued: bool },
}

impl DispatchResult {
    pub fn queued() -> Self {
        Self::Queued { queued: true }
    }
}

/// `subscribe` data. `state` is set only for `initial_state: true`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubscribeResponseDto {
    pub ready: bool,
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<StateDto>,
}

/// Decodes a response payload into its typed DTO.
pub fn decode_data<T: DeserializeOwned>(data: Value) -> Result<T, serde_json::Error> {
    serde_json::from_value(data)
}

fn empty_object() -> Value {
    Value::Object(serde_json::Map::new())
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[cfg(test)]
pub(crate) mod tests;
