//! `dispatch` (§5.2): the v1 dispatchers, their arguments checked here so that
//! nothing invalid reaches the core.
//!
//! Selectors are parsed with the core's own [`WorkspaceRef::parse`] and
//! [`MonitorRef::parse`], but text from a client is never interned as is:
//! monitor names resolve to a display the core reported first, and the number
//! of new special workspace names a client can introduce is capped (§7.2-4).

use std::collections::HashSet;

use meguri_core::{
    Command, Direction, FiniteF64, GroupCommand, Label, LayoutCommand, LayoutMsgError, MonitorRef,
    ScrollingCommand, Special, Toggle, UnsupportedLayoutMsg, WindowId, WorkspaceParse,
    WorkspaceRef,
};
use meguri_ipc::{DispatchRequest, ErrorCode};
use serde_json::{Map, Value};

/// New special workspace names clients may introduce, over the process's life.
pub const MAX_SPECIAL_NAMES: usize = 64;
/// Longest `notify` text, in bytes.
pub const MAX_NOTIFY_TEXT: usize = 4096;
/// Longest `submap` name, in bytes.
pub const MAX_SUBMAP_NAME: usize = 256;
/// Longest `layout` message, in bytes.
pub const MAX_LAYOUT_MSG: usize = 256;
/// Longest monitor selector, in bytes.
const MAX_MONITOR_TEXT: usize = 256;
/// Longest `notify` duration: a notification that outlives this is a mistake.
pub const MAX_NOTIFY_DURATION_MS: u64 = 60_000;

pub type Failure = (ErrorCode, String);

fn invalid(message: impl Into<String>) -> Failure {
    (ErrorCode::InvalidArgs, message.into())
}

/// Where a dispatcher goes.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Core {
        command: Command,
        subject: Option<WindowId>,
    },
    Submap(String),
    Reload,
    Notify {
        text: String,
        color: Option<u32>,
        duration_ms: Option<u64>,
        icon: Option<i32>,
    },
}

/// A display the core reported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownMonitor {
    pub uuid: String,
    pub name: String,
}

/// What resolving selectors needs to know.
pub struct Context<'a> {
    pub monitors: &'a [KnownMonitor],
    /// Special workspace names already interned (the core's, and the ones
    /// clients introduced); grows up to [`MAX_SPECIAL_NAMES`] new ones.
    pub specials: &'a mut SpecialNames,
}

#[derive(Default)]
pub struct SpecialNames {
    known: HashSet<String>,
    introduced: usize,
}

impl SpecialNames {
    /// Names the core already has: free to use.
    pub fn learn(&mut self, name: &str) {
        self.known.insert(name.to_owned());
    }

    fn admit(&mut self, name: &str) -> Result<(), Failure> {
        if name.len() > WorkspaceRef::MAX_SPECIAL_NAME {
            return Err(invalid(format!(
                "special workspace name longer than {} bytes",
                WorkspaceRef::MAX_SPECIAL_NAME
            )));
        }
        if name == Special::DEFAULT || self.known.contains(name) {
            return Ok(());
        }
        if self.introduced >= MAX_SPECIAL_NAMES {
            return Err((
                ErrorCode::Unavailable,
                format!("no more than {MAX_SPECIAL_NAMES} new special workspace names"),
            ));
        }
        self.introduced += 1;
        self.known.insert(name.to_owned());
        Ok(())
    }
}

pub fn parse(req: &DispatchRequest, cx: &mut Context<'_>) -> Result<Action, Failure> {
    let empty = Map::new();
    let args = match &req.args {
        Value::Object(map) => map,
        Value::Null => &empty,
        _ => return Err(invalid("`args` must be an object")),
    };
    let a = Args(args);
    let core = |command| {
        Ok(Action::Core {
            command,
            subject: None,
        })
    };
    let group = |cmd| {
        Ok(Action::Core {
            command: Command::Group(cmd),
            subject: a.window_id("id")?,
        })
    };
    match req.name.as_str() {
        "focus" => {
            let given: Vec<_> = ["direction", "workspace", "monitor"]
                .into_iter()
                .filter(|k| a.has(k))
                .collect();
            match given.as_slice() {
                ["direction"] => core(Command::Focus(a.direction()?)),
                ["workspace"] => {
                    let ws = workspace(a.get("workspace"), cx)?;
                    if a.bool("on_current_monitor", false)? {
                        core(Command::WorkspaceHere(ws))
                    } else {
                        core(Command::Workspace(ws))
                    }
                }
                ["monitor"] => core(Command::FocusMonitor(monitor(a.get("monitor"), cx)?)),
                _ => Err(invalid(
                    "focus takes exactly one of `direction`, `workspace`, `monitor`",
                )),
            }
        }
        "window.focus_id" => {
            let id = a
                .window_id("id")?
                .ok_or_else(|| invalid("`id` is required"))?;
            core(Command::FocusWindow(id))
        }
        "window.move" => {
            let subject = a.window_id("id")?;
            let given: Vec<_> = [
                "direction",
                "workspace",
                "monitor",
                "into_group",
                "into_or_create_group",
                "out_of_group",
            ]
            .into_iter()
            .filter(|k| a.has(k))
            .collect();
            let command = match given.as_slice() {
                ["direction"] if a.bool("group_aware", false)? => {
                    Command::Group(GroupCommand::MoveOrGroup(a.direction()?))
                }
                ["direction"] => Command::Move(a.direction()?),
                ["into_group"] => Command::Group(GroupCommand::MoveInto(direction_of(
                    a.get("into_group"),
                    "into_group",
                )?)),
                ["into_or_create_group"] => Command::Group(GroupCommand::MoveIntoOrCreate(
                    direction_of(a.get("into_or_create_group"), "into_or_create_group")?,
                )),
                ["out_of_group"] => {
                    Command::Group(GroupCommand::MoveOut(match a.get("out_of_group") {
                        Value::Bool(true) => None,
                        v => Some(direction_of(v, "out_of_group").map_err(|_| {
                            invalid("`out_of_group` must be true or left, right, up or down")
                        })?),
                    }))
                }
                ["workspace"] => Command::MoveToWorkspace {
                    to: workspace(a.get("workspace"), cx)?,
                    follow: a.bool("follow", true)?,
                },
                ["monitor"] => Command::MoveToMonitor {
                    to: monitor(a.get("monitor"), cx)?,
                    follow: a.bool("follow", true)?,
                },
                _ => {
                    return Err(invalid(
                        "window.move takes exactly one of `direction`, `workspace`, `monitor`, \
                         `into_group`, `into_or_create_group`, `out_of_group`",
                    ));
                }
            };
            Ok(Action::Core { command, subject })
        }
        "window.swap" => Ok(Action::Core {
            command: Command::Swap(a.direction()?),
            subject: a.window_id("id")?,
        }),
        "window.float" => Ok(Action::Core {
            command: Command::Float(a.toggle()?),
            subject: a.window_id("id")?,
        }),
        "window.pin" => Ok(Action::Core {
            command: Command::Pin(a.toggle()?),
            subject: a.window_id("id")?,
        }),
        "window.resize" => {
            let px = |k: &str| -> Result<i32, Failure> {
                let v = a
                    .get(k)
                    .as_f64()
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| invalid(format!("`{k}` must be a finite number")))?;
                let v = v.round();
                if v.abs() > 100_000.0 {
                    return Err(invalid(format!("`{k}` is out of range")));
                }
                Ok(v as i32)
            };
            let (x, y) = (px("x")?, px("y")?);
            if !a.bool("relative", false)? {
                return Err((
                    ErrorCode::Unavailable,
                    "window.resize supports only `relative: true`".into(),
                ));
            }
            Ok(Action::Core {
                command: Command::Resize { x, y },
                subject: a.window_id("id")?,
            })
        }
        "group.toggle" => group(GroupCommand::Toggle),
        "group.next" => group(GroupCommand::Next),
        "group.prev" => group(GroupCommand::Prev),
        "group.active" => {
            let index = a
                .opt_int("index")?
                .ok_or_else(|| invalid("`index` is required"))?;
            group(GroupCommand::Active(index))
        }
        "group.move_window" => group(GroupCommand::MoveWindow {
            forward: a.bool("forward", true)?,
        }),
        "group.lock" => group(GroupCommand::Lock {
            all: a.bool("all", false)?,
            toggle: a.group_toggle()?,
        }),
        "group.lock_active" => group(GroupCommand::Lock {
            all: false,
            toggle: a.group_toggle()?,
        }),
        "window.deny_from_group" => group(GroupCommand::DenyFromGroup(a.group_toggle()?)),
        "workspace.move" => {
            if !a.has("monitor") {
                return Err(invalid("`monitor` is required"));
            }
            let workspace = match a.has("workspace") {
                true => Some(workspace(a.get("workspace"), cx)?),
                false => None,
            };
            core(Command::MoveWorkspace {
                workspace,
                to: monitor(a.get("monitor"), cx)?,
            })
        }
        "workspace.swap_monitors" => {
            for k in ["monitor1", "monitor2"] {
                if !a.has(k) {
                    return Err(invalid(format!("`{k}` is required")));
                }
            }
            core(Command::SwapMonitors(
                monitor(a.get("monitor1"), cx)?,
                monitor(a.get("monitor2"), cx)?,
            ))
        }
        "workspace.toggle_special" => {
            let name = match a.get("name") {
                Value::Null => Special::DEFAULT.to_owned(),
                Value::String(s) if s.trim().is_empty() => Special::DEFAULT.to_owned(),
                Value::String(s) => s.trim().to_owned(),
                _ => return Err(invalid("`name` must be a string")),
            };
            cx.specials.admit(&name)?;
            core(Command::ToggleSpecial(Special::named(&name)))
        }
        "submap" => {
            let name = a
                .get("name")
                .as_str()
                .ok_or_else(|| invalid("`name` must be a string"))?;
            if name.len() > MAX_SUBMAP_NAME {
                return Err(invalid(format!(
                    "submap name longer than {MAX_SUBMAP_NAME} bytes"
                )));
            }
            let name = if name == "reset" { "" } else { name };
            Ok(Action::Submap(name.to_owned()))
        }
        "layout" => {
            let msg = a
                .get("msg")
                .as_str()
                .ok_or_else(|| invalid("`msg` must be a string"))?;
            if msg.len() > MAX_LAYOUT_MSG {
                return Err(invalid(format!(
                    "layout msg longer than {MAX_LAYOUT_MSG} bytes"
                )));
            }
            // The selectors of a scrolling message go the way of the others, so that
            // no name from a client is interned before it is checked.
            let words: Vec<&str> = msg.split_whitespace().collect();
            let text = |s: &str| Value::String(s.to_owned());
            let (to_workspace, to_monitor) = match words.as_slice() {
                ["movecoltoworkspace", ws, ..] => (Some(workspace(&text(ws), cx)?), None),
                ["movecoltomonitor", m, ..] => (None, Some(monitor(&text(m), cx)?)),
                _ => (None, None),
            };
            let cmd = LayoutCommand::parse(msg).map_err(|e| match e {
                LayoutMsgError::Invalid(e) => invalid(e),
                LayoutMsgError::Unsupported(UnsupportedLayoutMsg::WindowSelector) => (
                    ErrorCode::Unavailable,
                    "window selectors are not supported; pass `id` instead".into(),
                ),
                LayoutMsgError::Unsupported(UnsupportedLayoutMsg::OtherLayout) => (
                    ErrorCode::Unavailable,
                    "only dwindle and scrolling layout messages are supported".into(),
                ),
            })?;
            let cmd = match cmd {
                LayoutCommand::Scrolling(ScrollingCommand::MoveColToWorkspace { to, follow }) => {
                    LayoutCommand::Scrolling(ScrollingCommand::MoveColToWorkspace {
                        to: to_workspace.unwrap_or(to),
                        follow,
                    })
                }
                LayoutCommand::Scrolling(ScrollingCommand::MoveColToMonitor { to, follow }) => {
                    LayoutCommand::Scrolling(ScrollingCommand::MoveColToMonitor {
                        to: to_monitor.unwrap_or(to),
                        follow,
                    })
                }
                cmd => cmd,
            };
            Ok(Action::Core {
                command: Command::Layout(cmd),
                subject: a.window_id("id")?,
            })
        }
        "set_scrolling_offset" => {
            let offset = a
                .get("offset")
                .as_f64()
                .and_then(FiniteF64::new)
                .ok_or_else(|| invalid("`offset` must be a finite number"))?;
            core(Command::SetScrollingOffset(offset))
        }
        "reload_config" => Ok(Action::Reload),
        "notify" => {
            let text = a
                .get("text")
                .as_str()
                .ok_or_else(|| invalid("`text` must be a string"))?;
            if text.len() > MAX_NOTIFY_TEXT {
                return Err(invalid(format!(
                    "`text` longer than {MAX_NOTIFY_TEXT} bytes"
                )));
            }
            let duration_ms: Option<u64> = a.opt_int("duration_ms")?;
            if duration_ms.is_some_and(|d| d > MAX_NOTIFY_DURATION_MS) {
                return Err(invalid(format!(
                    "`duration_ms` longer than {MAX_NOTIFY_DURATION_MS}"
                )));
            }
            Ok(Action::Notify {
                text: text.to_owned(),
                color: a.opt_int("color")?,
                duration_ms,
                icon: a.opt_int("icon")?,
            })
        }
        other => Err(invalid(format!("unknown dispatcher {other:?}"))),
    }
}

struct Args<'a>(&'a Map<String, Value>);

impl Args<'_> {
    fn get(&self, k: &str) -> &Value {
        self.0.get(k).unwrap_or(&Value::Null)
    }

    fn has(&self, k: &str) -> bool {
        !self.get(k).is_null()
    }

    fn bool(&self, k: &str, default: bool) -> Result<bool, Failure> {
        match self.get(k) {
            Value::Null => Ok(default),
            Value::Bool(b) => Ok(*b),
            _ => Err(invalid(format!("`{k}` must be a boolean"))),
        }
    }

    fn direction(&self) -> Result<Direction, Failure> {
        direction_of(self.get("direction"), "direction")
    }

    /// As [`Args::toggle`], with the words of `lockgroups` and
    /// `denywindowfromgroup`: `lock` / `set` and `unlock` / `unset`.
    fn group_toggle(&self) -> Result<Toggle, Failure> {
        match self.get("action") {
            Value::String(s) if matches!(s.as_str(), "lock" | "set") => Ok(Toggle::On),
            Value::String(s) if matches!(s.as_str(), "unlock" | "unset") => Ok(Toggle::Off),
            _ => self.toggle().map_err(|_| {
                invalid("`action` must be toggle, on (lock, set) or off (unlock, unset)")
            }),
        }
    }

    fn toggle(&self) -> Result<Toggle, Failure> {
        match self.get("action") {
            Value::Null => Ok(Toggle::Toggle),
            Value::String(s) => match s.as_str() {
                "toggle" => Ok(Toggle::Toggle),
                "on" | "enable" => Ok(Toggle::On),
                "off" | "disable" => Ok(Toggle::Off),
                _ => Err(invalid("`action` must be toggle, on or off")),
            },
            _ => Err(invalid("`action` must be a string")),
        }
    }

    fn window_id(&self, k: &str) -> Result<Option<WindowId>, Failure> {
        match self.get(k) {
            Value::Null => Ok(None),
            v => v
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .map(|n| Some(WindowId(n)))
                .ok_or_else(|| invalid(format!("`{k}` must be a window id"))),
        }
    }

    fn opt_int<T: TryFrom<i64>>(&self, k: &str) -> Result<Option<T>, Failure> {
        match self.get(k) {
            Value::Null => Ok(None),
            v => v
                .as_i64()
                .and_then(|n| T::try_from(n).ok())
                .map(Some)
                .ok_or_else(|| invalid(format!("`{k}` is not a valid integer"))),
        }
    }
}

fn direction_of(v: &Value, k: &str) -> Result<Direction, Failure> {
    match v.as_str() {
        Some("left" | "l") => Ok(Direction::Left),
        Some("right" | "r") => Ok(Direction::Right),
        Some("up" | "u" | "t") => Ok(Direction::Up),
        Some("down" | "d" | "b") => Ok(Direction::Down),
        _ => Err(invalid(format!("`{k}` must be left, right, up or down"))),
    }
}

/// A workspace selector: a string (`"2"`, `"+1"`, `"r~1"`, `"special:term"`, …)
/// or a number.
fn workspace(v: &Value, cx: &mut Context<'_>) -> Result<WorkspaceRef, Failure> {
    let parsed = match v {
        Value::Number(n) => match n.as_i64() {
            Some(n) => WorkspaceRef::number(n),
            None => return Err(invalid("invalid workspace")),
        },
        Value::String(s) => {
            let s = s.trim();
            if let Some(name) = s.strip_prefix("special:")
                && !name.is_empty()
            {
                cx.specials.admit(name)?;
            }
            WorkspaceRef::parse(s)
        }
        _ => return Err(invalid("`workspace` must be a string")),
    };
    match parsed {
        WorkspaceParse::Ok(ws) => Ok(ws),
        WorkspaceParse::Unsupported => Err((
            ErrorCode::Unavailable,
            "workspace selectors other than 1 to 10, +N, -N, r+N, r-N, r~N, special and \
             special:<name> are not supported"
                .into(),
        )),
        WorkspaceParse::Invalid(msg) => Err(invalid(msg)),
    }
}

/// A monitor selector. Anything naming a display (a UUID, a name, `desc:`) must
/// name one the core reported, and is handed on as that display's UUID.
fn monitor(v: &Value, cx: &Context<'_>) -> Result<MonitorRef, Failure> {
    let text = match v {
        Value::Number(n) => {
            return n
                .as_u64()
                .and_then(|n| u8::try_from(n).ok())
                .map(MonitorRef::Index)
                .ok_or_else(|| invalid("invalid monitor index"));
        }
        Value::String(s) => s.trim(),
        _ => return Err(invalid("`monitor` must be a string or an index")),
    };
    if text.is_empty() || text.len() > MAX_MONITOR_TEXT {
        return Err(invalid("invalid monitor selector"));
    }
    let named = |found: Option<&KnownMonitor>| {
        found
            .map(|m| MonitorRef::Named(Label::new(&m.uuid)))
            .ok_or_else(|| (ErrorCode::NotFound, format!("no monitor {text:?}")))
    };
    if let Some(prefix) = text.strip_prefix("desc:") {
        let prefix = prefix.trim();
        if prefix.is_empty() {
            return Err(invalid("`desc:` needs a description"));
        }
        return named(cx.monitors.iter().find(|m| m.name.starts_with(prefix)));
    }
    let interned_free = matches!(text, "current" | "l" | "r" | "u" | "t" | "d" | "b")
        || text.starts_with(['+', '-'])
        || text.bytes().all(|b| b.is_ascii_digit());
    if interned_free {
        return MonitorRef::parse(text).ok_or_else(|| invalid("invalid monitor selector"));
    }
    named(
        cx.monitors
            .iter()
            .find(|m| m.uuid.eq_ignore_ascii_case(text))
            .or_else(|| cx.monitors.iter().find(|m| m.name == text)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(name: &str, args: Value) -> Result<Action, Failure> {
        let monitors = [KnownMonitor {
            uuid: "DISPATCH-TEST-UUID".into(),
            name: "Studio Display".into(),
        }];
        let mut specials = SpecialNames::default();
        let mut cx = Context {
            monitors: &monitors,
            specials: &mut specials,
        };
        parse(
            &DispatchRequest {
                name: name.into(),
                args,
                wait: false,
            },
            &mut cx,
        )
    }

    fn command(name: &str, args: Value) -> Command {
        match run(name, args) {
            Ok(Action::Core { command, .. }) => command,
            other => panic!("{other:?}"),
        }
    }

    fn code(name: &str, args: Value) -> ErrorCode {
        run(name, args).unwrap_err().0
    }

    #[test]
    fn focus_variants() {
        assert_eq!(
            command("focus", json!({"direction": "l"})),
            Command::Focus(Direction::Left)
        );
        assert_eq!(
            command("focus", json!({"workspace": "2"})),
            Command::Workspace(WorkspaceRef::Number(2))
        );
        assert_eq!(
            command("focus", json!({"workspace": 3, "on_current_monitor": true})),
            Command::WorkspaceHere(WorkspaceRef::Number(3))
        );
        assert_eq!(
            command("focus", json!({"monitor": "+1"})),
            Command::FocusMonitor(MonitorRef::Relative(1))
        );
        assert_eq!(
            command("focus", json!({"monitor": "dispatch-test-uuid"})),
            Command::FocusMonitor(MonitorRef::Named(Label::new("DISPATCH-TEST-UUID")))
        );
        assert_eq!(
            command("focus", json!({"monitor": "desc:Studio"})),
            Command::FocusMonitor(MonitorRef::Named(Label::new("DISPATCH-TEST-UUID")))
        );
        for empty in ["desc:", "desc:  "] {
            assert_eq!(
                code("focus", json!({"monitor": empty})),
                ErrorCode::InvalidArgs
            );
        }
        assert_eq!(
            code("focus", json!({"monitor": "nope"})),
            ErrorCode::NotFound
        );
        assert_eq!(
            code("focus", json!({"workspace": "0"})),
            ErrorCode::InvalidArgs
        );
        assert_eq!(
            code("focus", json!({"workspace": "11"})),
            ErrorCode::Unavailable
        );
        assert_eq!(
            code("focus", json!({"workspace": "name:x"})),
            ErrorCode::Unavailable
        );
        assert_eq!(
            code("focus", json!({"direction": "l", "monitor": 0})),
            ErrorCode::InvalidArgs
        );
        assert_eq!(code("focus", json!({})), ErrorCode::InvalidArgs);
        assert_eq!(code("focus", json!([1])), ErrorCode::InvalidArgs);
    }

    #[test]
    fn window_dispatchers_take_a_subject() {
        assert_eq!(
            run(
                "window.move",
                json!({"workspace": "4", "follow": false, "id": 7})
            ),
            Ok(Action::Core {
                command: Command::MoveToWorkspace {
                    to: WorkspaceRef::Number(4),
                    follow: false
                },
                subject: Some(WindowId(7)),
            })
        );
        assert_eq!(
            run("window.float", json!({"action": "on"})),
            Ok(Action::Core {
                command: Command::Float(Toggle::On),
                subject: None
            })
        );
        assert_eq!(
            command(
                "window.resize",
                json!({"x": 10.4, "y": -20, "relative": true})
            ),
            Command::Resize { x: 10, y: -20 }
        );
        assert_eq!(
            code("window.resize", json!({"x": 1, "y": 2})),
            ErrorCode::Unavailable
        );
        assert_eq!(
            code("window.pin", json!({"id": -1})),
            ErrorCode::InvalidArgs
        );
        assert_eq!(
            command("window.focus_id", json!({"id": 421})),
            Command::FocusWindow(WindowId(421))
        );
        assert_eq!(code("window.focus_id", json!({})), ErrorCode::InvalidArgs);
    }

    #[test]
    fn non_core_dispatchers() {
        assert_eq!(
            run("submap", json!({"name": "reset"})),
            Ok(Action::Submap(String::new()))
        );
        assert_eq!(run("reload_config", Value::Null), Ok(Action::Reload));
        assert_eq!(
            run(
                "notify",
                json!({"text": "hi", "color": 4278190335u32, "icon": 2})
            ),
            Ok(Action::Notify {
                text: "hi".into(),
                color: Some(4278190335),
                duration_ms: None,
                icon: Some(2),
            })
        );
        assert_eq!(code("notify", json!({})), ErrorCode::InvalidArgs);
        assert_eq!(
            code(
                "notify",
                json!({"text": "hi", "duration_ms": MAX_NOTIFY_DURATION_MS + 1})
            ),
            ErrorCode::InvalidArgs
        );
        assert!(
            run(
                "notify",
                json!({"text": "hi", "duration_ms": MAX_NOTIFY_DURATION_MS})
            )
            .is_ok()
        );
        assert_eq!(code("nope", json!({})), ErrorCode::InvalidArgs);
    }

    #[test]
    fn layout_takes_a_dwindle_message_and_a_subject() {
        use meguri_core::DwindleCommand as D;
        assert_eq!(
            run("layout", json!({"msg": "togglesplit"})),
            Ok(Action::Core {
                command: Command::Layout(LayoutCommand::Dwindle(D::ToggleSplit)),
                subject: None,
            })
        );
        assert_eq!(
            run("layout", json!({"msg": "preselect d", "id": 9})),
            Ok(Action::Core {
                command: Command::Layout(LayoutCommand::Dwindle(D::Preselect(Some(
                    Direction::Down
                )))),
                subject: Some(WindowId(9)),
            })
        );
        assert_eq!(
            command("layout", json!({"msg": "movetoroot active unstable"})),
            Command::Layout(LayoutCommand::Dwindle(D::MoveToRoot { unstable: true }))
        );
        let long = format!("togglesplit{}", " ".repeat(MAX_LAYOUT_MSG));
        assert_eq!(code("layout", json!({"msg": long})), ErrorCode::InvalidArgs);
        for args in [
            json!({}),
            json!({"msg": 1}),
            json!({"msg": "nope"}),
            json!({"msg": "preselect"}),
            json!({"msg": "rotatesplit abc"}),
            json!({"msg": "splitratio exact 1.2"}),
            json!({"msg": "togglesplit", "id": -1}),
        ] {
            assert_eq!(
                code("layout", args.clone()),
                ErrorCode::InvalidArgs,
                "{args}"
            );
        }
        for msg in ["swapwithmaster", "mfact 0.6", "movetoroot class:foo"] {
            assert_eq!(
                code("layout", json!({"msg": msg})),
                ErrorCode::Unavailable,
                "{msg}"
            );
        }
    }

    #[test]
    fn layout_takes_a_scrolling_message_and_its_selectors_are_checked() {
        use meguri_core::{ScrollMoveArg, ScrollingCommand as S, layout::ScrollFocusArg};
        let scrolling = |c| Command::Layout(LayoutCommand::Scrolling(c));
        assert_eq!(
            run("layout", json!({"msg": "move +col", "id": 4})),
            Ok(Action::Core {
                command: scrolling(S::Move(ScrollMoveArg::NextCol)),
                subject: Some(WindowId(4)),
            })
        );
        assert_eq!(
            command("layout", json!({"msg": "focus last"})),
            scrolling(S::Focus(ScrollFocusArg::Last))
        );
        assert_eq!(
            command("layout", json!({"msg": "move -0.5w"})),
            scrolling(S::Move(ScrollMoveArg::DeltaRatio(
                FiniteF64::new(-0.5).unwrap()
            )))
        );
        assert_eq!(
            command("layout", json!({"msg": "movecoltoworkspace 3 silent"})),
            scrolling(S::MoveColToWorkspace {
                to: WorkspaceRef::Number(3),
                follow: false,
            })
        );
        assert_eq!(
            command(
                "layout",
                json!({"msg": "movecoltomonitor dispatch-test-uuid"})
            ),
            scrolling(S::MoveColToMonitor {
                to: MonitorRef::Named(Label::new("DISPATCH-TEST-UUID")),
                follow: true,
            }),
            "a display is handed on as the UUID the core reported"
        );
        assert_eq!(
            code("layout", json!({"msg": "movecoltomonitor Nowhere"})),
            ErrorCode::NotFound
        );
        for msg in ["move", "focus", "colresize nope", "inhibit_scroll maybe"] {
            assert_eq!(
                code("layout", json!({"msg": msg})),
                ErrorCode::InvalidArgs,
                "{msg}"
            );
        }
    }

    #[test]
    fn set_scrolling_offset_takes_a_finite_number() {
        assert_eq!(
            command("set_scrolling_offset", json!({"offset": -120.5})),
            Command::SetScrollingOffset(FiniteF64::new(-120.5).unwrap())
        );
        assert_eq!(
            command("set_scrolling_offset", json!({"offset": 300})),
            Command::SetScrollingOffset(FiniteF64::new(300.0).unwrap())
        );
        for args in [
            json!({}),
            json!({"offset": "1"}),
            json!({"offset": null}),
            json!(5),
        ] {
            assert_eq!(
                code("set_scrolling_offset", args.clone()),
                ErrorCode::InvalidArgs,
                "{args}"
            );
        }
    }

    #[test]
    fn special_names_are_capped() {
        let mut specials = SpecialNames::default();
        specials.learn("known");
        for i in 0..MAX_SPECIAL_NAMES {
            specials.admit(&format!("cap-{i}")).unwrap();
        }
        assert_eq!(
            specials.admit("one-more").unwrap_err().0,
            ErrorCode::Unavailable
        );
        specials.admit("cap-0").unwrap();
        specials.admit("known").unwrap();
        specials.admit("special").unwrap();
        let long = "x".repeat(WorkspaceRef::MAX_SPECIAL_NAME + 1);
        assert_eq!(specials.admit(&long).unwrap_err().0, ErrorCode::InvalidArgs);
    }

    #[test]
    fn group_dispatchers() {
        use GroupCommand as G;
        let group = |g| Command::Group(g);
        for (name, args, expected) in [
            ("group.toggle", json!({}), group(G::Toggle)),
            ("group.next", Value::Null, group(G::Next)),
            ("group.prev", json!({}), group(G::Prev)),
            ("group.active", json!({"index": 2}), group(G::Active(2))),
            ("group.active", json!({"index": -1}), group(G::Active(-1))),
            (
                "group.move_window",
                json!({}),
                group(G::MoveWindow { forward: true }),
            ),
            (
                "group.move_window",
                json!({"forward": false}),
                group(G::MoveWindow { forward: false }),
            ),
            (
                "group.lock",
                json!({}),
                group(G::Lock {
                    all: false,
                    toggle: Toggle::Toggle,
                }),
            ),
            (
                "group.lock",
                json!({"all": true, "action": "lock"}),
                group(G::Lock {
                    all: true,
                    toggle: Toggle::On,
                }),
            ),
            (
                "group.lock",
                json!({"action": "unlock"}),
                group(G::Lock {
                    all: false,
                    toggle: Toggle::Off,
                }),
            ),
            (
                "group.lock_active",
                json!({"action": "on"}),
                group(G::Lock {
                    all: false,
                    toggle: Toggle::On,
                }),
            ),
            (
                "window.deny_from_group",
                json!({"action": "set"}),
                group(G::DenyFromGroup(Toggle::On)),
            ),
            (
                "window.deny_from_group",
                json!({"action": "unset"}),
                group(G::DenyFromGroup(Toggle::Off)),
            ),
            (
                "window.deny_from_group",
                json!({"action": "toggle"}),
                group(G::DenyFromGroup(Toggle::Toggle)),
            ),
            (
                "window.move",
                json!({"direction": "l", "group_aware": true}),
                group(G::MoveOrGroup(Direction::Left)),
            ),
            (
                "window.move",
                json!({"direction": "l", "group_aware": false}),
                Command::Move(Direction::Left),
            ),
            (
                "window.move",
                json!({"into_group": "up"}),
                group(G::MoveInto(Direction::Up)),
            ),
            (
                "window.move",
                json!({"into_or_create_group": "r"}),
                group(G::MoveIntoOrCreate(Direction::Right)),
            ),
            (
                "window.move",
                json!({"out_of_group": true}),
                group(G::MoveOut(None)),
            ),
            (
                "window.move",
                json!({"out_of_group": "down"}),
                group(G::MoveOut(Some(Direction::Down))),
            ),
        ] {
            assert_eq!(command(name, args.clone()), expected, "{name} {args}");
        }
        assert_eq!(
            run("group.next", json!({"id": 9})),
            Ok(Action::Core {
                command: group(G::Next),
                subject: Some(WindowId(9)),
            })
        );
        assert_eq!(
            run("window.move", json!({"into_group": "l", "id": 3})),
            Ok(Action::Core {
                command: group(G::MoveInto(Direction::Left)),
                subject: Some(WindowId(3)),
            })
        );
        for (name, args) in [
            ("group.active", json!({})),
            ("group.active", json!({"index": "2"})),
            ("group.active", json!({"index": 1.5})),
            ("group.move_window", json!({"forward": "no"})),
            ("group.lock", json!({"all": 1})),
            ("group.lock", json!({"action": "maybe"})),
            ("window.deny_from_group", json!({"action": 1})),
            ("group.toggle", json!({"id": "x"})),
            ("window.move", json!({"into_group": "top"})),
            ("window.move", json!({"out_of_group": false})),
            ("window.move", json!({"out_of_group": "nowhere"})),
            ("window.move", json!({"into_group": "l", "direction": "l"})),
            (
                "window.move",
                json!({"direction": "l", "group_aware": "yes"}),
            ),
        ] {
            assert_eq!(
                code(name, args.clone()),
                ErrorCode::InvalidArgs,
                "{name} {args}"
            );
        }
    }
}
