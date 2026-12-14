//! The first query of a call into Lua asks the core for a [`Snapshot`] (it answers after
//! the commands sent before), and the rest of that call reads the same one, until a
//! dispatcher runs. An object is only an id, so a field reads the snapshot of the
//! moment, as Hyprland's objects read the current value; one whose window, workspace or
//! display is gone reads as `nil`.

use super::{
    Host, NO_EFFECT,
    dispatch::{monitor as monitor_ref, workspace as workspace_ref},
    error, notice, st, string_of, truthy, type_name,
};
use crate::query::{GroupInfo, MonitorInfo, Snapshot, WindowInfo};
use meguri_core::{
    Command, GroupCommand, GroupId, Label, Monitor, MonitorRef, Point, WindowId, Workspace,
    WorkspaceRef, monitor_near, resolve_monitor, resolve_workspace, window_rule::Pattern,
};
use mlua::{AnyUserData, Lua, MetaMethod, MultiValue, UserData, UserDataMethods, Value};
use std::sync::Arc;

pub(super) fn view(lua: &Lua) -> Arc<Snapshot> {
    if let Some(v) = st(lua).view.clone() {
        return v;
    }
    let (host, dog) = {
        let s = st(lua);
        (s.host.clone(), s.dog.clone())
    };
    let asked = std::time::Instant::now();
    let v = host.query().unwrap_or_default();
    // Waiting for the core is not the Lua code's time.
    dog.extend(asked.elapsed());
    st(lua).view = Some(v.clone());
    v
}

pub(super) fn forget(lua: &Lua) {
    if let Some(mut s) = lua.app_data_mut::<super::St>() {
        s.view = None;
    }
}

#[derive(Clone, Copy)]
pub(super) struct WindowUd(pub WindowId);

#[derive(Clone, Copy)]
pub(super) struct WorkspaceUd(pub Workspace);

#[derive(Clone, Copy)]
pub(super) struct MonitorUd(pub Monitor);

#[derive(Clone, Copy)]
pub(super) struct GroupUd(pub GroupId);

/// The key of a field, as `luaL_checkstring` takes it.
fn key_of(key: &Value) -> mlua::Result<String> {
    string_of(key).ok_or_else(|| {
        mlua::Error::runtime(format!(
            "bad argument #2 to 'index' (string expected, got {})",
            type_name(key)
        ))
    })
}

fn read_only(lua: &Lua) {
    error(lua, "attempt to modify read-only hl object");
}

fn point(lua: &Lua, x: impl mlua::IntoLua, y: impl mlua::IntoLua) -> mlua::Result<Value> {
    let t = lua.create_table()?;
    t.raw_set("x", x)?;
    t.raw_set("y", y)?;
    Ok(Value::Table(t))
}

fn window(lua: &Lua, id: WindowId) -> mlua::Result<Value> {
    Ok(Value::UserData(lua.create_userdata(WindowUd(id))?))
}

fn workspace(lua: &Lua, ws: Workspace) -> mlua::Result<Value> {
    Ok(Value::UserData(lua.create_userdata(WorkspaceUd(ws))?))
}

fn monitor(lua: &Lua, m: Monitor) -> mlua::Result<Value> {
    Ok(Value::UserData(lua.create_userdata(MonitorUd(m))?))
}

fn group(lua: &Lua, id: GroupId) -> mlua::Result<Value> {
    Ok(Value::UserData(lua.create_userdata(GroupUd(id))?))
}

fn windows(lua: &Lua, ids: impl IntoIterator<Item = WindowId>) -> mlua::Result<Value> {
    let t = lua.create_table()?;
    for (i, id) in ids.into_iter().enumerate() {
        t.raw_set(i + 1, window(lua, id)?)?;
    }
    Ok(Value::Table(t))
}

fn address(id: WindowId) -> String {
    format!("0x{:x}", id.0)
}

fn name_of(ws: Workspace) -> String {
    ws.to_string()
}

impl UserData for WindowUd {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(MetaMethod::Index, |lua, this, key: Value| {
            let key = key_of(&key)?;
            let v = view(lua);
            match v.window(this.0) {
                Some(w) => window_field(lua, &v, w, &key),
                None => match closed(lua, this.0) {
                    Some(w) => window_field(lua, &v, &w, &key),
                    None => Ok(Value::Nil),
                },
            }
        });
        m.add_meta_method(MetaMethod::NewIndex, |lua, _, _: MultiValue| {
            read_only(lua);
            Ok(())
        });
        m.add_meta_method(MetaMethod::Eq, |_, this, other: Value| {
            Ok(matches!(&other, Value::UserData(u) if u.borrow::<WindowUd>().is_ok_and(|o| o.0 == this.0)))
        });
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            let known = view(lua).window(this.0).is_some() || is_closed(lua, this.0);
            Ok(if known {
                format!("HL.Window({})", address(this.0))
            } else {
                "HL.Window(expired)".to_owned()
            })
        });
    }
}

/// The window `window.close` is told of, while its subscribers run: the core no
/// longer has it. A copy, so that reading its fields does not hold the state.
fn closed(lua: &Lua, id: WindowId) -> Option<WindowInfo> {
    st(lua)
        .closed_window
        .as_ref()
        .filter(|w| w.id == id)
        .cloned()
}

fn is_closed(lua: &Lua, id: WindowId) -> bool {
    st(lua).closed_window.as_ref().is_some_and(|w| w.id == id)
}

/// The display `monitor.removed` is told of, while its subscribers run, as
/// [`closed`] is.
fn removed(lua: &Lua, m: Monitor) -> Option<MonitorInfo> {
    st(lua)
        .removed_monitor
        .as_ref()
        .filter(|i| i.display.monitor == m)
        .cloned()
}

fn window_field(lua: &Lua, v: &Snapshot, w: &WindowInfo, key: &str) -> mlua::Result<Value> {
    use mlua::IntoLua;
    let fullscreen = if w.fullscreen { 2 } else { 0 };
    Ok(match key {
        "address" => address(w.id).into_lua(lua)?,
        "mapped" | "visible" => Value::Boolean(w.mapped),
        "hidden" => Value::Boolean(!w.mapped),
        "accepts_input" => Value::Boolean(true),
        "at" => point(
            lua,
            w.frame.origin.x.floor() as i64,
            w.frame.origin.y.floor() as i64,
        )?,
        "size" => point(
            lua,
            w.frame.size.width.floor() as i64,
            w.frame.size.height.floor() as i64,
        )?,
        "workspace" => match w.workspace.filter(|&ws| v.workspace(ws).is_some()) {
            Some(ws) => workspace(lua, ws)?,
            None => Value::Nil,
        },
        "floating" => Value::Boolean(w.floating),
        "monitor" => match w.monitor.filter(|&m| v.monitor(m).is_some()) {
            Some(m) => monitor(lua, m)?,
            None => Value::Nil,
        },
        "class" | "initial_class" => w.class.as_str().into_lua(lua)?,
        "title" | "initial_title" => w.title.as_str().into_lua(lua)?,
        "pid" => Value::Integer(i64::from(w.pid.0)),
        "pinned" => Value::Boolean(w.pinned),
        "fullscreen" | "fullscreen_client" => Value::Integer(fullscreen),
        "fullscreen_handler" => "default".into_lua(lua)?,
        "xwayland"
        | "pin_fullscreened"
        | "allowed_over_fullscreen"
        | "inhibiting_idle"
        | "tearing_hint" => Value::Boolean(false),
        "tags" => Value::Table(lua.create_table()?),
        "focus_history_id" => Value::Integer(
            v.focus_order
                .iter()
                .position(|&id| id == w.id)
                .map_or(-1, |i| i as i64),
        ),
        "content_type" => "none".into_lua(lua)?,
        "stable_id" => format!("{:x}", w.id.0).into_lua(lua)?,
        "layout" if w.mapped && !w.floating => match &w.layout {
            Some(layout) => {
                let t = lua.create_table()?;
                t.raw_set("name", layout.name.as_str())?;
                if let (Some(col), Some(index)) = (&layout.column, layout.index_in_column) {
                    let c = lua.create_table()?;
                    c.raw_set("index", col.index as i64)?;
                    c.raw_set("width", col.width)?;
                    c.raw_set(
                        "windows",
                        windows(lua, col.windows.iter().map(|&id| WindowId(id)))?,
                    )?;
                    t.raw_set("column", c)?;
                    t.raw_set("index_in_column", index as i64)?;
                }
                Value::Table(t)
            }
            None => Value::Nil,
        },
        "active" => Value::Boolean(v.focused_window == Some(w.id)),
        "group" => match w.group.filter(|&g| v.group(g).is_some()) {
            Some(g) => group(lua, g)?,
            None => Value::Nil,
        },
        // `swallowing`, `xdg_tag`, `xdg_description`, a floating window's
        // `layout`, and keys Hyprland does not have.
        _ => Value::Nil,
    })
}

impl UserData for WorkspaceUd {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(MetaMethod::Index, |lua, this, key: Value| {
            let key = key_of(&key)?;
            let v = view(lua);
            if v.workspace(this.0).is_none() {
                return Ok(Value::Nil);
            }
            workspace_field(lua, &v, this.0, &key)
        });
        m.add_meta_method(MetaMethod::NewIndex, |lua, _, _: MultiValue| {
            read_only(lua);
            Ok(())
        });
        m.add_meta_method(MetaMethod::Eq, |_, this, other: Value| {
            Ok(matches!(&other, Value::UserData(u) if u.borrow::<WorkspaceUd>().is_ok_and(|o| o.0 == this.0)))
        });
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            Ok(match view(lua).workspace(this.0) {
                Some(_) => format!("HL.Workspace({0}:{0})", name_of(this.0)),
                None => "HL.Workspace(expired)".to_owned(),
            })
        });
    }
}

fn workspace_field(lua: &Lua, v: &Snapshot, ws: Workspace, key: &str) -> mlua::Result<Value> {
    use mlua::IntoLua;
    let info = v.workspace(ws).expect("checked by the caller");
    let mapped = || {
        v.windows
            .iter()
            .filter(move |w| w.mapped && w.workspace == Some(ws))
    };
    // A group counts once, as its member showing (Hyprland's `getWindowCount`).
    let count = mapped()
        .filter(|w| {
            w.group
                .and_then(|gid| v.group(gid))
                .is_none_or(|g| g.current() == w.id)
        })
        .count() as i64;
    Ok(match key {
        "name" | "addressable_name" => name_of(ws).into_lua(lua)?,
        "id" => match ws {
            Workspace::Number(n) => Value::Integer(i64::from(n)),
            Workspace::Special(_) => Value::Nil,
        },
        "monitor" => match v.monitor(info.monitor) {
            Some(_) => monitor(lua, info.monitor)?,
            None => Value::Nil,
        },
        "windows" => Value::Integer(count),
        "visible" | "active" => Value::Boolean(v.is_shown(ws)),
        "special" => Value::Boolean(ws.as_special().is_some()),
        "has_urgent" | "is_persistent" => Value::Boolean(false),
        "fullscreen_mode" => Value::Integer(if mapped().any(|w| w.fullscreen) { 2 } else { 0 }),
        "has_fullscreen" => Value::Boolean(mapped().any(|w| w.fullscreen)),
        "fullscreen_window" => match mapped().find(|w| w.fullscreen) {
            Some(w) => window(lua, w.id)?,
            None => Value::Nil,
        },
        "is_empty" => Value::Boolean(count == 0),
        "tiled_layout" => info.tiled_layout.as_str().into_lua(lua)?,
        "last_window" => match info.last_window {
            Some(id) => window(lua, id)?,
            None => Value::Nil,
        },
        "groups" => Value::Integer(i64::from(info.group_count)),
        "get_windows" => Value::Function(lua.create_function(|lua, this: AnyUserData| {
            let ws = this.borrow::<WorkspaceUd>()?.0;
            let v = view(lua);
            windows(
                lua,
                v.windows
                    .iter()
                    .filter(|w| w.workspace == Some(ws))
                    .map(|w| w.id),
            )
        })?),
        "get_groups" => Value::Function(lua.create_function(|lua, this: AnyUserData| {
            let ws = this.borrow::<WorkspaceUd>()?.0;
            let v = view(lua);
            let t = lua.create_table()?;
            for (i, g) in v
                .groups
                .iter()
                .filter(|g| g.workspace == Some(ws))
                .enumerate()
            {
                t.raw_set(i + 1, group(lua, g.id)?)?;
            }
            Ok(t)
        })?),
        _ => Value::Nil,
    })
}

impl UserData for GroupUd {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(MetaMethod::Index, |lua, this, key: Value| {
            let key = key_of(&key)?;
            let v = view(lua);
            match v.group(this.0) {
                Some(g) => group_field(lua, g, &key),
                None => Ok(Value::Nil),
            }
        });
        m.add_meta_method(MetaMethod::NewIndex, |lua, _, _: MultiValue| {
            read_only(lua);
            Ok(())
        });
        m.add_meta_method(MetaMethod::Eq, |_, this, other: Value| {
            Ok(matches!(&other, Value::UserData(u) if u.borrow::<GroupUd>().is_ok_and(|o| o.0 == this.0)))
        });
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            Ok(match view(lua).group(this.0) {
                Some(_) => format!("HL.Group(0x{:x})", this.0.0),
                None => "HL.Group(expired)".to_owned(),
            })
        });
    }
}

fn group_field(lua: &Lua, g: &GroupInfo, key: &str) -> mlua::Result<Value> {
    Ok(match key {
        "locked" => Value::Boolean(g.locked),
        "denied" => Value::Boolean(g.denied),
        "size" => Value::Integer(g.members.len() as i64),
        "current_index" => Value::Integer(g.current_index as i64 + 1),
        "current" => window(lua, g.current())?,
        "members" => windows(lua, g.members.iter().copied())?,
        "add" => Value::Function(lua.create_function(group_add)?),
        "remove" => Value::Function(lua.create_function(group_remove)?),
        _ => Value::Nil,
    })
}

fn group_self(lua: &Lua, this: &AnyUserData, what: &str) -> mlua::Result<Option<GroupInfo>> {
    let id = this.borrow::<GroupUd>()?.0;
    let found = view(lua).group(id).cloned();
    if found.is_none() {
        error(lua, format!("{what}: group object is expired"));
    }
    Ok(found)
}

fn window_object(lua: &Lua, v: &Snapshot, arg: &Value, what: &str) -> Option<WindowId> {
    let id = match arg {
        Value::UserData(u) => u.borrow::<WindowUd>().ok().map(|w| w.0),
        _ => None,
    };
    let Some(id) = id else {
        error(lua, format!("{what}: expected a window object"));
        return None;
    };
    if v.window(id).is_none() {
        error(lua, format!("{what}: window object is expired"));
        return None;
    }
    Some(id)
}

fn index_arg(lua: &Lua, arg: &Value, max: usize, what: &str) -> Result<usize, ()> {
    let Value::Integer(i) = *arg else {
        error(lua, format!("{what}: index must be an integer"));
        return Err(());
    };
    match usize::try_from(i) {
        Ok(i) if (1..=max).contains(&i) => Ok(i - 1),
        _ => {
            error(lua, format!("{what}: index out of range"));
            Err(())
        }
    }
}

fn group_command(lua: &Lua, cmd: GroupCommand) {
    let host = st(lua).host.clone();
    host.command(Command::Group(cmd));
    forget(lua);
}

/// `g:add(window, index?)`: `index` from 1 to one past the last member.
fn group_add(lua: &Lua, (this, win, index): (AnyUserData, Value, Value)) -> mlua::Result<()> {
    const WHAT: &str = "HL.Group:add";
    let Some(g) = group_self(lua, &this, WHAT)? else {
        return Ok(());
    };
    let v = view(lua);
    let Some(window) = window_object(lua, &v, &win, WHAT) else {
        return Ok(());
    };
    let index = match index {
        Value::Nil => None,
        i => match index_arg(lua, &i, g.members.len() + 1, WHAT) {
            Ok(i) => Some(i),
            Err(()) => return Ok(()),
        },
    };
    if g.members.contains(&window) {
        return Ok(());
    }
    if g.denied {
        error(lua, format!("{WHAT}: target group is denied"));
        return Ok(());
    }
    if !can_join(&v, &g, window) {
        error(lua, format!("{WHAT}: window cannot be added to group"));
        return Ok(());
    }
    group_command(
        lua,
        GroupCommand::AddToGroup {
            group: g.id,
            window,
            index,
        },
    );
    Ok(())
}

/// As Hyprland's `canBeGroupedInto`: neither the group nor the one the window
/// leaves locked (each, or every group), unless the lock is ignored, and the
/// window not kept out of groups.
fn can_join(v: &Snapshot, g: &GroupInfo, window: WindowId) -> bool {
    let Some(w) = v.window(window) else {
        return false;
    };
    let locked = |g: &GroupInfo| !v.ignore_group_lock && (v.global_group_lock || g.locked);
    let source = w.group.and_then(|gid| v.group(gid));
    !locked(g) && !source.is_some_and(locked) && !w.group_denied
}

/// `g:remove(window)`, or `g:remove(index)` from 1.
fn group_remove(lua: &Lua, (this, which): (AnyUserData, Value)) -> mlua::Result<()> {
    const WHAT: &str = "HL.Group:remove";
    let Some(g) = group_self(lua, &this, WHAT)? else {
        return Ok(());
    };
    let window = if let Value::Integer(_) = which {
        match index_arg(lua, &which, g.members.len(), WHAT) {
            Ok(i) => g.members[i],
            Err(()) => return Ok(()),
        }
    } else {
        let v = view(lua);
        let Some(id) = window_object(lua, &v, &which, WHAT) else {
            return Ok(());
        };
        id
    };
    if !g.members.contains(&window) {
        error(lua, format!("{WHAT}: window is not a group member"));
        return Ok(());
    }
    group_command(
        lua,
        GroupCommand::RemoveFromGroup {
            group: g.id,
            window,
        },
    );
    Ok(())
}

impl UserData for MonitorUd {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(MetaMethod::Index, |lua, this, key: Value| {
            let key = key_of(&key)?;
            let v = view(lua);
            match v.monitor(this.0) {
                Some(info) => monitor_field(lua, &v, info, &key),
                None => match removed(lua, this.0) {
                    Some(info) => monitor_field(lua, &v, &info, &key),
                    None => Ok(Value::Nil),
                },
            }
        });
        m.add_meta_method(MetaMethod::NewIndex, |lua, _, _: MultiValue| {
            read_only(lua);
            Ok(())
        });
        m.add_meta_method(MetaMethod::Eq, |_, this, other: Value| {
            Ok(matches!(&other, Value::UserData(u) if u.borrow::<MonitorUd>().is_ok_and(|o| o.0 == this.0)))
        });
        m.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            let v = view(lua);
            if let (Some(i), Some(info)) = (v.monitor_index(this.0), v.monitor(this.0)) {
                return Ok(format!("HL.Monitor({i}:{})", info.display.name));
            }
            // A removed display has no index any more, as its `id` reads -1.
            let s = st(lua);
            Ok(match s.removed_monitor.as_ref() {
                Some(info) if info.display.monitor == this.0 => {
                    format!("HL.Monitor(-1:{})", info.display.name)
                }
                _ => "HL.Monitor(expired)".to_owned(),
            })
        });
    }
}

fn monitor_field(lua: &Lua, v: &Snapshot, info: &MonitorInfo, key: &str) -> mlua::Result<Value> {
    use mlua::IntoLua;
    let d = &info.display;
    let host: std::rc::Rc<dyn Host> = st(lua).host.clone();
    let hw = || host.hardware(d.id.0);
    // The mode's pixels; from the points and the scale if CoreGraphics has none.
    let pixels = || {
        let hw = hw();
        if hw.pixel_width > 0 && hw.pixel_height > 0 {
            (hw.pixel_width as i64, hw.pixel_height as i64)
        } else {
            (
                (d.bounds.size.width * d.scale).round() as i64,
                (d.bounds.size.height * d.scale).round() as i64,
            )
        }
    };
    let size = |lua: &Lua| -> mlua::Result<Value> {
        let (w, h) = pixels();
        let t = lua.create_table()?;
        t.raw_set("width", w)?;
        t.raw_set("height", h)?;
        Ok(Value::Table(t))
    };
    Ok(match key {
        "id" => Value::Integer(v.monitor_index(d.monitor).map_or(-1, |i| i as i64)),
        "name" | "description" => d.name.as_str().into_lua(lua)?,
        "serial" => match hw().serial {
            0 => "".into_lua(lua)?,
            s => s.to_string().into_lua(lua)?,
        },
        "width" => Value::Integer(pixels().0),
        "height" => Value::Integer(pixels().1),
        "physical_width" => Value::Integer(hw().width_mm.round() as i64),
        "physical_height" => Value::Integer(hw().height_mm.round() as i64),
        "refresh_rate" => Value::Number(hw().refresh_rate),
        "x" => Value::Integer(d.bounds.origin.x.round() as i64),
        "y" => Value::Integer(d.bounds.origin.y.round() as i64),
        "position" => point(
            lua,
            d.bounds.origin.x.round() as i64,
            d.bounds.origin.y.round() as i64,
        )?,
        "size" => size(lua)?,
        "mode" => {
            let t = lua.create_table()?;
            t.raw_set("width", d.bounds.size.width.round() as i64)?;
            t.raw_set("height", d.bounds.size.height.round() as i64)?;
            t.raw_set("refresh_rate", hw().refresh_rate as f32 as f64)?;
            Value::Table(t)
        }
        "available_modes" => {
            let (w, h) = pixels();
            let mode = lua.create_table()?;
            mode.raw_set("width", w)?;
            mode.raw_set("height", h)?;
            mode.raw_set("refresh_rate", hw().refresh_rate)?;
            mode.raw_set("preferred", true)?;
            let t = lua.create_table()?;
            t.raw_set(1, mode)?;
            Value::Table(t)
        }
        "active_workspace" => match info.shown {
            Some(n) => workspace(lua, Workspace::numbered(n))?,
            None => Value::Nil,
        },
        "active_special_workspace" => match info.special {
            Some(s) => workspace(lua, Workspace::special(s))?,
            None => Value::Nil,
        },
        "scale" => Value::Number(d.scale),
        "transform" => Value::Integer(match hw().rotation.round() as i64 {
            90 => 1,
            180 => 2,
            270 => 3,
            _ => 0,
        }),
        "dpms_status" | "enabled" => Value::Boolean(true),
        "vrr_active" | "is_mirror" => Value::Boolean(false),
        "mirrors" => Value::Table(lua.create_table()?),
        "focused" => Value::Boolean(v.focused_monitor == Some(d.monitor)),
        "cm" => "srgb".into_lua(lua)?,
        // What bars reserve too, as the windows are laid out.
        "reserved" => {
            let (b, s) = (d.bounds, info.effective_visible);
            let t = lua.create_table()?;
            t.raw_set("top", s.origin.y - b.origin.y)?;
            t.raw_set("right", b.max_x() - s.max_x())?;
            t.raw_set("bottom", b.max_y() - s.max_y())?;
            t.raw_set("left", s.origin.x - b.origin.x)?;
            Value::Table(t)
        }
        "hardware_details" => {
            let t = lua.create_table()?;
            t.raw_set("backend", "macos")?;
            t.raw_set("hdr", false)?;
            t.raw_set("chroma", false)?;
            t.raw_set("bt2020", false)?;
            t.raw_set("vrr_capable", false)?;
            Value::Table(t)
        }
        "set_workspace" | "set_special_workspace" => {
            let what: &'static str = if key == "set_workspace" {
                "HL.Monitor:set_workspace"
            } else {
                "HL.Monitor:set_special_workspace"
            };
            Value::Function(lua.create_function(move |lua, this: AnyUserData| {
                this.borrow::<MonitorUd>()?;
                notice(lua, NO_EFFECT, what);
                Ok(())
            })?)
        }
        _ => Value::Nil,
    })
}

fn mapped(v: &Snapshot) -> impl Iterator<Item = &WindowInfo> {
    v.windows.iter().filter(|w| w.mapped)
}

/// A regular expression of a window selector, matched against the whole string.
/// `negative:` means nothing in a selector (only rules read it).
fn regex(text: &str) -> Pattern {
    if text.starts_with("negative:") {
        Pattern::new(&format!("(?:{text})"))
    } else {
        Pattern::new(text)
    }
}

/// The window a selector string names, as Hyprland's: the first mapped one that
/// matches.
fn window_by(v: &Snapshot, text: &str) -> Option<WindowId> {
    let text = text.trim();
    if text.starts_with("active") {
        return v.focused_window;
    }
    let floating = text.starts_with("floating");
    if floating || text.starts_with("tiled") {
        let ws = v.window(v.focused_window?)?.workspace;
        return mapped(v)
            .find(|w| w.workspace == ws && w.floating == floating)
            .map(|w| w.id);
    }
    let found = |test: &dyn Fn(&WindowInfo) -> bool| mapped(v).find(|w| test(w)).map(|w| w.id);
    if let Some(re) = text
        .strip_prefix("class:")
        .or_else(|| text.strip_prefix("initialclass:"))
    {
        let p = regex(re);
        return found(&|w| p.matches(&w.class));
    }
    if let Some(re) = text
        .strip_prefix("title:")
        .or_else(|| text.strip_prefix("initialtitle:"))
    {
        let p = regex(re);
        return found(&|w| p.matches(&w.title));
    }
    if text.starts_with("tag:") {
        // MeguriWM's windows have no tags.
        return None;
    }
    if let Some(hex) = text.strip_prefix("stableid:") {
        return found(&|w| format!("{:x}", w.id.0) == hex);
    }
    if let Some(a) = text.strip_prefix("address:") {
        return found(&|w| address(w.id) == a);
    }
    if let Some(pid) = text.strip_prefix("pid:") {
        return found(&|w| w.pid.0.to_string() == pid);
    }
    let p = regex(text);
    found(&|w| p.matches(&w.class))
}

enum Picked<T> {
    Nil,
    Found(T),
    /// A selector or an object that names nothing there is.
    Missing,
    /// Neither a selector nor an object of the kind.
    Wrong,
}

fn window_arg(v: &Snapshot, arg: &Value) -> Picked<WindowId> {
    match arg {
        Value::Nil => Picked::Nil,
        Value::UserData(u) => match u.borrow::<WindowUd>() {
            Ok(w) if v.window(w.0).is_some() => Picked::Found(w.0),
            Ok(_) => Picked::Missing,
            Err(_) => Picked::Wrong,
        },
        Value::Integer(_) | Value::Number(_) | Value::String(_) => {
            match string_of(arg).and_then(|s| window_by(v, &s)) {
                Some(id) => Picked::Found(id),
                None => Picked::Missing,
            }
        }
        _ => Picked::Wrong,
    }
}

fn focused(v: &Snapshot) -> Option<Monitor> {
    v.focused_monitor
}

fn monitor_by(v: &Snapshot, selector: MonitorRef) -> Option<Monitor> {
    resolve_monitor(&v.displays_in_order(), focused(v), selector)
}

fn monitor_arg(v: &Snapshot, arg: &Value) -> Picked<Monitor> {
    match arg {
        Value::Nil => Picked::Nil,
        Value::UserData(u) => match u.borrow::<MonitorUd>() {
            Ok(m) if v.monitor(m.0).is_some() => Picked::Found(m.0),
            Ok(_) => Picked::Missing,
            Err(_) => Picked::Wrong,
        },
        Value::Integer(_) | Value::Number(_) | Value::String(_) => {
            match monitor_ref(arg).ok().and_then(|s| monitor_by(v, s)) {
                Some(m) => Picked::Found(m),
                None => Picked::Missing,
            }
        }
        _ => Picked::Wrong,
    }
}

fn workspace_by(v: &Snapshot, arg: &Value) -> Option<Workspace> {
    let from = focused(v);
    let text = string_of(arg).unwrap_or_default();
    let ws = match text.trim() {
        "previous" | "prev" => last_workspace(v, None),
        "previous_per_monitor" => last_workspace(v, from),
        _ => {
            let to: WorkspaceRef = workspace_ref(arg).ok().flatten()?;
            let info = from.and_then(|m| v.monitor(m));
            resolve_workspace(to, info.and_then(|i| i.shown), || {
                info.map(|i| i.numbers.clone()).unwrap_or_default()
            })
        }
    }?;
    v.workspace(ws).map(|_| ws)
}

fn workspace_arg(v: &Snapshot, arg: &Value) -> Picked<Workspace> {
    match arg {
        Value::Nil => Picked::Nil,
        Value::UserData(u) => match u.borrow::<WorkspaceUd>() {
            Ok(w) if v.workspace(w.0).is_some() => Picked::Found(w.0),
            Ok(_) => Picked::Missing,
            Err(_) => Picked::Wrong,
        },
        Value::Integer(_) | Value::Number(_) | Value::String(_) => match workspace_by(v, arg) {
            Some(ws) => Picked::Found(ws),
            None => Picked::Missing,
        },
        _ => Picked::Wrong,
    }
}

/// The workspace shown before the one the focused display shows, as Hyprland's
/// `previous`: the one before it in the history. With `on`, counted from the one
/// that display shows, and only those shown on it.
fn last_workspace(v: &Snapshot, on: Option<Monitor>) -> Option<Workspace> {
    let current = Workspace::numbered(v.monitor(on.or(focused(v))?)?.shown?);
    let history = &v.workspace_history;
    let at = history
        .iter()
        .rposition(|&(ws, _)| ws == current)
        .unwrap_or(history.len());
    history[..at]
        .iter()
        .rev()
        .find(|&&(_, m)| on.is_none_or(|on| on == m))
        .map(|&(ws, _)| ws)
}

pub(super) fn workspace_of_object(v: &Value) -> Option<WorkspaceRef> {
    let Value::UserData(u) = v else {
        return None;
    };
    let ws = u.borrow::<WorkspaceUd>().ok()?.0;
    Some(match ws {
        Workspace::Number(n) => WorkspaceRef::Number(n),
        Workspace::Special(s) => WorkspaceRef::Special(s),
    })
}

pub(super) fn monitor_of_object(v: &Value) -> Option<MonitorRef> {
    let Value::UserData(u) = v else {
        return None;
    };
    let m = u.borrow::<MonitorUd>().ok()?.0;
    Some(MonitorRef::Named(Label::new(&m.uuid())))
}

fn first(args: &MultiValue) -> Value {
    args.front().cloned().unwrap_or(Value::Nil)
}

fn hl_get_active_window(lua: &Lua, _: MultiValue) -> mlua::Result<Value> {
    match view(lua).focused_window {
        Some(id) => window(lua, id),
        None => Ok(Value::Nil),
    }
}

fn hl_get_window(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    let v = view(lua);
    match (args.is_empty(), window_arg(&v, &first(&args))) {
        (false, Picked::Nil | Picked::Missing) => Ok(Value::Nil),
        (false, Picked::Found(id)) => window(lua, id),
        _ => {
            error(lua, "hl.get_window: expected a window object or selector");
            Ok(Value::Nil)
        }
    }
}

fn hl_get_windows(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    let v = view(lua);
    let filter = match first(&args) {
        Value::Nil => None,
        Value::Table(t) => Some(t),
        other => {
            error(
                lua,
                format!(
                    "hl.get_windows: expected a table of filters, got {}",
                    type_name(&other)
                ),
            );
            return Ok(Value::Nil);
        }
    };
    let mut want_mapped = true;
    let mut floating = None;
    // `Some(None)`: a selector that names nothing, which no window matches.
    let mut on_monitor = None;
    let mut on_workspace = None;
    let mut class = None;
    let mut title = None;
    let mut tag = None;
    if let Some(t) = &filter {
        let get = |k: &str| t.raw_get::<Value>(k).unwrap_or(Value::Nil);
        let m = get("monitor");
        on_monitor = match monitor_arg(&v, &m) {
            Picked::Nil => None,
            Picked::Found(m) => Some(Some(m)),
            Picked::Missing => Some(None),
            Picked::Wrong => {
                error(lua, "hl.get_windows: expected a monitor object or selector");
                Some(None)
            }
        };
        let w = get("workspace");
        on_workspace = match workspace_arg(&v, &w) {
            Picked::Nil => None,
            Picked::Found(w) => Some(Some(w)),
            Picked::Missing => Some(None),
            Picked::Wrong => {
                error(
                    lua,
                    "hl.get_windows: expected a workspace object or selector",
                );
                Some(None)
            }
        };
        let f = get("floating");
        if !f.is_nil() {
            floating = Some(truthy(&f));
        }
        let m = get("mapped");
        if !m.is_nil() {
            want_mapped = truthy(&m);
        }
        class = string_of(&get("class"));
        title = string_of(&get("title"));
        tag = string_of(&get("tag"));
    }
    let ids: Vec<WindowId> = v
        .windows
        .iter()
        .filter(|w| w.mapped == want_mapped)
        .filter(|w| on_monitor.is_none_or(|m| m.is_some() && w.monitor == m))
        .filter(|w| on_workspace.is_none_or(|ws| ws.is_some() && w.workspace == ws))
        .filter(|w| floating.is_none_or(|f| w.floating == f))
        .filter(|w| class.as_ref().is_none_or(|c| &w.class == c))
        .filter(|w| title.as_ref().is_none_or(|t| &w.title == t))
        // No window has a tag: only a negative one matches.
        .filter(|_| tag.as_ref().is_none_or(|t| t.starts_with("negative:")))
        .map(|w| w.id)
        .collect();
    windows(lua, ids)
}

fn hl_get_last_window(lua: &Lua, _: MultiValue) -> mlua::Result<Value> {
    let v = view(lua);
    let last = v
        .focus_order
        .iter()
        .copied()
        .filter(|&id| Some(id) != v.focused_window)
        .find(|&id| v.window(id).is_some_and(|w| w.mapped));
    match last {
        Some(id) => window(lua, id),
        None => Ok(Value::Nil),
    }
}

fn hl_get_urgent_window(_: &Lua, _: MultiValue) -> mlua::Result<Value> {
    // macOS windows have no urgent hint.
    Ok(Value::Nil)
}

fn hl_get_workspace(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    let v = view(lua);
    match (args.is_empty(), workspace_arg(&v, &first(&args))) {
        (false, Picked::Nil | Picked::Missing) => Ok(Value::Nil),
        (false, Picked::Found(ws)) => workspace(lua, ws),
        _ => {
            error(
                lua,
                "hl.get_workspace: expected a workspace object or selector",
            );
            Ok(Value::Nil)
        }
    }
}

fn hl_get_workspaces(lua: &Lua, _: MultiValue) -> mlua::Result<Value> {
    let v = view(lua);
    let t = lua.create_table()?;
    for (i, w) in v.workspaces.iter().enumerate() {
        t.raw_set(i + 1, workspace(lua, w.workspace)?)?;
    }
    Ok(Value::Table(t))
}

fn hl_get_workspace_windows(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    let v = view(lua);
    let ws = match workspace_arg(&v, &first(&args)) {
        Picked::Found(ws) => Some(ws),
        Picked::Nil | Picked::Missing => None,
        Picked::Wrong => {
            error(
                lua,
                "hl.get_workspace_windows: expected a workspace object or selector",
            );
            None
        }
    };
    windows(
        lua,
        mapped(&v)
            .filter(|w| ws.is_some() && w.workspace == ws)
            .map(|w| w.id),
    )
}

/// The focused display when there is no argument. `Err` (reported) for one of the wrong
/// kind.
fn monitor_or_focused(
    lua: &Lua,
    name: &str,
    v: &Snapshot,
    args: &MultiValue,
) -> Result<Option<Monitor>, ()> {
    match monitor_arg(v, &first(args)) {
        Picked::Nil => Ok(focused(v)),
        Picked::Found(m) => Ok(Some(m)),
        Picked::Missing => Ok(None),
        Picked::Wrong => {
            error(
                lua,
                format!("{name}: expected a monitor object or selector"),
            );
            Err(())
        }
    }
}

fn hl_get_active_workspace(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    let v = view(lua);
    let Ok(m) = monitor_or_focused(lua, "hl.get_active_workspace", &v, &args) else {
        return Ok(Value::Nil);
    };
    match m.and_then(|m| v.monitor(m)).and_then(|i| i.shown) {
        Some(n) => workspace(lua, Workspace::numbered(n)),
        None => Ok(Value::Nil),
    }
}

fn hl_get_active_special_workspace(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    let v = view(lua);
    let Ok(m) = monitor_or_focused(lua, "hl.get_active_special_workspace", &v, &args) else {
        return Ok(Value::Nil);
    };
    match m.and_then(|m| v.monitor(m)).and_then(|i| i.special) {
        Some(s) => workspace(lua, Workspace::special(s)),
        None => Ok(Value::Nil),
    }
}

fn hl_get_last_workspace(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    let v = view(lua);
    let on = match monitor_arg(&v, &first(&args)) {
        Picked::Nil => None,
        Picked::Found(m) => Some(m),
        Picked::Missing => return Ok(Value::Nil),
        Picked::Wrong => {
            error(
                lua,
                "hl.get_last_workspace: expected a monitor object or selector",
            );
            return Ok(Value::Nil);
        }
    };
    match last_workspace(&v, on).filter(|&ws| v.workspace(ws).is_some()) {
        Some(ws) => workspace(lua, ws),
        None => Ok(Value::Nil),
    }
}

fn hl_get_monitor(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    let v = view(lua);
    match (args.is_empty(), monitor_arg(&v, &first(&args))) {
        (false, Picked::Nil | Picked::Missing) => Ok(Value::Nil),
        (false, Picked::Found(m)) => monitor(lua, m),
        _ => {
            error(lua, "hl.get_monitor: expected a monitor object or selector");
            Ok(Value::Nil)
        }
    }
}

fn hl_get_monitors(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    match first(&args) {
        Value::Nil => {}
        Value::Table(t) => match t.raw_get::<Value>("all")? {
            Value::Nil | Value::Boolean(_) => {}
            other => {
                error(
                    lua,
                    format!(
                        "hl.get_monitors: 'all' must be a boolean, got {}",
                        type_name(&other)
                    ),
                );
                return Ok(Value::Nil);
            }
        },
        other => {
            error(
                lua,
                format!(
                    "hl.get_monitors: expected a table of options, got {}",
                    type_name(&other)
                ),
            );
            return Ok(Value::Nil);
        }
    }
    // Displays that mirror another are not listed by macOS as displays of their own.
    let v = view(lua);
    let t = lua.create_table()?;
    for (i, m) in v.monitors.iter().enumerate() {
        t.raw_set(i + 1, monitor(lua, m.display.monitor)?)?;
    }
    Ok(Value::Table(t))
}

fn hl_get_active_monitor(lua: &Lua, _: MultiValue) -> mlua::Result<Value> {
    let v = view(lua);
    match focused(&v).filter(|&m| v.monitor(m).is_some()) {
        Some(m) => monitor(lua, m),
        None => Ok(Value::Nil),
    }
}

fn monitor_at(lua: &Lua, at: Point) -> mlua::Result<Value> {
    let v = view(lua);
    match monitor_near(&v.displays_in_order(), at) {
        Some(m) => monitor(lua, m),
        None => Ok(Value::Nil),
    }
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Integer(i) => Some(*i as f64),
        Value::Number(n) => Some(*n),
        _ => None,
    }
}

fn hl_get_monitor_at(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    let at = match args.front() {
        Some(Value::Table(t)) => {
            let x = number(&t.raw_get::<Value>("x")?);
            let y = number(&t.raw_get::<Value>("y")?);
            match (x, y) {
                (Some(x), Some(y)) => Point { x, y },
                _ => {
                    error(
                        lua,
                        "hl.get_monitor_at: expected a table with numbers x and y",
                    );
                    return Ok(Value::Nil);
                }
            }
        }
        _ => {
            let x = args.front().and_then(number);
            let y = args.get(1).and_then(number);
            match (x, y) {
                (Some(x), Some(y)) => Point { x, y },
                _ => {
                    let got = args.front().map_or("no value", type_name);
                    return Err(mlua::Error::runtime(format!(
                        "bad argument #1 to 'get_monitor_at' (number expected, got {got})"
                    )));
                }
            }
        }
    };
    monitor_at(lua, at)
}

fn hl_get_monitor_at_cursor(lua: &Lua, _: MultiValue) -> mlua::Result<Value> {
    let host: std::rc::Rc<dyn Host> = st(lua).host.clone();
    match host.cursor() {
        Some(at) => monitor_at(lua, at),
        None => Ok(Value::Nil),
    }
}

fn hl_get_cursor_pos(lua: &Lua, _: MultiValue) -> mlua::Result<Value> {
    let host: std::rc::Rc<dyn Host> = st(lua).host.clone();
    match host.cursor() {
        Some(at) => point(lua, at.x, at.y),
        None => Ok(Value::Nil),
    }
}

/// `hl.get_layers` and `hl.get_devices`: macOS has neither layer surfaces nor
/// input devices to list, so nothing is found.
fn nothing_to_list(lua: &Lua, what: &'static str, args: &MultiValue) -> mlua::Result<Value> {
    notice(lua, NO_EFFECT, what);
    match first(args) {
        Value::Nil | Value::Table(_) => Ok(Value::Table(lua.create_table()?)),
        other if what == "hl.get_layers" => {
            error(
                lua,
                format!(
                    "hl.get_layers: expected a table of filters, got {}",
                    type_name(&other)
                ),
            );
            Ok(Value::Nil)
        }
        _ => Ok(Value::Table(lua.create_table()?)),
    }
}

type Query = fn(&Lua, MultiValue) -> mlua::Result<Value>;

pub(super) const QUERIES: [(&str, Query); 20] = [
    ("get_active_window", hl_get_active_window),
    ("get_window", hl_get_window),
    ("get_windows", hl_get_windows),
    ("get_last_window", hl_get_last_window),
    ("get_urgent_window", hl_get_urgent_window),
    ("get_workspace", hl_get_workspace),
    ("get_workspaces", hl_get_workspaces),
    ("get_workspace_windows", hl_get_workspace_windows),
    ("get_active_workspace", hl_get_active_workspace),
    (
        "get_active_special_workspace",
        hl_get_active_special_workspace,
    ),
    ("get_last_workspace", hl_get_last_workspace),
    ("get_monitor", hl_get_monitor),
    ("get_monitors", hl_get_monitors),
    ("get_active_monitor", hl_get_active_monitor),
    ("get_monitor_at", hl_get_monitor_at),
    ("get_monitor_at_cursor", hl_get_monitor_at_cursor),
    ("get_cursor_pos", hl_get_cursor_pos),
    ("get_layers", |lua, args| {
        nothing_to_list(lua, "hl.get_layers", &args)
    }),
    ("get_devices", |lua, args| {
        nothing_to_list(lua, "hl.get_devices", &args)
    }),
    ("get_loaded_plugins", |lua, _| {
        Ok(Value::Table(lua.create_table()?))
    }),
];
