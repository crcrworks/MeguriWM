//! `meguriwm msg`: talks to a running `meguriwm run` over its IPC socket
//! (`docs/design/ipc.md`) and prints what it answers as JSON.

use std::error::Error;
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::Duration;

use clap::{Args, Subcommand};
use meguri_ipc::{
    Client, ClientError, DispatchRequest, InsetsDto, Request, ReserveAnchor, ReserveClearRequest,
    ReserveEntryDto, ReserveSetRequest, SubscribeRequest, resolve_socket_path,
};
use serde_json::Value;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Name this client gives in `hello`, which `query.reserves` reports.
const CLIENT_NAME: &str = "meguriwm-msg";

#[derive(Args, Debug)]
pub struct MsgArgs {
    /// The socket, instead of $MEGURIWM_SOCKET or the per-user default.
    #[arg(long, value_name = "PATH")]
    pub socket: Option<PathBuf>,
    /// Print JSON on one line instead of indented.
    #[arg(long)]
    pub raw: bool,
    /// Give up when the server does not answer within this many
    /// milliseconds; 0 waits forever. `subscribe` and `reserve --hold` wait
    /// for events without a limit once set up.
    #[arg(long, value_name = "MS", default_value_t = 5000)]
    pub timeout_ms: u64,
    #[command(subcommand)]
    pub command: MsgCommand,
}

#[derive(Subcommand, Debug)]
pub enum MsgCommand {
    /// Print the server's handshake: protocol, instance, pid, readiness.
    Hello,
    /// Print the whole state: monitors, workspaces, windows, focus.
    State,
    /// Print the monitors.
    Monitors,
    /// Print the workspaces.
    Workspaces,
    /// Print the managed windows.
    Windows,
    /// Print the focused window, monitor and workspace.
    Focused,
    /// Print who reserves which edges.
    Reserves,
    /// Run a dispatcher, e.g. `dispatch focus --args '{"workspace":"2"}'`.
    Dispatch {
        /// The dispatcher: focus, window.focus_id, window.move, layout (a dwindle or
        /// scrolling message, `{"msg":"move +col"}`), set_scrolling_offset
        /// (`{"offset":-120}`), submap, ...
        name: String,
        /// Its arguments as a JSON object (default `{}`).
        #[arg(long, value_name = "JSON")]
        args: Option<String>,
        /// Answer once the core applied it, with its effect and seq.
        #[arg(long)]
        wait: bool,
    },
    /// Print events as they come, one JSON line each (the subscribe answer first).
    Subscribe {
        /// Event patterns: `*`, `<prefix>.*`, or exact names.
        #[arg(default_value = "*", value_name = "PATTERN")]
        events: Vec<String>,
        /// Include the full state in the first line.
        #[arg(long)]
        initial_state: bool,
        /// Stop after this many event batches.
        #[arg(long, value_name = "N")]
        count: Option<usize>,
    },
    /// Reserve display edges so tiles keep off them.
    ///
    /// The reservation lasts as long as the connection: without --hold it is gone
    /// as soon as this command exits (or --linger-ms after).
    Reserve {
        /// Name of the reservation; setting it again replaces it.
        #[arg(long)]
        key: String,
        /// Display UUID, or `*` for every display.
        #[arg(long, default_value = "*")]
        monitor: String,
        /// Measure from the visible frame (menu bar and Dock removed) or the display bounds.
        #[arg(long, default_value = "visible", value_parser = ["visible", "bounds"])]
        anchor: String,
        #[arg(long, default_value_t = 0.0)]
        top: f64,
        #[arg(long, default_value_t = 0.0)]
        right: f64,
        #[arg(long, default_value_t = 0.0)]
        bottom: f64,
        #[arg(long, default_value_t = 0.0)]
        left: f64,
        /// Keep the reservation this long after disconnecting (at most 3000).
        #[arg(long, value_name = "MS")]
        linger_ms: Option<u32>,
        /// Stay connected, keeping the reservation, until interrupted.
        #[arg(long)]
        hold: bool,
    },
    /// Clear reservations made on this command's own connection.
    ///
    /// Reservations belong to the IPC connection that set them, so this cannot
    /// clear one held by another process (such as `reserve --hold`); stop that
    /// process instead. Mostly useful from a client that keeps its connection.
    ClearReserve {
        /// Only the reservation under this key (default: every one on this connection).
        #[arg(long)]
        key: Option<String>,
    },
}

/// Runs `meguriwm msg` and returns the process exit code.
pub fn run(args: MsgArgs) -> i32 {
    let path = resolve_socket_path(args.socket.as_deref());
    let mut client = match Client::connect_at(&path) {
        Ok(client) => client,
        Err(e) => {
            eprintln!(
                "meguriwm msg: cannot connect to {}: {e} (is `meguriwm run` running?)",
                path.display()
            );
            return 1;
        }
    };
    let stdout = io::stdout();
    match execute(&mut client, &args, &mut stdout.lock()) {
        Ok(()) => 0,
        Err(e) if is_timeout(e.as_ref()) => {
            eprintln!(
                "meguriwm msg: no answer from {} within {} ms (--timeout-ms)",
                path.display(),
                args.timeout_ms
            );
            1
        }
        Err(e) => {
            eprintln!("meguriwm msg: {e}");
            1
        }
    }
}

/// `--timeout-ms` as a read timeout; `None` for 0.
fn read_timeout(ms: u64) -> Option<Duration> {
    (ms > 0).then(|| Duration::from_millis(ms))
}

/// Lets event waits block without a limit. macOS refuses the option with
/// `EINVAL` once the peer has closed; the next read then sees EOF anyway.
fn lift_timeout(client: &Client) {
    let _ = client.set_read_timeout(None);
}

/// What to tell the user about a reservation that ends with this command.
fn reserve_lifetime_note(hold: bool, linger_ms: Option<u32>) -> Option<&'static str> {
    (!hold && linger_ms.is_none()).then_some(
        "meguriwm msg: note: the reservation is released as soon as this command exits; \
         use --hold to keep it, or --linger-ms to keep it briefly after exit",
    )
}

/// Sends the handshake and then `args.command` over `client`, writing the
/// answers to `out`. A closed `out` (e.g. `| head`) ends it quietly.
pub fn execute(client: &mut Client, args: &MsgArgs, out: &mut impl Write) -> Result<()> {
    match run_command(client, args, out) {
        Err(e) if is_broken_pipe(e.as_ref()) => Ok(()),
        other => other,
    }
}

fn run_command(client: &mut Client, args: &MsgArgs, out: &mut impl Write) -> Result<()> {
    // Every request below is answered right away; only the event waits of
    // `subscribe` and `reserve --hold` lift the limit.
    client.set_read_timeout(read_timeout(args.timeout_ms))?;
    let hello = client.hello(CLIENT_NAME, env!("CARGO_PKG_VERSION"))?;
    let raw = args.raw;
    let data = match &args.command {
        MsgCommand::Hello => serde_json::to_value(&hello)?,
        MsgCommand::State => client.request(Request::QueryState)?,
        MsgCommand::Monitors => client.request(Request::QueryMonitors)?,
        MsgCommand::Workspaces => client.request(Request::QueryWorkspaces)?,
        MsgCommand::Windows => client.request(Request::QueryWindows)?,
        MsgCommand::Focused => client.request(Request::QueryFocused)?,
        MsgCommand::Reserves => client.request(Request::QueryReserves)?,
        MsgCommand::Dispatch { name, args, wait } => {
            client.request(Request::Dispatch(DispatchRequest {
                name: name.clone(),
                args: dispatch_args(args.as_deref())?,
                wait: *wait,
            }))?
        }
        MsgCommand::Subscribe {
            events,
            initial_state,
            count,
        } => return subscribe(client, events, *initial_state, *count, out),
        MsgCommand::Reserve {
            key,
            monitor,
            anchor,
            top,
            right,
            bottom,
            left,
            linger_ms,
            hold,
        } => {
            let request = ReserveSetRequest {
                key: key.clone(),
                linger_ms: linger_ms.unwrap_or(0),
                entries: vec![ReserveEntryDto {
                    monitor: monitor.clone(),
                    anchor: parse_anchor(anchor)?,
                    insets: InsetsDto {
                        top: *top,
                        right: *right,
                        bottom: *bottom,
                        left: *left,
                    },
                }],
            };
            request.validate()?;
            let data = client.request(Request::ReserveSet(request))?;
            print_value(out, &data, raw)?;
            if *hold {
                lift_timeout(client);
                return hold_connection(client);
            }
            if let Some(note) = reserve_lifetime_note(*hold, *linger_ms) {
                eprintln!("{note}");
            }
            return Ok(());
        }
        MsgCommand::ClearReserve { key } => {
            client.request(Request::ReserveClear(ReserveClearRequest {
                key: key.clone(),
            }))?
        }
    };
    print_value(out, &data, raw)
}

/// `--args`, which must be a JSON object; `{}` when absent.
fn dispatch_args(args: Option<&str>) -> Result<Value> {
    let Some(text) = args else {
        return Ok(Value::Object(Default::default()));
    };
    let value: Value =
        serde_json::from_str(text).map_err(|e| format!("--args is not JSON: {e}"))?;
    if !value.is_object() {
        return Err(format!("--args must be a JSON object, not {text}").into());
    }
    Ok(value)
}

fn parse_anchor(anchor: &str) -> Result<ReserveAnchor> {
    match anchor {
        "visible" => Ok(ReserveAnchor::Visible),
        "bounds" => Ok(ReserveAnchor::Bounds),
        other => Err(format!("--anchor must be visible or bounds, not {other:?}").into()),
    }
}

/// Prints the subscribe answer, then each event batch as it comes, one line
/// each and flushed, until `count` batches or the server closes.
fn subscribe(
    client: &mut Client,
    events: &[String],
    initial_state: bool,
    count: Option<usize>,
    out: &mut impl Write,
) -> Result<()> {
    let data = client.request(Request::Subscribe(SubscribeRequest {
        events: events.to_vec(),
        initial_state,
    }))?;
    print_value(out, &data, true)?;
    lift_timeout(client);
    let mut printed = 0;
    while count.is_none_or(|n| printed < n) {
        let batch = match client.read_event_batch() {
            Ok(batch) => batch,
            // The server stopping is the end of the stream, not a failure.
            Err(ClientError::Closed) if count.is_none() => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        print_value(out, &serde_json::to_value(&batch)?, true)?;
        printed += 1;
    }
    Ok(())
}

/// Keeps the connection, and with it the reservation, until the server closes
/// it; a signal ending the process releases it.
fn hold_connection(client: &mut Client) -> Result<()> {
    loop {
        match client.read_event_batch() {
            Ok(_) => {}
            Err(ClientError::Closed) => {
                return Err("server closed the connection; the reservation is gone".into());
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn print_value(out: &mut impl Write, value: &Value, raw: bool) -> Result<()> {
    if raw {
        serde_json::to_writer(&mut *out, value)?;
    } else {
        serde_json::to_writer_pretty(&mut *out, value)?;
    }
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(())
}

fn is_timeout(e: &(dyn Error + 'static)) -> bool {
    let io = match e.downcast_ref::<ClientError>() {
        Some(ClientError::Io(io)) => Some(io),
        _ => e.downcast_ref::<io::Error>(),
    };
    io.is_some_and(|io| {
        matches!(
            io.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        )
    })
}

fn is_broken_pipe(e: &(dyn Error + 'static)) -> bool {
    let kind = match e.downcast_ref::<io::Error>() {
        Some(io) => Some(io.kind()),
        None => e
            .downcast_ref::<serde_json::Error>()
            .and_then(serde_json::Error::io_error_kind),
    };
    kind == Some(io::ErrorKind::BrokenPipe)
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::thread;

    use clap::Parser;
    use meguri_ipc::{
        DispatchEffect, DispatchResult, ErrorCode, EventBatch, EventItem, HelloResponse,
        RequestEnvelope, ResponseEnvelope, encode_line, parse_request,
    };
    use serde_json::json;

    use super::*;

    #[derive(Parser, Debug)]
    struct TestCli {
        #[command(flatten)]
        msg: MsgArgs,
    }

    fn parse(argv: &[&str]) -> MsgArgs {
        TestCli::try_parse_from(std::iter::once("msg").chain(argv.iter().copied()))
            .unwrap()
            .msg
    }

    fn hello_response() -> HelloResponse {
        HelloResponse {
            protocol: 1,
            instance: "inst".into(),
            meguriwm_version: "0.1.0".into(),
            pid: 7,
            ready: true,
            capabilities: vec!["query".into()],
        }
    }

    fn ok(req: &RequestEnvelope, data: Value) -> Vec<u8> {
        encode_line(&ResponseEnvelope::success(req.id.clone(), data)).unwrap()
    }

    fn batch(seq: u64) -> Vec<u8> {
        let item = EventItem {
            seq,
            event: "workspace.active".into(),
            data: json!({"workspace": "2", "monitor": "M"}),
        };
        encode_line(&EventBatch::new(vec![item]).unwrap()).unwrap()
    }

    /// A fake server on the other end of `stream`: answers `hello` itself and
    /// hands every other request to `script`, writing back what it returns.
    /// Returns the requests it saw.
    fn spawn_server<F>(stream: UnixStream, mut script: F) -> thread::JoinHandle<Vec<Request>>
    where
        F: FnMut(&RequestEnvelope) -> Vec<Vec<u8>> + Send + 'static,
    {
        thread::spawn(move || {
            let mut writer = stream.try_clone().unwrap();
            let mut seen = Vec::new();
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                let req = parse_request(&line).unwrap();
                let lines = match &req.request {
                    Request::Hello(hello) => {
                        assert_eq!(hello.client.as_deref(), Some(CLIENT_NAME));
                        vec![ok(&req, serde_json::to_value(hello_response()).unwrap())]
                    }
                    _ => script(&req),
                };
                seen.push(req.request);
                for out in lines {
                    if writer.write_all(&out).is_err() {
                        return seen;
                    }
                }
            }
            seen
        })
    }

    /// Runs `argv` against a fake server; returns the result, what was
    /// printed, and the requests the server saw.
    fn exec<F>(argv: &[&str], script: F) -> (Result<()>, String, Vec<Request>)
    where
        F: FnMut(&RequestEnvelope) -> Vec<Vec<u8>> + Send + 'static,
    {
        let args = parse(argv);
        let (ours, theirs) = UnixStream::pair().unwrap();
        let server = spawn_server(theirs, script);
        let mut client = Client::from_stream(ours);
        let mut out = Vec::new();
        let result = execute(&mut client, &args, &mut out);
        drop(client);
        let seen = server.join().unwrap();
        (result, String::from_utf8(out).unwrap(), seen)
    }

    #[test]
    fn state_prints_pretty_json() {
        let state = json!({"ready": true, "seq": 3, "monitors": [{"uuid": "U"}]});
        let reply = state.clone();
        let (result, out, seen) = exec(&["state"], move |req| vec![ok(req, reply.clone())]);
        result.unwrap();
        assert!(matches!(seen[..], [Request::Hello(_), Request::QueryState]));
        assert!(out.lines().count() > 1, "{out}");
        assert_eq!(serde_json::from_str::<Value>(&out).unwrap(), state);
    }

    #[test]
    fn raw_prints_one_line() {
        let (result, out, _) = exec(&["--raw", "hello"], |_| unreachable!());
        result.unwrap();
        assert_eq!(out.lines().count(), 1, "{out}");
        assert!(out.ends_with('\n'));
        let printed: HelloResponse = serde_json::from_str(&out).unwrap();
        assert_eq!(printed, hello_response());
    }

    #[test]
    fn queries_use_their_ops() {
        for (argv, op) in [
            ("monitors", "query.monitors"),
            ("workspaces", "query.workspaces"),
            ("windows", "query.windows"),
            ("focused", "query.focused"),
            ("reserves", "query.reserves"),
        ] {
            let (result, out, seen) = exec(&[argv], |req| vec![ok(req, json!({"ready": true}))]);
            result.unwrap();
            assert_eq!(seen[1].op(), op);
            assert_eq!(
                serde_json::from_str::<Value>(&out).unwrap(),
                json!({"ready": true})
            );
        }
    }

    #[test]
    fn dispatch_sends_name_args_and_wait() {
        let (result, out, seen) = exec(
            &[
                "--raw",
                "dispatch",
                "focus",
                "--args",
                r#"{"workspace":"2"}"#,
                "--wait",
            ],
            |req| {
                let done = DispatchResult::Completed {
                    effect: DispatchEffect::Switched,
                    seq: 12,
                };
                vec![batch(11), ok(req, serde_json::to_value(done).unwrap())]
            },
        );
        result.unwrap();
        let Request::Dispatch(dispatch) = &seen[1] else {
            panic!("{seen:?}")
        };
        assert_eq!(dispatch.name, "focus");
        assert_eq!(dispatch.args, json!({"workspace": "2"}));
        assert!(dispatch.wait);
        assert_eq!(out, "{\"effect\":\"switched\",\"seq\":12}\n");
    }

    #[test]
    fn dispatch_args_default_to_an_empty_object() {
        let (result, _, seen) = exec(&["dispatch", "reload_config"], |req| {
            vec![ok(req, json!({"queued": true}))]
        });
        result.unwrap();
        let Request::Dispatch(dispatch) = &seen[1] else {
            panic!("{seen:?}")
        };
        assert_eq!(dispatch.args, json!({}));
        assert!(!dispatch.wait);
    }

    #[test]
    fn dispatch_rejects_args_that_are_not_an_object() {
        for bad in ["{nope", "[1]"] {
            let (result, out, seen) =
                exec(&["dispatch", "focus", "--args", bad], |_| unreachable!());
            assert!(result.is_err());
            assert!(out.is_empty());
            assert_eq!(seen.len(), 1, "only hello is sent");
        }
    }

    #[test]
    fn subscribe_count_stops_after_that_many_batches() {
        let (result, out, seen) = exec(
            &[
                "subscribe",
                "workspace.*",
                "--initial-state",
                "--count",
                "1",
            ],
            |req| {
                vec![
                    ok(req, json!({"ready": true, "seq": 10, "state": {"seq": 10}})),
                    batch(11),
                    batch(12),
                ]
            },
        );
        result.unwrap();
        let Request::Subscribe(sub) = &seen[1] else {
            panic!("{seen:?}")
        };
        assert_eq!(sub.events, ["workspace.*"]);
        assert!(sub.initial_state);
        let lines: Vec<Value> = out
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2, "{out}");
        assert_eq!(lines[0]["seq"], 10);
        assert_eq!(lines[1]["seq_from"], 11);
        assert_eq!(lines[1]["events"][0]["event"], "workspace.active");
    }

    #[test]
    fn subscribe_without_count_ends_when_the_server_closes() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let mut writer = theirs.try_clone().unwrap();
            let mut lines = BufReader::new(theirs).lines();
            for _ in 0..2 {
                let req = parse_request(&lines.next().unwrap().unwrap()).unwrap();
                let data = match req.request {
                    Request::Hello(_) => serde_json::to_value(hello_response()).unwrap(),
                    _ => json!({"ready": true, "seq": 1}),
                };
                writer.write_all(&ok(&req, data)).unwrap();
            }
            writer.write_all(&batch(2)).unwrap();
            // Dropping both halves closes the connection.
        });
        let mut client = Client::from_stream(ours);
        let mut out = Vec::new();
        execute(&mut client, &parse(&["subscribe"]), &mut out).unwrap();
        server.join().unwrap();
        assert_eq!(String::from_utf8(out).unwrap().lines().count(), 2);
    }

    #[test]
    fn reserve_sends_one_entry() {
        let (result, out, seen) = exec(
            &[
                "reserve",
                "--key",
                "bar",
                "--monitor",
                "U-1",
                "--anchor",
                "bounds",
                "--top",
                "44",
                "--left",
                "2.5",
                "--linger-ms",
                "500",
            ],
            |req| vec![ok(req, json!({}))],
        );
        result.unwrap();
        assert_eq!(out.trim(), "{}");
        let Request::ReserveSet(set) = &seen[1] else {
            panic!("{seen:?}")
        };
        assert_eq!(set.key, "bar");
        assert_eq!(set.linger_ms, 500);
        assert_eq!(
            set.entries,
            [ReserveEntryDto {
                monitor: "U-1".into(),
                anchor: ReserveAnchor::Bounds,
                insets: InsetsDto {
                    top: 44.0,
                    right: 0.0,
                    bottom: 0.0,
                    left: 2.5,
                },
            }]
        );
    }

    #[test]
    fn reserve_hold_lasts_until_the_server_closes() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let mut writer = theirs.try_clone().unwrap();
            let mut lines = BufReader::new(theirs).lines();
            for _ in 0..2 {
                let req = parse_request(&lines.next().unwrap().unwrap()).unwrap();
                let data = match req.request {
                    Request::Hello(_) => serde_json::to_value(hello_response()).unwrap(),
                    _ => json!({}),
                };
                writer.write_all(&ok(&req, data)).unwrap();
            }
        });
        let mut client = Client::from_stream(ours);
        let mut out = Vec::new();
        let args = parse(&["reserve", "--key", "k", "--top", "10", "--hold"]);
        let err = execute(&mut client, &args, &mut out).unwrap_err();
        server.join().unwrap();
        assert!(err.to_string().contains("reservation is gone"), "{err}");
        assert_eq!(String::from_utf8(out).unwrap().trim(), "{}");
    }

    #[test]
    fn reserve_rejects_negative_insets_before_sending() {
        let (result, _, seen) = exec(&["reserve", "--key", "k", "--top=-1"], |_| unreachable!());
        assert!(result.is_err());
        assert_eq!(seen.len(), 1);
    }

    #[test]
    fn clear_reserve_sends_the_key() {
        let (result, _, seen) = exec(&["clear-reserve", "--key", "bar"], |req| {
            vec![ok(req, json!({}))]
        });
        result.unwrap();
        assert_eq!(
            seen[1],
            Request::ReserveClear(ReserveClearRequest {
                key: Some("bar".into())
            })
        );
    }

    #[test]
    fn server_errors_fail_the_command() {
        let (result, out, _) = exec(
            &["dispatch", "submap", "--args", r#"{"name":"x"}"#],
            |req| {
                vec![
                    encode_line(&ResponseEnvelope::failure(
                        Some(req.id.clone()),
                        ErrorCode::NotFound,
                        "no submap x",
                    ))
                    .unwrap(),
                ]
            },
        );
        let err = result.unwrap_err();
        assert!(err.to_string().contains("not_found"), "{err}");
        assert!(out.is_empty());
    }

    #[test]
    fn closed_output_is_not_an_error() {
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let (ours, theirs) = UnixStream::pair().unwrap();
        let server = spawn_server(theirs, |req| vec![ok(req, json!({"seq": 1}))]);
        let mut client = Client::from_stream(ours);
        execute(&mut client, &parse(&["state"]), &mut Closed).unwrap();
        drop(client);
        server.join().unwrap();
    }

    fn socket_path(name: &str) -> PathBuf {
        PathBuf::from(format!("/tmp/mgmsg-{}-{name}.sock", std::process::id()))
    }

    #[test]
    fn run_exits_1_without_a_server() {
        let path = socket_path("none");
        let _ = std::fs::remove_file(&path);
        let args = parse(&["--socket", path.to_str().unwrap(), "state"]);
        assert_eq!(run(args), 1);
    }

    #[test]
    fn run_exits_0_and_1_over_a_real_socket() {
        let path = socket_path("real");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            for reply_ok in [true, false] {
                let (stream, _) = listener.accept().unwrap();
                spawn_server(stream, move |req| {
                    vec![if reply_ok {
                        ok(req, json!({"ready": true}))
                    } else {
                        encode_line(&ResponseEnvelope::failure(
                            Some(req.id.clone()),
                            ErrorCode::Unavailable,
                            "nope",
                        ))
                        .unwrap()
                    }]
                })
                .join()
                .unwrap();
            }
        });
        let socket = path.to_str().unwrap();
        assert_eq!(run(parse(&["--socket", socket, "--raw", "state"])), 0);
        assert_eq!(run(parse(&["--socket", socket, "focused"])), 1);
        server.join().unwrap();
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn clap_defaults() {
        TestCli::command_for_tests().debug_assert();

        let args = parse(&["subscribe"]);
        assert!(args.socket.is_none() && !args.raw);
        assert_eq!(args.timeout_ms, 5000);
        let MsgCommand::Subscribe {
            events,
            initial_state,
            count,
        } = args.command
        else {
            panic!()
        };
        assert_eq!(events, ["*"]);
        assert!(!initial_state);
        assert_eq!(count, None);

        let args = parse(&["--socket", "/tmp/s", "reserve", "--key", "k"]);
        assert_eq!(args.socket.as_deref(), Some(std::path::Path::new("/tmp/s")));
        let MsgCommand::Reserve {
            key,
            monitor,
            anchor,
            top,
            right,
            bottom,
            left,
            linger_ms,
            hold,
        } = args.command
        else {
            panic!()
        };
        assert_eq!(
            (key.as_str(), monitor.as_str(), anchor.as_str()),
            ("k", "*", "visible")
        );
        assert_eq!((top, right, bottom, left), (0.0, 0.0, 0.0, 0.0));
        assert_eq!((linger_ms, hold), (None, false));

        let args = parse(&["clear-reserve"]);
        assert!(matches!(
            args.command,
            MsgCommand::ClearReserve { key: None }
        ));
        let args = parse(&["dispatch", "window.focus_id", "--args", r#"{"id":5}"#]);
        assert!(matches!(
            args.command,
            MsgCommand::Dispatch { ref name, args: Some(_), wait: false } if name == "window.focus_id"
        ));
    }

    #[test]
    fn timeout_ms_zero_disables_the_limit() {
        assert_eq!(read_timeout(0), None);
        assert_eq!(read_timeout(250), Some(Duration::from_millis(250)));
        assert_eq!(parse(&["--timeout-ms", "0", "state"]).timeout_ms, 0);
    }

    #[test]
    fn one_shot_commands_time_out() {
        // The server answers hello and then never answers `state`.
        let (ours, theirs) = UnixStream::pair().unwrap();
        let server = spawn_server(theirs, |_| vec![]);
        let mut client = Client::from_stream(ours);
        let args = parse(&["--timeout-ms", "50", "state"]);
        let started = std::time::Instant::now();
        let err = execute(&mut client, &args, &mut Vec::new()).unwrap_err();
        assert!(is_timeout(err.as_ref()), "{err}");
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn subscribe_waits_for_events_past_the_timeout() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let mut writer = theirs.try_clone().unwrap();
            let mut lines = BufReader::new(theirs).lines();
            for _ in 0..2 {
                let req = parse_request(&lines.next().unwrap().unwrap()).unwrap();
                let data = match req.request {
                    Request::Hello(_) => serde_json::to_value(hello_response()).unwrap(),
                    _ => json!({"ready": true, "seq": 1}),
                };
                writer.write_all(&ok(&req, data)).unwrap();
            }
            thread::sleep(std::time::Duration::from_millis(150));
            writer.write_all(&batch(2)).unwrap();
        });
        let mut client = Client::from_stream(ours);
        let mut out = Vec::new();
        let args = parse(&["--timeout-ms", "30", "subscribe", "--count", "1"]);
        execute(&mut client, &args, &mut out).unwrap();
        server.join().unwrap();
        assert_eq!(String::from_utf8(out).unwrap().lines().count(), 2);
    }

    #[test]
    fn reserve_without_hold_or_linger_warns_it_ends_on_exit() {
        let note = reserve_lifetime_note(false, None).unwrap();
        assert!(
            note.contains("--hold") && note.contains("--linger-ms"),
            "{note}"
        );
        assert_eq!(reserve_lifetime_note(true, None), None);
        assert_eq!(reserve_lifetime_note(false, Some(500)), None);
        assert_eq!(reserve_lifetime_note(false, Some(0)), None);
    }

    #[test]
    fn clear_reserve_help_says_it_is_per_connection() {
        let mut cmd = TestCli::command_for_tests();
        let help = cmd
            .find_subcommand_mut("clear-reserve")
            .unwrap()
            .render_long_help()
            .to_string();
        assert!(help.contains("own connection"), "{help}");
    }

    #[test]
    fn clap_rejects_bad_input() {
        for argv in [
            &["reserve"][..],
            &["reserve", "--key", "k", "--anchor", "middle"],
            &["subscribe", "--count", "x"],
            &["dispatch"],
            &["nope"],
        ] {
            let full = std::iter::once("msg").chain(argv.iter().copied());
            assert!(TestCli::try_parse_from(full).is_err(), "{argv:?}");
        }
    }

    impl TestCli {
        fn command_for_tests() -> clap::Command {
            <Self as clap::CommandFactory>::command()
        }
    }
}
