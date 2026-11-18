//! The config's Lua state: Hyprland's `hl` API (`docs/research/hyprland-lua-config/`)
//! on Lua 5.5, as far as MeguriWM has the features behind it. What it lacks is still
//! there, so a Hyprland config runs: such settings and functions do nothing and are
//! listed as notices, and dispatchers MeguriWM does not have leave their bindings
//! out.
//!
//! The state lives on the config thread ([`super`]); nothing here waits for the
//! core. A new load makes a new state.

#[path = "objects.rs"]
mod objects;

use super::{
    anim::{Animations, Spec},
    keymap::{Action, Bind, Dsp, Flags, Keymap},
    keys::{self, Combo, KeyError, Trigger},
    value::{self, Store},
};
use crate::query::Snapshot;
use meguri_core::Point;
use meguri_core::{
    Bezier, Command, Direction, Filter, Grab, Monitor, MonitorRef, Special, Toggle, WindowRule,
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

/// What `hl.version()` returns: the Hyprland whose API this follows.
pub const VERSION: &str = "0.57.0";

/// Time limits of Lua code, as Hyprland's `LuaCaller.hpp` has them.
pub const LOAD_LIMIT: Duration = Duration::from_millis(1500);
pub const BIND_LIMIT: Duration = Duration::from_millis(100);
pub const DISPATCH_LIMIT: Duration = Duration::from_millis(100);
pub const EVENT_LIMIT: Duration = Duration::from_millis(50);

/// Notices: what the config asked for that MeguriWM does not do, by kind.
pub type Notices = BTreeMap<&'static str, BTreeSet<String>>;

/// Settings and functions that do nothing in MeguriWM.
pub const NO_EFFECT: &str = "no effect in MeguriWM";
/// Bindings left out, for what MeguriWM does not have.
pub const LEFT_OUT: &str = "not supported by MeguriWM, so their bindings are left out";

/// Events that fire in MeguriWM.
const EVENTS: [&str; 6] = [
    "hyprland.start",
    "hyprland.shutdown",
    "config.reloaded",
    "config.unload",
    "keybinds.submap",
    "monitor.focused",
];

/// Hyprland's other events: subscribing works, they never fire.
const QUIET_EVENTS: [&str; 30] = [
    "window.open",
    "window.open_early",
    "window.close",
    "window.destroy",
    "window.kill",
    "window.active",
    "window.urgent",
    "window.title",
    "window.class",
    "window.pin",
    "window.fullscreen",
    "window.update_state",
    "window.update_rules",
    "window.move_to_workspace",
    "window.bell",
    "window.minimize",
    "layer.opened",
    "layer.closed",
    "monitor.added",
    "monitor.removed",
    "monitor.layout_changed",
    "workspace.active",
    "workspace.special_active",
    "workspace.created",
    "workspace.created_early",
    "workspace.removed",
    "workspace.move_to_monitor",
    "config.props_refreshed",
    "screenshare.state",
    "input.keyboard.key",
];

/// What the config does that needs the rest of MeguriWM. Calls come from the
/// config thread, inside Lua; none may call back into Lua.
pub trait Host {
    /// Runs a command on the focused window.
    fn command(&self, command: Command);
    fn submap(&self) -> String;
    fn set_submap(&self, name: &str) -> Result<(), String>;
    /// Stops MeguriWM once the Lua code running returns.
    fn exit(&self);
    /// Loads the config again once the Lua code running returns.
    fn reload(&self);
    /// Starts `/bin/sh -c cmd`.
    fn exec(&self, cmd: &str) -> Result<(), String>;
    /// Sets an environment variable for the commands started from now on.
    fn set_env(&self, name: &str, value: &str);
    /// The bindings changed after the load.
    fn rebind(&self);
    /// What the settings are made from (the workspace rules) changed after the
    /// load.
    fn reconfigure(&self);
    /// The state now, once the commands sent before have run (`hl.get_*`). `None`
    /// while nothing runs to ask (before the core starts, `config check`).
    fn query(&self) -> Option<Arc<Snapshot>>;
    /// Where the pointer is (global top-left points).
    fn cursor(&self) -> Option<Point>;
    /// What CoreGraphics says of a display.
    fn hardware(&self, display: u32) -> Hardware;
}

/// A binding made by `hl.bind`.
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
    /// Made for what MeguriWM does not have: it never runs.
    pub left_out: bool,
}

/// A rule made by `hl.workspace_rule`.
#[derive(Debug)]
pub struct WorkspaceRuleEntry {
    /// The filter as written: rules with the same one merge.
    pub workspace: String,
    /// `Err` for a filter that does not parse: the rule never matches.
    pub filter: Result<Filter, String>,
    pub enabled: bool,
    /// Top, right, bottom, left.
    pub gaps_in: Option<[i64; 4]>,
    pub gaps_out: Option<[i64; 4]>,
    /// The style of the `workspaces` animations switching to its workspaces.
    pub animation: Option<String>,
    /// The display its workspace is bound to, as written.
    pub monitor: Option<String>,
    /// Whether its workspace is the one its display shows first.
    pub default: Option<bool>,
    /// Whether the windows of its workspaces go without their shadow.
    pub no_shadow: Option<bool>,
}

/// A rule made by `hl.window_rule`.
#[derive(Debug)]
pub struct WindowRuleEntry {
    /// Its name: a rule made with the name of one adds to it. Empty for none.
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

/// The time limits of the Lua code running, innermost last.
#[derive(Default)]
struct Watchdog(RefCell<Vec<(Instant, &'static str, Duration)>>);

impl Watchdog {
    /// Moves every deadline `by` later: time the Lua code spent waiting on
    /// something else.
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

/// The state of one load, kept in the Lua state.
struct St {
    host: Rc<dyn Host>,
    dog: Rc<Watchdog>,
    /// The directory of the main config file, for `require`.
    dir: PathBuf,
    /// Running the main chunk: errors are collected, not printed.
    loading: bool,
    store: Store,
    anims: Animations,
    binds: Vec<BindEntry>,
    workspace_rules: Vec<WorkspaceRuleEntry>,
    window_rules: Vec<WindowRuleEntry>,
    /// Deprecated things the config used other than keys of `hl.config`.
    deprecated: BTreeSet<&'static str>,
    functions: Vec<Function>,
    /// The submap `hl.define_submap` is defining, and its reset.
    submap: Option<(String, Option<String>)>,
    errors: Vec<String>,
    notices: Notices,
    paths: Vec<PathBuf>,
    timers: Vec<TimerEntry>,
    subs: Vec<Subscription>,
    /// The `hl.dsp` factories, to tell one passed uncalled.
    factories: HashSet<usize>,
    /// The state the queries of this call into Lua read ([`objects::view`]).
    view: Option<Arc<Snapshot>>,
}

fn st(lua: &Lua) -> mlua::AppDataRefMut<'_, St> {
    lua.app_data_mut::<St>().expect("config state")
}

/// The message of an error, without mlua's wrapping.
pub fn message(e: &mlua::Error) -> String {
    match e {
        mlua::Error::RuntimeError(s) => s.clone(),
        mlua::Error::SyntaxError { message, .. } => message.clone(),
        mlua::Error::CallbackError { cause, .. } => message(cause),
        mlua::Error::WithContext { cause, .. } => message(cause),
        other => other.to_string(),
    }
}

/// Where the Lua code that called into Rust is: `file:line`.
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

/// Reports an error of the config, at the Lua code that made it: while loading it
/// goes in the list, later it is printed.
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

/// Records a notice. The load reports them together; after it, a new one is
/// printed once (a timer calling `hl.get_active_window` does not repeat it).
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

/// Runs `f` within `limit`.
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
    // Each call into Lua reads the state as it is then.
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

/// A number field, from a number or a numeric string.
fn number_field(t: &Table, name: &str) -> Option<f64> {
    match field(t, name) {
        Value::Integer(i) => Some(i as f64),
        Value::Number(n) => Some(n),
        Value::String(s) => s.to_str().ok()?.trim().parse().ok(),
        _ => None,
    }
}

/// A string field: numbers become strings, booleans count as missing.
fn string_field(t: &Table, name: &str) -> Option<String> {
    string_of(&field(t, name))
}

// ---------------------------------------------------------------------------
// Userdata

/// `HL.Dispatcher`: what a binding or `hl.dispatch` does.
#[derive(Clone)]
struct DspUd {
    dsp: Dsp,
    /// The factory's name without its namespace, as Hyprland shows it.
    name: &'static str,
}

impl UserData for DspUd {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(format!("HL.Dispatcher({})", this.name))
        });
        m.add_meta_method(MetaMethod::Call, |lua, _, _: MultiValue| {
            error(
                lua,
                "dispatcher objects cannot be called directly; use hl.dispatch(dispatcher)",
            );
            Ok(())
        });
    }
}

/// `HL.Keybind`: a binding, by its index.
struct KeybindUd(usize);

impl UserData for KeybindUd {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        fn get<R>(lua: &Lua, i: usize, read: impl FnOnce(&BindEntry) -> R) -> Option<R> {
            st(lua).binds.get(i).filter(|b| !b.removed).map(read)
        }
        f.add_field_method_get("enabled", |lua, this| Ok(get(lua, this.0, |b| b.enabled)));
        f.add_field_method_get("has_description", |lua, this| {
            Ok(get(lua, this.0, |b| b.description.is_some()))
        });
        f.add_field_method_get("description", |lua, this| {
            Ok(get(lua, this.0, |b| b.description.clone()).flatten())
        });
        f.add_field_method_get("display_key", |lua, this| {
            Ok(get(lua, this.0, |b| b.keys.clone()))
        });
        f.add_field_method_get("submap", |lua, this| {
            Ok(get(lua, this.0, |b| b.submap.clone()))
        });
        f.add_field_method_get("keycode", |lua, this| {
            Ok(get(lua, this.0, |b| match b.combo.trigger {
                Trigger::Key(code) => i64::from(code),
                _ => 0,
            }))
        });
        f.add_field_method_get("catchall", |lua, this| {
            Ok(get(lua, this.0, |b| b.combo.trigger == Trigger::Catchall))
        });
        f.add_field_method_get("repeating", |lua, this| {
            Ok(get(lua, this.0, |b| b.flags.repeating))
        });
        f.add_field_method_get("release", |lua, this| {
            Ok(get(lua, this.0, |b| b.flags.release))
        });
        f.add_field_method_get("non_consuming", |lua, this| {
            Ok(get(lua, this.0, |b| b.flags.non_consuming))
        });
        f.add_field_method_get("ignore_mods", |lua, this| {
            Ok(get(lua, this.0, |b| b.flags.ignore_mods))
        });
        f.add_field_method_get("submap_universal", |lua, this| {
            Ok(get(lua, this.0, |b| b.flags.submap_universal))
        });
        f.add_field_method_get("mouse", |lua, this| Ok(get(lua, this.0, |b| b.mouse)));
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("set_enabled", |lua, this, enabled: bool| {
            let changed = {
                let mut s = st(lua);
                let loading = s.loading;
                match s.binds.get_mut(this.0) {
                    Some(b) if !b.removed && b.enabled != enabled => {
                        b.enabled = enabled;
                        !loading
                    }
                    _ => false,
                }
            };
            if changed {
                let host = st(lua).host.clone();
                host.rebind();
            }
            Ok(())
        });
        m.add_method("is_enabled", |lua, this, ()| {
            Ok(st(lua)
                .binds
                .get(this.0)
                .filter(|b| !b.removed)
                .map(|b| b.enabled))
        });
        for name in ["remove", "unbind"] {
            m.add_method(name, |lua, this, ()| {
                let changed = {
                    let mut s = st(lua);
                    let loading = s.loading;
                    match s.binds.get_mut(this.0) {
                        Some(b) if !b.removed => {
                            b.removed = true;
                            !loading
                        }
                        _ => false,
                    }
                };
                if changed {
                    let host = st(lua).host.clone();
                    host.rebind();
                }
                Ok(())
            });
        }
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            Ok(match st(lua).binds.get(this.0).filter(|b| !b.removed) {
                Some(_) => format!("HL.Keybind({})", this.0),
                None => "HL.Keybind(expired)".to_owned(),
            })
        });
        m.add_meta_function(MetaMethod::Eq, |_, (a, b): (AnyUserData, AnyUserData)| {
            Ok(match (a.borrow::<KeybindUd>(), b.borrow::<KeybindUd>()) {
                (Ok(a), Ok(b)) => a.0 == b.0,
                _ => false,
            })
        });
    }
}

/// `HL.WorkspaceRule`.
struct WorkspaceRuleUd(usize);

impl UserData for WorkspaceRuleUd {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("set_enabled", |lua, this, enabled: Value| {
            // As `luaL_checktype(L, 2, LUA_TBOOLEAN)`.
            let Value::Boolean(enabled) = enabled else {
                return Err(mlua::Error::runtime(format!(
                    "bad argument #1 to 'set_enabled' (boolean expected, got {})",
                    type_name(&enabled)
                )));
            };
            let changed = {
                let mut s = st(lua);
                let loading = s.loading;
                match s.workspace_rules.get_mut(this.0) {
                    Some(r) if r.enabled != enabled => {
                        r.enabled = enabled;
                        !loading
                    }
                    _ => false,
                }
            };
            if changed {
                let host = st(lua).host.clone();
                host.reconfigure();
            }
            Ok(())
        });
        m.add_method("is_enabled", |lua, this, ()| {
            Ok(st(lua).workspace_rules.get(this.0).map(|r| r.enabled))
        });
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(format!("HL.WorkspaceRule({})", this.0))
        });
        m.add_meta_function(MetaMethod::Eq, |_, (a, b): (AnyUserData, AnyUserData)| {
            Ok(
                match (a.borrow::<WorkspaceRuleUd>(), b.borrow::<WorkspaceRuleUd>()) {
                    (Ok(a), Ok(b)) => a.0 == b.0,
                    _ => false,
                },
            )
        });
    }
}

/// `HL.WindowRule`.
struct WindowRuleUd(usize);

impl UserData for WindowRuleUd {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("set_enabled", |lua, this, enabled: Value| {
            let Value::Boolean(enabled) = enabled else {
                return Err(mlua::Error::runtime(format!(
                    "bad argument #1 to 'set_enabled' (boolean expected, got {})",
                    type_name(&enabled)
                )));
            };
            let changed = {
                let mut s = st(lua);
                let loading = s.loading;
                match s.window_rules.get_mut(this.0) {
                    Some(r) if r.enabled != enabled => {
                        r.enabled = enabled;
                        !loading
                    }
                    _ => false,
                }
            };
            if changed {
                let host = st(lua).host.clone();
                host.reconfigure();
            }
            Ok(())
        });
        m.add_method("is_enabled", |lua, this, ()| {
            Ok(st(lua).window_rules.get(this.0).map(|r| r.enabled))
        });
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(format!("HL.WindowRule({})", this.0))
        });
        m.add_meta_function(MetaMethod::Eq, |_, (a, b): (AnyUserData, AnyUserData)| {
            Ok(
                match (a.borrow::<WindowRuleUd>(), b.borrow::<WindowRuleUd>()) {
                    (Ok(a), Ok(b)) => a.0 == b.0,
                    _ => false,
                },
            )
        });
    }
}

/// `HL.EventSubscription`.
struct SubUd(usize);

impl UserData for SubUd {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("remove", |lua, this, ()| {
            let func = st(lua).subs.get_mut(this.0).and_then(|s| s.func.take());
            drop(func);
            Ok(())
        });
        m.add_method("is_active", |lua, this, ()| {
            Ok(st(lua).subs.get(this.0).is_some_and(|s| s.func.is_some()))
        });
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            let active = st(lua).subs.get(this.0).is_some_and(|s| s.func.is_some());
            Ok(format!(
                "HL.EventSubscription({},{})",
                this.0,
                if active { "active" } else { "inactive" }
            ))
        });
    }
}

/// `HL.Timer`.
struct TimerUd(usize);

impl UserData for TimerUd {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("set_enabled", |lua, this, enabled: bool| {
            let mut s = st(lua);
            if let Some(t) = s.timers.get_mut(this.0).filter(|t| t.func.is_some()) {
                t.due = enabled.then(|| Instant::now() + t.timeout.max(Duration::from_millis(1)));
            }
            Ok(())
        });
        m.add_method("is_enabled", |lua, this, ()| {
            Ok(st(lua)
                .timers
                .get(this.0)
                .filter(|t| t.func.is_some())
                .map(|t| t.due.is_some()))
        });
        m.add_method("set_timeout", |lua, this, ms: Value| {
            let ms = match ms {
                Value::Integer(i) => i,
                Value::Number(n) if n == n.trunc() => n as i64,
                Value::Number(_) => 0,
                other => {
                    return Err(mlua::Error::runtime(format!(
                        "bad argument 1 to 'set_timeout' (number expected, got {})",
                        type_name(&other)
                    )));
                }
            };
            if ms < 1 {
                error(
                    lua,
                    "hl.timer:set_timeout: timeout must be greater or equal to 1ms",
                );
                return Ok(());
            }
            let mut s = st(lua);
            if let Some(t) = s.timers.get_mut(this.0).filter(|t| t.func.is_some()) {
                t.timeout = Duration::from_millis(ms as u64);
                t.due = Some(Instant::now() + t.timeout);
            }
            Ok(())
        });
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            Ok(
                match st(lua).timers.get(this.0).filter(|t| t.func.is_some()) {
                    Some(_) => format!("HL.Timer({})", this.0),
                    None => "HL.Timer(expired)".to_owned(),
                },
            )
        });
    }
}

/// What functions MeguriWM has no use for return in place of a handle: any method
/// does nothing.
struct Inert(&'static str);

impl UserData for Inert {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(MetaMethod::Index, |lua, _, _key: Value| {
            lua.create_function(|_, _: MultiValue| Ok(()))
        });
        m.add_meta_method(MetaMethod::NewIndex, |_, _, _: MultiValue| Ok(()));
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(format!("HL.{}(no effect in MeguriWM)", this.0))
        });
    }
}

// ---------------------------------------------------------------------------
// Dispatchers

type Factory = fn(&Lua, MultiValue) -> mlua::Result<Value>;

/// Every factory of `hl.dsp`, by its path, with MeguriWM's implementation. The ones
/// without make a dispatcher that is not supported.
const FACTORIES: [(&str, Option<Factory>); 53] = [
    ("exec_cmd", Some(exec_cmd)),
    ("exec_raw", None),
    ("exit", Some(exit)),
    ("reload_config", Some(reload_config)),
    ("submap", Some(submap)),
    ("pass", None),
    ("send_shortcut", None),
    ("send_key_state", None),
    ("layout", None),
    ("dpms", None),
    ("event", None),
    ("global", None),
    ("force_renderer_reload", None),
    ("force_idle", None),
    ("release_input_capture", None),
    ("focus", Some(focus)),
    ("no_op", Some(no_op)),
    ("window.close", None),
    ("window.kill", None),
    ("window.signal", None),
    ("window.float", Some(window_float)),
    ("window.fullscreen", None),
    ("window.fullscreen_state", None),
    ("window.pseudo", None),
    ("window.move", Some(window_move)),
    ("window.swap", Some(window_swap)),
    ("window.center", None),
    ("window.cycle_next", None),
    ("window.tag", None),
    ("window.clear_tags", None),
    ("window.toggle_swallow", None),
    ("window.pin", Some(window_pin)),
    ("window.bring_to_top", None),
    ("window.alter_zorder", None),
    ("window.set_prop", None),
    ("window.deny_from_group", None),
    ("window.drag", Some(window_drag)),
    ("window.resize", Some(window_resize)),
    ("workspace.rename", None),
    ("workspace.change_id", None),
    ("workspace.move", Some(workspace_move)),
    ("workspace.show", None),
    ("workspace.swap_monitors", Some(workspace_swap_monitors)),
    ("workspace.toggle_special", Some(workspace_toggle_special)),
    ("group.toggle", None),
    ("group.next", None),
    ("group.prev", None),
    ("group.active", None),
    ("group.move_window", None),
    ("group.lock", None),
    ("group.lock_active", None),
    ("cursor.move", None),
    ("cursor.move_to_corner", None),
];

fn dispatcher(lua: &Lua, dsp: Dsp, name: &'static str) -> mlua::Result<Value> {
    Ok(Value::UserData(lua.create_userdata(DspUd { dsp, name })?))
}

/// `Unsupported` with the name MeguriWM reports.
fn unsupported(lua: &Lua, what: &'static str, name: &'static str) -> mlua::Result<Value> {
    dispatcher(lua, Dsp::Unsupported(what), name)
}

/// Checks the number of arguments, as Hyprland's registration table does.
fn at_most(lua: &Lua, name: &str, args: &MultiValue, n: usize) -> bool {
    if args.len() > n {
        error(
            lua,
            format!(
                "{name}: expected at most {n} argument{}, got {}",
                if n == 1 { "" } else { "s" },
                args.len()
            ),
        );
        return false;
    }
    true
}

/// The table argument of a factory; a string or nothing counts as an empty one.
fn table_arg(args: &MultiValue) -> Option<Table> {
    match args.front() {
        Some(Value::Table(t)) => Some(t.clone()),
        _ => None,
    }
}

fn direction(v: &Value) -> Option<Direction> {
    match string_of(v)?.as_str() {
        "left" | "l" => Some(Direction::Left),
        "right" | "r" => Some(Direction::Right),
        "up" | "u" | "t" => Some(Direction::Up),
        "down" | "d" | "b" => Some(Direction::Down),
        _ => None,
    }
}

fn toggle(t: Option<&Table>) -> Toggle {
    match t.and_then(|t| string_field(t, "action")).as_deref() {
        Some("enable" | "on") => Toggle::On,
        Some("disable" | "off") => Toggle::Off,
        _ => Toggle::Toggle,
    }
}

/// A monitor selector, as Hyprland's ([`MonitorRef::parse`]): a string, or a
/// number for an index.
fn monitor(v: &Value) -> Result<MonitorRef, String> {
    if let Some(m) = objects::monitor_of_object(v) {
        return Ok(m);
    }
    match v {
        Value::Integer(i) => u8::try_from(*i).ok().map(MonitorRef::Index),
        Value::Number(n) if *n >= 0.0 => u8::try_from(n.trunc() as i64).ok().map(MonitorRef::Index),
        Value::String(s) => MonitorRef::parse(&s.to_string_lossy()),
        _ => None,
    }
    .ok_or_else(|| "invalid monitor selector".to_owned())
}

/// A workspace selector: a number from 1 to [`COUNT`], `+N` / `-N` from the one
/// shown, or `special` / `special:<name>`. `Ok(None)` for one MeguriWM does not
/// have.
fn workspace(v: &Value) -> Result<Option<WorkspaceRef>, String> {
    if let Some(ws) = objects::workspace_of_object(v) {
        return Ok(Some(ws));
    }
    // Above COUNT is a workspace of Hyprland's that MeguriWM does not have.
    let number = |n: i64| match u8::try_from(n) {
        Ok(n) if (1..=COUNT).contains(&n) => Ok(Some(WorkspaceRef::Number(n))),
        _ if n > i64::from(COUNT) => Ok(None),
        _ => Err(format!("Invalid workspace {n}")),
    };
    match v {
        Value::Integer(i) => number(*i),
        Value::Number(n) => number(n.trunc() as i64),
        Value::String(s) => {
            let s = s.to_string_lossy();
            let s = s.trim();
            if s == Special::DEFAULT {
                return Ok(Some(WorkspaceRef::Special(Special::named(s))));
            }
            if let Some(name) = s.strip_prefix("special:") {
                if name.is_empty() {
                    return Err("Invalid workspace".into());
                }
                return Ok(Some(WorkspaceRef::Special(Special::named(name))));
            }
            if let Some(on) = WorkspaceRef::on_monitor(s) {
                return Ok(Some(on));
            }
            if let Some(rest) = s.strip_prefix('+').or_else(|| s.strip_prefix('-'))
                && let Ok(n) = rest.parse::<u32>()
            {
                let n = i8::try_from(n).unwrap_or(i8::MAX);
                return Ok(Some(WorkspaceRef::Relative(if s.starts_with('-') {
                    -n
                } else {
                    n
                })));
            }
            match s.parse::<i64>() {
                Ok(n) => number(n),
                Err(_) => Ok(None),
            }
        }
        _ => Err("Invalid workspace".into()),
    }
}

const WORKSPACES: &str = "hl.dsp workspace selectors other than 1 to 10, +N, -N, r+N, r-N, r~N, \
     special and special:<name>";
const WINDOW_SELECTORS: &str = "window selectors in hl.dsp (only the focused window)";

fn exec_cmd(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.exec_cmd", &args, 2) {
        return Ok(Value::Nil);
    }
    let Some(cmd) = args.front().and_then(string_of) else {
        error(lua, "hl.exec_cmd: expected command as first argument");
        return Ok(Value::Nil);
    };
    if args.get(1).is_some_and(|r| !r.is_nil()) {
        notice(lua, NO_EFFECT, "window rules of hl.dsp.exec_cmd");
    }
    dispatcher(lua, Dsp::Exec(cmd), "exec_cmd")
}

fn exit(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.exit", &args, 0) {
        return Ok(Value::Nil);
    }
    dispatcher(lua, Dsp::Exit, "exit")
}

fn reload_config(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.reload_config", &args, 0) {
        return Ok(Value::Nil);
    }
    dispatcher(lua, Dsp::Reload, "reload_config")
}

fn no_op(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.no_op", &args, 0) {
        return Ok(Value::Nil);
    }
    dispatcher(lua, Dsp::NoOp, "no_op")
}

fn submap(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.submap", &args, 1) {
        return Ok(Value::Nil);
    }
    let name = args.front().and_then(string_of).unwrap_or_default();
    let name = if name == "reset" { String::new() } else { name };
    dispatcher(lua, Dsp::Submap(name), "submap")
}

fn focus(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.focus", &args, 1) {
        return Ok(Value::Nil);
    }
    let t = table_arg(&args);
    let has = |name| t.as_ref().is_some_and(|t| !field(t, name).is_nil());
    if let Some(t) = &t
        && has("direction")
    {
        return match direction(&field(t, "direction")) {
            Some(d) => dispatcher(lua, Dsp::Command(Command::Focus(d)), "focus"),
            None => {
                error(lua, "hl.focus: invalid direction");
                Ok(Value::Nil)
            }
        };
    }
    if let Some(t) = &t
        && has("monitor")
    {
        return match monitor(&field(t, "monitor")) {
            Ok(m) => dispatcher(lua, Dsp::Command(Command::FocusMonitor(m)), "focus"),
            Err(e) => {
                error(lua, format!("hl.focus: {e}"));
                Ok(Value::Nil)
            }
        };
    }
    if let Some(t) = &t
        && has("workspace")
    {
        let here = truthy(&field(t, "on_current_monitor"));
        return match workspace(&field(t, "workspace")) {
            Ok(Some(to)) if here => {
                dispatcher(lua, Dsp::Command(Command::WorkspaceHere(to)), "focus")
            }
            Ok(Some(to)) => dispatcher(lua, Dsp::Command(Command::Workspace(to)), "focus"),
            Ok(None) => unsupported(lua, WORKSPACES, "focus"),
            Err(e) => {
                error(lua, format!("hl.focus: {e}"));
                Ok(Value::Nil)
            }
        };
    }
    if has("window") {
        return unsupported(lua, "hl.dsp.focus({ window })", "focus");
    }
    if has("urgent_or_last") || has("last") {
        return unsupported(
            lua,
            "hl.dsp.focus({ last }) and ({ urgent_or_last })",
            "focus",
        );
    }
    error(
        lua,
        "hl.focus: unrecognized arguments. Expected one of: direction, monitor, window, urgent_or_last, last",
    );
    Ok(Value::Nil)
}

/// `hl.dsp.workspace.toggle_special(name)`: opens or closes `special:<name>`, as
/// Hyprland's `togglespecialworkspace`; without a name (or an empty one),
/// `special:special`. A name that is not a string or a number counts as none, as
/// `lua_tostring` gives nothing for it. As in Hyprland, `special:foo` names
/// `special:special:foo`.
fn workspace_toggle_special(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    let name = args.front().and_then(string_of).unwrap_or_default();
    let name = if name.is_empty() {
        Special::DEFAULT
    } else {
        &name
    };
    dispatcher(
        lua,
        Dsp::Command(Command::ToggleSpecial(Special::named(name))),
        "toggle_special",
    )
}

fn window_float(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.window.float", &args, 1) {
        return Ok(Value::Nil);
    }
    let t = table_arg(&args);
    if t.as_ref().is_some_and(|t| !field(t, "window").is_nil()) {
        return unsupported(lua, WINDOW_SELECTORS, "float");
    }
    dispatcher(
        lua,
        Dsp::Command(Command::Float(toggle(t.as_ref()))),
        "float",
    )
}

fn window_pin(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.window.pin", &args, 1) {
        return Ok(Value::Nil);
    }
    let t = table_arg(&args);
    if t.as_ref().is_some_and(|t| !field(t, "window").is_nil()) {
        return unsupported(lua, WINDOW_SELECTORS, "pin");
    }
    dispatcher(lua, Dsp::Command(Command::Pin(toggle(t.as_ref()))), "pin")
}

fn window_move(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.window.move", &args, 1) {
        return Ok(Value::Nil);
    }
    let t = table_arg(&args).unwrap_or(lua.create_table()?);
    let has = |name| !field(&t, name).is_nil();
    if has("window") {
        return unsupported(lua, WINDOW_SELECTORS, "move");
    }
    if has("direction") {
        if truthy(&field(&t, "group_aware")) {
            notice(lua, NO_EFFECT, "group_aware of hl.dsp.window.move");
        }
        return match direction(&field(&t, "direction")) {
            Some(d) => dispatcher(lua, Dsp::Command(Command::Move(d)), "move"),
            None => {
                error(lua, "hl.window.move: invalid direction");
                Ok(Value::Nil)
            }
        };
    }
    if has("x") && has("y") {
        return unsupported(lua, "hl.dsp.window.move({ x, y })", "move");
    }
    if has("workspace") {
        let follow = match field(&t, "follow") {
            Value::Nil => true,
            v => truthy(&v),
        };
        return match workspace(&field(&t, "workspace")) {
            Ok(Some(to)) => dispatcher(
                lua,
                Dsp::Command(Command::MoveToWorkspace { to, follow }),
                "move",
            ),
            Ok(None) => unsupported(lua, WORKSPACES, "move"),
            Err(e) => {
                error(lua, format!("hl.window.move: {e}"));
                Ok(Value::Nil)
            }
        };
    }
    if has("monitor") {
        let follow = match field(&t, "follow") {
            Value::Nil => true,
            v => truthy(&v),
        };
        return match monitor(&field(&t, "monitor")) {
            Ok(to) => dispatcher(
                lua,
                Dsp::Command(Command::MoveToMonitor { to, follow }),
                "move",
            ),
            Err(e) => {
                error(lua, format!("hl.window.move: {e}"));
                Ok(Value::Nil)
            }
        };
    }
    if has("into_group") || has("into_or_create_group") || has("out_of_group") {
        return unsupported(lua, "groups", "move");
    }
    error(
        lua,
        "hl.window.move: unrecognized arguments. Expected one of: direction, x+y(+relative), workspace, into_group, out_of_group",
    );
    Ok(Value::Nil)
}

/// `hl.dsp.workspace.move({ workspace?, monitor })`: moves a workspace (the one
/// shown on the focused display without one) to a display, as Hyprland's
/// `moveworkspacetomonitor`.
fn workspace_move(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.workspace.move", &args, 1) {
        return Ok(Value::Nil);
    }
    let Some(t) = table_arg(&args) else {
        error(
            lua,
            "hl.workspace.move: expected a table, e.g. { monitor = \"DP-1\" }",
        );
        return Ok(Value::Nil);
    };
    let to = match field(&t, "monitor") {
        Value::Nil => {
            error(lua, "hl.workspace.move: 'monitor' is required");
            return Ok(Value::Nil);
        }
        v => match monitor(&v) {
            Ok(to) => to,
            Err(e) => {
                error(lua, format!("hl.workspace.move: {e}"));
                return Ok(Value::Nil);
            }
        },
    };
    let workspace = match field(&t, "workspace") {
        Value::Nil => None,
        v => match workspace(&v) {
            Ok(Some(ws)) => Some(ws),
            Ok(None) => return unsupported(lua, WORKSPACES, "move"),
            Err(e) => {
                error(lua, format!("hl.workspace.move: {e}"));
                return Ok(Value::Nil);
            }
        },
    };
    dispatcher(
        lua,
        Dsp::Command(Command::MoveWorkspace { workspace, to }),
        "move",
    )
}

/// `hl.dsp.workspace.swap_monitors({ monitor1, monitor2 })`: trades the workspaces
/// two displays show, as Hyprland's `swapactiveworkspaces`.
fn workspace_swap_monitors(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.workspace.swap_monitors", &args, 1) {
        return Ok(Value::Nil);
    }
    let Some(t) = table_arg(&args) else {
        error(
            lua,
            "hl.workspace.swap_monitors: expected a table { monitor1, monitor2 }",
        );
        return Ok(Value::Nil);
    };
    let pick = |name: &str| match field(&t, name) {
        Value::Nil => {
            error(
                lua,
                format!("hl.workspace.swap_monitors: '{name}' is required"),
            );
            None
        }
        v => monitor(&v)
            .map_err(|e| error(lua, format!("hl.workspace.swap_monitors: {e}")))
            .ok(),
    };
    let (Some(a), Some(b)) = (pick("monitor1"), pick("monitor2")) else {
        return Ok(Value::Nil);
    };
    dispatcher(
        lua,
        Dsp::Command(Command::SwapMonitors(a, b)),
        "swap_monitors",
    )
}

fn window_swap(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.window.swap", &args, 1) {
        return Ok(Value::Nil);
    }
    let t = table_arg(&args).unwrap_or(lua.create_table()?);
    let has = |name| !field(&t, name).is_nil();
    if has("window") {
        return unsupported(lua, WINDOW_SELECTORS, "swap");
    }
    if has("direction") {
        return match direction(&field(&t, "direction")) {
            Some(d) => dispatcher(lua, Dsp::Command(Command::Swap(d)), "swap"),
            None => {
                error(lua, "hl.window.swap: invalid direction");
                Ok(Value::Nil)
            }
        };
    }
    if has("target") || has("with") || has("other") {
        return unsupported(lua, "hl.dsp.window.swap({ target })", "swap");
    }
    if truthy(&field(&t, "next")) || truthy(&field(&t, "prev")) {
        return unsupported(lua, "hl.dsp.window.swap({ next }) and ({ prev })", "swap");
    }
    error(
        lua,
        "hl.window.swap: unrecognized arguments. Expected one of: direction, target, next, prev",
    );
    Ok(Value::Nil)
}

fn window_drag(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.window.drag", &args, 0) {
        return Ok(Value::Nil);
    }
    dispatcher(lua, Dsp::Drag(Grab::Move), "drag")
}

fn window_resize(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.window.resize", &args, 1) {
        return Ok(Value::Nil);
    }
    let Some(t) = table_arg(&args) else {
        return dispatcher(lua, Dsp::Drag(Grab::Resize), "resize");
    };
    let has = |name| !field(&t, name).is_nil();
    if has("window") {
        return unsupported(lua, WINDOW_SELECTORS, "resize");
    }
    match (number_field(&t, "x"), number_field(&t, "y")) {
        (None, None) if !has("x") && !has("y") => {
            if has("keep_aspect_ratio") {
                notice(lua, NO_EFFECT, "keep_aspect_ratio of hl.dsp.window.resize");
            }
            dispatcher(lua, Dsp::Drag(Grab::Resize), "resize")
        }
        (Some(x), Some(y)) => {
            if !truthy(&field(&t, "relative")) {
                return unsupported(
                    lua,
                    "hl.dsp.window.resize({ x, y }) without relative = true",
                    "resize",
                );
            }
            dispatcher(
                lua,
                Dsp::Command(Command::Resize {
                    x: x.round() as i32,
                    y: y.round() as i32,
                }),
                "resize",
            )
        }
        _ => {
            error(lua, "hl.window.resize: 'x' and 'y' are required");
            Ok(Value::Nil)
        }
    }
}

/// What `hl.dispatch` returns.
fn result(lua: &Lua, failure: Option<(&str, &str, String)>) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    match failure {
        None => {
            t.set("ok", true)?;
            t.set("pass_event", false)?;
        }
        Some((level, code, message)) => {
            t.set("ok", false)?;
            t.set("error", message)?;
            t.set("level", level)?;
            t.set("code", code)?;
        }
    }
    Ok(t)
}

/// Runs a dispatcher from Lua.
fn run_dsp(lua: &Lua, dsp: &Dsp) -> mlua::Result<Table> {
    let host = st(lua).host.clone();
    let failure = match dsp {
        Dsp::Command(command) => {
            host.command(*command);
            // The next query sees what it did.
            objects::forget(lua);
            None
        }
        Dsp::Drag(_) => Some((
            "error",
            "unavailable",
            "window.drag() and window.resize() only work bound to a mouse button".to_owned(),
        )),
        Dsp::Submap(name) => host
            .set_submap(name)
            .err()
            .map(|e| ("error", "not_found", e)),
        Dsp::Exec(cmd) if cmd.is_empty() => Some((
            "error",
            "invalid_argument",
            "Invalid process string".to_owned(),
        )),
        Dsp::Exec(cmd) => host.exec(cmd).err().map(|e| {
            (
                "error",
                "execution_failed",
                format!("Failed to start process: {e}"),
            )
        }),
        Dsp::Exit => {
            host.exit();
            None
        }
        Dsp::Reload if st(lua).loading => Some((
            "error",
            "invalid_state",
            "Cannot trigger a reload while the config is already loading!".to_owned(),
        )),
        Dsp::Reload => {
            host.reload();
            None
        }
        Dsp::NoOp => None,
        Dsp::Unsupported(what) => Some((
            "error",
            "unavailable",
            format!("{what} is not supported by MeguriWM"),
        )),
    };
    result(lua, failure)
}

/// The dispatcher or Lua function passed to `hl.bind` or `hl.dispatch`.
enum Handler {
    Dsp(Dsp),
    Lua(Function),
}

fn handler(lua: &Lua, v: &Value, name: &str) -> Result<Handler, String> {
    match v {
        Value::UserData(ud) => match ud.borrow::<DspUd>() {
            Ok(d) => Ok(Handler::Dsp(d.dsp.clone())),
            Err(_) => Err(format!(
                "{name}: expected a dispatcher (e.g. hl.dsp.window.close()) or a lua function"
            )),
        },
        Value::Function(f) => {
            if st(lua).factories.contains(&(f.to_pointer() as usize)) {
                return Err(format!(
                    "{name}: dispatcher factory supplied instead of a dispatcher; call the factory first (missing parentheses?)"
                ));
            }
            Ok(Handler::Lua(f.clone()))
        }
        _ => Err(format!(
            "{name}: expected a dispatcher (e.g. hl.dsp.window.close()) or a lua function"
        )),
    }
}

// ---------------------------------------------------------------------------
// hl

fn hl_config(lua: &Lua, args: MultiValue) -> mlua::Result<()> {
    let Some(Value::Table(t)) = args.front() else {
        error(lua, "hl.config: argument must be a table");
        return Ok(());
    };
    walk(lua, "", t)
}

fn walk(lua: &Lua, prefix: &str, t: &Table) -> mlua::Result<()> {
    let mut pairs = Vec::new();
    for pair in t.clone().pairs::<Value, Value>() {
        let (k, v) = pair?;
        if let Value::String(k) = k {
            pairs.push((k.to_string_lossy(), v));
        }
    }
    for (key, value) in pairs {
        let full = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        let known = st(lua).store.knows(&full);
        if !known {
            if let Value::Table(inner) = &value {
                walk(lua, &full, inner)?;
            } else {
                error(lua, format!("unknown config key '{full}'"));
            }
            continue;
        }
        let set = st(lua).store.set(&full, &value);
        if let Err(e) = set {
            error(lua, format!("error setting '{full}': {e}"));
        }
    }
    Ok(())
}

fn hl_get_config(lua: &Lua, key: Value) -> mlua::Result<MultiValue> {
    let Some(key) = (match &key {
        Value::String(s) => Some(s.to_string_lossy()),
        _ => None,
    }) else {
        error(
            lua,
            format!("hl.get_config: expected a string, got {}", type_name(&key)),
        );
        return Ok(MultiValue::new());
    };
    let value = {
        let s = st(lua);
        s.store
            .get(&key)
            .or_else(|| s.store.get(&key.replace(':', ".")))
            .cloned()
    };
    match value {
        Some(v) => Ok(MultiValue::from_vec(vec![value::to_lua(lua, &v)?])),
        None => Ok(MultiValue::from_vec(vec![
            Value::Nil,
            Value::String(lua.create_string(format!("unknown config key '{key}'"))?),
        ])),
    }
}

fn hl_curve(lua: &Lua, (name, spec): (Value, Value)) -> mlua::Result<()> {
    let Some(name) = string_of(&name) else {
        error(lua, "hl.curve: name must be a string");
        return Ok(());
    };
    let Value::Table(spec) = spec else {
        error(lua, "hl.curve: spec must be a table");
        return Ok(());
    };
    match string_field(&spec, "type").as_deref() {
        Some("bezier") => {
            let points: Option<Vec<f64>> = match field(&spec, "points") {
                Value::Table(p) if p.raw_len() == 2 => (1..=2)
                    .map(|i| match p.raw_get::<Value>(i) {
                        Ok(Value::Table(pt)) if pt.raw_len() == 2 => {
                            Some(vec![number_field_at(&pt, 1)?, number_field_at(&pt, 2)?])
                        }
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>()
                    .map(|v| v.concat()),
                _ => None,
            };
            let Some(p) = points else {
                error(
                    lua,
                    "hl.curve: points must be two points { { x, y }, { x, y } }",
                );
                return Ok(());
            };
            if p.iter().any(|c| !(-1.0..=2.0).contains(c)) {
                error(lua, "hl.curve: point coordinates must be in [-1, 2]");
                return Ok(());
            }
            st(lua)
                .anims
                .add_bezier(name, Bezier::new(p[0], p[1], p[2], p[3]));
        }
        Some("spring") => {
            let get = |n: &str| number_field(&spec, n);
            let damping = get("damping").or_else(|| get("dampening"));
            let (Some(stiffness), Some(damping), Some(mass)) =
                (get("stiffness"), damping, get("mass"))
            else {
                error(lua, "hl.curve: a spring needs stiffness, damping and mass");
                return Ok(());
            };
            if [stiffness, damping, mass]
                .iter()
                .any(|&value| !value.is_finite() || value <= 0.5)
            {
                error(
                    lua,
                    "hl.curve: stiffness, damping and mass must be finite and > 0.5",
                );
                return Ok(());
            }
            st(lua).anims.add_spring(name, stiffness, damping, mass);
        }
        _ => error(lua, "hl.curve: type must be \"bezier\" or \"spring\""),
    }
    Ok(())
}

fn number_field_at(t: &Table, i: i64) -> Option<f64> {
    match t.raw_get::<Value>(i).ok()? {
        Value::Integer(i) => Some(i as f64),
        Value::Number(n) => Some(n),
        _ => None,
    }
}

fn hl_animation(lua: &Lua, spec: Value) -> mlua::Result<()> {
    let Value::Table(t) = spec else {
        error(lua, "hl.animation: spec must be a table");
        return Ok(());
    };
    let Some(leaf) = string_field(&t, "leaf") else {
        error(lua, "hl.animation: leaf is required");
        return Ok(());
    };
    // A boolean as `hl.config` takes one (`true`, or 0 and 1).
    let enabled = match field(&t, "enabled") {
        Value::Nil => {
            error(lua, "hl.animation: enabled is required");
            return Ok(());
        }
        v => match value::parse(value::Kind::Bool, &v) {
            Ok(value::Value::Bool(b)) => b,
            _ => {
                error(
                    lua,
                    format!(
                        "hl.animation(\"{leaf}\"): field \"enabled\": boolean type requires a bool, or 0/1."
                    ),
                );
                return Ok(());
            }
        },
    };
    let spec = Spec {
        leaf,
        enabled,
        speed: number_field(&t, "speed"),
        bezier: string_field(&t, "bezier"),
        spring: string_field(&t, "spring"),
        style: string_field(&t, "style"),
    };
    let set = st(lua).anims.set(spec);
    if let Err(e) = set {
        error(lua, format!("hl.animation: {e}"));
    }
    Ok(())
}

fn hl_bind(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    let keys_value = args.front().cloned().unwrap_or(Value::Nil);
    let Some(keys) = string_of(&keys_value) else {
        error(
            lua,
            format!(
                "bind: bad argument 1: expected string, got {}",
                type_name(&keys_value)
            ),
        );
        return Ok(Value::Nil);
    };
    let combo = match keys::parse(&keys) {
        Ok(c) => Ok(c),
        Err(KeyError::Bad(e)) => {
            error(lua, format!("hl.bind: failed to parse key string: {e}"));
            return Ok(Value::Nil);
        }
        Err(KeyError::Unsupported(what)) => Err(what),
    };
    let action = match handler(lua, args.get(1).unwrap_or(&Value::Nil), "hl.bind") {
        Ok(h) => h,
        Err(e) => {
            error(lua, e);
            return Ok(Value::Nil);
        }
    };
    let (submap, reset) = st(lua).submap.clone().unwrap_or_default();
    if matches!(
        combo,
        Ok(Combo {
            trigger: Trigger::Catchall,
            ..
        })
    ) && submap.is_empty()
    {
        error(
            lua,
            "hl.bind: catchall keybinds are only allowed in submaps.",
        );
        return Ok(Value::Nil);
    }
    let opts = match args.get(2) {
        Some(Value::Table(t)) => Some(t.clone()),
        _ => None,
    };
    let flag = |name: &str| opts.as_ref().is_some_and(|t| truthy(&field(t, name)));
    let flags = Flags {
        repeating: flag("repeating"),
        release: flag("release"),
        non_consuming: flag("non_consuming"),
        ignore_mods: flag("ignore_mods"),
        submap_universal: flag("submap_universal"),
    };
    let mouse = flag("mouse");
    let mut description = None;
    if let Some(t) = &opts {
        for name in ["description", "desc"] {
            match field(t, name) {
                Value::Nil => {}
                Value::String(s) => {
                    description.get_or_insert(s.to_string_lossy());
                }
                _ => error(lua, format!("hl.bind: opts.{name} must be a string")),
            }
        }
    }
    let (click, drag, long_press, locked) = (
        flag("click"),
        flag("drag"),
        flag("long_press"),
        flag("locked"),
    );
    if click && drag {
        error(lua, "hl.bind: click and drag are exclusive");
        return Ok(Value::Nil);
    }
    if (long_press || flags.release || click || drag) && flags.repeating {
        error(
            lua,
            "hl.bind: long_press / release is incompatible with repeat",
        );
        return Ok(Value::Nil);
    }
    if mouse && (flags.repeating || flags.release || click || drag || locked) {
        error(lua, "hl.bind: mouse is exclusive");
        return Ok(Value::Nil);
    }
    let mut left_out = None;
    for (name, on) in [("long_press", long_press), ("click", click), ("drag", drag)] {
        if on {
            left_out = Some(format!("the {name} option of hl.bind"));
        }
    }
    for name in [
        "transparent",
        "locked",
        "dont_inhibit",
        "allow_input_capture",
        "device",
        "auto_consuming",
    ] {
        if flag(name) {
            notice(lua, NO_EFFECT, format!("the {name} option of hl.bind"));
        }
    }
    let combo = match combo {
        Ok(c) => c,
        Err(what) => {
            left_out.get_or_insert(what);
            Combo {
                mods: Modifiers::default(),
                sup: false,
                trigger: Trigger::Key(u16::MAX),
            }
        }
    };
    let action = match action {
        Handler::Dsp(dsp) => {
            match (&dsp, combo.trigger) {
                (Dsp::Unsupported(what), _) => {
                    left_out.get_or_insert((*what).to_owned());
                }
                (Dsp::Drag(_), Trigger::Mouse(b)) if b > 1 => {
                    left_out.get_or_insert(
                        "mouse buttons but the left (mouse:0) and right (mouse:1) ones".into(),
                    );
                }
                (Dsp::Drag(_), Trigger::Mouse(_)) => {}
                (Dsp::Drag(_), _) => {
                    left_out
                        .get_or_insert("window.drag() and window.resize() bound to a key".into());
                }
                (_, Trigger::Mouse(_)) => {
                    left_out.get_or_insert(
                        "mouse buttons bound to anything but window.drag() or window.resize()"
                            .into(),
                    );
                }
                _ => {}
            }
            Action::Dsp(dsp)
        }
        Handler::Lua(f) => {
            if matches!(combo.trigger, Trigger::Mouse(_)) {
                left_out.get_or_insert("mouse buttons bound to Lua functions".into());
            }
            let mut s = st(lua);
            s.functions.push(f);
            Action::Lua(s.functions.len() - 1)
        }
    };
    if let Some(what) = &left_out {
        notice(lua, LEFT_OUT, what.clone());
    }
    let (index, loading) = {
        let mut s = st(lua);
        s.binds.push(BindEntry {
            keys,
            combo,
            submap,
            reset,
            flags,
            mouse,
            description,
            action,
            enabled: true,
            removed: false,
            left_out: left_out.is_some(),
        });
        (s.binds.len() - 1, s.loading)
    };
    if !loading {
        let host = st(lua).host.clone();
        host.rebind();
    }
    Ok(Value::UserData(lua.create_userdata(KeybindUd(index))?))
}

fn hl_unbind(lua: &Lua, args: MultiValue) -> mlua::Result<()> {
    let keys = match args.front() {
        Some(Value::String(s)) => s.to_string_lossy(),
        other => {
            error(
                lua,
                format!(
                    "unbind: bad argument 1: expected string, got {}",
                    type_name(other.unwrap_or(&Value::Nil))
                ),
            );
            return Ok(());
        }
    };
    let all = args.len() == 1 && keys == "all";
    let form = keys::unbind_form(&keys);
    let loading = {
        let mut s = st(lua);
        for b in &mut s.binds {
            if all || keys::unbind_form(&b.keys) == form {
                b.removed = true;
            }
        }
        s.loading
    };
    if !loading {
        let host = st(lua).host.clone();
        host.rebind();
    }
    Ok(())
}

fn hl_define_submap(lua: &Lua, args: MultiValue) -> mlua::Result<()> {
    let Some(name) = args.front().and_then(string_of) else {
        error(lua, "hl.define_submap: name must be a string");
        return Ok(());
    };
    let reset = match (args.len() >= 3, args.get(1)) {
        (true, Some(Value::String(r))) => {
            let r = r.to_string_lossy();
            Some(if r == "reset" { String::new() } else { r })
        }
        _ => None,
    };
    let Some(Value::Function(f)) = args.back() else {
        return Err(mlua::Error::runtime(
            "bad argument to 'define_submap' (function expected)",
        ));
    };
    let f = f.clone();
    let before = st(lua).submap.replace((name.clone(), reset));
    let result = guarded::<()>(lua, "hl.define_submap", BIND_LIMIT, &f, ());
    st(lua).submap = before;
    if let Err(e) = result {
        error(
            lua,
            format!(
                "hl.define_submap: error in submap \"{name}\": {}",
                message(&e)
            ),
        );
    }
    Ok(())
}

fn hl_dispatch(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    match handler(lua, args.front().unwrap_or(&Value::Nil), "hl.dispatch") {
        Ok(Handler::Dsp(dsp)) => run_dsp(lua, &dsp).map(Value::Table),
        Ok(Handler::Lua(f)) => match guarded::<Value>(lua, "hl.dispatch", DISPATCH_LIMIT, &f, ()) {
            Ok(Value::Nil) => result(lua, None).map(Value::Table),
            Ok(v) => Ok(v),
            Err(e) => result(
                lua,
                Some((
                    "error",
                    "lua_error",
                    format!("hl.dispatch: {}", message(&e)),
                )),
            )
            .map(Value::Table),
        },
        Err(e) => {
            error(lua, e);
            Ok(Value::Nil)
        }
    }
}

fn hl_on(lua: &Lua, (event, f): (Value, Value)) -> mlua::Result<Value> {
    let Some(event) = string_of(&event) else {
        error(
            lua,
            format!(
                "on: bad argument 1: expected string, got {}",
                type_name(&event)
            ),
        );
        return Ok(Value::Nil);
    };
    let Value::Function(f) = f else {
        return Err(mlua::Error::runtime(
            "bad argument #2 to 'on' (function expected)",
        ));
    };
    if !EVENTS.contains(&event.as_str()) {
        if !QUIET_EVENTS.contains(&event.as_str()) {
            let mut known: Vec<&str> = EVENTS.iter().chain(&QUIET_EVENTS).copied().collect();
            known.sort_unstable();
            error(
                lua,
                format!(
                    "hl.on: unknown event \"{event}\". Known events: {}",
                    known.join(", ")
                ),
            );
            return Ok(Value::Nil);
        }
        notice(
            lua,
            NO_EFFECT,
            format!("the event {event}, which never fires"),
        );
    }
    let index = {
        let mut s = st(lua);
        s.subs.push(Subscription {
            event,
            func: Some(f),
        });
        s.subs.len() - 1
    };
    Ok(Value::UserData(lua.create_userdata(SubUd(index))?))
}

fn hl_timer(lua: &Lua, (f, opts): (Value, Value)) -> mlua::Result<Value> {
    let Value::Function(f) = f else {
        return Err(mlua::Error::runtime(
            "bad argument #1 to 'timer' (function expected)",
        ));
    };
    let Value::Table(opts) = opts else {
        return Err(mlua::Error::runtime(
            "bad argument #2 to 'timer' (table expected)",
        ));
    };
    let Some(timeout) = number_field(&opts, "timeout") else {
        error(lua, "hl.timer: opts.timeout must be a number (ms)");
        return Ok(Value::Nil);
    };
    let timeout = timeout.trunc();
    if timeout <= 0.0 {
        error(lua, "hl.timer: opts.timeout must be > 0");
        return Ok(Value::Nil);
    }
    let repeat = match string_field(&opts, "type").as_deref() {
        Some("repeat") => true,
        Some("oneshot") => false,
        _ => {
            error(lua, "hl.timer: opts.type must be \"repeat\" or \"oneshot\"");
            return Ok(Value::Nil);
        }
    };
    let timeout = Duration::from_millis(timeout as u64);
    let index = {
        let mut s = st(lua);
        s.timers.push(TimerEntry {
            func: Some(f),
            timeout,
            repeat,
            due: Some(Instant::now() + timeout),
        });
        s.timers.len() - 1
    };
    Ok(Value::UserData(lua.create_userdata(TimerUd(index))?))
}

fn hl_env(lua: &Lua, args: MultiValue) -> mlua::Result<()> {
    let name = args.front().cloned().unwrap_or(Value::Nil);
    let Some(name) = string_of(&name) else {
        error(
            lua,
            format!(
                "hl.env: first argument (name) must be a string: got {}",
                type_name(&name)
            ),
        );
        return Ok(());
    };
    if name.is_empty() {
        error(lua, "hl.env: name must not be empty");
        return Ok(());
    }
    let value = args.get(1).cloned().unwrap_or(Value::Nil);
    let Some(value) = string_of(&value) else {
        error(
            lua,
            format!(
                "hl.env: second argument (value) must be a string: got {}",
                type_name(&value)
            ),
        );
        return Ok(());
    };
    match args.get(2) {
        None | Some(Value::Nil | Value::Boolean(false)) => {}
        Some(Value::Boolean(true)) => notice(lua, NO_EFFECT, "the dbus argument of hl.env"),
        Some(Value::Integer(0 | 1)) => {}
        Some(other) => {
            error(
                lua,
                format!(
                    "hl.env: third argument (dbus) must be a boolean: got {}",
                    type_name(other)
                ),
            );
            return Ok(());
        }
    }
    let host = st(lua).host.clone();
    host.set_env(&name, &value);
    Ok(())
}

/// The fields of `hl.workspace_rule` other than `workspace`, `enabled` and
/// `layout_opts`, with their kinds (`WORKSPACE_RULE_FIELDS`). Only the gaps, the
/// animation style, `monitor` and `default` do anything in MeguriWM.
const WORKSPACE_RULE_FIELDS: [(&str, value::Kind); 15] = {
    use value::Kind;
    const STR: Kind = Kind::Str { choices: &[] };
    [
        ("monitor", STR),
        ("default", Kind::Bool),
        ("persistent", Kind::Bool),
        ("gaps_in", Kind::Gap),
        ("gaps_out", Kind::Gap),
        ("float_gaps", Kind::Gap),
        (
            "border_size",
            Kind::Int {
                min: None,
                max: None,
                names: &[],
            },
        ),
        ("no_border", Kind::Bool),
        ("no_rounding", Kind::Bool),
        ("decorate", Kind::Bool),
        ("no_shadow", Kind::Bool),
        ("on_created_empty", STR),
        ("default_name", STR),
        ("layout", STR),
        ("animation", STR),
    ]
};

/// `hl.workspace_rule(spec)`, as Hyprland's `hlWorkspaceRule`: a rule for the
/// workspaces its filter matches. One with the same filter as an enabled rule
/// merges into it, and its handle is returned. MeguriWM acts on its gaps, its
/// animation style, the display it binds its workspace to, and `no_shadow`.
fn hl_workspace_rule(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    let Some(Value::Table(t)) = args.front() else {
        error(lua, "hl.workspace_rule: argument must be a table");
        return Ok(Value::Nil);
    };
    let Some(workspace) = string_of(&field(t, "workspace")) else {
        error(
            lua,
            "hl.workspace_rule: 'workspace' field is required and must be a string",
        );
        return Ok(Value::Nil);
    };
    let enabled = match field(t, "enabled") {
        Value::Boolean(b) => b,
        _ => true,
    };
    let mut pairs = Vec::new();
    for pair in t.clone().pairs::<Value, Value>() {
        let (k, v) = pair?;
        if let Value::String(k) = k {
            pairs.push((k.to_string_lossy(), v));
        }
    }
    let (mut gaps_in, mut gaps_out, mut animation) = (None, None, None);
    let (mut monitor, mut default, mut no_shadow) = (None, None, None);
    for (key, v) in pairs {
        match key.as_str() {
            "workspace" | "enabled" => {}
            "layout_opts" => {
                let Value::Table(opts) = v else {
                    error(
                        lua,
                        "hl.workspace_rule: field 'layout_opts' must be a table",
                    );
                    continue;
                };
                for pair in opts.pairs::<Value, Value>() {
                    let (k, v) = pair?;
                    let Value::String(k) = k else {
                        error(
                            lua,
                            "hl.workspace_rule: field 'layout_opts' keys must be strings",
                        );
                        continue;
                    };
                    if !matches!(
                        v,
                        Value::Boolean(_) | Value::Integer(_) | Value::Number(_) | Value::String(_)
                    ) {
                        error(
                            lua,
                            format!(
                                "hl.workspace_rule: field 'layout_opts.{}' must be string, bool, or number",
                                k.to_string_lossy()
                            ),
                        );
                        continue;
                    }
                    notice(lua, NO_EFFECT, "layout_opts of hl.workspace_rule");
                }
            }
            _ => {
                let Some(&(name, kind)) = WORKSPACE_RULE_FIELDS.iter().find(|(n, _)| *n == key)
                else {
                    error(lua, format!("hl.workspace_rule: unknown field '{key}'"));
                    continue;
                };
                match value::parse(kind, &v) {
                    Err(e) => error(lua, format!("hl.workspace_rule: field '{key}': {e}")),
                    Ok(value::Value::Gap(g)) if name == "gaps_in" => gaps_in = Some(g),
                    Ok(value::Value::Gap(g)) if name == "gaps_out" => gaps_out = Some(g),
                    Ok(value::Value::Str(style)) if name == "animation" => animation = Some(style),
                    Ok(value::Value::Str(m)) if name == "monitor" => monitor = Some(m),
                    Ok(value::Value::Bool(b)) if name == "default" => default = Some(b),
                    Ok(value::Value::Bool(b)) if name == "no_shadow" => no_shadow = Some(b),
                    Ok(_) => {
                        if name == "on_created_empty" {
                            st(lua)
                                .deprecated
                                .insert("on_created_empty of hl.workspace_rule");
                        }
                        notice(lua, NO_EFFECT, format!("{name} of hl.workspace_rule"));
                    }
                }
            }
        }
    }
    let (index, changed) = {
        let mut s = st(lua);
        let loading = s.loading;
        let same = s
            .workspace_rules
            .iter()
            .position(|r| r.enabled && r.workspace == workspace);
        match same {
            // The fields set win; the merge does not change whether it is enabled.
            Some(i) => {
                let r = &mut s.workspace_rules[i];
                let changed = gaps_in.is_some()
                    || gaps_out.is_some()
                    || animation.is_some()
                    || monitor.is_some()
                    || default.is_some()
                    || no_shadow.is_some();
                r.gaps_in = gaps_in.or(r.gaps_in);
                r.gaps_out = gaps_out.or(r.gaps_out);
                r.animation = animation.or(r.animation.take());
                r.monitor = monitor.or(r.monitor.take());
                r.default = default.or(r.default);
                r.no_shadow = no_shadow.or(r.no_shadow);
                (i, changed && !loading)
            }
            None => {
                let filter = Filter::parse(&workspace);
                let failed = filter.as_ref().err().cloned();
                s.workspace_rules.push(WorkspaceRuleEntry {
                    workspace: workspace.clone(),
                    filter,
                    enabled,
                    gaps_in,
                    gaps_out,
                    animation,
                    monitor,
                    default,
                    no_shadow,
                });
                drop(s);
                // Hyprland logs a bad filter each time it matches the rule.
                if let Some(e) = failed {
                    error(
                        lua,
                        format!("hl.workspace_rule: invalid workspace filter '{workspace}': {e}"),
                    );
                }
                let s = st(lua);
                (s.workspace_rules.len() - 1, enabled && !loading)
            }
        }
    };
    if changed {
        let host = st(lua).host.clone();
        host.reconfigure();
    }
    Ok(Value::UserData(
        lua.create_userdata(WorkspaceRuleUd(index))?,
    ))
}

/// The effects of `hl.window_rule` other than those MeguriWM acts on (`float`,
/// `tile`, `pin`, `center`, `workspace`, `move`, `size` and `no_shadow`), with their
/// kinds, as Hyprland's `WINDOW_RULE_EFFECT_DESCS`.
const WINDOW_RULE_EFFECTS: [(&str, value::Kind); 52] = {
    use value::Kind;
    const STR: Kind = Kind::Str { choices: &[] };
    const INT: Kind = Kind::Int {
        min: None,
        max: None,
        names: &[],
    };
    [
        ("fullscreen", Kind::Bool),
        ("maximize", Kind::Bool),
        ("pseudo", Kind::Bool),
        ("no_initial_focus", Kind::Bool),
        ("fullscreen_state", STR),
        ("monitor", STR),
        ("group", STR),
        ("suppress_event", STR),
        ("content", STR),
        ("no_close_for", INT),
        (
            "scrolling_width",
            Kind::Float {
                min: None,
                max: None,
            },
        ),
        (
            "rounding",
            Kind::Int {
                min: Some(0),
                max: Some(100),
                names: &[],
            },
        ),
        ("border_size", INT),
        (
            "rounding_power",
            Kind::Float {
                min: Some(1.0),
                max: Some(10.0),
            },
        ),
        (
            "scroll_mouse",
            Kind::Float {
                min: Some(0.01),
                max: Some(10.0),
            },
        ),
        (
            "scroll_touchpad",
            Kind::Float {
                min: Some(0.01),
                max: Some(10.0),
            },
        ),
        ("animation", STR),
        ("idle_inhibit", STR),
        ("opacity", STR),
        ("tag", STR),
        // Expression vec2s, read by `expression_vec2`.
        ("max_size", STR),
        ("min_size", STR),
        ("border_color", Kind::Gradient),
        ("persistent_size", Kind::Bool),
        ("allows_input", Kind::Bool),
        ("dim_around", Kind::Bool),
        ("decorate", Kind::Bool),
        ("focus_on_activate", Kind::Bool),
        ("keep_aspect_ratio", Kind::Bool),
        ("nearest_neighbor", Kind::Bool),
        ("no_anim", Kind::Bool),
        ("no_blur", Kind::Bool),
        ("no_dim", Kind::Bool),
        ("no_focus", Kind::Bool),
        ("no_follow_mouse", Kind::Bool),
        ("no_max_size", Kind::Bool),
        ("no_glow", Kind::Bool),
        ("no_wobble", Kind::Bool),
        ("no_shortcuts_inhibit", Kind::Bool),
        ("opaque", Kind::Bool),
        ("force_rgbx", Kind::Bool),
        ("sync_fullscreen", Kind::Bool),
        ("immediate", Kind::Bool),
        ("xray", Kind::Bool),
        ("render_unfocused", Kind::Bool),
        ("no_screen_share", Kind::Bool),
        ("no_vrr", Kind::Bool),
        ("no_auto_hdr", Kind::Bool),
        ("stay_focused", Kind::Bool),
        ("confine_pointer", Kind::Bool),
        ("no_xdg_drags", Kind::Bool),
        ("tonemap", STR),
    ]
};

/// A match value as Hyprland turns it into a string: a boolean as `true` or
/// `false`, a number as an integer (`lua_tointeger`: 0 for one with a fraction).
fn match_text(v: &Value) -> Option<String> {
    match v {
        Value::Boolean(b) => Some(b.to_string()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Number(n) if n.fract() == 0.0 && n.is_finite() => Some((*n as i64).to_string()),
        Value::Number(_) => Some("0".into()),
        Value::String(s) => Some(s.to_string_lossy()),
        _ => None,
    }
}

/// Hyprland's `truthy`: `1`, or a string starting with `true`, `yes` or `on` in any
/// case.
fn truthy_text(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    s == "1" || ["true", "yes", "on"].iter().any(|p| lower.starts_with(p))
}

/// `std::stoi`: the integer at the start, after spaces; 0 if there is none.
fn stoi(s: &str) -> i64 {
    let s = s.trim_start();
    let end = s
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || (i == 0 && matches!(c, '+' | '-'))))
        .map_or(s.len(), |(i, _)| i);
    s[..end].parse().unwrap_or(0)
}

/// The match properties of `hl.window_rule` that no window has in MeguriWM.
const NO_SUCH_MATCH: [&str; 10] = [
    "xwayland",
    "content",
    "xdg_tag",
    "tag",
    "group",
    "modal",
    "fullscreen",
    "fullscreen_state_internal",
    "fullscreen_state_client",
    "namespace",
];

/// A property of `match = { … }`, from its key and its value as text.
fn match_prop(lua: &Lua, key: &str, text: &str) -> Option<Prop> {
    let pattern = |make: fn(Pattern) -> Prop| {
        let p = Pattern::new(text);
        // Hyprland's never matches without a word; this says why.
        if !p.is_valid() {
            error(
                lua,
                format!(
                    "hl.window_rule: invalid regex for '{key}': {text} (the rule never matches)"
                ),
            );
        }
        Some(make(p))
    };
    if NO_SUCH_MATCH.contains(&key) {
        notice(
            lua,
            NO_EFFECT,
            format!("the {key} match of hl.window_rule (no window has it)"),
        );
    }
    match key {
        "class" => pattern(Prop::Class),
        "title" => pattern(Prop::Title),
        "initial_class" => pattern(Prop::InitialClass),
        "initial_title" => pattern(Prop::InitialTitle),
        "content" => pattern(Prop::Content),
        "xdg_tag" => pattern(Prop::XdgTag),
        "float" => Some(Prop::Float(truthy_text(text))),
        "pin" => Some(Prop::Pin(truthy_text(text))),
        "focus" => Some(Prop::Focus(truthy_text(text))),
        "fullscreen" => Some(Prop::Fullscreen(truthy_text(text))),
        "group" => Some(Prop::Group(truthy_text(text))),
        "modal" => Some(Prop::Modal(truthy_text(text))),
        "xwayland" => Some(Prop::Xwayland(truthy_text(text))),
        "tag" => Some(Prop::Tag(text.to_owned())),
        "fullscreen_state_internal" => Some(Prop::FullscreenStateInternal(stoi(text))),
        "fullscreen_state_client" => Some(Prop::FullscreenStateClient(stoi(text))),
        "namespace" => Some(Prop::Namespace),
        "workspace" => {
            let filter = Filter::parse(text);
            if let Err(e) = &filter {
                error(
                    lua,
                    format!("hl.window_rule: invalid workspace filter '{text}': {e}"),
                );
            }
            Some(Prop::Workspace(filter))
        }
        _ => None,
    }
}

/// An expression vec2 (`move`, `size`): `"X Y"`, or `{ X, Y }` of numbers and
/// strings, as Hyprland's `CLuaConfigExpressionVec2`. `Ok(None)` for an empty
/// string, which takes back that of rules before.
fn expression_vec2(v: &Value) -> Result<Option<Vec2>, String> {
    let element = |v: Value| match v {
        Value::Integer(i) => Ok(i.to_string()),
        Value::Number(n) => Ok(n.to_string()),
        Value::String(s) => Ok(s.to_string_lossy()),
        _ => Err("expression vec2 elements must be strings or numbers".to_owned()),
    };
    match v {
        Value::String(_) | Value::Integer(_) | Value::Number(_) => {
            let text = string_of(v).unwrap_or_default();
            if text.trim().is_empty() {
                return Ok(None);
            }
            Vec2::parse(&text).map(Some)
        }
        Value::Table(t) => {
            if t.raw_len() != 2 {
                return Err("expression vec2 type requires exactly 2 elements".into());
            }
            let x = element(t.raw_get(1).unwrap_or(Value::Nil))?;
            let y = element(t.raw_get(2).unwrap_or(Value::Nil))?;
            if x.is_empty() || y.is_empty() {
                return Err("expression vec2 elements must not be empty".into());
            }
            Vec2::pair(&x, &y).map(Some)
        }
        _ => Err("expression vec2 type requires an array or string".into()),
    }
}

/// The `workspace` effect: a selector, ` silent` after it to open there quietly,
/// or `unset` (or an empty one, as in Hyprland), which takes back that of rules
/// before. `Ok(None)` for a workspace MeguriWM does not have (noted).
fn rule_workspace(lua: &Lua, text: &str) -> mlua::Result<Result<Option<Static>, String>> {
    if text.is_empty() || text == "unset" {
        return Ok(Ok(Some(Static::Workspace(None))));
    }
    // As Hyprland's: `silent` anywhere makes it quiet, and the last word is dropped.
    let words: Vec<&str> = text.split(' ').collect();
    let silent = words.contains(&"silent");
    let selector = if silent {
        words[..words.len() - 1].join(" ")
    } else {
        text.to_owned()
    };
    Ok(
        match workspace(&Value::String(lua.create_string(&selector)?)) {
            Ok(Some(to)) => Ok(Some(Static::Workspace(Some((to, silent))))),
            Ok(None) => {
                notice(
                    lua,
                    NO_EFFECT,
                    format!(
                        "workspace = \"{text}\" of hl.window_rule (MeguriWM has workspaces 1 to {COUNT}, +N, -N and special ones)"
                    ),
                );
                Ok(None)
            }
            Err(e) => Err(e),
        },
    )
}

/// `hl.window_rule(spec)`, as Hyprland's `hlWindowRule`: a rule for the windows
/// its `match` matches. One with the name of a rule made before adds to it: its
/// properties replace those of the same kind, and its effects come after. MeguriWM
/// acts on the static effects that place a window (`float`, `tile`, `workspace`,
/// `pin`, `size`, `move`, `center`) as it first manages the window.
fn hl_window_rule(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    let Some(Value::Table(t)) = args.front() else {
        error(lua, "hl.window_rule: argument must be a table");
        return Ok(Value::Nil);
    };
    let name = string_of(&field(t, "name")).unwrap_or_default();
    let enabled = match field(t, "enabled") {
        Value::Boolean(b) => b,
        _ => true,
    };
    let mut props = Vec::new();
    if let Value::Table(m) = field(t, "match") {
        for pair in m.pairs::<Value, Value>() {
            let (k, v) = pair?;
            let Value::String(k) = k else {
                continue;
            };
            let key = k.to_string_lossy();
            let Some(text) = match_text(&v) else {
                error(
                    lua,
                    format!(
                        "hl.window_rule: match value for '{key}' must be string, bool, or number"
                    ),
                );
                continue;
            };
            match match_prop(lua, &key, &text) {
                Some(p) => props.push(p),
                None => error(
                    lua,
                    format!("hl.window_rule: unknown match property '{key}'"),
                ),
            }
        }
    }
    let mut pairs = Vec::new();
    for pair in t.clone().pairs::<Value, Value>() {
        let (k, v) = pair?;
        if let Value::String(k) = k {
            pairs.push((k.to_string_lossy(), v));
        }
    }
    let mut statics = Vec::new();
    let mut dynamics = Vec::new();
    for (key, v) in pairs {
        let effect = match key.as_str() {
            "name" | "enabled" | "match" => continue,
            "no_shadow" => {
                match value::parse(value::Kind::Bool, &v) {
                    Ok(value::Value::Bool(b)) => dynamics.push(Dynamic::NoShadow(b)),
                    Ok(_) => {}
                    Err(e) => error(lua, format!("hl.window_rule: field '{key}': {e}")),
                }
                continue;
            }
            "float" | "tile" | "pin" | "center" => {
                value::parse(value::Kind::Bool, &v).map(|parsed| {
                    let value::Value::Bool(b) = parsed else {
                        return None;
                    };
                    Some(match key.as_str() {
                        "float" => Static::Float(b),
                        "tile" => Static::Float(!b),
                        "pin" => Static::Pin(b),
                        _ => Static::Center(b),
                    })
                })
            }
            "move" => expression_vec2(&v).map(|e| Some(Static::Move(e))),
            "size" => expression_vec2(&v).map(|e| Some(Static::Size(e))),
            "workspace" => match value::parse(value::Kind::Str { choices: &[] }, &v) {
                Ok(value::Value::Str(text)) => rule_workspace(lua, &text)?,
                Ok(_) => Ok(None),
                Err(e) => Err(e),
            },
            _ => {
                let Some(&(name, kind)) = WINDOW_RULE_EFFECTS.iter().find(|(n, _)| *n == key)
                else {
                    error(lua, format!("hl.window_rule: unknown field '{key}'"));
                    continue;
                };
                // A colour gradient Lua does not read goes to Hyprland's old syntax.
                let legacy = name == "border_color" && matches!(v, Value::String(_));
                let parsed = if matches!(name, "max_size" | "min_size") {
                    expression_vec2(&v).map(drop)
                } else {
                    value::parse(kind, &v).map(drop)
                };
                match parsed {
                    Err(_) if legacy => {}
                    Err(e) => {
                        error(lua, format!("hl.window_rule: field '{key}': {e}"));
                        continue;
                    }
                    Ok(_) => {}
                }
                notice(lua, NO_EFFECT, format!("{name} of hl.window_rule"));
                continue;
            }
        };
        match effect {
            Ok(Some(e)) => statics.push(e),
            Ok(None) => {}
            Err(e) => error(lua, format!("hl.window_rule: field '{key}': {e}")),
        }
    }
    let (index, changed) = {
        let mut s = st(lua);
        let loading = s.loading;
        let same = (!name.is_empty())
            .then(|| s.window_rules.iter().position(|r| r.name == name))
            .flatten();
        let index = match same {
            Some(i) => i,
            None => {
                s.window_rules.push(WindowRuleEntry {
                    name,
                    enabled,
                    rule: WindowRule::default(),
                });
                s.window_rules.len() - 1
            }
        };
        let r = &mut s.window_rules[index];
        let changed = r.enabled != enabled
            || !props.is_empty()
            || !statics.is_empty()
            || !dynamics.is_empty();
        r.enabled = enabled;
        for p in props {
            r.rule.matcher.set(p);
        }
        r.rule.statics.extend(statics);
        r.rule.dynamics.extend(dynamics);
        (index, changed && !loading)
    };
    if changed {
        let host = st(lua).host.clone();
        host.reconfigure();
    }
    Ok(Value::UserData(lua.create_userdata(WindowRuleUd(index))?))
}

fn hl_exec_cmd(lua: &Lua, args: MultiValue) -> mlua::Result<()> {
    let cmd = match args.front().and_then(string_of) {
        Some(cmd) => cmd,
        None => {
            return Err(mlua::Error::runtime(
                "bad argument #1 to 'exec_cmd' (string expected)",
            ));
        }
    };
    if cmd.is_empty() {
        error(lua, "hl.exec_cmd: expected command as first argument");
        return Ok(());
    }
    if args.get(1).is_some_and(|r| !r.is_nil()) {
        notice(lua, NO_EFFECT, "window rules of hl.exec_cmd");
    }
    let host = st(lua).host.clone();
    if let Err(e) = host.exec(&cmd) {
        error(lua, format!("hl.exec_cmd: failed to start {cmd:?}: {e}"));
    }
    Ok(())
}

/// Functions MeguriWM has nothing behind: `(path, returns a handle)`; the others
/// return nothing (the queries, as if there were nothing to find).
const NOTHING_BEHIND: [(&str, bool); 15] = [
    ("gesture", true),
    ("layer_rule", true),
    ("monitor", true),
    ("device", true),
    ("permission", true),
    ("is_key_down", false),
    ("get_scrolling_offset", false),
    ("set_scrolling_offset", false),
    ("exec_scheduled_prop_refresh_immediately", false),
    ("clear_crashed_lockscreen", false),
    ("layout.register", false),
    ("notification.create", true),
    ("notification.get", false),
    ("plugin.load", false),
    ("plugin.unload", false),
];

fn install(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();
    let hl = lua.create_table()?;
    hl.set("config", lua.create_function(hl_config)?)?;
    hl.set("get_config", lua.create_function(hl_get_config)?)?;
    hl.set("curve", lua.create_function(hl_curve)?)?;
    hl.set("animation", lua.create_function(hl_animation)?)?;
    hl.set("bind", lua.create_function(hl_bind)?)?;
    hl.set("unbind", lua.create_function(hl_unbind)?)?;
    hl.set("define_submap", lua.create_function(hl_define_submap)?)?;
    hl.set(
        "get_current_submap",
        lua.create_function(|lua, ()| {
            let host = st(lua).host.clone();
            Ok(host.submap())
        })?,
    )?;
    for (name, f) in objects::QUERIES {
        hl.set(name, lua.create_function(f)?)?;
    }
    hl.set("dispatch", lua.create_function(hl_dispatch)?)?;
    hl.set("on", lua.create_function(hl_on)?)?;
    hl.set("timer", lua.create_function(hl_timer)?)?;
    hl.set("env", lua.create_function(hl_env)?)?;
    hl.set("exec_cmd", lua.create_function(hl_exec_cmd)?)?;
    hl.set("workspace_rule", lua.create_function(hl_workspace_rule)?)?;
    hl.set("window_rule", lua.create_function(hl_window_rule)?)?;
    hl.set(
        "version",
        lua.create_function(|_, _: MultiValue| Ok(VERSION))?,
    )?;
    let dsp = lua.create_table()?;
    let mut factories = HashSet::new();
    for (path, f) in FACTORIES {
        let (table, name) = match path.split_once('.') {
            Some((ns, name)) => {
                let t = match dsp.raw_get::<Value>(ns)? {
                    Value::Table(t) => t,
                    _ => {
                        let t = lua.create_table()?;
                        dsp.raw_set(ns, &t)?;
                        t
                    }
                };
                (t, name)
            }
            None => (dsp.clone(), path),
        };
        let func = match f {
            Some(f) => lua.create_function(f)?,
            None => {
                let what: &'static str = full_dsp_name(path);
                lua.create_function(move |lua, _: MultiValue| unsupported(lua, what, name))?
            }
        };
        factories.insert(func.to_pointer() as usize);
        table.raw_set(name, func)?;
    }
    hl.set("dsp", dsp)?;
    for (path, handle) in NOTHING_BEHIND {
        let (table, name) = match path.split_once('.') {
            Some((ns, name)) => {
                let t = match hl.raw_get::<Value>(ns)? {
                    Value::Table(t) => t,
                    _ => {
                        let t = lua.create_table()?;
                        hl.raw_set(ns, &t)?;
                        t
                    }
                };
                (t, name)
            }
            None => (hl.clone(), path),
        };
        let what: &'static str = full_hl_name(path);
        table.raw_set(
            name,
            lua.create_function(move |lua, _: MultiValue| {
                notice(lua, NO_EFFECT, what);
                if handle {
                    Ok(Value::UserData(lua.create_userdata(Inert(name))?))
                } else {
                    Ok(Value::Nil)
                }
            })?,
        )?;
    }
    globals.set("hl", hl)?;
    let tostring: Function = globals.get("tostring")?;
    globals.set(
        "print",
        lua.create_function(move |_, args: MultiValue| {
            let mut parts = Vec::with_capacity(args.len());
            for v in args {
                parts.push(tostring.call::<String>(v)?);
            }
            crate::run::warn(format_args!("lua: {}", parts.join("\t")));
            Ok(())
        })?,
    )?;
    // A hook removed would let the watchdog's go (Hyprland removes these as well).
    let debug: Table = globals.get("debug")?;
    debug.set("sethook", Value::Nil)?;
    debug.set("gethook", Value::Nil)?;
    st(lua).factories = factories;
    install_require(lua)
}

/// `hl.dsp.<path>`, for notices. A fixed set of names, so leaking them once per
/// name is bounded.
fn full_dsp_name(path: &'static str) -> &'static str {
    static NAMES: std::sync::OnceLock<Vec<(&'static str, &'static str)>> =
        std::sync::OnceLock::new();
    let names = NAMES.get_or_init(|| {
        FACTORIES
            .iter()
            .map(|(p, _)| (*p, &*Box::leak(format!("hl.dsp.{p}").into_boxed_str())))
            .collect()
    });
    names
        .iter()
        .find(|(p, _)| *p == path)
        .map_or(path, |(_, n)| n)
}

fn full_hl_name(path: &'static str) -> &'static str {
    static NAMES: std::sync::OnceLock<Vec<(&'static str, &'static str)>> =
        std::sync::OnceLock::new();
    let names = NAMES.get_or_init(|| {
        NOTHING_BEHIND
            .iter()
            .map(|(p, _)| (*p, &*Box::leak(format!("hl.{p}").into_boxed_str())))
            .collect()
    });
    names
        .iter()
        .find(|(p, _)| *p == path)
        .map_or(path, |(_, n)| n)
}

// ---------------------------------------------------------------------------
// require

/// A path `require` takes relative to the main config file's directory, as
/// Hyprland's `isExplicitRequirePath`.
fn explicit(name: &str) -> bool {
    ["/", "./", "../", "~/"].iter().any(|p| name.starts_with(p))
}

fn has_glob(name: &str) -> bool {
    name.contains(['*', '?', '['])
}

fn absolute(name: &str, dir: &Path) -> PathBuf {
    if let Some(rest) = name.strip_prefix("~/") {
        let home = std::env::var_os("HOME").unwrap_or_default();
        return PathBuf::from(home).join(rest);
    }
    if name.starts_with('/') {
        return PathBuf::from(name);
    }
    dir.join(name)
}

fn track(lua: &Lua, path: PathBuf) {
    let mut s = st(lua);
    if !s.paths.contains(&path) {
        s.paths.push(path);
    }
}

fn install_require(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();
    let package: Table = globals.get("package")?;
    let dir = st(lua).dir.clone();
    let original: String = package.get("path")?;
    let d = dir.display();
    package.set(
        "path",
        if original.is_empty() {
            format!("{d}/?.lua;{d}/?/init.lua")
        } else {
            format!("{d}/?.lua;{d}/?/init.lua;{original}")
        },
    )?;
    let searchers: Table = package.get("searchers")?;
    let lua_searcher: Function = searchers.get(2)?;
    let searcher_dir = dir.clone();
    searchers.set(
        2,
        lua.create_function(move |lua, name: String| -> mlua::Result<MultiValue> {
            if explicit(&name) && !has_glob(&name) {
                let base = absolute(&name, &searcher_dir);
                let mut candidates = vec![base.clone()];
                if !name.ends_with(".lua") {
                    candidates.push(PathBuf::from(format!("{}.lua", base.display())));
                }
                candidates.push(base.join("init.lua"));
                if let Some(file) = candidates.into_iter().find(|c| c.is_file()) {
                    track(lua, file.clone());
                    let text = std::fs::read(&file).map_err(mlua::Error::external)?;
                    let chunk = lua
                        .load(text)
                        .set_name(format!("@{}", file.display()))
                        .into_function()
                        .map_err(|e| {
                            mlua::Error::runtime(format!(
                                "error loading module '{name}' from file '{}':\n\t{}",
                                file.display(),
                                message(&e)
                            ))
                        })?;
                    return Ok(MultiValue::from_vec(vec![
                        Value::Function(chunk),
                        Value::String(lua.create_string(file.display().to_string())?),
                    ]));
                }
            }
            let found: MultiValue = lua_searcher.call(name)?;
            if let (Some(Value::Function(_)), Some(Value::String(p))) =
                (found.front(), found.get(1))
            {
                track(lua, PathBuf::from(p.to_string_lossy()));
            }
            Ok(found)
        })?,
    )?;
    let original: Function = globals.get("require")?;
    globals.set("__require", original.clone())?;
    globals.set(
        "require",
        lua.create_function(move |lua, name: Value| -> mlua::Result<Value> {
            let Some(name) = string_of(&name) else {
                return original.call(name);
            };
            if explicit(&name) && has_glob(&name) {
                return wildcard(lua, &name, &original);
            }
            match original.call::<Value>(name.clone()) {
                Ok(v) => Ok(v),
                Err(e) => {
                    let msg = message(&e);
                    if msg.starts_with(&format!("module '{name}' not found")) {
                        return Err(mlua::Error::runtime(msg));
                    }
                    let package: Table = lua.globals().get("package")?;
                    if !explicit(&name) {
                        let path: String = package.get("path")?;
                        let search: Function = package.get("searchpath")?;
                        if let Ok(Value::String(p)) = search.call::<Value>((name.clone(), path)) {
                            track(lua, PathBuf::from(p.to_string_lossy()));
                        }
                    }
                    error(lua, format!("require(\"{name}\"): {msg}"));
                    let empty = lua.create_table()?;
                    let loaded: Table = package.get("loaded")?;
                    loaded.set(name, &empty)?;
                    Ok(Value::Table(empty))
                }
            }
        })?,
    )?;
    Ok(())
}

/// `require` of a pattern: every regular file it matches, in order, as Hyprland's
/// `requireWildcard`.
fn wildcard(lua: &Lua, name: &str, require: &Function) -> mlua::Result<Value> {
    let package: Table = lua.globals().get("package")?;
    let loaded: Table = package.get("loaded")?;
    if let v @ Value::Table(_) = loaded.get::<Value>(name)? {
        return Ok(v);
    }
    let dir = st(lua).dir.clone();
    let pattern = absolute(name, &dir);
    let files = glob(&pattern.display().to_string()).map_err(|why| {
        mlua::Error::runtime(format!("module '{name}' not found: wildcard {why}"))
    })?;
    // New files in the directory reload the config too.
    let prefix = &name[..name.find(['*', '?', '[']).unwrap_or(name.len())];
    if let Some(slash) = prefix.rfind('/') {
        track(lua, absolute(&prefix[..=slash], &dir));
    }
    let out = lua.create_table()?;
    for (i, file) in files.iter().enumerate() {
        track(lua, file.clone());
        let path = file.display().to_string();
        let value = match require.call::<Value>(path.clone()) {
            Ok(Value::Nil) => Value::Boolean(true),
            Ok(v) => v,
            Err(e) => {
                error(lua, format!("require(\"{path}\"): {}", message(&e)));
                Value::Table(lua.create_table()?)
            }
        };
        out.raw_set(i + 1, value)?;
    }
    loaded.set(name, &out)?;
    Ok(Value::Table(out))
}

/// The regular files matching a `glob(3)` pattern, sorted and without repeats.
fn glob(pattern: &str) -> Result<Vec<PathBuf>, &'static str> {
    let c = CString::new(pattern).map_err(|_| "found no match")?;
    // SAFETY: `g` is zeroed as glob(3) expects and freed once read.
    let paths = unsafe {
        let mut g: libc::glob_t = std::mem::zeroed();
        let rc = libc::glob(c.as_ptr(), 0, None, &mut g);
        let result = match rc {
            0 => Ok((0..g.gl_pathc as usize)
                .map(|i| {
                    let p = CStr::from_ptr(*g.gl_pathv.add(i));
                    PathBuf::from(p.to_string_lossy().into_owned())
                })
                .collect::<Vec<_>>()),
            libc::GLOB_NOMATCH => Err("found no match"),
            libc::GLOB_ABORTED => Err("read error"),
            _ => Err("out of memory"),
        };
        libc::globfree(&mut g);
        result?
    };
    let mut files: Vec<PathBuf> = paths
        .into_iter()
        .filter(|p| p.is_file())
        .map(|p| p.canonicalize().unwrap_or(p))
        .collect();
    files.sort();
    files.dedup();
    if files.is_empty() {
        return Err("found no regular file matches");
    }
    Ok(files)
}

// ---------------------------------------------------------------------------
// The state

/// The text of a config and where it is from.
pub struct Source {
    /// The file, or `None` for the built-in default.
    pub path: Option<PathBuf>,
    /// The directory `require` starts from.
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

/// A loaded config.
pub struct Config {
    lua: Lua,
}

impl Config {
    /// Makes a state and runs the config in it. `Err` for a syntax error of the main
    /// file: nothing ran.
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

    /// The notices of the load, with the keys set that MeguriWM does not use.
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

    /// The deprecated keys the config set.
    pub fn deprecated(&self) -> Vec<&'static str> {
        let s = st(&self.lua);
        s.store
            .deprecated()
            .chain(s.deprecated.iter().copied())
            .collect()
    }

    /// The files to watch for changes.
    pub fn paths(&self) -> Vec<PathBuf> {
        st(&self.lua).paths.clone()
    }

    pub fn with<R>(&self, f: impl FnOnce(&Store, &Animations) -> R) -> R {
        let s = st(&self.lua);
        f(&s.store, &s.anims)
    }

    /// The workspace rules, in the order they were made, disabled ones too.
    pub fn workspace_rules<R>(&self, f: impl FnOnce(&[WorkspaceRuleEntry]) -> R) -> R {
        f(&st(&self.lua).workspace_rules)
    }

    /// The window rules, in the order they were made, disabled ones too.
    pub fn window_rules<R>(&self, f: impl FnOnce(&[WindowRuleEntry]) -> R) -> R {
        f(&st(&self.lua).window_rules)
    }

    /// The enabled bindings, with `SUPER` as `sup`.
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

    /// Calls the Lua function of a binding.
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

    /// Calls the subscribers of `event` (as they were when it fired).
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

    pub fn monitor_focused(&self, monitor: Monitor) {
        self.emit("monitor.focused", objects::MonitorUd(monitor));
    }

    /// When the next timer is due.
    pub fn next_timer(&self) -> Option<Instant> {
        st(&self.lua).timers.iter().filter_map(|t| t.due).min()
    }

    /// Runs the timers due by `now`.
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

    /// Evaluates Lua code in this state, as a binding would run.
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
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Recorder {
        commands: RefCell<Vec<Command>>,
        submap: RefCell<String>,
        execs: RefCell<Vec<String>>,
        env: RefCell<Vec<(String, String)>>,
        rebinds: RefCell<usize>,
        reconfigures: RefCell<usize>,
        snapshot: RefCell<Option<Arc<Snapshot>>>,
        queries: RefCell<usize>,
        /// How long the core takes to answer a query.
        answer: std::cell::Cell<Duration>,
    }

    impl Host for Recorder {
        fn query(&self) -> Option<Arc<Snapshot>> {
            *self.queries.borrow_mut() += 1;
            std::thread::sleep(self.answer.get());
            self.snapshot.borrow().clone()
        }
        fn cursor(&self) -> Option<Point> {
            Some(Point {
                x: 1200.0,
                y: 300.0,
            })
        }
        fn hardware(&self, _: u32) -> Hardware {
            Hardware {
                refresh_rate: 120.0,
                ..Hardware::default()
            }
        }
        fn command(&self, command: Command) {
            self.commands.borrow_mut().push(command);
        }
        fn submap(&self) -> String {
            self.submap.borrow().clone()
        }
        fn set_submap(&self, name: &str) -> Result<(), String> {
            *self.submap.borrow_mut() = name.to_owned();
            Ok(())
        }
        fn exit(&self) {}
        fn reload(&self) {}
        fn exec(&self, cmd: &str) -> Result<(), String> {
            self.execs.borrow_mut().push(cmd.to_owned());
            Ok(())
        }
        fn set_env(&self, name: &str, value: &str) {
            self.env.borrow_mut().push((name.into(), value.into()));
        }
        fn rebind(&self) {
            *self.rebinds.borrow_mut() += 1;
        }
        fn reconfigure(&self) {
            *self.reconfigures.borrow_mut() += 1;
        }
    }

    fn load(text: &str) -> (Config, Rc<Recorder>) {
        let host = Rc::new(Recorder::default());
        let source = Source {
            path: None,
            dir: std::env::temp_dir(),
            text: text.into(),
        };
        let config = Config::load(&source, host.clone()).unwrap();
        (config, host)
    }

    #[test]
    fn workspace_rules_merge_by_filter_and_report_what_is_wrong() {
        let (config, host) = load(
            r#"
            local a = hl.workspace_rule({ workspace = "w[tv1]", gaps_out = 300 })
            local b = hl.workspace_rule({ workspace = "w[tv1]", gaps_in = 0, monitor = "DP-1" })
            assert(a == b and tostring(a) == "HL.WorkspaceRule(0)")
            assert(a:is_enabled())
            b:set_enabled(false)
            assert(not a:is_enabled())
            -- A rule disabled takes no merge: a new one is made.
            local c = hl.workspace_rule({ workspace = "w[tv1]", enabled = false })
            assert(c ~= a and not c:is_enabled())
            assert(hl.workspace_rule("w[1]") == nil)
            assert(hl.workspace_rule({ gaps_in = 1 }) == nil)
            hl.workspace_rule({ workspace = "w[0-1]", gaps_in = 1, bogus = true, gaps_out = "5 10" })
            hl.workspace_rule({ workspace = "m[DP-1]", gaps_in = 1, layout_opts = { orientation = "top" } })
            hl.workspace_rule({ workspace = "5", animation = "slidevert", on_created_empty = "true" })
            assert(not pcall(a.set_enabled, a))
            assert(not pcall(a.set_enabled, a, "false"))
            "#,
        );
        let errors = config.errors();
        let has = |needle: &str| errors.iter().any(|e| e.contains(needle));
        assert_eq!(errors.len(), 5, "{errors:?}");
        assert!(has("hl.workspace_rule: argument must be a table"));
        assert!(has("'workspace' field is required"));
        assert!(has("unknown field 'bogus'"));
        assert!(has("field 'gaps_out': expected a number"));
        assert!(has(
            "invalid workspace filter 'w[0-1]': w statement range must be positive and ordered at offset 0"
        ));
        config.workspace_rules(|rules| {
            assert_eq!(rules.len(), 5);
            assert_eq!(rules[0].gaps_out, Some([300; 4]));
            assert_eq!(rules[0].gaps_in, Some([0; 4]));
            assert_eq!(rules[4].animation.as_deref(), Some("slidevert"));
            assert_eq!(rules[0].monitor.as_deref(), Some("DP-1"));
            assert!(!rules[0].enabled);
        });
        let notices = config.notices(&super::super::USED);
        let none = &notices[NO_EFFECT];
        assert!(!none.contains("monitor of hl.workspace_rule"), "{none:?}");
        assert!(
            none.contains("layout_opts of hl.workspace_rule"),
            "{none:?}"
        );
        assert!(!none.iter().any(|n| n.contains("m[…]")), "{none:?}");
        assert!(!none.contains("animation of hl.workspace_rule"), "{none:?}");
        assert_eq!(
            config.deprecated(),
            ["on_created_empty of hl.workspace_rule"]
        );
        assert_eq!(
            *host.reconfigures.borrow(),
            0,
            "nothing to tell while loading"
        );
    }

    #[test]
    fn a_workspace_rule_enabled_after_the_load_reconfigures() {
        let (config, host) = load(
            r#"
            local r = hl.workspace_rule({ workspace = "w[tv1]", gaps_out = 300 })
            hl.bind("SUPER + G", function() r:set_enabled(not r:is_enabled()) end)
            "#,
        );
        assert_eq!(config.errors(), Vec::<String>::new());
        config.fire(0);
        assert_eq!(*host.reconfigures.borrow(), 1);
        config.workspace_rules(|rules| assert!(!rules[0].enabled));
    }

    #[test]
    fn window_rules_add_to_one_of_the_same_name_and_report_what_is_wrong() {
        let (config, host) = load(
            r#"
            local a = hl.window_rule({
                name = "finder",
                match = { class = [[^com\.apple\.finder$]], float = false },
                float = true,
                size = { "monitor_w*0.4", "monitor_h*0.5" },
            })
            local b = hl.window_rule({ name = "finder", match = { float = true }, center = true })
            assert(a == b and tostring(a) == "HL.WindowRule(0)" and a:is_enabled())
            b:set_enabled(false)
            assert(not a:is_enabled())
            -- Made again without `enabled`, it is enabled again, as in Hyprland.
            hl.window_rule({ name = "finder" })
            assert(a:is_enabled())
            local c = hl.window_rule({ match = { title = ".*" }, workspace = "special:term silent" })
            assert(c ~= a and tostring(c) == "HL.WindowRule(1)")
            assert(hl.window_rule("x") == nil)
            hl.window_rule({
                match = { class = "(", bogus = 1, title = {}, xwayland = false },
                move = "20", rounding = 200, opacity = 0.9, wobble = true,
            })
            hl.window_rule({ match = { class = "x" }, workspace = "name:web", tile = 1, pin = 2 })
            hl.window_rule({ match = { class = "y" }, workspace = "3", size = "", move = "20 monitor_h-120" })
            hl.window_rule({ match = { workspace = "w[0-1]" }, border_color = "rgb(ff0000) rgb(880808)" })
            assert(not pcall(a.set_enabled, a, "false"))
            "#,
        );
        let errors = config.errors();
        let has = |needle: &str| errors.iter().any(|e| e.contains(needle));
        assert!(
            has("hl.window_rule: argument must be a table"),
            "{errors:?}"
        );
        assert!(has("hl.window_rule: invalid regex for 'class': ("));
        assert!(has("hl.window_rule: unknown match property 'bogus'"));
        assert!(has(
            "hl.window_rule: match value for 'title' must be string, bool, or number"
        ));
        assert!(has(
            "hl.window_rule: field 'move': expression vec2 requires two expressions separated by whitespace"
        ));
        assert!(has("hl.window_rule: field 'rounding'"));
        assert!(has("hl.window_rule: unknown field 'wobble'"));
        assert!(has("hl.window_rule: field 'pin'"));
        assert!(has("hl.window_rule: invalid workspace filter 'w[0-1]'"));
        assert_eq!(errors.len(), 9, "{errors:?}");
        config.window_rules(|rules| {
            assert_eq!(rules.len(), 6);
            assert_eq!(rules[0].name, "finder");
            assert_eq!(rules[0].rule.matcher.props().len(), 2, "float replaced");
            assert!(rules[0].rule.matcher.props().contains(&Prop::Float(true)));
            // In the order of `pairs` within a table, as in Hyprland.
            let statics = &rules[0].rule.statics;
            assert_eq!(statics.len(), 3);
            assert!(statics[..2].contains(&Static::Float(true)));
            assert!(statics[..2].iter().any(|e| matches!(e, Static::Size(_))));
            assert_eq!(statics[2], Static::Center(true), "added after");
            assert_eq!(
                rules[1].rule.statics,
                [Static::Workspace(Some((
                    WorkspaceRef::Special(Special::named("term")),
                    true
                )))]
            );
            assert_eq!(rules[3].rule.statics, [Static::Float(false)]);
            let statics = &rules[4].rule.statics;
            assert_eq!(statics.len(), 3);
            assert!(
                statics.contains(&Static::Size(None)),
                "an empty size takes back"
            );
            assert!(statics.contains(&Static::Workspace(Some((WorkspaceRef::Number(3), false)))));
        });
        let notices = config.notices(&super::super::USED);
        let none = &notices[NO_EFFECT];
        assert!(none.contains("opacity of hl.window_rule"), "{none:?}");
        assert!(none.contains("border_color of hl.window_rule"), "{none:?}");
        assert!(
            none.contains("the xwayland match of hl.window_rule (no window has it)"),
            "{none:?}"
        );
        assert!(
            none.iter()
                .any(|n| n.starts_with("workspace = \"name:web\"")),
            "{none:?}"
        );
        assert_eq!(
            *host.reconfigures.borrow(),
            0,
            "nothing to tell while loading"
        );
    }

    #[test]
    fn window_rule_effects_read_as_hyprland_s() {
        let (config, _) = load(
            r#"
            local function one(effects)
                effects.match = { class = "x" }
                hl.window_rule(effects)
            end
            one({ workspace = "unset" })
            one({ workspace = "" })
            one({ workspace = 3 })
            one({ workspace = "special silent" })
            one({ workspace = "-1 silent" })
            one({ workspace = 11 })
            one({ center = false })
            one({ size = { 900, 600 } })
            one({ move = "" })
            one({ tile = true })
            "#,
        );
        assert_eq!(config.errors(), Vec::<String>::new());
        config.window_rules(|rules| {
            let statics: Vec<_> = rules.iter().map(|r| r.rule.statics.clone()).collect();
            assert_eq!(statics[0], [Static::Workspace(None)]);
            assert_eq!(statics[1], [Static::Workspace(None)], "empty, as unset");
            assert_eq!(
                statics[2],
                [Static::Workspace(Some((WorkspaceRef::Number(3), false)))]
            );
            assert_eq!(
                statics[3],
                [Static::Workspace(Some((
                    WorkspaceRef::Special(Special::named(Special::DEFAULT)),
                    true
                )))]
            );
            assert_eq!(
                statics[4],
                [Static::Workspace(Some((WorkspaceRef::Relative(-1), true)))]
            );
            assert_eq!(statics[5], [], "a workspace MeguriWM does not have");
            assert_eq!(statics[6], [Static::Center(false)]);
            assert_eq!(
                statics[7],
                [Static::Size(Some(Vec2::pair("900", "600").unwrap()))]
            );
            assert_eq!(statics[8], [Static::Move(None)]);
            assert_eq!(statics[9], [Static::Float(false)]);
        });
        let notices = config.notices(&super::super::USED);
        assert!(
            notices[NO_EFFECT]
                .iter()
                .any(|n| n.starts_with("workspace = \"11\"")),
            "{notices:?}"
        );
    }

    #[test]
    fn a_window_rule_enabled_after_the_load_reconfigures() {
        let (config, host) = load(
            r#"
            local r = hl.window_rule({ match = { class = "x" }, float = true })
            hl.bind("SUPER + G", function() r:set_enabled(not r:is_enabled()) end)
            "#,
        );
        assert_eq!(config.errors(), Vec::<String>::new());
        config.fire(0);
        assert_eq!(*host.reconfigures.borrow(), 1);
        config.window_rules(|rules| assert!(!rules[0].enabled));
    }

    #[test]
    fn the_research_example_loads_without_errors() {
        let (config, _) = load(super::super::DEFAULT);
        assert_eq!(config.errors(), Vec::<String>::new());
        assert!(
            config.notices(&super::super::USED).is_empty(),
            "{:?}",
            config.notices(&super::super::USED)
        );
        let keymap = config.keymap(1, Modifiers::OPTION);
        assert_eq!(keymap.binds.len(), 8 + 2 + 2 + 20 + 2 + 2);
        let first = &keymap.binds[0];
        assert_eq!(first.mods, Modifiers::OPTION);
        assert_eq!(first.trigger, Trigger::Key(0x04));
        assert_eq!(
            first.action,
            Action::Dsp(Dsp::Command(Command::Focus(Direction::Left)))
        );
        let resize = keymap
            .binds
            .iter()
            .find(|b| b.trigger == Trigger::Key(0x18))
            .unwrap();
        assert!(resize.flags.repeating);
        assert_eq!(
            resize.action,
            Action::Dsp(Dsp::Command(Command::Resize { x: 150, y: 150 }))
        );
        let pin = keymap
            .binds
            .iter()
            .find(|b| b.trigger == Trigger::Key(0x23))
            .unwrap();
        assert_eq!(pin.mods, Modifiers::OPTION);
        assert_eq!(
            pin.action,
            Action::Dsp(Dsp::Command(Command::Pin(Toggle::Toggle)))
        );
        let ten = keymap
            .binds
            .iter()
            .find(|b| {
                b.trigger == Trigger::Key(0x1d)
                    && b.mods == Modifiers::OPTION.with(Modifiers::SHIFT)
            })
            .unwrap();
        assert_eq!(
            ten.action,
            Action::Dsp(Dsp::Command(Command::MoveToWorkspace {
                to: WorkspaceRef::Number(10),
                follow: true
            }))
        );
        assert!(
            keymap.binds.iter().any(|b| b.trigger == Trigger::Mouse(1)
                && b.action == Action::Dsp(Dsp::Drag(Grab::Resize)))
        );
        // S, as Hyprland's example config.
        let special = |mods| {
            keymap
                .binds
                .iter()
                .find(|b| b.trigger == Trigger::Key(0x01) && b.mods == mods)
                .map(|b| b.action.clone())
        };
        let magic = Special::named("magic");
        assert_eq!(
            special(Modifiers::OPTION),
            Some(Action::Dsp(Dsp::Command(Command::ToggleSpecial(magic))))
        );
        assert_eq!(
            special(Modifiers::OPTION.with(Modifiers::SHIFT)),
            Some(Action::Dsp(Dsp::Command(Command::MoveToWorkspace {
                to: WorkspaceRef::Special(magic),
                follow: true
            })))
        );
    }

    #[test]
    fn special_workspaces_are_toggled_shown_and_moved_to() {
        let (config, _) = load(
            r#"
            hl.bind("SUPER + A", hl.dsp.workspace.toggle_special())
            hl.bind("SUPER + B", hl.dsp.workspace.toggle_special(""))
            hl.bind("SUPER + C", hl.dsp.workspace.toggle_special("special:foo"))
            hl.bind("SUPER + D", hl.dsp.workspace.toggle_special(3))
            hl.bind("SUPER + E", hl.dsp.focus({ workspace = "special" }))
            hl.bind("SUPER + F", hl.dsp.focus({ workspace = " special:term " }))
            hl.bind("SUPER + G", hl.dsp.window.move({ workspace = "special:term", follow = false }))
            hl.bind("SUPER + H", hl.dsp.focus({ workspace = "special:" }))
            "#,
        );
        // `special:` alone names none, and its binding is not made.
        assert_eq!(
            config.errors(),
            [
                "default config:9: hl.focus: Invalid workspace",
                "default config:9: hl.bind: expected a dispatcher (e.g. hl.dsp.window.close()) \
                 or a lua function"
            ]
        );
        let keymap = config.keymap(1, Modifiers::OPTION);
        let actions: Vec<_> = keymap.binds.iter().map(|b| b.action.clone()).collect();
        let command = |c| Action::Dsp(Dsp::Command(c));
        let toggle = |name| command(Command::ToggleSpecial(Special::named(name)));
        let term = Special::named("term");
        assert_eq!(
            actions,
            [
                toggle("special"),
                toggle("special"),
                // As Hyprland: `special:special:foo`.
                toggle("special:foo"),
                toggle("3"),
                command(Command::Workspace(WorkspaceRef::Special(Special::named(
                    "special"
                )))),
                command(Command::Workspace(WorkspaceRef::Special(term))),
                command(Command::MoveToWorkspace {
                    to: WorkspaceRef::Special(term),
                    follow: false
                }),
            ]
        );
    }

    #[test]
    fn displays_are_focused_and_windows_and_workspaces_moved_to_them() {
        let (config, _) = load(
            r#"
            hl.bind("SUPER + A", hl.dsp.focus({ monitor = "r" }))
            hl.bind("SUPER + B", hl.dsp.focus({ monitor = 1 }))
            hl.bind("SUPER + C", hl.dsp.focus({ workspace = 3, on_current_monitor = true }))
            hl.bind("SUPER + D", hl.dsp.window.move({ direction = "d" }))
            hl.bind("SUPER + E", hl.dsp.window.move({ monitor = "+1" }))
            hl.bind("SUPER + F", hl.dsp.window.move({ monitor = "desc:DELL", follow = false }))
            hl.bind("SUPER + G", hl.dsp.workspace.move({ monitor = "l" }))
            hl.bind("SUPER + H", hl.dsp.workspace.move({ workspace = 4, monitor = "current" }))
            hl.bind("SUPER + I", hl.dsp.workspace.swap_monitors({ monitor1 = "current", monitor2 = "u" }))
            hl.bind("SUPER + J", hl.dsp.workspace.move({ workspace = 4 }))
            hl.bind("SUPER + K", hl.dsp.focus({ monitor = "" }))
            hl.bind("SUPER + L", hl.dsp.focus({ workspace = "r~3" }))
            hl.bind("SUPER + M", hl.dsp.window.move({ workspace = "r-1", follow = false }))
            hl.bind("SUPER + N", hl.dsp.focus({ workspace = "r+2", on_current_monitor = true }))
            hl.bind("SUPER + O", hl.dsp.focus({ workspace = "r5" }))
            "#,
        );
        assert_eq!(
            config.errors(),
            [
                "default config:11: hl.workspace.move: 'monitor' is required",
                "default config:11: hl.bind: expected a dispatcher (e.g. hl.dsp.window.close()) \
                 or a lua function",
                "default config:12: hl.focus: invalid monitor selector",
                "default config:12: hl.bind: expected a dispatcher (e.g. hl.dsp.window.close()) \
                 or a lua function",
            ]
        );
        let keymap = config.keymap(1, Modifiers::OPTION);
        let actions: Vec<_> = keymap.binds.iter().map(|b| b.action.clone()).collect();
        let command = |c| Action::Dsp(Dsp::Command(c));
        let m = |s| MonitorRef::parse(s).unwrap();
        assert_eq!(
            actions,
            [
                command(Command::FocusMonitor(MonitorRef::Direction(
                    Direction::Right
                ))),
                command(Command::FocusMonitor(MonitorRef::Index(1))),
                command(Command::WorkspaceHere(WorkspaceRef::Number(3))),
                command(Command::Move(Direction::Down)),
                command(Command::MoveToMonitor {
                    to: MonitorRef::Relative(1),
                    follow: true
                }),
                command(Command::MoveToMonitor {
                    to: m("desc:DELL"),
                    follow: false
                }),
                command(Command::MoveWorkspace {
                    workspace: None,
                    to: MonitorRef::Direction(Direction::Left)
                }),
                command(Command::MoveWorkspace {
                    workspace: Some(WorkspaceRef::Number(4)),
                    to: MonitorRef::Current
                }),
                command(Command::SwapMonitors(
                    MonitorRef::Current,
                    MonitorRef::Direction(Direction::Up)
                )),
                command(Command::Workspace(WorkspaceRef::OnMonitorAt(3))),
                command(Command::MoveToWorkspace {
                    to: WorkspaceRef::OnMonitor(-1),
                    follow: false
                }),
                command(Command::WorkspaceHere(WorkspaceRef::OnMonitor(2))),
            ]
        );
    }

    #[test]
    fn config_takes_nested_and_dotted_keys_and_reports_bad_ones() {
        let (config, _) = load(
            r#"
            hl.config({ general = { gaps_in = 8, ["col.active_border"] = "rgb(ff0000)" } })
            hl.config({ ["general.border_size"] = 3, general = { nope = 1 } })
            hl.config({ general = { border_size = 99 } })
            hl.config({ decoration = { rounding = 10 } })
            assert(hl.get_config("general.gaps_in").left == 8)
            assert(hl.get_config("general:border_size") == 3)
            local v, err = hl.get_config("general.nope")
            assert(v == nil and err == "unknown config key 'general.nope'")
            hl.config(5)
            "#,
        );
        let errors = config.errors();
        assert_eq!(errors.len(), 3, "{errors:?}");
        assert!(
            errors[0].contains("unknown config key 'general.nope'"),
            "{errors:?}"
        );
        assert!(
            errors[1].contains("error setting 'general.border_size'"),
            "{errors:?}"
        );
        assert!(errors[2].contains("argument must be a table"), "{errors:?}");
        assert!(errors[0].starts_with("default config:3: "), "{errors:?}");
        config.with(|store, _| {
            assert_eq!(store.gap("general.gaps_in"), [8; 4]);
            assert_eq!(store.int("general.border_size"), 3);
            assert_eq!(store.gradient("general.col.active_border").0, [0xffff0000]);
        });
        let notices = config.notices(&super::super::USED);
        assert_eq!(
            notices[NO_EFFECT].iter().collect::<Vec<_>>(),
            ["decoration.rounding"]
        );
    }

    #[test]
    fn a_runtime_error_keeps_what_ran_before_it() {
        let (config, _) = load(
            "hl.config({ general = { gaps_in = 1 } })\nlocal x = nil\nx()\nhl.config({ general = { gaps_out = 1 } })",
        );
        assert_eq!(config.errors().len(), 1);
        config.with(|store, _| {
            assert_eq!(store.gap("general.gaps_in"), [1; 4]);
            assert_eq!(store.gap("general.gaps_out"), [20; 4]);
        });
    }

    #[test]
    fn syntax_errors_load_nothing() {
        let host = Rc::new(Recorder::default());
        let source = Source {
            path: None,
            dir: std::env::temp_dir(),
            text: "hl.config({".into(),
        };
        assert!(Config::load(&source, host).is_err());
    }

    #[test]
    fn the_watchdog_stops_a_config_that_runs_forever() {
        let start = Instant::now();
        let (config, _) = load("while true do end");
        assert!(start.elapsed() < Duration::from_secs(3));
        assert!(
            config.errors()[0].contains("took longer than 1500 ms"),
            "{:?}",
            config.errors()
        );
        assert!(config.eval("debug.sethook()").is_err());
    }

    #[test]
    fn unsupported_dispatchers_and_options_leave_their_bindings_out() {
        let (config, _) = load(
            r#"
            local kb = hl.bind("SUPER + q", hl.dsp.window.close())
            assert(kb ~= nil and kb.display_key == "SUPER + q")
            hl.bind("SUPER + a + b", hl.dsp.focus({ direction = "l" }))
            hl.bind("SUPER + c", hl.dsp.focus({ direction = "l" }), { long_press = true })
            hl.bind("SUPER + d", hl.dsp.focus({ direction = "l" }), { transparent = true })
            hl.bind("SUPER + mouse:2", hl.dsp.window.drag())
            hl.bind("SUPER + e", hl.dsp.window.drag())
            hl.bind("SUPER + f", hl.dsp.focus({ workspace = "e+1" }))
            hl.bind("SUPER + g", hl.dsp.window.move({ workspace = 11 }))
            hl.bind("SUPER + h", hl.dsp.window.pin({ window = "class:x" }))
            hl.monitor({ output = "DP-1" }):set_enabled(false)
            assert(hl.get_active_window() == nil)
            "#,
        );
        assert_eq!(config.errors(), Vec::<String>::new());
        let keymap = config.keymap(1, Modifiers::OPTION);
        assert_eq!(keymap.binds.len(), 1);
        assert_eq!(keymap.binds[0].trigger, Trigger::Key(0x02));
        let notices = config.notices(&super::super::USED);
        assert_eq!(notices[LEFT_OUT].len(), 7, "{notices:?}");
        assert!(
            notices[LEFT_OUT]
                .iter()
                .any(|n| n.contains("window selectors")),
            "{notices:?}"
        );
        assert!(notices[NO_EFFECT].contains("hl.monitor"), "{notices:?}");
        assert!(notices[NO_EFFECT].contains("the transparent option of hl.bind"));
    }

    #[test]
    fn animations_take_booleans_as_hl_config_does() {
        let (config, _) = load(
            r#"
            hl.animation({ leaf = "windowsMove", enabled = 0 })
            hl.animation({ leaf = "border", enabled = 1, speed = 3, bezier = "linear" })
            hl.animation({ leaf = "fade", enabled = "yes" })
            "#,
        );
        let errors = config.errors();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("requires a bool, or 0/1"), "{errors:?}");
        let (moves, border) =
            config.with(|_, anims| (anims.animation("windowsMove"), anims.animation("border")));
        assert!(moves.is_none(), "disabled by 0");
        assert!(border.is_some(), "enabled by 1");
    }

    #[test]
    fn spring_parameters_must_be_finite() {
        let (config, _) = load(
            r#"
            hl.curve("bad_stiffness", { type = "spring", stiffness = 0/0, damping = 25, mass = 1 })
            hl.curve("bad_damping", { type = "spring", stiffness = 250, damping = math.huge, mass = 1 })
            hl.curve("bad_mass", { type = "spring", stiffness = 250, damping = 25, mass = math.huge })
            hl.curve("extreme", { type = "spring", stiffness = 250, damping = 1e200, mass = 1 })
            hl.animation({ leaf = "windowsMove", enabled = true, speed = 4, spring = "extreme" })
            "#,
        );
        let errors = config.errors();
        assert_eq!(errors.len(), 3, "{errors:?}");
        assert!(errors.iter().all(|e| e.contains("must be finite")));
        let animation = config.with(|_, anims| anims.animation("windowsMove").unwrap());
        assert_eq!(animation.spring.unwrap().damping, 1e200);
    }

    #[test]
    fn binding_mistakes_are_errors() {
        let (config, _) = load(
            r#"
            hl.bind("SUPER + q", hl.dsp.window.close)
            hl.bind("SUPER + q", nil)
            hl.bind("SUPER + left", hl.dsp.no_op())
            hl.bind("catchall", hl.dsp.no_op())
            hl.bind("SUPER + q", hl.dsp.no_op(), { mouse = true, repeating = true })
            hl.bind("SUPER + q", hl.dsp.focus({ direction = "top" }))
            hl.bind("SUPER + mouse:272", hl.dsp.window.drag())
            "#,
        );
        let errors = config.errors();
        assert_eq!(errors.len(), 8, "{errors:?}");
        assert!(errors[0].contains("missing parentheses"));
        assert!(errors[2].contains("LeftArrow"));
        assert!(errors[3].contains("only allowed in submaps"));
        assert!(errors[5].contains("invalid direction"));
        assert!(errors[6].contains("expected a dispatcher"));
        assert!(errors[7].contains("mouse:0 is the left button"));
    }

    #[test]
    fn submaps_record_their_name_and_reset() {
        let (config, _) = load(
            r#"
            hl.bind("ALT + R", hl.dsp.submap("resize"))
            hl.define_submap("resize", function()
                hl.bind("RightArrow", hl.dsp.window.resize({ x = 10, y = 0, relative = true }), { repeating = true })
                hl.bind("Escape", hl.dsp.submap("reset"))
                hl.bind("catchall", hl.dsp.submap("reset"))
            end)
            hl.define_submap("oneshot", "reset", function()
                hl.bind("a", hl.dsp.exec_cmd("thing.sh"))
            end)
            hl.define_submap("broken", function() error("boom") end)
            "#,
        );
        assert_eq!(config.errors().len(), 1);
        assert!(config.errors()[0].contains("error in submap \"broken\""));
        let keymap = config.keymap(1, Modifiers::OPTION);
        let b = &keymap.binds;
        assert_eq!(b[0].submap, "");
        assert_eq!(b[0].action, Action::Dsp(Dsp::Submap("resize".into())));
        assert_eq!(b[1].submap, "resize");
        assert_eq!(b[1].reset, None);
        assert_eq!(b[2].action, Action::Dsp(Dsp::Submap(String::new())));
        assert_eq!(b[3].trigger, Trigger::Catchall);
        assert_eq!(b[4].submap, "oneshot");
        assert_eq!(b[4].reset, Some(String::new()));
        assert_eq!(b[4].action, Action::Dsp(Dsp::Exec("thing.sh".into())));
    }

    #[test]
    fn lua_functions_dispatch_and_rebind_at_runtime() {
        let (config, host) = load(
            r#"
            count = 0
            local kb
            kb = hl.bind("SUPER + x", function()
                count = count + 1
                hl.dispatch(hl.dsp.focus({ workspace = "+1" }))
                local r = hl.dispatch(hl.dsp.window.close())
                assert(r.ok == false and r.code == "unavailable")
                kb:set_enabled(false)
            end)
            hl.unbind("super+Y")
            "#,
        );
        assert_eq!(config.errors(), Vec::<String>::new());
        let Action::Lua(index) = config.keymap(1, Modifiers::OPTION).binds[0].action else {
            panic!();
        };
        config.fire(index);
        assert_eq!(
            *host.commands.borrow(),
            [Command::Workspace(WorkspaceRef::Relative(1))]
        );
        assert_eq!(*host.rebinds.borrow(), 1);
        assert!(config.keymap(1, Modifiers::OPTION).binds.is_empty());
        config.eval("assert(count == 1)").unwrap();
    }

    #[test]
    fn timers_and_events_run_their_functions() {
        let (config, host) = load(
            r#"
            ticks = 0
            hl.timer(function() ticks = ticks + 1 end, { timeout = 10, type = "repeat" })
            local once = hl.timer(function() hl.exec_cmd("once") end, { timeout = 10, type = "oneshot" })
            hl.on("hyprland.start", function() hl.env("A", 1) end)
            local sub = hl.on("config.reloaded", function() error("never") end)
            sub:remove()
            assert(not sub:is_active())
            hl.on("window.open", function() end)
            assert(hl.on("nope", function() end) == nil)
            "#,
        );
        assert_eq!(config.errors().len(), 1, "{:?}", config.errors());
        let due = config.next_timer().unwrap();
        config.run_timers(due);
        config.run_timers(due + Duration::from_millis(10));
        config.eval("assert(ticks == 2)").unwrap();
        assert_eq!(*host.execs.borrow(), ["once"]);
        config.emit("hyprland.start", ());
        config.emit("config.reloaded", ());
        assert_eq!(*host.env.borrow(), [("A".to_owned(), "1".to_owned())]);
    }

    #[test]
    fn require_resolves_from_the_config_directory_and_protects_the_caller() {
        let dir = std::env::temp_dir().join(format!("meguriwm-require-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("parts")).unwrap();
        std::fs::write(
            dir.join("gaps.lua"),
            "hl.config({ general = { gaps_in = 3 } }) return 'gaps'",
        )
        .unwrap();
        std::fs::write(dir.join("parts/a.lua"), "return 'a'").unwrap();
        std::fs::write(dir.join("parts/b.lua"), "error('b fails')").unwrap();
        std::fs::write(dir.join("broken.lua"), "local x = ").unwrap();
        let host = Rc::new(Recorder::default());
        let main = dir.join("meguriwm.lua");
        let source = Source {
            path: Some(main.clone()),
            dir: dir.clone(),
            text: r#"
                assert(require("gaps") == "gaps")
                assert(require("./gaps.lua") == "gaps")
                local all = require("./parts/*")
                assert(all[1] == "a" and type(all[2]) == "table")
                local b = require("./broken")
                assert(type(b) == "table")
                assert(not pcall(require, "missing"))
            "#
            .into(),
        };
        let config = Config::load(&source, host).unwrap();
        let errors = config.errors();
        assert_eq!(errors.len(), 2, "{errors:?}");
        let paths = config.paths();
        assert!(paths.contains(&main));
        assert!(paths.iter().any(|p| p.ends_with("gaps.lua")));
        assert!(paths.iter().any(|p| p.ends_with("broken.lua")));
        config.with(|store, _| assert_eq!(store.gap("general.gaps_in"), [3; 4]));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn lua_is_5_5() {
        let (config, _) = load("assert(_VERSION == 'Lua 5.5')");
        assert_eq!(config.errors(), Vec::<String>::new());
    }

    /// Two displays side by side: the built-in one (focused, with workspace 1 and
    /// `special:scratch` open over it) and a DELL with workspace 2.
    fn state() -> Snapshot {
        use crate::query::{MonitorInfo, WindowInfo, WorkspaceInfo};
        use meguri_core::{Display, DisplayId, Monitor, Pid, Rect, Special, WindowId, Workspace};
        let a = Monitor::named("AAAA-1");
        let b = Monitor::named("BBBB-2");
        let scratch = Workspace::special(Special::named("scratch"));
        let (one, two) = (Workspace::numbered(1), Workspace::numbered(2));
        let display = |id, monitor, name: &str, x| Display {
            id: DisplayId(id),
            monitor,
            name: name.into(),
            bounds: Rect::new(x, 0.0, 1000.0, 800.0),
            visible: Rect::new(x, 25.0, 1000.0, 700.0),
            current_space: None,
            scale: 2.0,
        };
        let window =
            |id: u32, class: &str, title: &str, ws, monitor, floating, mapped| WindowInfo {
                id: WindowId(id),
                pid: Pid(100 + id as i32),
                class: class.into(),
                title: title.into(),
                frame: Rect::new(10.5, 20.9, 300.0, 200.0),
                workspace: Some(ws),
                monitor: Some(monitor),
                floating,
                pinned: false,
                mapped,
                fullscreen: false,
            };
        Snapshot {
            windows: vec![
                window(1, "com.apple.Terminal", "zsh", one, a, false, true),
                window(2, "com.apple.Safari", "Apple", one, a, true, true),
                window(3, "org.mozilla.firefox", "Mozilla", two, b, false, true),
                window(4, "com.apple.Notes", "Notes", one, a, false, false),
            ],
            workspaces: vec![
                WorkspaceInfo {
                    workspace: one,
                    monitor: a,
                    last_window: Some(WindowId(2)),
                },
                WorkspaceInfo {
                    workspace: two,
                    monitor: b,
                    last_window: None,
                },
                WorkspaceInfo {
                    workspace: scratch,
                    monitor: a,
                    last_window: None,
                },
            ],
            monitors: vec![
                MonitorInfo {
                    display: display(1, a, "Built-in", 0.0),
                    shown: Some(1),
                    special: Some(Special::named("scratch")),
                    numbers: vec![1, 3, 4],
                },
                MonitorInfo {
                    display: display(2, b, "DELL U2720Q", 1000.0),
                    shown: Some(2),
                    special: None,
                    numbers: vec![2],
                },
            ],
            focused_window: Some(WindowId(2)),
            focused_monitor: Some(a),
            focus_order: [2, 1, 3, 4].map(WindowId).to_vec(),
            workspace_history: vec![(two, b), (one, a)],
        }
    }

    fn load_with(text: &str, state: Snapshot) -> (Config, Rc<Recorder>) {
        let host = Rc::new(Recorder::default());
        *host.snapshot.borrow_mut() = Some(Arc::new(state));
        let source = Source {
            path: None,
            dir: std::env::temp_dir(),
            text: text.into(),
        };
        let config = Config::load(&source, host.clone()).unwrap();
        (config, host)
    }

    #[test]
    fn queries_find_windows_as_hyprland_s_do() {
        let (config, _) = load_with(
            r#"
            local w = hl.get_active_window()
            assert(w.class == "com.apple.Safari" and w.title == "Apple" and w.floating)
            assert(w.active and w.mapped and w.pid == 102 and w.address == "0x2")
            assert(tostring(w) == "HL.Window(0x2)")
            assert(w.at.x == 10 and w.at.y == 20 and w.size.x == 300 and w.size.y == 200)
            assert(w.workspace.id == 1 and w.monitor.name == "Built-in")
            assert(w.layout == nil and w.focus_history_id == 0 and #w.tags == 0)
            assert(w == hl.get_window("address:0x2") and w ~= hl.get_window("pid:101"))
            assert(hl.get_window(w) == w)
            assert(hl.get_window("class:com\\.apple\\..*").title == "zsh")
            assert(hl.get_window("org") == nil)
            assert(hl.get_window("  org.mozilla.firefox ").title == "Mozilla")
            assert(hl.get_window("title:Notes") == nil)
            assert(hl.get_window("tiled").title == "zsh")
            assert(hl.get_window("floating") == w)
            assert(hl.get_window("stableid:3").title == "Mozilla")
            assert(hl.get_window(nil) == nil)
            assert(hl.get_window("pid:101").layout.name == "dwindle")
            assert(#hl.get_windows() == 3)
            assert(#hl.get_windows({ mapped = false }) == 1)
            assert(#hl.get_windows({ workspace = 1, floating = false }) == 1)
            assert(#hl.get_windows({ workspace = hl.get_workspace(2) }) == 1)
            assert(#hl.get_windows({ monitor = "DELL U2720Q" }) == 1)
            assert(#hl.get_windows({ monitor = "nope" }) == 0)
            assert(#hl.get_windows({ class = "com.apple.Safari" }) == 1)
            assert(#hl.get_windows({ class = "com.apple.*" }) == 0)
            assert(#hl.get_windows({ tag = "x" }) == 0)
            assert(hl.get_last_window().title == "zsh")
            assert(hl.get_urgent_window() == nil)
            w.class = "x"
            assert(w.class == "com.apple.Safari" and w.nope == nil)
            assert(not pcall(function() return w[{}] end))
            assert(hl.get_window() == nil)
            "#,
            state(),
        );
        let errors = config.errors();
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(
            errors[0].contains("attempt to modify read-only hl object"),
            "{errors:?}"
        );
        assert!(
            errors[1].contains("expected a window object or selector"),
            "{errors:?}"
        );
    }

    #[test]
    fn queries_find_workspaces_and_displays() {
        let (config, _) = load_with(
            r#"
            local ws = hl.get_active_workspace()
            assert(ws.id == 1 and ws.name == "1" and ws.addressable_name == "1")
            assert(ws.visible and ws.active and not ws.special and ws.windows == 2)
            assert(ws.last_window.title == "Apple" and ws.tiled_layout == "dwindle")
            assert(tostring(ws) == "HL.Workspace(1:1)")
            assert(#ws:get_windows() == 3 and #ws:get_groups() == 0)
            assert(#hl.get_workspace_windows(1) == 2 and #hl.get_workspace_windows(7) == 0)
            assert(#hl.get_workspaces() == 3)
            local sp = hl.get_active_special_workspace()
            assert(sp.name == "special:scratch" and sp.special and sp.id == nil and sp.is_empty)
            assert(hl.get_workspace("special:scratch") == sp and sp ~= ws)
            assert(hl.get_workspace(5) == nil and hl.get_workspace("name:x") == nil)
            assert(hl.get_workspace("+1").id == 2)
            assert(hl.get_workspace("previous").id == 2)
            assert(hl.get_last_workspace().id == 2)
            assert(hl.get_last_workspace("current") == nil)
            assert(hl.get_last_workspace(1) == nil)
            assert(hl.get_active_workspace("r").id == 2)
            assert(hl.get_active_special_workspace(1) == nil)

            local m = hl.get_active_monitor()
            assert(m.id == 0 and m.focused and m.name == "Built-in" and m.x == 0 and m.y == 0)
            assert(m.width == 2000 and m.height == 1600 and m.scale == 2 and m.refresh_rate == 120)
            assert(m.mode.width == 1000 and m.size.width == 2000 and m.position.x == 0)
            assert(m.reserved.top == 25 and m.reserved.bottom == 75 and m.reserved.left == 0)
            assert(m.active_workspace == ws and m.active_special_workspace == sp)
            assert(ws.monitor == m and tostring(m) == "HL.Monitor(0:Built-in)")
            assert(hl.get_monitor("r").name == "DELL U2720Q")
            assert(hl.get_monitor(1) == hl.get_monitor("desc:DELL"))
            assert(hl.get_monitor("bbbb-2").id == 1 and hl.get_monitor(2) == nil)
            assert(#hl.get_monitors() == 2 and #hl.get_monitors({ all = true }) == 2)
            assert(hl.get_monitor_at(1500, 10).id == 1)
            assert(hl.get_monitor_at({ x = -50, y = 10 }).id == 0)
            assert(hl.get_monitor_at(hl.get_cursor_pos()).id == 1)
            assert(hl.get_monitor_at_cursor().id == 1)
            assert(not pcall(hl.get_monitor_at, "x"))
            assert(#hl.get_layers() == 0 and #hl.get_devices() == 0)
            assert(#hl.get_loaded_plugins() == 0)
            assert(hl.get_monitors("x") == nil)
            "#,
            state(),
        );
        assert_eq!(config.errors().len(), 1, "{:?}", config.errors());
        let notices = config.notices(&super::super::USED);
        assert!(notices[NO_EFFECT].contains("hl.get_layers"), "{notices:?}");
    }

    #[test]
    fn monitor_focused_passes_a_monitor_object() {
        let mut snapshot = state();
        let monitor = snapshot.monitors[1].display.monitor;
        snapshot.focused_monitor = Some(monitor);
        let (config, _) = load_with(
            r#"
            hl.on("monitor.focused", function(m) focused = m end)
            "#,
            snapshot,
        );
        assert!(config.errors().is_empty(), "{:?}", config.errors());
        assert!(config.notices(&super::super::USED).is_empty());

        config.monitor_focused(monitor);
        config
            .eval(r#"assert(focused == hl.get_active_monitor() and focused.name == "DELL U2720Q")"#)
            .unwrap();
    }

    #[test]
    fn a_call_into_lua_reads_one_state_until_a_dispatcher_runs() {
        let (config, host) = load_with(
            r#"
            function look()
                assert(hl.get_active_window().title == "Apple")
                assert(hl.get_active_monitor().id == 0)
                hl.dispatch(hl.dsp.focus({ monitor = hl.get_monitor(1) }))
                hl.dispatch(hl.dsp.focus({ workspace = hl.get_active_special_workspace() }))
                kept = hl.get_window("pid:103")
                assert(kept.title == "Mozilla")
            end
            "#,
            state(),
        );
        assert_eq!(config.errors(), Vec::<String>::new());
        let before = *host.queries.borrow();
        config.eval("look()").unwrap();
        // One query before the dispatchers, one between them, one after.
        assert_eq!(*host.queries.borrow() - before, 3);
        let commands = host.commands.borrow().clone();
        assert_eq!(
            commands,
            vec![
                Command::FocusMonitor(MonitorRef::Named(meguri_core::Label::new("BBBB-2"))),
                Command::Workspace(WorkspaceRef::Special(Special::named("scratch"))),
            ]
        );
        // The window closed: the object kept reads as nothing.
        let mut gone = state();
        gone.windows.retain(|w| w.id.0 != 3);
        *host.snapshot.borrow_mut() = Some(Arc::new(gone));
        config
            .eval(r#"assert(kept.title == nil and tostring(kept) == "HL.Window(expired)")"#)
            .unwrap();
    }

    #[test]
    fn waiting_for_the_core_does_not_count_against_the_time_limit() {
        let (config, host) = load_with(
            r#"
            function slow()
                assert(hl.get_active_window().title == "Apple")
                local n = 0
                for i = 1, 100000 do n = n + i end
            end
            "#,
            state(),
        );
        host.answer.set(Duration::from_millis(150));
        // A binding may take 100 ms; the answer alone takes longer.
        config.eval("slow()").unwrap();
    }
}
