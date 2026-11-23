//! The `bar`, `wm` and `sys` globals, and the Rust-side state they share with
//! the runtime through the Lua state's app data.
//!
//! No Lua function is ever held from Rust: everything callable lives in the
//! hidden [`INTERNAL`] table (or `__meguribar_handlers`), so dropping a table or
//! the whole state is all it takes to free it.

use std::{
    cell::Cell,
    cmp::Reverse,
    collections::{BinaryHeap, HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use meguri_ipc::{MAX_LINGER_MS, StateDto};
use mlua::{Function, Lua, MultiValue, Table, UserData, UserDataMethods, Value};

use super::{
    RuntimeHost,
    node::{
        CONTENT, SOURCE, descriptor, font_fields, opt_bool, opt_num, opt_string, opt_table,
        parse_edges,
    },
};
use crate::model::{
    BarAnchor, BarConfig, BarLevel, BarPosition, ExecDedupe, ExecRequest, MonitorInfo, NotchCenter,
    NotchMode, StatsIntervals, SysState, WmCommand,
};

/// Named registry slot of the hidden table of Lua-side runtime data.
pub(super) const INTERNAL: &str = "__meguribar";
/// Named registry slot of `handlers[widget_instance][node_key][kind]`.
pub(super) const HANDLERS: &str = "__meguribar_handlers";

const PRELUDE: &str = r#"
local H = {}
function H.workspaces_on(list)
  return function(uuid)
    local out = {}
    for _, ws in ipairs(list) do
      if ws.monitor == uuid then out[#out + 1] = ws end
    end
    return out
  end
end
return H
"#;

/// What outlives one Lua state: the host, ids that must not repeat across
/// reloads (so a late click or exec result never reaches the wrong owner), and
/// the WM connection flag.
pub(super) struct Common {
    pub host: Rc<dyn RuntimeHost>,
    next_id: Cell<u64>,
    pub connected: Cell<bool>,
}

impl Common {
    pub fn new(host: Rc<dyn RuntimeHost>) -> Self {
        Self {
            host,
            next_id: Cell::new(1),
            connected: Cell::new(false),
        }
    }

    pub fn next_id(&self) -> u64 {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        id
    }
}

#[derive(Debug, Clone)]
pub(super) struct WidgetDef {
    pub subscribe: Vec<String>,
    pub per_monitor: bool,
}

/// Effects asked for while a config loads; they happen only once the new state
/// is swapped in, so a failed reload has none.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Deferred {
    Exec(ExecRequest),
    Wm(WmCommand),
    AudioToggle,
    AudioStep(i32),
    AudioSet(u32),
}

pub(super) struct Shared {
    pub common: Rc<Common>,
    /// The config chunk is running: `bar.widget` / `bar.layout` are allowed.
    pub loading: bool,
    /// Not swapped in yet: host effects wait in `deferred`.
    pub staging: bool,
    pub config: BarConfig,
    pub config_changed: bool,
    pub defs: Vec<WidgetDef>,
    pub timers: BinaryHeap<Reverse<(Instant, u64)>>,
    pub timer_intervals: HashMap<u64, Duration>,
    pub pending_events: usize,
    pub dirty_defs: HashSet<u32>,
    pub dirty_instances: HashSet<u64>,
    pub rendering: Option<u64>,
    pub def_instances: HashMap<u32, Vec<u64>>,
    pub paths: Vec<PathBuf>,
    pub dir: PathBuf,
    /// `wm.on` listeners in the order they were added: id and pattern. The
    /// functions are in `INTERNAL.listeners[id]`.
    pub listeners: Vec<(u64, String)>,
    pub deferred: Vec<Deferred>,
    /// Calls already warned about for running inside `render`.
    pub render_warned: HashSet<&'static str>,
}

impl Shared {
    pub fn new(common: Rc<Common>, dir: PathBuf, path: Option<PathBuf>) -> Self {
        Self {
            common,
            loading: true,
            staging: true,
            config: BarConfig::default(),
            config_changed: false,
            defs: Vec::new(),
            timers: BinaryHeap::new(),
            timer_intervals: HashMap::new(),
            pending_events: 0,
            dirty_defs: HashSet::new(),
            dirty_instances: HashSet::new(),
            rendering: None,
            def_instances: HashMap::new(),
            paths: path.into_iter().collect(),
            dir,
            listeners: Vec::new(),
            deferred: Vec::new(),
            render_warned: HashSet::new(),
        }
    }
}

pub(super) fn shared(lua: &Lua) -> mlua::AppDataRefMut<'_, Shared> {
    lua.app_data_mut::<Shared>()
        .expect("meguribar shared state is installed and not borrowed")
}

pub(super) fn internal(lua: &Lua) -> mlua::Result<Table> {
    lua.named_registry_value(INTERNAL)
}

pub(super) fn handlers(lua: &Lua) -> mlua::Result<Table> {
    lua.named_registry_value(HANDLERS)
}

fn sub(lua: &Lua, name: &str) -> mlua::Result<Table> {
    internal(lua)?.raw_get(name)
}

fn err(msg: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(msg.into())
}

fn host(lua: &Lua) -> Rc<dyn RuntimeHost> {
    shared(lua).common.host.clone()
}

/// Runs a host effect now, or after the swap while loading.
fn effect(lua: &Lua, d: Deferred) {
    let mut s = shared(lua);
    if s.staging {
        s.deferred.push(d);
        return;
    }
    let host = s.common.host.clone();
    drop(s);
    run_deferred(host.as_ref(), d);
}

pub(super) fn run_deferred(host: &dyn RuntimeHost, d: Deferred) {
    match d {
        Deferred::Exec(r) => host.submit_exec(r),
        Deferred::Wm(c) => host.send_wm(c),
        Deferred::AudioToggle => host.audio_toggle_mute(),
        Deferred::AudioStep(d) => host.audio_step(d),
        Deferred::AudioSet(p) => host.audio_set_percent(p),
    }
}

// ---------------------------------------------------------------------------
// Handles
// ---------------------------------------------------------------------------

/// What `bar.widget` returns; placed in layouts and used to poke the widget.
pub struct WidgetHandle {
    pub(super) def: u32,
}

impl UserData for WidgetHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("refresh", |lua, this, ()| {
            shared(lua).dirty_defs.insert(this.def);
            Ok(())
        });
        methods.add_method("set", |lua, this, (key, val): (Value, Value)| {
            let ids = shared(lua)
                .def_instances
                .get(&this.def)
                .cloned()
                .unwrap_or_default();
            let states = sub(lua, "states")?;
            for id in &ids {
                if let Some(t) = states.raw_get::<Option<Table>>(*id)? {
                    t.set(key.clone(), val.clone())?;
                }
            }
            // Instances made later start from it too.
            let defs = sub(lua, "defs")?;
            let spec: Table = defs.raw_get(this.def)?;
            let preset: Table = spec.raw_get("preset")?;
            preset.set(key, val)?;
            shared(lua).dirty_defs.insert(this.def);
            Ok(())
        });
    }
}

/// Warns once per call kind when `what` runs inside a render, where each render
/// would add another one.
fn warn_in_render(lua: &Lua, what: &'static str) {
    let first = {
        let mut s = shared(lua);
        s.rendering.is_some() && s.render_warned.insert(what)
    };
    if first {
        host(lua).log_warn(&format!(
            "{what} inside render adds another one on every render; \
             call it at the top level of the config"
        ));
    }
}

/// What `wm.on` returns.
pub struct ListenerHandle {
    id: u64,
}

impl UserData for ListenerHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("off", |lua, this, ()| {
            shared(lua).listeners.retain(|(id, _)| *id != this.id);
            sub(lua, "listeners")?.raw_set(this.id, Value::Nil)?;
            Ok(())
        });
    }
}

pub struct TimerHandle {
    id: u64,
}

impl UserData for TimerHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("cancel", |lua, this, ()| {
            shared(lua).timer_intervals.remove(&this.id);
            sub(lua, "timers")?.raw_set(this.id, Value::Nil)?;
            Ok(())
        });
    }
}

// ---------------------------------------------------------------------------
// Install
// ---------------------------------------------------------------------------

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let internal = lua.create_table()?;
    for name in ["defs", "states", "timers", "exec", "listeners", "events"] {
        internal.raw_set(name, lua.create_table()?)?;
    }
    let helpers: Table = lua.load(PRELUDE).set_name("=meguribar prelude").eval()?;
    internal.raw_set("helpers", helpers)?;
    lua.set_named_registry_value(INTERNAL, internal)?;
    lua.set_named_registry_value(HANDLERS, lua.create_table()?)?;

    install_require(lua)?;
    let globals = lua.globals();
    // They block the Lua thread (no watchdog reaches inside a C call) and the
    // child inherits the bar's descriptors and signal state.
    for (lib, name) in [("io", "popen"), ("os", "execute")] {
        if let Ok(t) = globals.get::<Table>(lib) {
            let what = format!("{lib}.{name}");
            t.raw_set(
                name,
                lua.create_function(move |_, _: MultiValue| -> mlua::Result<()> {
                    Err(err(format!(
                        "{what} is disabled in meguribar: it would block the bar; use bar.exec"
                    )))
                })?,
            )?;
        }
    }
    globals.raw_set("bar", bar_table(lua)?)?;
    globals.raw_set("wm", wm_table(lua)?)?;
    globals.raw_set("sys", sys_table(lua)?)?;
    Ok(())
}

/// Records every file `require` loads so the watch reloads on its save, and
/// where a module not found would be under the config directory, so writing it
/// later reloads too.
fn install_require(lua: &Lua) -> mlua::Result<()> {
    let package: Table = lua.globals().get("package")?;
    let dir = shared(lua).dir.clone();
    let base = dir.clone();
    if !dir.as_os_str().is_empty() {
        let d = dir.display();
        let original: String = package.get("path")?;
        package.set("path", format!("{d}/?.lua;{d}/?/init.lua;{original}"))?;
    }
    let searchers: Table = package.get("searchers")?;
    let lua_searcher: Function = searchers.get(2)?;
    searchers.set(
        2,
        lua.create_function(move |lua, name: Value| -> mlua::Result<MultiValue> {
            let found: MultiValue = lua_searcher.call(name.clone())?;
            if let (Some(Value::Function(_)), Some(Value::String(p))) =
                (found.front(), found.get(1))
            {
                let path = PathBuf::from(p.to_string_lossy());
                let path = path.canonicalize().unwrap_or(path);
                let mut s = shared(lua);
                if !s.paths.contains(&path) {
                    s.paths.push(path);
                }
            } else if let Value::String(n) = &name
                && !base.as_os_str().is_empty()
            {
                let rel = n.to_string_lossy().replace('.', "/");
                let mut s = shared(lua);
                for c in [
                    base.join(format!("{rel}.lua")),
                    base.join(&rel).join("init.lua"),
                ] {
                    if !s.paths.contains(&c) {
                        s.paths.push(c);
                    }
                }
            }
            Ok(found)
        })?,
    )?;
    Ok(())
}

fn node_fn(lua: &Lua, kind: &'static str) -> mlua::Result<Function> {
    lua.create_function(move |lua, opts: Option<Table>| descriptor(lua, kind, opts))
}

fn bar_table(lua: &Lua) -> mlua::Result<Table> {
    let bar = lua.create_table()?;
    bar.raw_set("row", node_fn(lua, "row")?)?;
    bar.raw_set("box", node_fn(lua, "box")?)?;
    bar.raw_set("col", node_fn(lua, "col")?)?;
    bar.raw_set("column", node_fn(lua, "col")?)?;
    bar.raw_set("spacer", node_fn(lua, "spacer")?)?;
    bar.raw_set("notch", node_fn(lua, "notch")?)?;
    bar.raw_set(
        "text",
        lua.create_function(|lua, (content, opts): (Value, Option<Table>)| {
            let content = match content {
                Value::String(s) => s.to_str()?.to_owned(),
                Value::Integer(i) => i.to_string(),
                Value::Number(n) => n.to_string(),
                Value::Nil => String::new(),
                Value::Boolean(b) => b.to_string(),
                other => {
                    return Err(err(format!(
                        "bar.text: content must be a string, got {}",
                        other.type_name()
                    )));
                }
            };
            let t = descriptor(lua, "text", opts)?;
            t.raw_set(CONTENT, content)?;
            Ok(t)
        })?,
    )?;
    bar.raw_set(
        "icon",
        lua.create_function(|lua, (source, opts): (String, Option<Table>)| {
            let t = descriptor(lua, "icon", opts)?;
            t.raw_set(SOURCE, source)?;
            Ok(t)
        })?,
    )?;
    bar.raw_set("config", lua.create_function(bar_config)?)?;
    bar.raw_set("widget", lua.create_function(bar_widget)?)?;
    bar.raw_set(
        "layout",
        lua.create_function(|lua, f: Function| {
            if !shared(lua).loading {
                return Err(err("bar.layout: only while the config loads"));
            }
            internal(lua)?.raw_set("layout", f)
        })?,
    )?;
    bar.raw_set("timer", lua.create_function(bar_timer)?)?;
    bar.raw_set(
        "emit",
        lua.create_function(|lua, (name, data): (String, Value)| {
            let events = sub(lua, "events")?;
            let pair = lua.create_table_with_capacity(2, 0)?;
            pair.raw_set(1, name)?;
            pair.raw_set(2, data)?;
            events.raw_push(pair)?;
            shared(lua).pending_events += 1;
            Ok(())
        })?,
    )?;
    bar.raw_set("exec", lua.create_function(bar_exec)?)?;
    bar.raw_set(
        "format_time",
        lua.create_function(|lua, (unix, pattern): (i64, String)| {
            Ok(host(lua).format_time(unix, &pattern))
        })?,
    )?;
    Ok(bar)
}

fn enum_opt<T>(
    t: &Table,
    key: &str,
    parse: impl Fn(&str) -> Option<T>,
    slot: &mut T,
) -> mlua::Result<()> {
    if let Some(v) = opt_string(t, key)? {
        *slot = parse(&v).ok_or_else(|| err(format!("bar.config: unknown {key} \"{v}\"")))?;
    }
    Ok(())
}

const CONFIG_KEYS: &[&str] = &[
    "position",
    "anchor",
    "height",
    "margin",
    "level",
    "notch_mode",
    "notch_center",
    "hide_in_fullscreen",
    "fade_on_menubar_hover",
    "reserve",
    "linger_ms",
    "glass_spacing",
    "font",
    "env",
    "scroll_threshold",
    "scroll_momentum",
    "intervals",
];

pub(super) fn apply_config(t: &Table, c: &mut BarConfig) -> mlua::Result<Vec<String>> {
    let mut unknown = Vec::new();
    for pair in t.pairs::<Value, Value>() {
        let (k, _) = pair?;
        match &k {
            Value::String(s) if CONFIG_KEYS.contains(&s.to_str()?.as_ref()) => {}
            other => unknown.push(format!("bar.config: unknown key {}", other.to_string()?)),
        }
    }
    enum_opt(
        t,
        "position",
        |s| match s {
            "top" => Some(BarPosition::Top),
            "bottom" => Some(BarPosition::Bottom),
            _ => None,
        },
        &mut c.position,
    )?;
    enum_opt(
        t,
        "anchor",
        |s| match s {
            "visible" => Some(BarAnchor::Visible),
            "screen" => Some(BarAnchor::Screen),
            _ => None,
        },
        &mut c.anchor,
    )?;
    enum_opt(
        t,
        "level",
        |s| match s {
            "below_menubar" => Some(BarLevel::BelowMenubar),
            "status" => Some(BarLevel::Status),
            _ => None,
        },
        &mut c.level,
    )?;
    enum_opt(
        t,
        "notch_mode",
        |s| match s {
            "split" => Some(NotchMode::Split),
            "below" => Some(NotchMode::Below),
            "ignore" => Some(NotchMode::Ignore),
            _ => None,
        },
        &mut c.notch_mode,
    )?;
    enum_opt(
        t,
        "notch_center",
        |s| match s {
            "hide" => Some(NotchCenter::Hide),
            "left" => Some(NotchCenter::Left),
            "right" => Some(NotchCenter::Right),
            _ => None,
        },
        &mut c.notch_center,
    )?;
    if let Some(h) = opt_num(t, "height")? {
        if h <= 0.0 {
            return Err(err("bar.config: height must be positive"));
        }
        c.height = h;
    }
    if let Some(m) = parse_edges(&t.raw_get::<Value>("margin")?, "bar.config: margin")? {
        c.margin = m;
    }
    for (key, slot) in [
        ("hide_in_fullscreen", &mut c.hide_in_fullscreen),
        ("fade_on_menubar_hover", &mut c.fade_on_menubar_hover),
        ("reserve", &mut c.reserve),
        ("scroll_momentum", &mut c.scroll_momentum),
    ] {
        if let Some(b) = opt_bool(t, key)? {
            *slot = b;
        }
    }
    if let Some(l) = opt_num(t, "linger_ms")? {
        c.linger_ms = (l.max(0.0) as u32).min(MAX_LINGER_MS);
    }
    if let Some(g) = opt_num(t, "glass_spacing")? {
        c.glass_spacing = g.max(0.0);
    }
    if let Some(s) = opt_num(t, "scroll_threshold")? {
        if s <= 0.0 {
            return Err(err("bar.config: scroll_threshold must be positive"));
        }
        c.scroll_threshold = s;
    }
    if let Some(f) = opt_table(t, "font")? {
        font_fields(&f, &mut c.font)?;
    }
    if let Some(i) = opt_table(t, "intervals")? {
        interval_fields(&i, &mut c.intervals, &mut unknown)?;
    }
    if let Some(env) = opt_table(t, "env")? {
        for pair in env.pairs::<String, Value>() {
            let (k, v) = pair?;
            match v {
                Value::Nil | Value::Boolean(false) => {
                    c.env.remove(&k);
                }
                Value::String(s) => {
                    c.env.insert(k, s.to_str()?.to_owned());
                }
                Value::Integer(i) => {
                    c.env.insert(k, i.to_string());
                }
                Value::Number(n) => {
                    c.env.insert(k, n.to_string());
                }
                other => {
                    return Err(err(format!(
                        "bar.config: env.{k} must be a string, got {}",
                        other.type_name()
                    )));
                }
            }
        }
    }
    Ok(unknown)
}

/// `intervals = { cpu = ms, memory = ms, gpu = ms, disk = ms, network = ms }`, clamped to
/// [`StatsIntervals::MIN_MS`]..=[`StatsIntervals::MAX_MS`].
fn interval_fields(
    t: &Table,
    iv: &mut StatsIntervals,
    unknown: &mut Vec<String>,
) -> mlua::Result<()> {
    for pair in t.pairs::<Value, Value>() {
        let (k, _) = pair?;
        match &k {
            Value::String(s)
                if ["cpu", "memory", "gpu", "disk", "network"].contains(&s.to_str()?.as_ref()) => {}
            other => unknown.push(format!(
                "bar.config: unknown key intervals.{}",
                other.to_string()?
            )),
        }
    }
    for (key, slot) in [
        ("cpu", &mut iv.cpu_ms),
        ("memory", &mut iv.memory_ms),
        ("gpu", &mut iv.gpu_ms),
        ("disk", &mut iv.disk_ms),
        ("network", &mut iv.network_ms),
    ] {
        match t.raw_get::<Value>(key)? {
            Value::Nil => {}
            Value::Integer(n) => *slot = clamp_interval(n as f64),
            Value::Number(n) if n.is_finite() => *slot = clamp_interval(n),
            other => {
                return Err(err(format!(
                    "bar.config: intervals.{key} must be a number of milliseconds, got {}",
                    other.type_name()
                )));
            }
        }
    }
    Ok(())
}

fn clamp_interval(ms: f64) -> u32 {
    ms.clamp(
        f64::from(StatsIntervals::MIN_MS),
        f64::from(StatsIntervals::MAX_MS),
    ) as u32
}

fn bar_config(lua: &Lua, t: Table) -> mlua::Result<()> {
    let mut config = shared(lua).config.clone();
    let unknown = apply_config(&t, &mut config)?;
    let h = host(lua);
    for u in unknown {
        h.log_warn(&u);
    }
    let mut s = shared(lua);
    if s.config != config {
        s.config = config;
        s.config_changed = true;
    }
    Ok(())
}

fn string_list(v: Value, what: &str) -> mlua::Result<Vec<String>> {
    match v {
        Value::Nil => Ok(Vec::new()),
        Value::String(s) => Ok(vec![s.to_str()?.to_owned()]),
        Value::Table(t) => (1..=t.raw_len())
            .map(|i| t.raw_get::<String>(i))
            .collect::<mlua::Result<_>>()
            .map_err(|e| err(format!("{what}: {e}"))),
        other => Err(err(format!(
            "{what} must be a list of strings, got {}",
            other.type_name()
        ))),
    }
}

fn bar_widget(lua: &Lua, spec: Table) -> mlua::Result<WidgetHandle> {
    if !shared(lua).loading {
        return Err(err("bar.widget: only while the config loads"));
    }
    let subscribe = string_list(spec.raw_get("subscribe")?, "bar.widget: subscribe")?;
    let per_monitor = opt_bool(&spec, "per_monitor")?.unwrap_or(true);
    let render: Value = spec.raw_get("render")?;
    if !matches!(render, Value::Function(_)) {
        return Err(err("bar.widget: render must be a function"));
    }
    let init: Value = spec.raw_get("init")?;
    if !matches!(init, Value::Nil | Value::Table(_) | Value::Function(_)) {
        return Err(err("bar.widget: init must be a table or a function"));
    }
    let def = {
        let mut s = shared(lua);
        s.defs.push(WidgetDef {
            subscribe,
            per_monitor,
        });
        (s.defs.len() - 1) as u32
    };
    let stored = lua.create_table()?;
    stored.raw_set("render", render)?;
    stored.raw_set("init", init)?;
    stored.raw_set("preset", lua.create_table()?)?;
    sub(lua, "defs")?.raw_set(def, stored)?;
    Ok(WidgetHandle { def })
}

/// The shortest timer interval; below it a timer would starve everything else.
pub(super) const MIN_TIMER: Duration = Duration::from_millis(10);

/// The longest timer interval (a year); longer ones are cut to it.
pub(super) const MAX_TIMER_MS: f64 = 31_536_000_000.0;

fn bar_timer(lua: &Lua, (ms, f): (f64, Function)) -> mlua::Result<TimerHandle> {
    if !ms.is_finite() || ms < 0.0 {
        return Err(err(
            "bar.timer: interval must be a finite, non-negative number",
        ));
    }
    warn_in_render(lua, "bar.timer");
    let interval = Duration::try_from_secs_f64(ms.min(MAX_TIMER_MS) / 1000.0)
        .map_err(|e| err(format!("bar.timer: {e}")))?
        .max(MIN_TIMER);
    let at = Instant::now()
        .checked_add(interval)
        .ok_or_else(|| err("bar.timer: interval too long"))?;
    let id = {
        let mut s = shared(lua);
        let id = s.common.next_id();
        s.timer_intervals.insert(id, interval);
        s.timers.push(Reverse((at, id)));
        id
    };
    sub(lua, "timers")?.raw_set(id, f)?;
    Ok(TimerHandle { id })
}

fn bar_exec(lua: &Lua, (cmd, a, b): (String, Value, Value)) -> mlua::Result<u64> {
    let (opts, cb) = match (a, b) {
        (Value::Function(f), _) => (None, Some(f)),
        (Value::Table(t), Value::Function(f)) => (Some(t), Some(f)),
        (Value::Table(t), Value::Nil) => (Some(t), None),
        (Value::Nil, Value::Function(f)) => (None, Some(f)),
        (Value::Nil, Value::Nil) => (None, None),
        _ => return Err(err("bar.exec(cmd, opts?, callback?)")),
    };
    let mut key = None;
    let mut timeout_ms = 30_000;
    let mut dedupe = ExecDedupe::default();
    if let Some(o) = &opts {
        key = opt_string(o, "key")?;
        if let Some(t) = opt_num(o, "timeout_ms")? {
            timeout_ms = t.max(1.0) as u64;
        }
        if let Some(d) = opt_string(o, "dedupe")? {
            dedupe = match d.as_str() {
                "drop" => ExecDedupe::Drop,
                "restart" => ExecDedupe::Restart,
                "coalesce" => ExecDedupe::Coalesce,
                _ => return Err(err(format!("bar.exec: unknown dedupe \"{d}\""))),
            };
        }
    }
    let (id, env) = {
        let s = shared(lua);
        (s.common.next_id(), s.config.env.clone())
    };
    if let Some(cb) = cb {
        sub(lua, "exec")?.raw_set(id, cb)?;
    }
    effect(
        lua,
        Deferred::Exec(ExecRequest {
            id,
            cmd,
            key,
            timeout_ms,
            dedupe,
            env,
        }),
    );
    Ok(id)
}

fn wm_table(lua: &Lua) -> mlua::Result<Table> {
    let wm = lua.create_table()?;
    wm.raw_set(
        "dispatch",
        lua.create_function(|lua, (name, args): (String, Value)| {
            let args = lua_to_json(&args, 0)?;
            effect(lua, Deferred::Wm(WmCommand::Dispatch { name, args }));
            Ok(())
        })?,
    )?;
    wm.raw_set(
        "notify",
        lua.create_function(|lua, (title, body): (String, Option<String>)| {
            effect(
                lua,
                Deferred::Wm(WmCommand::Notify {
                    title,
                    body: body.unwrap_or_default(),
                }),
            );
            Ok(())
        })?,
    )?;
    wm.raw_set(
        "connected",
        lua.create_function(|lua, ()| Ok(shared(lua).common.connected.get()))?,
    )?;
    wm.raw_set(
        "on",
        lua.create_function(|lua, (pattern, f): (String, Function)| {
            warn_in_render(lua, "wm.on");
            let id = shared(lua).common.next_id();
            sub(lua, "listeners")?.raw_set(id, f)?;
            shared(lua).listeners.push((id, pattern));
            Ok(ListenerHandle { id })
        })?,
    )?;
    Ok(wm)
}

fn sys_table(lua: &Lua) -> mlua::Result<Table> {
    let audio = lua.create_table()?;
    audio.raw_set(
        "toggle_mute",
        lua.create_function(|lua, ()| {
            effect(lua, Deferred::AudioToggle);
            Ok(())
        })?,
    )?;
    audio.raw_set(
        "step",
        lua.create_function(|lua, delta: f64| {
            effect(lua, Deferred::AudioStep(delta.round() as i32));
            Ok(())
        })?,
    )?;
    audio.raw_set(
        "set",
        lua.create_function(|lua, percent: f64| {
            effect(
                lua,
                Deferred::AudioSet(percent.clamp(0.0, 100.0).round() as u32),
            );
            Ok(())
        })?,
    )?;
    let sys = lua.create_table()?;
    sys.raw_set("audio", audio)?;
    Ok(sys)
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

pub(super) fn lua_to_json(v: &Value, depth: usize) -> mlua::Result<serde_json::Value> {
    use serde_json::Value as J;
    if depth > 32 {
        return Err(err("value nested too deeply"));
    }
    Ok(match v {
        Value::Nil => J::Null,
        Value::Boolean(b) => J::Bool(*b),
        Value::Integer(i) => J::from(*i),
        Value::Number(n) => serde_json::Number::from_f64(*n).map_or(J::Null, J::Number),
        Value::String(s) => J::String(s.to_str()?.to_owned()),
        Value::Table(t) => {
            let len = t.raw_len();
            let mut count = 0usize;
            for pair in t.pairs::<Value, Value>() {
                pair?;
                count += 1;
            }
            if len > 0 && count == len {
                let mut out = Vec::with_capacity(len);
                for i in 1..=len {
                    out.push(lua_to_json(&t.raw_get(i)?, depth + 1)?);
                }
                J::Array(out)
            } else {
                let mut out = serde_json::Map::new();
                for pair in t.pairs::<Value, Value>() {
                    let (k, v) = pair?;
                    let k = match k {
                        Value::String(s) => s.to_str()?.to_owned(),
                        Value::Integer(i) => i.to_string(),
                        other => {
                            return Err(err(format!(
                                "table keys must be strings, got {}",
                                other.type_name()
                            )));
                        }
                    };
                    out.insert(k, lua_to_json(&v, depth + 1)?);
                }
                J::Object(out)
            }
        }
        other => {
            return Err(err(format!(
                "cannot send a {} to MeguriWM",
                other.type_name()
            )));
        }
    })
}

pub(super) fn json_to_lua(lua: &Lua, v: &serde_json::Value) -> mlua::Result<Value> {
    use serde_json::Value as J;
    Ok(match v {
        J::Null => Value::Nil,
        J::Bool(b) => Value::Boolean(*b),
        J::Number(n) => match n.as_i64() {
            Some(i) => Value::Integer(i),
            None => Value::Number(n.as_f64().unwrap_or(0.0)),
        },
        J::String(s) => Value::String(lua.create_string(s)?),
        J::Array(a) => {
            let t = lua.create_table_with_capacity(a.len(), 0)?;
            for (i, v) in a.iter().enumerate() {
                t.raw_set(i + 1, json_to_lua(lua, v)?)?;
            }
            Value::Table(t)
        }
        J::Object(o) => {
            let t = lua.create_table_with_capacity(0, o.len())?;
            for (k, v) in o {
                t.raw_set(k.as_str(), json_to_lua(lua, v)?)?;
            }
            Value::Table(t)
        }
    })
}

fn rect(lua: &Lua, r: crate::model::Rect) -> mlua::Result<Table> {
    let t = lua.create_table_with_capacity(0, 4)?;
    t.raw_set("x", r.x)?;
    t.raw_set("y", r.y)?;
    t.raw_set("w", r.w)?;
    t.raw_set("h", r.h)?;
    Ok(t)
}

pub(super) fn monitor_value(lua: &Lua, m: &MonitorInfo) -> mlua::Result<Table> {
    let t = lua.create_table_with_capacity(0, 9)?;
    t.raw_set("uuid", m.uuid.as_str())?;
    t.raw_set("display_id", m.display_id)?;
    t.raw_set("name", m.name.as_str())?;
    t.raw_set("bounds", rect(lua, m.bounds)?)?;
    t.raw_set("visible", rect(lua, m.visible)?)?;
    t.raw_set("scale", m.scale)?;
    t.raw_set("primary", m.primary)?;
    if let Some(n) = m.notch {
        let nt = lua.create_table_with_capacity(0, 3)?;
        nt.raw_set("x", n.x)?;
        nt.raw_set("width", n.width)?;
        nt.raw_set("height", n.height)?;
        t.raw_set("notch", nt)?;
    }
    Ok(t)
}

/// `ctx.wm`: the last state MeguriWM sent (kept while disconnected).
pub(super) fn wm_value(
    lua: &Lua,
    connected: bool,
    state: Option<&StateDto>,
) -> mlua::Result<Table> {
    let t = match state {
        Some(s) => match json_to_lua(
            lua,
            &serde_json::to_value(s).map_err(mlua::Error::external)?,
        )? {
            Value::Table(t) => t,
            _ => lua.create_table()?,
        },
        None => {
            let t = lua.create_table()?;
            for k in ["monitors", "workspaces", "windows"] {
                t.raw_set(k, lua.create_table()?)?;
            }
            t.raw_set("submap", "")?;
            t
        }
    };
    t.raw_set("connected", connected)?;
    let focused = state.and_then(|s| s.focused_window);
    let windows: Table = t.raw_get("windows")?;
    let mut found = Value::Nil;
    if let Some(id) = focused {
        for i in 1..=windows.raw_len() {
            let w: Table = windows.raw_get(i)?;
            if w.raw_get::<Option<u32>>("id")? == Some(id) {
                found = Value::Table(w);
                break;
            }
        }
    }
    t.raw_set("focused_window", found)?;
    let helpers: Table = internal(lua)?.raw_get("helpers")?;
    let make: Function = helpers.raw_get("workspaces_on")?;
    let workspaces: Table = t.raw_get("workspaces")?;
    t.raw_set("workspaces_on", make.call::<Function>(workspaces)?)?;
    Ok(t)
}

pub(super) fn sys_value(lua: &Lua, s: &SysState) -> mlua::Result<Table> {
    let t = lua.create_table_with_capacity(0, 10)?;
    let c = &s.clock;
    let clock = lua.create_table_with_capacity(0, 8)?;
    clock.raw_set("unix", c.unix)?;
    clock.raw_set("year", c.year)?;
    clock.raw_set("month", c.month)?;
    clock.raw_set("day", c.day)?;
    clock.raw_set("hour", c.hour)?;
    clock.raw_set("minute", c.minute)?;
    clock.raw_set("second", c.second)?;
    clock.raw_set("weekday", c.weekday)?;
    t.raw_set("clock", clock)?;
    if let Some(b) = &s.battery {
        let bt = lua.create_table_with_capacity(0, 5)?;
        bt.raw_set("percent", b.percent)?;
        bt.raw_set("charging", b.charging)?;
        bt.raw_set("plugged_in", b.plugged_in)?;
        bt.raw_set("time_remaining_min", b.time_remaining_min)?;
        bt.raw_set("low_power_mode", b.low_power_mode)?;
        t.raw_set("battery", bt)?;
    }
    t.raw_set("low_power_mode", s.low_power_mode)?;
    let a = lua.create_table_with_capacity(0, 4)?;
    a.raw_set("percent", s.audio.percent)?;
    a.raw_set("muted", s.audio.muted)?;
    a.raw_set("settable", s.audio.settable)?;
    a.raw_set("device_name", s.audio.device_name.as_str())?;
    t.raw_set("audio", a)?;
    if let Some(f) = &s.frontmost_app {
        let ft = lua.create_table_with_capacity(0, 3)?;
        ft.raw_set("pid", f.pid)?;
        ft.raw_set("bundle_id", f.bundle_id.as_deref())?;
        ft.raw_set("name", f.name.as_str())?;
        t.raw_set("frontmost_app", ft)?;
    }
    if let Some(c) = &s.cpu {
        let ct = lua.create_table_with_capacity(0, 5)?;
        ct.raw_set("percent", c.percent)?;
        ct.raw_set("user", c.user)?;
        ct.raw_set("system", c.system)?;
        ct.raw_set("idle", c.idle)?;
        ct.raw_set("cores", c.cores)?;
        t.raw_set("cpu", ct)?;
    }
    if let Some(m) = &s.memory {
        let mt = lua.create_table_with_capacity(0, 11)?;
        mt.raw_set("total", m.total)?;
        mt.raw_set("used", m.used)?;
        mt.raw_set("app", m.app)?;
        mt.raw_set("wired", m.wired)?;
        mt.raw_set("compressed", m.compressed)?;
        mt.raw_set("cached", m.cached)?;
        mt.raw_set("free", m.free)?;
        mt.raw_set("percent", m.percent)?;
        mt.raw_set("swap_total", m.swap_total)?;
        mt.raw_set("swap_used", m.swap_used)?;
        mt.raw_set("pressure", m.pressure.as_str())?;
        t.raw_set("memory", mt)?;
    }
    if let Some(d) = &s.disk {
        let dt = lua.create_table_with_capacity(0, 4)?;
        dt.raw_set("total", d.total)?;
        dt.raw_set("used", d.used)?;
        dt.raw_set("free", d.free)?;
        dt.raw_set("percent", d.percent)?;
        t.raw_set("disk", dt)?;
    }
    if let Some(g) = &s.gpu {
        let gt = lua.create_table_with_capacity(0, 5)?;
        gt.raw_set("percent", g.percent)?;
        gt.raw_set("renderer", g.renderer)?;
        gt.raw_set("tiler", g.tiler)?;
        gt.raw_set("memory_used", g.memory_used)?;
        gt.raw_set("memory_allocated", g.memory_allocated)?;
        t.raw_set("gpu", gt)?;
    }
    if let Some(n) = &s.network {
        let nt = lua.create_table_with_capacity(0, 5)?;
        nt.raw_set("interface", n.interface.as_str())?;
        nt.raw_set("up", n.up)?;
        nt.raw_set("down", n.down)?;
        nt.raw_set("sent", n.sent)?;
        nt.raw_set("received", n.received)?;
        t.raw_set("network", nt)?;
    }
    Ok(t)
}
