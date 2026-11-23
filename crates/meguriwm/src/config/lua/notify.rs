//! `hl.notification.create` and `hl.notification.get`, and the `HL.Notification`
//! they return, as Hyprland 0.57.0 has them
//! (`src/config/lua/bindings/LuaBindingsNotification.cpp`,
//! `src/config/lua/objects/LuaNotification.cpp`).
//!
//! The notifications live in the [`Hud`] rather than in Lua, so a reload keeps them.
//! A handle is a weak reference: once its notification is gone it reads as `nil`
//! and its setters do nothing. A handle that paused its notification gives the hold
//! back when it is collected (after a reload too).

use super::{error, field, st, string_of};
use crate::config::value::parse_color;
use crate::decor::hud::{self, Hud, Spec};
use mlua::{Lua, MetaMethod, MultiValue, Table, UserData, UserDataMethods, Value};
use std::{
    cell::Cell,
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) fn install(lua: &Lua, hl: &Table) -> mlua::Result<()> {
    let t = lua.create_table()?;
    t.raw_set("create", lua.create_function(create)?)?;
    t.raw_set("get", lua.create_function(get)?)?;
    hl.raw_set("notification", t)
}

fn hud(lua: &Lua) -> Arc<Hud> {
    st(lua).hud.clone()
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Integer(i) => Some(*i as f64),
        Value::Number(n) => Some(*n),
        // `lua_isnumber` takes a numeric string.
        Value::String(s) => s.to_str().ok()?.trim().parse().ok(),
        _ => None,
    }
}

/// 0 to 6 (a numeric string too, and a fraction cut off, as `lua_isnumber` and
/// the `int` Hyprland takes it as), or a name in any case.
fn icon_of(v: &Value) -> Result<u8, String> {
    if let Value::String(s) = v {
        let name = s.to_string_lossy();
        if let Some(i) = hud::icon_named(&name) {
            return Ok(i);
        }
        if number(v).is_none() {
            return Err(format!("unknown icon \"{name}\""));
        }
    }
    match number(v) {
        Some(n) if n.is_finite() && (0.0..=6.0).contains(&n.trunc()) => Ok(n.trunc() as u8),
        Some(n) => Err(format!("icon {n} is not one of 0 to 6")),
        None => Err("icon must be a number or a name".into()),
    }
}

/// `0xAARRGGBB` as a number, or a colour string as `parseColor` reads it.
fn color_of(v: &Value) -> Result<u32, String> {
    match v {
        Value::String(s) => {
            let text = s.to_string_lossy();
            parse_color(text.trim()).ok_or_else(|| format!("\"{text}\" is not a colour"))
        }
        Value::Integer(i) => u32::try_from(*i).map_err(|_| format!("{i} is not a colour")),
        Value::Number(n) if n.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(n) => {
            Ok(*n as u32)
        }
        Value::Number(n) => Err(format!("{n} is not a colour")),
        other => Err(format!(
            "color must be a number or a string, got {}",
            other.type_name()
        )),
    }
}

/// The longest timeout kept: any longer is as good as never, and an `Instant` or a
/// dispatch time it is added to could overflow.
const MAX_TIMEOUT: Duration = Duration::from_secs(100 * 365 * 86_400);

/// `ms` 0 or more and finite; any longer than [`MAX_TIMEOUT`] is that.
fn millis(ms: f64) -> Duration {
    Duration::try_from_secs_f64(ms / 1000.0).map_or(MAX_TIMEOUT, |d| d.min(MAX_TIMEOUT))
}

fn create(lua: &Lua, args: MultiValue) -> mlua::Result<Value> {
    const WHAT: &str = "hl.notification.create";
    let Some(Value::Table(t)) = args.front() else {
        error(lua, format!("{WHAT}: argument must be a table"));
        return Ok(Value::Nil);
    };
    // Hyprland reports a missing text and makes the notification anyway.
    let text = string_of(&field(t, "text")).unwrap_or_else(|| {
        error(lua, format!("{WHAT}: 'text' is required"));
        String::new()
    });
    let timeout = ["duration", "timeout", "time"]
        .iter()
        .find_map(|k| number(&field(t, k)));
    let timeout = match timeout {
        Some(ms) if ms >= 0.0 && ms.is_finite() => millis(ms),
        Some(ms) => {
            error(lua, format!("{WHAT}: timeout must be 0 or more, got {ms}"));
            return Ok(Value::Nil);
        }
        None => {
            error(
                lua,
                format!("{WHAT}: 'duration' (or 'timeout' or 'time') is required, in ms"),
            );
            return Ok(Value::Nil);
        }
    };
    let icon = match field(t, "icon") {
        Value::Nil => hud::NO_ICON,
        v => match icon_of(&v) {
            Ok(i) => i,
            Err(e) => {
                error(lua, format!("{WHAT}: {e}"));
                return Ok(Value::Nil);
            }
        },
    };
    let color = match field(t, "color") {
        Value::Nil => 0,
        v => match color_of(&v) {
            Ok(c) => c,
            Err(e) => {
                error(lua, format!("{WHAT}: {e}"));
                return Ok(Value::Nil);
            }
        },
    };
    let font_size = match field(t, "font_size") {
        Value::Nil => hud::FONT_SIZE,
        v => match number(&v) {
            Some(n) if n > 0.0 && n.is_finite() => n,
            _ => {
                error(lua, format!("{WHAT}: font_size must be a number above 0"));
                return Ok(Value::Nil);
            }
        },
    };
    let hud = hud(lua);
    let id = hud.stack().create(
        Spec {
            text,
            timeout,
            icon,
            color,
            font_size,
        },
        Instant::now(),
    );
    hud.changed();
    Ok(Value::UserData(
        lua.create_userdata(NotificationUd::new(id, hud))?,
    ))
}

/// Those showing, oldest first.
fn get(lua: &Lua, _: MultiValue) -> mlua::Result<Vec<Value>> {
    let hud = hud(lua);
    let ids: Vec<u64> = hud.stack().live(Instant::now()).map(|n| n.id).collect();
    ids.into_iter()
        .map(|id| {
            Ok(Value::UserData(
                lua.create_userdata(NotificationUd::new(id, hud.clone()))?,
            ))
        })
        .collect()
}

pub(super) struct NotificationUd {
    id: u64,
    hud: Arc<Hud>,
    /// Whether this handle holds its notification (`pause`).
    holds: Cell<bool>,
}

impl NotificationUd {
    fn new(id: u64, hud: Arc<Hud>) -> Self {
        Self {
            id,
            hud,
            holds: Cell::new(false),
        }
    }

    fn alive(&self) -> bool {
        self.hud.stack().alive(self.id, Instant::now())
    }

    /// The id while it shows: any two gone are equal, as Hyprland compares `lock()`.
    fn live_id(&self) -> Option<u64> {
        self.alive().then_some(self.id)
    }

    fn read<R>(&self, f: impl FnOnce(&hud::Note, Instant) -> R) -> Option<R> {
        let now = Instant::now();
        self.hud.stack().get(self.id, now).map(|n| f(n, now))
    }

    fn write(&self, f: impl FnOnce(&mut hud::Note)) {
        if self.hud.stack().update(self.id, Instant::now(), f) {
            self.hud.changed();
        }
    }

    fn pause(&self) {
        if !self.holds.get() && self.hud.stack().lock(self.id, Instant::now()) {
            self.holds.set(true);
            self.hud.changed();
        }
    }

    fn resume(&self) {
        if self.holds.replace(false) {
            self.hud.stack().unlock(self.id, Instant::now());
            self.hud.changed();
        }
    }
}

impl Drop for NotificationUd {
    fn drop(&mut self) {
        self.resume();
    }
}

fn bad(arg: &str, method: &str, expected: &str, got: &Value) -> mlua::Error {
    mlua::Error::runtime(format!(
        "bad argument {arg} to '{method}' ({expected} expected, got {})",
        got.type_name()
    ))
}

fn ms_of(v: Option<Duration>) -> Option<f64> {
    v.map(|d| d.as_secs_f64() * 1000.0)
}

impl UserData for NotificationUd {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("pause", |_, this, ()| {
            this.pause();
            Ok(())
        });
        m.add_method("resume", |_, this, ()| {
            this.resume();
            Ok(())
        });
        m.add_method("set_paused", |_, this, v: Value| {
            match v {
                Value::Boolean(true) => this.pause(),
                Value::Boolean(false) => this.resume(),
                other => return Err(bad("#1", "set_paused", "boolean", &other)),
            }
            Ok(())
        });
        m.add_method("is_paused", |_, this, ()| Ok(this.read(|n, _| n.paused())));
        m.add_method("set_text", |_, this, v: Value| {
            // As `luaL_checkstring`: a number is taken as its string.
            let Some(text) = string_of(&v) else {
                return Err(bad("#1", "set_text", "string", &v));
            };
            this.write(|n| n.text = text);
            Ok(())
        });
        m.add_method("set_timeout", |lua, this, v: Value| {
            let Some(ms) = number(&v) else {
                return Err(bad("#1", "set_timeout", "number", &v));
            };
            if !(ms >= 0.0 && ms.is_finite()) {
                error(
                    lua,
                    "HL.Notification:set_timeout: timeout must be 0 or more",
                );
                return Ok(());
            }
            if this
                .hud
                .stack()
                .set_timeout(this.id, millis(ms), Instant::now())
            {
                this.hud.changed();
            }
            Ok(())
        });
        // 0 is transparent black here, not the icon's colour.
        m.add_method("set_color", |lua, this, v: Value| {
            match color_of(&v) {
                Ok(c) => this.write(|n| n.color = c),
                Err(e) => error(lua, format!("HL.Notification:set_color: {e}")),
            }
            Ok(())
        });
        m.add_method("set_icon", |lua, this, v: Value| {
            match icon_of(&v) {
                Ok(i) => this.write(|n| n.icon = i),
                Err(e) => error(lua, format!("HL.Notification:set_icon: {e}")),
            }
            Ok(())
        });
        m.add_method("set_font_size", |lua, this, v: Value| {
            let Some(size) = number(&v) else {
                return Err(bad("#1", "set_font_size", "number", &v));
            };
            if size > 0.0 && size.is_finite() {
                this.write(|n| n.font_size = size);
            } else {
                error(
                    lua,
                    "HL.Notification:set_font_size: font size must be above 0",
                );
            }
            Ok(())
        });
        m.add_method("dismiss", |_, this, ()| {
            if this.hud.stack().dismiss(this.id) {
                this.hud.changed();
            }
            Ok(())
        });
        m.add_method("get_text", |_, this, ()| {
            Ok(this.read(|n, _| n.text.clone()))
        });
        m.add_method("get_timeout", |_, this, ()| {
            Ok(ms_of(this.read(|n, _| n.timeout)))
        });
        m.add_method("get_color", |_, this, ()| {
            Ok(this.read(|n, _| i64::from(n.color)))
        });
        m.add_method("get_icon", |_, this, ()| {
            Ok(this.read(|n, _| i64::from(n.icon)))
        });
        m.add_method("get_font_size", |_, this, ()| {
            Ok(this.read(|n, _| n.font_size))
        });
        m.add_method("get_elapsed", |_, this, ()| {
            Ok(ms_of(this.read(|n, now| n.elapsed(now))))
        });
        m.add_method("get_elapsed_since_creation", |_, this, ()| {
            Ok(ms_of(this.read(|n, now| n.since_creation(now))))
        });
        m.add_method("is_alive", |_, this, ()| Ok(this.alive()));
        m.add_meta_method(MetaMethod::Eq, |_, this, other: Value| {
            let Value::UserData(u) = &other else {
                return Ok(false);
            };
            Ok(u.borrow::<NotificationUd>()
                .is_ok_and(|o| o.live_id() == this.live_id()))
        });
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(match this.live_id() {
                Some(id) => format!("HL.Notification({id})"),
                None => "HL.Notification(expired)".to_owned(),
            })
        });
    }
}
