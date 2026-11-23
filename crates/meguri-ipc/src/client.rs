//! Blocking client over a `UnixStream`.
//!
//! One request is in flight at a time. Event batches the server pushes while
//! a response is pending are queued and handed out later by
//! [`Client::read_event_batch`], so no event is lost or reordered.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::framing::{EncodeError, FrameError, LineBuffer, encode_line};
use crate::path::{PathError, resolve_socket_path, validate_sun_path};
use crate::protocol::{
    DispatchRequest, DispatchResult, ErrorBody, EventBatch, HelloRequest, HelloResponse,
    PROTOCOL_VERSION, QueryFocusedDto, QueryMonitorsDto, QueryReservesDto, QueryWindowsDto,
    QueryWorkspacesDto, Request, RequestEnvelope, RequestId, ReserveClearRequest, ReserveEntryDto,
    ReserveSetRequest, ServerMessage, StateDto, SubscribeRequest, SubscribeResponseDto,
    UnsubscribeRequest, is_core_event,
};

/// Everything a client call can fail with.
#[derive(Debug)]
pub enum ClientError {
    Path(PathError),
    Io(io::Error),
    Frame(FrameError),
    Encode(EncodeError),
    /// A server line or payload did not decode.
    Decode(serde_json::Error),
    /// The server answered with an error.
    Server(ErrorBody),
    /// The server broke the protocol, e.g. answered a different `id`.
    Protocol(String),
    /// The server closed the connection.
    Closed,
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Path(err) => err.fmt(f),
            Self::Io(err) => write!(f, "socket: {err}"),
            Self::Frame(err) => write!(f, "framing: {err}"),
            Self::Encode(err) => err.fmt(f),
            Self::Decode(err) => write!(f, "decode: {err}"),
            Self::Server(err) => write!(f, "server: {err}"),
            Self::Protocol(msg) => write!(f, "protocol: {msg}"),
            Self::Closed => f.write_str("server closed the connection"),
        }
    }
}

impl std::error::Error for ClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Path(err) => Some(err),
            Self::Io(err) => Some(err),
            Self::Frame(err) => Some(err),
            Self::Encode(err) => Some(err),
            Self::Decode(err) => Some(err),
            Self::Server(err) => Some(err),
            Self::Protocol(_) | Self::Closed => None,
        }
    }
}

impl From<PathError> for ClientError {
    fn from(err: PathError) -> Self {
        Self::Path(err)
    }
}

impl From<io::Error> for ClientError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<FrameError> for ClientError {
    fn from(err: FrameError) -> Self {
        Self::Frame(err)
    }
}

impl From<EncodeError> for ClientError {
    fn from(err: EncodeError) -> Self {
        Self::Encode(err)
    }
}

impl From<serde_json::Error> for ClientError {
    fn from(err: serde_json::Error) -> Self {
        Self::Decode(err)
    }
}

impl From<ErrorBody> for ClientError {
    fn from(err: ErrorBody) -> Self {
        Self::Server(err)
    }
}

/// A synchronous connection to the MeguriWM IPC server.
#[derive(Debug)]
pub struct Client {
    stream: UnixStream,
    reader: LineBuffer,
    next_id: i64,
    events: VecDeque<EventBatch>,
}

impl Client {
    /// Connects to the socket [`resolve_socket_path`] picks without an
    /// explicit path (`MEGURIWM_SOCKET`, then the per-user default).
    pub fn connect() -> Result<Self, ClientError> {
        Self::connect_at(&resolve_socket_path(None))
    }

    pub fn connect_at(path: &Path) -> Result<Self, ClientError> {
        validate_sun_path(path)?;
        Ok(Self::from_stream(UnixStream::connect(path)?))
    }

    /// Wraps an already connected stream, e.g. one half of
    /// `UnixStream::pair`. The stream must be in blocking mode.
    pub fn from_stream(stream: UnixStream) -> Self {
        Self {
            stream,
            reader: LineBuffer::new(),
            next_id: 1,
            events: VecDeque::new(),
        }
    }

    /// Bounds how long a call blocks on the server; a timeout surfaces as
    /// [`ClientError::Io`] with `WouldBlock`/`TimedOut`.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.stream.set_read_timeout(timeout)
    }

    pub fn stream(&self) -> &UnixStream {
        &self.stream
    }

    /// Sends `request` and waits for its response, queueing event batches
    /// that arrive first. Returns the raw `data` (`null` when absent).
    pub fn request(&mut self, request: Request) -> Result<Value, ClientError> {
        let current = self.next_id;
        let id = RequestId::Int(current);
        self.next_id += 1;
        let line = encode_line(&RequestEnvelope {
            id: id.clone(),
            request,
        })?;
        self.stream.write_all(&line)?;
        loop {
            match self.read_message()? {
                ServerMessage::Events(batch) => self.events.push_back(batch),
                ServerMessage::Response(response) => {
                    return match &response.id {
                        Some(got) if *got == id => Ok(response.into_result()?),
                        // The late answer to an earlier request this client
                        // gave up on (a read timeout); ours is still coming.
                        Some(RequestId::Int(got)) if *got < current => continue,
                        // A line the server could not attribute; with one
                        // request in flight it can only be ours.
                        None if !response.ok => Ok(response.into_result()?),
                        got => Err(ClientError::Protocol(format!(
                            "expected response {id}, got {}",
                            got.as_ref().map_or("null".into(), ToString::to_string)
                        ))),
                    };
                }
            }
        }
    }

    /// [`request`](Self::request) decoded into `T`.
    pub fn call<T: DeserializeOwned>(&mut self, request: Request) -> Result<T, ClientError> {
        Ok(serde_json::from_value(self.request(request)?)?)
    }

    /// Handshake; send it first. `client`/`version` identify this program in
    /// diagnostics such as `query.reserves`.
    pub fn hello(&mut self, client: &str, version: &str) -> Result<HelloResponse, ClientError> {
        self.call(Request::Hello(HelloRequest {
            protocol: PROTOCOL_VERSION,
            client: Some(client.to_owned()),
            version: Some(version.to_owned()),
        }))
    }

    pub fn query_state(&mut self) -> Result<StateDto, ClientError> {
        self.call(Request::QueryState)
    }

    pub fn query_monitors(&mut self) -> Result<QueryMonitorsDto, ClientError> {
        self.call(Request::QueryMonitors)
    }

    pub fn query_workspaces(&mut self) -> Result<QueryWorkspacesDto, ClientError> {
        self.call(Request::QueryWorkspaces)
    }

    pub fn query_windows(&mut self) -> Result<QueryWindowsDto, ClientError> {
        self.call(Request::QueryWindows)
    }

    pub fn query_focused(&mut self) -> Result<QueryFocusedDto, ClientError> {
        self.call(Request::QueryFocused)
    }

    pub fn query_reserves(&mut self) -> Result<QueryReservesDto, ClientError> {
        self.call(Request::QueryReserves)
    }

    /// Runs dispatcher `name`. With `wait`, returns once the core applied it.
    pub fn dispatch(
        &mut self,
        name: &str,
        args: Value,
        wait: bool,
    ) -> Result<DispatchResult, ClientError> {
        self.call(Request::Dispatch(DispatchRequest {
            name: name.to_owned(),
            args,
            wait,
        }))
    }

    /// Adds event patterns. With `initial_state`, the response carries the
    /// full state, and every batch read afterwards is newer than it: queued
    /// events up to the response's `seq` are already in that state and are
    /// dropped.
    pub fn subscribe<S: AsRef<str>>(
        &mut self,
        events: &[S],
        initial_state: bool,
    ) -> Result<SubscribeResponseDto, ClientError> {
        let response: SubscribeResponseDto = self.call(Request::Subscribe(SubscribeRequest {
            events: events.iter().map(|e| e.as_ref().to_owned()).collect(),
            initial_state,
        }))?;
        if initial_state {
            self.drop_queued_through(response.seq);
        }
        Ok(response)
    }

    /// Forgets queued core events with `seq <= seq`, keeping the newer part
    /// of a batch that straddles it. Non-core events (§6) stay: the state
    /// does not cover them.
    fn drop_queued_through(&mut self, seq: u64) {
        self.events.retain_mut(|batch| {
            if batch.seq_from <= seq {
                batch
                    .events
                    .retain(|item| item.seq > seq || !is_core_event(&item.event));
                match (batch.events.first(), batch.events.last()) {
                    (Some(first), Some(last)) => {
                        batch.seq_from = first.seq;
                        batch.seq_to = last.seq;
                    }
                    _ => return false,
                }
            }
            true
        });
    }

    /// Removes the given patterns, or all of them with `None`.
    pub fn unsubscribe(&mut self, events: Option<&[&str]>) -> Result<(), ClientError> {
        self.request(Request::Unsubscribe(UnsubscribeRequest {
            events: events.map(|e| e.iter().map(|&s| s.to_owned()).collect()),
        }))?;
        Ok(())
    }

    /// Replaces this connection's reservation under `key`.
    pub fn reserve_set(
        &mut self,
        key: &str,
        linger_ms: u32,
        entries: Vec<ReserveEntryDto>,
    ) -> Result<(), ClientError> {
        self.request(Request::ReserveSet(ReserveSetRequest {
            key: key.to_owned(),
            linger_ms,
            entries,
        }))?;
        Ok(())
    }

    /// Clears the reservation under `key`, or every one with `None`.
    pub fn reserve_clear(&mut self, key: Option<&str>) -> Result<(), ClientError> {
        self.request(Request::ReserveClear(ReserveClearRequest {
            key: key.map(str::to_owned),
        }))?;
        Ok(())
    }

    /// The next event batch: a queued one if any, otherwise blocks on the
    /// socket. A response here means the server answered nothing we asked.
    pub fn read_event_batch(&mut self) -> Result<EventBatch, ClientError> {
        if let Some(batch) = self.events.pop_front() {
            return Ok(batch);
        }
        match self.read_message()? {
            ServerMessage::Events(batch) => Ok(batch),
            ServerMessage::Response(response) => Err(ClientError::Protocol(format!(
                "unsolicited response {}",
                response
                    .id
                    .as_ref()
                    .map_or("null".into(), ToString::to_string)
            ))),
        }
    }

    /// Batches already received and waiting for [`read_event_batch`](Self::read_event_batch).
    pub fn queued_event_batches(&self) -> usize {
        self.events.len()
    }

    fn read_message(&mut self) -> Result<ServerMessage, ClientError> {
        loop {
            if let Some(line) = self.reader.next_line()? {
                return Ok(serde_json::from_str(line)?);
            }
            if self.reader.read_from(&mut self.stream)? == 0 {
                return Err(ClientError::Closed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::thread;

    use serde_json::json;

    use super::*;
    use crate::framing::encode_line;
    use crate::protocol::tests::{sample_state, sample_window};
    use crate::protocol::{
        ErrorCode, Event, EventItem, InsetsDto, ReserveAnchor, ResponseEnvelope, SubmapEvent,
        WindowActiveEvent, WorkspaceActiveEvent, parse_request,
    };

    /// Runs `script` as a fake server on the other end of a socket pair. It
    /// gets each parsed request and returns the lines to write back.
    fn serve<F>(mut script: F) -> (Client, thread::JoinHandle<()>)
    where
        F: FnMut(RequestEnvelope) -> Vec<Vec<u8>> + Send + 'static,
    {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let handle = thread::spawn(move || {
            let mut writer = theirs.try_clone().unwrap();
            for line in BufReader::new(theirs).lines() {
                let request = parse_request(&line.unwrap()).unwrap();
                for out in script(request) {
                    writer.write_all(&out).unwrap();
                }
            }
        });
        (Client::from_stream(ours), handle)
    }

    fn ok<T: serde::Serialize>(id: &RequestId, data: &T) -> Vec<u8> {
        encode_line(&ResponseEnvelope::success_with(id.clone(), data).unwrap()).unwrap()
    }

    fn batch(seq: u64, event: Event) -> Vec<u8> {
        let item = EventItem::new(seq, &event).unwrap();
        encode_line(&EventBatch::new(vec![item]).unwrap()).unwrap()
    }

    fn workspace_active(seq: u64, ws: &str) -> Vec<u8> {
        batch(
            seq,
            Event::WorkspaceActive(WorkspaceActiveEvent {
                workspace: ws.into(),
                monitor: "M".into(),
            }),
        )
    }

    #[test]
    fn round_trip_with_interleaved_events() {
        let (mut client, server) = serve(|req| match req.request {
            Request::Hello(hello) => {
                assert_eq!(hello.protocol, PROTOCOL_VERSION);
                assert_eq!(hello.client.as_deref(), Some("test"));
                vec![ok(
                    &req.id,
                    &HelloResponse {
                        protocol: 1,
                        instance: "abc".into(),
                        meguriwm_version: "0.1.0".into(),
                        pid: 42,
                        ready: true,
                        capabilities: vec!["query".into()],
                    },
                )]
            }
            Request::Subscribe(sub) => {
                assert!(sub.initial_state);
                vec![ok(
                    &req.id,
                    &SubscribeResponseDto {
                        ready: true,
                        seq: 10,
                        state: Some(sample_state()),
                    },
                )]
            }
            Request::Dispatch(dispatch) => {
                assert_eq!(dispatch.name, "focus");
                assert_eq!(dispatch.args, json!({"workspace": "2"}));
                assert!(dispatch.wait);
                // Events of the batch land before the waited response.
                vec![
                    workspace_active(11, "2"),
                    batch(
                        12,
                        Event::WindowActive(WindowActiveEvent {
                            window: Some(sample_window()),
                            reason: 0,
                        }),
                    ),
                    ok(
                        &req.id,
                        &DispatchResult::Completed {
                            effect: crate::protocol::DispatchEffect::Switched,
                            seq: 12,
                        },
                    ),
                ]
            }
            Request::QueryState => vec![workspace_active(13, "3"), ok(&req.id, &sample_state())],
            Request::ReserveSet(set) => {
                assert_eq!(set.key, "top-bar");
                assert_eq!(set.entries[0].anchor, ReserveAnchor::Visible);
                vec![ok(&req.id, &json!({}))]
            }
            Request::Unsubscribe(_) => vec![workspace_active(14, "4"), ok(&req.id, &json!({}))],
            other => panic!("unexpected {other:?}"),
        });

        let hello = client.hello("test", "0.0.1").unwrap();
        assert_eq!(hello.pid, 42);

        let sub = client
            .subscribe(&["workspace.*", "window.active"], true)
            .unwrap();
        assert_eq!(sub.seq, 10);
        assert_eq!(sub.state, Some(sample_state()));

        let result = client
            .dispatch("focus", json!({"workspace": "2"}), true)
            .unwrap();
        assert_eq!(
            result,
            DispatchResult::Completed {
                effect: crate::protocol::DispatchEffect::Switched,
                seq: 12
            }
        );
        assert_eq!(client.queued_event_batches(), 2);

        assert_eq!(client.query_state().unwrap(), sample_state());
        client
            .reserve_set(
                "top-bar",
                500,
                vec![ReserveEntryDto {
                    monitor: "*".into(),
                    anchor: ReserveAnchor::Visible,
                    insets: InsetsDto {
                        top: 36.0,
                        ..Default::default()
                    },
                }],
            )
            .unwrap();
        client.unsubscribe(None).unwrap();

        let seqs: Vec<u64> = (0..4)
            .map(|_| client.read_event_batch().unwrap().seq_from)
            .collect();
        assert_eq!(seqs, [11, 12, 13, 14]);
        assert_eq!(client.queued_event_batches(), 0);

        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn read_event_batch_blocks_for_pushed_events() {
        let (mut client, server) = serve(|req| {
            vec![
                ok(
                    &req.id,
                    &SubscribeResponseDto {
                        ready: true,
                        seq: 1,
                        state: None,
                    },
                ),
                workspace_active(2, "5"),
            ]
        });
        client.subscribe(&["*"], false).unwrap();
        let batch = client.read_event_batch().unwrap();
        assert_eq!(batch.seq_from, 2);
        assert_eq!(
            batch.events[0].decode().unwrap(),
            Some(Event::WorkspaceActive(WorkspaceActiveEvent {
                workspace: "5".into(),
                monitor: "M".into(),
            }))
        );
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn server_errors_surface_with_their_code() {
        let (mut client, server) = serve(|req| {
            vec![
                encode_line(&ResponseEnvelope::failure(
                    Some(req.id),
                    ErrorCode::NotFound,
                    "no submap nope",
                ))
                .unwrap(),
            ]
        });
        let err = client
            .dispatch("submap", json!({"name": "nope"}), false)
            .unwrap_err();
        assert!(
            matches!(&err, ClientError::Server(body) if body.code == ErrorCode::NotFound),
            "{err}"
        );
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn mismatched_response_id_is_a_protocol_error() {
        let (mut client, server) = serve(|_| vec![ok(&RequestId::Int(999), &json!({}))]);
        assert!(matches!(
            client.query_reserves(),
            Err(ClientError::Protocol(_))
        ));
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn late_answers_to_earlier_requests_are_skipped() {
        // Request 1 is answered only after request 2 was sent, as when the
        // client timed out on 1.
        let (mut client, server) = serve(|req| match req.id {
            RequestId::Int(1) => vec![],
            RequestId::Int(2) => vec![
                ok(&RequestId::Int(1), &json!({"stale": true})),
                ok(&req.id, &json!({"fresh": true})),
            ],
            ref other => panic!("unexpected id {other}"),
        });
        client
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        assert!(matches!(
            client.request(Request::QueryReserves),
            Err(ClientError::Io(_))
        ));
        client.set_read_timeout(None).unwrap();
        assert_eq!(
            client.request(Request::QueryReserves).unwrap(),
            json!({"fresh": true})
        );
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn initial_state_drops_queued_events_it_already_covers() {
        fn items(seqs: &[u64]) -> Vec<u8> {
            let event = Event::WorkspaceActive(WorkspaceActiveEvent {
                workspace: "1".into(),
                monitor: "M".into(),
            });
            let items = seqs
                .iter()
                .map(|&seq| EventItem::new(seq, &event).unwrap())
                .collect();
            encode_line(&EventBatch::new(items).unwrap()).unwrap()
        }
        // Not core state: kept although its seq is not newer.
        fn submap(seq: u64) -> Vec<u8> {
            batch(
                seq,
                Event::KeybindsSubmap(SubmapEvent {
                    name: "resize".into(),
                }),
            )
        }
        let (mut client, server) = serve(|req| match req.request {
            // Queued while waiting: 3..=4 is covered, 5..=7 straddles seq 6.
            Request::QueryState => vec![
                items(&[3, 4]),
                items(&[5, 6, 7]),
                items(&[6]),
                submap(6),
                ok(&req.id, &sample_state()),
            ],
            Request::Subscribe(_) => vec![ok(
                &req.id,
                &SubscribeResponseDto {
                    ready: true,
                    seq: 6,
                    state: Some(sample_state()),
                },
            )],
            other => panic!("unexpected {other:?}"),
        });
        client.query_state().unwrap();
        assert_eq!(client.queued_event_batches(), 4);
        client.subscribe(&["*"], true).unwrap();
        assert_eq!(client.queued_event_batches(), 2);
        let batch = client.read_event_batch().unwrap();
        assert_eq!((batch.seq_from, batch.seq_to), (7, 7));
        assert_eq!(batch.events.len(), 1);
        let batch = client.read_event_batch().unwrap();
        assert_eq!(batch.events[0].event, "keybinds.submap");
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn subscribe_without_initial_state_keeps_queued_events() {
        let (mut client, server) = serve(|req| match req.request {
            Request::QueryState => vec![workspace_active(3, "1"), ok(&req.id, &sample_state())],
            Request::Subscribe(_) => vec![ok(
                &req.id,
                &SubscribeResponseDto {
                    ready: true,
                    seq: 6,
                    state: None,
                },
            )],
            other => panic!("unexpected {other:?}"),
        });
        client.query_state().unwrap();
        client.subscribe(&["*"], false).unwrap();
        assert_eq!(client.queued_event_batches(), 1);
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn eof_is_reported_as_closed() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        drop(theirs);
        let mut client = Client::from_stream(ours);
        assert!(matches!(
            client.read_event_batch(),
            Err(ClientError::Closed)
        ));
    }

    #[test]
    fn requests_use_increasing_integer_ids() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let mut writer = theirs.try_clone().unwrap();
            let mut ids = Vec::new();
            for line in BufReader::new(theirs).lines() {
                let req = parse_request(&line.unwrap()).unwrap();
                ids.push(req.id.clone());
                writer.write_all(&ok(&req.id, &json!({}))).unwrap();
            }
            ids
        });
        let mut client = Client::from_stream(ours);
        client.reserve_clear(Some("k")).unwrap();
        client.reserve_clear(None).unwrap();
        drop(client);
        assert_eq!(
            server.join().unwrap(),
            [RequestId::Int(1), RequestId::Int(2)]
        );
    }

    #[test]
    fn connect_at_rejects_long_paths() {
        let long = std::path::PathBuf::from(format!("/{}", "a".repeat(200)));
        assert!(matches!(
            Client::connect_at(&long),
            Err(ClientError::Path(PathError::TooLong { .. }))
        ));
    }
}
