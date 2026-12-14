use std::{
    collections::HashSet,
    ffi::OsString,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use meguri_ipc::{RectDto, StateDto, WindowDto, WorkspaceDto, WorkspaceKind};
use mlua::Value;

use super::*;
use crate::model::*;

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Log {
    snapshots: Vec<BarSnapshot>,
    wm: Vec<WmCommand>,
    providers: Vec<HashSet<ProviderKind>>,
    intervals: Vec<StatsIntervals>,
    execs: Vec<ExecRequest>,
    cancels: usize,
    audio: Vec<String>,
    warns: Vec<String>,
    errors: Vec<String>,
}

#[derive(Clone, Default)]
struct FakeHost(Arc<Mutex<Log>>);

impl FakeHost {
    fn log(&self) -> std::sync::MutexGuard<'_, Log> {
        self.0.lock().unwrap()
    }
}

impl RuntimeHost for FakeHost {
    fn push_snapshot(&self, s: BarSnapshot) {
        self.log().snapshots.push(s);
    }
    fn send_wm(&self, c: WmCommand) {
        self.log().wm.push(c);
    }
    fn set_providers(&self, a: HashSet<ProviderKind>) {
        self.log().providers.push(a);
    }
    fn set_stats_intervals(&self, i: StatsIntervals) {
        self.log().intervals.push(i);
    }
    fn submit_exec(&self, r: ExecRequest) {
        self.log().execs.push(r);
    }
    fn cancel_all_exec(&self) {
        self.log().cancels += 1;
    }
    fn format_time(&self, unix: i64, pattern: &str) -> String {
        format!("{pattern}@{unix}")
    }
    fn audio_toggle_mute(&self) {
        self.log().audio.push("toggle".into());
    }
    fn audio_step(&self, d: i32) {
        self.log().audio.push(format!("step {d}"));
    }
    fn audio_set_percent(&self, p: u32) {
        self.log().audio.push(format!("set {p}"));
    }
    fn log_warn(&self, m: &str) {
        self.log().warns.push(m.to_owned());
    }
    fn log_error(&self, m: &str) {
        self.log().errors.push(m.to_owned());
    }
}

fn temp_dir() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!(
        "meguribar-lua-test-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.canonicalize().unwrap()
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn monitor(uuid: &str, primary: bool) -> MonitorInfo {
    MonitorInfo {
        uuid: uuid.into(),
        display_id: if primary { 1 } else { 2 },
        name: uuid.into(),
        bounds: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        primary,
        safe_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        notch: None,
    }
}

fn two_monitors() -> Vec<MonitorInfo> {
    vec![monitor("A", true), monitor("B", false)]
}

fn limits() -> Limits {
    Limits {
        call: Duration::from_millis(30),
        load: Duration::from_millis(500),
    }
}

/// An engine running `text` from a file in a fresh directory.
fn engine_with(text: &str, monitors: Vec<MonitorInfo>) -> (Engine, FakeHost, PathBuf) {
    let dir = temp_dir();
    let path = dir.join("meguribar.lua");
    write(&path, text);
    let host = FakeHost::default();
    let e = Engine::new(
        ConfigSource::file(path.clone()),
        Rc::new(host.clone()),
        limits(),
        monitors,
    );
    (e, host, path)
}

fn workspace(id: &str, monitor: &str, shown: bool) -> WorkspaceDto {
    WorkspaceDto {
        id: id.into(),
        kind: WorkspaceKind::Number,
        number: id.parse().ok(),
        name: id.into(),
        monitor: Some(monitor.into()),
        shown,
        focused: shown && monitor == "A",
        window_count: 1,
        last_window: None,
        tiled_layout: "dwindle".into(),
        group_count: 0,
    }
}

fn wm_state(active_on_a: &str) -> StateDto {
    StateDto {
        ready: true,
        seq: 1,
        monitors: Vec::new(),
        workspaces: vec![
            workspace("1", "A", active_on_a == "1"),
            workspace("2", "A", active_on_a == "2"),
            workspace("3", "B", true),
        ],
        windows: vec![WindowDto {
            id: 7,
            pid: 4242,
            class: "com.example.Fixture".into(),
            title: "Fixture window".into(),
            frame: RectDto {
                x: 0.0,
                y: 0.0,
                w: 100.0,
                h: 100.0,
            },
            workspace: active_on_a.into(),
            monitor: "A".into(),
            floating: false,
            pinned: false,
            mapped: true,
            offscreen: false,
            fullscreen: false,
            focused: true,
            layout: None,
            group: None,
        }],
        focused_window: Some(7),
        focused_monitor: Some("A".into()),
        frontmost_app: None,
        submap: String::new(),
    }
}

fn wm_events(state: StateDto, names: &[&str]) -> LuaMsg {
    LuaMsg::WmUpdate(WmUpdate::Events {
        seq_to: 2,
        state: Box::new(state),
        event_names: names.iter().map(|s| s.to_string()).collect(),
    })
}

fn clock(unix: i64) -> LuaMsg {
    LuaMsg::ProviderEvent(ProviderEvent::ClockMinute(ClockData {
        unix,
        ..ClockData::default()
    }))
}

fn walk<'a>(n: &'a UiNode, out: &mut Vec<&'a UiNode>) {
    out.push(n);
    if let NodeKind::Container { children } = &n.kind {
        for c in children {
            walk(c, out);
        }
    }
}

fn nodes(s: &BarSnapshot, uuid: &str) -> Vec<UiNode> {
    let mut out = Vec::new();
    for m in s.monitors.iter().filter(|m| m.monitor_uuid == uuid) {
        match &m.root {
            MonitorRoot::Slots {
                left,
                center,
                right,
            } => {
                for n in [left, center, right].into_iter().flatten() {
                    walk(n, &mut out);
                }
            }
            MonitorRoot::Custom(n) => walk(n, &mut out),
        }
    }
    out.into_iter().cloned().collect()
}

fn find(s: &BarSnapshot, uuid: &str, key: &str) -> Option<UiNode> {
    nodes(s, uuid).into_iter().find(|n| n.key == key)
}

fn texts(s: &BarSnapshot, uuid: &str) -> Vec<String> {
    nodes(s, uuid)
        .into_iter()
        .filter_map(|n| match n.kind {
            NodeKind::Text { content, .. } => Some(content),
            _ => None,
        })
        .collect()
}

fn last(host: &FakeHost) -> BarSnapshot {
    host.log().snapshots.last().cloned().expect("a snapshot")
}

fn global(e: &Engine, name: &str) -> Value {
    e.state().unwrap().lua.globals().get(name).unwrap()
}

fn int_global(e: &Engine, path: &str) -> i64 {
    let lua = &e.state().unwrap().lua;
    lua.load(format!("return {path} or 0")).eval().unwrap()
}

fn click(widget_id: u64, key: &str) -> LuaMsg {
    LuaMsg::Input(InputEvent::Click {
        monitor_uuid: "A".into(),
        widget_id,
        generation: 1,
        node_key: key.into(),
        button: ClickButton::Left,
        modifiers: Modifiers::default(),
    })
}

fn set(items: &[ProviderKind]) -> HashSet<ProviderKind> {
    items.iter().copied().collect()
}

// ---------------------------------------------------------------------------
// 1. Config discovery
// ---------------------------------------------------------------------------

#[test]
fn config_path_resolution_order() {
    let d = temp_dir();
    let cli = d.join("cli.lua");
    let env = d.join("env.lua");
    let xdg = d.join("xdg");
    let home = d.join("home");
    let xdg_file = xdg.join("meguribar/meguribar.lua");
    let home_file = home.join(".config/meguribar/meguribar.lua");
    for f in [&cli, &env, &xdg_file, &home_file] {
        write(f, "-- x");
    }
    let os = |p: &Path| Some(OsString::from(p));

    let r = resolve_with(Some(&cli), os(&env), os(&xdg), os(&home)).unwrap();
    assert_eq!(r.path.as_deref(), Some(cli.as_path()));
    assert_eq!(r.dir, d);

    let missing = d.join("missing.lua");
    let e = resolve_with(Some(&missing), os(&env), os(&xdg), os(&home)).unwrap_err();
    assert!(e.contains("--config"), "{e}");

    let r = resolve_with(None, os(&env), os(&xdg), os(&home)).unwrap();
    assert_eq!(r.path.as_deref(), Some(env.as_path()));
    let e = resolve_with(None, os(&missing), os(&xdg), os(&home)).unwrap_err();
    assert!(e.contains(CONFIG_ENV), "{e}");

    let r = resolve_with(None, None, os(&xdg), os(&home)).unwrap();
    assert_eq!(r.path.as_deref(), Some(xdg_file.as_path()));

    // A relative XDG_CONFIG_HOME is ignored.
    let r = resolve_with(None, None, Some("relative/xdg".into()), os(&home)).unwrap();
    assert_eq!(r.path.as_deref(), Some(home_file.as_path()));

    // XDG without a file falls through to ~/.config.
    let empty_xdg = d.join("empty-xdg");
    let r = resolve_with(None, None, os(&empty_xdg), os(&home)).unwrap();
    assert_eq!(r.path.as_deref(), Some(home_file.as_path()));

    // Nothing anywhere: the built-in config, remembering where a user one goes.
    let nohome = d.join("nohome");
    let r = resolve_with(None, None, os(&empty_xdg), os(&nohome)).unwrap();
    assert_eq!(r.path, None);
    assert_eq!(
        r.fallback.as_deref(),
        Some(empty_xdg.join("meguribar/meguribar.lua").as_path())
    );
    assert_eq!(r.read().unwrap(), DEFAULT_CONFIG);

    let r = resolve_with(None, None, None, None).unwrap();
    assert_eq!(r, ConfigSource::builtin());
}

#[test]
fn check_config_reports_errors() {
    let d = temp_dir();
    let good = d.join("good.lua");
    write(&good, DOC_EXAMPLE);
    assert_eq!(check_config(Some(&good)), Ok(()));
    let bad = d.join("bad.lua");
    write(&bad, "bar.widget({ render = 1 })");
    let e = check_config(Some(&bad)).unwrap_err();
    assert!(e.contains("render must be a function"), "{e}");
    let broken = d.join("broken.lua");
    write(
        &broken,
        "local w = bar.widget({ render = function() error('boom') end })\n\
         bar.layout(function() return { left = w } end)",
    );
    let e = check_config(Some(&broken)).unwrap_err();
    assert!(e.contains("boom"), "{e}");
}

#[test]
fn glob_patterns_and_providers() {
    assert!(pattern_matches("wm.workspace.*", "wm.workspace.active"));
    assert!(!pattern_matches("wm.workspace.*", "wm.window.active"));
    assert!(pattern_matches("*", "custom.thing"));
    assert!(pattern_matches("sys.audio", "sys.audio"));
    assert!(pattern_matches("sys.clock", "sys.clock.minute"));
    assert!(!pattern_matches("sys.clock", "sys.clockwork"));
    assert!(pattern_matches("sys.audio.*", "sys.audio"));
    assert!(!pattern_matches("sys.audio.*", "sys.audiox"));
    assert!(pattern_matches("wm.*.active", "wm.window.active"));
    assert_eq!(
        providers_for(["sys.clock.minute"]),
        set(&[ProviderKind::ClockMinute])
    );
    assert_eq!(
        providers_for(["sys.clock.*"]),
        set(&[ProviderKind::ClockMinute, ProviderKind::ClockSecond])
    );
    assert_eq!(
        providers_for(["sys.battery.*", "sys.audio", "sys.frontmost_app", "wm.*"]),
        set(&[
            ProviderKind::Battery,
            ProviderKind::Audio,
            ProviderKind::FrontmostApp
        ])
    );
}

// ---------------------------------------------------------------------------
// 2. default.lua and the design doc example
// ---------------------------------------------------------------------------

/// `docs/design/bar.md` §6.4, verbatim.
const DOC_EXAMPLE: &str = r##"
bar.config({
  position = "top",
  anchor = "visible",
  height = 32,
  margin = { top = 4, left = 8, right = 8, bottom = 0 },
  level = "below_menubar",
  notch_mode = "split",
  hide_in_fullscreen = true,
  reserve = true,
  linger_ms = 500,
  glass_spacing = 8,
  font = { family = "SF Pro Text", size = 12, weight = "medium" },
  env = { PATH = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin" },
})

local workspaces = bar.widget({
  subscribe = { "wm.workspace.*", "wm.monitor.*", "wm.state.reset" },
  render = function(ctx)
    local items = {}
    for _, ws in ipairs(ctx.wm.workspaces_on(ctx.monitor.uuid)) do
      local active = ws.shown
      table.insert(items, bar.box({
        id = "ws-" .. ws.id,
        padding = { x = 8, y = 4 },
        radius = 8,
        bg = active and "#ffffff28" or "#00000000",
        hover_style = { bg = "#ffffff18" },
        transition = { duration = 0.12 },
        on_click = function()
          wm.dispatch("focus", { workspace = ws.id })
        end,
        bar.text(ws.name, {
          color = active and "#ffffff" or "#ffffff88",
          weight = active and "semibold" or "regular",
        }),
      }))
    end
    return bar.row({
      gap = 2,
      padding = { x = 4, y = 2 },
      radius = 12,
      backdrop = "glass",
      children = items,
    })
  end,
})

local title = bar.widget({
  per_monitor = false,
  subscribe = { "wm.window.active", "wm.window.title", "wm.app.active", "wm.state.reset" },
  render = function(ctx)
    local w = ctx.wm.focused_window
    if not w then return nil end
    return bar.row({
      gap = 6,
      padding = { x = 10, y = 4 },
      radius = 12,
      backdrop = "glass",
      flex_shrink = 1,
      min_width = 0,
      bar.icon("app:" .. w.pid, { size = 14 }),
      bar.text(w.title, { ellipsis = true, max_width = 360 }),
    })
  end,
})

local volume = bar.widget({
  per_monitor = false,
  subscribe = { "sys.audio" },
  render = function(ctx)
    local a = ctx.sys.audio
    local sym = a.muted and "sf:speaker.slash.fill" or "sf:speaker.wave.2.fill"
    local label = a.percent and string.format("%d%%", a.percent) or "--"
    return bar.row({
      gap = 4,
      padding = { x = 8, y = 4 },
      radius = 8,
      hover_style = { bg = "#ffffff18" },
      on_click = function() sys.audio.toggle_mute() end,
      on_scroll = function(ev)
        if a.settable and ev.steps ~= 0 then
          sys.audio.step(ev.steps * 5)
        end
      end,
      bar.icon(sym, { size = 13 }),
      bar.text(label),
    })
  end,
})

local clock = bar.widget({
  per_monitor = false,
  subscribe = { "sys.clock.minute" },
  render = function(ctx)
    return bar.text(bar.format_time(ctx.sys.clock.unix, "E M/d HH:mm"), {
      font = { tabular = true },
    })
  end,
})

bar.layout(function(monitor)
  return {
    left = bar.row({ gap = 8, workspaces, title }),
    right = bar.row({
      gap = 4,
      padding = { x = 6, y = 2 },
      radius = 12,
      backdrop = "glass",
      volume,
      clock,
    }),
  }
end)
"##;

#[test]
fn doc_example_loads_and_renders() {
    let (mut e, host, _) = engine_with(DOC_EXAMPLE, two_monitors());
    let errors = host.log().errors.clone();
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(
        e.active_providers(),
        &set(&[ProviderKind::ClockMinute, ProviderKind::Audio])
    );
    let s = last(&host);
    assert_eq!(
        s.config.margin,
        Edges {
            top: 4.0,
            left: 8.0,
            right: 8.0,
            bottom: 0.0
        }
    );
    assert_eq!(
        s.config.env["PATH"],
        "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"
    );
    assert_eq!(s.monitors.len(), 2);
    assert!(texts(&s, "A").iter().any(|t| t.starts_with("E M/d HH:mm@")));
    assert!(texts(&s, "B").contains(&"--".to_owned()));

    e.handle(LuaMsg::WmUpdate(WmUpdate::Connected {
        instance: "x".into(),
        pid: 1,
    }));
    e.handle(LuaMsg::WmUpdate(WmUpdate::StateReset {
        seq: 1,
        state: Box::new(wm_state("2")),
    }));
    let s = last(&host);
    let ws2 = find(&s, "A", "ws-2").expect("workspace 2 on A");
    assert_eq!(ws2.style.bg, Color::parse_hex("#ffffff28"));
    assert_eq!(
        ws2.hover_style.as_ref().unwrap().bg,
        Color::parse_hex("#ffffff18")
    );
    assert_eq!(ws2.transition, Some(TransitionSpec { duration_s: 0.12 }));
    assert_eq!(ws2.layout.padding, Edges::xy(8.0, 4.0));
    assert!(ws2.interactive.click);
    assert!(find(&s, "A", "ws-3").is_none());
    assert!(find(&s, "B", "ws-3").is_some());
    let title_text = nodes(&s, "A")
        .into_iter()
        .find(|n| matches!(&n.kind, NodeKind::Text { content, .. } if content == "Fixture window"))
        .expect("title");
    assert!(matches!(
        title_text.kind,
        NodeKind::Text { ellipsis: true, .. }
    ));
    assert_eq!(title_text.layout.max_width, Some(360.0));
    assert!(nodes(&s, "A").iter().any(|n| matches!(
        &n.kind,
        NodeKind::Icon { source: IconSource::AppPid(4242), size, .. } if *size == 14.0
    )));
    // The glass pill wraps the items.
    let row = nodes(&s, "A")
        .into_iter()
        .find(|n| n.backdrop != Backdrop::None && n.layout.gap == 2.0)
        .expect("workspaces row");
    assert_eq!(
        row.backdrop,
        Backdrop::Glass {
            style: GlassStyle::Regular,
            tint: None
        }
    );

    // Clicking a workspace dispatches to MeguriWM.
    e.handle(click(ws2.widget_id, "ws-1"));
    assert_eq!(
        host.log().wm.last(),
        Some(&WmCommand::Dispatch {
            name: "focus".into(),
            args: serde_json::json!({ "workspace": "1" }),
        })
    );
    // Volume: click mutes, scroll steps only when settable.
    let vol = nodes(&s, "A")
        .into_iter()
        .find(|n| n.interactive.scroll)
        .expect("volume");
    e.handle(click(vol.widget_id, &vol.key));
    e.handle(LuaMsg::ProviderEvent(ProviderEvent::Audio(AudioData {
        percent: Some(40),
        muted: false,
        settable: true,
        device_name: "Speakers".into(),
    })));
    assert!(texts(&last(&host), "A").contains(&"40%".to_owned()));
    e.handle(LuaMsg::Input(InputEvent::Scroll {
        monitor_uuid: "A".into(),
        widget_id: vol.widget_id,
        generation: 9,
        node_key: vol.key.clone(),
        steps: -2,
        inverted: false,
        modifiers: Modifiers::default(),
    }));
    assert_eq!(
        host.log().audio,
        vec!["toggle".to_owned(), "step -10".to_owned()]
    );
}

#[test]
fn default_config_loads_with_and_without_wm() {
    let host = FakeHost::default();
    let mut e = Engine::new(
        ConfigSource::builtin(),
        Rc::new(host.clone()),
        limits(),
        two_monitors(),
    );
    let errors = host.log().errors.clone();
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(
        e.active_providers(),
        &set(&[
            ProviderKind::ClockMinute,
            ProviderKind::Audio,
            ProviderKind::Battery
        ])
    );
    let s = last(&host);
    assert!(!e.connected());
    assert!(texts(&s, "A").contains(&"MeguriWM".to_owned()));
    assert!(texts(&s, "A").iter().any(|t| t.starts_with("E M/d HH:mm@")));
    // No battery: nothing for it.
    assert!(!nodes(&s, "A").iter().any(|n| matches!(
        &n.kind,
        NodeKind::Icon { source: IconSource::SfSymbol(s), .. } if s.starts_with("battery")
    )));

    e.handle(LuaMsg::ProviderEvent(ProviderEvent::Battery {
        battery: Some(BatteryData {
            percent: 54.4,
            charging: false,
            plugged_in: false,
            time_remaining_min: Some(120),
            low_power_mode: false,
        }),
        low_power_mode: false,
    }));
    assert!(texts(&last(&host), "A").contains(&"54%".to_owned()));

    e.handle(LuaMsg::WmUpdate(WmUpdate::Connected {
        instance: "x".into(),
        pid: 1,
    }));
    let mut st = wm_state("1");
    st.submap = "resize".into();
    e.handle(LuaMsg::WmUpdate(WmUpdate::StateReset {
        seq: 1,
        state: Box::new(st),
    }));
    let s = last(&host);
    assert!(find(&s, "A", "ws-1").is_some());
    assert!(find(&s, "B", "ws-3").is_some());
    let t = texts(&s, "A");
    assert!(t.contains(&"Fixture window".to_owned()), "{t:?}");
    assert!(t.contains(&"resize".to_owned()), "{t:?}");
    // Disconnected: workspaces kept, title and submap hidden.
    e.handle(LuaMsg::WmUpdate(WmUpdate::Disconnected));
    let t = texts(&last(&host), "A");
    assert!(!t.contains(&"Fixture window".to_owned()), "{t:?}");
    assert!(find(&last(&host), "A", "ws-1").is_some());
}

// ---------------------------------------------------------------------------
// 3. Partial re-evaluation, sharing and no-op skip
// ---------------------------------------------------------------------------

const COUNTING: &str = r#"
renders = { ws = 0, clock = 0 }
local ws = bar.widget({
  subscribe = { "wm.workspace.*" },
  render = function(ctx)
    renders.ws = renders.ws + 1
    return bar.text("ws on " .. ctx.monitor.uuid)
  end,
})
local clock = bar.widget({
  per_monitor = false,
  subscribe = { "sys.clock.minute" },
  render = function(ctx)
    renders.clock = renders.clock + 1
    return bar.text("t" .. ctx.sys.clock.unix)
  end,
})
bar.layout(function(m) return { left = ws, right = bar.row({ clock }) } end)
"#;

#[test]
fn clock_tick_rerenders_only_the_clock_once_for_all_monitors() {
    let (mut e, host, _) = engine_with(COUNTING, two_monitors());
    assert_eq!(int_global(&e, "renders.ws"), 2, "one per monitor");
    assert_eq!(int_global(&e, "renders.clock"), 1, "shared across monitors");
    assert_eq!(host.log().snapshots.len(), 1);

    e.handle(clock(100));
    assert_eq!(int_global(&e, "renders.clock"), 2);
    assert_eq!(int_global(&e, "renders.ws"), 2);
    let s = last(&host);
    assert!(texts(&s, "A").contains(&"t100".to_owned()));
    assert!(texts(&s, "B").contains(&"t100".to_owned()));
    // The shared instance is the same node on both monitors.
    let a = nodes(&s, "A")
        .into_iter()
        .find(|n| matches!(&n.kind, NodeKind::Text { content, .. } if content == "t100"))
        .unwrap();
    let b = nodes(&s, "B")
        .into_iter()
        .find(|n| matches!(&n.kind, NodeKind::Text { content, .. } if content == "t100"))
        .unwrap();
    assert_eq!(a, b);
    assert_eq!(host.log().snapshots.len(), 2);

    // Same minute again: rendered, but the snapshot is identical, so not pushed.
    e.handle(clock(100));
    assert_eq!(int_global(&e, "renders.clock"), 3);
    assert_eq!(host.log().snapshots.len(), 2);

    // A batch of WM events renders each workspace instance once.
    e.handle(wm_events(
        wm_state("1"),
        &["workspace.active", "workspace.changed", "window.title"],
    ));
    assert_eq!(int_global(&e, "renders.ws"), 4);
    assert_eq!(int_global(&e, "renders.clock"), 3);
    // Unrelated events render nothing.
    e.handle(wm_events(wm_state("1"), &["window.title"]));
    assert_eq!(int_global(&e, "renders.ws"), 4);
}

#[test]
fn generation_moves_only_when_the_tree_changes() {
    let (mut e, host, _) = engine_with(COUNTING, two_monitors());
    e.handle(clock(1));
    let g1 = nodes(&last(&host), "A")
        .into_iter()
        .find(|n| matches!(&n.kind, NodeKind::Text { content, .. } if content == "t1"))
        .unwrap()
        .generation;
    e.handle(clock(1));
    e.handle(clock(2));
    let g2 = nodes(&last(&host), "A")
        .into_iter()
        .find(|n| matches!(&n.kind, NodeKind::Text { content, .. } if content == "t2"))
        .unwrap()
        .generation;
    assert_eq!(g2, g1 + 1);
}

#[test]
fn monitors_change_reruns_layout_and_keeps_shared_state() {
    let (mut e, host, _) = engine_with(COUNTING, vec![monitor("A", true)]);
    assert_eq!(last(&host).monitors.len(), 1);
    e.handle(LuaMsg::SetMonitors(two_monitors()));
    let s = last(&host);
    assert_eq!(s.monitors.len(), 2);
    assert!(texts(&s, "B").contains(&"ws on B".to_owned()));
    e.handle(LuaMsg::SetMonitors(vec![monitor("B", true)]));
    let s = last(&host);
    assert_eq!(s.monitors.len(), 1);
    assert_eq!(s.monitors[0].monitor_uuid, "B");
}

// ---------------------------------------------------------------------------
// 4. Handler table and stale clicks
// ---------------------------------------------------------------------------

const LIST: &str = r#"
clicked = {}
list = bar.widget({
  per_monitor = false,
  init = { items = { "a", "b", "c" } },
  subscribe = { "custom.*" },
  render = function(ctx)
    local children = {}
    for _, name in ipairs(ctx.state.items) do
      children[#children + 1] = bar.text(name, {
        id = "item-" .. name,
        on_click = function(ev)
          clicked[#clicked + 1] = name .. ":" .. ev.button
          if name == "b" then
            local rest = {}
            for _, n in ipairs(ctx.state.items) do
              if n ~= "b" then rest[#rest + 1] = n end
            end
            ctx.set("items", rest)
          end
        end,
      })
    end
    return bar.row({ children = children })
  end,
})
bar.layout(function() return { left = list } end)
"#;

#[test]
fn clicks_reach_current_handlers_and_stale_ones_are_ignored() {
    let (mut e, host, _) = engine_with(LIST, vec![monitor("A", true)]);
    let s = last(&host);
    let b = find(&s, "A", "item-b").unwrap();
    assert!(b.interactive.click);
    let id = b.widget_id;

    e.handle(click(id, "item-a"));
    e.handle(click(id, "item-b"));
    let s = last(&host);
    assert!(find(&s, "A", "item-b").is_none(), "b removed by ctx.set");
    assert!(find(&s, "A", "item-c").is_some());
    let lua = &e.state().unwrap().lua;
    let got: Vec<String> = lua.load("return clicked").eval().unwrap();
    assert_eq!(got, vec!["a:left", "b:left"]);

    // The old node is gone: its click is dropped without a trace.
    let counts = |h: &FakeHost| {
        let l = h.log();
        (l.warns.len(), l.errors.len())
    };
    let before = counts(&host);
    e.handle(click(id, "item-b"));
    e.handle(click(id, "no-such-node"));
    e.handle(click(999_999, "item-a"));
    let got: Vec<String> = e
        .state()
        .unwrap()
        .lua
        .load("return clicked")
        .eval()
        .unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(counts(&host), before);

    // An older generation of a node that still exists is still valid.
    e.handle(LuaMsg::Input(InputEvent::Click {
        monitor_uuid: "A".into(),
        widget_id: id,
        generation: 0,
        node_key: "item-c".into(),
        button: ClickButton::Right,
        modifiers: Modifiers::default(),
    }));
    let got: Vec<String> = e
        .state()
        .unwrap()
        .lua
        .load("return clicked")
        .eval()
        .unwrap();
    assert_eq!(got.len(), 2, "no right-click handler");
    e.handle(click(id, "item-c"));
    let got: Vec<String> = e
        .state()
        .unwrap()
        .lua
        .load("return clicked")
        .eval()
        .unwrap();
    assert_eq!(got.last().map(String::as_str), Some("c:left"));
}

#[test]
fn handler_tables_are_replaced_wholesale() {
    let (mut e, _host, _) = engine_with(LIST, vec![monitor("A", true)]);
    let lua = e.state().unwrap().lua.clone();
    let id = *e.state().unwrap().active.first().unwrap();
    let handlers: mlua::Table = lua.named_registry_value(api::HANDLERS).unwrap();
    let t1: mlua::Table = handlers.raw_get(id).unwrap();
    e.state_mut().unwrap();
    e.handle(click(id, "item-b"));
    let t2: mlua::Table = handlers.raw_get(id).unwrap();
    assert_ne!(t1.to_pointer(), t2.to_pointer());
    let keys: Vec<String> = t2.pairs::<String, Value>().map(|p| p.unwrap().0).collect();
    assert_eq!(keys.len(), 2);
    assert!(!keys.contains(&"item-b".to_owned()));
}

#[test]
fn duplicate_and_missing_ids_warn() {
    let (_e, host, _) = engine_with(
        r#"
        local w = bar.widget({
          render = function()
            return bar.row({
              bar.text("x", { id = "same" }),
              bar.text("y", { id = "same" }),
              bar.row({
                bar.text("1", { on_click = function() end }),
                bar.text("2", { on_click = function() end }),
              }),
            })
          end,
        })
        bar.layout(function() return { left = w } end)
        "#,
        vec![monitor("A", true)],
    );
    let warns = host.log().warns.clone();
    assert!(
        warns.iter().any(|w| w.contains("duplicate id \"same\"")),
        "{warns:?}"
    );
    assert!(warns.iter().any(|w| w.contains("have no id")), "{warns:?}");
}

// ---------------------------------------------------------------------------
// 5. Widget error isolation
// ---------------------------------------------------------------------------

const FLAKY: &str = r#"
fail = false
local bad = bar.widget({
  per_monitor = false,
  subscribe = { "custom.tick" },
  render = function(ctx)
    if fail then error("bad widget") end
    return bar.text("bad ok")
  end,
})
local good = bar.widget({
  per_monitor = false,
  subscribe = { "custom.tick" },
  init = { n = 0 },
  render = function(ctx)
    ctx.state.n = ctx.state.n + 1
    return bar.text("good " .. ctx.state.n)
  end,
})
bar.layout(function() return { left = bad, right = good } end)
"#;

fn tick(e: &mut Engine) {
    e.state()
        .unwrap()
        .lua
        .load("bar.emit('custom.tick')")
        .exec()
        .unwrap();
    // A message (any) runs the batch; a stale click is a no-op one.
    e.handle(click(0, "none"));
}

#[test]
fn a_failing_widget_keeps_its_tree_and_stops_after_five_failures() {
    let (mut e, host, _) = engine_with(FLAKY, vec![monitor("A", true)]);
    assert!(texts(&last(&host), "A").contains(&"good 1".to_owned()));
    e.state().unwrap().lua.globals().set("fail", true).unwrap();
    for i in 0..MAX_WIDGET_ERRORS {
        tick(&mut e);
        let t = texts(&last(&host), "A");
        assert!(t.contains(&"bad ok".to_owned()), "{t:?}");
        assert!(t.contains(&format!("good {}", i + 2)), "{t:?}");
    }
    let warns = host.log().warns.clone();
    assert_eq!(warns.iter().filter(|w| w.contains("bad widget")).count(), 4);
    assert!(
        host.log()
            .errors
            .iter()
            .any(|w| w.contains("bad widget") && w.contains("disabled"))
    );
    // Disabled: even once it would work again it is not rendered.
    e.state().unwrap().lua.globals().set("fail", false).unwrap();
    let renders_before = e
        .state()
        .unwrap()
        .instances
        .values()
        .map(|i| i.renders)
        .sum::<u64>();
    tick(&mut e);
    let renders_after = e
        .state()
        .unwrap()
        .instances
        .values()
        .map(|i| i.renders)
        .sum::<u64>();
    assert_eq!(renders_after, renders_before + 1, "only the good widget");
    assert!(texts(&last(&host), "A").contains(&"good 7".to_owned()));
}

#[test]
fn errors_reset_after_a_good_render_and_badges_show_without_history() {
    let (mut e, host, _) = engine_with(FLAKY, vec![monitor("A", true)]);
    let g = e.state().unwrap().lua.globals();
    for _ in 0..3 {
        g.set("fail", true).unwrap();
        tick(&mut e);
        tick(&mut e);
        g.set("fail", false).unwrap();
        tick(&mut e);
    }
    assert!(host.log().errors.is_empty(), "never 5 in a row");

    // A widget that never rendered shows the error badge alone: here through a
    // later-added monitor of a per-monitor widget.
    let (mut e, host, _) = engine_with(
        r#"
        local w = bar.widget({
          render = function(ctx)
            if ctx.monitor.uuid == "B" then error("no B") end
            return bar.text("on " .. ctx.monitor.uuid)
          end,
        })
        bar.layout(function() return { left = w } end)
        "#,
        vec![monitor("A", true)],
    );
    e.handle(LuaMsg::SetMonitors(two_monitors()));
    let s = last(&host);
    assert!(texts(&s, "A").contains(&"on A".to_owned()));
    let badge = find(&s, "B", "__error").expect("error badge");
    assert!(matches!(badge.kind, NodeKind::Text { .. }));
}

// ---------------------------------------------------------------------------
// 6. Instruction watchdog
// ---------------------------------------------------------------------------

#[test]
fn infinite_loops_are_stopped() {
    let (mut e, host, _) = engine_with(
        r#"
        spin = false
        local w = bar.widget({
          per_monitor = false,
          subscribe = { "custom.*" },
          render = function()
            if spin then while true do end end
            return bar.text("fine", { id = "t", on_click = function() while true do end end })
          end,
        })
        bar.timer(10, function() if spin then while true do end end end)
        bar.layout(function() return { left = w } end)
        "#,
        vec![monitor("A", true)],
    );
    let id = find(&last(&host), "A", "t").unwrap().widget_id;
    let start = Instant::now();
    e.handle(click(id, "t"));
    assert!(
        host.log()
            .warns
            .iter()
            .any(|w| w.contains("took longer than 30 ms"))
    );
    e.state().unwrap().lua.globals().set("spin", true).unwrap();
    tick(&mut e);
    e.fire_timers(Instant::now() + Duration::from_secs(1));
    assert!(start.elapsed() < Duration::from_secs(2));
    let warns = host.log().warns.clone();
    assert!(
        warns
            .iter()
            .any(|w| w.contains("render") && w.contains("took longer")),
        "{warns:?}"
    );
    assert!(
        warns
            .iter()
            .any(|w| w.contains("bar.timer") && w.contains("took longer")),
        "{warns:?}"
    );
    // The hook is disarmed afterwards: long but finite work outside a call is fine.
    let lua = e.state().unwrap().lua.clone();
    let n: i64 = lua
        .load("local n = 0 for i = 1, 3000000 do n = n + 1 end return n")
        .eval()
        .unwrap();
    assert_eq!(n, 3_000_000);
    assert!(texts(&last(&host), "A").contains(&"fine".to_owned()));
}

#[test]
fn a_config_that_never_finishes_fails_to_load() {
    let (e, host, _) = engine_with("while true do end", vec![monitor("A", true)]);
    assert!(host.log().errors.iter().any(|m| m.contains("took longer")));
    // Fell back to the built-in config with the error on the bar.
    assert!(e.error_banner().is_some_and(|b| b.contains("took longer")));
    assert!(!last(&host).monitors.is_empty());
}

// ---------------------------------------------------------------------------
// 7. Atomic reload
// ---------------------------------------------------------------------------

const V1: &str = r#"
bar.config({ height = 30 })
bar.exec("echo v1", function() end)
bar.timer(100, function() wm.notify("v1 timer", "") end)
local w = bar.widget({
  per_monitor = false,
  subscribe = { "sys.clock.minute" },
  render = function() return bar.text("v1") end,
})
bar.layout(function() return { left = w } end)
"#;

const V2: &str = r#"
bar.config({ height = 40 })
bar.timer(100, function() wm.notify("v2 timer", "") end)
local w = bar.widget({
  per_monitor = false,
  subscribe = { "sys.audio" },
  render = function() return bar.text("v2") end,
})
bar.layout(function() return { left = w } end)
"#;

fn notified(host: &FakeHost) -> Vec<String> {
    host.log()
        .wm
        .iter()
        .filter_map(|c| match c {
            WmCommand::Notify { title, .. } => Some(title.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn reload_swaps_state_and_stops_the_old_one() {
    let (mut e, host, path) = engine_with(V1, vec![monitor("A", true)]);
    assert_eq!(host.log().execs.len(), 1, "v1's exec ran once swapped in");
    assert_eq!(host.log().cancels, 1);
    assert_eq!(e.active_providers(), &set(&[ProviderKind::ClockMinute]));
    assert_eq!(last(&host).config.height, 30.0);

    write(&path, V2);
    e.handle(LuaMsg::Reload);
    assert_eq!(host.log().cancels, 2, "old commands cancelled");
    assert_eq!(e.active_providers(), &set(&[ProviderKind::Audio]));
    assert_eq!(
        host.log().providers.last(),
        Some(&set(&[ProviderKind::Audio]))
    );
    let s = last(&host);
    assert_eq!(s.config.height, 40.0);
    assert!(texts(&s, "A").contains(&"v2".to_owned()));

    e.fire_timers(Instant::now() + Duration::from_secs(1));
    assert_eq!(
        notified(&host),
        vec!["v2 timer".to_owned()],
        "v1 timer gone"
    );
}

#[test]
fn failed_reload_keeps_everything() {
    let (mut e, host, path) = engine_with(V1, vec![monitor("A", true)]);
    let before = last(&host);
    let pushes = host.log().snapshots.len();
    for broken in [
        "bar.config({ height = ",                                           // syntax
        "bar.config({ position = 'sideways' })",                            // bad value
        "bar.widget({ render = 1 })",                                       // bad widget
        "bar.exec('echo nope') bar.layout(function() error('layout') end)", // layout
    ] {
        write(&path, broken);
        e.handle(LuaMsg::Reload);
    }
    assert_eq!(host.log().cancels, 1, "nothing cancelled");
    assert_eq!(host.log().execs.len(), 1, "a failed load runs no effects");
    let errors = host.log().errors.clone();
    assert_eq!(errors.len(), 4, "{errors:?}");
    assert_eq!(e.active_providers(), &set(&[ProviderKind::ClockMinute]));
    // Disconnected: the error is on the bar; otherwise the bar is unchanged.
    let s = last(&host);
    assert!(
        s.error_banner
            .as_deref()
            .is_some_and(|b| b.contains("layout"))
    );
    assert_eq!(s.monitors, before.monitors);
    assert_eq!(s.config, before.config);
    assert!(host.log().snapshots.len() > pushes);
    // Old timers still run.
    e.fire_timers(Instant::now() + Duration::from_secs(1));
    assert_eq!(notified(&host), vec!["v1 timer".to_owned()]);

    // Connected: told through MeguriWM instead.
    e.handle(LuaMsg::WmUpdate(WmUpdate::Connected {
        instance: "x".into(),
        pid: 1,
    }));
    write(&path, "error('connected failure')");
    e.handle(LuaMsg::Reload);
    assert!(host.log().wm.iter().any(|c| matches!(
        c,
        WmCommand::Notify { title, body } if title.contains("config error") && body.contains("connected failure")
    )));

    // A good reload clears the banner.
    write(&path, V2);
    e.handle(LuaMsg::Reload);
    assert_eq!(last(&host).error_banner, None);
}

#[test]
fn reload_watches_required_files() {
    let dir = temp_dir();
    write(
        &dir.join("parts/clock.lua"),
        "return { label = 'from module' }",
    );
    let main = dir.join("meguribar.lua");
    write(
        &main,
        r#"
        local m = require("parts.clock")
        local w = bar.widget({ render = function() return bar.text(m.label) end })
        bar.layout(function() return { left = w } end)
        "#,
    );
    let host = FakeHost::default();
    let e = Engine::new(
        ConfigSource::file(main.clone()),
        Rc::new(host.clone()),
        limits(),
        vec![monitor("A", true)],
    );
    assert!(texts(&last(&host), "A").contains(&"from module".to_owned()));
    let paths = e.watch_paths();
    assert!(paths.contains(&main));
    assert!(paths.contains(&dir.join("parts/clock.lua")), "{paths:?}");
}

#[test]
fn watcher_reloads_on_save() {
    let dir = temp_dir();
    let path = dir.join("meguribar.lua");
    write(&path, V1);
    let host = FakeHost::default();
    let rt = LuaRuntime::start(
        ConfigSource::file(path.clone()),
        host.clone(),
        RuntimeOptions {
            watch: true,
            limits: limits(),
            monitors: vec![monitor("A", true)],
        },
    )
    .unwrap();
    let wait = |f: &dyn Fn(&Log) -> bool| {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if f(&host.log()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    };
    assert!(wait(&|l| l
        .snapshots
        .iter()
        .any(|s| texts(s, "A").contains(&"v1".to_owned()))));
    // Give the watch a moment to register before saving.
    std::thread::sleep(Duration::from_millis(50));
    write(&path, V2);
    assert!(
        wait(&|l| l
            .snapshots
            .iter()
            .any(|s| texts(s, "A").contains(&"v2".to_owned()))),
        "reloaded on save"
    );
    rt.shutdown();
}

#[test]
fn runtime_thread_runs_timers_and_messages() {
    let host = FakeHost::default();
    let rt = LuaRuntime::start(
        ConfigSource::builtin(),
        host.clone(),
        RuntimeOptions {
            watch: false,
            limits: limits(),
            monitors: vec![monitor("A", true)],
        },
    )
    .unwrap();
    rt.send(clock(1_700_000_000));
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if host
            .log()
            .snapshots
            .iter()
            .any(|s| texts(s, "A").contains(&"E M/d HH:mm@1700000000".to_owned()))
        {
            break;
        }
        assert!(Instant::now() < until, "clock tick rendered");
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(rt);
}

// ---------------------------------------------------------------------------
// 8. Effects: exec, wm, sys
// ---------------------------------------------------------------------------

#[test]
fn exec_callbacks_and_effects_reach_the_host() {
    let (mut e, host, _) = engine_with(
        r#"
        bar.config({ env = { FOO = "bar" } })
        local status
        status = bar.widget({
          per_monitor = false,
          init = { out = "pending" },
          render = function(ctx)
            return bar.text(ctx.state.out, {
              id = "status",
              on_click = function()
                bar.exec("git status --short", { key = "git", timeout_ms = 3000, dedupe = "restart" },
                  function(res)
                    status:set("out", res.ok and res.stdout or ("failed " .. tostring(res.code)))
                  end)
              end,
              on_right_click = function()
                wm.dispatch("workspace", { id = "3", follow = true, list = { 1, 2 } })
                sys.audio.set(150)
                sys.audio.step(-5)
              end,
            })
          end,
        })
        bar.layout(function() return { left = status } end)
        "#,
        vec![monitor("A", true)],
    );
    let id = find(&last(&host), "A", "status").unwrap().widget_id;
    e.handle(click(id, "status"));
    let req = host.log().execs.last().cloned().expect("exec submitted");
    assert_eq!(req.cmd, "git status --short");
    assert_eq!(req.key.as_deref(), Some("git"));
    assert_eq!(req.timeout_ms, 3000);
    assert_eq!(req.dedupe, ExecDedupe::Restart);
    assert_eq!(req.env.get("FOO").map(String::as_str), Some("bar"));

    e.handle(LuaMsg::ExecResult(ExecResult {
        id: req.id,
        ok: true,
        code: Some(0),
        stdout: " M src/lib.rs".into(),
        stderr: String::new(),
        timed_out: false,
        dropped: false,
    }));
    assert!(texts(&last(&host), "A").contains(&" M src/lib.rs".to_owned()));
    // Delivered once: the callback is gone.
    let exec: mlua::Table = e
        .state()
        .unwrap()
        .lua
        .named_registry_value::<mlua::Table>(api::INTERNAL)
        .unwrap()
        .get("exec")
        .unwrap();
    assert_eq!(exec.pairs::<Value, Value>().count(), 0);
    let pushes = host.log().snapshots.len();
    e.handle(LuaMsg::ExecResult(ExecResult {
        id: req.id,
        ok: false,
        code: Some(1),
        stdout: String::new(),
        stderr: String::new(),
        timed_out: false,
        dropped: false,
    }));
    assert_eq!(host.log().snapshots.len(), pushes);

    e.handle(LuaMsg::Input(InputEvent::Click {
        monitor_uuid: "A".into(),
        widget_id: id,
        generation: 1,
        node_key: "status".into(),
        button: ClickButton::Right,
        modifiers: Modifiers::default(),
    }));
    assert_eq!(
        host.log().wm.last(),
        Some(&WmCommand::Dispatch {
            name: "workspace".into(),
            args: serde_json::json!({ "id": "3", "follow": true, "list": [1, 2] }),
        })
    );
    assert_eq!(
        host.log().audio,
        vec!["set 100".to_owned(), "step -5".to_owned()]
    );
}

#[test]
fn timers_emit_and_listeners() {
    let (mut e, host, _) = engine_with(
        r#"
        seen = {}
        wm.on("wm.workspace.*", function(name, data)
          seen[#seen + 1] = name .. ":" .. tostring(data.connected)
        end)
        wm.on("custom.*", function(name, data) seen[#seen + 1] = name .. "=" .. data end)
        local count = bar.widget({
          per_monitor = false,
          init = { n = 0 },
          subscribe = { "custom.bump" },
          render = function(ctx) return bar.text("n=" .. ctx.state.n) end,
        })
        local t
        t = bar.timer(50, function()
          bar.emit("custom.bump", "x")
          count:set("n", 1)
          t:cancel()
        end)
        bar.layout(function() return { left = count } end)
        "#,
        vec![monitor("A", true)],
    );
    assert!(e.next_deadline().is_some());
    assert_eq!(
        e.fire_timers(Instant::now() + Duration::from_millis(100)),
        1
    );
    e.flush();
    assert!(texts(&last(&host), "A").contains(&"n=1".to_owned()));
    // Cancelled: never again.
    assert_eq!(e.fire_timers(Instant::now() + Duration::from_secs(10)), 0);
    assert_eq!(e.next_deadline(), None);

    e.handle(wm_events(
        wm_state("1"),
        &["workspace.active", "window.title"],
    ));
    let seen: Vec<String> = e.state().unwrap().lua.load("return seen").eval().unwrap();
    assert_eq!(seen, vec!["custom.bump=x", "wm.workspace.active:false"]);
    assert!(global(&e, "seen") != Value::Nil);
}

#[test]
fn layout_nodes_and_options_convert() {
    let (_e, host, _) = engine_with(
        r##"
        bar.config({ font = { size = 13, weight = "semibold" }, margin = { x = 6, y = 2 } })
        local w = bar.widget({
          per_monitor = false,
          render = function()
            return bar.col({
              id = "root",
              padding = { 1, 2, 3, 4 },
              margin = 5,
              align_items = "center",
              justify_content = "space-between",
              overflow = "hidden",
              gradient = { angle = 180, stops = { { 0, "#000" }, { 1, "#fff" } } },
              border_color = "#ff0000",
              border_width = 1,
              opacity = 0.5,
              backdrop = { kind = "glass", style = "clear", tint = "#00ff0080" },
              transition = 0.2,
              priority = 3,
              bar.text("t", { size = 15, italic = true, letter_spacing = 1, color = "#123456" }),
              bar.icon("sf:wifi", { color = "#abcdef" }),
              bar.spacer(),
              bar.box({ backdrop = { kind = "blur", material = "menu" }, "inline" }),
            })
          end,
        })
        bar.layout(function(m)
          return bar.row({ id = "custom", w, bar.notch(), bar.text(m.name) })
        end)
        "##,
        vec![monitor("A", true)],
    );
    let errors = host.log().errors.clone();
    assert!(errors.is_empty(), "{errors:?}");
    let s = last(&host);
    assert_eq!(s.config.margin, Edges::xy(6.0, 2.0));
    assert!(matches!(&s.monitors[0].root, MonitorRoot::Custom(n) if n.key == "custom"));
    let root = find(&s, "A", "root").unwrap();
    assert_eq!(root.layout.direction, FlexDirection::Column);
    assert_eq!(
        root.layout.padding,
        Edges {
            top: 1.0,
            right: 2.0,
            bottom: 3.0,
            left: 4.0
        }
    );
    assert_eq!(root.layout.margin, Edges::uniform(5.0));
    assert_eq!(root.layout.align_items, Some(AlignItems::Center));
    assert_eq!(
        root.layout.justify_content,
        Some(JustifyContent::SpaceBetween)
    );
    assert!(root.layout.overflow_hidden);
    assert_eq!(root.layout.priority, 3);
    assert_eq!(root.style.gradient.as_ref().unwrap().stops.len(), 2);
    assert_eq!(root.style.opacity, Some(0.5));
    assert_eq!(root.transition, Some(TransitionSpec { duration_s: 0.2 }));
    assert_eq!(
        root.backdrop,
        Backdrop::Glass {
            style: GlassStyle::Clear,
            tint: Color::parse_hex("#00ff0080")
        }
    );
    let all = nodes(&s, "A");
    let text = all
        .iter()
        .find(|n| matches!(&n.kind, NodeKind::Text { content, .. } if content == "t"))
        .unwrap();
    match &text.kind {
        NodeKind::Text { font, .. } => {
            assert_eq!(font.size, 15.0);
            assert_eq!(font.weight, FontWeight::Semibold, "from bar.config");
            assert!(font.italic);
            assert_eq!(font.letter_spacing, 1.0);
        }
        _ => unreachable!(),
    }
    assert_eq!(text.style.text_color, Color::parse_hex("#123456"));
    let icon = all
        .iter()
        .find(|n| matches!(n.kind, NodeKind::Icon { .. }))
        .unwrap();
    assert_eq!(icon.style.icon_color, Color::parse_hex("#abcdef"));
    assert!(
        all.iter()
            .any(|n| n.kind == NodeKind::Spacer && n.layout.flex_grow == 1.0)
    );
    assert!(all.iter().any(|n| n.kind == NodeKind::Notch));
    assert!(all.iter().any(|n| n.backdrop
        == Backdrop::Blur {
            material: BlurMaterial::Menu
        }));
    assert!(texts(&s, "A").contains(&"inline".to_owned()));
    assert!(texts(&s, "A").contains(&"A".to_owned()));
}

// ---------------------------------------------------------------------------
// 9. Review fixes
// ---------------------------------------------------------------------------

fn wait_for(f: impl Fn() -> bool, within: Duration) -> bool {
    let until = Instant::now() + within;
    while Instant::now() < until {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    f()
}

fn connect(e: &mut Engine) {
    e.handle(LuaMsg::WmUpdate(WmUpdate::Connected {
        instance: "x".into(),
        pid: 1,
    }));
    e.handle(LuaMsg::WmUpdate(WmUpdate::StateReset {
        seq: 1,
        state: Box::new(wm_state("1")),
    }));
}

const ASSUMES_A_WINDOW: &str = r#"
local title = bar.widget({
  per_monitor = false,
  subscribe = { "wm.state.reset" },
  render = function(ctx)
    return bar.text(ctx.wm.focused_window.title, { id = "title" })
  end,
})
local other = bar.widget({
  per_monitor = false,
  render = function() return bar.text("user config") end,
})
bar.layout(function() return { left = title, right = other } end)
"#;

#[test]
fn a_widget_failing_its_first_render_keeps_the_user_config() {
    let (mut e, host, _) = engine_with(ASSUMES_A_WINDOW, vec![monitor("A", true)]);
    let s = last(&host);
    assert!(
        texts(&s, "A").contains(&"user config".to_owned()),
        "not default.lua"
    );
    assert_eq!(e.error_banner(), None);
    assert!(
        find(&s, "A", "__error").is_some(),
        "the widget shows the badge"
    );
    assert!(host.log().errors.is_empty(), "{:?}", host.log().errors);
    let warns = host.log().warns.clone();
    assert!(warns.iter().any(|w| w.contains("failure 1/5")), "{warns:?}");
    let failing = e
        .state()
        .unwrap()
        .instances
        .values()
        .find(|i| i.errors == 1)
        .expect("its failure counted");
    assert!(!failing.disabled);

    connect(&mut e);
    let s = last(&host);
    assert!(texts(&s, "A").contains(&"Fixture window".to_owned()));
    assert!(find(&s, "A", "__error").is_none(), "recovered");
    assert!(e.state().unwrap().instances.values().all(|i| i.errors == 0));

    // `meguribar config check` stays strict.
    let d = temp_dir();
    let p = d.join("c.lua");
    write(&p, ASSUMES_A_WINDOW);
    let err = check_config(Some(&p)).unwrap_err();
    assert!(err.contains("focused_window"), "{err}");
}

#[test]
fn a_reload_with_a_failing_widget_is_swapped_in() {
    let (mut e, host, path) = engine_with(V1, vec![monitor("A", true)]);
    write(&path, ASSUMES_A_WINDOW);
    e.handle(LuaMsg::Reload);
    assert_eq!(host.log().cancels, 2, "swapped in");
    let s = last(&host);
    assert!(texts(&s, "A").contains(&"user config".to_owned()));
    assert!(find(&s, "A", "__error").is_some());
}

const SPIN: &str = r#"
local w = bar.widget({
  per_monitor = false,
  render = function()
    return bar.row({
      bar.text("co", { id = "co", on_click = function()
        coroutine.wrap(function() while true do end end)()
      end }),
      bar.text("pc", { id = "pc", on_click = function()
        while true do pcall(function() while true do end end) end
      end }),
      bar.text("re", { id = "re", on_click = function()
        local co = coroutine.create(function() while true do end end)
        while true do coroutine.resume(co) end
      end }),
      bar.text("swallow", { id = "swallow", on_click = function()
        pcall(function() while true do end end)
        swallowed = true
      end }),
    })
  end,
})
bar.layout(function() return { left = w } end)
"#;

#[test]
fn the_watchdog_reaches_coroutines_and_survives_pcall() {
    let (mut e, host, _) = engine_with(SPIN, vec![monitor("A", true)]);
    let id = find(&last(&host), "A", "co").unwrap().widget_id;
    for key in ["co", "pc", "re", "swallow"] {
        let before = host.log().warns.len();
        let start = Instant::now();
        e.handle(click(id, key));
        let took = start.elapsed();
        assert!(took < Duration::from_secs(1), "{key} took {took:?}");
        let warns = host.log().warns[before..].to_vec();
        assert!(
            warns
                .iter()
                .any(|w| w.contains("click handler") && w.contains("took longer than 30 ms")),
            "{key}: {warns:?}"
        );
    }
    assert_eq!(global(&e, "swallowed"), Value::Nil, "never got past pcall");
    // Disarmed again: plain pcall works outside a guarded call.
    let lua = e.state().unwrap().lua.clone();
    let ok: bool = lua
        .load("return (pcall(function() error('x') end)) == false")
        .eval()
        .unwrap();
    assert!(ok);
}

#[test]
fn dropped_exec_results_free_the_callback_without_calling_it() {
    let (mut e, host, _) = engine_with(
        r#"
        called = false
        id = bar.exec("sleep 10", { key = "k", dedupe = "restart" }, function() called = true end)
        local w = bar.widget({ render = function() return bar.text("x") end })
        bar.layout(function() return { left = w } end)
        "#,
        vec![monitor("A", true)],
    );
    let id = int_global(&e, "id") as u64;
    let exec = |e: &Engine| -> usize {
        e.state()
            .unwrap()
            .lua
            .named_registry_value::<mlua::Table>(api::INTERNAL)
            .unwrap()
            .get::<mlua::Table>("exec")
            .unwrap()
            .pairs::<Value, Value>()
            .count()
    };
    assert_eq!(exec(&e), 1);
    let pushes = host.log().snapshots.len();
    e.handle(LuaMsg::ExecResult(ExecResult::dropped(id)));
    assert_eq!(exec(&e), 0, "reclaimed");
    assert_eq!(global(&e, "called"), Value::Boolean(false));
    assert_eq!(host.log().snapshots.len(), pushes);
    assert!(host.log().warns.is_empty(), "{:?}", host.log().warns);
}

#[test]
fn huge_and_invalid_timer_intervals_do_not_panic() {
    let (e, host, _) = engine_with(
        r#"
        big = bar.timer(1e300, function() end)
        ok_nan = pcall(bar.timer, 0/0, function() end)
        ok_inf = pcall(bar.timer, math.huge, function() end)
        ok_neg = pcall(bar.timer, -1, function() end)
        local w = bar.widget({ render = function() return bar.text("x") end })
        bar.layout(function() return { left = w } end)
        "#,
        vec![monitor("A", true)],
    );
    assert!(host.log().errors.is_empty(), "{:?}", host.log().errors);
    for k in ["ok_nan", "ok_inf", "ok_neg"] {
        assert_eq!(global(&e, k), Value::Boolean(false), "{k}");
    }
    let at = e.next_deadline().expect("the big timer");
    let away = at.saturating_duration_since(Instant::now());
    assert!(away > Duration::from_secs(364 * 24 * 3600), "{away:?}");
    assert!(away <= Duration::from_secs(365 * 24 * 3600));
}

const CHAIN: &str = r#"
steps = 0
wm.on("custom.step", function(_, n)
  steps = n
  if n < 12 then bar.emit("custom.step", n + 1) end
end)
local w = bar.widget({
  per_monitor = false,
  subscribe = { "custom.step" },
  render = function() return bar.text("step " .. steps) end,
})
bar.layout(function() return { left = w } end)
bar.emit("custom.step", 1)
"#;

#[test]
fn long_emit_chains_finish_over_several_flushes() {
    let (mut e, host, _) = engine_with(CHAIN, vec![monitor("A", true)]);
    assert!(int_global(&e, "steps") < 12);
    assert!(e.has_pending_work());
    let mut flushes = 0;
    while e.flush() {
        flushes += 1;
        assert!(flushes < 10, "bounded");
    }
    assert_eq!(int_global(&e, "steps"), 12);
    assert!(texts(&last(&host), "A").contains(&"step 12".to_owned()));
    assert!(!e.has_pending_work());
}

#[test]
fn the_runtime_thread_keeps_going_with_a_long_emit_chain() {
    let dir = temp_dir();
    let path = dir.join("meguribar.lua");
    write(&path, CHAIN);
    let host = FakeHost::default();
    let rt = LuaRuntime::start(
        ConfigSource::file(path),
        host.clone(),
        RuntimeOptions {
            watch: false,
            limits: limits(),
            monitors: vec![monitor("A", true)],
        },
    )
    .unwrap();
    assert!(
        wait_for(
            || host
                .log()
                .snapshots
                .iter()
                .any(|s| texts(s, "A").contains(&"step 12".to_owned())),
            Duration::from_secs(5)
        ),
        "no message needed"
    );
    rt.shutdown();
}

#[test]
fn failing_widgets_mark_the_kept_tree_and_disabled_ones_go_quiet() {
    let (mut e, host, _) = engine_with(
        r#"
        fail = false
        clicks = 0
        local bad = bar.widget({
          per_monitor = false,
          subscribe = { "custom.tick", "sys.battery" },
          render = function()
            if fail then error("bad widget") end
            return bar.text("bad ok", { id = "bad", on_click = function() clicks = clicks + 1 end })
          end,
        })
        local clock = bar.widget({
          per_monitor = false,
          subscribe = { "sys.clock.minute" },
          render = function() return bar.text("clock") end,
        })
        bar.layout(function() return { left = bad, right = clock } end)
        "#,
        vec![monitor("A", true)],
    );
    assert_eq!(
        e.active_providers(),
        &set(&[ProviderKind::Battery, ProviderKind::ClockMinute])
    );
    let id = find(&last(&host), "A", "bad").unwrap().widget_id;
    assert!(find(&last(&host), "A", "__error").is_none());
    e.state().unwrap().lua.globals().set("fail", true).unwrap();
    tick(&mut e);
    let s = last(&host);
    assert!(find(&s, "A", "bad").is_some(), "kept");
    let badge = find(&s, "A", "__error").expect("marked");
    assert_eq!(badge.widget_id, id);
    // Still clickable while it is only failing.
    e.handle(click(id, "bad"));
    assert_eq!(int_global(&e, "clicks"), 1);

    for _ in 1..MAX_WIDGET_ERRORS {
        tick(&mut e);
    }
    assert!(e.state().unwrap().instances[&id].disabled);
    e.handle(click(id, "bad"));
    assert_eq!(int_global(&e, "clicks"), 1, "stale handler gone");
    assert_eq!(e.active_providers(), &set(&[ProviderKind::ClockMinute]));
    assert_eq!(
        host.log().providers.last(),
        Some(&set(&[ProviderKind::ClockMinute]))
    );
}

#[test]
fn missing_watch_targets_are_seen_through_their_ancestors() {
    let d = temp_dir();
    let target = d.join("config/meguribar/meguribar.lua");
    let n = Arc::new(AtomicUsize::new(0));
    let count = n.clone();
    let w = ConfigWatch::spawn(move || {
        count.fetch_add(1, Ordering::SeqCst);
    })
    .unwrap();
    w.set(vec![target.clone()]);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::thread::sleep(QUIET * 4);
    assert_eq!(
        n.load(Ordering::SeqCst),
        0,
        "a directory alone is no change"
    );
    std::fs::write(&target, "-- new").unwrap();
    assert!(
        wait_for(|| n.load(Ordering::SeqCst) > 0, Duration::from_secs(3)),
        "the config written later is seen"
    );
    let seen = n.load(Ordering::SeqCst);
    std::fs::write(d.join("config/unrelated"), "x").unwrap();
    std::thread::sleep(QUIET * 4);
    assert_eq!(n.load(Ordering::SeqCst), seen, "unrelated files ignored");
}

#[test]
fn swapping_a_config_symlink_is_seen() {
    let d = temp_dir();
    let (one, two) = (d.join("store/one.lua"), d.join("store/two.lua"));
    write(&one, "-- one");
    write(&two, "-- two");
    let link = d.join("cfg/meguribar.lua");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&one, &link).unwrap();
    let n = Arc::new(AtomicUsize::new(0));
    let count = n.clone();
    let w = ConfigWatch::spawn(move || {
        count.fetch_add(1, Ordering::SeqCst);
    })
    .unwrap();
    w.set(vec![link.clone()]);
    let tmp = d.join("cfg/.meguribar.lua.tmp");
    std::os::unix::fs::symlink(&two, &tmp).unwrap();
    std::fs::rename(&tmp, &link).unwrap();
    assert!(
        wait_for(|| n.load(Ordering::SeqCst) > 0, Duration::from_secs(3)),
        "link swapped"
    );
}

#[test]
fn modules_not_found_are_watched_where_they_would_be() {
    let (e, _host, path) = engine_with(
        r#"
        local ok = pcall(require, "parts.later")
        local w = bar.widget({ render = function() return bar.text("x") end })
        bar.layout(function() return { left = w } end)
        "#,
        vec![monitor("A", true)],
    );
    let dir = path.parent().unwrap();
    let paths = e.watch_paths();
    assert!(paths.contains(&dir.join("parts/later.lua")), "{paths:?}");
    assert!(
        paths.contains(&dir.join("parts/later/init.lua")),
        "{paths:?}"
    );

    // A config that fails on it watches it too, and loads once it exists.
    let (mut e, host, path) = engine_with("require('later')", vec![monitor("A", true)]);
    let dir = path.parent().unwrap().to_path_buf();
    assert!(e.error_banner().is_some());
    assert!(e.watch_paths().contains(&dir.join("later.lua")));
    write(&dir.join("later.lua"), "return 1");
    write(
        &path,
        "require('later')\nlocal w = bar.widget({ render = function() return bar.text('fixed') end })\n\
         bar.layout(function() return { left = w } end)",
    );
    e.handle(LuaMsg::Reload);
    assert!(texts(&last(&host), "A").contains(&"fixed".to_owned()));
}

#[test]
fn popen_and_execute_are_disabled() {
    let (e, _host, _) = engine_with(
        r#"
        ok1, e1 = pcall(io.popen, "echo hi")
        ok2, e2 = pcall(os.execute, "true")
        local w = bar.widget({ render = function() return bar.text("x") end })
        bar.layout(function() return { left = w } end)
        "#,
        vec![monitor("A", true)],
    );
    assert_eq!(global(&e, "ok1"), Value::Boolean(false));
    assert_eq!(global(&e, "ok2"), Value::Boolean(false));
    let lua = &e.state().unwrap().lua;
    let e1: String = lua.load("return tostring(e1)").eval().unwrap();
    let e2: String = lua.load("return tostring(e2)").eval().unwrap();
    assert!(
        e1.contains("io.popen is disabled") && e1.contains("bar.exec"),
        "{e1}"
    );
    assert!(e2.contains("os.execute is disabled"), "{e2}");
}

#[test]
fn table_init_is_copied_per_monitor_and_init_failures_stay_local() {
    let (mut e, host, _) = engine_with(
        r#"
        local list = bar.widget({
          init = { items = {} },
          subscribe = { "custom.add" },
          render = function(ctx)
            if ctx.monitor.uuid == "A" and #ctx.state.items == 0 then
              table.insert(ctx.state.items, "only A")
            end
            return bar.text(ctx.monitor.uuid .. "=" .. #ctx.state.items)
          end,
        })
        local picky = bar.widget({
          init = function(m)
            if m.uuid == "B" then error("no B for me") end
            return { n = 1 }
          end,
          render = function(ctx) return bar.text("picky " .. tostring(ctx.state.n)) end,
        })
        bar.layout(function() return { left = list, right = picky } end)
        "#,
        two_monitors(),
    );
    let s = last(&host);
    assert!(texts(&s, "A").contains(&"A=1".to_owned()));
    assert!(
        texts(&s, "B").contains(&"B=0".to_owned()),
        "{:?}",
        texts(&s, "B")
    );
    // B's picky instance runs on an empty state, marked; A's is untouched.
    assert!(texts(&s, "A").contains(&"picky 1".to_owned()));
    assert!(find(&s, "A", "__error").is_none());
    assert!(texts(&s, "B").contains(&"picky nil".to_owned()));
    assert!(find(&s, "B", "__error").is_some());
    assert!(host.log().warns.iter().any(|w| w.contains("no B for me")));

    // The same on a monitor connected later: its layout still shows.
    e.handle(LuaMsg::SetMonitors(vec![
        monitor("A", true),
        monitor("B", false),
        monitor("C-B", false),
    ]));
    let s = last(&host);
    assert_eq!(s.monitors.len(), 3);
    assert!(texts(&s, "C-B").contains(&"C-B=0".to_owned()));
}

#[test]
fn wm_on_returns_a_handle_and_render_time_calls_warn() {
    let (mut e, host, _) = engine_with(
        r#"
        seen = 0
        local h = wm.on("custom.ping", function() seen = seen + 1 end)
        local w = bar.widget({
          per_monitor = false,
          subscribe = { "custom.ping" },
          render = function()
            if seen == 1 then
              h:off()
              wm.on("custom.other", function() end)
              bar.timer(1000, function() end)
            end
            return bar.text("seen " .. seen)
          end,
        })
        bar.layout(function() return { left = w } end)
        "#,
        vec![monitor("A", true)],
    );
    let ping = |e: &mut Engine| {
        e.state()
            .unwrap()
            .lua
            .load("bar.emit('custom.ping')")
            .exec()
            .unwrap();
        e.handle(click(0, "none"));
    };
    ping(&mut e);
    ping(&mut e);
    ping(&mut e);
    assert_eq!(int_global(&e, "seen"), 1, "off");
    let warns = host.log().warns.clone();
    assert_eq!(
        warns
            .iter()
            .filter(|w| w.contains("wm.on inside render"))
            .count(),
        1,
        "{warns:?}"
    );
    assert!(warns.iter().any(|w| w.contains("bar.timer inside render")));
}

#[test]
fn a_connected_reload_failure_clears_the_old_banner() {
    let (mut e, host, path) = engine_with("error('at start')", vec![monitor("A", true)]);
    assert!(e.error_banner().is_some_and(|b| b.contains("at start")));
    connect(&mut e);
    write(&path, "error('later')");
    e.handle(LuaMsg::Reload);
    assert_eq!(e.error_banner(), None);
    assert_eq!(last(&host).error_banner, None);
    assert!(host.log().wm.iter().any(|c| matches!(
        c,
        WmCommand::Notify { body, .. } if body.contains("later")
    )));
}

#[test]
fn default_volume_icon_and_inverted_scroll() {
    let host = FakeHost::default();
    let mut e = Engine::new(
        ConfigSource::builtin(),
        Rc::new(host.clone()),
        limits(),
        vec![monitor("A", true)],
    );
    let icon = |h: &FakeHost| {
        nodes(&last(h), "A").into_iter().find_map(|n| match n.kind {
            NodeKind::Icon {
                source: IconSource::SfSymbol(s),
                ..
            } if s.starts_with("speaker") => Some(s),
            _ => None,
        })
    };
    e.handle(LuaMsg::ProviderEvent(ProviderEvent::Audio(AudioData {
        percent: None,
        muted: false,
        settable: true,
        device_name: "USB DAC".into(),
    })));
    assert_eq!(icon(&host).as_deref(), Some("speaker.fill"));
    let vol = find(&last(&host), "A", "volume").unwrap();
    for inverted in [false, true] {
        e.handle(LuaMsg::Input(InputEvent::Scroll {
            monitor_uuid: "A".into(),
            widget_id: vol.widget_id,
            generation: 1,
            node_key: "volume".into(),
            steps: 1,
            inverted,
            modifiers: Modifiers::default(),
        }));
    }
    assert_eq!(
        host.log().audio,
        vec!["step 5".to_owned(), "step -5".to_owned()]
    );
}

const STATS: &str = r#"
local w = bar.widget({
  per_monitor = false,
  subscribe = { "sys.cpu", "sys.memory", "sys.disk", "sys.gpu" },
  render = function(ctx)
    local s = ctx.sys
    local function pct(t) return t and string.format("%.0f", t.percent) or "-" end
    return bar.text(string.format("c%s m%s/%d d%s g%s %s", pct(s.cpu), pct(s.memory),
      s.memory and math.tointeger(s.memory.total) or 0, pct(s.disk), pct(s.gpu),
      s.memory and s.memory.pressure or "-"))
  end,
})
bar.layout(function() return { left = w } end)
"#;

#[test]
fn stats_reach_ctx_sys_and_start_their_providers() {
    let (mut e, host, _) = engine_with(STATS, vec![monitor("A", true)]);
    assert_eq!(
        e.active_providers(),
        &set(&[
            ProviderKind::Cpu,
            ProviderKind::Memory,
            ProviderKind::Disk,
            ProviderKind::Gpu
        ])
    );
    assert!(texts(&last(&host), "A").contains(&"c- m-/0 d- g- -".to_owned()));
    e.handle(LuaMsg::ProviderEvent(ProviderEvent::Cpu(CpuData {
        percent: 12.4,
        user: 8.0,
        system: 4.4,
        idle: 87.6,
        cores: 8,
    })));
    e.handle(LuaMsg::ProviderEvent(ProviderEvent::Memory(MemoryData {
        total: 16 << 30,
        used: 8 << 30,
        percent: 50.0,
        pressure: MemoryPressure::Warn,
        ..MemoryData::default()
    })));
    e.handle(LuaMsg::ProviderEvent(ProviderEvent::Disk(Some(DiskData {
        total: 100,
        used: 81,
        free: 19,
        percent: 81.0,
    }))));
    e.handle(LuaMsg::ProviderEvent(ProviderEvent::Gpu(Some(GpuData {
        percent: 33.0,
        ..GpuData::default()
    }))));
    let t = texts(&last(&host), "A");
    assert!(
        t.contains(&format!("c12 m50/{} d81 g33 warn", 16u64 << 30)),
        "{t:?}"
    );
    e.handle(LuaMsg::ProviderEvent(ProviderEvent::Gpu(None)));
    let t = texts(&last(&host), "A");
    assert!(t.iter().any(|s| s.contains(" g- ")), "{t:?}");
}

#[test]
fn restarted_cpu_reads_nil_until_its_first_sample() {
    let (mut e, host, path) = engine_with(STATS, vec![monitor("A", true)]);
    e.handle(LuaMsg::ProviderEvent(ProviderEvent::Cpu(CpuData {
        percent: 42.0,
        ..CpuData::default()
    })));
    assert!(
        texts(&last(&host), "A")
            .iter()
            .any(|t| t.starts_with("c42 "))
    );
    write(&path, V2);
    e.handle(LuaMsg::Reload);
    assert!(!e.active_providers().contains(&ProviderKind::Cpu));
    write(&path, STATS);
    e.handle(LuaMsg::Reload);
    assert!(e.active_providers().contains(&ProviderKind::Cpu));
    let t = texts(&last(&host), "A");
    assert!(t.iter().any(|t| t.starts_with("c- ")), "{t:?}");
}

const NETWORK: &str = r#"
local w = bar.widget({
  per_monitor = false,
  subscribe = { "sys.network" },
  render = function(ctx)
    local n = ctx.sys.network
    if not n then return bar.text("net -") end
    return bar.text(string.format("%s u%.0f d%.0f s%d r%d", n.interface, n.up, n.down,
      math.tointeger(n.sent), math.tointeger(n.received)))
  end,
})
bar.layout(function() return { left = w } end)
"#;

#[test]
fn network_reaches_ctx_sys_and_reads_nil_after_a_restart() {
    let (mut e, host, path) = engine_with(NETWORK, vec![monitor("A", true)]);
    assert_eq!(e.active_providers(), &set(&[ProviderKind::Network]));
    assert!(texts(&last(&host), "A").contains(&"net -".to_owned()));
    e.handle(LuaMsg::ProviderEvent(ProviderEvent::Network(Some(
        NetworkData {
            interface: "en0".into(),
            up: 1500.4,
            down: 2_000_000.0,
            sent: 10,
            received: 20,
        },
    ))));
    let t = texts(&last(&host), "A");
    assert!(
        t.contains(&"en0 u1500 d2000000 s10 r20".to_owned()),
        "{t:?}"
    );
    e.handle(LuaMsg::ProviderEvent(ProviderEvent::Network(None)));
    assert!(texts(&last(&host), "A").contains(&"net -".to_owned()));

    e.handle(LuaMsg::ProviderEvent(ProviderEvent::Network(Some(
        NetworkData {
            interface: "en0".into(),
            ..NetworkData::default()
        },
    ))));
    write(&path, V2);
    e.handle(LuaMsg::Reload);
    assert!(!e.active_providers().contains(&ProviderKind::Network));
    // One sent just before the provider stopped is dropped.
    e.handle(LuaMsg::ProviderEvent(ProviderEvent::Network(Some(
        NetworkData {
            interface: "late".into(),
            ..NetworkData::default()
        },
    ))));
    write(&path, NETWORK);
    e.handle(LuaMsg::Reload);
    let t = texts(&last(&host), "A");
    assert!(t.contains(&"net -".to_owned()), "{t:?}");
}

#[test]
fn intervals_are_read_clamped_and_sent_before_providers() {
    let (mut e, host, path) = engine_with(
        &format!(
            "bar.config({{ intervals = {{ cpu = 1000, disk = 5.5, gpu = 1, memory = 1e12, network = 500, net = 3 }} }})\n{STATS}"
        ),
        vec![monitor("A", true)],
    );
    let want = StatsIntervals {
        cpu_ms: 1000,
        memory_ms: StatsIntervals::MAX_MS,
        gpu_ms: StatsIntervals::MIN_MS,
        disk_ms: StatsIntervals::MIN_MS,
        network_ms: 500,
    };
    assert_eq!(host.log().intervals, vec![want]);
    assert!(
        host.log().warns.iter().any(|w| w.contains("intervals.net")),
        "{:?}",
        host.log().warns
    );

    // Left out of the config: back to the defaults.
    write(&path, STATS);
    e.handle(LuaMsg::Reload);
    assert_eq!(host.log().intervals, vec![want, StatsIntervals::default()]);

    write(&path, "bar.config({ intervals = { cpu = \"fast\" } })");
    e.handle(LuaMsg::Reload);
    assert_eq!(host.log().intervals.len(), 2, "a failed load keeps the old");
}
