//! The engine behind the `meguribar-lua` thread: one Lua state, the widget
//! instances it renders, batching, the instruction watchdog and atomic reload.
//!
//! [`Engine`] is synchronous and never touches a channel, so tests drive it
//! message by message with a fake [`RuntimeHost`].

use std::{
    cell::Cell,
    cmp::Reverse,
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use meguri_ipc::StateDto;
use mlua::{
    FromLuaMulti, Function, HookTriggers, IntoLuaMulti, Lua, MultiValue, Table, Value, VmState,
};

use super::{
    LuaMsg, RuntimeHost,
    api::{
        self, Common, Shared, handlers, internal, monitor_value, run_deferred, shared, sys_value,
        wm_value,
    },
    node::{Conv, TChild, is_node},
    watch::{ConfigSource, ConfigWatch},
};
use crate::model::{
    AlignItems, BarConfig, BarSnapshot, ClickButton, ClockData, Color, ExecResult, FontSpec,
    InputEvent, Modifiers, MonitorInfo, MonitorRoot, MonitorTree, NodeKind, ProviderEvent,
    ProviderKind, StatsIntervals, SysState, UiNode, WmCommand, WmUpdate,
};

/// Time limits of Lua code run by the runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// A render, handler, timer, exec callback or layout (§2.2: 50 ms).
    pub call: Duration,
    /// The config chunk itself, `require`s included.
    pub load: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            call: Duration::from_millis(50),
            load: Duration::from_secs(1),
        }
    }
}

/// Consecutive render failures after which a widget stops until the next reload.
pub const MAX_WIDGET_ERRORS: u32 = 5;
/// Rounds of "events, then renders" one flush may take before it yields.
const MAX_ROUNDS: usize = 8;
/// The watchdog checks the clock every this many VM instructions.
const HOOK_EVERY: u32 = 10_000;

pub(super) const PROVIDER_EVENTS: [(ProviderKind, &str); 10] = [
    (ProviderKind::ClockSecond, "sys.clock.second"),
    (ProviderKind::ClockMinute, "sys.clock.minute"),
    (ProviderKind::Battery, "sys.battery"),
    (ProviderKind::Audio, "sys.audio"),
    (ProviderKind::FrontmostApp, "sys.frontmost_app"),
    (ProviderKind::Cpu, "sys.cpu"),
    (ProviderKind::Memory, "sys.memory"),
    (ProviderKind::Disk, "sys.disk"),
    (ProviderKind::Gpu, "sys.gpu"),
    (ProviderKind::Network, "sys.network"),
];

/// `*` matches any run of characters and `?` one; a pattern without either
/// also matches the events below it (`sys.clock` takes `sys.clock.minute`), and
/// `x.*` matches `x` itself (`sys.battery.*` takes `sys.battery`).
pub fn pattern_matches(pattern: &str, name: &str) -> bool {
    if pattern.strip_suffix(".*") == Some(name) {
        return true;
    }
    if !pattern.contains(['*', '?']) {
        return name == pattern
            || (name.len() > pattern.len()
                && name.starts_with(pattern)
                && name.as_bytes()[pattern.len()] == b'.');
    }
    glob(pattern.as_bytes(), name.as_bytes())
}

fn glob(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while si < s.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some((pi, si));
            pi += 1;
        } else if let Some((sp, ss)) = star {
            pi = sp + 1;
            si = ss + 1;
            star = Some((sp, ss + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == b'*')
}

/// The providers a set of subscription patterns needs.
pub fn providers_for<'a>(patterns: impl IntoIterator<Item = &'a str>) -> HashSet<ProviderKind> {
    let mut out = HashSet::new();
    for p in patterns {
        for (kind, name) in PROVIDER_EVENTS {
            if pattern_matches(p, name) {
                out.insert(kind);
            }
        }
    }
    out
}

/// The message of a Lua error without mlua's wrapping and traceback.
pub fn message(e: &mlua::Error) -> String {
    let m = match e {
        mlua::Error::CallbackError { cause, .. } => return message(cause),
        mlua::Error::WithContext { context, cause } => format!("{context}: {}", message(cause)),
        mlua::Error::RuntimeError(m) => m.clone(),
        mlua::Error::SyntaxError { message, .. } => message.clone(),
        other => other.to_string(),
    };
    m.split("\nstack traceback:")
        .next()
        .unwrap_or("")
        .to_owned()
}

/// The deadline of the call [`guarded`] runs, read by the state-wide hook.
///
/// The hook is global (not per thread) because mlua drops a per-thread hook in
/// every coroutine Lua code creates, so `coroutine.wrap(busy)()` would never
/// be stopped.
#[derive(Clone, Default)]
pub(super) struct Watchdog {
    deadline: Rc<Cell<Option<Instant>>>,
    limit_ms: Rc<Cell<u128>>,
    timed_out: Rc<Cell<bool>>,
}

impl Watchdog {
    fn message(&self) -> String {
        format!("took longer than {} ms", self.limit_ms.get())
    }
}

/// `pcall`, `xpcall` and `coroutine.resume` re-raise once the watchdog fired,
/// so Lua code cannot catch the timeout and keep going.
const WATCHDOG_WRAPPERS: &str = r#"
local timed_out, raw_pcall, raw_xpcall, raw_resume = ...
local function check(...)
  local m = timed_out()
  if m then error(m, 0) end
  return ...
end
pcall = function(...) return check(raw_pcall(...)) end
xpcall = function(...) return check(raw_xpcall(...)) end
coroutine.resume = function(...) return check(raw_resume(...)) end
"#;

/// Installs the hook once for the whole state; it costs one clock read every
/// [`HOOK_EVERY`] instructions and does nothing outside [`guarded`].
fn install_watchdog(lua: &Lua) -> mlua::Result<()> {
    let wd = Watchdog::default();
    let hook = wd.clone();
    lua.set_global_hook(
        HookTriggers::new().every_nth_instruction(HOOK_EVERY),
        move |_, _| match hook.deadline.get() {
            // Raised again at every check past the deadline, so a caught
            // timeout cannot be ignored.
            Some(d) if Instant::now() >= d => {
                hook.timed_out.set(true);
                Err(mlua::Error::runtime(hook.message()))
            }
            _ => Ok(VmState::Continue),
        },
    )?;
    let check = wd.clone();
    let timed_out = lua.create_function(move |_, ()| {
        Ok(check
            .timed_out
            .get()
            .then(|| check.message())
            .filter(|_| check.deadline.get().is_some()))
    })?;
    let g = lua.globals();
    let co: Table = g.get("coroutine")?;
    lua.load(WATCHDOG_WRAPPERS)
        .set_name("=meguribar watchdog")
        .call::<()>((
            timed_out,
            g.get::<Function>("pcall")?,
            g.get::<Function>("xpcall")?,
            co.get::<Function>("resume")?,
        ))?;
    lua.set_app_data(wd);
    Ok(())
}

/// Arms the watchdog for one call and restores the outer one when dropped.
struct Armed {
    wd: Watchdog,
    deadline: Option<Instant>,
    limit_ms: u128,
    timed_out: bool,
}

impl Armed {
    fn new(wd: Watchdog, limit: Duration) -> Self {
        let armed = Armed {
            deadline: wd.deadline.get(),
            limit_ms: wd.limit_ms.get(),
            timed_out: wd.timed_out.get(),
            wd,
        };
        armed
            .wd
            .deadline
            .set(Instant::now().checked_add(limit).or(Some(Instant::now())));
        armed.wd.limit_ms.set(limit.as_millis());
        armed.wd.timed_out.set(false);
        armed
    }
}

impl Drop for Armed {
    fn drop(&mut self) {
        self.wd.deadline.set(self.deadline);
        self.wd.limit_ms.set(self.limit_ms);
        self.wd.timed_out.set(self.timed_out);
    }
}

/// Calls `f` under the instruction-count watchdog, armed only for this call.
/// A timeout counts even when Lua code caught it.
fn guarded<R: FromLuaMulti>(
    lua: &Lua,
    limit: Duration,
    what: &str,
    f: &Function,
    args: impl IntoLuaMulti,
) -> Result<R, String> {
    let wd = lua
        .app_data_ref::<Watchdog>()
        .map(|w| w.clone())
        .ok_or_else(|| format!("{what}: the watchdog is not installed"))?;
    let armed = Armed::new(wd, limit);
    let r = f.call::<R>(args);
    if armed.wd.timed_out.get() {
        return Err(format!("{what}: {}", armed.wd.message()));
    }
    drop(armed);
    r.map_err(|e| format!("{what}: {}", message(&e)))
}

fn lua_err(what: &str) -> impl Fn(mlua::Error) -> String + '_ {
    move |e| format!("{what}: {}", message(&e))
}

fn set_generation(n: &mut UiNode, g: u64) {
    n.generation = g;
    if let NodeKind::Container { children } = &mut n.kind {
        for c in children {
            set_generation(c, g);
        }
    }
}

fn error_badge(widget_id: u64, generation: u64) -> UiNode {
    let mut n = UiNode::text(
        widget_id,
        generation,
        "__error",
        "\u{26a0}",
        FontSpec::default(),
        false,
    );
    n.style.text_color = Some(Color::rgba(1.0, 0.38, 0.32, 1.0));
    n
}

/// What a failing widget shows: its last good subtree with the error mark next
/// to it, or the mark alone.
fn with_badge(widget_id: u64, generation: u64, good: Option<&UiNode>) -> UiNode {
    let badge = error_badge(widget_id, generation);
    match good {
        Some(g) => {
            let mut wrap = UiNode::container(
                widget_id,
                generation,
                "__error_wrap",
                vec![g.clone(), badge],
            );
            wrap.layout.gap = 2.0;
            wrap.layout.align_items = Some(AlignItems::Center);
            wrap
        }
        None => badge,
    }
}

/// Copies tables all the way down, keeping shared and cyclic references as
/// they are within the copy. Metatables are shared, not copied.
fn deep_copy(
    lua: &Lua,
    v: Value,
    seen: &mut HashMap<*const std::ffi::c_void, Table>,
) -> mlua::Result<Value> {
    let Value::Table(t) = v else { return Ok(v) };
    if let Some(c) = seen.get(&t.to_pointer()) {
        return Ok(Value::Table(c.clone()));
    }
    let out = lua.create_table()?;
    seen.insert(t.to_pointer(), out.clone());
    for pair in t.pairs::<Value, Value>() {
        let (k, v) = pair?;
        out.raw_set(k, deep_copy(lua, v, seen)?)?;
    }
    out.set_metatable(t.metatable())?;
    Ok(Value::Table(out))
}

/// What `handle:set` stored for a widget, so instances made later start from it.
fn apply_preset(lua: &Lua, def: u32, st: &Table) -> mlua::Result<()> {
    let preset: Table = internal(lua)?
        .raw_get::<Table>("defs")?
        .raw_get::<Table>(def)?
        .raw_get("preset")?;
    for pair in preset.pairs::<Value, Value>() {
        let (k, v) = pair?;
        st.raw_set(k, v)?;
    }
    Ok(())
}

/// Local wall-clock time, so the first render has a clock before any tick.
pub fn local_clock(unix: i64) -> ClockData {
    let t = unix as libc::time_t;
    // SAFETY: `tm` is zeroed and filled by `localtime_r`.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return ClockData {
            unix,
            ..ClockData::default()
        };
    }
    ClockData {
        unix,
        year: tm.tm_year + 1900,
        month: (tm.tm_mon + 1) as u32,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
        second: tm.tm_sec as u32,
        weekday: tm.tm_wday as u32,
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

// ---------------------------------------------------------------------------
// One Lua state
// ---------------------------------------------------------------------------

/// What renders see of the world.
pub(super) struct Env<'a> {
    pub monitors: &'a [MonitorInfo],
    pub wm: Option<&'a StateDto>,
    pub connected: bool,
    pub sys: &'a SysState,
    pub limits: Limits,
}

#[derive(Debug)]
pub(super) struct Instance {
    pub def: u32,
    /// `None` for a `per_monitor = false` widget shared by every monitor.
    pub monitor: Option<String>,
    pub generation: u64,
    /// What it shows: the last good render, with the error mark while failing.
    pub tree: Option<UiNode>,
    /// The last good render.
    good: Option<UiNode>,
    pub ok_once: bool,
    pub errors: u32,
    pub disabled: bool,
    pub renders: u64,
    /// Its `init` failed: it runs on an empty state and keeps the error mark.
    pub init_failed: bool,
}

impl Instance {
    /// Rebuilds `tree` from the last good render and the error state; `true`
    /// if it changed (and so did `generation`).
    fn refresh_tree(&mut self, id: u64) -> bool {
        let failing = self.errors > 0 || self.init_failed;
        let mut shown = if failing {
            Some(with_badge(id, self.generation, self.good.as_ref()))
        } else {
            self.good.clone()
        };
        if let Some(t) = &mut shown {
            set_generation(t, self.generation);
        }
        if shown == self.tree {
            return false;
        }
        self.generation += 1;
        if let Some(t) = &mut shown {
            set_generation(t, self.generation);
        }
        self.tree = shown;
        true
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Root {
    Slots {
        left: Option<TChild>,
        center: Option<TChild>,
        right: Option<TChild>,
    },
    Custom(Option<TChild>),
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct RenderOutcome {
    pub changed: bool,
    pub failed: bool,
}

pub(super) struct State {
    pub lua: Lua,
    pub common: Rc<Common>,
    pub instances: HashMap<u64, Instance>,
    by_key: HashMap<(u32, Option<String>), u64>,
    /// Instances some layout shows, in layout order.
    pub active: Vec<u64>,
    pub roots: Vec<(String, Root)>,
    layout_ids: HashMap<String, u64>,
    wm_cache: Option<Table>,
    sys_cache: Option<Table>,
    mon_cache: HashMap<String, Table>,
    warned: HashSet<String>,
    last_error: Option<String>,
    /// `meguribar config check`: any widget's `init` or first render failing
    /// fails the load. Otherwise only that widget shows the error mark.
    strict: bool,
}

/// A load that did not finish: what went wrong and what it read, so a fix to a
/// required file still reloads.
#[derive(Debug)]
pub(super) struct LoadError {
    pub message: String,
    pub paths: Vec<PathBuf>,
}

impl State {
    /// Runs the config, its layout and every widget's first render. Effects it
    /// asks for wait in `deferred` until [`State::commit_effects`].
    ///
    /// The chunk and `bar.layout` must succeed; a widget whose `init` or first
    /// render fails only fails the load when `strict`. A live bar starts before
    /// MeguriWM answers, so a render that assumes a focused window must not
    /// cost the whole config.
    pub fn load(
        source: &ConfigSource,
        text: &str,
        common: Rc<Common>,
        env: &Env,
        strict: bool,
    ) -> Result<State, LoadError> {
        let lua = Lua::new();
        lua.set_app_data(Shared::new(
            common.clone(),
            source.dir.clone(),
            source.path.clone(),
        ));
        let mut state = State {
            lua,
            common,
            instances: HashMap::new(),
            by_key: HashMap::new(),
            active: Vec::new(),
            roots: Vec::new(),
            layout_ids: HashMap::new(),
            wm_cache: None,
            sys_cache: None,
            mon_cache: HashMap::new(),
            warned: HashSet::new(),
            last_error: None,
            strict,
        };
        match state.load_inner(source, text, env) {
            Ok(()) => Ok(state),
            Err(message) => Err(LoadError {
                message,
                paths: state.paths(),
            }),
        }
    }

    fn load_inner(&mut self, source: &ConfigSource, text: &str, env: &Env) -> Result<(), String> {
        install_watchdog(&self.lua).map_err(lua_err("setup"))?;
        api::install(&self.lua).map_err(lua_err("setup"))?;
        let chunk = self
            .lua
            .load(text)
            .set_name(source.chunk_name())
            .into_function()
            .map_err(|e| message(&e))?;
        guarded::<()>(&self.lua, env.limits.load, "config", &chunk, ())?;
        shared(&self.lua).loading = false;
        let has_layout = internal(&self.lua)
            .and_then(|t| t.raw_get::<Option<Function>>("layout"))
            .map_err(lua_err("config"))?
            .is_some();
        if !has_layout {
            self.warn_once(
                "config",
                "the config never calls bar.layout; the bar is empty",
            );
        }
        let fresh = self.eval_layout(env)?;
        for id in fresh {
            let out = self.render(id, env);
            if out.failed && self.strict {
                let what = self.describe(id);
                let msg = self.last_error.take().unwrap_or_default();
                return Err(format!("{what}: {msg}"));
            }
        }
        Ok(())
    }

    pub fn paths(&self) -> Vec<PathBuf> {
        self.lua
            .app_data_ref::<Shared>()
            .map(|s| s.paths.clone())
            .unwrap_or_default()
    }

    pub fn config(&self) -> BarConfig {
        shared(&self.lua).config.clone()
    }

    pub fn intervals(&self) -> StatsIntervals {
        shared(&self.lua).config.intervals
    }

    fn host(&self) -> Rc<dyn RuntimeHost> {
        self.common.host.clone()
    }

    fn warn_once(&mut self, scope: &str, msg: &str) {
        if self.warned.insert(format!("{scope}\u{0}{msg}")) {
            self.host().log_warn(&format!("{scope}: {msg}"));
        }
    }

    fn describe(&self, id: u64) -> String {
        match self.instances.get(&id) {
            Some(i) => match &i.monitor {
                Some(m) => format!("widget #{} on {m}", i.def + 1),
                None => format!("widget #{}", i.def + 1),
            },
            None => format!("widget instance {id}"),
        }
    }

    /// Lets effects asked for while loading happen; called once swapped in.
    pub fn commit_effects(&mut self) {
        let deferred = {
            let mut s = shared(&self.lua);
            s.staging = false;
            std::mem::take(&mut s.deferred)
        };
        let host = self.host();
        for d in deferred {
            run_deferred(host.as_ref(), d);
        }
    }

    pub fn invalidate_wm(&mut self) {
        self.wm_cache = None;
    }

    pub fn invalidate_sys(&mut self) {
        self.sys_cache = None;
    }

    pub fn invalidate_monitors(&mut self) {
        self.mon_cache.clear();
    }

    fn monitor_table(&mut self, m: &MonitorInfo) -> mlua::Result<Table> {
        if let Some(t) = self.mon_cache.get(&m.uuid) {
            return Ok(t.clone());
        }
        let t = monitor_value(&self.lua, m)?;
        self.mon_cache.insert(m.uuid.clone(), t.clone());
        Ok(t)
    }

    fn wm_table(&mut self, env: &Env) -> mlua::Result<Table> {
        if let Some(t) = &self.wm_cache {
            return Ok(t.clone());
        }
        let t = wm_value(&self.lua, env.connected, env.wm)?;
        self.wm_cache = Some(t.clone());
        Ok(t)
    }

    fn sys_table(&mut self, env: &Env) -> mlua::Result<Table> {
        if let Some(t) = &self.sys_cache {
            return Ok(t.clone());
        }
        let t = sys_value(&self.lua, env.sys)?;
        self.sys_cache = Some(t.clone());
        Ok(t)
    }

    // -- Layout -------------------------------------------------------------

    /// Evaluates `bar.layout` for every monitor and makes the instances it
    /// shows. Returns the instances that are new (not rendered yet). On error
    /// nothing changes.
    pub fn eval_layout(&mut self, env: &Env) -> Result<Vec<u64>, String> {
        let lua = self.lua.clone();
        let layout: Option<Function> = internal(&lua)
            .and_then(|t| t.raw_get("layout"))
            .map_err(lua_err("bar.layout"))?;
        let font = shared(&lua).config.font.clone();
        let mut roots = Vec::new();
        let mut layout_ids = HashMap::new();
        let mut layout_handlers = Vec::new();
        let mut warnings = Vec::new();
        if let Some(f) = layout {
            for m in env.monitors {
                let lid = self
                    .layout_ids
                    .get(&m.uuid)
                    .copied()
                    .unwrap_or_else(|| self.common.next_id());
                let mt = self.monitor_table(m).map_err(lua_err("bar.layout"))?;
                let v: Value = guarded(&lua, env.limits.call, "bar.layout", &f, mt)?;
                let ht = lua.create_table().map_err(lua_err("bar.layout"))?;
                let mut conv = Conv {
                    lua: &lua,
                    widget_id: lid,
                    generation: 0,
                    handlers: ht.clone(),
                    font: &font,
                    allow_widgets: true,
                    ids: HashSet::new(),
                    warnings: Vec::new(),
                };
                let root = (|| -> mlua::Result<Root> {
                    Ok(match &v {
                        Value::Table(t) if !is_node(t) => Root::Slots {
                            left: conv.child(&t.raw_get("left")?, "left", 0)?,
                            center: conv.child(&t.raw_get("center")?, "center", 0)?,
                            right: conv.child(&t.raw_get("right")?, "right", 0)?,
                        },
                        other => Root::Custom(conv.root(other)?),
                    })
                })()
                .map_err(lua_err("bar.layout"))?;
                warnings.extend(conv.warnings);
                roots.push((m.uuid.clone(), root));
                layout_ids.insert(m.uuid.clone(), lid);
                layout_handlers.push((lid, ht));
            }
        }
        // Instances, in layout order.
        let defs = shared(&lua).defs.clone();
        let mut active = Vec::new();
        let mut fresh = Vec::new();
        for (uuid, root) in &roots {
            let mut refs = Vec::new();
            let mut collect = |c: &Option<TChild>| match c {
                Some(TChild::Node(t)) => t.widgets(&mut refs),
                Some(TChild::Widget(d)) => refs.push(*d),
                None => {}
            };
            match root {
                Root::Slots {
                    left,
                    center,
                    right,
                } => {
                    collect(left);
                    collect(center);
                    collect(right);
                }
                Root::Custom(c) => collect(c),
            }
            for def in refs {
                let Some(d) = defs.get(def as usize) else {
                    continue;
                };
                let key = (def, d.per_monitor.then(|| uuid.clone()));
                let id = match self.by_key.get(&key) {
                    Some(id) => *id,
                    None => {
                        let m = env.monitors.iter().find(|m| &m.uuid == uuid);
                        let id = self.make_instance(def, key.1.clone(), m, env)?;
                        self.by_key.insert(key, id);
                        fresh.push(id);
                        id
                    }
                };
                if !active.contains(&id) {
                    active.push(id);
                }
            }
        }
        // Commit.
        let all_handlers = handlers(&lua).map_err(lua_err("bar.layout"))?;
        for (uuid, old) in &self.layout_ids {
            if !layout_ids.contains_key(uuid) {
                let _ = all_handlers.raw_set(*old, Value::Nil);
            }
        }
        for (lid, ht) in layout_handlers {
            all_handlers
                .raw_set(lid, ht)
                .map_err(lua_err("bar.layout"))?;
        }
        for w in warnings {
            self.warn_once("bar.layout", &w);
        }
        self.roots = roots;
        self.layout_ids = layout_ids;
        // A widget not shown anywhere is not rendered; one shown again keeps its
        // state and last tree.
        fresh.retain(|id| active.contains(id));
        let mut by_def: HashMap<u32, Vec<u64>> = HashMap::new();
        for id in &active {
            if let Some(i) = self.instances.get(id) {
                by_def.entry(i.def).or_default().push(*id);
            }
        }
        shared(&lua).def_instances = by_def;
        self.active = active;
        Ok(fresh)
    }

    fn make_instance(
        &mut self,
        def: u32,
        monitor: Option<String>,
        m: Option<&MonitorInfo>,
        env: &Env,
    ) -> Result<u64, String> {
        let lua = self.lua.clone();
        let id = self.common.next_id();
        let what = match &monitor {
            Some(m) => format!("widget #{} init on {m}", def + 1),
            None => format!("widget #{} init", def + 1),
        };
        let made = (|| -> Result<Table, String> {
            let spec: Table = internal(&lua)
                .and_then(|t| t.raw_get::<Table>("defs"))
                .and_then(|d| d.raw_get(def))
                .map_err(lua_err(&what))?;
            let init: Value = spec.raw_get("init").map_err(lua_err(&what))?;
            let st = lua.create_table().map_err(lua_err(&what))?;
            // A table `init` is copied whole, so instances on different
            // monitors never share a nested table; what a function returns is
            // already the instance's own.
            let copy = matches!(init, Value::Table(_));
            let source = match init {
                Value::Table(t) => Some(t),
                Value::Function(f) => {
                    let mt = match m {
                        Some(m) => Value::Table(self.monitor_table(m).map_err(lua_err(&what))?),
                        None => Value::Nil,
                    };
                    match guarded::<Value>(&lua, env.limits.call, &what, &f, mt)? {
                        Value::Table(t) => Some(t),
                        Value::Nil => None,
                        other => {
                            return Err(format!(
                                "{what}: must return a table, got {}",
                                other.type_name()
                            ));
                        }
                    }
                }
                _ => None,
            };
            if let Some(t) = source {
                let mut seen = HashMap::new();
                for pair in t.pairs::<Value, Value>() {
                    let (k, v) = pair.map_err(lua_err(&what))?;
                    let v = if copy {
                        deep_copy(&lua, v, &mut seen).map_err(lua_err(&what))?
                    } else {
                        v
                    };
                    st.raw_set(k, v).map_err(lua_err(&what))?;
                }
            }
            apply_preset(&lua, def, &st).map_err(lua_err(&what))?;
            Ok(st)
        })();
        let (state, init_failed) = match made {
            Ok(st) => (st, false),
            Err(e) if self.strict => return Err(e),
            Err(e) => {
                // Only this instance: an empty state and the error mark.
                self.host().log_warn(&e);
                let st = lua.create_table().map_err(lua_err(&what))?;
                apply_preset(&lua, def, &st).map_err(lua_err(&what))?;
                (st, true)
            }
        };
        internal(&lua)
            .and_then(|t| t.raw_get::<Table>("states"))
            .and_then(|s| s.raw_set(id, state))
            .map_err(lua_err(&what))?;
        self.instances.insert(
            id,
            Instance {
                def,
                monitor,
                generation: 0,
                tree: None,
                good: None,
                ok_once: false,
                errors: 0,
                disabled: false,
                renders: 0,
                init_failed,
            },
        );
        Ok(id)
    }

    // -- Render -------------------------------------------------------------

    fn ctx(&mut self, id: u64, env: &Env) -> mlua::Result<Table> {
        let lua = self.lua.clone();
        let inst_monitor = self.instances.get(&id).and_then(|i| i.monitor.clone());
        let monitor = match &inst_monitor {
            Some(uuid) => env.monitors.iter().find(|m| &m.uuid == uuid),
            None => env
                .monitors
                .iter()
                .find(|m| m.primary)
                .or_else(|| env.monitors.first()),
        };
        let ctx = lua.create_table_with_capacity(0, 6)?;
        if let Some(m) = monitor {
            ctx.raw_set("monitor", self.monitor_table(m)?)?;
        }
        ctx.raw_set("wm", self.wm_table(env)?)?;
        ctx.raw_set("sys", self.sys_table(env)?)?;
        let states: Table = internal(&lua)?.raw_get("states")?;
        ctx.raw_set("state", states.raw_get::<Value>(id)?)?;
        ctx.raw_set(
            "set",
            lua.create_function(move |lua, mut args: MultiValue| {
                if args.len() >= 3 && matches!(args.front(), Some(Value::Table(_))) {
                    args.pop_front();
                }
                let k = args.pop_front().unwrap_or(Value::Nil);
                let v = args.pop_front().unwrap_or(Value::Nil);
                let states: Table = internal(lua)?.raw_get("states")?;
                if let Some(st) = states.raw_get::<Option<Table>>(id)? {
                    st.set(k, v)?;
                }
                let mut s = shared(lua);
                if s.rendering != Some(id) {
                    s.dirty_instances.insert(id);
                }
                Ok(())
            })?,
        )?;
        ctx.raw_set(
            "refresh",
            lua.create_function(move |lua, _: MultiValue| {
                let mut s = shared(lua);
                if s.rendering != Some(id) {
                    s.dirty_instances.insert(id);
                }
                Ok(())
            })?,
        )?;
        Ok(ctx)
    }

    /// Renders one instance. A failure keeps what it showed before (or an
    /// error badge) and its old handlers.
    pub fn render(&mut self, id: u64, env: &Env) -> RenderOutcome {
        let Some(inst) = self.instances.get(&id) else {
            return RenderOutcome::default();
        };
        if inst.disabled {
            return RenderOutcome::default();
        }
        let def = inst.def;
        let generation = inst.generation;
        let lua = self.lua.clone();
        let font = shared(&lua).config.font.clone();
        let result = (|| -> Result<(Option<UiNode>, Table, Vec<String>), String> {
            let what = "render";
            let render: Function = internal(&lua)
                .and_then(|t| t.raw_get::<Table>("defs"))
                .and_then(|d| d.raw_get::<Table>(def))
                .and_then(|spec| spec.raw_get("render"))
                .map_err(lua_err(what))?;
            let ctx = self.ctx(id, env).map_err(lua_err(what))?;
            shared(&lua).rendering = Some(id);
            let out = guarded::<Value>(&lua, env.limits.call, what, &render, ctx);
            shared(&lua).rendering = None;
            let v = out?;
            let ht = lua.create_table().map_err(lua_err(what))?;
            let mut conv = Conv {
                lua: &lua,
                widget_id: id,
                generation,
                handlers: ht.clone(),
                font: &font,
                allow_widgets: false,
                ids: HashSet::new(),
                warnings: Vec::new(),
            };
            let tree = match conv.root(&v).map_err(lua_err(what))? {
                Some(TChild::Node(t)) => Some(t.expand(&mut |_| None)),
                _ => None,
            };
            Ok((tree, ht, conv.warnings))
        })();
        let scope = self.describe(id);
        let host = self.host();
        let inst = self.instances.get_mut(&id).expect("checked above");
        inst.renders += 1;
        match result {
            Ok((tree, ht, warnings)) => {
                inst.errors = 0;
                inst.ok_once = true;
                inst.good = tree;
                let changed = inst.refresh_tree(id);
                // Wholesale: the old closures are garbage from here on.
                if let Ok(all) = handlers(&lua) {
                    let _ = all.raw_set(id, ht);
                }
                for w in warnings {
                    self.warn_once(&scope, &w);
                }
                RenderOutcome {
                    changed,
                    failed: false,
                }
            }
            Err(msg) => {
                inst.errors += 1;
                // The last good subtree stays, with the error mark next to it.
                let changed = inst.refresh_tree(id);
                if inst.errors >= MAX_WIDGET_ERRORS {
                    inst.disabled = true;
                    // Its old handlers must not fire any more.
                    if let Ok(all) = handlers(&lua) {
                        let _ = all.raw_set(id, Value::Nil);
                    }
                    host.log_error(&format!(
                        "{scope}: {msg} ({} failures in a row; disabled until the next reload)",
                        inst.errors
                    ));
                } else {
                    host.log_warn(&format!(
                        "{scope}: {msg} (failure {}/{MAX_WIDGET_ERRORS})",
                        inst.errors
                    ));
                }
                self.last_error = Some(msg);
                RenderOutcome {
                    changed,
                    failed: true,
                }
            }
        }
    }

    /// Instances marked dirty since the last call, in layout order.
    pub fn take_dirty(&mut self) -> Vec<u64> {
        let (defs, insts) = {
            let mut s = shared(&self.lua);
            (
                std::mem::take(&mut s.dirty_defs),
                std::mem::take(&mut s.dirty_instances),
            )
        };
        if defs.is_empty() && insts.is_empty() {
            return Vec::new();
        }
        self.active
            .iter()
            .copied()
            .filter(|id| {
                insts.contains(id)
                    || self
                        .instances
                        .get(id)
                        .is_some_and(|i| defs.contains(&i.def))
            })
            .collect()
    }

    // -- Events -------------------------------------------------------------

    /// Marks subscribed widgets dirty and runs matching `wm.on` listeners.
    pub fn dispatch(&mut self, name: &str, data: EventData, env: &Env) {
        {
            let mut s = shared(&self.lua);
            let mut marked = Vec::new();
            for (i, d) in s.defs.iter().enumerate() {
                if d.subscribe.iter().any(|p| pattern_matches(p, name))
                    && let Some(ids) = s.def_instances.get(&(i as u32))
                {
                    marked.extend_from_slice(ids);
                }
            }
            s.dirty_instances.extend(marked);
            if !s.listeners.iter().any(|(_, p)| pattern_matches(p, name)) {
                return;
            }
        }
        let lua = self.lua.clone();
        let data = match data {
            EventData::Value(v) => Ok(v),
            EventData::Wm => self.wm_table(env).map(Value::Table),
            EventData::Sys => self.sys_table(env).map(Value::Table),
        };
        let Ok(data) = data else { return };
        let Ok(listeners) = internal(&lua).and_then(|t| t.raw_get::<Table>("listeners")) else {
            return;
        };
        let matching: Vec<(u64, String)> = shared(&lua)
            .listeners
            .iter()
            .filter(|(_, p)| pattern_matches(p, name))
            .cloned()
            .collect();
        for (id, p) in matching {
            // Turned off by an earlier listener of the same event: skipped.
            let Ok(Some(f)) = listeners.raw_get::<Option<Function>>(id) else {
                continue;
            };
            if let Err(e) = guarded::<()>(
                &lua,
                env.limits.call,
                &format!("wm.on(\"{p}\")"),
                &f,
                (name, data.clone()),
            ) {
                self.host().log_warn(&e);
            }
        }
    }

    /// Delivers `bar.emit` events queued so far. `true` if there were any.
    pub fn drain_events(&mut self, env: &Env) -> bool {
        let lua = self.lua.clone();
        if std::mem::take(&mut shared(&lua).pending_events) == 0 {
            return false;
        }
        let Ok(int) = internal(&lua) else {
            return false;
        };
        let Ok(events) = int.raw_get::<Table>("events") else {
            return false;
        };
        let _ = lua.create_table().and_then(|t| int.raw_set("events", t));
        for i in 1..=events.raw_len() {
            let Ok(pair) = events.raw_get::<Table>(i) else {
                continue;
            };
            let Ok(name) = pair.raw_get::<String>(1) else {
                continue;
            };
            let data = pair.raw_get::<Value>(2).unwrap_or(Value::Nil);
            self.dispatch(&name, EventData::Value(data), env);
        }
        true
    }

    pub fn input(&mut self, ev: &InputEvent, env: &Env) {
        let lua = self.lua.clone();
        let (widget_id, node_key, kind, monitor) = match ev {
            InputEvent::Click {
                monitor_uuid,
                widget_id,
                node_key,
                button,
                ..
            } => (
                *widget_id,
                node_key,
                match button {
                    ClickButton::Left => "click",
                    ClickButton::Right => "right_click",
                    ClickButton::Middle => "middle_click",
                },
                monitor_uuid,
            ),
            InputEvent::Hover {
                monitor_uuid,
                widget_id,
                node_key,
                ..
            } => (*widget_id, node_key, "hover", monitor_uuid),
            InputEvent::Scroll {
                monitor_uuid,
                widget_id,
                node_key,
                ..
            } => (*widget_id, node_key, "scroll", monitor_uuid),
        };
        // Gone (re-rendered away, or from before a reload): dropped quietly.
        let Some(f) = handlers(&lua)
            .ok()
            .and_then(|h| h.raw_get::<Option<Table>>(widget_id).ok().flatten())
            .and_then(|w| w.raw_get::<Option<Table>>(node_key.as_str()).ok().flatten())
            .and_then(|n| n.raw_get::<Option<Function>>(kind).ok().flatten())
        else {
            return;
        };
        let arg = (|| -> mlua::Result<Table> {
            let t = lua.create_table()?;
            t.raw_set("monitor", monitor.as_str())?;
            t.raw_set("key", node_key.as_str())?;
            let mods = |m: &Modifiers| -> mlua::Result<Table> {
                let t = lua.create_table_with_capacity(0, 4)?;
                t.raw_set("shift", m.shift)?;
                t.raw_set("control", m.control)?;
                t.raw_set("option", m.option)?;
                t.raw_set("command", m.command)?;
                Ok(t)
            };
            match ev {
                InputEvent::Click {
                    button, modifiers, ..
                } => {
                    t.raw_set(
                        "button",
                        match button {
                            ClickButton::Left => "left",
                            ClickButton::Right => "right",
                            ClickButton::Middle => "middle",
                        },
                    )?;
                    t.raw_set("modifiers", mods(modifiers)?)?;
                }
                InputEvent::Hover { entered, .. } => t.raw_set("entered", *entered)?,
                InputEvent::Scroll {
                    steps,
                    inverted,
                    modifiers,
                    ..
                } => {
                    t.raw_set("steps", *steps)?;
                    t.raw_set("inverted", *inverted)?;
                    t.raw_set("modifiers", mods(modifiers)?)?;
                }
            }
            Ok(t)
        })();
        let Ok(arg) = arg else { return };
        let what = format!("{} {kind} handler", self.describe_any(widget_id));
        if let Err(e) = guarded::<()>(&lua, env.limits.call, &what, &f, arg) {
            self.host().log_warn(&e);
        }
    }

    fn describe_any(&self, id: u64) -> String {
        if self.instances.contains_key(&id) {
            self.describe(id)
        } else {
            "layout".to_owned()
        }
    }

    pub fn exec_result(&mut self, r: ExecResult, env: &Env) {
        let lua = self.lua.clone();
        let Ok(exec) = internal(&lua).and_then(|t| t.raw_get::<Table>("exec")) else {
            return;
        };
        let Ok(Some(f)) = exec.raw_get::<Option<Function>>(r.id) else {
            return;
        };
        let _ = exec.raw_set(r.id, Value::Nil);
        // Superseded by a deduped request: forgotten without a call.
        if r.dropped {
            return;
        }
        let arg = (|| -> mlua::Result<Table> {
            let t = lua.create_table_with_capacity(0, 5)?;
            t.raw_set("ok", r.ok)?;
            t.raw_set("code", r.code)?;
            t.raw_set("stdout", r.stdout.as_str())?;
            t.raw_set("stderr", r.stderr.as_str())?;
            t.raw_set("timed_out", r.timed_out)?;
            Ok(t)
        })();
        let Ok(arg) = arg else { return };
        if let Err(e) = guarded::<()>(&lua, env.limits.call, "bar.exec callback", &f, arg) {
            self.host().log_warn(&e);
        }
    }

    // -- Timers -------------------------------------------------------------

    pub fn next_deadline(&self) -> Option<Instant> {
        let s = shared(&self.lua);
        s.timers
            .iter()
            .filter(|Reverse((_, id))| s.timer_intervals.contains_key(id))
            .map(|Reverse((at, _))| *at)
            .min()
    }

    pub fn fire_timers(&mut self, now: Instant, env: &Env) -> usize {
        let lua = self.lua.clone();
        let mut fired = 0;
        loop {
            let due = {
                let mut s = shared(&lua);
                match s.timers.peek() {
                    Some(Reverse((at, _))) if *at <= now => {
                        let Reverse((at, id)) = s.timers.pop().expect("peeked");
                        match s.timer_intervals.get(&id).copied() {
                            Some(iv) => {
                                let next = at
                                    .checked_add(iv)
                                    .filter(|n| *n > now)
                                    .or_else(|| now.checked_add(iv));
                                match next {
                                    Some(next) => s.timers.push(Reverse((next, id))),
                                    // Beyond what `Instant` holds: never again.
                                    None => {
                                        s.timer_intervals.remove(&id);
                                    }
                                }
                                Some(Some(id))
                            }
                            // Cancelled: forgotten here.
                            None => Some(None),
                        }
                    }
                    _ => None,
                }
            };
            let Some(due) = due else { break };
            let Some(id) = due else { continue };
            let Ok(Some(f)) = internal(&lua)
                .and_then(|t| t.raw_get::<Table>("timers"))
                .and_then(|t| t.raw_get::<Option<Function>>(id))
            else {
                continue;
            };
            fired += 1;
            if let Err(e) = guarded::<()>(&lua, env.limits.call, "bar.timer callback", &f, ()) {
                self.host().log_warn(&e);
            }
        }
        fired
    }

    // -- Snapshot -----------------------------------------------------------

    fn widget_tree(&self, def: u32, uuid: &str) -> Option<UiNode> {
        let per_monitor = shared(&self.lua)
            .defs
            .get(def as usize)
            .is_some_and(|d| d.per_monitor);
        let key = (def, per_monitor.then(|| uuid.to_owned()));
        let id = self.by_key.get(&key)?;
        self.instances.get(id)?.tree.clone()
    }

    fn expand(&self, c: &Option<TChild>, uuid: &str) -> Option<UiNode> {
        match c.as_ref()? {
            TChild::Node(t) => Some(t.expand(&mut |d| self.widget_tree(d, uuid))),
            TChild::Widget(d) => self.widget_tree(*d, uuid),
        }
    }

    pub fn monitor_trees(&self) -> Vec<MonitorTree> {
        self.roots
            .iter()
            .map(|(uuid, root)| MonitorTree {
                monitor_uuid: uuid.clone(),
                root: match root {
                    Root::Slots {
                        left,
                        center,
                        right,
                    } => MonitorRoot::Slots {
                        left: self.expand(left, uuid).map(Box::new),
                        center: self.expand(center, uuid).map(Box::new),
                        right: self.expand(right, uuid).map(Box::new),
                    },
                    Root::Custom(c) => match self.expand(c, uuid) {
                        Some(n) => MonitorRoot::Custom(Box::new(n)),
                        None => MonitorRoot::Slots {
                            left: None,
                            center: None,
                            right: None,
                        },
                    },
                },
            })
            .collect()
    }

    /// Subscription patterns of everything shown and not disabled, plus
    /// `wm.on` listeners.
    pub fn providers(&self) -> HashSet<ProviderKind> {
        let s = shared(&self.lua);
        let mut patterns: Vec<&str> = s.listeners.iter().map(|(_, p)| p.as_str()).collect();
        for (def, d) in s.defs.iter().enumerate() {
            let live = s.def_instances.get(&(def as u32)).is_some_and(|ids| {
                ids.iter()
                    .any(|id| self.instances.get(id).is_some_and(|i| !i.disabled))
            });
            if live {
                patterns.extend(d.subscribe.iter().map(String::as_str));
            }
        }
        providers_for(patterns)
    }

    /// Emitted events not delivered yet, or widgets waiting for a render.
    pub fn has_pending_work(&self) -> bool {
        let s = shared(&self.lua);
        s.pending_events > 0 || !s.dirty_instances.is_empty() || !s.dirty_defs.is_empty()
    }

    /// Whether any widget shown subscribes to WM events.
    fn wm_subscribers(&self) -> Vec<u64> {
        let s = shared(&self.lua);
        let mut out = Vec::new();
        for (def, d) in s.defs.iter().enumerate() {
            if d.subscribe
                .iter()
                .any(|p| p.starts_with("wm") || p.starts_with('*'))
                && let Some(ids) = s.def_instances.get(&(def as u32))
            {
                out.extend_from_slice(ids);
            }
        }
        out
    }

    pub fn mark_wm_subscribers(&mut self) {
        let ids = self.wm_subscribers();
        shared(&self.lua).dirty_instances.extend(ids);
    }

    pub fn take_config_changed(&mut self) -> bool {
        std::mem::take(&mut shared(&self.lua).config_changed)
    }
}

/// Data handed to `wm.on` listeners with an event.
pub(super) enum EventData {
    Value(Value),
    Wm,
    Sys,
}

// ---------------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------------

/// Everything the `meguribar-lua` thread owns.
pub struct Engine {
    common: Rc<Common>,
    source: ConfigSource,
    limits: Limits,
    state: Option<State>,
    monitors: Vec<MonitorInfo>,
    wm: Option<StateDto>,
    sys: SysState,
    providers: HashSet<ProviderKind>,
    /// Last sent to the host; it starts with the defaults.
    intervals: StatsIntervals,
    last: Option<BarSnapshot>,
    error_banner: Option<String>,
    snapshot_dirty: bool,
    watch: Option<ConfigWatch>,
    /// What a failed load read, watched until a load succeeds.
    extra_paths: Vec<PathBuf>,
}

macro_rules! env {
    ($self:ident) => {
        Env {
            monitors: &$self.monitors,
            wm: $self.wm.as_ref(),
            connected: $self.common.connected.get(),
            sys: &$self.sys,
            limits: $self.limits,
        }
    };
}

impl Engine {
    /// Loads `source`; if it fails, the built-in config runs with the error on
    /// the bar, and a later save of the file reloads it.
    pub fn new(
        source: ConfigSource,
        host: Rc<dyn RuntimeHost>,
        limits: Limits,
        monitors: Vec<MonitorInfo>,
    ) -> Self {
        let sys = SysState {
            clock: local_clock(now_unix()),
            ..SysState::default()
        };
        let mut engine = Engine {
            common: Rc::new(Common::new(host)),
            source,
            limits,
            state: None,
            monitors,
            wm: None,
            sys,
            providers: HashSet::new(),
            intervals: StatsIntervals::default(),
            last: None,
            error_banner: None,
            snapshot_dirty: true,
            watch: None,
            extra_paths: Vec::new(),
        };
        match engine.try_load(&engine.source.clone()) {
            Ok(state) => engine.commit(state),
            Err(e) => {
                engine.report(&e.message);
                let failed_paths = e.paths;
                if engine.source.path.is_some() {
                    let builtin = ConfigSource {
                        dir: engine.source.dir.clone(),
                        ..ConfigSource::builtin()
                    };
                    if let Ok(state) = engine.try_load(&builtin) {
                        let banner = engine.error_banner.take();
                        engine.commit(state);
                        engine.error_banner = banner;
                    }
                }
                engine.extra_paths = failed_paths;
            }
        }
        engine.flush();
        engine
    }

    fn host(&self) -> &dyn RuntimeHost {
        self.common.host.as_ref()
    }

    fn try_load(&self, source: &ConfigSource) -> Result<State, LoadError> {
        let text = source.read().map_err(|message| LoadError {
            message,
            paths: source.path.iter().cloned().collect(),
        })?;
        State::load(source, &text, self.common.clone(), &env!(self), false)
    }

    /// Swaps `state` in: the old one's timers, callbacks and handlers go with
    /// it, and so do its running commands.
    fn commit(&mut self, mut state: State) {
        let old = self.state.take();
        drop(old);
        self.host().cancel_all_exec();
        state.commit_effects();
        self.state = Some(state);
        self.extra_paths.clear();
        self.error_banner = None;
        self.snapshot_dirty = true;
        self.update_providers();
        self.update_watch();
    }

    fn report(&mut self, msg: &str) {
        self.host().log_error(&format!("config: {msg}"));
        if self.common.connected.get() {
            self.host().send_wm(WmCommand::Notify {
                title: "meguribar: config error".to_owned(),
                body: msg.to_owned(),
            });
            // An older banner would describe an error that is no longer the
            // current one; the notification replaces it.
            if self.error_banner.take().is_some() {
                self.snapshot_dirty = true;
            }
        } else {
            self.error_banner = Some(msg.to_owned());
            self.snapshot_dirty = true;
        }
    }

    pub fn reload(&mut self) {
        self.source.refresh();
        let source = self.source.clone();
        match self.try_load(&source) {
            Ok(state) => self.commit(state),
            Err(e) => {
                self.report(&e.message);
                self.extra_paths = e.paths;
                self.update_watch();
            }
        }
    }

    pub fn set_watch(&mut self, watch: ConfigWatch) {
        self.watch = Some(watch);
        self.update_watch();
    }

    /// The config file, everything it required, what a failed load read, and
    /// the usual place of a config not written yet.
    pub fn watch_paths(&self) -> Vec<PathBuf> {
        let mut paths = self.state.as_ref().map(State::paths).unwrap_or_default();
        if let Some(p) = &self.source.path
            && !paths.contains(p)
        {
            paths.push(p.clone());
        }
        for p in self.extra_paths.iter().chain(self.source.fallback.iter()) {
            if !paths.contains(p) {
                paths.push(p.clone());
            }
        }
        paths
    }

    fn update_watch(&mut self) {
        let paths = self.watch_paths();
        if let Some(w) = &self.watch
            && w.paths() != paths
        {
            w.set(paths);
        }
    }

    fn update_providers(&mut self) {
        // Before the providers, so the ones starting now take the new periods.
        let intervals = self
            .state
            .as_ref()
            .map_or_else(StatsIntervals::default, State::intervals);
        if intervals != self.intervals {
            self.intervals = intervals;
            self.host().set_stats_intervals(intervals);
        }
        let now = self
            .state
            .as_ref()
            .map(State::providers)
            .unwrap_or_default();
        if now != self.providers {
            // CPU's and network's first readings come later; until then a
            // restarted one must read as nil, not as the value from before it stopped.
            let cpu = !now.contains(&ProviderKind::Cpu) && self.sys.cpu.take().is_some();
            let net = !now.contains(&ProviderKind::Network) && self.sys.network.take().is_some();
            if (cpu || net)
                && let Some(s) = self.state.as_mut()
            {
                s.invalidate_sys();
            }
            self.providers = now.clone();
            self.host().set_providers(now);
        }
    }

    /// Applies one message without rendering. `false` on `Shutdown`.
    pub fn apply(&mut self, msg: LuaMsg) -> bool {
        match msg {
            LuaMsg::Shutdown => return false,
            LuaMsg::Reload => self.reload(),
            LuaMsg::SetMonitors(m) => self.set_monitors(m),
            LuaMsg::WmUpdate(u) => self.wm_update(u),
            LuaMsg::ProviderEvent(e) => self.provider(e),
            LuaMsg::Input(ev) => {
                let env = env!(self);
                if let Some(s) = self.state.as_mut() {
                    s.input(&ev, &env);
                }
            }
            LuaMsg::ExecResult(r) => {
                let env = env!(self);
                if let Some(s) = self.state.as_mut() {
                    s.exec_result(r, &env);
                }
            }
        }
        true
    }

    /// [`Engine::apply`] then [`Engine::flush`].
    pub fn handle(&mut self, msg: LuaMsg) -> bool {
        let go = self.apply(msg);
        if go {
            self.flush();
        }
        go
    }

    fn set_monitors(&mut self, monitors: Vec<MonitorInfo>) {
        if monitors == self.monitors {
            return;
        }
        self.monitors = monitors;
        self.snapshot_dirty = true;
        let env = env!(self);
        let Some(s) = self.state.as_mut() else {
            return;
        };
        s.invalidate_monitors();
        match s.eval_layout(&env) {
            Ok(fresh) => {
                for id in fresh {
                    s.render(id, &env);
                }
            }
            Err(e) => {
                self.common.host.log_error(&e);
            }
        }
        // Per-monitor widgets see a new `ctx.monitor`.
        let ids: Vec<u64> = s.active.clone();
        shared(&s.lua).dirty_instances.extend(ids);
        self.update_providers();
    }

    fn wm_update(&mut self, u: WmUpdate) {
        let mut names: Vec<String> = Vec::new();
        let mut connection_changed = false;
        match u {
            WmUpdate::Connected { .. } => {
                connection_changed = !self.common.connected.replace(true);
                names.push("wm.connected".into());
            }
            WmUpdate::Disconnected => {
                connection_changed = self.common.connected.replace(false);
                names.push("wm.disconnected".into());
            }
            WmUpdate::StateReset { state, .. } => {
                self.wm = Some(*state);
                names.push("wm.state.reset".into());
            }
            WmUpdate::Events {
                state, event_names, ..
            } => {
                self.wm = Some(*state);
                for n in event_names {
                    let n = format!("wm.{n}");
                    if !names.contains(&n) {
                        names.push(n);
                    }
                }
            }
            WmUpdate::ConfigReloaded { .. } => names.push("wm.config.reloaded".into()),
        }
        let env = env!(self);
        let Some(s) = self.state.as_mut() else {
            return;
        };
        s.invalidate_wm();
        if connection_changed {
            s.mark_wm_subscribers();
        }
        for n in &names {
            s.dispatch(n, EventData::Wm, &env);
        }
    }

    fn provider(&mut self, e: ProviderEvent) {
        // Sent just before its provider stopped: kept, it would show again
        // after a restart until the first new reading, which comes late.
        let late = match e {
            ProviderEvent::Cpu(_) => Some(ProviderKind::Cpu),
            ProviderEvent::Network(_) => Some(ProviderKind::Network),
            _ => None,
        };
        if late.is_some_and(|k| !self.providers.contains(&k)) {
            return;
        }
        let name = match e {
            ProviderEvent::ClockSecond(c) => {
                self.sys.clock = c;
                "sys.clock.second"
            }
            ProviderEvent::ClockMinute(c) => {
                self.sys.clock = c;
                "sys.clock.minute"
            }
            ProviderEvent::Battery {
                battery,
                low_power_mode,
            } => {
                self.sys.battery = battery;
                self.sys.low_power_mode = low_power_mode;
                "sys.battery"
            }
            ProviderEvent::Audio(a) => {
                self.sys.audio = a;
                "sys.audio"
            }
            ProviderEvent::FrontmostApp(f) => {
                self.sys.frontmost_app = f;
                "sys.frontmost_app"
            }
            ProviderEvent::Cpu(c) => {
                self.sys.cpu = Some(c);
                "sys.cpu"
            }
            ProviderEvent::Memory(m) => {
                self.sys.memory = Some(m);
                "sys.memory"
            }
            ProviderEvent::Disk(d) => {
                self.sys.disk = d;
                "sys.disk"
            }
            ProviderEvent::Gpu(g) => {
                self.sys.gpu = g;
                "sys.gpu"
            }
            ProviderEvent::Network(n) => {
                self.sys.network = n;
                "sys.network"
            }
        };
        let env = env!(self);
        if let Some(s) = self.state.as_mut() {
            s.invalidate_sys();
            s.dispatch(name, EventData::Sys, &env);
        }
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.state.as_ref().and_then(State::next_deadline)
    }

    /// Runs the timers due at `now`; renders happen at the next flush.
    pub fn fire_timers(&mut self, now: Instant) -> usize {
        let env = env!(self);
        self.state.as_mut().map_or(0, |s| s.fire_timers(now, &env))
    }

    /// Delivers queued events, re-renders each dirty widget once, and pushes
    /// the snapshot if it changed. `true` if a long `bar.emit` chain is still
    /// going: the caller flushes again soon, after looking at its messages.
    pub fn flush(&mut self) -> bool {
        let env = env!(self);
        let mut pending = false;
        if let Some(s) = self.state.as_mut() {
            for _ in 0..MAX_ROUNDS {
                let had_events = s.drain_events(&env);
                let dirty = s.take_dirty();
                if dirty.is_empty() && !had_events {
                    break;
                }
                for id in dirty {
                    if s.render(id, &env).changed {
                        self.snapshot_dirty = true;
                    }
                }
            }
            if s.take_config_changed() {
                self.snapshot_dirty = true;
            }
            pending = s.has_pending_work();
        }
        self.update_providers();
        if self.snapshot_dirty {
            self.snapshot_dirty = false;
            let snap = self.snapshot();
            if self.last.as_ref() != Some(&snap) {
                self.last = Some(snap.clone());
                self.host().push_snapshot(snap);
            }
        }
        pending
    }

    /// What the last [`Engine::flush`] left for the next one.
    pub fn has_pending_work(&self) -> bool {
        self.state.as_ref().is_some_and(State::has_pending_work)
    }

    pub fn snapshot(&self) -> BarSnapshot {
        match &self.state {
            Some(s) => BarSnapshot {
                config: s.config(),
                monitors: s.monitor_trees(),
                error_banner: self.error_banner.clone(),
            },
            None => BarSnapshot {
                config: BarConfig::default(),
                monitors: Vec::new(),
                error_banner: self.error_banner.clone(),
            },
        }
    }

    pub fn last_snapshot(&self) -> Option<&BarSnapshot> {
        self.last.as_ref()
    }

    pub fn active_providers(&self) -> &HashSet<ProviderKind> {
        &self.providers
    }

    pub fn error_banner(&self) -> Option<&str> {
        self.error_banner.as_deref()
    }

    pub fn connected(&self) -> bool {
        self.common.connected.get()
    }

    #[cfg(test)]
    pub(super) fn state(&self) -> Option<&State> {
        self.state.as_ref()
    }

    #[cfg(test)]
    pub(super) fn state_mut(&mut self) -> Option<&mut State> {
        self.state.as_mut()
    }
}

/// Loads a config with no effects, for `meguribar config check`: the chunk, the
/// layout on one notched and one plain monitor, and every first render.
pub fn check_source(source: &ConfigSource, host: Rc<dyn RuntimeHost>) -> Result<(), String> {
    let text = source.read()?;
    let monitors = sample_monitors();
    let sys = SysState {
        clock: local_clock(now_unix()),
        ..SysState::default()
    };
    let env = Env {
        monitors: &monitors,
        wm: None,
        connected: false,
        sys: &sys,
        limits: Limits::default(),
    };
    State::load(source, &text, Rc::new(Common::new(host)), &env, true)
        .map(drop)
        .map_err(|e| e.message)
}

pub(super) fn sample_monitors() -> Vec<MonitorInfo> {
    use crate::model::Rect;
    let notch = MonitorInfo::compute_notch(1512.0, 38.0, 660.0, 660.0);
    vec![
        MonitorInfo {
            uuid: "CHECK-BUILTIN".into(),
            display_id: 1,
            name: "Built-in Display".into(),
            bounds: Rect::new(0.0, 0.0, 1512.0, 982.0),
            visible: Rect::new(0.0, 38.0, 1512.0, 944.0),
            scale: 2.0,
            primary: true,
            safe_top: 38.0,
            aux_top_left_width: 660.0,
            aux_top_right_width: 660.0,
            notch,
        },
        MonitorInfo {
            uuid: "CHECK-EXTERNAL".into(),
            display_id: 2,
            name: "External".into(),
            bounds: Rect::new(1512.0, 0.0, 2560.0, 1440.0),
            visible: Rect::new(1512.0, 25.0, 2560.0, 1415.0),
            scale: 2.0,
            primary: false,
            safe_top: 0.0,
            aux_top_left_width: 0.0,
            aux_top_right_width: 0.0,
            notch: None,
        },
    ]
}
