//! `hl.dsp`: the dispatcher factories, their arguments, and running one.

use super::userdata::DspUd;
use super::*;
use meguri_core::{
    GroupCommand, LayoutCommand, LayoutMsgError, UnsupportedLayoutMsg, WorkspaceParse,
};

pub(super) type Factory = fn(&Lua, MultiValue) -> mlua::Result<Value>;

pub(super) const FACTORIES: [(&str, Option<Factory>); 53] = [
    ("exec_cmd", Some(exec_cmd)),
    ("exec_raw", None),
    ("exit", Some(exit)),
    ("reload_config", Some(reload_config)),
    ("submap", Some(submap)),
    ("pass", None),
    ("send_shortcut", None),
    ("send_key_state", None),
    ("layout", Some(layout)),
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
    ("window.deny_from_group", Some(window_deny_from_group)),
    ("window.drag", Some(window_drag)),
    ("window.resize", Some(window_resize)),
    ("workspace.rename", None),
    ("workspace.change_id", None),
    ("workspace.move", Some(workspace_move)),
    ("workspace.show", None),
    ("workspace.swap_monitors", Some(workspace_swap_monitors)),
    ("workspace.toggle_special", Some(workspace_toggle_special)),
    ("group.toggle", Some(group_toggle)),
    ("group.next", Some(group_next)),
    ("group.prev", Some(group_prev)),
    ("group.active", Some(group_active)),
    ("group.move_window", Some(group_move_window)),
    ("group.lock", Some(group_lock)),
    ("group.lock_active", Some(group_lock_active)),
    ("cursor.move", None),
    ("cursor.move_to_corner", None),
];

fn dispatcher(lua: &Lua, dsp: Dsp, name: &'static str) -> mlua::Result<Value> {
    Ok(Value::UserData(lua.create_userdata(DspUd { dsp, name })?))
}

pub(super) fn unsupported(
    lua: &Lua,
    what: &'static str,
    name: &'static str,
) -> mlua::Result<Value> {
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
pub(super) fn monitor(v: &Value) -> Result<MonitorRef, String> {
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
pub(super) fn workspace(v: &Value) -> Result<Option<WorkspaceRef>, String> {
    if let Some(ws) = objects::workspace_of_object(v) {
        return Ok(Some(ws));
    }
    // `None`: a workspace of Hyprland's that MeguriWM does not have.
    let parsed = match v {
        Value::Integer(i) => WorkspaceRef::number(*i),
        Value::Number(n) => WorkspaceRef::number(n.trunc() as i64),
        Value::String(s) => WorkspaceRef::parse(&s.to_string_lossy()),
        _ => return Err("Invalid workspace".into()),
    };
    match parsed {
        WorkspaceParse::Ok(ws) => Ok(Some(ws)),
        WorkspaceParse::Unsupported => Ok(None),
        WorkspaceParse::Invalid(e) => Err(e),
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

/// `hl.dsp.layout(msg)`: a dwindle or scrolling `layoutmsg`.
fn layout(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.layout", &args, 1) {
        return Ok(Value::Nil);
    }
    let Some(msg) = args.front().and_then(string_of) else {
        error(lua, "hl.layout: expected message as first argument");
        return Ok(Value::Nil);
    };
    match LayoutCommand::parse(&msg) {
        Ok(cmd) => dispatcher(lua, Dsp::Command(Command::Layout(cmd)), "layout"),
        Err(LayoutMsgError::Unsupported(UnsupportedLayoutMsg::WindowSelector)) => {
            unsupported(lua, WINDOW_SELECTORS, "layout")
        }
        Err(LayoutMsgError::Unsupported(UnsupportedLayoutMsg::OtherLayout)) => unsupported(
            lua,
            "layout messages for layouts other than dwindle and scrolling",
            "layout",
        ),
        Err(LayoutMsgError::Invalid(reason)) => {
            error(lua, format!("hl.layout: {reason}"));
            Ok(Value::Nil)
        }
    }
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

/// Without a name (or an empty one), `special:special`. A name that is not a string or
/// a number counts as none, as `lua_tostring` gives nothing for it. As in Hyprland,
/// `special:foo` names `special:special:foo`.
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
        let group_aware = truthy(&field(&t, "group_aware"));
        return match direction(&field(&t, "direction")) {
            Some(d) if group_aware => group(lua, GroupCommand::MoveOrGroup(d), "move"),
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
    for (key, make) in [
        (
            "into_group",
            GroupCommand::MoveInto as fn(Direction) -> GroupCommand,
        ),
        ("into_or_create_group", GroupCommand::MoveIntoOrCreate),
    ] {
        if has(key) {
            let v = field(&t, key);
            return match direction(&v) {
                Some(d) => group(lua, make(d), "move"),
                None => {
                    error(
                        lua,
                        format!(
                            "hl.window.move: invalid {key} direction \"{}\"",
                            string_of(&v).unwrap_or_default()
                        ),
                    );
                    Ok(Value::Nil)
                }
            };
        }
    }
    // As Hyprland's: a direction, or `true` (or a word that is no direction) for
    // none.
    match field(&t, "out_of_group") {
        Value::Nil | Value::Boolean(false) => {}
        Value::Boolean(true) => return group(lua, GroupCommand::MoveOut(None), "move"),
        v => return group(lua, GroupCommand::MoveOut(direction(&v)), "move"),
    }
    error(
        lua,
        "hl.window.move: unrecognized arguments. Expected one of: direction, x+y(+relative), workspace, into_group, out_of_group",
    );
    Ok(Value::Nil)
}

fn group(lua: &Lua, cmd: GroupCommand, name: &'static str) -> mlua::Result<Value> {
    dispatcher(lua, Dsp::Command(Command::Group(cmd)), name)
}

/// The `action` of the group dispatchers: `lockgroups` and `denywindowfromgroup`
/// take `lock` / `set` and `unlock` / `unset` too.
fn group_toggle_action(t: Option<&Table>) -> Toggle {
    match t.and_then(|t| string_field(t, "action")).as_deref() {
        Some("enable" | "on" | "set" | "lock") => Toggle::On,
        Some("disable" | "off" | "unset" | "unlock") => Toggle::Off,
        _ => Toggle::Toggle,
    }
}

/// `hl.dsp.group.toggle`, `next` and `prev`: `{ window? }`.
fn group_of_focused(
    lua: &Lua,
    args: &MultiValue,
    name: &'static str,
    cmd: GroupCommand,
) -> mlua::Result<Value> {
    if !at_most(lua, &format!("hl.group.{name}"), args, 1) {
        return Ok(Value::Nil);
    }
    if table_arg(args).is_some_and(|t| !field(&t, "window").is_nil()) {
        return unsupported(lua, WINDOW_SELECTORS, name);
    }
    group(lua, cmd, name)
}

fn group_toggle(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    group_of_focused(lua, &args, "toggle", GroupCommand::Toggle)
}

fn group_next(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    group_of_focused(lua, &args, "next", GroupCommand::Next)
}

fn group_prev(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    group_of_focused(lua, &args, "prev", GroupCommand::Prev)
}

/// `{ index, window? }`: from 1, 0 or less for the last.
fn group_active(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.group.active", &args, 1) {
        return Ok(Value::Nil);
    }
    let Some(t) = table_arg(&args) else {
        error(lua, "hl.group.active: expected a table { index, window? }");
        return Ok(Value::Nil);
    };
    let Some(index) = number_field(&t, "index").filter(|n| n.is_finite()) else {
        error(lua, "hl.group.active: 'index' must be a number");
        return Ok(Value::Nil);
    };
    if !field(&t, "window").is_nil() {
        return unsupported(lua, WINDOW_SELECTORS, "active");
    }
    group(lua, GroupCommand::Active(index.trunc() as i64), "active")
}

fn group_move_window(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.group.move_window", &args, 1) {
        return Ok(Value::Nil);
    }
    let forward = match table_arg(&args).map(|t| field(&t, "forward")) {
        Some(Value::Boolean(b)) => b,
        _ => true,
    };
    group(lua, GroupCommand::MoveWindow { forward }, "move_window")
}

/// `{ window?, all?, action? }`: `all` locks every group, so a window selector says
/// nothing then.
fn group_lock(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.group.lock", &args, 1) {
        return Ok(Value::Nil);
    }
    let t = table_arg(&args);
    let all = t.as_ref().is_some_and(|t| truthy(&field(t, "all")));
    if !all && t.as_ref().is_some_and(|t| !field(t, "window").is_nil()) {
        return unsupported(lua, WINDOW_SELECTORS, "lock");
    }
    let toggle = group_toggle_action(t.as_ref());
    group(lua, GroupCommand::Lock { all, toggle }, "lock")
}

/// Deprecated in Hyprland for `group.lock`.
fn group_lock_active(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.group.lock_active", &args, 1) {
        return Ok(Value::Nil);
    }
    st(lua).deprecated.insert("hl.dsp.group.lock_active()");
    let toggle = group_toggle_action(table_arg(&args).as_ref());
    group(
        lua,
        GroupCommand::Lock { all: false, toggle },
        "lock_active",
    )
}

/// Always of the focused window, as Hyprland's.
fn window_deny_from_group(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    if !at_most(lua, "hl.window.deny_from_group", &args, 1) {
        return Ok(Value::Nil);
    }
    let toggle = group_toggle_action(table_arg(&args).as_ref());
    group(lua, GroupCommand::DenyFromGroup(toggle), "deny_from_group")
}

/// Without `workspace`, the one shown on the focused display, as Hyprland's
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

pub(super) fn result(lua: &Lua, failure: Option<(&str, &str, String)>) -> mlua::Result<Table> {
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

pub(super) fn run_dsp(lua: &Lua, dsp: &Dsp) -> mlua::Result<Table> {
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

pub(super) enum Handler {
    Dsp(Dsp),
    Lua(Function),
}

pub(super) fn handler(lua: &Lua, v: &Value, name: &str) -> Result<Handler, String> {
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
