//! What MeguriWM lacks of Hyprland's `hl` API is still there, so a Hyprland config runs:
//! such settings and functions do nothing and are listed as notices, and dispatchers
//! MeguriWM does not have leave their bindings out.

mod api;
mod dispatch;
mod notify;
mod objects;
mod require;
mod rules;
mod userdata;

use super::{
    anim::{Animations, Spec},
    keymap::{Action, Bind, Dsp, Flags, Keymap},
    keys::{self, Combo, KeyError, Trigger},
    value::{self, Store},
};
use crate::{
    core::CoreEvent,
    decor::Hud,
    query::{MonitorInfo, Snapshot, WindowInfo},
};
use api::install;
use meguri_core::Point;
use meguri_core::{
    Bezier, Command, Direction, Filter, Grab, LayoutKind, MonitorRef, Special, Toggle, WindowRule,
    WorkspaceRef,
    window_rule::{Dynamic, Pattern, Prop, Static, Vec2},
    workspace::COUNT,
};
use meguri_sys::{display::Hardware, input::Modifiers};
use mlua::{
    AnyUserData, FromLuaMulti, Function, HookTriggers, IntoLuaMulti, Lua, LuaOptions, MetaMethod,
    MultiValue, StdLib, Table, UserData, UserDataFields, UserDataMethods, Value, VmState,
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashSet},
    ffi::{CStr, CString},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

pub const VERSION: &str = "0.57.0";

/// Time limits of Lua code, as Hyprland's `LuaCaller.hpp` has them.
pub const LOAD_LIMIT: Duration = Duration::from_millis(1500);
pub const BIND_LIMIT: Duration = Duration::from_millis(100);
pub const DISPATCH_LIMIT: Duration = Duration::from_millis(100);
pub const EVENT_LIMIT: Duration = Duration::from_millis(50);

pub type Notices = BTreeMap<&'static str, BTreeSet<String>>;

pub const NO_EFFECT: &str = "no effect in MeguriWM";
pub const LEFT_OUT: &str = "not supported by MeguriWM, so their bindings are left out";
pub const LUA_PATTERN: &str = "looks like a Lua pattern, but MeguriWM uses Rust regexes (use \\ instead of %, e.g. [[^com\\.apple\\.finder$]])";

const EVENTS: [&str; 16] = [
    "hyprland.start",
    "hyprland.shutdown",
    "config.reloaded",
    "config.unload",
    "keybinds.submap",
    "monitor.focused",
    "monitor.added",
    "monitor.removed",
    "window.open",
    "window.close",
    "window.minimize",
    "window.move_to_workspace",
    "window.pin",
    "window.active",
    "workspace.active",
    "workspace.special_active",
];

/// Hyprland's other events: subscribing works, they never fire.
const QUIET_EVENTS: [&str; 20] = [
    "window.open_early",
    "window.destroy",
    "window.kill",
    "window.urgent",
    "window.title",
    "window.class",
    "window.fullscreen",
    "window.update_state",
    "window.update_rules",
    "window.bell",
    "layer.opened",
    "layer.closed",
    "monitor.layout_changed",
    "workspace.created",
    "workspace.created_early",
    "workspace.removed",
    "workspace.move_to_monitor",
    "config.props_refreshed",
    "screenshare.state",
    "input.keyboard.key",
];

/// Calls come from the config thread, inside Lua; none may call back into Lua.
pub trait Host {
    fn command(&self, command: Command);
    fn submap(&self) -> String;
    fn set_submap(&self, name: &str) -> Result<(), String>;
    fn exit(&self);
    fn reload(&self);
    fn exec(&self, cmd: &str) -> Result<(), String>;
    fn set_env(&self, name: &str, value: &str);
    fn rebind(&self);
    fn reconfigure(&self);
    /// Once the commands sent before have run. `None` while nothing runs to ask
    /// (before the core starts, `config check`).
    fn query(&self) -> Option<Arc<Snapshot>>;
    fn cursor(&self) -> Option<Point>;
    fn hardware(&self, display: u32) -> Hardware;
    /// The notifications of `hl.notification.create`, which outlive a reload. Asked
    /// once per load.
    fn hud(&self) -> Arc<Hud>;
}

/// A host with nothing behind it, for `config check`.
pub struct Dry;

impl Host for Dry {
    fn command(&self, _: Command) {}
    fn submap(&self) -> String {
        String::new()
    }
    fn set_submap(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn exit(&self) {}
    fn reload(&self) {}
    fn exec(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn set_env(&self, _: &str, _: &str) {}
    fn rebind(&self) {}
    fn reconfigure(&self) {}
    fn query(&self) -> Option<Arc<Snapshot>> {
        None
    }
    fn cursor(&self) -> Option<Point> {
        None
    }
    fn hardware(&self, _: u32) -> Hardware {
        Hardware::default()
    }
    /// Kept for the load alone, and drawn by nothing.
    fn hud(&self) -> Arc<Hud> {
        Arc::new(Hud::new())
    }
}

#[derive(Debug)]
pub struct BindEntry {
    pub keys: String,
    pub combo: Combo,
    pub submap: String,
    pub reset: Option<String>,
    pub flags: Flags,
    pub mouse: bool,
    pub description: Option<String>,
    pub action: Action,
    pub enabled: bool,
    pub removed: bool,
    pub left_out: bool,
}

#[derive(Debug)]
pub struct WorkspaceRuleEntry {
    pub workspace: String,
    pub filter: Result<Filter, String>,
    pub enabled: bool,
    pub gaps_in: Option<[i64; 4]>,
    pub gaps_out: Option<[i64; 4]>,
    pub animation: Option<String>,
    pub monitor: Option<String>,
    pub default: Option<bool>,
    pub no_shadow: Option<bool>,
    /// Only with a static filter (`Filter::is_static`).
    pub layout: Option<LayoutKind>,
}

#[derive(Debug)]
pub struct WindowRuleEntry {
    /// A rule made with the name of one adds to it. Empty for none.
    pub name: String,
    pub enabled: bool,
    pub rule: WindowRule,
}

struct TimerEntry {
    func: Option<Function>,
    timeout: Duration,
    repeat: bool,
    due: Option<Instant>,
}

struct Subscription {
    event: String,
    func: Option<Function>,
}

#[derive(Default)]
struct Watchdog(RefCell<Vec<(Instant, &'static str, Duration)>>);

impl Watchdog {
    fn extend(&self, by: Duration) {
        for (at, ..) in self.0.borrow_mut().iter_mut() {
            *at += by;
        }
    }

    fn check(&self) -> mlua::Result<()> {
        let now = Instant::now();
        let late = self.0.borrow().iter().find(|(at, ..)| now > *at).copied();
        match late {
            Some((_, what, limit)) => Err(mlua::Error::runtime(format!(
                "{what} took longer than {} ms",
                limit.as_millis()
            ))),
            None => Ok(()),
        }
    }
}

struct St {
    host: Rc<dyn Host>,
    hud: Arc<Hud>,
    dog: Rc<Watchdog>,
    dir: PathBuf,
    loading: bool,
    store: Store,
    anims: Animations,
    binds: Vec<BindEntry>,
    workspace_rules: Vec<WorkspaceRuleEntry>,
    window_rules: Vec<WindowRuleEntry>,
    deprecated: BTreeSet<&'static str>,
    functions: Vec<Function>,
    submap: Option<(String, Option<String>)>,
    errors: Vec<String>,
    notices: Notices,
    paths: Vec<PathBuf>,
    timers: Vec<TimerEntry>,
    subs: Vec<Subscription>,
    /// The `hl.dsp` factories, to tell one passed uncalled.
    factories: HashSet<usize>,
    view: Option<Arc<Snapshot>>,
    /// The window `window.close` is told of, while its subscribers run.
    closed_window: Option<WindowInfo>,
    /// The display `monitor.removed` is told of, while its subscribers run.
    removed_monitor: Option<MonitorInfo>,
}

fn st(lua: &Lua) -> mlua::AppDataRefMut<'_, St> {
    lua.app_data_mut::<St>().expect("config state")
}

pub fn message(e: &mlua::Error) -> String {
    match e {
        mlua::Error::RuntimeError(s) => s.clone(),
        mlua::Error::SyntaxError { message, .. } => message.clone(),
        mlua::Error::CallbackError { cause, .. } => message(cause),
        mlua::Error::WithContext { cause, .. } => message(cause),
        other => other.to_string(),
    }
}

fn here(lua: &Lua) -> String {
    for level in 1..16 {
        let found = lua.inspect_stack(level, |d| {
            let source = d.source();
            (source.what != "C").then(|| {
                format!(
                    "{}:{}",
                    source.short_src.as_deref().unwrap_or("?"),
                    d.current_line().unwrap_or(0)
                )
            })
        });
        match found {
            None => break,
            Some(None) => {}
            Some(Some(at)) => return at,
        }
    }
    String::new()
}

fn error(lua: &Lua, msg: impl std::fmt::Display) {
    let at = here(lua);
    let line = if at.is_empty() {
        msg.to_string()
    } else {
        format!("{at}: {msg}")
    };
    let mut s = st(lua);
    if s.loading {
        s.errors.push(line);
    } else {
        drop(s);
        crate::run::warn(format_args!("config: {line}"));
    }
}

/// The load reports them together; after it, a new one is printed once (a timer
/// calling `hl.get_active_window` does not repeat it).
fn notice(lua: &Lua, kind: &'static str, what: impl Into<String>) {
    let what = what.into();
    let mut s = st(lua);
    let loading = s.loading;
    let new = s.notices.entry(kind).or_default().insert(what.clone());
    drop(s);
    if new && !loading {
        crate::run::warn(format_args!("config: {kind}: {what}"));
    }
}

fn guarded<R: FromLuaMulti>(
    lua: &Lua,
    what: &'static str,
    limit: Duration,
    f: &Function,
    args: impl IntoLuaMulti,
) -> mlua::Result<R> {
    let dog = st(lua).dog.clone();
    dog.0
        .borrow_mut()
        .push((Instant::now() + limit, what, limit));
    objects::forget(lua);
    let result = f.call(args);
    objects::forget(lua);
    dog.0.borrow_mut().pop();
    result
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Integer(_) | Value::Number(_) => "number",
        other => other.type_name(),
    }
}

/// A string argument, as `luaL_checklstring` takes it: numbers become strings.
fn string_of(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.to_string_lossy()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn truthy(v: &Value) -> bool {
    !matches!(v, Value::Nil | Value::Boolean(false))
}

fn field(t: &Table, name: &str) -> Value {
    t.raw_get(name).unwrap_or(Value::Nil)
}

fn number_field(t: &Table, name: &str) -> Option<f64> {
    match field(t, name) {
        Value::Integer(i) => Some(i as f64),
        Value::Number(n) => Some(n),
        Value::String(s) => s.to_str().ok()?.trim().parse().ok(),
        _ => None,
    }
}

/// Numbers become strings, booleans count as missing.
fn string_field(t: &Table, name: &str) -> Option<String> {
    string_of(&field(t, name))
}

pub struct Source {
    pub path: Option<PathBuf>,
    pub dir: PathBuf,
    pub text: String,
}

impl Source {
    fn chunk_name(&self) -> String {
        match &self.path {
            Some(p) => format!("@{}", p.display()),
            None => "=default config".to_owned(),
        }
    }
}

pub struct Config {
    lua: Lua,
}

/// Holds what an event is told of and the core no longer has (a closed window, a
/// removed display) for its subscribers, and lets it go however they end.
struct Holding<'a, T> {
    lua: &'a Lua,
    slot: fn(&mut St) -> &mut Option<T>,
    before: Option<T>,
}

impl<'a, T> Holding<'a, T> {
    fn new(lua: &'a Lua, slot: fn(&mut St) -> &mut Option<T>, held: T) -> Self {
        let before = slot(&mut st(lua)).replace(held);
        Holding { lua, slot, before }
    }
}

impl<T> Drop for Holding<'_, T> {
    fn drop(&mut self) {
        // Not borrowed while a panic unwinds through a borrow of it.
        if let Ok(Some(mut s)) = self.lua.try_app_data_mut::<St>() {
            *(self.slot)(&mut s) = self.before.take();
        }
    }
}

impl Config {
    /// `Err` for a syntax error of the main file: nothing ran.
    pub fn load(source: &Source, host: Rc<dyn Host>) -> Result<Config, String> {
        // SAFETY: the config is trusted, as Hyprland's is: it may load C modules,
        // and the `debug` library can break what mlua relies on (a userdata's
        // metatable, the registry). Only the config's own author is exposed.
        let lua = unsafe { Lua::unsafe_new_with(StdLib::ALL, LuaOptions::default()) };
        let dog = Rc::new(Watchdog::default());
        let hook = dog.clone();
        lua.set_hook(
            HookTriggers::new().every_nth_instruction(10_000),
            move |_, _| hook.check().map(|()| VmState::Continue),
        )
        .map_err(|e| message(&e))?;
        lua.set_app_data(St {
            hud: host.hud(),
            host,
            dog,
            dir: source.dir.clone(),
            loading: true,
            store: Store::default(),
            anims: Animations::default(),
            binds: Vec::new(),
            workspace_rules: Vec::new(),
            window_rules: Vec::new(),
            deprecated: BTreeSet::new(),
            functions: Vec::new(),
            submap: None,
            errors: Vec::new(),
            notices: Notices::new(),
            paths: source.path.iter().cloned().collect(),
            timers: Vec::new(),
            subs: Vec::new(),
            factories: HashSet::new(),
            view: None,
            closed_window: None,
            removed_monitor: None,
        });
        install(&lua).map_err(|e| message(&e))?;
        let main = lua
            .load(source.text.as_str())
            .set_name(source.chunk_name())
            .into_function()
            .map_err(|e| message(&e))?;
        if let Err(e) = guarded::<()>(&lua, "the config", LOAD_LIMIT, &main, ()) {
            st(&lua).errors.push(message(&e));
        }
        st(&lua).loading = false;
        let _ = lua.gc_collect();
        Ok(Config { lua })
    }

    pub fn errors(&self) -> Vec<String> {
        st(&self.lua).errors.clone()
    }

    pub fn notices(&self, used: &[&str]) -> Notices {
        let s = st(&self.lua);
        let mut notices = s.notices.clone();
        let unused = s
            .store
            .changed()
            .map(|o| o.key)
            .filter(|k| !used.contains(k))
            .map(str::to_owned);
        let leaves = s
            .anims
            .unused()
            .into_iter()
            .map(|l| format!("the {l} animation"));
        let set: BTreeSet<String> = unused.chain(leaves).collect();
        if !set.is_empty() {
            notices.entry(NO_EFFECT).or_default().extend(set);
        }
        notices
    }

    pub fn deprecated(&self) -> Vec<&'static str> {
        let s = st(&self.lua);
        s.store
            .deprecated()
            .chain(s.deprecated.iter().copied())
            .collect()
    }

    pub fn paths(&self) -> Vec<PathBuf> {
        st(&self.lua).paths.clone()
    }

    pub fn with<R>(&self, f: impl FnOnce(&Store, &Animations) -> R) -> R {
        let s = st(&self.lua);
        f(&s.store, &s.anims)
    }

    /// In the order they were made, disabled ones too.
    pub fn workspace_rules<R>(&self, f: impl FnOnce(&[WorkspaceRuleEntry]) -> R) -> R {
        f(&st(&self.lua).workspace_rules)
    }

    /// In the order they were made, disabled ones too.
    pub fn window_rules<R>(&self, f: impl FnOnce(&[WindowRuleEntry]) -> R) -> R {
        f(&st(&self.lua).window_rules)
    }

    pub fn keymap(&self, generation: u64, sup: Modifiers) -> Keymap {
        let s = st(&self.lua);
        Keymap {
            generation,
            binds: s
                .binds
                .iter()
                .enumerate()
                .filter(|(_, b)| b.enabled && !b.removed && !b.left_out)
                .map(|(id, b)| Bind {
                    id,
                    submap: b.submap.clone(),
                    reset: b.reset.clone(),
                    mods: b.combo.modifiers(sup),
                    trigger: b.combo.trigger,
                    flags: b.flags,
                    action: b.action.clone(),
                })
                .collect(),
        }
    }

    pub fn fire(&self, index: usize) {
        let f = st(&self.lua).functions.get(index).cloned();
        if let Some(f) = f
            && let Err(e) = guarded::<Value>(&self.lua, "a binding", BIND_LIMIT, &f, ())
        {
            crate::run::warn(format_args!(
                "config: runtime error in a binding: {}",
                message(&e)
            ));
        }
    }

    /// The subscribers as they were when it fired.
    pub fn emit(&self, event: &str, args: impl IntoLuaMulti + Clone) {
        let funcs: Vec<Function> = st(&self.lua)
            .subs
            .iter()
            .filter(|s| s.event == event)
            .filter_map(|s| s.func.clone())
            .collect();
        for f in funcs {
            if let Err(e) = guarded::<Value>(&self.lua, "an event", EVENT_LIMIT, &f, args.clone()) {
                crate::run::warn(format_args!(
                    "config: runtime error in {event}: {}",
                    message(&e)
                ));
            }
        }
    }

    /// With the arguments Hyprland gives its events.
    pub fn core_event(&self, event: CoreEvent) {
        use objects::{MonitorUd, WindowUd, WorkspaceUd};
        match event {
            CoreEvent::MonitorFocused(m) => self.emit("monitor.focused", MonitorUd(m)),
            CoreEvent::MonitorAdded(m) => self.emit("monitor.added", MonitorUd(m)),
            CoreEvent::MonitorRemoved(info) => {
                let m = info.display.monitor;
                let _held = Holding::new(&self.lua, |s| &mut s.removed_monitor, *info);
                self.emit("monitor.removed", MonitorUd(m));
            }
            CoreEvent::WindowOpen(info) => self.emit("window.open", WindowUd(info.id)),
            CoreEvent::WindowClose(info) => {
                let id = info.id;
                let _held = Holding::new(&self.lua, |s| &mut s.closed_window, info);
                self.emit("window.close", WindowUd(id));
            }
            CoreEvent::WindowMinimize(id, minimized) => {
                self.emit("window.minimize", (WindowUd(id), minimized));
            }
            CoreEvent::WindowMoveToWorkspace(id, ws, _) => {
                self.emit("window.move_to_workspace", (WindowUd(id), WorkspaceUd(ws)));
            }
            CoreEvent::WindowPin(id, _) => self.emit("window.pin", WindowUd(id)),
            CoreEvent::WindowActive(info, reason) => {
                self.emit(
                    "window.active",
                    (info.map(|i| WindowUd(i.id)), i64::from(reason)),
                );
            }
            CoreEvent::WorkspaceActive(ws, _) => self.emit("workspace.active", WorkspaceUd(ws)),
            CoreEvent::WorkspaceSpecialActive(ws, m) => self.emit(
                "workspace.special_active",
                (ws.map(WorkspaceUd), MonitorUd(m)),
            ),
            // Hyprland's `hl.on` has no such events, or has them quiet
            // (`window.title`, `window.fullscreen`): the IPC server's only.
            CoreEvent::MonitorChanged(_)
            | CoreEvent::WindowFloat(..)
            | CoreEvent::WindowFullscreen(..)
            | CoreEvent::WindowTitle(..)
            | CoreEvent::WorkspaceChanged
            | CoreEvent::AppActive(_) => {}
        }
    }

    pub fn next_timer(&self) -> Option<Instant> {
        st(&self.lua).timers.iter().filter_map(|t| t.due).min()
    }

    pub fn run_timers(&self, now: Instant) {
        let due: Vec<(usize, Function)> = {
            let mut s = st(&self.lua);
            let mut due = Vec::new();
            for (i, t) in s.timers.iter_mut().enumerate() {
                if t.due.is_some_and(|d| d <= now)
                    && let Some(f) = &t.func
                {
                    due.push((i, f.clone()));
                    if t.repeat {
                        t.due = Some(now + t.timeout);
                    } else {
                        t.due = None;
                        t.func = None;
                    }
                }
            }
            due
        };
        for (_, f) in due {
            if let Err(e) = guarded::<Value>(&self.lua, "a timer", EVENT_LIMIT, &f, ()) {
                crate::run::warn(format_args!(
                    "config: runtime error in a timer: {}",
                    message(&e)
                ));
            }
        }
    }

    #[cfg(test)]
    pub fn eval(&self, code: &str) -> Result<(), String> {
        let f = self
            .lua
            .load(code)
            .into_function()
            .map_err(|e| message(&e))?;
        guarded::<Value>(&self.lua, "eval", BIND_LIMIT, &f, ())
            .map(drop)
            .map_err(|e| message(&e))
    }
}

#[cfg(test)]
mod tests;
