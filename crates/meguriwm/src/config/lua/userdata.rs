//! The userdata `hl` hands out: dispatchers, handles of binds, rules, subscriptions and timers.

use super::*;

#[derive(Clone)]
pub(super) struct DspUd {
    pub(super) dsp: Dsp,
    /// The factory's name without its namespace, as Hyprland shows it.
    pub(super) name: &'static str,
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

pub(super) struct KeybindUd(pub(super) usize);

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

pub(super) struct WorkspaceRuleUd(pub(super) usize);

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

pub(super) struct WindowRuleUd(pub(super) usize);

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

pub(super) struct SubUd(pub(super) usize);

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

pub(super) struct TimerUd(pub(super) usize);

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

pub(super) struct Inert(pub(super) &'static str);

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
