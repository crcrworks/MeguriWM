use serde_json::json;

use super::*;

const UUID: &str = "37D8832A-2D66-02CA-B9F7-8F30A301B230";

pub(crate) fn sample_monitor() -> MonitorDto {
    MonitorDto {
        uuid: UUID.into(),
        display_id: 1,
        index: 0,
        name: "Built-in Retina Display".into(),
        primary: true,
        bounds: RectDto {
            x: 0.0,
            y: 0.0,
            w: 1512.0,
            h: 982.0,
        },
        visible: RectDto {
            x: 0.0,
            y: 38.0,
            w: 1512.0,
            h: 944.0,
        },
        effective_visible: RectDto {
            x: 0.0,
            y: 70.0,
            w: 1512.0,
            h: 912.0,
        },
        os_reserved: InsetsDto {
            top: 38.0,
            ..Default::default()
        },
        ipc_reserved: InsetsDto {
            top: 70.0,
            ..Default::default()
        },
        clamped: false,
        scale: 2.0,
        current_space: 7,
        fullscreen_space: false,
        focused: true,
        shown: "1".into(),
        special: None,
        numbers: (1..=10).map(|n| n.to_string()).collect(),
    }
}

pub(crate) fn sample_workspace() -> WorkspaceDto {
    WorkspaceDto {
        id: "1".into(),
        kind: WorkspaceKind::Number,
        number: Some(1),
        name: "1".into(),
        monitor: Some(UUID.into()),
        shown: true,
        focused: true,
        window_count: 3,
        last_window: Some(421),
        tiled_layout: "dwindle".into(),
        group_count: 0,
    }
}

pub(crate) fn sample_window() -> WindowDto {
    WindowDto {
        id: 421,
        pid: 8842,
        class: "com.mitchellh.ghostty".into(),
        title: "nvim docs/design/ipc.md".into(),
        frame: RectDto {
            x: 8.0,
            y: 78.0,
            w: 744.0,
            h: 896.0,
        },
        workspace: "1".into(),
        monitor: UUID.into(),
        floating: false,
        pinned: false,
        mapped: true,
        offscreen: false,
        fullscreen: false,
        focused: true,
        layout: None,
        group: None,
    }
}

pub(crate) fn sample_app() -> FrontmostAppDto {
    FrontmostAppDto {
        pid: 8842,
        bundle_id: Some("com.mitchellh.ghostty".into()),
        name: "Ghostty".into(),
        managed: true,
    }
}

pub(crate) fn sample_state() -> StateDto {
    StateDto {
        ready: true,
        seq: 1042,
        monitors: vec![sample_monitor()],
        workspaces: vec![
            sample_workspace(),
            WorkspaceDto {
                id: "special:term".into(),
                kind: WorkspaceKind::Special,
                number: None,
                name: "term".into(),
                monitor: Some(UUID.into()),
                shown: false,
                focused: false,
                window_count: 0,
                last_window: None,
                tiled_layout: "dwindle".into(),
                group_count: 0,
            },
        ],
        windows: vec![sample_window()],
        focused_window: Some(421),
        focused_monitor: Some(UUID.into()),
        frontmost_app: Some(sample_app()),
        submap: String::new(),
    }
}

fn sample_entry() -> ReserveEntryDto {
    ReserveEntryDto {
        monitor: UUID.into(),
        anchor: ReserveAnchor::Visible,
        insets: InsetsDto {
            top: 36.0,
            ..Default::default()
        },
    }
}

/// Serializes, checks the JSON against `expected` when given, and
/// deserializes back to an equal value.
fn round_trip<T>(value: &T, expected: Option<Value>) -> Value
where
    T: Serialize + DeserializeOwned + PartialEq + fmt::Debug,
{
    let json = serde_json::to_value(value).unwrap();
    if let Some(expected) = expected {
        assert_eq!(json, expected);
    }
    let text = serde_json::to_string(value).unwrap();
    let back: T = serde_json::from_str(&text).unwrap();
    assert_eq!(&back, value);
    json
}

// --- requests ---------------------------------------------------------------

#[test]
fn request_ids_accept_integers_and_strings() {
    let int: RequestId = serde_json::from_str("7").unwrap();
    let neg: RequestId = serde_json::from_str("-3").unwrap();
    let text: RequestId = serde_json::from_str("\"abc\"").unwrap();
    assert_eq!(int, RequestId::Int(7));
    assert_eq!(neg, RequestId::Int(-3));
    assert_eq!(text, RequestId::Str("abc".into()));
    assert!(serde_json::from_str::<RequestId>("1.5").is_err());
    assert!(serde_json::from_str::<RequestId>("null").is_err());
    assert_eq!(serde_json::to_string(&text).unwrap(), "\"abc\"");
}

#[test]
fn unit_requests_round_trip() {
    for (request, op) in [
        (Request::QueryState, "query.state"),
        (Request::QueryMonitors, "query.monitors"),
        (Request::QueryWorkspaces, "query.workspaces"),
        (Request::QueryWindows, "query.windows"),
        (Request::QueryFocused, "query.focused"),
        (Request::QueryReserves, "query.reserves"),
    ] {
        assert_eq!(request.op(), op);
        let envelope = RequestEnvelope::new(1, request);
        round_trip(&envelope, Some(json!({"id": 1, "op": op})));
    }
}

#[test]
fn every_request_round_trips_and_names_its_op() {
    let requests = vec![
        (
            Request::Hello(HelloRequest {
                protocol: 1,
                client: Some("meguribar".into()),
                version: Some("0.1.0".into()),
            }),
            json!({"id": "h", "op": "hello", "protocol": 1, "client": "meguribar", "version": "0.1.0"}),
        ),
        (
            Request::Dispatch(DispatchRequest {
                name: "focus".into(),
                args: json!({"workspace": "2"}),
                wait: true,
            }),
            json!({"id": "h", "op": "dispatch", "name": "focus", "args": {"workspace": "2"}, "wait": true}),
        ),
        (
            Request::Subscribe(SubscribeRequest {
                events: vec!["workspace.*".into(), "window.active".into()],
                initial_state: true,
            }),
            json!({"id": "h", "op": "subscribe", "events": ["workspace.*", "window.active"], "initial_state": true}),
        ),
        (
            Request::Unsubscribe(UnsubscribeRequest::default()),
            json!({"id": "h", "op": "unsubscribe"}),
        ),
        (
            Request::Unsubscribe(UnsubscribeRequest {
                events: Some(vec!["window.title".into()]),
            }),
            json!({"id": "h", "op": "unsubscribe", "events": ["window.title"]}),
        ),
        (
            Request::ReserveSet(ReserveSetRequest {
                key: "top-bar".into(),
                linger_ms: 500,
                entries: vec![sample_entry()],
            }),
            json!({
                "id": "h", "op": "reserve.set", "key": "top-bar", "linger_ms": 500,
                "entries": [{
                    "monitor": UUID, "anchor": "visible",
                    "insets": {"top": 36.0, "right": 0.0, "bottom": 0.0, "left": 0.0}
                }]
            }),
        ),
        (
            Request::ReserveClear(ReserveClearRequest {
                key: Some("top-bar".into()),
            }),
            json!({"id": "h", "op": "reserve.clear", "key": "top-bar"}),
        ),
        (
            Request::ReserveClear(ReserveClearRequest::default()),
            json!({"id": "h", "op": "reserve.clear"}),
        ),
    ];
    for (request, expected) in requests {
        assert_eq!(expected["op"], request.op());
        assert!(Request::OPS.contains(&request.op()));
        round_trip(&RequestEnvelope::new("h", request), Some(expected));
    }
}

#[test]
fn design_doc_examples_parse() {
    let cases = [
        r#"{"id": 1, "op": "query.state"}"#,
        r#"{"id": 2, "op": "dispatch", "name": "focus", "args": {"workspace": "2"}}"#,
        r#"{"id": 0, "op": "hello", "protocol": 1, "client": "meguribar", "version": "0.1.0"}"#,
        r#"{"id": 5, "op": "dispatch", "name": "window.focus_id", "args": {"id": 421}}"#,
        r#"{"id": 11, "op": "unsubscribe"}"#,
        r#"{"id": 21, "op": "reserve.clear", "key": "top-bar"}"#,
    ];
    for line in cases {
        parse_request(line).unwrap_or_else(|e| panic!("{line}: {e}"));
    }
}

#[test]
fn request_defaults_apply() {
    let req = parse_request(r#"{"id": 1, "op": "dispatch", "name": "reload_config"}"#).unwrap();
    let Request::Dispatch(dispatch) = req.request else {
        panic!()
    };
    assert_eq!(dispatch.args, json!({}));
    assert!(!dispatch.wait);

    let req = parse_request(r#"{"id": 1, "op": "subscribe", "events": ["*"]}"#).unwrap();
    let Request::Subscribe(sub) = req.request else {
        panic!()
    };
    assert!(!sub.initial_state);

    let req = parse_request(
        r#"{"id": 1, "op": "reserve.set", "key": "k", "entries": [{"monitor": "*", "insets": {"top": 4}}]}"#,
    )
    .unwrap();
    let Request::ReserveSet(set) = req.request else {
        panic!()
    };
    assert_eq!(set.linger_ms, 0);
    assert_eq!(set.entries[0].anchor, ReserveAnchor::Visible);
    assert_eq!(
        set.entries[0].insets,
        InsetsDto {
            top: 4.0,
            ..Default::default()
        }
    );
}

#[test]
fn unknown_request_fields_are_ignored() {
    let req = parse_request(r#"{"id": 1, "op": "query.state", "future": true}"#).unwrap();
    assert_eq!(req.request, Request::QueryState);
}

#[test]
fn parse_errors_map_to_codes() {
    let cases: &[(&str, ErrorCode, Option<RequestId>)] = &[
        ("{not json", ErrorCode::InvalidJson, None),
        ("[1, 2]", ErrorCode::InvalidJson, None),
        (r#"{"op": "query.state"}"#, ErrorCode::InvalidJson, None),
        (
            r#"{"id": 1.5, "op": "query.state"}"#,
            ErrorCode::InvalidJson,
            None,
        ),
        (
            r#"{"id": 3}"#,
            ErrorCode::InvalidJson,
            Some(RequestId::Int(3)),
        ),
        (
            r#"{"id": 3, "op": 7}"#,
            ErrorCode::InvalidJson,
            Some(RequestId::Int(3)),
        ),
        (
            r#"{"id": "x", "op": "query.nope"}"#,
            ErrorCode::UnknownOp,
            Some(RequestId::Str("x".into())),
        ),
        (
            r#"{"id": 4, "op": "dispatch"}"#,
            ErrorCode::InvalidArgs,
            Some(RequestId::Int(4)),
        ),
        (
            r#"{"id": 4, "op": "subscribe", "events": "workspace.*"}"#,
            ErrorCode::InvalidArgs,
            Some(RequestId::Int(4)),
        ),
        (
            r#"{"id": 4, "op": "reserve.set", "key": "k", "entries": [{"monitor": "*", "anchor": "edge", "insets": {}}]}"#,
            ErrorCode::InvalidArgs,
            Some(RequestId::Int(4)),
        ),
    ];
    for (line, code, id) in cases {
        let err = parse_request(line).unwrap_err();
        assert_eq!(err.code, *code, "{line}: {err}");
        assert_eq!(&err.id, id, "{line}");
        let response = err.to_response();
        assert!(!response.ok);
        assert_eq!(response.id, *id);
    }
}

#[test]
fn reserve_validation() {
    let mut set = ReserveSetRequest {
        key: "k".into(),
        linger_ms: MAX_LINGER_MS,
        entries: vec![sample_entry()],
    };
    assert!(set.validate().is_ok());
    set.linger_ms = MAX_LINGER_MS + 1;
    assert!(set.validate().is_err());
    set.linger_ms = 0;
    for bad in [-1.0, f64::NAN, f64::INFINITY] {
        set.entries[0].insets.left = bad;
        assert!(set.validate().is_err(), "{bad}");
    }
    // Oversized is the core's job to clamp, not a request error.
    set.entries[0].insets.left = 1.0e6;
    assert!(set.validate().is_ok());
}

// --- responses ------------------------------------------------------------

#[test]
fn responses_round_trip() {
    let ok = ResponseEnvelope::success(1, json!({"queued": true}));
    round_trip(
        &ok,
        Some(json!({"id": 1, "ok": true, "data": {"queued": true}})),
    );
    assert_eq!(ok.into_result(), Ok(json!({"queued": true})));

    let err = ResponseEnvelope::failure(
        Some(RequestId::Int(2)),
        ErrorCode::InvalidArgs,
        "Invalid workspace 0",
    );
    round_trip(
        &err,
        Some(json!({
            "id": 2, "ok": false,
            "error": {"code": "invalid_args", "message": "Invalid workspace 0"}
        })),
    );
    assert_eq!(err.into_result().unwrap_err().code, ErrorCode::InvalidArgs);

    let anonymous = ResponseEnvelope::failure(None, ErrorCode::InvalidJson, "bad");
    round_trip(&anonymous, None);
    assert_eq!(serde_json::to_value(&anonymous).unwrap()["id"], Value::Null);

    let bare: ResponseEnvelope = serde_json::from_str(r#"{"id": 3, "ok": true}"#).unwrap();
    assert_eq!(bare.into_result(), Ok(Value::Null));
}

#[test]
fn every_error_code_round_trips() {
    let wire = [
        "invalid_json",
        "unknown_op",
        "invalid_args",
        "not_found",
        "unavailable",
        "unsupported_protocol",
        "starting",
        "rate_limited",
        "timeout",
        "shutting_down",
    ];
    for (code, name) in ErrorCode::ALL.into_iter().zip(wire) {
        assert_eq!(code.as_str(), name);
        assert_eq!(code.to_string(), name);
        round_trip(&code, Some(json!(name)));
    }
    assert!(serde_json::from_str::<ErrorCode>("\"bogus\"").is_err());
}

#[test]
fn dtos_round_trip() {
    let hello = HelloResponse {
        protocol: PROTOCOL_VERSION,
        instance: "8f3c2d10".into(),
        meguriwm_version: "0.1.0".into(),
        pid: 12345,
        ready: true,
        capabilities: CAPABILITIES.iter().map(|&c| c.to_owned()).collect(),
    };
    round_trip(
        &hello,
        Some(json!({
            "protocol": 1, "instance": "8f3c2d10", "meguriwm_version": "0.1.0",
            "pid": 12345, "ready": true,
            "capabilities": ["query", "dispatch", "subscribe", "reserve"]
        })),
    );

    let monitor = round_trip(&sample_monitor(), None);
    assert_eq!(
        monitor["os_reserved"],
        json!({"top": 38.0, "right": 0.0, "bottom": 0.0, "left": 0.0})
    );
    assert_eq!(monitor["special"], Value::Null);
    assert_eq!(
        monitor["effective_visible"],
        json!({"x": 0.0, "y": 70.0, "w": 1512.0, "h": 912.0})
    );

    let workspace = round_trip(&sample_workspace(), None);
    assert_eq!(workspace["kind"], "number");
    assert_eq!(workspace["tiled_layout"], "dwindle");
    let special = round_trip(&sample_state().workspaces[1], None);
    assert_eq!(special["kind"], "special");
    assert_eq!(special["number"], Value::Null);

    round_trip(
        &sample_window(),
        Some(json!({
            "id": 421, "pid": 8842, "class": "com.mitchellh.ghostty",
            "title": "nvim docs/design/ipc.md",
            "frame": {"x": 8.0, "y": 78.0, "w": 744.0, "h": 896.0},
            "workspace": "1", "monitor": UUID, "floating": false, "pinned": false,
            "mapped": true, "offscreen": false, "fullscreen": false, "focused": true
        })),
    );
    round_trip(
        &sample_app(),
        Some(
            json!({"pid": 8842, "bundle_id": "com.mitchellh.ghostty", "name": "Ghostty", "managed": true}),
        ),
    );

    let state = round_trip(&sample_state(), None);
    for key in [
        "ready",
        "seq",
        "monitors",
        "workspaces",
        "windows",
        "focused_window",
        "focused_monitor",
        "frontmost_app",
        "submap",
    ] {
        assert!(state.get(key).is_some(), "state.{key}");
    }

    round_trip(
        &QueryMonitorsDto {
            ready: true,
            seq: 1,
            monitors: vec![sample_monitor()],
        },
        None,
    );
    round_trip(
        &QueryWorkspacesDto {
            ready: true,
            seq: 1,
            workspaces: vec![sample_workspace()],
        },
        None,
    );
    round_trip(
        &QueryWindowsDto {
            ready: false,
            seq: 0,
            windows: vec![],
        },
        Some(json!({"ready": false, "seq": 0, "windows": []})),
    );
    round_trip(
        &QueryFocusedDto {
            ready: true,
            seq: 9,
            window: Some(sample_window()),
            monitor: Some(UUID.into()),
            workspace: Some("1".into()),
            frontmost_app: None,
            submap: "resize".into(),
        },
        None,
    );
    round_trip(
        &QueryReservesDto {
            reserves: vec![ReserveOwnerDto {
                client_id: 3,
                pid: Some(777),
                client: Some("meguribar".into()),
                key: "top-bar".into(),
                entries: vec![sample_entry()],
            }],
        },
        None,
    );
    round_trip(
        &SubscribeResponseDto {
            ready: true,
            seq: 1042,
            state: Some(sample_state()),
        },
        None,
    );
    round_trip(
        &SubscribeResponseDto {
            ready: false,
            seq: 0,
            state: None,
        },
        Some(json!({"ready": false, "seq": 0})),
    );
}

#[test]
fn scrolling_window_layout_round_trips() {
    let mut window = sample_window();
    window.offscreen = true;
    window.layout = Some(WindowLayoutDto {
        name: "scrolling".into(),
        column: Some(WindowLayoutColumnDto {
            index: 2,
            width: 0.5,
            windows: vec![421, 422],
        }),
        index_in_column: Some(0),
    });
    let json = round_trip(&window, None);
    assert_eq!(json["mapped"], true);
    assert_eq!(json["offscreen"], true);
    assert_eq!(
        json["layout"],
        json!({
            "name": "scrolling",
            "column": {"index": 2, "width": 0.5, "windows": [421, 422]},
            "index_in_column": 0
        })
    );

    let bare = WindowLayoutDto {
        name: "dwindle".into(),
        column: None,
        index_in_column: None,
    };
    round_trip(&bare, Some(json!({"name": "dwindle"})));

    let mut workspace = sample_workspace();
    workspace.tiled_layout = "scrolling".into();
    let json = round_trip(&workspace, None);
    assert_eq!(json["tiled_layout"], "scrolling");
}

#[test]
fn older_window_and_workspace_json_still_decodes() {
    let mut window = serde_json::to_value(sample_window()).unwrap();
    let fields = window.as_object_mut().unwrap();
    assert!(fields.remove("offscreen").is_some());
    assert!(!fields.contains_key("layout"));
    let window: WindowDto = serde_json::from_value(window).unwrap();
    assert!(!window.offscreen);
    assert_eq!(window.layout, None);
    assert_eq!(window, sample_window());

    let mut workspace = serde_json::to_value(sample_workspace()).unwrap();
    assert!(
        workspace
            .as_object_mut()
            .unwrap()
            .remove("tiled_layout")
            .is_some()
    );
    let workspace: WorkspaceDto = serde_json::from_value(workspace).unwrap();
    assert_eq!(workspace.tiled_layout, "dwindle");
    assert_eq!(workspace, sample_workspace());
}

#[test]
fn reserve_anchor_spelling_and_default() {
    round_trip(&ReserveAnchor::Visible, Some(json!("visible")));
    round_trip(&ReserveAnchor::Bounds, Some(json!("bounds")));
    assert_eq!(ReserveAnchor::default(), ReserveAnchor::Visible);
    let entry: ReserveEntryDto =
        serde_json::from_value(json!({"monitor": "*", "insets": {"bottom": 20}})).unwrap();
    assert_eq!(entry.anchor, ReserveAnchor::Visible);
    assert_eq!(entry.insets.bottom, 20.0);
}

#[test]
fn dispatch_results_are_told_apart() {
    round_trip(&DispatchResult::queued(), Some(json!({"queued": true})));
    for (effect, name) in [
        (DispatchEffect::None, "none"),
        (DispatchEffect::Focus, "focus"),
        (DispatchEffect::Relayout, "relayout"),
        (DispatchEffect::Switched, "switched"),
        (DispatchEffect::FocusAndRelayout, "focus_and_relayout"),
    ] {
        round_trip(
            &DispatchResult::Completed { effect, seq: 1044 },
            Some(json!({"effect": name, "seq": 1044})),
        );
    }
}

// --- events -----------------------------------------------------------------

fn every_event() -> Vec<Event> {
    vec![
        Event::MonitorAdded(MonitorEvent {
            monitor: sample_monitor(),
        }),
        Event::MonitorRemoved(MonitorEvent {
            monitor: sample_monitor(),
        }),
        Event::MonitorFocused(MonitorFocusedEvent {
            monitor: UUID.into(),
        }),
        Event::MonitorChanged(MonitorEvent {
            monitor: sample_monitor(),
        }),
        Event::WorkspaceActive(WorkspaceActiveEvent {
            workspace: "2".into(),
            monitor: UUID.into(),
        }),
        Event::WorkspaceSpecialActive(SpecialActiveEvent {
            workspace: None,
            monitor: UUID.into(),
        }),
        Event::WorkspaceChanged(WorkspacesChangedEvent {
            workspaces: vec![sample_workspace()],
        }),
        Event::WindowOpen(WindowEvent {
            window: sample_window(),
        }),
        Event::WindowClose(WindowEvent {
            window: sample_window(),
        }),
        Event::WindowActive(WindowActiveEvent {
            window: None,
            reason: 0,
        }),
        Event::WindowTitle(WindowTitleEvent {
            id: 421,
            title: "new".into(),
        }),
        Event::WindowMoveToWorkspace(WindowMoveEvent {
            id: 421,
            workspace: "special:term".into(),
            monitor: UUID.into(),
        }),
        Event::WindowMinimize(WindowMinimizeEvent {
            id: 421,
            minimized: true,
        }),
        Event::WindowFloat(WindowFloatEvent {
            id: 421,
            floating: true,
        }),
        Event::WindowPin(WindowPinEvent {
            id: 421,
            pinned: false,
        }),
        Event::WindowFullscreen(WindowFullscreenEvent {
            id: 421,
            fullscreen: true,
            monitor: UUID.into(),
        }),
        Event::AppActive(AppActiveEvent {
            app: Some(sample_app()),
        }),
        Event::KeybindsSubmap(SubmapEvent { name: "".into() }),
        Event::ConfigReloaded(ConfigReloadedEvent {
            ok: false,
            errors: vec!["meguriwm.lua:3: oops".into()],
        }),
        Event::StateReset(sample_state()),
        Event::IpcResync(ResyncEvent {
            reason: "queue_overflow".into(),
            seq: 2000,
        }),
        Event::WmShutdown(ShutdownEvent {}),
    ]
}

#[test]
fn every_event_round_trips_through_an_item() {
    let events = every_event();
    assert_eq!(events.len(), Event::NAMES.len());
    for (seq, event) in (100..).zip(&events) {
        let item = EventItem::new(seq, event).unwrap();
        assert_eq!(item.event, event.name());
        assert!(Event::NAMES.contains(&event.name()));
        let text = serde_json::to_string(&item).unwrap();
        let back: EventItem = serde_json::from_str(&text).unwrap();
        assert_eq!(back.decode().unwrap().as_ref(), Some(event));
    }
}

#[test]
fn event_payload_shapes_match_the_catalog() {
    let data = |event: Event| event.to_data().unwrap();
    assert_eq!(
        data(Event::WorkspaceActive(WorkspaceActiveEvent {
            workspace: "2".into(),
            monitor: "M".into(),
        })),
        json!({"workspace": "2", "monitor": "M"})
    );
    assert_eq!(
        data(Event::WorkspaceSpecialActive(SpecialActiveEvent {
            workspace: None,
            monitor: "M".into(),
        })),
        json!({"workspace": null, "monitor": "M"})
    );
    assert_eq!(
        data(Event::WindowActive(WindowActiveEvent {
            window: None,
            reason: 1,
        })),
        json!({"window": null, "reason": 1})
    );
    assert_eq!(
        data(Event::WindowTitle(WindowTitleEvent {
            id: 5,
            title: "t".into(),
        })),
        json!({"id": 5, "title": "t"})
    );
    assert_eq!(
        data(Event::ConfigReloaded(ConfigReloadedEvent {
            ok: true,
            errors: vec![],
        })),
        json!({"ok": true, "errors": []})
    );
    assert_eq!(
        data(Event::IpcResync(ResyncEvent {
            reason: "r".into(),
            seq: 3,
        })),
        json!({"reason": "r", "seq": 3})
    );
    assert_eq!(data(Event::WmShutdown(ShutdownEvent {})), json!({}));
    assert_eq!(
        data(Event::StateReset(sample_state())),
        serde_json::to_value(sample_state()).unwrap()
    );
}

#[test]
fn unknown_events_decode_to_none_and_bad_payloads_fail() {
    let future = EventItem {
        seq: 1,
        event: "window.shaded".into(),
        data: json!({"id": 1}),
    };
    assert_eq!(future.decode().unwrap(), None);

    let broken = EventItem {
        seq: 1,
        event: "window.title".into(),
        data: json!({"id": "nope"}),
    };
    assert!(broken.decode().is_err());
}

#[test]
fn event_batch_round_trips_and_tracks_seq_range() {
    assert_eq!(EventBatch::new(vec![]), None);
    let items = vec![
        EventItem::new(
            1042,
            &Event::WorkspaceActive(WorkspaceActiveEvent {
                workspace: "2".into(),
                monitor: UUID.into(),
            }),
        )
        .unwrap(),
        EventItem::new(
            1043,
            &Event::WindowActive(WindowActiveEvent {
                window: Some(sample_window()),
                reason: 0,
            }),
        )
        .unwrap(),
    ];
    let batch = EventBatch::new(items).unwrap();
    assert_eq!((batch.seq_from, batch.seq_to), (1042, 1043));
    let json = round_trip(&batch, None);
    assert!(json.get("id").is_none());
    assert_eq!(json["events"][0]["event"], "workspace.active");
}

#[test]
fn server_messages_are_discriminated() {
    let response: ServerMessage =
        serde_json::from_str(r#"{"id": 1, "ok": true, "data": {"queued": true}}"#).unwrap();
    assert!(matches!(response, ServerMessage::Response(r) if r.ok));

    let error: ServerMessage = serde_json::from_str(
        r#"{"id": null, "ok": false, "error": {"code": "invalid_json", "message": "x"}}"#,
    )
    .unwrap();
    assert!(matches!(error, ServerMessage::Response(r) if r.id.is_none() && !r.ok));

    let events: ServerMessage = serde_json::from_str(
        r#"{"seq_from": 1042, "seq_to": 1043, "events": [
            {"seq": 1042, "event": "workspace.active", "data": {"workspace": "2", "monitor": "M"}},
            {"seq": 1043, "event": "window.active", "data": {"window": null, "reason": 0}}
        ]}"#,
    )
    .unwrap();
    let ServerMessage::Events(batch) = events else {
        panic!("expected a batch")
    };
    assert_eq!(batch.events.len(), 2);

    // Serializing either variant yields the bare frame, which parses back.
    for message in [
        ServerMessage::Response(ResponseEnvelope::success(1, json!({"queued": true}))),
        ServerMessage::Events(batch),
    ] {
        round_trip(&message, None);
    }

    for bad in [
        r#"[]"#,
        r#"{"id": 1}"#,
        r#"{"id": 1, "ok": "yes"}"#,
        r#"{"seq_from": 1}"#,
    ] {
        assert!(serde_json::from_str::<ServerMessage>(bad).is_err(), "{bad}");
    }
}

#[test]
fn system_events_are_listed() {
    for name in SYSTEM_EVENTS {
        assert!(is_system_event(name));
        assert!(Event::NAMES.contains(name));
    }
    assert!(!is_system_event("window.open"));
}

#[test]
fn non_core_events_are_known_names() {
    for name in NON_CORE_EVENTS {
        assert!(Event::NAMES.contains(name), "{name}");
        assert!(!is_core_event(name));
    }
    assert!(is_core_event("window.open"));
    assert!(is_core_event("state.reset"));
}

// --- subscription filter ----------------------------------------------------

#[test]
fn star_matches_everything() {
    let filter = SubscriptionFilter::from_patterns(&["*"]).unwrap();
    for name in Event::NAMES {
        assert!(filter.matches(name));
    }
    assert!(filter.matches("anything.new"));
}

#[test]
fn prefix_glob_matches_only_its_namespace() {
    let filter = SubscriptionFilter::from_patterns(&["workspace.*"]).unwrap();
    assert!(filter.matches("workspace.active"));
    assert!(filter.matches("workspace.special_active"));
    assert!(!filter.matches("workspace"));
    assert!(!filter.matches("workspaces.active"));
    assert!(!filter.matches("window.open"));
}

#[test]
fn exact_patterns_match_exactly() {
    let filter = SubscriptionFilter::from_patterns(&["window.title", "keybinds.submap"]).unwrap();
    assert!(filter.matches("window.title"));
    assert!(filter.matches("keybinds.submap"));
    assert!(!filter.matches("window.titles"));
    assert!(!filter.matches("window.open"));
}

#[test]
fn system_events_always_pass() {
    let empty = SubscriptionFilter::new();
    let narrow = SubscriptionFilter::from_patterns(&["window.title"]).unwrap();
    for filter in [&empty, &narrow] {
        for name in SYSTEM_EVENTS {
            assert!(filter.matches(name));
        }
    }
    assert!(!empty.is_active());
    assert!(narrow.is_active());
}

#[test]
fn unsubscribe_removes_named_patterns_or_all() {
    let mut filter =
        SubscriptionFilter::from_patterns(&["*", "workspace.*", "window.title"]).unwrap();
    filter.remove_patterns(&["*"]);
    assert!(!filter.matches("monitor.added"));
    assert!(filter.matches("workspace.active"));
    assert!(filter.matches("window.title"));

    filter.remove_patterns(&["window.title", "not.subscribed"]);
    assert!(!filter.matches("window.title"));
    assert_eq!(filter.patterns(), ["workspace.*"]);

    filter.clear();
    assert!(!filter.is_active());
    assert!(!filter.matches("workspace.active"));
    assert!(filter.matches("wm.shutdown"));
}

#[test]
fn removing_an_exact_name_does_not_carve_a_glob() {
    let mut filter = SubscriptionFilter::from_patterns(&["window.*"]).unwrap();
    filter.remove_patterns(&["window.title"]);
    assert!(filter.matches("window.title"));
}

#[test]
fn adding_patterns_dedupes_and_validates_atomically() {
    let mut filter = SubscriptionFilter::from_patterns(&["window.open"]).unwrap();
    filter.add_patterns(&["window.open", "monitor.*"]).unwrap();
    assert_eq!(filter.patterns(), ["window.open", "monitor.*"]);

    for bad in [
        "",
        "win*",
        "*.open",
        "window.",
        ".open",
        "window..open",
        "a b",
    ] {
        assert!(
            filter.add_patterns(&["app.active", bad]).is_err(),
            "{bad:?}"
        );
    }
    assert_eq!(filter.patterns(), ["window.open", "monitor.*"]);
}
