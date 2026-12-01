//! The `hl` functions and installing them.

use super::dispatch::{FACTORIES, Handler, handler, result, run_dsp, unsupported};
use super::require::install_require;
use super::rules::{hl_window_rule, hl_workspace_rule};
use super::userdata::{Inert, KeybindUd, SubUd, TimerUd};
use super::*;
use meguri_core::{FiniteF64, LayoutKind, Workspace};

fn hl_config(lua: &Lua, args: MultiValue) -> mlua::Result<()> {
    let Some(Value::Table(t)) = args.front() else {
        error(lua, "hl.config: argument must be a table");
        return Ok(());
    };
    let mut changed = false;
    // What was set before an error still reaches MeguriWM.
    let walked = walk(lua, "", t, &mut changed);
    if changed {
        reconfigure(lua);
    }
    walked
}

/// Sets `changed` when it changed a value.
fn walk(lua: &Lua, prefix: &str, t: &Table, changed: &mut bool) -> mlua::Result<()> {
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
                walk(lua, &full, inner, changed)?;
            } else {
                error(lua, format!("unknown config key '{full}'"));
            }
            continue;
        }
        let set = st(lua).store.set(&full, &value);
        match set {
            Ok(c) => *changed |= c,
            Err(e) => error(lua, format!("error setting '{full}': {e}")),
        }
    }
    Ok(())
}

/// Tells the host after the load, when what was set changes the settings.
fn reconfigure(lua: &Lua) {
    if !st(lua).loading {
        let host = st(lua).host.clone();
        host.reconfigure();
    }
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
            reconfigure(lua);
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
            reconfigure(lua);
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
    match set {
        Ok(()) => reconfigure(lua),
        Err(e) => error(lua, format!("hl.animation: {e}")),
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

/// The workspace in front on the focused display (the special one open first), when it
/// is a tape (with no columns on it too).
fn front_tape(v: &Snapshot) -> Option<&crate::query::WorkspaceInfo> {
    let m = v.monitor(v.focused_monitor?)?;
    let ws = match (m.special, m.shown) {
        (Some(s), _) => Workspace::special(s),
        (None, Some(n)) => Workspace::numbered(n),
        (None, None) => return None,
    };
    v.workspace(ws)
        .filter(|w| w.tiled_layout == LayoutKind::Scrolling && w.scrolling_offset.is_some())
}

/// `hl.get_scrolling_offset()`: where the camera of that tape is, or nil.
fn hl_get_scrolling_offset(lua: &Lua, _: MultiValue) -> mlua::Result<Value> {
    let v = objects::view(lua);
    Ok(front_tape(&v)
        .and_then(|w| w.scrolling_offset)
        .map_or(Value::Nil, Value::Number))
}

/// `hl.set_scrolling_offset(n)`: moves that camera, even while scrolling is
/// inhibited, to a negative offset too. False for no tape, a tape with no columns
/// (as the layout does nothing then) or no number; a number not finite is an error
/// too.
fn hl_set_scrolling_offset(lua: &Lua, args: MultiValue) -> mlua::Result<bool> {
    let n = match args.front() {
        Some(Value::Integer(i)) => *i as f64,
        Some(Value::Number(n)) => *n,
        _ => return Ok(false),
    };
    let Some(offset) = FiniteF64::new(n) else {
        error(
            lua,
            format!("hl.set_scrolling_offset: expected a finite number, got {n}"),
        );
        return Ok(false);
    };
    let v = objects::view(lua);
    let Some(tape) = front_tape(&v) else {
        return Ok(false);
    };
    let has_columns = v.windows.iter().any(|w| {
        w.workspace == Some(tape.workspace) && w.mapped && !w.floating && w.layout.is_some()
    });
    if !has_columns {
        return Ok(false);
    }
    let host = st(lua).host.clone();
    host.command(Command::SetScrollingOffset(offset));
    // The next query sees where it went.
    objects::forget(lua);
    Ok(true)
}

/// Functions MeguriWM has nothing behind: `(path, returns a handle)`; the others
/// return nothing (the queries, as if there were nothing to find).
const NOTHING_BEHIND: [(&str, bool); 11] = [
    ("gesture", true),
    ("layer_rule", true),
    ("monitor", true),
    ("device", true),
    ("permission", true),
    ("is_key_down", false),
    ("exec_scheduled_prop_refresh_immediately", false),
    ("clear_crashed_lockscreen", false),
    ("layout.register", false),
    ("plugin.load", false),
    ("plugin.unload", false),
];

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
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
    hl.set(
        "get_scrolling_offset",
        lua.create_function(hl_get_scrolling_offset)?,
    )?;
    hl.set(
        "set_scrolling_offset",
        lua.create_function(hl_set_scrolling_offset)?,
    )?;
    hl.set("on", lua.create_function(hl_on)?)?;
    hl.set("timer", lua.create_function(hl_timer)?)?;
    hl.set("env", lua.create_function(hl_env)?)?;
    hl.set("exec_cmd", lua.create_function(hl_exec_cmd)?)?;
    hl.set("workspace_rule", lua.create_function(hl_workspace_rule)?)?;
    hl.set("window_rule", lua.create_function(hl_window_rule)?)?;
    super::notify::install(lua, &hl)?;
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
